//! The plugins' items in the status bar: those their manifests declare, and what their running code puts in place of them.

use super::ui::{self, RunCommand};
use super::when;
use crate::ctxpop::{self, Row};
use crate::statusbar::StatusBar;
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_plugin::{StatusItem, StatusMenuEntry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub plugin: String,
    pub id: String,
    pub item: StatusItem,
    pub icon: Option<String>,
    pub side: Side,
    pub priority: u32,
    /// The item shows while this holds.
    pub when: Option<String>,
}

/// The items of one window and the menu that is open.
#[derive(Default)]
pub struct Items {
    list: Vec<Item>,
    menu: Option<(Point<Pixels>, usize)>,
}

impl Items {
    pub fn list(&self) -> &[Item] {
        &self.list
    }
}

impl StatusBar {
    /// Reads the items again: the declared ones, with what running code set for them or added.
    pub(crate) fn refresh_plugin_items(&mut self, cx: &mut Context<Self>) {
        let mut list: Vec<Item> = ui::declarations(ide_host::plugins::ui_points::STATUS_BAR, &self.backend.window, cx)
            .into_iter()
            .map(|c| {
                let text = |key: &str| c.decl[key].as_str().map(str::to_owned);
                Item {
                    item: StatusItem {
                        text: text("text").unwrap_or_default(),
                        tooltip: text("tooltip"),
                        command: text("command"),
                        menu: Vec::new(),
                    },
                    icon: text("icon"),
                    side: if c.decl["align"] == "left" { Side::Left } else { Side::Right },
                    priority: c.decl["priority"].as_u64().unwrap_or(0) as u32,
                    when: text("when"),
                    plugin: c.plugin_id,
                    id: c.key,
                }
            })
            .collect();
        let mut running = self.backend.plugins().map(|h| h.status_snapshot(&self.backend.window)).unwrap_or_default();
        running.retain(|s| ui::runs(&s.plugin_id, &self.backend.window, cx));
        running.sort_by_key(|s| s.window);
        for s in running {
            match list.iter_mut().find(|i| i.plugin == s.plugin_id && i.id == s.id) {
                Some(item) => item.item = s.item,
                None => list.push(Item {
                    plugin: s.plugin_id,
                    id: s.id,
                    item: s.item,
                    icon: None,
                    side: Side::Right,
                    priority: 2,
                    when: None,
                }),
            }
        }
        list.sort_by_key(|i| i.priority);
        if self.plugins.list != list {
            self.plugins = Items { list, menu: None };
            cx.notify();
        }
    }

    pub(crate) fn plugin_items(&self, side: Side, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let host = self.backend.plugins();
        let mut out = Vec::new();
        let conditional = self.plugins.list.iter().any(|i| i.side == side && i.when.is_some());
        let facts = if conditional { ui::facts(&self.backend, cx) } else { Default::default() };
        let shown = |i: &Item| i.side == side && when::holds(i.when.as_deref(), &facts);
        for (n, i) in self.plugins.list.iter().enumerate().filter(|(_, i)| shown(i)) {
            let asset = |dark| ide_host::plugins::ui_points::status_bar_icon_asset(&i.id, dark);
            let icon =
                i.icon.as_deref().and_then(|name| ui::icon(&i.plugin, name, asset, px(14.), host.as_deref(), cx));
            if icon.is_none() && i.item.text.is_empty() {
                continue;
            }
            let bare = i.item.text.is_empty();
            let tip = i.item.tooltip.clone().or_else(|| bare.then(|| ui::plugin_name(&i.plugin, cx)));
            let acts = i.item.command.is_some() || !i.item.menu.is_empty();
            let selector = format!("status-plugin-{}-{}", i.plugin, i.id);
            out.push(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .rounded(metrics::control_radius())
                    .when(acts, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .when_some(tip, |d, tip| d.tooltip(theme::tooltip(tip)))
                    .children(icon)
                    .when(!bare, |d| d.child(i.item.text.clone()))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        this.click_plugin_item(n, e.position(), window, cx)
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    fn click_plugin_item(&mut self, n: usize, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.plugins.list.get(n) else { return };
        if !i.item.menu.is_empty() {
            self.plugins.menu = Some((at, n));
            cx.notify();
        } else if let Some(command) = i.item.command.clone() {
            self.run_plugin_item(RunCommand { plugin: i.plugin.clone(), command, ..RunCommand::default() }, window, cx);
        }
    }

    fn run_plugin_item(&self, run: RunCommand, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |_, cx| {
            workspace.update(cx, |w, cx| w.run_plugin(run, cx)).ok();
        });
    }

    pub(crate) fn plugin_item_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, n) = self.plugins.menu?;
        let i = self.plugins.list.get(n)?;
        let plugin = i.plugin.clone();
        let entries = i.item.menu.clone();
        let rows: Vec<Row> = entries
            .iter()
            .enumerate()
            .map(|(id, e)| match e {
                StatusMenuEntry::Separator => Row::Sep,
                StatusMenuEntry::Header { label } => Row::data(id, label.clone()).when(false),
                StatusMenuEntry::Action { label, description, .. } => {
                    let row = Row::data(id, label.clone());
                    match description {
                        Some(text) => row.hint(text),
                        None => row,
                    }
                }
            })
            .collect();
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "status-plugin-menu",
            at,
            &rows,
            move |id| {
                let run = match entries.get(id) {
                    Some(StatusMenuEntry::Action { command, argument, .. }) => RunCommand {
                        plugin: plugin.clone(),
                        command: command.clone(),
                        arg: argument.clone(),
                        paths: Vec::new(),
                        git: None,
                    },
                    _ => return Box::new(|_, _, _| {}),
                };
                let bar = pick.clone();
                Box::new(move |_, window, cx| {
                    let run = run.clone();
                    bar.update(cx, |b, cx| b.run_plugin_item(run, window, cx))
                })
            },
            move |_, cx| {
                close.update(cx, |b, cx| {
                    b.plugins.menu = None;
                    cx.notify();
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}
