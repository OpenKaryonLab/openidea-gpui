//! The application menus. A menu item is available while some view in the focus path handles its
//! action, so actions that cannot run now are simply not handled (and the menu disables them).

use crate::actions::*;
use crate::everywhere::SearchEverywhere;
use crate::find::{FindInFile, ReplaceInFile};
use crate::lsp::{FindReferences, FormatDocument, RenameSymbol};
use crate::quick::{GoToLine, OpenClass, OpenFile, OpenSymbol};
use crate::search::FindInFiles;
use crate::workspace::{
    CloseTab, NewWindow, NextTab, OpenFolder, OpenInNewWindow, PrevTab, Quit, ReopenClosedTab, Save, SaveAll, ToolId,
    Workspace,
};
use gpui_kit::component::input::{Copy, Cut, GoToDefinition, Paste, Redo, SelectAll, ShowCompletions, Undo};
use gpui_kit::*;

actions!(
    menu,
    [
        ViewProject,
        ViewFind,
        ViewCommit,
        ViewGit,
        ViewProblems,
        ViewTodo,
        ViewGitHubActions,
        ViewPullRequests,
        ViewLogcat,
        ViewStructure,
        ViewBookmarks,
        ViewTerminal,
        DetachTerminal,
        DockTerminal,
        ImportJetBrainsSettings,
        RenameProject,
        SaveContext,
        RestoreContext,
        DeleteContext,
        UndoContext,
        ViewRun,
        ViewDebug,
        RunSelected,
        FlutterChooseDevice,
        FlutterRestartDaemon,
        FlutterAttach,
        AndroidAttach,
        FlutterHotReload,
        FlutterHotRestart,
        FlutterDebugHotReload,
        FlutterDebugHotRestart,
        FlutterApk,
        FlutterBundle,
        FlutterWeb,
        FlutterIos,
        FlutterXcode,
        FlutterStudio,
        FlutterGet,
        FlutterUpgrade,
        FlutterOutdated,
        FlutterDoctor,
        FlutterDevTools,
        FlutterProperties,
        FlutterInspector,
        FlutterExtensions,
        FlutterDeepLinks,
        FlutterWidgetPreview,
        RunContext,
        DebugContext,
        StopSelected,
        BuildProject,
        XcodeClean,
        XcodeDelete,
        XcodeRegenerate,
        XcodeCheck,
        PodInstall,
        PodUpdate,
        SwiftResolvePackages,
        SwiftUpdatePackages,
        RebuildProject,
        InstallCMake,
        ImportIdeaRuns,
        AutoRerunTests,
        ReloadCMakeProject,
        ResetCMakeCache,
        GenerateCompilationDatabase,
        RunWithValgrindMemcheck,
        OpenCoreDump,
        NewConfiguration,
        EditConfiguration,
        DeleteConfiguration,
        GitRefresh,
        GitFetch,
        GitPull,
        GitPush,
        GitInit,
        GitCommit,
        GitShowHistory,
        GitShowHistoryForSelection,
        GitCompareWithRevision,
        SvnUpdate,
        SvnIgnore,
        SvnLock,
        SvnUnlock,
        SvnProperties,
        SvnCreateLine,
        SvnMergeFrom,
        SvnRelocate,
        SvnCleanup,
        SvnIncoming,
        SvnWorkingCopies,
        SvnBrowse,
        GitCommitAndPush,
        GitGenerateCommitMessage,
        GitBranches,
        GitManageRemotes,
        GitHubAccounts,
        GitHubIssues,
        GetFromVcs,
        RemoteDevelopment,
        ReopenInContainer,
        ReconnectRemote,
        ViewPorts,
        GitShareGitHub,
        GitCreatePatch,
        GitApplyPatch,
        GitApplyPatchClipboard,
        LocalHistoryShow,
        LocalHistoryShowForSelection,
        LocalHistoryPutLabel,
        RecentChanges,
        ToggleCompactMode,
        RustTestRunner,
        RustExternalLinter,
    ]
);

/// Handlers for the actions that act on the workspace; each exists only while it can run.
pub fn attach(mut root: Div, ws: &Workspace, cx: &Context<Workspace>) -> Div {
    macro_rules! on {
        ($cond:expr, $action:ty, |$this:ident, $window:tt, $cx:ident| $body:expr) => {
            if $cond {
                root = root.on_action(cx.listener(|$this, _: &$action, $window, $cx| $body));
            }
        };
    }
    on!(ws.active_editor(cx).is_some(), crate::filetypes::OverrideFileType, |this, window, cx| this
        .override_file_type(window, cx));
    if ws.active_editor(cx).is_some() {
        macro_rules! forward {
            ($($action:ty),*) => {
                $(root = root.on_action(cx.listener(|this, a: &$action, window, cx| this.forward_to_editor(a, window, cx)));)*
            };
        }
        forward!(
            Undo,
            Redo,
            FindInFile,
            ReplaceInFile,
            FormatDocument,
            crate::reformat::ReformatFile,
            ReformatChangedText,
            RenameSymbol,
            FindReferences,
            crate::fileusages::FindUsagesInFile,
            GoToDefinition,
            crate::lsp::GotoSourceDefinition,
            crate::lsp::GotoProjectConfig,
            crate::lsp::OpenTsServerLog,
            crate::lsp::RestartTypeScriptService,
            ShowCompletions,
            DuplicateLine,
            DeleteLine,
            MoveLineUp,
            MoveLineDown,
            MoveStatementUp,
            MoveStatementDown,
            CommentLine,
            CommentBlock,
            ExtendSelection,
            ShrinkSelection,
            AddNextOccurrence,
            SelectAllOccurrences,
            crate::templates::InsertLiveTemplate,
            crate::templates::SurroundWith,
            crate::templates::SurroundWithLiveTemplate,
            OptimizeImports,
            RearrangeCode,
            crate::actions::RemoveUnusedImports,
            crate::actions::AddMissingImports,
            crate::actions::FixAllProblems,
            crate::actions::FixEslintProblems,
            crate::actions::ReformatWithPrettier,
            JoinLines,
            ToggleCase,
            CycleCase,
            crate::actions::CompleteStatement,
            crate::actions::Unwrap,
            crate::actions::NextEditPoint,
            crate::actions::PreviousEditPoint,
            crate::actions::FillParagraph,
            crate::actions::MoveElementLeft,
            crate::actions::MoveElementRight,
            StartNewLine,
            PasteFromHistory,
            CopyReference,
            CopyPathWithLineNumber,
            CopyAbsolutePathWithLineNumber,
            TextStart,
            TextEnd,
            TextStartWithSelection,
            TextEndWithSelection,
            crate::actions::NextWordInDifferentHumpsMode,
            crate::actions::PreviousWordInDifferentHumpsMode,
            crate::actions::NextWordInDifferentHumpsModeWithSelection,
            crate::actions::PreviousWordInDifferentHumpsModeWithSelection,
            crate::actions::DeleteToWordStartInDifferentHumpsMode,
            crate::actions::DeleteToWordEndInDifferentHumpsMode
        );
        let rust = ws.active_editor(cx).is_some_and(|v| {
            let v = v.read(cx);
            v.language == "rust" && !v.read_only
        });
        on!(rust, crate::jsonstructs::PasteJsonAsStructs, |this, window, cx| {
            if let Some(view) = this.active_editor(cx) {
                let lang = crate::jsonrust::Rust::for_file(&view.read(cx).path);
                crate::jsonstructs::open(this, view, Box::new(lang), window, cx);
            }
        });
        let go = ws.active_editor(cx).is_some_and(|v| {
            let v = v.read(cx);
            v.language == "go" && !v.read_only
        });
        on!(go, crate::gojson::JsonToGoStruct, |this, window, cx| {
            if let Some(view) = this.active_editor(cx) {
                let lang = crate::gojson::Go::new(&view.read(cx).text(cx));
                crate::jsonstructs::open(this, view, Box::new(lang), window, cx);
            }
        });
        let go = ws.active_editor(cx).is_some_and(|v| v.read(cx).language == "go");
        on!(go, crate::goplayground::OpenInGoPlayground, |this, window, cx| {
            if let Some(view) = this.active_editor(cx) {
                let snippet = crate::goplayground::snippet_of(view.read(cx), cx);
                crate::goplayground::share(&this.backend().clone(), snippet, &this.overlay().clone(), window, cx);
            }
        });
    }
    let markup = ws.active_editor(cx).is_some_and(|v| {
        let v = v.read(cx);
        crate::entities::supported(&v.language) && !v.read_only
    });
    on!(markup, EscapeEntities, |this, window, cx| this.forward_to_editor(&EscapeEntities, window, cx));
    let xml = ws.active_editor(cx).is_some_and(|v| v.read(cx).language == "xml" && !v.read(cx).read_only);
    on!(xml, crate::xmldtd::GenerateDtd, |this, window, cx| {
        if let Some(view) = this.active_editor(cx) {
            view.update(cx, |v, cx| v.generate_dtd(window, cx));
        }
    });
    macro_rules! tabs {
        ($($action:ident $at:expr),*) => {$(
            on!(true, crate::workspace::$action, |this, _, cx| this.editors().update(cx, |a, cx| a.go_to_tab($at, cx)));
        )*};
    }
    tabs!(
        GoToTab1 Some(0), GoToTab2 Some(1), GoToTab3 Some(2), GoToTab4 Some(3), GoToTab5 Some(4), GoToTab6 Some(5),
        GoToTab7 Some(6), GoToTab8 Some(7), GoToTab9 Some(8), GoToLastTab None
    );
    let project = ws.project().map(|p| p.trusted);
    let (run, configured, running) = ws.run_state(cx);
    let in_repo = ws.in_repo(cx);
    on!(true, ViewProject, |this, window, cx| this.open_tool(ToolId::Project, window, cx));
    on!(true, ViewFind, |this, window, cx| this.open_tool(ToolId::Search, window, cx));
    on!(true, ViewCommit, |this, window, cx| this.open_tool(ToolId::Commit, window, cx));
    on!(true, ViewGit, |this, window, cx| this.open_tool(ToolId::Git, window, cx));
    on!(true, crate::services::ViewServices, |this, window, cx| this.open_tool(ToolId::Services, window, cx));
    on!(true, ViewProblems, |this, window, cx| this.open_tool(ToolId::Problems, window, cx));
    on!(true, ViewTodo, |this, window, cx| this.open_tool(ToolId::Todo, window, cx));
    on!(true, crate::db::ViewDatabase, |this, window, cx| this.open_tool(ToolId::Database, window, cx));
    on!(true, crate::deploy::BrowseRemoteHost, |this, window, cx| this.open_tool(ToolId::RemoteHost, window, cx));
    on!(true, crate::notebook::ShowJupyterVariables, |this, window, cx| {
        this.open_tool(ToolId::JupyterVariables, window, cx)
    });
    on!(true, crate::agent::ShowAgent, |this, window, cx| this.open_tool(ToolId::Agent, window, cx));
    on!(project == Some(true), crate::agent::NewTask, |this, window, cx| {
        this.show_tool(ToolId::Agent, cx);
        this.agent_panel().update(cx, |a, cx| a.new_task(window, cx))
    });
    on!(project == Some(true), crate::agent::AgentSettings, |this, window, cx| {
        this.show_tool(ToolId::Agent, cx);
        this.agent_panel().update(cx, |a, cx| a.open_settings(crate::agent::mcp::SettingsTab::Agents, window, cx))
    });
    on!(ws.agent_panel().read(cx).selected_task().is_some(), crate::agent::ExportConversation, |this, _, cx| {
        this.agent_panel().update(cx, |a, cx| {
            if let Some(task) = a.selected_task().map(|t| t.id.clone()) {
                a.export_markdown(&task, cx)
            }
        })
    });
    on!(true, crate::deploy::DeploymentConfiguration, |this, window, cx| this.deployment_configuration(window, cx));
    on!(project == Some(true), crate::deploy::UploadToDefaultServer, |this, window, cx| {
        this.upload_to_default_server(window, cx)
    });
    on!(project == Some(true), crate::deploy::CompareWithDeployed, |this, window, cx| {
        this.compare_with_deployed(false, window, cx)
    });
    on!(project == Some(true), crate::deploy::CompareWithDeployedOn, |this, window, cx| {
        this.compare_with_deployed(true, window, cx)
    });
    on!(project == Some(true), crate::deploy::StartSshSession, |this, window, cx| this.choose_ssh_session(window, cx));
    on!(project == Some(true), crate::deploy::SyncWithDeployed, |this, window, cx| this.sync_with_deployed(window, cx));
    on!(true, crate::pypackages::ShowPythonPackages, |this, window, cx| {
        this.open_tool(ToolId::PythonPackages, window, cx)
    });
    on!(project.is_some(), crate::endpoints::ViewEndpoints, |this, window, cx| {
        this.open_tool(ToolId::Endpoints, window, cx)
    });
    on!(project.is_some(), crate::endpoints::UrlActions, |this, window, cx| this.url_actions_at_caret(window, cx));
    on!(project.is_some(), crate::npmscripts::ShowNpmScripts, |this, window, cx| {
        this.open_tool(ToolId::NpmScripts, window, cx)
    });
    on!(project == Some(true), crate::installdeps::InstallDependencies, |this, _, cx| {
        crate::installdeps::start(this, None, cx)
    });
    on!(project.is_some(), crate::unittests::ShowUnitTests, |this, window, cx| {
        this.open_tool(ToolId::UnitTests, window, cx)
    });
    {
        use crate::unittests::{self as unit, Mode};
        let listed = {
            let panel = ws.unit_tests();
            let panel = panel.read(cx);
            (!panel.projects().is_empty(), panel.discovering())
        };
        macro_rules! unit_tests {
            ($action:ty, $mode:ident) => {
                on!(project == Some(true) && listed.0, $action, |this, _, cx| {
                    this.unit_tests().update(cx, |p, cx| p.start(Mode::$mode, cx))
                });
            };
        }
        unit_tests!(unit::RunUnitTests, Run);
        unit_tests!(unit::DebugUnitTests, Debug);
        unit_tests!(unit::RunUnitTestsWithCoverage, Coverage);
        on!(project == Some(true), unit::RefreshUnitTests, |this, _, cx| {
            this.unit_tests().update(cx, |p, cx| p.discover(true, cx))
        });
        on!(listed.1, unit::StopTestDiscovery, |this, _, cx| this.unit_tests().update(cx, |p, cx| p.stop(cx)));
    }
    on!(project == Some(true), crate::reqsync::SyncRequirements, |this, window, cx| {
        crate::reqsync::start(this, None, window, cx)
    });
    on!(project.is_some(), crate::python::ConfigurePythonInterpreter, |this, window, cx| {
        this.status_bar().clone().update(cx, |s, cx| s.show_interpreters(window.mouse_position(), cx))
    });
    on!(project.is_some(), crate::python::PythonInterpreterSettings, |this, window, cx| {
        // Opening the project settings file updates this workspace again.
        let bar = this.status_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |s, cx| s.interpreter_settings(window, cx)));
    });
    on!(project.is_some(), crate::pyconsole::ShowPythonConsole, |this, window, cx| {
        this.open_tool(ToolId::PythonConsole, window, cx)
    });
    on!(true, crate::plots::ShowPlots, |this, window, cx| this.open_tool(ToolId::Plots, window, cx));
    on!(ws.active_editor(cx).is_some(), crate::pyconsole::ExecuteSelectionInPythonConsole, |this, _, cx| {
        crate::pyconsole::execute_selection(this, cx)
    });
    on!(true, ViewGitHubActions, |this, window, cx| this.open_tool(ToolId::Actions, window, cx));
    on!(true, ViewPullRequests, |this, window, cx| this.open_tool(ToolId::PullRequests, window, cx));
    on!(ws.project().is_some(), crate::irb::RunIrbConsole, |this, _, cx| crate::irb::open(this, cx));
    on!(ws.active_editor(cx).is_some(), crate::irb::ExecuteSelectionInIrbConsole, |this, _, cx| {
        crate::irb::execute_selection(this, cx)
    });
    on!(ws.project().is_some(), crate::evcxr::RunRustConsole, |this, _, cx| crate::evcxr::open(this, cx));
    on!(ws.project().is_some(), crate::evcxr::RestartRustConsole, |this, _, cx| crate::evcxr::restart(this, cx));
    on!(ws.active_editor(cx).is_some(), crate::evcxr::ExecuteSelectionInRustConsole, |this, _, cx| {
        crate::evcxr::execute_selection(this, cx)
    });
    on!(project == Some(true), crate::android::SelectBuildVariant, |this, window, cx| {
        crate::android::select_variant(this, window, cx)
    });
    let emulator = ws.run_bar().read(cx).run().read(cx).chosen_emulator().map_or((false, false), |(_, on)| on);
    on!(emulator.0, crate::android::devices::LaunchEmulator, |this, _, cx| {
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.launch_avd(false, cx))
    });
    on!(emulator.0, crate::android::devices::ColdBootEmulator, |this, _, cx| {
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.launch_avd(true, cx))
    });
    on!(emulator.1, crate::android::devices::StopEmulator, |this, _, cx| {
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.stop_emulator(cx))
    });
    on!(project == Some(true), crate::android::devices::PairDevices, |this, window, cx| {
        crate::android::devices::pair(this, window, cx)
    });
    on!(project.is_some(), crate::android::preview::ShowAndroidPreview, |this, window, cx| {
        crate::android::preview::show(this, window, cx)
    });
    if let Some(preview) = crate::android::preview::current(ws, cx) {
        let busy = preview.read(cx).is_busy();
        on!(true, crate::android::preview::RefreshAndroidPreview, |this, _, cx| {
            if let Some(preview) = crate::android::preview::current(this, cx) {
                preview.update(cx, |p, cx| p.refresh(cx));
            }
        });
        on!(busy, crate::android::preview::CancelAndroidPreview, |this, _, cx| {
            if let Some(preview) = crate::android::preview::current(this, cx) {
                preview.update(cx, |p, cx| p.cancel(cx));
            }
        });
    }
    on!(project == Some(true), crate::javadoc::GenerateJavadoc, |this, window, cx| {
        crate::javadoc::open(this, window, cx)
    });
    on!(project == Some(true), crate::jshell::ShowJshellConsole, |this, window, cx| {
        crate::jshell::open(this, window, cx)
    });
    on!(true, crate::lspconsole::ViewLspConsole, |this, window, cx| this.open_tool(ToolId::LspConsole, window, cx));
    on!(true, crate::lspconsole::ToggleTrace, |this, _, cx| {
        this.lsp_console().update(cx, |p, cx| {
            let on = !p.tracing();
            p.set_tracing(on, cx)
        })
    });
    on!(true, crate::lspconsole::ClearTrace, |this, _, cx| this.lsp_console().update(cx, |p, cx| p.clear(cx)));
    on!(true, ViewLogcat, |this, window, cx| this.open_tool(ToolId::Logcat, window, cx));
    on!(true, ViewBookmarks, |this, window, cx| this.open_tool(ToolId::Bookmarks, window, cx));
    let editing = ws.active_editor(cx).is_some();
    on!(editing, crate::recorder::StartRecordingMacro, |this, window, cx| this.start_macro(window, cx));
    on!(true, crate::recorder::StopRecordingMacro, |this, _, cx| this.stop_macro(cx));
    on!(editing, crate::recorder::PlayLastMacro, |this, window, cx| this.play_macro(None, window, cx));
    on!(true, crate::recorder::NameLastMacro, |this, window, cx| this.name_macro(window, cx));
    root = root
        .on_action(cx.listener(|this, a: &crate::recorder::NamedMacro, window, cx| this.named_macro(a, window, cx)))
        .on_action(
            cx.listener(|this, image: &crate::services::image::PullImage, window, cx| {
                this.pull_image(image, window, cx)
            }),
        )
        .on_action(cx.listener(|this, a: &crate::quicklists::ShowQuickList, window, cx| {
            this.show_quick_list(&a.id, window, cx)
        }));
    on!(true, CompareFiles, |this, window, cx| this.choose_comparison(window, cx));
    on!(editing, CompareWithClipboard, |this, window, cx| this.compare_clipboard(window, cx));
    on!(editing, crate::bookmarks::ToggleBookmark, |this, _, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.toggle_at_caret(None, cx))
    });
    on!(editing, crate::bookmarks::ToggleBookmarkWithMnemonic, |this, window, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.ask_mnemonic(window, cx))
    });
    on!(editing, crate::bookmarks::RenameBookmarkAtCaret, |this, window, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.rename_at_caret(window, cx))
    });
    on!(!ws.editors().read(cx).tabs().is_empty(), crate::bookmarks::BookmarkOpenTabs, |this, window, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.bookmark_open_tabs(window, cx))
    });
    on!(true, crate::bookmarks::ShowBookmarks, |this, window, cx| this.show_bookmarks_popup(window, cx));
    on!(editing, crate::hierarchy::TypeHierarchy, |this, window, cx| {
        this.show_hierarchy(crate::hierarchy::Mode::Type, window, cx)
    });
    on!(editing, crate::hierarchy::CallHierarchy, |this, window, cx| {
        this.show_hierarchy(crate::hierarchy::Mode::Call, window, cx)
    });
    on!(editing, crate::hierarchy::MethodHierarchy, |this, window, cx| {
        this.show_hierarchy(crate::hierarchy::Mode::Method, window, cx)
    });
    macro_rules! mnemonics {
        ($($toggle:ident $goto:ident $c:literal),*) => {$(
            on!(editing, crate::bookmarks::$toggle, |this, _, cx| {
                this.bookmarks_panel().update(cx, |b, cx| b.toggle_at_caret(Some($c), cx))
            });
            on!(true, crate::bookmarks::$goto, |this, window, cx| {
                this.bookmarks_panel().update(cx, |b, cx| b.goto_mnemonic($c, window, cx))
            });
        )*};
    }
    mnemonics!(
        ToggleMnemonic0 GotoMnemonic0 '0', ToggleMnemonic1 GotoMnemonic1 '1', ToggleMnemonic2 GotoMnemonic2 '2',
        ToggleMnemonic3 GotoMnemonic3 '3', ToggleMnemonic4 GotoMnemonic4 '4', ToggleMnemonic5 GotoMnemonic5 '5',
        ToggleMnemonic6 GotoMnemonic6 '6', ToggleMnemonic7 GotoMnemonic7 '7', ToggleMnemonic8 GotoMnemonic8 '8',
        ToggleMnemonic9 GotoMnemonic9 '9'
    );
    on!(true, ViewStructure, |this, window, cx| this.open_tool(ToolId::Structure, window, cx));
    on!(ws.active_editor(cx).is_some(), crate::exporthtml::ExportToHtml, |this, window, cx| {
        this.export_to_html(window, cx)
    });
    let markdown = ws.active_editor(cx).is_some_and(|v| crate::mdexport::applies(&v.read(cx).path));
    on!(markdown, crate::mdexport::ExportMarkdown, |this, window, cx| this.export_markdown(window, cx));
    on!(ws.project().is_some(), SaveContext, |this, window, cx| this.save_context(window, cx));
    on!(ws.project().is_some(), RestoreContext, |this, window, cx| this.pick_context(false, window, cx));
    on!(ws.project().is_some(), DeleteContext, |this, window, cx| this.pick_context(true, window, cx));
    on!(ws.can_undo_context(), UndoContext, |this, window, cx| this.undo_context(window, cx));
    on!(ws.project().is_some() && ws.detached_terminal().is_none(), DetachTerminal, |this, window, cx| {
        this.detach_terminal(window, cx)
    });
    on!(ws.detached_terminal().is_some(), DockTerminal, |this, window, cx| this.dock_terminal(window, cx));
    on!(true, ViewTerminal, |this, window, cx| this.open_tool(ToolId::Terminal, window, cx));
    on!(true, ViewRun, |this, window, cx| this.open_tool(ToolId::Run, window, cx));
    on!(true, ViewDebug, |this, window, cx| this.open_tool(ToolId::Debug, window, cx));
    let flutter = project == Some(true) && ws.run_bar().read(cx).run().read(cx).flutter_config().is_some();
    on!(flutter, FlutterChooseDevice, |this, _, cx| {
        let bar = this.run_bar().clone();
        cx.defer(move |cx| bar.update(cx, |b, cx| b.toggle_menu(crate::run::Menu::Devices, cx)));
    });
    on!(flutter, FlutterRestartDaemon, |this, _, cx| {
        let r = this.run_bar().read(cx).run().clone();
        r.update(cx, |r, cx| r.load_devices(true, cx));
    });
    let android =
        project == Some(true) && ws.run_bar().read(cx).run().read(cx).configs().iter().any(|c| c.kind == "android");
    on!(android, AndroidAttach, |this, window, cx| crate::android::attach::choose(this, window, cx));
    on!(flutter, FlutterAttach, |this, _, cx| {
        crate::flutter::attach(this, cx);
    });
    on!(flutter, FlutterHotReload, |this, _, cx| {
        let target = this.run_bar().read(cx).run().clone();
        target.update(cx, |d, cx| d.flutter_restart(false, false, cx));
    });
    on!(flutter, FlutterHotRestart, |this, _, cx| {
        let target = this.run_bar().read(cx).run().clone();
        target.update(cx, |d, cx| d.flutter_restart(true, false, cx));
    });
    on!(flutter, FlutterDebugHotReload, |this, _, cx| {
        let target = this.debugger();
        target.update(cx, |d, cx| d.flutter_restart(false, false, cx));
    });
    on!(flutter, FlutterDebugHotRestart, |this, _, cx| {
        let target = this.debugger();
        target.update(cx, |d, cx| d.flutter_restart(true, false, cx));
    });
    on!(flutter, FlutterApk, |this, _, cx| {
        crate::flutter::Command::Apk.run(this, cx);
    });
    on!(flutter, FlutterBundle, |this, _, cx| {
        crate::flutter::Command::Bundle.run(this, cx);
    });
    on!(flutter, FlutterWeb, |this, _, cx| {
        crate::flutter::Command::Web.run(this, cx);
    });
    on!(flutter && cfg!(target_os = "macos"), FlutterIos, |this, _, cx| {
        crate::flutter::Command::Ios.run(this, cx);
    });
    on!(flutter && cfg!(target_os = "macos"), FlutterXcode, |this, _, cx| {
        crate::flutter::Command::Xcode.run(this, cx);
    });
    on!(flutter && cfg!(any(target_os = "macos", target_os = "linux")), FlutterStudio, |this, _, cx| {
        crate::flutter::Command::Studio.run(this, cx);
    });
    on!(flutter, FlutterGet, |this, _, cx| {
        crate::flutter::Command::Get.run(this, cx);
    });
    on!(flutter, FlutterUpgrade, |this, _, cx| {
        crate::flutter::Command::Upgrade.run(this, cx);
    });
    on!(flutter, FlutterOutdated, |this, _, cx| {
        crate::flutter::Command::Outdated.run(this, cx);
    });
    on!(flutter, FlutterDoctor, |this, _, cx| {
        crate::flutter::Command::Doctor.run(this, cx);
    });
    on!(flutter, FlutterProperties, |this, window, cx| this.open_tool(ToolId::FlutterProperties, window, cx));
    on!(flutter, FlutterDevTools, |this, _, cx| {
        crate::flutter::open_devtools(this, "", cx);
    });
    on!(flutter, FlutterInspector, |this, _, cx| {
        crate::flutter::open_devtools(this, "inspector", cx);
    });
    on!(flutter, FlutterExtensions, |this, _, cx| {
        crate::flutter::open_devtools(this, "extensions", cx);
    });
    on!(flutter, FlutterDeepLinks, |this, _, cx| {
        crate::flutter::open_devtools(this, "deepLinks", cx);
    });
    on!(flutter, FlutterWidgetPreview, |this, _, cx| {
        crate::flutter::open_devtools(this, "widget-preview", cx);
    });
    on!(run, RunSelected, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |_, cx| bar.update(cx, |b, cx| b.start(cx)))
    });
    on!(project == Some(true), crate::venv::CreateVirtualEnvironment, |this, window, cx| {
        let bar = this.status_bar().clone();
        bar.update(cx, |b, cx| b.create_venv(window, cx))
    });
    on!(project == Some(true), BuildProject, |this, _, cx| {
        let cmake = this.selected_cmake_build(cx);
        this.build().update(cx, |b, cx| b.start(ide_build::compile::BuildKind::Build, cmake, cx));
    });
    on!(project == Some(true), RebuildProject, |this, _, cx| {
        let cmake = this.selected_cmake_build(cx);
        this.build().update(cx, |b, cx| b.start(ide_build::compile::BuildKind::Rebuild, cmake, cx));
    });
    on!(configured, crate::coverage::RunWithCoverage, |this, _, cx| crate::coverage::run_selected(this, cx));
    on!(configured, crate::profiler::RunWithProfiler, |this, _, cx| {
        crate::profiler::run_selected(this, ide_profiler::ProfileMode::Cpu, cx)
    });
    on!(configured, crate::profiler::ProfileAllocations, |this, _, cx| {
        crate::profiler::run_selected(this, ide_profiler::ProfileMode::Allocations, cx)
    });
    let dotnet = crate::dotnetdiag::target(ws, cx).is_some();
    on!(dotnet, crate::dotnetdiag::ShowDotnetCounters, |this, _, cx| {
        if let Some((target, name)) = crate::dotnetdiag::target(this, cx) {
            crate::dotnetdiag::show_counters(this, target, &name, cx)
        }
    });
    on!(dotnet, crate::dotnetdiag::CaptureDotnetHeapSnapshot, |this, window, cx| {
        if let Some((target, name)) = crate::dotnetdiag::target(this, cx) {
            crate::dotnetdiag::capture_heap(this, target, &name, window, cx)
        }
    });
    {
        use crate::unity::{AddUnityPackage, PauseInUnity, PlayInUnity, RefreshUnityAssets, StepInUnity};
        let bar = ws.unity().read(cx);
        let (play, pause) = (bar.command(&PlayInUnity).is_ok(), bar.command(&PauseInUnity).is_ok());
        let (step, refresh) = (bar.command(&StepInUnity).is_ok(), bar.connected());
        let package = bar.can_add_package();
        on!(play, PlayInUnity, |this, _, cx| this.unity().clone().update(cx, |u, cx| u.run(&PlayInUnity, cx)));
        on!(pause, PauseInUnity, |this, _, cx| this.unity().clone().update(cx, |u, cx| u.run(&PauseInUnity, cx)));
        on!(step, StepInUnity, |this, _, cx| this.unity().clone().update(cx, |u, cx| u.run(&StepInUnity, cx)));
        on!(refresh, RefreshUnityAssets, |this, _, cx| {
            this.unity().clone().update(cx, |u, cx| u.run(&RefreshUnityAssets, cx))
        });
        on!(bar.can_recompile(), crate::unity::RecompileUnityScripts, |this, _, cx| {
            this.unity().clone().update(cx, |u, cx| u.recompile(cx))
        });
        let (tests, filtered, console) = (bar.can_test(), !bar.test_filter().is_empty(), bar.trusted());
        let unity = bar.is_unity();
        on!(tests, crate::unity::RunUnityEditModeTests, |this, _, cx| {
            crate::unity::run_tests(this, ide_core::event::UnityTestMode::EditMode, cx)
        });
        on!(tests, crate::unity::RunUnityPlayModeTests, |this, _, cx| {
            crate::unity::run_tests(this, ide_core::event::UnityTestMode::PlayMode, cx)
        });
        on!(unity, crate::unity::FilterUnityTests, |this, window, cx| crate::unity::filter_tests(this, window, cx));
        on!(filtered, crate::unity::ClearUnityTestFilter, |this, _, cx| {
            this.unity().clone().update(cx, |u, cx| u.set_test_filter("", cx))
        });
        on!(console, crate::unity::ShowUnityConsole, |this, _, cx| crate::unity::show_console(this, cx));
        on!(unity, crate::unitymodel::ShowUnityProjectModel, |this, _, cx| {
            crate::unitymodel::show(this, cx);
        });
        on!(package, AddUnityPackage, |this, _, cx| this.unity().clone().update(cx, |u, cx| u.add_package(cx)));
    }
    on!(project.is_some(), crate::profiler::OpenProfilerSnapshot, |this, window, cx| {
        crate::profiler::pick_snapshot(this, window, cx)
    });
    on!(project.is_some(), crate::debug::OpenHeapSnapshot, |this, _, cx| {
        this.debugger().update(cx, |d, cx| d.open_heap_snapshot(cx))
    });
    on!(project.is_some(), crate::run::ImportTests, |this, window, cx| {
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.pick_test_report(window, cx))
    });
    on!(project.is_some(), crate::coverage::ImportCoverageReport, |this, window, cx| {
        this.show_tool(ToolId::Coverage, cx);
        this.coverage().update(cx, |c, cx| c.pick_import(window, cx))
    });
    let covered = ws.active_editor(cx).is_some_and(|editor| {
        let view = editor.read(cx);
        crate::coverage::covered_stripe(view, view.cursor(cx).line as usize, cx).is_some()
    });
    on!(covered, crate::coverage::ShowCoveringTests, |this, _, cx| crate::coverage::show_covering_tests(this, cx));
    let shown = ws.coverage().read(cx);
    on!(shown.active().is_some(), crate::coverage::GenerateCoverageReport, |this, _, cx| {
        let ws = cx.entity().downgrade();
        this.coverage().update(cx, |c, cx| c.pick_report(ws, cx))
    });
    on!(shown.active().is_some() && shown.visible(), crate::coverage::HideCoverage, |this, _, cx| {
        this.coverage().update(cx, |c, cx| c.set_visible(false, cx))
    });
    on!(shown.active().is_some() && !shown.visible(), crate::coverage::ShowCoverage, |this, _, cx| {
        this.show_tool(ToolId::Coverage, cx);
        this.coverage().update(cx, |c, cx| c.set_visible(true, cx))
    });
    let xcode = project == Some(true) && ws.run_bar().read(cx).run().read(cx).has_xcode();
    macro_rules! xcode_action {
        ($action:ty, $op:ident) => {
            on!(xcode, $action, |this, window, cx| {
                let run = this.run_bar().read(cx).run().clone();
                window.defer(cx, move |_, cx| {
                    run.update(cx, |r, cx| r.xcode_action(crate::run::xcode::Operation::$op, cx));
                });
            });
        };
    }
    xcode_action!(XcodeClean, Clean);
    xcode_action!(XcodeDelete, Delete);
    xcode_action!(XcodeRegenerate, Regenerate);
    xcode_action!(XcodeCheck, Check);
    xcode_action!(PodInstall, Install);
    xcode_action!(PodUpdate, Update);
    on!(project == Some(true), SwiftResolvePackages, |this, _, cx| {
        this.swift_package(crate::swift::PackageOperation::Resolve, None, cx)
    });
    on!(project == Some(true), SwiftUpdatePackages, |this, _, cx| {
        this.swift_package(crate::swift::PackageOperation::Update, None, cx)
    });
    macro_rules! dotnet_action {
        ($action:ident, $command:ident) => {
            on!(project == Some(true), crate::dotnetcmds::$action, |this, window, cx| {
                crate::dotnetcmds::run(this, crate::dotnetcmds::Command::$command, None, window, cx)
            });
        };
    }
    dotnet_action!(DotnetFormat, Format);
    dotnet_action!(DotnetFormatVerify, Verify);
    dotnet_action!(DotnetPublish, Publish);
    dotnet_action!(RunT4Template, T4);
    dotnet_action!(AddMigration, AddMigration);
    dotnet_action!(RemoveMigration, RemoveMigration);
    dotnet_action!(ListMigrations, ListMigrations);
    dotnet_action!(UpdateDatabase, UpdateDatabase);
    dotnet_action!(ManageUserSecrets, Secrets);
    let cmake = project == Some(true) && ws.run_bar().read(cx).run().read(cx).has_cmake();
    on!(cmake, InstallCMake, |this, window, cx| {
        this.show_tool(ToolId::Run, cx);
        let run = this.run_bar().read(cx).run().clone();
        window.defer(cx, move |window, cx| run.update(cx, |r, cx| r.cmake_install(window, cx)));
    });
    on!(project == Some(true), ImportIdeaRuns, |this, window, cx| {
        let run = this.run_bar().read(cx).run().clone();
        window.defer(cx, move |window, cx| run.update(cx, |r, cx| r.import_idea(window, cx)));
    });
    let auto = project == Some(true) && ws.run_bar().read(cx).run().read(cx).can_auto_run();
    on!(auto, AutoRerunTests, |this, window, cx| {
        let run = this.run_bar().read(cx).run().clone();
        window.defer(cx, move |window, cx| run.update(cx, |r, cx| r.auto_prompt(window, cx)));
    });
    on!(cmake, ReloadCMakeProject, |this, _, cx| {
        this.show_tool(ToolId::Run, cx);
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.reload_cmake(false, cx));
    });
    on!(cmake, ResetCMakeCache, |this, _, cx| {
        this.show_tool(ToolId::Run, cx);
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.reload_cmake(true, cx));
    });
    let makefile = project == Some(true) && ws.run_bar().read(cx).run().read(cx).has_makefile();
    on!(makefile, GenerateCompilationDatabase, |this, _, cx| {
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.generate_compile_database(cx));
    });
    // Valgrind does not run on current macOS.
    let native = cfg!(target_os = "linux")
        && project == Some(true)
        && ws.run_bar().read(cx).run().read(cx).selected_config().is_some_and(crate::valgrind::supports);
    on!(native, RunWithValgrindMemcheck, |this, _, cx| {
        this.show_tool(ToolId::Run, cx);
        this.run_bar().read(cx).run().clone().update(cx, |r, cx| r.run_with_valgrind(cx));
    });
    on!(project == Some(true), OpenCoreDump, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.open_core_dump(window, cx)))
    });
    on!(running, StopSelected, |this, _, cx| this.run_bar().update(cx, |b, cx| b.stop(cx)));
    on!(project == Some(true), RustTestRunner, |this, window, cx| this.choose_rust_test_runner(window, cx));
    on!(project == Some(true), RustExternalLinter, |this, window, cx| this.choose_rust_linter(window, cx));
    on!(project == Some(true), NewConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)))
    });
    on!(configured, EditConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.edit(false, window, cx)))
    });
    on!(configured, DeleteConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.ask_delete(window, cx)))
    });
    on!(in_repo, GitRefresh, |this, _, cx| this.git(cx).update(cx, |g, cx| g.refresh(cx)));
    on!(in_repo, GitFetch, |this, _, cx| this.git(cx).update(cx, |g, cx| g.fetch(cx)));
    on!(in_repo, GitPull, |this, window, cx| this.git(cx).update(cx, |g, cx| g.update_project(window, cx)));
    on!(in_repo, GitPush, |this, window, cx| this.sync_dialog().update(cx, |d, cx| d.open_push(window, cx)));
    on!(in_repo, GitManageRemotes, |this, window, cx| {
        let git = this.git(cx);
        window.defer(cx, move |window, cx| {
            crate::git::open_remotes(git, window, cx);
        });
    });
    on!(true, ViewPorts, |this, window, cx| this.open_tool(ToolId::Ports, window, cx));
    let lost = ws.remote().is_some_and(|s| !s.read(cx).is_connected());
    on!(lost, ReconnectRemote, |this, _, cx| {
        if let Some(session) = this.remote().cloned() {
            session.update(cx, |s, cx| s.reconnect(None, cx));
        }
    });
    on!(true, RemoteDevelopment, |_this, _, cx| crate::remote::open(cx));
    on!(project == Some(true), ReopenInContainer, |this, _, cx| {
        if let Some(project) = this.project() {
            crate::remote::reopen_container(project.root.clone(), cx);
        }
    });
    on!(true, GetFromVcs, |this, window, cx| {
        if !this.elsewhere(cx) {
            this.get_from_vcs(window, cx);
        }
    });
    on!(project.is_some(), GitShareGitHub, |this, window, cx| {
        let git = this.git(cx);
        window.defer(cx, move |window, cx| {
            crate::git::open_share(git, std::sync::Arc::new(crate::forge::GitHub), window, cx);
        });
    });
    on!(in_repo, GitCreatePatch, |this, window, cx| {
        let git = this.git(cx);
        window.defer(cx, move |window, cx| git.update(cx, |g, cx| g.ask_changes_patch(Vec::new(), window, cx)));
    });
    on!(in_repo, GitApplyPatch, |this, window, cx| {
        let git = this.git(cx);
        window.defer(cx, move |window, cx| {
            crate::git::open_apply_patch(git, None, window, cx);
        });
    });
    on!(in_repo, GitApplyPatchClipboard, |this, window, cx| {
        let git = this.git(cx);
        let text = cx.read_from_clipboard().and_then(|c| c.text()).filter(|t| !t.trim().is_empty());
        match text {
            Some(text) => window.defer(cx, move |window, cx| {
                crate::git::open_apply_patch(git, Some(text), window, cx);
            }),
            None => this.notify(crate::prompt::Level::Warning, "The clipboard has no patch", cx),
        }
    });
    on!(in_repo, GitHubIssues, |this, window, cx| {
        let (backend, git) = (this.backend().clone(), this.git(cx));
        window.defer(cx, move |window, cx| {
            crate::github::issues::open(backend, window, cx).update(cx, |p, _| p.set_git(git));
        });
    });
    on!(true, GitHubAccounts, |this, window, cx| {
        let backend = this.backend().clone();
        window.defer(cx, move |window, cx| {
            crate::github::open_accounts(backend, window, cx);
        });
    });
    on!(project.is_some() && !in_repo, GitInit, |this, _, cx| this.git(cx).update(cx, |g, cx| g.init_repository(cx)));
    on!(in_repo, GitCommit, |this, window, cx| {
        this.show_tool(ToolId::Commit, cx);
        this.commit_panel().update(cx, |p, cx| p.focus_message(window, cx));
    });
    on!(in_repo, GitCommitAndPush, |this, window, cx| {
        this.show_tool(ToolId::Commit, cx);
        let panel = this.commit_panel();
        window.defer(cx, move |window, cx| panel.update(cx, |p, cx| p.commit_and_push(window, cx)));
    });
    on!(in_repo, GitGenerateCommitMessage, |this, window, cx| {
        this.show_tool(ToolId::Commit, cx);
        let panel = this.commit_panel();
        window.defer(cx, move |window, cx| panel.update(cx, |p, cx| p.generate_message(window, cx)));
    });
    on!(in_repo, GitShowHistory, |this, _, cx| {
        if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
            this.show_file_history(path, cx);
        }
    });
    on!(in_repo, GitShowHistoryForSelection, |this, _, cx| {
        if let Some((path, lines)) = this.active_editor(cx).map(|v| v.read(cx).selected_lines(cx)) {
            this.show_selection_history(path, lines, cx);
        }
    });
    on!(in_repo, GitCompareWithRevision, |this, window, cx| {
        if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
            this.compare_with_revision(vec![path], window, cx);
        }
    });
    // On the file in the editor, else on the whole project.
    let svn_target =
        ws.active_editor(cx).map(|v| v.read(cx).path.clone()).or_else(|| ws.project().map(|p| p.root.clone()));
    let svn = svn_target.is_some_and(|p| ws.git(cx).read(cx).svn_root_of(&p).is_some());
    macro_rules! svn {
        ($action:ty, $command:ident) => {
            on!(svn, $action, |this, window, cx| {
                let path = this
                    .active_editor(cx)
                    .map(|v| v.read(cx).path.clone())
                    .or_else(|| this.project().map(|p| p.root.clone()));
                this.svn_command(crate::tree::cmd::$command, path.into_iter().collect(), window, cx)
            });
        };
    }
    svn!(SvnUpdate, SVN_UPDATE);
    svn!(SvnIgnore, SVN_IGNORE);
    svn!(SvnLock, SVN_LOCK);
    svn!(SvnUnlock, SVN_UNLOCK);
    svn!(SvnProperties, SVN_PROPERTIES);
    svn!(SvnCreateLine, SVN_LINE);
    svn!(SvnMergeFrom, SVN_MERGE);
    svn!(SvnRelocate, SVN_RELOCATE);
    svn!(SvnCleanup, SVN_CLEANUP);
    let copies = !ws.git(cx).read(cx).svn_roots().is_empty();
    on!(copies, SvnIncoming, |this, window, cx| {
        crate::git::svnview::open_incoming(this.git(cx), cx.weak_entity(), window, cx);
    });
    on!(copies, SvnWorkingCopies, |this, window, cx| {
        crate::git::svnview::open_working_copies(this.git(cx), window, cx);
    });
    on!(true, SvnBrowse, |this, window, cx| this.browse_subversion(window, cx));
    on!(true, LocalHistoryShow, |this, window, cx| {
        if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
            this.open_local_history(path, window, cx);
        }
    });
    on!(true, LocalHistoryShowForSelection, |this, window, cx| this.open_local_selection_history(window, cx));
    on!(project == Some(true), crate::golang::GoGenerateFile, |this, _, cx| {
        this.go_generate(crate::golang::Scope::File, cx)
    });
    on!(project == Some(true), crate::golint::RunGolangciLint, |this, _, cx| this.golangci_lint(cx));
    on!(project == Some(true), crate::detekt::RunDetekt, |this, _, cx| this.run_detekt(cx));
    on!(project == Some(true), crate::detekt::AddToDetektBaseline, |this, window, cx| {
        this.add_to_detekt_baseline(window, cx)
    });
    on!(project == Some(true), crate::structural::GoVetProject, |this, window, cx| {
        crate::structural::show(this, crate::structural::Mode::GoVet, window, cx)
    });
    on!(project == Some(true), crate::golang::GoGeneratePackage, |this, _, cx| {
        this.go_generate(crate::golang::Scope::Package, cx)
    });
    macro_rules! go_module {
        ($($action:ident $op:ident),*) => {$(
            on!(project == Some(true), crate::golang::$action, |this, window, cx| {
                if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
                    this.go_module(crate::golang::ModOp::$op, path, window, cx)
                }
            });
        )*};
    }
    go_module!(GoModTidy Tidy, GoModDownload Download, GoModVendor Vendor, GoWorkSync Sync, GoWorkUse Use);
    on!(project.is_some(), crate::golang::GoModGet, |this, window, cx| {
        let path = this.active_editor(cx).map(|v| v.read(cx).path.clone());
        this.add_go_module(path, window, cx)
    });
    on!(true, RecentChanges, |this, window, cx| this.show_recent_changes(window, cx));
    on!(true, crate::viewopts::IncreaseFontSize, |this, _, cx| this.zoom_editors(1, cx));
    on!(true, crate::viewopts::DecreaseFontSize, |this, _, cx| this.zoom_editors(-1, cx));
    on!(true, crate::viewopts::ResetFontSize, |this, _, cx| this.zoom_editors(0, cx));
    on!(true, crate::viewopts::ZoomIdeIn, |this, window, cx| this.zoom_ide(1, window, cx));
    on!(true, crate::viewopts::ZoomIdeOut, |this, window, cx| this.zoom_ide(-1, window, cx));
    on!(true, crate::viewopts::ZoomIdeReset, |this, window, cx| this.zoom_ide(0, window, cx));
    on!(editing, crate::viewopts::ToggleSoftWrap, |this, window, cx| this.toggle_soft_wrap(window, cx));
    on!(editing, crate::tokeninfo::InspectSemanticToken, |this, _, cx| {
        if let Some(view) = this.active_editor(cx) {
            view.update(cx, |v, cx| v.toggle_token_inspector(cx));
        }
    });
    on!(editing, crate::viewopts::ToggleWhitespaces, |this, window, cx| this.toggle_whitespaces(window, cx));
    on!(in_repo, crate::viewopts::ToggleInlineBlame, |this, _, cx| this.toggle_inline_blame(cx));
    on!(project.is_some(), crate::viewopts::ToggleCodeVision, |this, _, cx| this.toggle_code_vision(cx));
    on!(project.is_some(), crate::viewopts::ToggleInlayHints, |this, _, cx| this.toggle_inlay_hints(cx));
    on!(true, crate::modes::ToggleDistractionFreeMode, |this, window, cx| {
        this.toggle_view_mode(crate::modes::Mode::DistractionFree, window, cx)
    });
    on!(true, crate::modes::TogglePresentationMode, |this, window, cx| {
        this.toggle_view_mode(crate::modes::Mode::Presentation, window, cx)
    });
    on!(true, crate::modes::ToggleZenMode, |this, window, cx| {
        this.toggle_view_mode(crate::modes::Mode::Zen, window, cx)
    });
    on!(true, crate::wintabs::MergeAllWindows, |_this, window, _cx| window.merge_all_windows());
    on!(true, crate::wintabs::MoveTabToNewWindow, |_this, window, _cx| window.move_tab_to_new_window());
    on!(true, crate::wintabs::ShowAllTabs, |_this, window, _cx| window.toggle_window_tab_overview());
    on!(ws.active_editor(cx).is_some(), crate::inspect::ConfigureCurrentFile, |this, window, cx| {
        crate::inspect::configure_current_file(this, window, cx)
    });
    {
        use crate::workspace::Side;
        let open = ws.project().is_some();
        let several = Workspace::open_windows(cx).len() > 1;
        on!(several, crate::wintabs::NextProjectWindow, |this, window, cx| this.switch_project_window(1, window, cx));
        on!(several, crate::wintabs::PreviousProjectWindow, |this, window, cx| {
            this.switch_project_window(-1, window, cx)
        });
        on!(open, crate::wintabs::ToggleLeftToolWindows, |this, window, cx| this.toggle_side(Side::Left, window, cx));
        on!(open, crate::wintabs::ToggleRightToolWindows, |this, window, cx| {
            this.toggle_side(Side::Right, window, cx)
        });
        on!(open, crate::wintabs::ToggleBottomToolWindows, |this, window, cx| {
            this.toggle_side(Side::Bottom, window, cx)
        });
        on!(open, crate::wintabs::HideAllToolWindows, |this, window, cx| this.toggle_all_tools(window, cx));
        on!(open, crate::wintabs::MaximizeToolWindow, |this, window, cx| this.maximize_focused_tool(window, cx));
        on!(open, crate::wintabs::MaximizeActiveView, |this, window, cx| this.maximize_active_view(window, cx));
        on!(open, crate::menus::RenameProject, |this, window, cx| this.rename_project(window, cx));
    }
    on!(true, crate::vim::ToggleVim, |this, _, cx| this.toggle_vim(cx));
    on!(true, crate::vim::ReloadRc, |this, _, cx| this.reload_vimrc(cx));
    on!(true, crate::tbdialog::CustomizeMainToolbar, |this, window, cx| this.customize_main_toolbar(window, cx));
    on!(true, crate::modes::TogglePresentationAssistant, |this, _, cx| this.toggle_presentation_assistant(cx));
    on!(true, crate::rainbow::ToggleRainbowBrackets, |this, window, cx| this.toggle_editor_look(0, window, cx));
    on!(true, crate::rainbow::ToggleRainbowIndentGuides, |this, window, cx| this.toggle_editor_look(1, window, cx));
    on!(true, crate::rainbow::ToggleMethodSeparators, |this, window, cx| this.toggle_editor_look(2, window, cx));
    on!(true, ToggleCompactMode, |this, window, cx| this.toggle_compact_mode(window, cx));
    on!(project == Some(true), crate::study::NewStudy, |this, window, cx| this.new_study(window, cx));
    on!(project == Some(true), crate::study::OpenRecords, |this, window, cx| this.choose_records(window, cx));
    on!(project == Some(true), crate::study::SlurmJobs, |this, window, cx| this.slurm_jobs(window, cx));
    on!(project == Some(true), crate::study::GenomeBrowser, |this, window, cx| this
        .choose_inspector(false, window, cx));
    on!(project == Some(true), crate::study::VariantFilter, |this, window, cx| this.choose_inspector(true, window, cx));
    on!(
        ws.active_editor(cx).is_some_and(|d| crate::study::is_dot(&d.read(cx).path)),
        crate::study::PreviewDot,
        |this, window, cx| this.preview_dot(window, cx)
    );
    on!(
        ws.active_editor(cx).is_some_and(|d| crate::study::supports_records(&d.read(cx).path)),
        crate::study::PreviewRecords,
        |this, window, cx| this.preview_records(window, cx)
    );
    on!(project == Some(true), crate::project_setup::ProjectSetup, |this, window, cx| {
        this.project_setup(window, cx)
    });
    on!(true, ImportJetBrainsSettings, |this, window, cx| {
        crate::settings::open(this.backend().clone(), Some("tools.importJetBrains"), window, cx)
    });
    on!(true, crate::settings::OpenSettings, |this, window, cx| {
        crate::settings::open(this.backend().clone(), None, window, cx)
    });
    on!(true, LocalHistoryPutLabel, |this, window, cx| this.put_label(window, cx));
    on!(true, crate::gitlab::ShowAccounts, |this, window, cx| {
        this.gitlab_accounts(window, cx).update(cx, |d, cx| d.open(window, cx))
    });
    on!(true, crate::gitlab::ShowMergeRequests, |this, window, cx| this.open_tool(ToolId::MergeRequests, window, cx));
    on!(true, crate::gitlab::ShowPipelines, |this, window, cx| this.open_tool(ToolId::Pipelines, window, cx));
    on!(project == Some(true), crate::gitlab::CreateMergeRequest, |this, window, cx| {
        this.show_create_merge_request(window, cx)
    });
    on!(true, crate::gitlab::CloneFromGitLab, |this, window, cx| this.show_gitlab_clone(window, cx));
    on!(project == Some(true), crate::gitlab::ShareOnGitLab, |this, window, cx| this.show_gitlab_share(window, cx));
    on!(project == Some(true), crate::gitlab::CreateSnippet, |this, window, cx| this.show_gitlab_snippet(window, cx));
    on!(in_repo, GitBranches, |this, _, cx| this.git_bar().update(cx, |b, cx| b.toggle(cx)));
    crate::debug::attach(root, ws, cx)
}

fn tools() -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action("Project", ViewProject),
        MenuItem::action("Git", ViewGit),
        MenuItem::action("Services", crate::services::ViewServices),
        MenuItem::action("Problems", ViewProblems),
        MenuItem::action("TODO", ViewTodo),
        MenuItem::action("Database", crate::db::ViewDatabase),
        MenuItem::action("Remote Host", crate::deploy::BrowseRemoteHost),
        MenuItem::action("Ports", ViewPorts),
        MenuItem::action("Jupyter Variables", crate::notebook::ShowJupyterVariables),
        MenuItem::action("Agent", crate::agent::ShowAgent),
        MenuItem::action("npm Scripts", crate::npmscripts::ShowNpmScripts),
        MenuItem::action("Endpoints", crate::endpoints::ViewEndpoints),
        MenuItem::action("Unit Tests", crate::unittests::ShowUnitTests),
        MenuItem::action("Python Packages", crate::pypackages::ShowPythonPackages),
        MenuItem::action("Python Console", crate::pyconsole::ShowPythonConsole),
        MenuItem::action("Plots", crate::plots::ShowPlots),
        MenuItem::action("GitHub Actions", ViewGitHubActions),
        MenuItem::action("Pull Requests", ViewPullRequests),
        MenuItem::action("Logcat", ViewLogcat),
        MenuItem::action("LSP Console", crate::lspconsole::ViewLspConsole),
        MenuItem::action("Structure", ViewStructure),
        MenuItem::action("Bookmarks", ViewBookmarks),
        MenuItem::action("Find in Files", FindInFiles),
        MenuItem::action("Terminal", ViewTerminal),
        MenuItem::action("Detach Terminal", DetachTerminal),
        MenuItem::action("Dock Terminal", DockTerminal),
        MenuItem::action("IRB Console", crate::irb::RunIrbConsole),
        MenuItem::action("Rust Console", crate::evcxr::RunRustConsole),
        MenuItem::action("Restart Rust Console", crate::evcxr::RestartRustConsole),
        MenuItem::action("Run", ViewRun),
        MenuItem::action("Debug", ViewDebug),
        MenuItem::separator(),
        MenuItem::action("Show Bytecode", crate::bytecode::ShowBytecode),
        MenuItem::separator(),
        MenuItem::action("Compact Mode", ToggleCompactMode).checked(crate::theme::compact()),
    ];
    items.extend(crate::modes::menu_items());
    items.push(MenuItem::action("Customize Main Toolbar\u{2026}", crate::tbdialog::CustomizeMainToolbar));
    items.extend([
        MenuItem::separator(),
        MenuItem::action("Soft-Wrap", crate::viewopts::ToggleSoftWrap).checked(crate::viewopts::checks()[0]),
        MenuItem::action("Show Whitespaces", crate::viewopts::ToggleWhitespaces).checked(crate::viewopts::checks()[1]),
        MenuItem::action("Code Vision", crate::viewopts::ToggleCodeVision).checked(crate::viewopts::checks()[3]),
        MenuItem::action("Toggle Inlay Hints Globally", crate::viewopts::ToggleInlayHints),
        MenuItem::action("Rainbow Brackets", crate::rainbow::ToggleRainbowBrackets)
            .checked(crate::rainbow::look().brackets),
        MenuItem::action("Rainbow Indent Guides", crate::rainbow::ToggleRainbowIndentGuides)
            .checked(crate::rainbow::look().guides),
        MenuItem::action("Method Separators", crate::rainbow::ToggleMethodSeparators)
            .checked(crate::rainbow::look().separators),
        MenuItem::action("External Documentation", crate::lsp::ExternalDocumentation),
        MenuItem::action("Show Macro Expansion", crate::lsp::ShowMacroExpansion),
        MenuItem::action("Expression Type Info", crate::lsp::ExpressionTypeInfo),
        MenuItem::action("Inspect Semantic Token", crate::tokeninfo::InspectSemanticToken),
        MenuItem::action("Android Preview", crate::android::preview::ShowAndroidPreview),
        MenuItem::action("Increase Font Size", crate::viewopts::IncreaseFontSize),
        MenuItem::action("Decrease Font Size", crate::viewopts::DecreaseFontSize),
        MenuItem::action("Reset Font Size", crate::viewopts::ResetFontSize),
        MenuItem::separator(),
        MenuItem::action("Zoom IDE In", crate::viewopts::ZoomIdeIn),
        MenuItem::action("Zoom IDE Out", crate::viewopts::ZoomIdeOut),
        MenuItem::action("Reset IDE Zoom", crate::viewopts::ZoomIdeReset),
    ]);
    items
}

/// Items of the Debug menu; the debugger fills it.
pub fn debug_items() -> Vec<MenuItem> {
    use crate::debug::{
        AttachToProcess, PauseDebug, ReloadChangedClasses, Resume, RunToCursor, SetNextStatement, StartDebug, StepInto,
        StepOut, StepOver, StopDebug, ToggleBreakpoint, ToggleFieldWatchpoint, ToggleMethodBreakpoint, ViewBreakpoints,
    };
    vec![
        MenuItem::action("Debug", StartDebug),
        MenuItem::action("Attach Debugger to Android Process…", AndroidAttach),
        MenuItem::action("Attach to Process\u{2026}", AttachToProcess),
        MenuItem::action("Resume", Resume),
        MenuItem::action("Pause", PauseDebug),
        MenuItem::action("Step Over", StepOver),
        MenuItem::action("Step Into", StepInto),
        MenuItem::action("Step Out", StepOut),
        MenuItem::action("Run to Cursor", RunToCursor),
        MenuItem::action("Set Next Statement", SetNextStatement),
        MenuItem::action("Stop Debugging", StopDebug),
        MenuItem::action("Reload Changed Classes", ReloadChangedClasses),
        MenuItem::separator(),
        MenuItem::action("Toggle Breakpoint", ToggleBreakpoint),
        MenuItem::action("Toggle Field Watchpoint", ToggleFieldWatchpoint),
        MenuItem::action("Toggle Method Breakpoint", ToggleMethodBreakpoint),
        MenuItem::action("View Breakpoints\u{2026}", ViewBreakpoints),
    ]
}

/// The Tools menu: the app's own actions, then the plugins'.
fn tools_actions() -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action("HTTP Client: Select Environment\u{2026}", crate::httpclient::SelectHttpEnvironment),
        MenuItem::action("HTTP Client: Show History\u{2026}", crate::httpclient::ShowHttpHistory),
        MenuItem::action("HTTP Client: Show Cookies\u{2026}", crate::httpclient::ShowHttpCookies),
        MenuItem::action("Show Publish Order", crate::cargo::ShowPublishOrder),
        MenuItem::action("Generate DTD from XML File", crate::xmldtd::GenerateDtd),
        MenuItem::separator(),
        MenuItem::Submenu(Menu {
            name: "Deployment".into(),
            items: vec![
                MenuItem::action("Upload to Default Server", crate::deploy::UploadToDefaultServer),
                MenuItem::action("Compare with Deployed Version", crate::deploy::CompareWithDeployed),
                MenuItem::action("Compare with Deployed Version on\u{2026}", crate::deploy::CompareWithDeployedOn),
                MenuItem::action("Sync with Deployed\u{2026}", crate::deploy::SyncWithDeployed),
                MenuItem::action("Browse Remote Host", crate::deploy::BrowseRemoteHost),
                MenuItem::separator(),
                MenuItem::action("Configuration\u{2026}", crate::deploy::DeploymentConfiguration),
            ],
            disabled: false,
        }),
        MenuItem::separator(),
        MenuItem::action("Start SSH Session\u{2026}", crate::deploy::StartSshSession),
        MenuItem::action("External Tools\u{2026}", crate::exttools::ExternalTools),
        MenuItem::action("Explain npm Versions", crate::npmversionsview::ExplainNpmVersions),
        MenuItem::separator(),
        MenuItem::action("Export Markdown File to HTML\u{2026}", crate::mdexport::ExportMarkdown),
        MenuItem::separator(),
        MenuItem::action("Generate Javadoc\u{2026}", crate::javadoc::GenerateJavadoc),
        MenuItem::action("JShell Console", crate::jshell::ShowJshellConsole),
        MenuItem::separator(),
        MenuItem::action("Plugins\u{2026}", crate::plugins::ShowPlugins),
        MenuItem::action("Install Plugin from Disk\u{2026}", crate::plugins::InstallPluginFromDisk),
        MenuItem::action("Import IntelliJ Theme\u{2026}", crate::plugins::ImportIntellijTheme),
        MenuItem::separator(),
        MenuItem::action("Agent Settings\u{2026}", crate::agent::AgentSettings),
        MenuItem::action("MCP Server", crate::mcp::ToggleMcpServer).checked(crate::mcp::is_on()),
        MenuItem::separator(),
        MenuItem::action("Vim", crate::vim::ToggleVim).checked(crate::vim::shown_on()),
        MenuItem::action("Reload .ideavimrc", crate::vim::ReloadRc),
    ];
    items.extend(crate::plugins::ui::tools_menu());
    items
}

pub fn menus() -> Vec<Menu> {
    let menu = |name: &str, items: Vec<MenuItem>| Menu { name: name.to_owned().into(), items, disabled: false };
    let mut run = vec![
        MenuItem::action("Run Anything\u{2026}", crate::runany::RunAnything),
        MenuItem::action("Run", RunSelected),
        MenuItem::Submenu(Menu {
            name: "Flutter".into(),
            items: vec![
                MenuItem::action("Choose Flutter Device", FlutterChooseDevice),
                MenuItem::action("Restart Flutter Daemon", FlutterRestartDaemon),
                MenuItem::action("Flutter Attach", FlutterAttach),
                MenuItem::action("Hot Reload", FlutterHotReload),
                MenuItem::action("Hot Restart", FlutterHotRestart),
                MenuItem::action("Debug: Hot Reload", FlutterDebugHotReload),
                MenuItem::action("Debug: Hot Restart", FlutterDebugHotRestart),
                MenuItem::action("Build APK", FlutterApk),
                MenuItem::action("Build App Bundle", FlutterBundle),
                MenuItem::action("Build Web", FlutterWeb),
                MenuItem::action("Build iOS", FlutterIos),
                MenuItem::action("Open Module in Xcode", FlutterXcode),
                MenuItem::action("Open Android Module in Android Studio", FlutterStudio),
                MenuItem::action("Pub Get", FlutterGet),
                MenuItem::action("Pub Upgrade", FlutterUpgrade),
                MenuItem::action("Pub Outdated", FlutterOutdated),
                MenuItem::action("Flutter Doctor", FlutterDoctor),
                MenuItem::action("Open Flutter DevTools in Browser", FlutterDevTools),
                MenuItem::action("Flutter Inspector", FlutterInspector),
                MenuItem::action("Flutter Property Editor", FlutterProperties),
                MenuItem::action("DevTools Extensions", FlutterExtensions),
                MenuItem::action("Deep Links", FlutterDeepLinks),
                MenuItem::action("Widget Preview", FlutterWidgetPreview),
            ],
            disabled: false,
        }),
        MenuItem::action("Run Context Configuration", RunContext),
        MenuItem::action("Debug Context Configuration", DebugContext),
        MenuItem::action("Run with Coverage", crate::coverage::RunWithCoverage),
        MenuItem::action("Profile", crate::profiler::RunWithProfiler),
        MenuItem::action("Profile Allocations", crate::profiler::ProfileAllocations),
        MenuItem::action("Show .NET Counters", crate::dotnetdiag::ShowDotnetCounters),
        MenuItem::action("Capture .NET Heap Snapshot", crate::dotnetdiag::CaptureDotnetHeapSnapshot),
        MenuItem::action("Stop", StopSelected),
        MenuItem::action("Build Project", BuildProject),
        MenuItem::action("Rebuild Project", RebuildProject),
        MenuItem::action("Select Build Variant\u{2026}", crate::android::SelectBuildVariant),
        MenuItem::Submenu(Menu {
            name: "Android Devices".into(),
            items: vec![
                MenuItem::action("Launch Emulator", crate::android::devices::LaunchEmulator),
                MenuItem::action("Cold Boot Emulator", crate::android::devices::ColdBootEmulator),
                MenuItem::action("Stop Emulator", crate::android::devices::StopEmulator),
                MenuItem::action("Pair Devices Using Wi-Fi\u{2026}", crate::android::devices::PairDevices),
            ],
            disabled: false,
        }),
        #[cfg(target_os = "macos")]
        MenuItem::Submenu(Menu {
            name: "Xcode".into(),
            items: vec![
                MenuItem::action("Clean Build Folder", XcodeClean),
                MenuItem::action("Delete DerivedData", XcodeDelete),
                MenuItem::action("Regenerate Xcode Project", XcodeRegenerate),
                MenuItem::action("Check Xcode Build Server", XcodeCheck),
                MenuItem::action("Pod Install", PodInstall),
                MenuItem::action("Pod Update", PodUpdate),
            ],
            disabled: false,
        }),
        MenuItem::Submenu(Menu {
            name: "Swift Packages".into(),
            items: vec![
                MenuItem::action(crate::swift::PackageOperation::Resolve.title(), SwiftResolvePackages),
                MenuItem::action(crate::swift::PackageOperation::Update.title(), SwiftUpdatePackages),
            ],
            disabled: false,
        }),
        MenuItem::Submenu(Menu {
            name: ".NET".into(),
            items: {
                use crate::dotnetcmds::{self as dotnet, Command};
                vec![
                    MenuItem::action(Command::Format.title(), dotnet::DotnetFormat),
                    MenuItem::action(Command::Verify.title(), dotnet::DotnetFormatVerify),
                    MenuItem::action(Command::Publish.title(), dotnet::DotnetPublish),
                    MenuItem::action(Command::T4.title(), dotnet::RunT4Template),
                    MenuItem::action(Command::Secrets.title(), dotnet::ManageUserSecrets),
                    MenuItem::separator(),
                    MenuItem::action(Command::AddMigration.title(), dotnet::AddMigration),
                    MenuItem::action(Command::RemoveMigration.title(), dotnet::RemoveMigration),
                    MenuItem::action(Command::ListMigrations.title(), dotnet::ListMigrations),
                    MenuItem::action(Command::UpdateDatabase.title(), dotnet::UpdateDatabase),
                ]
            },
            disabled: false,
        }),
        MenuItem::Submenu(Menu {
            name: "Unity".into(),
            items: {
                use crate::unity::{AddUnityPackage, PauseInUnity, PlayInUnity, RefreshUnityAssets, StepInUnity};
                vec![
                    MenuItem::action("Play or Stop in Unity", PlayInUnity),
                    MenuItem::action("Pause or Resume in Unity", PauseInUnity),
                    MenuItem::action("Step One Frame in Unity", StepInUnity),
                    MenuItem::action("Refresh Unity Assets", RefreshUnityAssets),
                    MenuItem::action("Recompile Scripts", crate::unity::RecompileUnityScripts),
                    MenuItem::separator(),
                    MenuItem::action("Run Unity EditMode Tests", crate::unity::RunUnityEditModeTests),
                    MenuItem::action("Run Unity PlayMode Tests", crate::unity::RunUnityPlayModeTests),
                    MenuItem::action("Filter Unity Tests\u{2026}", crate::unity::FilterUnityTests),
                    MenuItem::action("Clear Unity Test Filter", crate::unity::ClearUnityTestFilter),
                    MenuItem::action("Unity Console", crate::unity::ShowUnityConsole),
                    MenuItem::separator(),
                    MenuItem::action("Show Unity Project Model", crate::unitymodel::ShowUnityProjectModel),
                    MenuItem::action("Add or Update OpenIDEA Package", AddUnityPackage),
                ]
            },
            disabled: false,
        }),
        MenuItem::Submenu(Menu {
            name: "CMake".into(),
            items: vec![
                MenuItem::action("Reload CMake Project", ReloadCMakeProject),
                MenuItem::action("CMake Install…", InstallCMake),
                MenuItem::action("Reset Cache and Reload Project", ResetCMakeCache),
            ],
            disabled: false,
        }),
        MenuItem::action("Generate Compilation Database", GenerateCompilationDatabase),
        MenuItem::action("Open Core Dump\u{2026}", OpenCoreDump),
        MenuItem::separator(),
        MenuItem::action("New Configuration\u{2026}", NewConfiguration),
        MenuItem::action("Rerun Automatically…", AutoRerunTests),
        MenuItem::action("Import JetBrains Run Configurations…", ImportIdeaRuns),
        MenuItem::action("Edit Configuration\u{2026}", EditConfiguration),
        MenuItem::action("Delete Configuration\u{2026}", DeleteConfiguration),
        MenuItem::separator(),
        MenuItem::action("Import Tests from File\u{2026}", crate::run::ImportTests),
        MenuItem::action("Import Coverage Report\u{2026}", crate::coverage::ImportCoverageReport),
        MenuItem::action("Generate Coverage Report\u{2026}", crate::coverage::GenerateCoverageReport),
        MenuItem::action("Show Coverage", crate::coverage::ShowCoverage),
        MenuItem::action("Show Covering Tests", crate::coverage::ShowCoveringTests),
        MenuItem::action("Hide Coverage", crate::coverage::HideCoverage),
        MenuItem::action("Open Heap Snapshot…", crate::debug::OpenHeapSnapshot),
        MenuItem::action("Open Profiler Snapshot\u{2026}", crate::profiler::OpenProfilerSnapshot),
        MenuItem::action("Rust Test Runner\u{2026}", RustTestRunner),
    ];
    // Valgrind does not run on current macOS: after Profile Allocations on Linux only.
    if cfg!(target_os = "linux") {
        run.insert(5, MenuItem::action("Run with Valgrind Memcheck", RunWithValgrindMemcheck));
    }
    let debug = debug_items();
    if !debug.is_empty() {
        run.push(MenuItem::separator());
        run.extend(debug);
    }
    let mut menus = vec![
        menu(
            crate::commands::PRODUCT,
            vec![
                MenuItem::action("Settings\u{2026}", crate::settings::OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit", Quit),
            ],
        ),
        menu(
            "File",
            vec![
                MenuItem::action("New Project\u{2026}", crate::newproject::NewProject),
                MenuItem::action("New Python Project\u{2026}", crate::newpyproject::NewPythonProject),
                MenuItem::action("New Cargo Crate\u{2026}", crate::newcrate::NewCargoCrate),
                MenuItem::action("New Resource Bundle\u{2026}", crate::resbundle::NewResourceBundle),
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("New Scratch File\u{2026}", crate::scratch::NewScratchFile),
                MenuItem::action("Open Folder\u{2026}", OpenFolder),
                MenuItem::action("Compare Files…", CompareFiles),
                MenuItem::action("Remote Development\u{2026}", RemoteDevelopment),
                MenuItem::action("Reopen in Container", ReopenInContainer),
                MenuItem::action("Reconnect to Remote Host", ReconnectRemote),
                MenuItem::action("Open in New Window\u{2026}", OpenInNewWindow),
                MenuItem::action("Get from Version Control\u{2026}", GetFromVcs),
                MenuItem::separator(),
                MenuItem::action("Settings\u{2026}", crate::settings::OpenSettings),
                MenuItem::separator(),
                MenuItem::action("New Study from Template", crate::study::NewStudy),
                MenuItem::action("Preview Scientific Records", crate::study::PreviewRecords),
                MenuItem::action("Open Scientific Data File…", crate::study::OpenRecords),
                MenuItem::action("Slurm Jobs", crate::study::SlurmJobs),
                MenuItem::action("Genome Browser…", crate::study::GenomeBrowser),
                MenuItem::action("Variant Filter…", crate::study::VariantFilter),
                MenuItem::action("Preview DOT Pipeline", crate::study::PreviewDot),
                MenuItem::action("Project Structure and Setup", crate::project_setup::ProjectSetup),
                MenuItem::action("Import JetBrains Settings…", ImportJetBrainsSettings),
                MenuItem::action("Rename Project\u{2026}", RenameProject),
                MenuItem::action("Trusted Locations\u{2026}", crate::trust::ManageTrustedLocations),
                MenuItem::action("Edit File Templates\u{2026}", crate::newproject::EditFileTemplates),
                MenuItem::separator(),
                MenuItem::action("Override File Type\u{2026}", crate::filetypes::OverrideFileType),
                MenuItem::action("Save", Save),
                MenuItem::action("Save All", SaveAll),
                MenuItem::action("Export to HTML\u{2026}", crate::exporthtml::ExportToHtml),
                MenuItem::Submenu(Menu {
                    name: "Working Contexts".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("Save Context…", SaveContext),
                        MenuItem::action("Restore Context…", RestoreContext),
                        MenuItem::action("Delete Context…", DeleteContext),
                        MenuItem::action("Undo Context Switch", UndoContext),
                    ],
                }),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
            ],
        ),
        menu(
            "Edit",
            vec![
                MenuItem::action("Undo", Undo),
                MenuItem::action("Redo", Redo),
                MenuItem::Submenu(Menu {
                    name: "Macros".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("Start Recording Macro", crate::recorder::StartRecordingMacro),
                        MenuItem::action("Stop Recording Macro", crate::recorder::StopRecordingMacro),
                        MenuItem::action("Play Last Macro", crate::recorder::PlayLastMacro),
                        MenuItem::action("Name Last Macro…", crate::recorder::NameLastMacro),
                    ],
                }),
                MenuItem::separator(),
                MenuItem::action("Cut", Cut),
                MenuItem::action("Copy", Copy),
                MenuItem::action("Copy Reference", CopyReference),
                MenuItem::action("Copy JSON Pointer", crate::actions::CopyJsonPointer),
                MenuItem::action("Copy Path with Line Number", CopyPathWithLineNumber),
                MenuItem::action("Copy Absolute Path with Line Number", CopyAbsolutePathWithLineNumber),
                MenuItem::action("Paste", Paste),
                MenuItem::action("Paste from History\u{2026}", PasteFromHistory),
                MenuItem::action("Paste JSON as Structs", crate::jsonstructs::PasteJsonAsStructs),
                MenuItem::action("Select All", SelectAll),
                MenuItem::separator(),
                MenuItem::action("Join Lines", JoinLines),
                MenuItem::action("Complete Current Statement", crate::actions::CompleteStatement),
                MenuItem::action("Fill Paragraph", crate::actions::FillParagraph),
                MenuItem::action("Toggle Case", ToggleCase),
                MenuItem::action("Cycle Identifier Case", CycleCase),
                MenuItem::action("Start New Line", StartNewLine),
                MenuItem::action("Encode XML/HTML Special Characters", EscapeEntities),
                MenuItem::Submenu(Menu {
                    name: "Move Caret".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("Move Caret to Text Start", TextStart),
                        MenuItem::action("Move Caret to Text End", TextEnd),
                        MenuItem::action("Move Caret to Text Start with Selection", TextStartWithSelection),
                        MenuItem::action("Move Caret to Text End with Selection", TextEndWithSelection),
                    ],
                }),
                MenuItem::separator(),
                MenuItem::action("Find\u{2026}", FindInFile),
                MenuItem::action("Replace\u{2026}", ReplaceInFile),
                MenuItem::action("Find in Files\u{2026}", FindInFiles),
                MenuItem::action("Replace in Files\u{2026}", crate::find_popup::ReplaceInFiles),
                MenuItem::action("Search Structurally\u{2026}", crate::structural::SearchStructurally),
                MenuItem::action("Replace Structurally\u{2026}", crate::structural::ReplaceStructurally),
            ],
        ),
        menu("View", tools()),
        menu(
            "Navigate",
            vec![
                MenuItem::action("Search Everywhere", SearchEverywhere),
                MenuItem::action("Go to Class\u{2026}", OpenClass),
                MenuItem::action("Go to File\u{2026}", OpenFile),
                MenuItem::action("Go to Symbol\u{2026}", OpenSymbol),
                MenuItem::action("Go to Line\u{2026}", GoToLine),
                MenuItem::action("File Structure", FileStructure),
                MenuItem::separator(),
                MenuItem::action("Go to Definition", GoToDefinition),
                MenuItem::action("Go to Source Definition", crate::lsp::GotoSourceDefinition),
                MenuItem::action("Actions for URL\u{2026}", crate::endpoints::UrlActions),
                MenuItem::action("Find References", FindReferences),
                MenuItem::action("Find Usages in File", crate::fileusages::FindUsagesInFile),
                MenuItem::action("Test", crate::gototest::GotoTest),
                MenuItem::action("Create Test\u{2026}", crate::gototest::CreateTest),
                MenuItem::action("Expand Macro Recursively", crate::lsp::ExpandMacroRecursively),
                MenuItem::action("Switch Header/Source", crate::lsp::SwitchHeaderSource),
                MenuItem::action("TypeScript Project Configuration", crate::lsp::GotoProjectConfig),
                MenuItem::action("TypeScript Server Log", crate::lsp::OpenTsServerLog),
                MenuItem::action("Related Symbol\u{2026}", crate::lsp::GotoRelated),
                MenuItem::separator(),
                MenuItem::action("Type Hierarchy", crate::hierarchy::TypeHierarchy),
                MenuItem::action("Method Hierarchy", crate::hierarchy::MethodHierarchy),
                MenuItem::action("Call Hierarchy", crate::hierarchy::CallHierarchy),
                MenuItem::separator(),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PrevTab),
                MenuItem::action("Next Emmet Edit Point", crate::actions::NextEditPoint),
                MenuItem::action("Previous Emmet Edit Point", crate::actions::PreviousEditPoint),
                MenuItem::Submenu(Menu {
                    name: "Select Tab".into(),
                    disabled: false,
                    items: vec![
                        MenuItem::action("Select Tab 1", crate::workspace::GoToTab1),
                        MenuItem::action("Select Tab 2", crate::workspace::GoToTab2),
                        MenuItem::action("Select Tab 3", crate::workspace::GoToTab3),
                        MenuItem::action("Select Tab 4", crate::workspace::GoToTab4),
                        MenuItem::action("Select Tab 5", crate::workspace::GoToTab5),
                        MenuItem::action("Select Tab 6", crate::workspace::GoToTab6),
                        MenuItem::action("Select Tab 7", crate::workspace::GoToTab7),
                        MenuItem::action("Select Tab 8", crate::workspace::GoToTab8),
                        MenuItem::action("Select Tab 9", crate::workspace::GoToTab9),
                        MenuItem::action("Select Last Tab", crate::workspace::GoToLastTab),
                    ],
                }),
            ],
        ),
        menu(
            "Code",
            vec![
                MenuItem::action("Rename\u{2026}", RenameSymbol),
                MenuItem::action("Extract Interface\u{2026}", crate::lsp::RefactorInterface),
                MenuItem::action("Extract Superclass\u{2026}", crate::lsp::RefactorSuperclass),
                MenuItem::action("Reformat Code", FormatDocument),
                MenuItem::action("Reformat File\u{2026}", crate::reformat::ReformatFile),
                MenuItem::action("Reformat Changed Text", ReformatChangedText),
                MenuItem::action("Reformat with Prettier", crate::actions::ReformatWithPrettier),
                MenuItem::action("Optimize Imports", OptimizeImports),
                MenuItem::action("Rearrange Code", RearrangeCode),
                MenuItem::action("Code Cleanup", crate::inspect::CodeCleanup),
                MenuItem::action("Run golangci-lint", crate::golint::RunGolangciLint),
                MenuItem::action("Check Project with go vet", crate::structural::GoVetProject),
                MenuItem::action("Remove Unused Imports", crate::actions::RemoveUnusedImports),
                MenuItem::action("Add Missing Imports", crate::actions::AddMissingImports),
                MenuItem::action("Fix All Problems in File", crate::actions::FixAllProblems),
                MenuItem::action("Fix ESLint Problems", crate::actions::FixEslintProblems),
                MenuItem::action("Restart TypeScript Service", crate::lsp::RestartTypeScriptService),
                MenuItem::action("Completion", ShowCompletions),
                MenuItem::action("Insert Live Template\u{2026}", crate::templates::InsertLiveTemplate),
                MenuItem::action("Surround With\u{2026}", crate::templates::SurroundWith),
                MenuItem::action("Unwrap/Remove\u{2026}", crate::actions::Unwrap),
                MenuItem::action("Surround with Live Template\u{2026}", crate::templates::SurroundWithLiveTemplate),
                MenuItem::separator(),
                MenuItem::action("Override Methods\u{2026}", crate::memberchooser::OverrideMethods),
                MenuItem::action("Implement Methods\u{2026}", crate::memberchooser::ImplementMethods),
                MenuItem::action("Generate\u{2026}", crate::lsp::GenerateCode),
                MenuItem::action("Generate Missing Actuals\u{2026}", crate::kmpactuals::GenerateMissingActuals),
                MenuItem::action("Fill Missing Arguments", crate::kotlinfill::FillMissingArguments),
                MenuItem::action("Fill All Arguments", crate::kotlinfill::FillAllArguments),
                MenuItem::action("JSON to Go Struct\u{2026}", crate::gojson::JsonToGoStruct),
                MenuItem::action("Open in Go Playground\u{2026}", crate::goplayground::OpenInGoPlayground),
                MenuItem::separator(),
                MenuItem::action("Convert Java File to Kotlin File", crate::lsp::ConvertJavaToKotlin),
                MenuItem::action("Generate TypeScript Client\u{2026}", crate::tsclient::GenerateTypeScriptClient),
                MenuItem::action("Replace Deprecated Usages\u{2026}", crate::kotlin_replace::ReplaceDeprecatedUsages),
                MenuItem::separator(),
                MenuItem::action("Comment with Line Comment", CommentLine),
                MenuItem::action("Comment with Block Comment", CommentBlock),
                MenuItem::action("Duplicate Line or Selection", DuplicateLine),
                MenuItem::action("Delete Line", DeleteLine),
                MenuItem::action("Move Line Up", MoveLineUp),
                MenuItem::action("Move Line Down", MoveLineDown),
                MenuItem::action("Move Statement Up", MoveStatementUp),
                MenuItem::action("Move Statement Down", MoveStatementDown),
                MenuItem::action("Move Element Left", crate::actions::MoveElementLeft),
                MenuItem::action("Move Element Right", crate::actions::MoveElementRight),
                MenuItem::separator(),
                MenuItem::action("Extend Selection", ExtendSelection),
                MenuItem::action("Shrink Selection", ShrinkSelection),
                MenuItem::action("Add Selection for Next Occurrence", AddNextOccurrence),
                MenuItem::action("Select All Occurrences", SelectAllOccurrences),
                MenuItem::separator(),
                MenuItem::action("Inspect Code\u{2026}", crate::inspect::InspectCode),
                MenuItem::action("Run Detekt", crate::detekt::RunDetekt),
                MenuItem::action("Locate Duplicates\u{2026}", crate::structural::LocateDuplicates),
                MenuItem::action("Analyze Java Package Cycles\u{2026}", crate::structural::PackageCycles),
                MenuItem::action("Data Flow to Here\u{2026}", crate::structural::DataFlowTo),
                MenuItem::action("Data Flow from Here\u{2026}", crate::structural::DataFlowFrom),
                MenuItem::action("Inspect Current File", crate::inspect::InspectCurrentFile),
                MenuItem::action("Configure Current File Analysis\u{2026}", crate::inspect::ConfigureCurrentFile),
                MenuItem::action("Run Inspection by Name\u{2026}", crate::inspect::RunInspectionByName),
                MenuItem::action("Rust External Linter\u{2026}", RustExternalLinter),
                MenuItem::action("Install Dependencies", crate::installdeps::InstallDependencies),
                MenuItem::action("Sync Requirements from Imports\u{2026}", crate::reqsync::SyncRequirements),
            ],
        ),
        menu("Run", run),
        menu(
            "Git",
            vec![
                MenuItem::action("Commit\u{2026}", GitCommit),
                MenuItem::action("Commit and Push", GitCommitAndPush),
                MenuItem::action("Show History", GitShowHistory),
                MenuItem::action("Show History for Selection", GitShowHistoryForSelection),
                MenuItem::action("Compare with Branch or Revision\u{2026}", GitCompareWithRevision),
                MenuItem::action("Show Inline Blame", crate::viewopts::ToggleInlineBlame)
                    .checked(crate::viewopts::checks()[2]),
                MenuItem::action("Show Local History", LocalHistoryShow),
                MenuItem::action("Local History: Show History for Selection", LocalHistoryShowForSelection),
                MenuItem::action("Recent Changes", RecentChanges),
                MenuItem::action("Local History: Put Label\u{2026}", LocalHistoryPutLabel),
                MenuItem::action("Branches\u{2026}", GitBranches),
                MenuItem::separator(),
                MenuItem::action("Fetch", GitFetch),
                MenuItem::action("Pull", GitPull),
                MenuItem::action("Push", GitPush),
                MenuItem::action("Refresh", GitRefresh),
                MenuItem::separator(),
                MenuItem::action("Create Patch from Local Changes\u{2026}", GitCreatePatch),
                MenuItem::action("Apply Patch\u{2026}", GitApplyPatch),
                MenuItem::action("Apply Patch from Clipboard\u{2026}", GitApplyPatchClipboard),
                MenuItem::separator(),
                MenuItem::action("Manage Remotes\u{2026}", GitManageRemotes),
                MenuItem::action("GitHub Accounts\u{2026}", GitHubAccounts),
                MenuItem::action("Share Project on GitHub\u{2026}", GitShareGitHub),
                MenuItem::action("Pull Requests", ViewPullRequests),
                MenuItem::action("GitHub Issues", GitHubIssues),
                MenuItem::action("GitHub Actions", ViewGitHubActions),
                MenuItem::action("Initialize Repository", GitInit),
                MenuItem::separator(),
                MenuItem::submenu(crate::gitlab::menu()),
                MenuItem::Submenu(Menu {
                    name: "Subversion".into(),
                    items: vec![
                        MenuItem::action("Update", SvnUpdate),
                        MenuItem::action("Add to svn:ignore\u{2026}", SvnIgnore),
                        MenuItem::action("Lock\u{2026}", SvnLock),
                        MenuItem::action("Unlock\u{2026}", SvnUnlock),
                        MenuItem::action("Properties", SvnProperties),
                        MenuItem::action("Create Branch or Tag\u{2026}", SvnCreateLine),
                        MenuItem::action("Merge From\u{2026}", SvnMergeFrom),
                        MenuItem::action("Relocate\u{2026}", SvnRelocate),
                        MenuItem::action("Cleanup", SvnCleanup),
                        MenuItem::separator(),
                        MenuItem::action("Incoming Changes", SvnIncoming),
                        MenuItem::action("Working Copies", SvnWorkingCopies),
                        MenuItem::action("Browse Repository\u{2026}", SvnBrowse),
                    ],
                    disabled: false,
                }),
            ],
        ),
        menu("Tools", tools_actions()),
        menu("Window", crate::wintabs::menu_items()),
        menu(
            "Help",
            vec![
                MenuItem::action("What's New", crate::whatsnew::WhatsNew),
                MenuItem::action("About KaryoForge", crate::whatsnew::About),
            ],
        ),
    ];
    crate::locale::menus(&mut menus);
    menus
}
