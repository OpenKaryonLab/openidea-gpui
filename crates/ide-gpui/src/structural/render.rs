use super::*;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;

const PAGE_SIZE: usize = 150;

fn input(id: &'static str, field: &Entity<InputState>, disabled: bool) -> Div {
    div()
        .debug_selector(move || id.to_owned())
        .flex_1()
        .min_w(px(90.))
        .child(Input::new(field).small().disabled(disabled))
}

impl Panel {
    fn choose<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        items: Vec<(String, T)>,
        current: &T,
        apply: fn(&mut Self, T, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label =
            items.iter().find(|(_, v)| v == current).map(|(l, _)| l.clone()).unwrap_or_else(|| "Choose…".into());
        let view = cx.weak_entity();
        let current = current.clone();
        Button::new(id)
            .debug_selector(move || id.into())
            .label(label)
            .small()
            .outline()
            .dropdown_caret(true)
            .disabled(self.applying || self.saving || items.is_empty())
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (name, value) in items.clone() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(value == current).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| apply(this, value.clone(), cx)).ok();
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn results_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let start = self.page * PAGE_SIZE;
        let mut rows = div().id(("analysis-results", self.page)).flex_1().min_w_0().overflow_y_scroll();
        for (i, hit) in self.hits().iter().enumerate().skip(start).take(PAGE_SIZE) {
            let title = if i == start {
                self.hits()[..=i].iter().rev().find_map(|h| h.heading.as_ref())
            } else {
                hit.heading.as_ref()
            };
            if let Some(title) = title {
                rows = rows.child(div().px_1().font_weight(FontWeight::SEMIBOLD).child(title.clone()));
            }
            let pos = hit.range.start;
            let row = div()
                .flex()
                .items_center()
                .gap_1()
                .pl(px(6. + hit.depth.min(16) as f32 * 12.))
                .when(self.selected == i, |d| d.bg(p.selected))
                .when(hit.replacement.is_some(), |d| {
                    d.child(
                        Checkbox::new(("analysis-include", i))
                            .checked(self.checked(i))
                            .disabled(self.applying)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx))),
                    )
                })
                .child(
                    div()
                        .id(("analysis-open", i))
                        .debug_selector(move || format!("analysis-open-{i}"))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .hover(|s| s.bg(p.hover))
                        .cursor_pointer()
                        .child(format!("{}:{}  {}", pos.line + 1, pos.col + 1, hit.label))
                        .on_click(cx.listener(move |this, _, win, cx| this.open(i, win, cx))),
                );
            rows = rows.child(row);
        }
        let mut content = div().flex().flex_row().flex_1().min_h_0().gap_2().child(rows);
        if let Some(hit) = self.hits().get(self.selected) {
            let pane = |id: &'static str, title: String, body: String| {
                div()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .overflow_scroll()
                    .border_l_1()
                    .border_color(p.border)
                    .px_2()
                    .child(div().text_color(p.fg_muted).child(title))
                    .child(div().font_family(theme::CODE_FONT).child(body))
            };
            if let Some(replace) = &hit.replacement {
                content = content.child(pane("analysis-before", "Before".into(), hit.content.clone())).child(pane(
                    "analysis-after",
                    "After".into(),
                    replace.clone(),
                ));
            } else if self.mode == Mode::Duplicates
                && let Some((a, b)) = self.duplicate_pair()
            {
                content = content.child(pane("analysis-fragment-a", a.label.clone(), a.content.clone())).child(pane(
                    "analysis-fragment-b",
                    b.label.clone(),
                    b.content.clone(),
                ));
            }
        }
        content.into_any_element()
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(self.mode.name()));
        if self.restrict.is_none() && self.mode != Mode::GoVet {
            let scopes = self.scopes.iter().map(|scope| (scope.label(Some(&self.root)), scope.clone())).collect();
            tools = tools.child(self.choose(
                "analysis-scope",
                scopes,
                &self.scope,
                |p, v, cx| {
                    p.scope = v;
                    p.clear(cx)
                },
                cx,
            ));
        }
        if self.mode.structural() {
            let languages = self.languages.iter().map(|l| (l.name.clone(), l.id.clone())).collect();
            tools = tools
                .when(self.restrict.is_none(), |d| {
                    d.child(self.choose(
                        "analysis-language",
                        languages,
                        &self.language,
                        |p, v, cx| {
                            p.language = v;
                            p.clear(cx)
                        },
                        cx,
                    ))
                })
                .child(input(
                    "analysis-pattern",
                    &self.pattern,
                    self.applying || self.saving || self.restrict.is_some(),
                ));
            if self.mode == Mode::Replace {
                tools = tools.child(input("analysis-replacement", &self.replacement, self.applying || self.saving));
            }
        } else if self.mode == Mode::Duplicates {
            tools = tools
                .child("Minimum tokens")
                .child(div().w(px(94.)).child(input(
                    "analysis-threshold",
                    &self.threshold,
                    self.applying || self.saving,
                )))
                .child(
                    Checkbox::new("analysis-identifiers")
                        .label("Ignore identifier names")
                        .checked(self.options.anonymize_identifiers)
                        .on_click(cx.listener(|p, v: &bool, _, cx| {
                            p.options.anonymize_identifiers = *v;
                            p.clear(cx)
                        })),
                )
                .child(
                    Checkbox::new("analysis-literals")
                        .label("Ignore literal values")
                        .checked(self.options.anonymize_literals)
                        .on_click(cx.listener(|p, v: &bool, _, cx| {
                            p.options.anonymize_literals = *v;
                            p.clear(cx)
                        })),
                );
        } else if self.mode == Mode::Cycles {
            tools = tools.child(
                Checkbox::new("analysis-tests").label("Exclude test sources").checked(self.exclude_tests).on_click(
                    cx.listener(|p, v: &bool, _, cx| {
                        p.exclude_tests = *v;
                        p.clear(cx)
                    }),
                ),
            );
        }
        let retry = self.mode.structural() && self.languages.is_empty() && !self.loading_languages;
        let count = self.hits().len().saturating_sub(self.disabled.len());
        tools = tools
            .child(
                Button::new("analysis-run")
                    .debug_selector(|| "analysis-run".into())
                    .label(if retry {
                        "Retry"
                    } else if self.mode == Mode::Replace {
                        "Preview"
                    } else {
                        "Run"
                    })
                    .small()
                    .primary()
                    .disabled(self.running())
                    .on_click(cx.listener(|p, _, _, cx| p.run(cx))),
            )
            .when(self.mode == Mode::Replace, |d| {
                d.child(
                    Button::new("analysis-apply")
                        .debug_selector(|| "analysis-apply".into())
                        .label(format!("Apply ({count})"))
                        .small()
                        .outline()
                        .disabled(self.running() || count == 0)
                        .on_click(cx.listener(|p, _, window, cx| p.apply(window, cx))),
                )
            })
            .when(self.mode == Mode::Duplicates, |d| {
                d.child(
                    Button::new("analysis-diff")
                        .debug_selector(|| "analysis-diff".into())
                        .label("Show Diff")
                        .small()
                        .outline()
                        .disabled(self.running() || self.duplicate_pair().is_none())
                        .on_click(cx.listener(|p, _, _, cx| p.show_diff(cx))),
                )
            })
            .child(
                Button::new("analysis-cancel")
                    .label(if self.restrict.is_some() { "Back to Inspections" } else { "Cancel" })
                    .small()
                    .ghost()
                    .disabled(self.applying || self.saving)
                    .on_click(cx.listener(|p, _, _, cx| p.cancel(cx))),
            );
        let mut body = div()
            .id("analysis-controls")
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .text_size(metrics::fs_ui())
            .child(tools);
        if self.mode.structural() && self.restrict.is_none() {
            let mut options = div().flex().items_center().gap_2().flex_wrap();
            if self.language.as_str() == "java" {
                options = options
                    .child(input("analysis-capture", &self.capture, self.applying || self.saving))
                    .child(input("analysis-type", &self.expression_type, self.applying || self.saving));
            }
            let levels = vec![
                ("Error".into(), InspectionLevel::Error),
                ("Warning".into(), InspectionLevel::Warning),
                ("Weak Warning".into(), InspectionLevel::WeakWarning),
            ];
            options = options
                .child(input("analysis-name", &self.rule, self.applying || self.saving))
                .child(self.choose(
                    "analysis-severity",
                    levels,
                    &self.severity,
                    |p, v, cx| {
                        p.severity = v;
                        cx.notify()
                    },
                    cx,
                ))
                .child(
                    Button::new("analysis-save")
                        .label("Save as Inspection")
                        .small()
                        .outline()
                        .disabled(self.running() || retry)
                        .on_click(cx.listener(|p, _, _, cx| p.save(cx))),
                );
            body = body.child(options);
        }
        let status = if self.loading_languages {
            "Loading syntax languages…"
        } else if self.running() {
            "Working…"
        } else if let Some(msg) = &self.error {
            msg
        } else {
            self.summary()
        };
        let mut summary = div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(metrics::fs_small())
            .text_color(if self.error.is_some() { p.danger } else { p.fg_muted })
            .child(div().flex_1().min_w_0().child(status.to_string()));
        let pages = self.hits().len().div_ceil(PAGE_SIZE);
        if pages > 1 {
            summary = summary
                .child(
                    Button::new("analysis-prev").small().outline().label("Previous").disabled(self.page == 0).on_click(
                        cx.listener(|p, _, _, cx| {
                            p.page = p.page.saturating_sub(1);
                            p.selected = p.page * PAGE_SIZE;
                            cx.notify()
                        }),
                    ),
                )
                .child(format!("{} / {}", self.page + 1, pages))
                .child(
                    Button::new("analysis-next")
                        .small()
                        .outline()
                        .label("Next")
                        .disabled(self.page + 1 >= pages)
                        .on_click(cx.listener(|p, _, _, cx| {
                            if (p.page + 1) * PAGE_SIZE < p.hits().len() {
                                p.page += 1;
                                p.selected = p.page * PAGE_SIZE;
                                cx.notify()
                            }
                        })),
                );
        }
        body.child(summary).child(self.results_view(cx))
    }
}
