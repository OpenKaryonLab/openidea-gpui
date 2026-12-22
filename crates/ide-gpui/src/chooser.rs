//! A pick list with a filter field at the top of the window (New Scratch File's languages, Run Anything,
//! New from Template). Up, Down and Escape are the quick open's keys; Enter picks the selected row, or the typed
//! text when the list allows free text and nothing matches.

use crate::quick::{QuickClose, QuickDown, QuickUp, TickRow};
use crate::theme::{self, metrics};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub icon: Option<&'static str>,
    /// A heading drawn above the item when it differs from the one before.
    pub section: Option<String>,
    /// Typed text that differs from `label` only in case still selects the item (a name, not a command line).
    pub any_case: bool,
    /// The item shows only while this finds its own query in the typed text (`open <project>`).
    pub typed: Option<fn(&str) -> Option<&str>>,
}

impl Item {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), ..Self::default() }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn section(mut self, section: impl Into<String>) -> Self {
        self.section = Some(section.into());
        self
    }

    pub fn any_case(mut self) -> Self {
        self.any_case = true;
        self
    }

    pub fn when_typed(mut self, query: fn(&str) -> Option<&str>) -> Self {
        self.typed = Some(query);
        self
    }

    /// What `typed` searches this item for; `None` when it asks for something else.
    fn query<'a>(&self, typed: &'a str) -> Option<&'a str> {
        self.typed.map_or(Some(typed), |f| f(typed))
    }
}

/// The row of `shown` that the typed text names: its label exactly, else an [`Item::any_case`] label in any case.
fn typed_row(items: &[Item], shown: &[usize], typed: &str) -> usize {
    let exact = shown.iter().position(|i| items[*i].label == typed);
    let folded = || {
        shown.iter().position(|i| {
            let item = &items[*i];
            item.any_case && item.query(typed).is_some_and(|q| item.label.to_lowercase() == q.to_lowercase())
        })
    };
    exact.or_else(folded).unwrap_or(usize::MAX)
}

/// What was picked: an item by its index in the list given to [`Chooser::show`], or the typed text.
#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    Item(usize),
    /// The ticked rows of a list that takes several, in the list's order.
    Many(Vec<usize>),
    Text(String),
}

type OnPick = Rc<dyn Fn(Picked, &mut Window, &mut App)>;
/// Lists the rows for the typed text, each with the text it is picked as.
type Fetch = Rc<dyn Fn(String, &mut App) -> Task<Vec<(Item, String)>>>;

/// How long a fetched list waits after a keystroke: typing a word is one search.
const FETCH_AFTER: std::time::Duration = std::time::Duration::from_millis(150);

/// The indices of `items` whose label (or detail) matches `query`: sections keep their order, the best match
/// first within each; all of them in order for no query. `per_section` caps the rows of each section.
pub fn filter(items: &[Item], query: &str, per_section: Option<usize>) -> Vec<usize> {
    let query = query.trim();
    let rank = |i: usize| items.iter().position(|x| x.section == items[i].section).unwrap_or(i);
    let ordered: Vec<usize> = if query.is_empty() {
        (0..items.len()).filter(|i| items[*i].typed.is_none()).collect()
    } else {
        scored(items, query, rank)
    };
    let Some(cap) = per_section else { return ordered };
    let mut count: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    ordered
        .into_iter()
        .filter(|i| {
            let n = count.entry(rank(*i)).or_default();
            *n += 1;
            *n <= cap
        })
        .collect()
}

fn scored(items: &[Item], query: &str, rank: impl Fn(usize) -> usize) -> Vec<usize> {
    let mut scored: Vec<(i32, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let query = item.query(query)?;
            if query.is_empty() {
                return Some((0, i));
            }
            let label = crate::fuzzy::fuzzy(query, &item.label).map(|m| m.score);
            let detail = crate::fuzzy::fuzzy(query, &item.detail).map(|m| m.score - 1000);
            label.or(detail).map(|s| (s, i))
        })
        .collect();
    scored.sort_by(|a, b| rank(a.1).cmp(&rank(b.1)).then(b.0.cmp(&a.0)).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| i).collect()
}

pub struct Chooser {
    input: Entity<InputState>,
    title: SharedString,
    items: Vec<Item>,
    shown: Vec<usize>,
    selected: usize,
    free_text: bool,
    per_section: Option<usize>,
    /// The ticked items of a list that takes several; none for a list that takes one.
    ticked: Option<BTreeSet<usize>>,
    /// Where the list opens instead of at the top of the window.
    anchor: Option<Point<Pixels>>,
    open: bool,
    on_pick: Option<OnPick>,
    fetch: Option<Fetch>,
    /// What the rows of a fetched list are picked as.
    values: Vec<String>,
    fetching: Option<Task<()>>,
    restore: Option<FocusHandle>,
    _sub: Subscription,
}

impl Chooser {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.refilter(cx),
            InputEvent::PressEnter { .. } => this.pick(window, cx),
            _ => {}
        });
        Self {
            input,
            title: SharedString::default(),
            items: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            free_text: false,
            per_section: None,
            ticked: None,
            anchor: None,
            open: false,
            on_pick: None,
            fetch: None,
            values: Vec::new(),
            fetching: None,
            restore: None,
            _sub: sub,
        }
    }

    /// Opens the list. `free_text`: Enter with no matching row hands the typed text to `on_pick`.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        title: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        items: Vec<Item>,
        free_text: bool,
        on_pick: impl Fn(Picked, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.restore = window.focused(cx);
        self.title = title.into();
        self.items = items;
        self.free_text = free_text;
        self.per_section = None;
        self.ticked = None;
        self.anchor = None;
        self.fetch = None;
        self.values = Vec::new();
        self.fetching = None;
        self.on_pick = Some(Rc::new(on_pick));
        self.open = true;
        let placeholder = placeholder.into();
        self.input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.set_placeholder(placeholder, window, cx);
            s.focus(window, cx);
        });
        self.refilter(cx);
    }

    /// Opens a list that `fetch` fills for the typed text, in its order; the row's own text goes to `on_pick`.
    pub fn show_fetched(
        &mut self,
        title: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        fetch: impl Fn(String, &mut App) -> Task<Vec<(Item, String)>> + 'static,
        on_pick: impl Fn(Picked, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(title, placeholder, Vec::new(), false, on_pick, window, cx);
        self.fetch = Some(Rc::new(fetch));
        self.refilter(cx);
    }

    fn search(&mut self, fetch: Fetch, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        self.fetching = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FETCH_AFTER).await;
            let found = cx.update(|cx| fetch(query, cx)).await;
            this.update(cx, |this, cx| {
                (this.items, this.values) = found.into_iter().unzip();
                this.shown = (0..this.items.len()).collect();
                this.selected = 0;
                this.fetching = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Caps the rows each section shows (Run Anything shows eight per group).
    pub fn set_per_section(&mut self, cap: Option<usize>, cx: &mut Context<Self>) {
        self.per_section = cap;
        self.refilter(cx);
    }

    /// Lets the user tick several rows (click or Tab); Enter hands all of them over.
    pub fn set_multiple(&mut self, multiple: bool, cx: &mut Context<Self>) {
        self.ticked = multiple.then(BTreeSet::new);
        cx.notify();
    }

    /// Opens the list at a point of the window, such as below a line of code.
    pub fn set_anchor(&mut self, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        self.anchor = at;
        cx.notify();
    }

    pub fn anchor(&self) -> Option<Point<Pixels>> {
        self.anchor
    }

    fn tick(&mut self, item: usize, cx: &mut Context<Self>) {
        if let Some(ticked) = &mut self.ticked {
            if !ticked.remove(&item) {
                ticked.insert(item);
            }
            cx.notify();
        }
    }

    /// Ticks or clears the selected row.
    pub fn tick_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(&item) = self.shown.get(self.selected) {
            self.tick(item, cx);
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// The labels of the rows on screen, in order.
    pub fn labels(&self) -> Vec<String> {
        self.shown.iter().map(|i| self.items[*i].label.clone()).collect()
    }

    pub fn selected_label(&self) -> Option<&str> {
        self.shown.get(self.selected).map(|i| self.items[*i].label.as_str())
    }

    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
        self.refilter(cx);
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        if let Some(fetch) = self.fetch.clone() {
            return self.search(fetch, cx);
        }
        let query = self.input.read(cx).value().to_string();
        self.shown = filter(&self.items, &query, self.per_section);
        self.selected = match (self.free_text, query.trim()) {
            (true, "") | (false, _) => 0,
            (true, typed) => typed_row(&self.items, &self.shown, typed),
        };
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let n = self.shown.len() as isize;
        self.selected = match self.selected {
            usize::MAX if by > 0 => 0,
            usize::MAX => (n - 1) as usize,
            at => (at as isize + by).rem_euclid(n) as usize,
        };
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.on_pick = None;
        self.fetch = None;
        self.fetching = None;
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Picks the selected row (or the typed text); the list closes first.
    pub fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ticked) = &self.ticked {
            let picked = Picked::Many(ticked.iter().copied().collect());
            return self.choose(picked, window, cx);
        }
        let text = self.input.read(cx).value().trim().to_string();
        let picked = match self.shown.get(self.selected) {
            Some(i) => Picked::Item(*i),
            None if self.free_text && !text.is_empty() => Picked::Text(text),
            None => return,
        };
        self.choose(picked, window, cx);
    }

    fn choose(&mut self, picked: Picked, window: &mut Window, cx: &mut Context<Self>) {
        let picked = match picked {
            // The rows on screen may answer an earlier query: no pick until the search is over.
            Picked::Item(_) if self.fetching.is_some() => return,
            Picked::Item(i) if self.fetch.is_some() => Picked::Text(self.values[i].clone()),
            other => other,
        };
        let run = self.on_pick.clone();
        self.close(window, cx);
        if let Some(run) = run {
            window.defer(cx, move |window, cx| run(picked, window, cx));
        }
    }
}

impl Render for Chooser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut section: Option<&str> = None;
        for (row, &i) in self.shown.iter().enumerate().take(200) {
            let item = &self.items[i];
            if item.section.as_deref() != section {
                section = item.section.as_deref();
                if let Some(title) = section {
                    rows.push(
                        div()
                            .px_2()
                            .pt_1()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child(crate::locale::text(title))
                            .into_any_element(),
                    );
                }
            }
            rows.push(
                div()
                    .id(("chooser-row", row))
                    .debug_selector(move || format!("chooser-row-{row}"))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .flex_none()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .overflow_hidden()
                    .when(row == self.selected, |d| d.bg(p.selected))
                    .when(row != self.selected, |d| d.hover(|d| d.bg(p.hover)))
                    .children(
                        self.ticked
                            .as_ref()
                            .map(|t| Checkbox::new(("chooser-tick", row)).checked(t.contains(&i)).tab_stop(false)),
                    )
                    .children(item.icon.map(|name| crate::icons::icon(name, metrics::ICON, cx)))
                    .child(div().flex_none().child(item.label.clone()))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(item.detail.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| match this.ticked {
                        Some(_) => this.tick(i, cx),
                        None => this.choose(Picked::Item(i), window, cx),
                    }))
                    .into_any_element(),
            );
        }
        let empty = self.shown.is_empty().then(|| {
            let text = if self.fetching.is_some() {
                "Searching\u{2026}"
            } else if self.free_text {
                "Press Enter to run the typed text"
            } else {
                "Nothing found"
            };
            div().px_2().py_1().text_color(p.fg_muted).child(text)
        });
        let hint = self.ticked.is_some().then(|| {
            div()
                .px_1()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(crate::locale::text("Tab ticks a row, Enter confirms"))
        });
        let list = div()
            .key_context(if self.ticked.is_some() { "QuickOpen TickList" } else { "QuickOpen" })
            .on_action(cx.listener(|this, _: &TickRow, _, cx| this.tick_selected(cx)))
            .on_action(cx.listener(|this, _: &QuickUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &QuickDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &QuickClose, window, cx| this.close(window, cx)))
            .child(
                div()
                    .id("chooser")
                    .debug_selector(|| "chooser".into())
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .w(px(520.))
                    .p_2()
                    .gap_1()
                    .flex()
                    .flex_col()
                    .rounded(metrics::POPUP_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.popup)
                    .shadow_lg()
                    .child(div().px_1().text_color(p.fg_secondary).child(self.title.clone()))
                    .child(Input::new(&self.input))
                    .child(
                        div()
                            .id("chooser-list")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(rows)
                            .children(empty),
                    )
                    .children(hint),
            );
        match self.anchor {
            Some(at) => {
                deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(list)).into_any_element()
            }
            None => {
                div().absolute().top(px(50.)).left_0().right_0().flex().justify_center().child(list).into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_name_typed_in_another_case_selects_its_row_and_a_command_line_does_not() {
        let items = vec![Item::new("LS"), Item::new("Build").any_case(), Item::new("build").any_case()];
        let shown = vec![0, 1, 2];
        assert_eq!(typed_row(&items, &shown, "build"), 2, "the exact name first");
        assert_eq!(typed_row(&items, &shown, "BUILD"), 1);
        assert_eq!(typed_row(&items, &shown, "ls"), usize::MAX, "a command line runs as typed");
        assert_eq!(typed_row(&items, &shown, "LS"), 0);
    }

    #[test]
    fn an_empty_query_keeps_the_order_and_a_query_ranks_the_labels_first() {
        let items = vec![
            Item::new("Python").detail("py"),
            Item::new("Rust").detail("rs"),
            Item::new("Text").detail("python-like"),
        ];
        assert_eq!(filter(&items, "", None), [0, 1, 2]);
        assert_eq!(filter(&items, "rus", None), [1]);
        assert_eq!(filter(&items, "pyth", None), [0, 2], "a detail match comes after a label match");
        assert!(filter(&items, "zzz", None).is_empty());
    }

    #[test]
    fn an_item_with_its_own_query_shows_only_for_it() {
        let items = [
            Item::new("make open"),
            Item::new("tokio").detail("/src/tokio").any_case().when_typed(crate::runany::open_filter),
            Item::new("acme").detail("/src/acme").any_case().when_typed(crate::runany::open_filter),
        ];
        assert_eq!(filter(&items, "", None), [0]);
        assert_eq!(filter(&items, "tok", None), Vec::<usize>::new());
        assert_eq!(filter(&items, "open", None), [1, 2, 0], "the projects, then the commands that contain it");
        assert_eq!(filter(&items, "OPEN tok", None), [1]);
        assert_eq!(filter(&items, "openProject", None), Vec::<usize>::new());
        assert_eq!(typed_row(&items, &[1], "open Tokio"), 0, "Enter opens the project named in full");
        assert_eq!(typed_row(&items, &[1], "open tok"), usize::MAX, "a shell command stays one");
    }

    #[test]
    fn sections_keep_their_order_and_their_cap() {
        let items = vec![
            Item::new("make b").section("Recent"),
            Item::new("make").section("Configs"),
            Item::new("make a").section("Recent"),
            Item::new("make c").section("Recent"),
        ];
        assert_eq!(filter(&items, "make", None), [0, 2, 3, 1], "a better match never jumps over its section");
        assert_eq!(filter(&items, "", Some(2)), [0, 1, 2]);
    }
}
