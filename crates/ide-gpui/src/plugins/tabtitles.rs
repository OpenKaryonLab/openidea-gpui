//! The titles and tooltips plugins give the tabs of files. The path stays what the tab is about.

use crate::backend::BackendEvent;
use crate::editor::DocView;
use gpui_kit::{Context, Task};
use ide_core::IdeEvent;
use ide_host::plugins::PluginEvent;
use ide_plugin::EditorTabPresentation;

/// What a plugin answered about the file of a tab.
#[derive(Default)]
pub struct TabTitle {
    shown: Option<EditorTabPresentation>,
    /// Dropped by the next question: its late answer is not for this tab any more.
    asking: Option<Task<()>>,
}

impl TabTitle {
    pub fn title(&self) -> Option<&str> {
        self.shown.as_ref()?.title.as_deref()
    }

    pub fn tooltip(&self) -> Option<&str> {
        self.shown.as_ref()?.tooltip.as_deref()
    }
}

/// Asks the plugins about the file; the tab keeps what it shows until they answer.
pub fn refresh(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.backend.plugins().is_none() {
        return;
    }
    let path = view.path.clone();
    let answer = view.backend.call_trusted(cx, move |host, w| async move {
        ide_host::ops::lsp::plugin_editor_tab_title(&host, &w, path).await
    });
    view.tab_title.asking = Some(cx.spawn(async move |this, cx| {
        let answer = answer.await.ok().flatten();
        this.update(cx, |v, cx| {
            if v.tab_title.shown != answer {
                v.tab_title.shown = answer;
                cx.notify();
            }
        })
        .ok();
    }));
}

pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let asks = match event {
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { .. }) => true,
        BackendEvent::Plugin(event) => match &**event {
            PluginEvent::TabTitleProvidersChanged | PluginEvent::CommandsChanged => true,
            PluginEvent::TabTitlesChanged { root, path, .. } => {
                path.as_ref().map_or(view.path.starts_with(&**root), |p| **p == *view.path)
            }
            _ => false,
        },
        _ => false,
    };
    if asks {
        refresh(view, cx);
    }
}
