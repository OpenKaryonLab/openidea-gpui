//! Import Tests from File: a saved test report (an export, or a CI job's JUnit XML) as a tab of its own. Nothing ran, so
//! the tab can't be rerun and its results are no gutter state.

use super::*;
use testtree::{IMPORTED as KIND, imported};

impl Run {
    /// Whether the tab shown ran something, which can be run again.
    pub(super) fn active_ran(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| !imported(&t.config))
    }

    pub fn pick_test_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(crate::locale::text("Import")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.import_tests(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Shows the test report at `path`.
    pub fn import_tests(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let project = self.key.clone();
        let file = path.clone();
        let read = cx.background_executor().spawn(async move {
            let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
            let report = crate::testimport::parse(&String::from_utf8_lossy(&bytes));
            let report = report.ok_or("The file is not a JUnit XML report or exported test results.")?;
            if report.results.roots.is_empty() {
                return Err("The report has no tests.".to_owned());
            }
            Ok(report)
        });
        cx.spawn(async move |this, cx| {
            let report = read.await;
            this.update(cx, |this, cx| {
                // The project was closed or switched meanwhile.
                if this.key != project {
                    return;
                }
                match report {
                    Ok(report) => this.show_imported(&path, report, cx),
                    Err(why) => {
                        let why = crate::locale::text(&why);
                        this.tell(crate::locale::message("Cannot import test results: {error}", "error", &why), cx)
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_imported(&mut self, path: &Path, report: crate::testimport::Imported, cx: &mut Context<Self>) {
        let crate::testimport::Imported { results, name, output } = report;
        let name = name.unwrap_or_else(|| path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let root = self.key.as_ref().map(|k| k.0.clone());
        self.serial += 1;
        let serial = self.serial;
        let config = RunConfig {
            id: format!("{KIND}:{serial}"),
            name: name.clone(),
            kind: KIND.into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let failed = results.counts().failed > 0;
        let whole = output.into_iter().chain(results.roots.iter().flat_map(|&r| results.output(r)));
        let whole: String = whole.flat_map(|line| [line, "\r\n".to_owned()]).collect();
        let (sink, feed) = pipe();
        let id = Rc::new(Cell::new(None::<RunId>));
        let view = self.output_view(id.clone(), feed, false, root.clone(), cx);
        sink.try_send(whole);
        let (shared, wake) = testtree::Shared::in_dir(&config, root.as_deref());
        shared.lock().unwrap().results = results;
        let data = self.backend.dirs.data.clone();
        let panel = cx.new(|cx| TestPanel::new(shared.clone(), wake, config.clone(), data, cx));
        let base = root.clone();
        let sub = cx.subscribe(&panel, move |this, _, event: &TestEvt, cx| match event {
            TestEvt::Jump { target, focus } => {
                let link = Link::File { start: 0, end: 0, target: target.clone() };
                open_link_with(link, *focus, &this.workspace, this.window.get(), &this.backend, base.clone(), cx);
            }
            TestEvt::ShowDiff { name, comparison } => {
                show_values(&this.workspace, this.window.get(), name, comparison.clone(), cx)
            }
            _ => cx.notify(),
        });
        let (san_feed, _, woken) = sanitizers::feed(root.clone(), root);
        let san_panel = cx.new(|cx| SanitizerPanel::new(san_feed.clone(), woken, cx));
        let san_sub = cx.subscribe(&san_panel, |_, _, _: &SanitizerEvent, cx| cx.notify());
        self.tabs.push(RunTab {
            automatic: None,
            xcode_session: None,
            xcresult: None,
            flutter: None,
            device: None,
            view,
            id,
            config,
            serial,
            exit: Some(Some(i32::from(failed))),
            stopping: false,
            stops: 0,
            started: std::time::SystemTime::now(),
            tests: Some((shared, panel, sub)),
            cargo_rerun: None,
            rundir: None,
            doctest_output: None,
            output: Default::default(),
            first_failure: None,
            sanitizers: (san_feed, san_panel, san_sub),
            show_sanitizers: false,
            console: Console::default(),
            unity: None,
        });
        self.active = self.tabs.len() - 1;
        self.trace_at = None;
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Run, cx)).ok();
        });
        cx.notify();
    }
}
