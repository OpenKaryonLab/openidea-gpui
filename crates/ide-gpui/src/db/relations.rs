use super::*;
use crate::ctxpop;
use ide_db::{CompletionModel, ForeignKey};

type Name = (String, String);

#[derive(Default)]
pub(super) struct Navigation {
    /// The source's tables and foreign keys, loaded once and again on an explicit Reload: paging and
    /// following links do not change them.
    pub(super) model: Option<CompletionModel>,
    /// Why `model` did not load. The page keeps its own error.
    error: Option<String>,
    loading: bool,
    /// The latest load of `model`; an earlier one that answers late is dropped.
    asked: u64,
    pub(super) diagram: bool,
    seeds: HashSet<Name>,
    pub(super) current: Option<Destination>,
    history: Vec<Snapshot>,
    /// The Go to Related Rows menu, where it opened.
    menu: Option<Point<Pixels>>,
}

/// A foreign key of the shown table, followed one way or the other.
#[derive(Clone)]
struct Link {
    selector: (usize, usize),
    kind: &'static str,
    to: Name,
    from_columns: Vec<String>,
    to_columns: Vec<String>,
}

impl Link {
    fn label(&self) -> String {
        format!("{} · {} → {}", self.kind, self.from_columns.join(", "), self.to.1)
    }
}

struct Snapshot {
    page: TablePage,
    selected: Option<(usize, usize)>,
    destination: Option<Destination>,
    diagram: bool,
}

#[derive(Clone)]
pub(super) struct Destination {
    pub name: Name,
    pub key: Vec<CellValue>,
}

fn endpoints(k: &ForeignKey) -> (Name, Name) {
    ((k.schema.clone(), k.table.clone()), (k.ref_schema.clone(), k.ref_table.clone()))
}

fn connected(model: &CompletionModel, seeds: &HashSet<Name>) -> HashSet<Name> {
    let mut names = seeds.clone();
    for key in &model.foreign_keys {
        let (a, b) = endpoints(key);
        if seeds.contains(&a) || seeds.contains(&b) {
            names.extend([a, b]);
        }
    }
    names
}

impl TableView {
    pub(super) fn target(&self) -> Destination {
        self.nav
            .current
            .clone()
            .unwrap_or_else(|| Destination { name: (self.schema.clone(), self.table.clone()), key: vec![] })
    }

    pub(super) fn metadata(&mut self, fresh: bool, cx: &mut Context<Self>) {
        if !fresh && (self.nav.model.is_some() || self.nav.loading) {
            return;
        }
        self.nav.loading = true;
        self.nav.asked += 1;
        let asked = self.nav.asked;
        let id = self.source.id.clone();
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { ops::db::db_completion(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.nav.asked != asked {
                    return;
                }
                this.nav.loading = false;
                match result {
                    Ok(m) => (this.nav.model, this.nav.error) = (Some(m), None),
                    Err(e) => this.nav.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    #[cfg(feature = "test-support")]
    pub fn relations_loading(&self) -> bool {
        self.nav.loading
    }

    #[cfg(feature = "test-support")]
    pub fn relations_error(&self) -> Option<&str> {
        self.nav.error.as_deref()
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.nav.history.pop() {
            self.nav.current = prev.destination;
            self.nav.diagram = prev.diagram;
            self.grid.update(cx, |g, cx| {
                g.set(Some(&prev.page.result), cx);
                g.selected = prev.selected;
                g.editable = self.nav.current.is_none() && !self.source.read_only;
            });
            self.error = None;
            self.page = Some(prev.page);
        } else {
            self.nav.diagram = false;
        }
        cx.notify();
    }

    fn visit(&mut self, to: Destination, cx: &mut Context<Self>) {
        if self.loading || self.keep_drafts(cx) {
            return;
        }
        if let Some(page) = self.page.take() {
            let selected = self.grid.read(cx).selected;
            self.nav.history.push(Snapshot {
                page,
                selected,
                destination: self.nav.current.take(),
                diagram: self.nav.diagram,
            });
            self.nav.current = Some(to);
            self.nav.diagram = false;
            self.grid.update(cx, |g, cx| {
                g.editable = false;
                g.set(None, cx);
            });
            self.reload(cx);
        }
    }

    /// The links of the shown table: to the rows it refers to and to the rows that refer to it.
    fn related(&self, model: &CompletionModel) -> Vec<Link> {
        let name = self.target().name;
        let mut out = Vec::new();
        for (i, k) in model.foreign_keys.iter().enumerate() {
            let (a, b) = endpoints(k);
            let ways =
                [(&a, &b, &k.columns, &k.ref_columns, "Parent"), (&b, &a, &k.ref_columns, &k.columns, "Children")];
            for (j, (src, to, from_columns, to_columns, kind)) in ways.into_iter().enumerate() {
                if *src == name {
                    out.push(Link {
                        selector: (i, j),
                        kind,
                        to: to.clone(),
                        from_columns: from_columns.clone(),
                        to_columns: to_columns.clone(),
                    });
                }
            }
        }
        out
    }

    /// Go to Related Rows for the selected row: its only link at once, else a menu of them at the cell.
    pub fn related_rows(&mut self, cx: &mut Context<Self>) {
        let links = self.nav.model.as_ref().map(|m| self.related(m)).unwrap_or_default();
        if self.nav.diagram || self.grid.read(cx).selected.is_none() {
            return;
        }
        match links.as_slice() {
            [] => {}
            [only] => self.follow(only, cx),
            _ => self.nav.menu = Some(self.grid.read(cx).menu_position()),
        }
        cx.notify();
    }

    pub(super) fn related_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.nav.menu?;
        let links = self.related(self.nav.model.as_ref()?);
        let rows: Vec<_> = links.iter().enumerate().map(|(i, l)| ctxpop::Row::data(i, l.label())).collect();
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-related",
            at,
            &rows,
            move |i| {
                let (view, link) = (pick.clone(), links[i].clone());
                Box::new(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.nav.menu = None;
                        this.follow(&link, cx);
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.nav.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    fn follow(&mut self, link: &Link, cx: &mut Context<Self>) {
        let Some((r, _)) = self.grid.read(cx).selected else {
            self.error = Some("Select a row to see related records".into());
            cx.notify();
            return;
        };
        let Some(page) = &self.page else { return };
        let mut key = Vec::new();
        for (a, b) in link.from_columns.iter().zip(&link.to_columns) {
            let Some(i) = page.result.columns.iter().position(|c| &c.name == a) else {
                self.error = Some("Key column changed. Reload the table.".into());
                cx.notify();
                return;
            };
            let value = page.result.rows[r][i].clone();
            if value.is_none() {
                self.error = Some(format!("No related rows. {a} is NULL."));
                cx.notify();
                return;
            }
            key.push(CellValue { column: b.clone(), value });
        }
        self.visit(Destination { name: link.to.clone(), key }, cx);
    }

    pub(super) fn links(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.target().name;
        let mut bar = div().id("db-relations").flex().items_center().gap_1().px_2().overflow_x_scroll().flex_none();
        if self.nav.current.is_some() || self.nav.diagram {
            bar = bar.child(
                Button::new("related-back")
                    .debug_selector(|| "related-back".into())
                    .small()
                    .ghost()
                    .label("← Back")
                    .disabled(self.loading)
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            );
        }
        bar = bar.child(format!("{}.{}", name.0, name.1));
        if let Some(e) = &self.nav.error {
            let p = *theme::palette(cx);
            bar = bar.child(
                div()
                    .debug_selector(|| "db-relations-error".into())
                    .text_color(p.danger)
                    .child(format!("Relationships unavailable: {e}")),
            );
        }
        if let Some(model) = &self.nav.model {
            bar = bar.child(
                Button::new("db-diagram")
                    .debug_selector(|| "db-diagram".into())
                    .small()
                    .ghost()
                    .label(if self.nav.diagram { "Data" } else { "Diagram" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav.diagram = !this.nav.diagram;
                        this.nav.seeds.insert(this.target().name);
                        cx.notify();
                    })),
            );
            if !self.nav.diagram {
                for link in self.related(model) {
                    let (i, j) = link.selector;
                    bar = bar.child(
                        Button::new(("db-link", i * 2 + j))
                            .debug_selector(move || format!("db-link-{i}-{j}"))
                            .small()
                            .ghost()
                            .label(link.label())
                            .disabled(self.loading)
                            .on_click(cx.listener(move |this, _, _, cx| this.follow(&link, cx))),
                    );
                }
            }
        }
        bar.into_any_element()
    }

    pub(crate) fn show_diagram(&mut self, cx: &mut Context<Self>) {
        self.nav.diagram = true;
        self.nav.seeds.insert(self.target().name);
        cx.notify();
    }

    pub(super) fn diagram(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some(model) = &self.nav.model else { return div().child("Loading relationships…").into_any_element() };
        let visible = connected(model, &self.nav.seeds);
        // The selected group occupies the left column. Direct neighbours share
        // the right column. Column centres are also the connection ports.
        const WIDTH: f32 = 230.;
        const HEIGHT: f32 = 23.;
        let mut nodes = div().relative().w(px(652.)).flex_none();
        let mut ports = HashMap::new();
        let mut heights = [12f32; 2];
        let mut choices = div().flex().flex_wrap().gap_1().p_2().child("Tables and their neighbours");
        for (i, t) in model.tables.iter().enumerate() {
            let name = (t.schema.clone(), t.name.clone());
            let seed = name.clone();
            let label = format!("{}.{}", t.schema, t.name);
            choices = choices.child(
                Button::new(("db-seed", i))
                    .small()
                    .ghost()
                    .label(format!("{} {label}", if self.nav.seeds.contains(&name) { "✓" } else { "+" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.nav.seeds.remove(&seed) {
                            this.nav.seeds.insert(seed.clone());
                        }
                        cx.notify();
                    })),
            );
            if !visible.contains(&name) {
                continue;
            }
            let lane = usize::from(!self.nav.seeds.contains(&name));
            let x = if lane == 0 { 48. } else { 374. };
            let top = heights[lane];
            let open = name.clone();
            let mut node = div()
                .absolute()
                .left(px(x))
                .top(px(top))
                .w(px(WIDTH))
                .flex()
                .flex_col()
                .rounded_md()
                .bg(p.island)
                .border_1()
                .border_color(p.border)
                .child(
                    div().h(px(32.)).flex().items_center().px_1().bg(p.tab_selected).overflow_hidden().child(
                        Button::new(("db-node", i))
                            .debug_selector(move || format!("db-diagram-node-{i}"))
                            .small()
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.visit(Destination { name: open.clone(), key: vec![] }, cx)
                            })),
                    ),
                );
            let mut height = 34.;
            for col in &t.columns {
                ports.insert((name.clone(), col.name.clone()), (x, top + height + HEIGHT / 2.));
                height += HEIGHT;
                node = node.child(div().px_2().h(px(HEIGHT)).truncate().child(format!(
                    "{}{}   {}",
                    if col.primary_key { "PK  " } else { "" },
                    col.name,
                    col.data_type
                )));
            }
            for k in &model.foreign_keys {
                let (a, b) = endpoints(k);
                if a == name && visible.contains(&b) {
                    height += HEIGHT;
                    node = node.child(
                        div()
                            .border_t_1()
                            .border_color(p.border)
                            .h(px(HEIGHT))
                            .px_2()
                            .text_color(p.fg_muted)
                            .truncate()
                            .child(format!(
                                "{} → {}.{} ({})",
                                k.columns.join(", "),
                                b.0,
                                b.1,
                                k.ref_columns.join(", ")
                            )),
                    );
                }
            }
            heights[lane] += height + 24.;
            nodes = nodes.child(node);
        }
        let mut edges = Vec::new();
        for key in &model.foreign_keys {
            let (a, b) = endpoints(key);
            for (from, to) in key.columns.iter().zip(&key.ref_columns) {
                if let (Some(&(x, y)), Some(&(tx, ty))) =
                    (ports.get(&(a.clone(), from.clone())), ports.get(&(b.clone(), to.clone())))
                {
                    edges.push((x, y, tx, ty));
                }
            }
        }
        let lines = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |x: f32, y: f32| point(bounds.left() + px(x), bounds.top() + px(y));
                for (i, (x, y, tx, ty)) in edges.into_iter().enumerate() {
                    let same = x == tx;
                    let side = if same {
                        if x < 300. { -1. } else { 1. }
                    } else if tx > x {
                        1.
                    } else {
                        -1.
                    };
                    let start = if side > 0. { x + WIDTH } else { x };
                    let direction = if same { -side } else { side };
                    let end = if direction > 0. { tx } else { tx + WIDTH };
                    let turn = start + side * (if same { 14. } else { 24. } + (i % 5) as f32 * 6.);
                    let mut path = PathBuilder::stroke(px(1.5));
                    path.move_to(at(start, y));
                    path.line_to(at(turn, y));
                    path.line_to(at(turn, ty));
                    path.line_to(at(end, ty));
                    path.move_to(at(end - direction * 6., ty - 4.));
                    path.line_to(at(end, ty));
                    path.line_to(at(end - direction * 6., ty + 4.));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, [p.accent, p.success, p.warning][i % 3]);
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let nodes = nodes.h(px(heights[0].max(heights[1]))).child(lines);
        div().id("db-graph").size_full().overflow_scroll().child(choices).child(nodes).into_any_element()
    }
}
