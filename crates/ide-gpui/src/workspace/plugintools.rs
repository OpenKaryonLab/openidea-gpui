//! The tool windows of plugins in the window's layout.
use super::*;
use crate::plugins::ui;
use crate::plugins::view::{self, PluginViewPanel};

impl Workspace {
    /// Every tool window, the plugins' after the app's own.
    pub fn tools(&self) -> Vec<ToolId> {
        ToolId::ALL.into_iter().chain(self.plugin_tools.iter().copied()).collect()
    }

    pub fn plugin_panel(&self, key: &str) -> Option<&Entity<PluginViewPanel>> {
        self.plugin_panels.get(key)
    }

    pub fn view_badge(&self, plugin: &str, view: &str) -> Option<String> {
        self.view_badges.get(&(plugin.to_owned(), view.to_owned())).cloned()
    }

    pub(crate) fn plugin_tool_badge(&self, tool: &view::PluginTool, cx: &App) -> Option<String> {
        let views = view::views_of(&tool.key, &self.backend, cx);
        let badge = |v: &view::DeclaredView| self.view_badge(&v.plugin, &v.id);
        let badges: Vec<String> = views.iter().filter_map(badge).collect();
        view::sum_badges(badges.iter().map(String::as_str))
    }

    /// Shows, moves and takes away the plugins' tool windows: a plugin, or what a view's `when` is about, changed.
    pub(crate) fn update_plugin_tools(&mut self, cx: &mut Context<Self>) {
        let tools = view::tools(&self.backend, cx);
        if tools == self.plugin_tools {
            return;
        }
        let gone: Vec<ToolId> = self.plugin_tools.iter().copied().filter(|t| !tools.contains(t)).collect();
        for (i, slot) in [&mut self.left, &mut self.left_low, &mut self.bottom, &mut self.right].into_iter().enumerate()
        {
            // It opens again when the plugin is back.
            if let Some(tool) = slot.take_if(|t| gone.contains(t)) {
                self.absent_tools[i] = Some(tool.name().to_owned());
            }
        }
        self.maximized.take_if(|t| gone.contains(t));
        self.pinned.retain(|t| !gone.contains(t));
        self.plugin_panels.retain(|key, _| tools.iter().any(|t| t.name() == key));
        let weak = cx.entity().downgrade();
        for tool in &tools {
            let key = tool.name().to_owned();
            if !self.hidden_tools.contains(&key) {
                self.pinned.insert(*tool);
            }
            let backend = &self.backend;
            self.plugin_panels
                .entry(key.clone())
                .or_insert_with(|| cx.new(|cx| PluginViewPanel::new(key, backend.clone(), weak.clone(), cx)));
        }
        self.plugin_tools = tools;
        for i in 0..self.absent_tools.len() {
            let name = self.absent_tools[i].as_deref();
            if let Some(tool) = self.plugin_tools.iter().copied().find(|t| Some(t.name()) == name) {
                self.absent_tools[i] = None;
                let slot = self.slot(tool);
                slot.get_or_insert(tool);
            }
        }
        if let Some(plugins) = self.backend.plugins() {
            let badges = plugins.view_badges_snapshot(&self.backend.window);
            self.view_badges = badges.into_iter().map(|b| ((b.plugin_id, b.view), b.badge)).collect();
        }
        ui::set_tools(&self.backend.window, self.plugin_tools.clone(), cx);
        cx.notify();
    }

    pub(crate) fn reveal_plugin_view(&mut self, plugin: &str, view: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tool = self.plugin_tools.iter().copied().find(|t| {
            let views = view::views_of(t.name(), &self.backend, cx);
            views.iter().any(|v| v.plugin == plugin && v.id == view)
        });
        let Some(tool) = tool else { return };
        if let Some(panel) = self.plugin_panels.get(tool.name()) {
            panel.update(cx, |p, cx| p.choose(view, cx));
        }
        self.open_tool(tool, window, cx);
    }
}
