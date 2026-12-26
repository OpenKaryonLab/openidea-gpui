//! "Class is never used" in a C# tab: a type nothing outside itself refers to is greyed out with a weak warning. The
//! host decides (`nav_csharp_unused_types`); what it found is kept with the tab until a change could alter it: an
//! "unused" until any source changes, a "used" until the file that uses it does.

use crate::backend::BackendEvent;
use crate::editor::DocView;
use crate::lsp::Slot;
use gpui_kit::*;
use ide_core::event::ServerStatus;
use ide_core::{Diagnostic, IdeEvent, Severity};
use ide_host::ops::csharp_unused::{CsharpTypeUse, CsharpUsage};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "csharp-unused-types";
/// How long the project rests before a check.
const DELAY: Duration = Duration::from_millis(1500);
/// At most this many types are searched for in one go; the rest wait for `PAUSE`.
const SEARCHES: u32 = 16;
const PAUSE: Duration = Duration::from_secs(10);
/// The C# servers (`languages/csharp.toml`): their answers are partial while they load.
const SERVERS: [&str; 2] = ["roslyn-language-server", "csharp-ls"];
/// Files whose change can add or remove the usage of a type.
const SOURCES: &[&str] = &[
    "cs", "cshtml", "razor", "xaml", "axaml", "json", "xml", "config", "props", "targets", "fs", "vb", "csproj", "sln",
    "slnx",
];

#[derive(Default)]
pub struct Check {
    slot: Slot,
    task: Option<Task<()>>,
    /// What was found, by the type's key.
    known: HashMap<String, CsharpUsage>,
    published: bool,
    asking: bool,
    /// A server loads for a reason other than the request of this check.
    loading: bool,
}

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "cs")
}

fn is_source(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    // Every build rewrites its output, which follows from the sources.
    SOURCES.contains(&extension.as_str())
        && !path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("bin") || c.as_os_str().eq_ignore_ascii_case("obj"))
}

/// Checks the file again once the project has rested.
pub fn schedule(view: &mut DocView, cx: &mut Context<DocView>) {
    if applies(&view.path) {
        after(view, DELAY, cx);
    }
}

fn after(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let Some(provider) = view.provider() else { return };
    let slot = view.csharp_unused.slot.clone();
    view.csharp_unused.asking = false;
    view.csharp_unused.task = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        let intel = provider.intel().clone();
        while intel.read_with(cx, |i, _| SERVERS.iter().any(|s| i.is_busy(s))) {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            if !intel.read(cx).reports_from(PRODUCER) {
                return None;
            }
            v.csharp_unused.asking = true;
            let known = v.csharp_unused.known.keys().cloned().collect();
            let len = v.state.read(cx).text().len();
            Some(provider.ask(&slot, len, cx, |host, w, id, doc| async move {
                ide_host::ops::nav::nav_csharp_unused_types(&host, &w, id, doc, known, SEARCHES).await
            }))
        });
        let Ok(Some(task)) = asked else { return };
        let found = task.await;
        this.update(cx, |v, cx| {
            v.csharp_unused.asking = false;
            let Ok(found) = found else { return };
            let complete = v.csharp_unused.merge(&found);
            let unused = found.iter().filter(|t| v.csharp_unused.known.get(&t.key) == Some(&CsharpUsage::Unused));
            let problems: Vec<Diagnostic> = unused.map(problem).collect();
            if !problems.is_empty() || v.csharp_unused.published {
                v.csharp_unused.published = !problems.is_empty();
                let path = v.path.clone();
                intel.update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
            }
            if !complete {
                after(v, PAUSE, cx);
            }
        })
        .ok();
    }));
}

impl Check {
    /// Adds what `found` says and forgets the types that are gone; `false` when some are left to ask.
    fn merge(&mut self, found: &[CsharpTypeUse]) -> bool {
        self.known.retain(|key, _| found.iter().any(|t| t.key == *key));
        for t in found.iter().filter(|t| t.usage != CsharpUsage::NotAsked) {
            self.known.insert(t.key.clone(), t.usage.clone());
        }
        found.iter().all(|t| self.known.contains_key(&t.key))
    }

    /// `changed` may use other types now; `None` for a change that may be anywhere.
    fn forget(&mut self, changed: Option<&[PathBuf]>) {
        self.known.retain(|_, usage| match (usage, changed) {
            (CsharpUsage::Used { by: Some(by) }, Some(changed)) => !changed.contains(&by.0),
            _ => false,
        });
    }
}

fn problem(t: &CsharpTypeUse) -> Diagnostic {
    let message = match t.kind.as_str() {
        "struct" => "Struct '{name}' is never used",
        "interface" => "Interface '{name}' is never used",
        "enum" => "Enum '{name}' is never used",
        _ => "Class '{name}' is never used",
    };
    Diagnostic {
        range: t.at,
        severity: Severity::Info,
        message: crate::locale::message(message, "name", &t.name),
        source: Some("C#".into()),
        code: None,
        unnecessary: true,
        deprecated: false,
        server: None,
    }
}

pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    let path_of = |doc: &ide_core::DocId| {
        let project = view.backend.host.project(&view.backend.window).ok()?;
        project.documents.identity(*doc).ok().map(|(path, _)| path.to_path_buf())
    };
    let changed = match event {
        BackendEvent::Edited { doc, .. } | BackendEvent::Reloaded { doc, .. } => path_of(doc).map(|p| vec![p]),
        BackendEvent::Ide(IdeEvent::DocPatched { doc, .. }) => path_of(doc).map(|p| vec![p]),
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            Some([created, modified, removed].into_iter().flatten().map(|p| p.0.clone()).collect())
        }
        BackendEvent::Ide(
            IdeEvent::WorkspaceEditApplied { .. } | IdeEvent::ProjectTrustChanged { trusted: true, .. },
        )
        | BackendEvent::Refactored { .. } => None,
        // What a server said while it loaded may have missed usages.
        BackendEvent::Ide(IdeEvent::LanguageServer { name, status, .. }) if SERVERS.contains(&name.as_str()) => {
            let busy = matches!(status, ServerStatus::Busy | ServerStatus::Starting);
            let check = &mut view.csharp_unused;
            let settled = check.loading && !busy;
            check.loading = busy && (check.loading || !check.asking);
            if !settled {
                return;
            }
            Some(Vec::new())
        }
        BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => return schedule(view, cx),
        _ => return,
    };
    let sources = changed.map(|paths| paths.into_iter().filter(|p| is_source(p)).collect::<Vec<_>>());
    let project_file = |p: &PathBuf| {
        let extension = p.extension().unwrap_or_default();
        ["csproj", "props", "targets", "sln", "slnx"].iter().any(|e| extension.eq_ignore_ascii_case(e))
    };
    let settled = matches!(event, BackendEvent::Ide(IdeEvent::LanguageServer { .. }));
    match sources {
        Some(paths) if paths.is_empty() && !settled => return,
        Some(paths) if paths.iter().any(project_file) => view.csharp_unused.forget(None),
        sources => view.csharp_unused.forget(sources.as_deref()),
    }
    schedule(view, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn found(name: &str, usage: CsharpUsage) -> CsharpTypeUse {
        let key = format!("class {name} 0");
        CsharpTypeUse { key, kind: "class".into(), name: name.into(), at: Default::default(), usage }
    }

    #[test]
    fn a_verdict_lasts_until_a_change_could_alter_it() {
        let by = |p: &str| CsharpUsage::Used { by: Some(PathBuf::from(p).into()) };
        let mut check = Check::default();
        let all = [found("A", by("/p/a.cs")), found("B", CsharpUsage::Unused), found("C", CsharpUsage::NotAsked)];
        assert!(!check.merge(&all), "C is left");
        assert!(check.merge(&[found("A", CsharpUsage::NotAsked), found("C", by("/p/c.cs"))]));
        assert!(!check.known.contains_key("class B 0"), "B is gone from the file");
        check.merge(&all);
        check.forget(Some(&[PathBuf::from("/p/a.cs")]));
        assert_eq!(check.known.keys().collect::<Vec<_>>(), ["class C 0"]);
        check.merge(&all);
        check.forget(Some(&[PathBuf::from("/p/x.cs")]));
        assert!(check.known.contains_key("class A 0") && !check.known.contains_key("class B 0"));
        check.forget(None);
        assert!(check.known.is_empty());
        assert!(is_source(Path::new("/p/App.csproj")) && !is_source(Path::new("/p/obj/A.cs")));
    }
}
