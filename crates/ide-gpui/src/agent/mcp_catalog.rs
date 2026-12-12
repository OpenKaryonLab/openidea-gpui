//! Read-only MCP registry browsing. Only a second, explicit click adds the
//! previewed launch, disabled, to the ordinary editable Global connections.
use super::*;
use ide_host::mcp::catalog::{self, Entry};

pub struct Browser {
    pub address: Entity<InputState>,
    pub search: Entity<InputState>,
    pub entries: Vec<Entry>,
    pub preview: Option<usize>,
    query: (String, String),
    next: Option<String>,
    cursors: HashSet<String>,
    loading: bool,
    skipped: usize,
    error: Option<String>,
}

impl AgentPanel {
    pub fn browse_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.mcp.as_mut() else { return };
        page.browser = Some(Browser {
            address: cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(catalog::REGISTRY, window, cx);
                input
            }),
            search: cx.new(|cx| InputState::new(window, cx).placeholder("Search MCP servers")),
            entries: vec![],
            preview: None,
            query: Default::default(),
            cursors: Default::default(),
            next: None,
            loading: false,
            skipped: 0,
            error: None,
        });
        cx.notify();
    }

    pub fn search_mcp(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(b) = self.mcp.as_mut().and_then(|p| p.browser.as_mut()).filter(|b| !b.loading) else { return };
        let query = (b.address.read(cx).value().trim().to_owned(), b.search.read(cx).value().trim().to_owned());
        let cursor = if more && query == b.query {
            b.next.clone()
        } else {
            b.entries.clear();
            b.cursors.clear();
            b.next = None;
            b.skipped = 0;
            None
        };
        b.preview = None;
        b.query = query.clone();
        b.error = None;
        b.loading = true;
        let source = b.search.clone();
        let call = self.backend.call(cx, move |_, _| async move { catalog::browse(query.0, query.1, cursor).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(b) = this.mcp.as_mut().and_then(|p| p.browser.as_mut()).filter(|b| b.search == source) else {
                    return;
                };
                b.loading = false;
                match result {
                    Ok(page) => {
                        b.skipped += page.skipped;
                        b.entries.extend(page.entries);
                        b.next = page.next.filter(|c| b.cursors.insert(c.clone()));
                    }
                    Err(e) => b.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn add_mcp_package(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.mcp.as_mut() else { return };
        let Some(b) = page.browser.as_ref() else { return };
        let Some(entry) = b.preview.and_then(|i| b.entries.get(i)).cloned() else { return };
        page.browser = None;
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::add_registry_connection(&host, &w, entry) });
        self.mcp_change(call, |_, _| Some("Added disabled. Configure the connection before enabling it.".into()), cx);
        cx.notify();
    }

    pub(super) fn mcp_registry_view(&self, b: &Browser, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let cancel = Button::new("agent-mcp-registry-close")
            .small()
            .label("Cancel")
            .debug_selector(|| "agent-mcp-registry-close".into())
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(page) = &mut this.mcp {
                    page.browser = None;
                }
                cx.notify();
            }));
        let view = div()
            .id("agent-mcp-registry")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_color(p.fg_strong).child("MCP Registry"))
                    .child(cancel),
            );
        if let Some(entry) = b.preview.and_then(|n| b.entries.get(n)) {
            return view.child(entry.name.clone())
                .child(format!("{} · {} · {}", entry.kind, entry.package, entry.version))
                .child(div().text_color(p.fg_muted).child("Launch settings"))
                .child(entry.launch.clone())
                .child(format!("Inputs: {}", if entry.inputs.is_empty() { "None".into() } else { entry.inputs.join(", ") }))
                .child("Review the publisher and command before enabling. Adding saves a disabled Global connection with empty input values.")
                .child(Button::new("agent-mcp-registry-add").small().primary().label("Add disabled connection")
                    .debug_selector(|| "agent-mcp-registry-add".into())
                    .on_click(cx.listener(|this, _, _, cx| this.add_mcp_package(cx))))
                .child(Button::new("agent-mcp-registry-back").small().label("Back to results")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(b) = this.mcp.as_mut().and_then(|p| p.browser.as_mut()) { b.preview = None; }
                        cx.notify();
                    }))).into_any_element();
        }
        view.child("Registry URL")
            .child(Input::new(&b.address).disabled(b.loading))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&b.search).disabled(b.loading)))
                    .child(
                        Button::new("agent-mcp-registry-search")
                            .debug_selector(|| "agent-mcp-registry-search".into())
                            .small()
                            .primary()
                            .label(if b.loading { "Searching…" } else { "Search" })
                            .disabled(b.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.search_mcp(false, cx))),
                    ),
            )
            .when_some(b.error.clone(), |d, e| d.child(div().text_color(p.danger).child(e)))
            .when(b.skipped > 0, |d| d.child(format!("Skipped {} invalid or unsupported records.", b.skipped)))
            .when(!b.loading && !b.query.0.is_empty() && b.entries.is_empty() && b.error.is_none(), |d| {
                d.child("No supported connections found.")
            })
            .children(b.entries.iter().enumerate().map(|(i, entry)| {
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(entry.name.clone()).child(
                            div()
                                .text_color(p.fg_muted)
                                .child(format!("{} · {} · {}", entry.kind, entry.package, entry.version)),
                        ),
                    )
                    .child(
                        Button::new(("agent-mcp-registry-preview", i))
                            .small()
                            .label("Review")
                            .debug_selector(move || format!("agent-mcp-registry-preview-{i}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(b) = this.mcp.as_mut().and_then(|p| p.browser.as_mut()) {
                                    b.preview = Some(i);
                                }
                                cx.notify();
                            })),
                    )
            }))
            .when(b.next.is_some(), |d| {
                d.child(
                    Button::new("agent-mcp-registry-more")
                        .small()
                        .label("Show more")
                        .debug_selector(|| "agent-mcp-registry-more".into())
                        .disabled(b.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.search_mcp(true, cx))),
                )
            })
            .into_any_element()
    }
}
