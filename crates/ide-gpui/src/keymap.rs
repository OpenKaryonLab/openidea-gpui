//! Every key binding of the app in one table, in the order of the web keymap
//! (`src/platform/keymaps/intellij-macos.ts`); the web action id stands in the comment of each group.
//! A command that the web keymap leaves unbound has no key here either. Terminal and tree bindings
//! (`term.rs`, "Tree") stay with their views.

use crate::actions::*;
use crate::debug::{
    AttachToProcess, EvaluateDialog, MoveWatchDown, MoveWatchUp, RerunDebug, Resume, RunToCursor, SetNextStatement,
    ShowExecutionPoint, StartDebug, StepInto, StepOut, StepOver, StopDebug, ToggleBreakpoint, ViewBreakpoints,
};
use crate::fileusages::FindUsagesInFile;
use crate::find::{FindInFile, ReplaceInFile};
use crate::lsp::{
    ApplyQuickFix, ConvertJavaToKotlin, FindReferences, FormatDocument, GenerateCode, GotoImplementation, GotoRelated,
    GotoSuperMethod, GotoTypeDeclaration, NavBack, NavForward, NextProblem, ParameterInfo, PrevProblem,
    QuickDocumentation, RefactorConstant, RefactorField, RefactorInline, RefactorMethod, RefactorMove,
    RefactorParameter, RefactorSafeDelete, RefactorSignature, RefactorThis, RefactorVariable, RenameSymbol, ShowUsages,
};
use crate::menus::*;
use crate::quick::{
    GoToLine, NavigationBar, OpenClass, OpenFile, OpenSymbol, QuickClose, QuickDown, QuickLeft, QuickRight, QuickUp,
    RecentFiles,
};
use crate::search::{FindInFiles, ResultDown, ResultOpen, ResultUp};
use crate::tree;
use crate::workspace::{
    CloseNotifications, CloseTab, NextSplitter, NextTab, OpenFolder, PrevSplitter, PrevTab, Quit, ReopenClosedTab,
    SaveAll, SplitRight,
};
use gpui_kit::component::input::{
    GoToDefinition, MoveToEnd, MoveToStart, SelectToEnd, SelectToStart, ToggleCodeActions,
};
use gpui_kit::*;

/// The editor text field, without the single-line fields of dialogs and search boxes.
pub const EDITOR: &str = "Input && mode == editor";
const WS: &str = "Workspace";
const MARKDOWN: &str = "MarkdownEditor > Input && mode == editor";

/// The Windows and Linux shortcuts for actions whose macOS shortcut uses Command (Super there), as
/// listed in docs/en/reference/shortcuts.mdx. Keys another action already has are left out.
#[cfg(not(target_os = "macos"))]
fn ctrl_shortcuts() -> Vec<KeyBinding> {
    let (ws, ed) = (Some(WS), Some(EDITOR));
    vec![
        KeyBinding::new("ctrl-alt-left", NavBack, ws),
        KeyBinding::new("ctrl-alt-right", NavForward, ws),
        KeyBinding::new("ctrl-n", OpenClass, ws),
        KeyBinding::new("ctrl-shift-n", OpenFile, ws),
        KeyBinding::new("ctrl-alt-shift-n", OpenSymbol, ws),
        KeyBinding::new("ctrl-shift-e", crate::lsp::RecentLocations, ws),
        KeyBinding::new("ctrl-b", GoToDefinition, ws),
        KeyBinding::new("ctrl-alt-b", GotoImplementation, ws),
        KeyBinding::new("ctrl-u", GotoSuperMethod, ws),
        KeyBinding::new("ctrl-shift-t", crate::gototest::GotoTest, ws),
        KeyBinding::new("ctrl-alt-f7", ShowUsages, ws),
        KeyBinding::new("ctrl-f7", FindUsagesInFile, ed),
        KeyBinding::new("ctrl-f12", FileStructure, ws),
        KeyBinding::new("f11", crate::bookmarks::ToggleBookmark, ws),
        KeyBinding::new("shift-f11", crate::bookmarks::ShowBookmarks, ws),
        KeyBinding::new("ctrl-\\", SplitRight, ws),
        KeyBinding::new("ctrl-alt-l", FormatDocument, ws),
        KeyBinding::new("ctrl-alt-shift-l", crate::reformat::ReformatFile, ws),
        KeyBinding::new("ctrl-alt-shift-p", ReformatWithPrettier, ws),
        KeyBinding::new("ctrl-alt-shift-i", crate::agent::NewTask, ws),
        KeyBinding::new("shift-f10", RunSelected, ws),
        KeyBinding::new("shift-f9", StartDebug, ws),
        KeyBinding::new("ctrl-f9", BuildProject, ws),
        KeyBinding::new("ctrl-f8", ToggleBreakpoint, ws),
        KeyBinding::new("ctrl-shift-f8", ViewBreakpoints, ws),
        KeyBinding::new("ctrl-alt-f5", AttachToProcess, ws),
        KeyBinding::new("ctrl-k", GitCommit, ws),
        KeyBinding::new("ctrl-shift-k", GitPush, ws),
        KeyBinding::new("ctrl-alt-k", GitCommitAndPush, ws),
        KeyBinding::new("alt-1", ViewProject, ws),
        KeyBinding::new("alt-2", ViewBookmarks, ws),
        KeyBinding::new("alt-3", ViewFind, ws),
        KeyBinding::new("alt-4", ViewRun, ws),
        KeyBinding::new("alt-5", ViewDebug, ws),
        KeyBinding::new("alt-6", ViewProblems, ws),
        KeyBinding::new("alt-7", ViewStructure, ws),
        KeyBinding::new("alt-8", crate::services::ViewServices, ws),
        KeyBinding::new("alt-9", ViewGit, ws),
        KeyBinding::new("alt-0", ViewCommit, ws),
        KeyBinding::new("shift-f3", FindPrevious, ed),
        KeyBinding::new("ctrl-p", ParameterInfo, ed),
        KeyBinding::new("alt-insert", GenerateCode, ed),
        KeyBinding::new("ctrl-alt-t", crate::templates::SurroundWith, ed),
        KeyBinding::new("ctrl-alt-j", crate::templates::SurroundWithLiveTemplate, ed),
        KeyBinding::new("ctrl-shift-up", MoveStatementUp, ed),
        KeyBinding::new("ctrl-shift-down", MoveStatementDown, ed),
        KeyBinding::new("ctrl-shift-enter", crate::actions::CompleteStatement, ed),
        KeyBinding::new("ctrl-shift-delete", crate::actions::Unwrap, ed),
        KeyBinding::new("alt-shift-]", crate::actions::NextEditPoint, ed),
        KeyBinding::new("alt-shift-[", crate::actions::PreviousEditPoint, ed),
        KeyBinding::new("ctrl-alt-shift-left", crate::actions::MoveElementLeft, ed),
        KeyBinding::new("ctrl-alt-shift-right", crate::actions::MoveElementRight, ed),
        KeyBinding::new("ctrl-shift-u", ToggleCase, ed),
        KeyBinding::new("ctrl-shift-v", PasteFromHistory, ed),
        KeyBinding::new("ctrl-alt-shift-c", CopyReference, ed),
        KeyBinding::new("ctrl-alt-shift-j", SelectAllOccurrences, ed),
        KeyBinding::new("ctrl-alt-shift-t", RefactorThis, ed),
        KeyBinding::new("ctrl-alt-v", RefactorVariable, ed),
        KeyBinding::new("ctrl-alt-m", RefactorMethod, ed),
        KeyBinding::new("ctrl-alt-c", RefactorConstant, ed),
        KeyBinding::new("ctrl-alt-f", RefactorField, ed),
        KeyBinding::new("ctrl-alt-p", RefactorParameter, ed),
        KeyBinding::new("ctrl-alt-n", RefactorInline, ed),
        KeyBinding::new("ctrl-f6", RefactorSignature, ed),
        KeyBinding::new("alt-delete", RefactorSafeDelete, ed),
        KeyBinding::new("ctrl-alt-shift-k", ConvertJavaToKotlin, ed),
        KeyBinding::new("ctrl-shift-f10", RunContext, ed),
        KeyBinding::new("ctrl-b", crate::mdstyle::ToggleBold, Some(MARKDOWN)),
        KeyBinding::new("ctrl-shift-s", crate::mdstyle::ToggleStrikethrough, Some(MARKDOWN)),
        KeyBinding::new("ctrl-shift-c", crate::mdstyle::ToggleCodeSpan, Some(MARKDOWN)),
        KeyBinding::new("ctrl-shift-u", crate::mdstyle::CreateLink, Some(MARKDOWN)),
        KeyBinding::new("ctrl-enter", crate::db::ExecuteQuery, Some("DbConsole")),
        KeyBinding::new("ctrl-enter", crate::agent::SendPrompt, Some("AgentComposer || AgentQuestion")),
        KeyBinding::new("ctrl-enter", crate::git::CommitChanges, Some("CommitTree")),
        KeyBinding::new("ctrl-enter", crate::git::CommitChanges, Some("CommitMessage > Input")),
        KeyBinding::new("ctrl-alt-enter", crate::git::CommitAndPush, Some("CommitTree")),
        KeyBinding::new("ctrl-alt-enter", crate::git::CommitAndPush, Some("CommitMessage > Input")),
        KeyBinding::new("ctrl-l", crate::agent::FocusComposer, Some("AgentPanel")),
        KeyBinding::new("ctrl-f", crate::agent::FindInConversation, Some("AgentTimeline")),
        KeyBinding::new("ctrl-f5", RerunDebug, Some("DebugPanel")),
        KeyBinding::new("ctrl-shift-t", crate::term::NewTab, Some("Terminal")),
        KeyBinding::new("ctrl--", tree::CollapseAll, Some("Tree")),
        KeyBinding::new("ctrl-=", tree::ExpandSelected, Some("Tree")),
        KeyBinding::new("ctrl--", crate::testtree::CollapseAll, Some("TestTree")),
        KeyBinding::new("ctrl-=", crate::testtree::ExpandAll, Some("TestTree")),
    ]
}

pub fn bind(cx: &mut App) {
    crate::exprfield::bind_keys(cx);
    crate::pyconsole::bind_keys(cx);
    crate::syntax::register_grammars();
    crate::indent::install_rules(cx);
    let (ws, ed) = (Some(WS), Some(EDITOR));
    let defaults = vec![
        // Keep the existing bindings available to saved keymaps. Offer native Ctrl shortcuts
        // where they do not displace an existing action or a terminal control character.
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-s", SaveAll, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-w", CloseTab, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-f", FindInFile, ed),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-f", FindInFiles, Some("Input")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-f", FindInFiles, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-o", OpenFile, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-e", RecentFiles, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-home", NavigationBar, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-shift-o", OpenFolder, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-a", crate::everywhere::SearchActions, ws),
        KeyBinding::new("alt-n", crate::everywhere::ToggleNonProject, Some("QuickOpen")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-/", CommentLine, ed),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-shift-insert", ToggleColumnMode, ed),
        // navigate.back / forward (Meta+[ Meta+]) belong to history; the kit's indent on those keys is gone.
        KeyBinding::new("cmd-[", Unbind("input::Outdent".into()), Some("Input")),
        KeyBinding::new("cmd-]", Unbind("input::Indent".into()), Some("Input")),
        KeyBinding::new("escape", CloseNotifications, ws),
        KeyBinding::new("cmd-[", NavBack, ws),
        KeyBinding::new("cmd-]", NavForward, ws),
        KeyBinding::new("cmd-alt-left", NavBack, ws),
        KeyBinding::new("cmd-alt-right", NavForward, ws),
        // scratch.new
        KeyBinding::new("cmd-shift-n", crate::scratch::NewScratchFile, ws),
        KeyBinding::new("cmd-enter", crate::db::ExecuteQuery, Some("DbConsole")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-f2", crate::db::StopQuery, Some("DbConsole")),
        KeyBinding::new("cmd-f2", crate::db::StopQuery, Some("DbConsole")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-insert", crate::db::AddRow, Some("DbGrid")),
        KeyBinding::new("cmd-n", crate::db::AddRow, Some("DbGrid")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-d", crate::db::DuplicateRows, Some("DbGrid")),
        KeyBinding::new("cmd-d", crate::db::DuplicateRows, Some("DbGrid")),
        KeyBinding::new("ctrl-enter", crate::db::SubmitChanges, Some("DbTable")),
        KeyBinding::new("cmd-enter", crate::db::SubmitChanges, Some("DbTable")),
        KeyBinding::new("ctrl-alt-shift-c", CopyReference, Some("DbGrid")),
        KeyBinding::new("cmd-alt-shift-c", CopyReference, Some("DbGrid")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-y", crate::db::DeleteRows, Some("DbGrid")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-delete", crate::db::DeleteRows, Some("DbGrid")),
        KeyBinding::new("delete", crate::db::DropObjects, Some("DatabasePanel")),
        KeyBinding::new("cmd-backspace", crate::db::DropObjects, Some("DatabasePanel")),
        KeyBinding::new("alt-enter", crate::db::ExpandColumnList, Some("DbConsole")),
        KeyBinding::new("cmd-enter", crate::agent::SendPrompt, Some("AgentComposer || AgentQuestion")),
        // settings.open (IDEA: Cmd+, on macOS, Ctrl+Alt+S elsewhere)
        KeyBinding::new("cmd-,", crate::settings::OpenSettings, ws),
        KeyBinding::new("ctrl-alt-s", crate::settings::OpenSettings, ws),
        // agents.newTask
        KeyBinding::new("cmd-shift-i", crate::agent::NewTask, ws),
        KeyBinding::new("up", crate::agent::TaskUp, Some("AgentTasks")),
        KeyBinding::new("down", crate::agent::TaskDown, Some("AgentTasks")),
        KeyBinding::new("enter", crate::agent::OpenTask, Some("AgentTasks")),
        KeyBinding::new("f2", crate::agent::RenameTask, Some("AgentTasks")),
        KeyBinding::new("delete", crate::agent::DeleteTask, Some("AgentTasks")),
        KeyBinding::new("cmd-backspace", crate::agent::DeleteTask, Some("AgentTasks")),
        KeyBinding::new("up", crate::agent::CompletionUp, Some("AgentCompletion > Input")),
        KeyBinding::new("down", crate::agent::CompletionDown, Some("AgentCompletion > Input")),
        KeyBinding::new("enter", crate::agent::CompletionAccept, Some("AgentCompletion > Input")),
        KeyBinding::new("tab", crate::agent::CompletionAccept, Some("AgentCompletion > Input")),
        KeyBinding::new("escape", crate::agent::CompletionCancel, Some("AgentCompletion > Input")),
        KeyBinding::new("tab", crate::agent::AcceptSuggestion, Some("AgentComposer && suggesting > Input")),
        KeyBinding::new("up", crate::agent::RecallPrevious, Some("AgentComposer && recalling > Input")),
        KeyBinding::new("down", crate::agent::RecallNext, Some("AgentComposer && recalling > Input")),
        // agents.cycleEffort, agents.focusInput
        KeyBinding::new("alt-t", crate::agent::CycleEffort, Some("AgentComposer")),
        KeyBinding::new("cmd-l", crate::agent::FocusComposer, Some("AgentPanel")),
        // agents.findInConversation
        KeyBinding::new("cmd-f", crate::agent::FindInConversation, Some("AgentTimeline")),
        KeyBinding::new("cmd-f12", crate::agent::GoToTurn, Some("AgentPanel")),
        // navigate.findAction
        KeyBinding::new("cmd-shift-a", crate::everywhere::SearchActions, ws),
        // navigate.gotoFile, gotoSymbol, gotoLine
        KeyBinding::new("cmd-o", OpenClass, ws),
        KeyBinding::new("cmd-shift-o", OpenFile, ws),
        KeyBinding::new("cmd-alt-o", OpenSymbol, ws),
        KeyBinding::new("cmd-e", RecentFiles, ws),
        KeyBinding::new("cmd-shift-e", crate::lsp::RecentLocations, ws),
        KeyBinding::new("cmd-up", NavigationBar, ws),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-home", NavigationBar, ws),
        KeyBinding::new("cmd-l", GoToLine, ws),
        // navigate.declaration
        KeyBinding::new("cmd-b", GoToDefinition, ws),
        // navigate.implementation, navigate.typeDeclaration
        KeyBinding::new("cmd-alt-b", GotoImplementation, ws),
        KeyBinding::new("cmd-shift-b", GotoTypeDeclaration, ws),
        KeyBinding::new("ctrl-shift-b", GotoTypeDeclaration, ws),
        // code.parameterInfo, code.quickDocumentation, code.showIntentions
        KeyBinding::new("cmd-p", ParameterInfo, ed),
        // editor.chooseLookupItemReplace; without an open list Tab goes on to the editor
        KeyBinding::new("tab", crate::lsp::ChooseLookupItemReplace, ed),
        KeyBinding::new("f1", QuickDocumentation, ed),
        KeyBinding::new("ctrl-j", QuickDocumentation, ed),
        KeyBinding::new("ctrl-shift-p", crate::lsp::ExpressionTypeInfo, ed),
        KeyBinding::new("shift-f1", crate::lsp::ExternalDocumentation, ed),
        KeyBinding::new("alt-enter", ToggleCodeActions, ed),
        KeyBinding::new("alt-shift-enter", ApplyQuickFix, ed),
        // python.console.executeSelection
        // Only where it acts: elsewhere Option+Shift+E must type its dead-key character.
        KeyBinding::new("alt-shift-e", crate::pyconsole::ExecuteSelectionInPythonConsole, Some("PythonEditor")),
        KeyBinding::new("alt-shift-e", crate::pyconsole::ExecuteSelectionInPythonConsole, Some("PythonConsole")),
        // Load selection in IRB console (the Python console's shortcut)
        KeyBinding::new(
            "alt-shift-e",
            crate::irb::ExecuteSelectionInIrbConsole,
            Some("RubyEditor > Input && mode == editor"),
        ),
        KeyBinding::new(
            "alt-shift-e",
            crate::evcxr::ExecuteSelectionInRustConsole,
            Some("RustEditor > Input && mode == editor"),
        ),
        // markdown.toggleBold, toggleItalic, toggleStrikethrough, toggleCodeSpan, createLink
        KeyBinding::new("cmd-b", crate::mdstyle::ToggleBold, Some(MARKDOWN)),
        KeyBinding::new("cmd-i", crate::mdstyle::ToggleItalic, Some(MARKDOWN)),
        KeyBinding::new("cmd-shift-s", crate::mdstyle::ToggleStrikethrough, Some(MARKDOWN)),
        KeyBinding::new("cmd-shift-c", crate::mdstyle::ToggleCodeSpan, Some(MARKDOWN)),
        // code.insertLiveTemplate, code.surroundWith, code.surroundWithLiveTemplate
        KeyBinding::new("cmd-j", crate::templates::InsertLiveTemplate, ed),
        KeyBinding::new("cmd-alt-t", crate::templates::SurroundWith, ed),
        KeyBinding::new("cmd-alt-j", crate::templates::SurroundWithLiveTemplate, ed),
        // editor.nextTab / prevTab
        KeyBinding::new("cmd-shift-]", NextTab, ws),
        KeyBinding::new("cmd-shift-[", PrevTab, ws),
        KeyBinding::new("cmd-}", NextTab, ws),
        KeyBinding::new("cmd-{", PrevTab, ws),
        KeyBinding::new("ctrl-right", NextTab, ws),
        KeyBinding::new("ctrl-left", PrevTab, ws),
        // window.next, window.previous; toolwindow.hideAll, maximize
        KeyBinding::new("cmd-alt-`", crate::wintabs::NextProjectWindow, ws),
        KeyBinding::new("cmd-alt-shift-`", crate::wintabs::PreviousProjectWindow, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-]", crate::wintabs::NextProjectWindow, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-[", crate::wintabs::PreviousProjectWindow, ws),
        KeyBinding::new("cmd-shift-f12", crate::wintabs::HideAllToolWindows, ws),
        KeyBinding::new("cmd-shift-'", crate::wintabs::MaximizeToolWindow, ws),
        // editor.splitRight, nextSplitter, prevSplitter
        KeyBinding::new("cmd-\\", SplitRight, ws),
        KeyBinding::new("alt-tab", NextSplitter, ws),
        KeyBinding::new("alt-shift-tab", PrevSplitter, ws),
        // navigate.fileStructure
        KeyBinding::new("cmd-f12", FileStructure, ws),
        // macOS delivers a shifted punctuation key as the character it types, without the shift modifier.
        KeyBinding::new("ctrl->", crate::viewopts::IncreaseFontSize, ws),
        KeyBinding::new("ctrl-<", crate::viewopts::DecreaseFontSize, ws),
        // view.zoomIn, view.zoomOut, view.resetZoom
        KeyBinding::new("ctrl-alt-=", crate::viewopts::ZoomIdeIn, ws),
        KeyBinding::new("ctrl-alt--", crate::viewopts::ZoomIdeOut, ws),
        KeyBinding::new("ctrl-alt-0", crate::viewopts::ZoomIdeReset, ws),
        // find.inFile (kit), find.replaceInFile, find.next / previous, find.inPath, find.usages
        KeyBinding::new("cmd-f", FindInFile, ed),
        KeyBinding::new("cmd-r", ReplaceInFile, ed),
        KeyBinding::new("cmd-g", FindNext, ed),
        KeyBinding::new("cmd-shift-g", FindPrevious, ed),
        KeyBinding::new("cmd-home", MoveToStart, Some("Input")),
        KeyBinding::new("cmd-end", MoveToEnd, Some("Input")),
        KeyBinding::new("cmd-shift-home", SelectToStart, Some("Input")),
        KeyBinding::new("cmd-shift-end", SelectToEnd, Some("Input")),
        KeyBinding::new("cmd-shift-f", FindInFiles, Some("Input")),
        KeyBinding::new("cmd-shift-f", FindInFiles, ws),
        KeyBinding::new("cmd-shift-r", crate::find_popup::ReplaceInFiles, ws),
        KeyBinding::new("cmd-shift-r", crate::find_popup::ReplaceInFiles, Some("Input")),
        KeyBinding::new("escape", QuickClose, Some("FindPopup")),
        KeyBinding::new("alt-f7", FindReferences, ws),
        KeyBinding::new("cmd-alt-f7", ShowUsages, ws),
        KeyBinding::new("cmd-f7", FindUsagesInFile, ed),
        // navigate.nextError, navigate.prevError
        KeyBinding::new("f2", NextProblem, ed),
        KeyBinding::new("shift-f2", PrevProblem, ed),
        // navigate.superMethod, navigate.relatedSymbol, navigate.headerSource
        KeyBinding::new("cmd-u", GotoSuperMethod, ws),
        // navigate.related (IntelliJ: Ctrl+Cmd+Up on macOS, Ctrl+Alt+Home elsewhere)
        KeyBinding::new("ctrl-cmd-up", GotoRelated, ws),
        KeyBinding::new("ctrl-alt-home", GotoRelated, ws),
        KeyBinding::new("f10", crate::lsp::SwitchHeaderSource, ed),
        // code.reformat, code.reformatWithPrettier, code.optimizeImports
        KeyBinding::new("cmd-alt-l", FormatDocument, ws),
        KeyBinding::new("cmd-alt-shift-l", crate::reformat::ReformatFile, ws),
        KeyBinding::new("cmd-alt-shift-p", ReformatWithPrettier, ws),
        KeyBinding::new("ctrl-alt-o", OptimizeImports, ws),
        // code.commentLine / commentBlock
        KeyBinding::new("cmd-/", CommentLine, ed),
        KeyBinding::new("cmd-alt-/", CommentBlock, ed),
        KeyBinding::new("ctrl-shift-/", CommentBlock, ed),
        KeyBinding::new("ctrl-?", CommentBlock, ed),
        // code.extendSelection / shrinkSelection
        KeyBinding::new("alt-up", ExtendSelection, ed),
        KeyBinding::new("alt-down", ShrinkSelection, ed),
        // code.duplicateLine, deleteLine, moveLine, moveStatement
        KeyBinding::new("cmd-d", DuplicateLine, ed),
        KeyBinding::new("cmd-backspace", DeleteLine, ed),
        KeyBinding::new("alt-shift-up", MoveLineUp, ed),
        KeyBinding::new("alt-shift-down", MoveLineDown, ed),
        KeyBinding::new("cmd-shift-up", MoveStatementUp, ed),
        KeyBinding::new("cmd-shift-down", MoveStatementDown, ed),
        KeyBinding::new("cmd-shift-enter", crate::actions::CompleteStatement, ed),
        KeyBinding::new("cmd-shift-delete", crate::actions::Unwrap, ed),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-alt-right", crate::actions::NextEditPoint, ed),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-alt-left", crate::actions::PreviousEditPoint, ed),
        KeyBinding::new("cmd-alt-shift-left", crate::actions::MoveElementLeft, ed),
        KeyBinding::new("cmd-alt-shift-right", crate::actions::MoveElementRight, ed),
        // code.joinLines, toggleCase, startNewLine; editor.pasteHistory
        KeyBinding::new("ctrl-shift-j", JoinLines, ed),
        KeyBinding::new("cmd-shift-u", ToggleCase, ed),
        KeyBinding::new("alt-shift-u", CycleCase, ed),
        KeyBinding::new("cmd-shift-u", crate::mdstyle::CreateLink, Some(MARKDOWN)),
        KeyBinding::new("shift-enter", StartNewLine, ed),
        KeyBinding::new("shift-enter", crate::notebook::RunCellAndSelectBelow, Some("Notebook")),
        KeyBinding::new("shift-enter", crate::notebook::RunCellAndSelectBelow, Some("Notebook > Input")),
        KeyBinding::new("cmd-shift-v", PasteFromHistory, ed),
        // editor.copyReference
        KeyBinding::new("cmd-alt-shift-c", CopyReference, ed),
        // code.addCaretNextOccurrence, selectAllOccurrences, addCaretsToLineEnds
        KeyBinding::new("ctrl-g", AddNextOccurrence, ed),
        KeyBinding::new("ctrl-cmd-g", SelectAllOccurrences, ed),
        KeyBinding::new("ctrl-shift-g", UnselectOccurrence, ed),
        KeyBinding::new("alt-shift-g", CaretsToLineEnds, ed),
        // editor.toggleColumnSelection
        KeyBinding::new("cmd-shift-8", ToggleColumnMode, ed),
        // editor.cloneCaretAbove / Below is the double Alt press, which a key table cannot hold; the kit's cmd-alt-Up/Down stay
        // refactor.rename
        KeyBinding::new("shift-f6", RenameSymbol, ws),
        // refactor.thisMenu, move, extractVariable, extractMethod, extractConstant, inline; code.generate
        KeyBinding::new("ctrl-t", RefactorThis, ed),
        KeyBinding::new("f6", RefactorMove, ed),
        KeyBinding::new("cmd-alt-v", RefactorVariable, ed),
        KeyBinding::new("cmd-alt-m", RefactorMethod, ed),
        KeyBinding::new("cmd-alt-c", RefactorConstant, ed),
        // refactor.extractField, extractParameter
        KeyBinding::new("cmd-alt-f", RefactorField, ed),
        KeyBinding::new("cmd-alt-p", RefactorParameter, ed),
        KeyBinding::new("cmd-alt-n", RefactorInline, ed),
        KeyBinding::new("cmd-n", GenerateCode, ed),
        // code.convertJavaToKotlin
        KeyBinding::new("cmd-alt-shift-k", ConvertJavaToKotlin, ed),
        // code.overrideMethods, code.implementMethods
        KeyBinding::new("ctrl-o", crate::memberchooser::OverrideMethods, ed),
        KeyBinding::new("ctrl-i", crate::memberchooser::ImplementMethods, ed),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-i", crate::mdstyle::ToggleItalic, Some(MARKDOWN)),
        // refactor.changeSignature, safeDelete
        KeyBinding::new("cmd-f6", RefactorSignature, ed),
        // localHistory.recentChanges
        KeyBinding::new("alt-shift-c", RecentChanges, ws),
        KeyBinding::new("cmd-delete", RefactorSafeDelete, ed),
        // file.save, file.openProject, editor.closeTab
        KeyBinding::new("cmd-s", SaveAll, ws),
        KeyBinding::new("cmd-shift-alt-o", OpenFolder, ws),
        KeyBinding::new("cmd-w", CloseTab, ws),
        // navigate.gotoTest takes ⇧⌘T as in IntelliJ; editor.reopenClosedTab moves to ⌥⇧⌘T.
        KeyBinding::new("cmd-shift-t", crate::gototest::GotoTest, ws),
        KeyBinding::new("cmd-alt-shift-t", ReopenClosedTab, ws),
        // analyze.inspectFile and Run Inspection by Name, as in IntelliJ
        KeyBinding::new("alt-shift-i", crate::inspect::InspectCurrentFile, ws),
        KeyBinding::new("cmd-alt-shift-h", crate::inspect::ConfigureCurrentFile, ws),
        KeyBinding::new("cmd-alt-shift-i", crate::inspect::RunInspectionByName, ws),
        KeyBinding::new("alt-enter", crate::inspect::InspectionQuickFixes, Some("InspectionResults")),
        KeyBinding::new("cmd-q", Quit, ws),
        // toolwindow.project, find, commit, run, debug, problems, git, terminal
        KeyBinding::new("cmd-1", ViewProject, ws),
        KeyBinding::new("cmd-3", ViewFind, ws),
        KeyBinding::new("cmd-0", ViewCommit, ws),
        KeyBinding::new("cmd-4", ViewRun, ws),
        KeyBinding::new("cmd-5", ViewDebug, ws),
        KeyBinding::new("cmd-6", ViewProblems, ws),
        KeyBinding::new("cmd-7", ViewStructure, ws),
        KeyBinding::new("cmd-2", ViewBookmarks, ws),
        KeyBinding::new("f3", crate::bookmarks::ToggleBookmark, ws),
        KeyBinding::new("cmd-f3", crate::bookmarks::ShowBookmarks, ws),
        KeyBinding::new("alt-f3", crate::bookmarks::ToggleBookmarkWithMnemonic, ws),
        KeyBinding::new("alt-enter", crate::problems::ShowQuickFixes, Some("ProblemsPanel")),
        KeyBinding::new("cmd-c", crate::todo::CopyTodo, Some("TodoPanel")),
        KeyBinding::new("f4", crate::todo::JumpToTodo, Some("TodoPanel")),
        KeyBinding::new("enter", crate::bookmarks::OpenBookmark, Some("BookmarksPanel")),
        KeyBinding::new("f4", crate::bookmarks::OpenBookmark, Some("BookmarksPanel")),
        KeyBinding::new("up", crate::bookmarks::BookmarkUp, Some("BookmarksPanel")),
        KeyBinding::new("down", crate::bookmarks::BookmarkDown, Some("BookmarksPanel")),
        KeyBinding::new("f2", crate::bookmarks::RenameBookmark, Some("BookmarksPanel")),
        KeyBinding::new("delete", crate::bookmarks::DeleteBookmark, Some("BookmarksPanel")),
        KeyBinding::new("backspace", crate::bookmarks::DeleteBookmark, Some("BookmarksPanel")),
        KeyBinding::new("ctrl-h", crate::hierarchy::TypeHierarchy, ws),
        KeyBinding::new("ctrl-alt-h", crate::hierarchy::CallHierarchy, ws),
        KeyBinding::new("ctrl-shift-h", crate::hierarchy::MethodHierarchy, ws),
        KeyBinding::new("ctrl-shift-0", crate::bookmarks::ToggleMnemonic0, ws),
        KeyBinding::new("ctrl-0", crate::bookmarks::GotoMnemonic0, ws),
        KeyBinding::new("ctrl-shift-1", crate::bookmarks::ToggleMnemonic1, ws),
        KeyBinding::new("ctrl-1", crate::bookmarks::GotoMnemonic1, ws),
        KeyBinding::new("ctrl-shift-2", crate::bookmarks::ToggleMnemonic2, ws),
        KeyBinding::new("ctrl-2", crate::bookmarks::GotoMnemonic2, ws),
        KeyBinding::new("ctrl-shift-3", crate::bookmarks::ToggleMnemonic3, ws),
        KeyBinding::new("ctrl-3", crate::bookmarks::GotoMnemonic3, ws),
        KeyBinding::new("ctrl-shift-4", crate::bookmarks::ToggleMnemonic4, ws),
        KeyBinding::new("ctrl-4", crate::bookmarks::GotoMnemonic4, ws),
        KeyBinding::new("ctrl-shift-5", crate::bookmarks::ToggleMnemonic5, ws),
        KeyBinding::new("ctrl-5", crate::bookmarks::GotoMnemonic5, ws),
        KeyBinding::new("ctrl-shift-6", crate::bookmarks::ToggleMnemonic6, ws),
        KeyBinding::new("ctrl-6", crate::bookmarks::GotoMnemonic6, ws),
        KeyBinding::new("ctrl-shift-7", crate::bookmarks::ToggleMnemonic7, ws),
        KeyBinding::new("ctrl-7", crate::bookmarks::GotoMnemonic7, ws),
        KeyBinding::new("ctrl-shift-8", crate::bookmarks::ToggleMnemonic8, ws),
        KeyBinding::new("ctrl-8", crate::bookmarks::GotoMnemonic8, ws),
        KeyBinding::new("ctrl-shift-9", crate::bookmarks::ToggleMnemonic9, ws),
        KeyBinding::new("ctrl-9", crate::bookmarks::GotoMnemonic9, ws),
        KeyBinding::new("cmd-8", crate::services::ViewServices, ws),
        KeyBinding::new("cmd-9", ViewGit, ws),
        KeyBinding::new("alt-f12", ViewTerminal, ws),
        // run.run, run.debug, run.stop; a terminal keeps ctrl-r and ctrl-d for the shell
        KeyBinding::new("ctrl-r", RunSelected, ws),
        KeyBinding::new("ctrl-d", StartDebug, ws),
        // run.runContext / run.debugContext
        KeyBinding::new("ctrl-shift-r", RunContext, ed),
        KeyBinding::new("ctrl-shift-d", DebugContext, ed),
        KeyBinding::new("ctrl-r", NoAction, Some("Terminal")),
        KeyBinding::new("ctrl-d", NoAction, Some("Terminal")),
        KeyBinding::new("cmd-f", crate::term::Find, Some("Terminal")),
        KeyBinding::new("cmd-t", crate::term::NewTab, Some("Terminal")),
        KeyBinding::new("escape", QuickClose, Some("FindBar")),
        // Ctrl+F2 off macOS, where cmd is the Windows/Super key; menus show the first binding.
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-f2", StopSelected, ws),
        KeyBinding::new("cmd-f2", StopSelected, ws),
        KeyBinding::new("cmd-f9", BuildProject, ws),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-f2", StopDebug, ws),
        KeyBinding::new("cmd-f2", StopDebug, ws),
        // debug.toggleBreakpoint, stepOver, stepInto, stepOut, resume, runToCursor
        KeyBinding::new("cmd-f8", ToggleBreakpoint, ws),
        KeyBinding::new("f8", StepOver, ws),
        KeyBinding::new("f7", StepInto, ws),
        KeyBinding::new("shift-f8", StepOut, ws),
        KeyBinding::new("f9", Resume, ws),
        KeyBinding::new("alt-f9", RunToCursor, ws),
        KeyBinding::new("cmd-r", RerunDebug, Some("DebugPanel")),
        KeyBinding::new("cmd-alt-r", Resume, ws),
        KeyBinding::new("cmd-shift-f8", ViewBreakpoints, ws),
        KeyBinding::new("alt-f10", ShowExecutionPoint, ws),
        KeyBinding::new("alt-f8", EvaluateDialog, ws),
        KeyBinding::new("f3", crate::debug::MarkObject, Some("DebugPanel && !Input")),
        KeyBinding::new("alt-shift-up", MoveWatchUp, Some("DebugPanel && !Input")),
        KeyBinding::new("alt-shift-down", MoveWatchDown, Some("DebugPanel && !Input")),
        KeyBinding::new("alt-shift-f5", AttachToProcess, ws),
        // vcs.update, vcs.push, vcs.commit
        KeyBinding::new("cmd-t", GitPull, ws),
        KeyBinding::new("cmd-shift-k", GitPush, ws),
        KeyBinding::new("cmd-k", GitCommit, ws),
        KeyBinding::new("cmd-alt-k", GitCommitAndPush, ws),
        KeyBinding::new("ctrl-alt-shift-down", crate::difftab::NextChange, Some("DiffTab")),
        KeyBinding::new("ctrl-alt-shift-up", crate::difftab::PreviousChange, Some("DiffTab")),
        KeyBinding::new("cmd-enter", crate::git::CommitChanges, Some("CommitTree")),
        KeyBinding::new("cmd-enter", crate::git::CommitChanges, Some("CommitMessage > Input")),
        KeyBinding::new("cmd-alt-enter", crate::git::CommitAndPush, Some("CommitTree")),
        KeyBinding::new("cmd-alt-enter", crate::git::CommitAndPush, Some("CommitMessage > Input")),
        KeyBinding::new("ctrl-alt-m", crate::git::ToggleAmend, Some("CommitPanel")),
        KeyBinding::new("ctrl-m", crate::git::ShowHistory, Some("CommitPanel")),
        KeyBinding::new("cmd-alt-l", crate::git::ReformatMessage, Some("CommitPanel")),
        KeyBinding::new("ctrl-space", crate::git::CompleteMessage, Some("CommitMessage")),
        // project view: project.rename, project.open, project.delete
        KeyBinding::new("enter", tree::Open, Some("Tree")),
        KeyBinding::new("f4", tree::Open, Some("Tree")),
        KeyBinding::new("cmd-down", tree::Open, Some("Tree")),
        KeyBinding::new("shift-f6", tree::Rename, Some("Tree")),
        KeyBinding::new("f6", tree::MoveTo, Some("Tree")),
        KeyBinding::new("f5", tree::CopyTo, Some("Tree")),
        KeyBinding::new("cmd-backspace", tree::Delete, Some("Tree")),
        KeyBinding::new("delete", tree::Delete, Some("Tree")),
        KeyBinding::new("backspace", tree::Delete, Some("Tree")),
        KeyBinding::new("up", tree::Up, Some("Tree")),
        KeyBinding::new("down", tree::Down, Some("Tree")),
        KeyBinding::new("left", tree::Left, Some("Tree")),
        KeyBinding::new("right", tree::Right, Some("Tree")),
        KeyBinding::new("home", tree::Home, Some("Tree")),
        KeyBinding::new("end", tree::End, Some("Tree")),
        KeyBinding::new("pageup", tree::PageUp, Some("Tree")),
        KeyBinding::new("pagedown", tree::PageDown, Some("Tree")),
        KeyBinding::new("shift-up", tree::ExtendUp, Some("Tree")),
        KeyBinding::new("shift-down", tree::ExtendDown, Some("Tree")),
        KeyBinding::new("ctrl-enter", tree::NewPopup, Some("Tree")),
        KeyBinding::new("cmd--", tree::CollapseAll, Some("Tree")),
        KeyBinding::new("up", crate::sanitizers::Up, Some("SanitizerTree")),
        KeyBinding::new("down", crate::sanitizers::Down, Some("SanitizerTree")),
        KeyBinding::new("left", crate::sanitizers::Left, Some("SanitizerTree")),
        KeyBinding::new("right", crate::sanitizers::Right, Some("SanitizerTree")),
        KeyBinding::new("enter", crate::sanitizers::Open, Some("SanitizerTree")),
        KeyBinding::new("f4", crate::sanitizers::Open, Some("SanitizerTree")),
        KeyBinding::new("cmd--", crate::testtree::CollapseAll, Some("TestTree")),
        KeyBinding::new("cmd-=", crate::testtree::ExpandAll, Some("TestTree")),
        KeyBinding::new("cmd-=", tree::ExpandSelected, Some("Tree")),
        KeyBinding::new("escape", tree::Cancel, Some("Tree")),
        // lists of the quick open and the search results
        KeyBinding::new("up", crate::logcat::OlderFilter, Some("LogcatFilter > Input")),
        KeyBinding::new("down", crate::logcat::NewerFilter, Some("LogcatFilter > Input")),
        // The CSV / TSV grid edits the document, so undo and redo take the text editor's keys.
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-z", gpui_kit::component::input::Undo, Some("DelimitedGrid")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-z", gpui_kit::component::input::Redo, Some("DelimitedGrid")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-z", gpui_kit::component::input::Undo, Some("DelimitedGrid")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-y", gpui_kit::component::input::Redo, Some("DelimitedGrid")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", crate::logcat::CopyLines, Some("Logcat")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", crate::logcat::CopyLines, Some("Logcat")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", crate::git::CopyFiles, Some("GitLogFiles")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", crate::git::CopyFiles, Some("GitLogFiles")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-a", crate::logcat::SelectAllLines, Some("Logcat")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-a", crate::logcat::SelectAllLines, Some("Logcat")),
        KeyBinding::new("up", crate::lspconsole::LineUp, Some("LspConsole")),
        KeyBinding::new("down", crate::lspconsole::LineDown, Some("LspConsole")),
        KeyBinding::new("pageup", crate::lspconsole::PageUp, Some("LspConsole")),
        KeyBinding::new("pagedown", crate::lspconsole::PageDown, Some("LspConsole")),
        KeyBinding::new("up", QuickUp, Some("QuickOpen > Input")),
        KeyBinding::new("down", QuickDown, Some("QuickOpen > Input")),
        KeyBinding::new("left", QuickLeft, Some("QuickOpen > Input")),
        KeyBinding::new("right", QuickRight, Some("QuickOpen > Input")),
        KeyBinding::new("escape", QuickClose, Some("QuickOpen > Input")),
        KeyBinding::new("tab", crate::quick::TickRow, Some("TickList > Input")),
        KeyBinding::new("up", ResultUp, Some("SearchResults")),
        KeyBinding::new("down", ResultDown, Some("SearchResults")),
        KeyBinding::new("enter", ResultOpen, Some("SearchResults")),
        KeyBinding::new("f4", ResultOpen, Some("SearchResults")),
    ];
    // First, so that menus show them and every other binding of the same key wins.
    #[cfg(not(target_os = "macos"))]
    let defaults: Vec<_> = ctrl_shortcuts().into_iter().chain(defaults).collect();
    crate::settings::keymap::set_defaults(&defaults, cx);
    cx.bind_keys(defaults);
    // the shell and its programs own these
    for key in [
        #[cfg(not(target_os = "macos"))]
        "ctrl-s",
        #[cfg(not(target_os = "macos"))]
        "ctrl-w",
        #[cfg(not(target_os = "macos"))]
        "ctrl-e",
        #[cfg(not(target_os = "macos"))]
        "ctrl-n",
        #[cfg(not(target_os = "macos"))]
        "ctrl-b",
        #[cfg(not(target_os = "macos"))]
        "ctrl-u",
        #[cfg(not(target_os = "macos"))]
        "ctrl-k",
        #[cfg(not(target_os = "macos"))]
        "ctrl-\\",
        #[cfg(not(target_os = "macos"))]
        "f11",
        #[cfg(not(target_os = "macos"))]
        "alt-0",
        #[cfg(not(target_os = "macos"))]
        "alt-1",
        #[cfg(not(target_os = "macos"))]
        "alt-2",
        #[cfg(not(target_os = "macos"))]
        "alt-3",
        #[cfg(not(target_os = "macos"))]
        "alt-4",
        #[cfg(not(target_os = "macos"))]
        "alt-5",
        #[cfg(not(target_os = "macos"))]
        "alt-6",
        #[cfg(not(target_os = "macos"))]
        "alt-7",
        #[cfg(not(target_os = "macos"))]
        "alt-8",
        #[cfg(not(target_os = "macos"))]
        "alt-9",
        "ctrl-h",
        "ctrl-alt-h",
        "ctrl-left",
        "ctrl-right",
        "f3",
        "alt-f3",
        "ctrl-0",
        "ctrl-1",
        "ctrl-2",
        "ctrl-3",
        "ctrl-4",
        "ctrl-5",
        "ctrl-6",
        "ctrl-7",
        "ctrl-8",
        "ctrl-9",
        "ctrl-shift-0",
        "ctrl-shift-1",
        "ctrl-shift-2",
        "ctrl-shift-3",
        "ctrl-shift-4",
        "ctrl-shift-5",
        "ctrl-shift-6",
        "ctrl-shift-7",
        "ctrl-shift-8",
        "ctrl-shift-9",
    ] {
        cx.bind_keys([KeyBinding::new(key, NoAction, Some("Terminal"))]);
    }
    crate::settings::keymap::sync(cx);
}

/// One action of Settings › Keymap: the web id its override is stored under (`keymapOverrides`),
/// its name and group, and a value of it.
pub struct KeymapAction {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub action: Box<dyn Action>,
}

fn a<A: Action + Default>(group: &'static str, id: &'static str, label: &'static str) -> KeymapAction {
    KeymapAction { id, label, group, action: Box::new(A::default()) }
}

/// The actions the Keymap page lists, in the order of the web keymap; list and tree navigation keys
/// stay with their views.
pub fn keymap_actions() -> Vec<KeymapAction> {
    use crate::bookmarks as bm;
    vec![
        a::<crate::settings::OpenSettings>("File", "file.settings", "Settings\u{2026}"),
        a::<SaveAll>("File", "file.save", "Save All"),
        a::<crate::exporthtml::ExportToHtml>("File", "file.exportToHtml", "Export to HTML\u{2026}"),
        a::<ImportJetBrainsSettings>("File", "file.importJetBrainsSettings", "Import JetBrains Settings…"),
        a::<RenameProject>("File", "file.renameProject", "Rename Project\u{2026}"),
        a::<SaveContext>("File", "context.save", "Save Context…"),
        a::<RestoreContext>("File", "context.restore", "Restore Context…"),
        a::<DeleteContext>("File", "context.delete", "Delete Context…"),
        a::<UndoContext>("File", "context.undo", "Undo Context Switch"),
        a::<OpenFolder>("File", "file.openProject", "Open\u{2026}"),
        a::<CloseTab>("File", "editor.closeTab", "Close Tab"),
        a::<ReopenClosedTab>("File", "editor.reopenClosedTab", "Reopen Closed Tab"),
        a::<Quit>("File", "app.quit", "Quit"),
        a::<crate::everywhere::SearchActions>("Navigate", "navigate.findAction", "Find Action\u{2026}"),
        a::<OpenClass>("Navigate", "navigate.gotoClass", "Go to Class\u{2026}"),
        a::<OpenFile>("Navigate", "navigate.gotoFile", "Go to File\u{2026}"),
        a::<OpenSymbol>("Navigate", "navigate.gotoSymbol", "Go to Symbol\u{2026}"),
        a::<GoToLine>("Navigate", "navigate.gotoLine", "Go to Line\u{2026}"),
        a::<RecentFiles>("Navigate", "navigate.recentFiles", "Recent Files"),
        a::<crate::lsp::RecentLocations>("Navigate", "navigate.recentLocations", "Recent Locations"),
        a::<NavigationBar>("Navigate", "navigate.navigationBar", "Navigation Bar"),
        a::<NavBack>("Navigate", "navigate.back", "Back"),
        a::<NavForward>("Navigate", "navigate.forward", "Forward"),
        a::<GoToDefinition>("Navigate", "navigate.declaration", "Declaration or Usages"),
        a::<GotoImplementation>("Navigate", "navigate.implementation", "Implementation(s)"),
        a::<GotoTypeDeclaration>("Navigate", "navigate.typeDeclaration", "Type Declaration"),
        a::<GotoSuperMethod>("Navigate", "navigate.superMethod", "Super Method"),
        a::<FileStructure>("Navigate", "navigate.fileStructure", "File Structure"),
        a::<NextProblem>("Navigate", "navigate.nextError", "Next Highlighted Error"),
        a::<PrevProblem>("Navigate", "navigate.prevError", "Previous Highlighted Error"),
        a::<crate::hierarchy::TypeHierarchy>("Navigate", "navigate.typeHierarchy", "Type Hierarchy"),
        a::<crate::hierarchy::CallHierarchy>("Navigate", "navigate.callHierarchy", "Call Hierarchy"),
        a::<crate::hierarchy::MethodHierarchy>("Navigate", "navigate.methodHierarchy", "Method Hierarchy"),
        a::<bm::ToggleBookmark>("Navigate", "navigate.toggleBookmark", "Toggle Bookmark"),
        a::<bm::ToggleBookmarkWithMnemonic>(
            "Navigate",
            "navigate.toggleBookmarkWithMnemonic",
            "Toggle Bookmark with Mnemonic",
        ),
        a::<bm::ShowBookmarks>("Navigate", "navigate.showBookmarks", "Show Bookmarks"),
        a::<bm::BookmarkOpenTabs>("Navigate", "bookmarks.bookmarkOpenTabs", "Bookmark Open Tabs\u{2026}"),
        a::<NextTab>("Window", "editor.nextTab", "Select Next Tab"),
        a::<PrevTab>("Window", "editor.prevTab", "Select Previous Tab"),
        a::<crate::workspace::GoToTab1>("Window", "editor.goToTab1", "Select Tab 1"),
        a::<crate::workspace::GoToTab2>("Window", "editor.goToTab2", "Select Tab 2"),
        a::<crate::workspace::GoToTab3>("Window", "editor.goToTab3", "Select Tab 3"),
        a::<crate::workspace::GoToTab4>("Window", "editor.goToTab4", "Select Tab 4"),
        a::<crate::workspace::GoToTab5>("Window", "editor.goToTab5", "Select Tab 5"),
        a::<crate::workspace::GoToTab6>("Window", "editor.goToTab6", "Select Tab 6"),
        a::<crate::workspace::GoToTab7>("Window", "editor.goToTab7", "Select Tab 7"),
        a::<crate::workspace::GoToTab8>("Window", "editor.goToTab8", "Select Tab 8"),
        a::<crate::workspace::GoToTab9>("Window", "editor.goToTab9", "Select Tab 9"),
        a::<crate::workspace::GoToLastTab>("Window", "editor.goToLastTab", "Select Last Tab"),
        a::<SplitRight>("Window", "editor.splitRight", "Split Right"),
        a::<NextSplitter>("Window", "editor.nextSplitter", "Next Splitter"),
        a::<PrevSplitter>("Window", "editor.prevSplitter", "Previous Splitter"),
        a::<ViewProject>("Tool Windows", "toolwindow.project", "Project"),
        a::<ViewBookmarks>("Tool Windows", "toolwindow.bookmarks", "Bookmarks"),
        a::<ViewFind>("Tool Windows", "toolwindow.find", "Find"),
        a::<ViewRun>("Tool Windows", "toolwindow.run", "Run"),
        a::<ViewDebug>("Tool Windows", "toolwindow.debug", "Debug"),
        a::<ViewProblems>("Tool Windows", "toolwindow.problems", "Problems"),
        a::<crate::lspconsole::ViewLspConsole>("Tool Windows", "toolwindow.lspConsole", "LSP Console"),
        a::<crate::lspconsole::ToggleTrace>("Tool Windows", "lspConsole.toggleTrace", "Toggle LSP Trace"),
        a::<crate::lspconsole::ClearTrace>("Tool Windows", "lspConsole.clear", "Clear LSP Trace"),
        a::<ViewStructure>("Tool Windows", "toolwindow.structure", "Structure"),
        a::<ViewGit>("Tool Windows", "toolwindow.git", "Git"),
        a::<ViewCommit>("Tool Windows", "toolwindow.commit", "Commit"),
        a::<ViewTerminal>("Tool Windows", "toolwindow.terminal", "Terminal"),
        a::<DetachTerminal>("Tool Windows", "toolwindow.terminal.detach", "Detach Terminal"),
        a::<DockTerminal>("Tool Windows", "toolwindow.terminal.dock", "Dock Terminal"),
        a::<FindInFile>("Find", "find.inFile", "Find\u{2026}"),
        a::<ReplaceInFile>("Find", "find.replaceInFile", "Replace\u{2026}"),
        a::<FindNext>("Find", "find.next", "Find Next"),
        a::<FindPrevious>("Find", "find.previous", "Find Previous"),
        a::<FindInFiles>("Find", "find.inPath", "Find in Files\u{2026}"),
        a::<crate::find_popup::ReplaceInFiles>("Find", "find.replaceInPath", "Replace in Files\u{2026}"),
        a::<crate::structural::SearchStructurally>(
            "Find",
            "analysis.searchStructurally",
            "Search Structurally\u{2026}",
        ),
        a::<crate::structural::ReplaceStructurally>(
            "Find",
            "analysis.replaceStructurally",
            "Replace Structurally\u{2026}",
        ),
        a::<crate::structural::LocateDuplicates>("Code", "analysis.locateDuplicates", "Locate Duplicates\u{2026}"),
        a::<crate::structural::PackageCycles>("Code", "analysis.packageCycles", "Analyze Java Package Cycles\u{2026}"),
        a::<crate::structural::GoVetProject>("Code", "go.vetProject", "Check Project with go vet"),
        a::<crate::structural::DataFlowTo>("Code", "analysis.dataFlowTo", "Data Flow to Here\u{2026}"),
        a::<crate::structural::DataFlowFrom>("Code", "analysis.dataFlowFrom", "Data Flow from Here\u{2026}"),
        a::<FindReferences>("Find", "find.usages", "Find Usages"),
        a::<ShowUsages>("Find", "find.showUsages", "Show Usages"),
        a::<FindUsagesInFile>("Find", "find.usagesInFile", "Find Usages in File"),
        a::<crate::lsp::ChooseLookupItemReplace>(
            "Code",
            "editor.chooseLookupItemReplace",
            "Choose Lookup Item Replace",
        ),
        a::<ParameterInfo>("Code", "code.parameterInfo", "Parameter Info"),
        a::<QuickDocumentation>("Code", "code.quickDocumentation", "Quick Documentation"),
        a::<crate::lsp::ExpressionTypeInfo>("View", "code.expressionTypeInfo", "Expression Type Info"),
        a::<crate::lsp::ExternalDocumentation>("View", "code.externalDocumentation", "External Documentation"),
        a::<crate::lsp::ShowMacroExpansion>("View", "code.showMacroExpansion", "Show Macro Expansion"),
        a::<crate::tokeninfo::InspectSemanticToken>("View", "view.inspectSemanticToken", "Inspect Semantic Token"),
        a::<crate::android::preview::ShowAndroidPreview>("View", "android.preview.show", "Android Preview"),
        a::<crate::android::preview::RefreshAndroidPreview>(
            "View",
            "android.preview.refresh",
            "Refresh Android Preview",
        ),
        a::<crate::android::preview::CancelAndroidPreview>("View", "android.preview.cancel", "Cancel Android Preview"),
        a::<ToggleCodeActions>("Code", "code.showIntentions", "Show Context Actions"),
        a::<ApplyQuickFix>("Code", "code.applyQuickFix", "Apply Quick Fix"),
        a::<FormatDocument>("Code", "code.reformat", "Reformat Code"),
        a::<crate::reformat::ReformatFile>("Code", "code.reformatDialog", "Reformat File\u{2026}"),
        a::<ReformatChangedText>("Code", "code.reformatChangedText", "Reformat Changed Text"),
        a::<crate::detekt::RunDetekt>("Code", "code.runDetekt", "Run Detekt"),
        a::<crate::detekt::AddToDetektBaseline>("Code", "code.addToDetektBaseline", "Add to Detekt Baseline\u{2026}"),
        a::<crate::recorder::StartRecordingMacro>("Macros", "macros.start", "Start Recording Macro"),
        a::<crate::recorder::StopRecordingMacro>("Macros", "macros.stop", "Stop Recording Macro"),
        a::<crate::recorder::PlayLastMacro>("Macros", "macros.last", "Play Last Macro"),
        a::<crate::recorder::NameLastMacro>("Macros", "macros.name", "Name Last Macro…"),
        a::<CompareFiles>("File", "file.compare", "Compare Files…"),
        a::<CompareWithClipboard>("Edit", "compare.withClipboard", "Compare with Clipboard"),
        a::<ReformatWithPrettier>("Code", "code.reformatWithPrettier", "Reformat with Prettier"),
        a::<OptimizeImports>("Code", "code.optimizeImports", "Optimize Imports"),
        a::<crate::inspect::ConfigureCurrentFile>(
            "Code",
            "editor.highlightingLevel",
            "Configure Current File Analysis\u{2026}",
        ),
        a::<RearrangeCode>("Code", "code.rearrange", "Rearrange Code"),
        a::<crate::notebook::RunCellAndSelectBelow>(
            "Code",
            "notebook.runCellAndSelectBelow",
            "Run Cell and Select Below",
        ),
        a::<crate::notebook::RunAboveCells>("Code", "notebook.runAboveCells", "Run Above Cells"),
        a::<crate::notebook::RunCellAndBelow>("Code", "notebook.runCellAndBelow", "Run Cell and Below"),
        a::<crate::notebook::SplitCell>("Code", "notebook.splitCell", "Split Cell"),
        a::<crate::notebook::MergeCellAbove>("Code", "notebook.mergeCellAbove", "Merge Cell Above"),
        a::<crate::notebook::MergeCellBelow>("Code", "notebook.mergeCellBelow", "Merge Cell Below"),
        a::<GenerateCode>("Code", "code.generate", "Generate\u{2026}"),
        a::<crate::kmpactuals::GenerateMissingActuals>(
            "Code",
            "code.generateMissingActuals",
            "Generate Missing Actuals\u{2026}",
        ),
        a::<ConvertJavaToKotlin>("Code", "code.convertJavaToKotlin", "Convert Java File to Kotlin File"),
        a::<crate::tsclient::GenerateTypeScriptClient>(
            "Code",
            "code.generateTypeScriptClient",
            "Generate TypeScript Client\u{2026}",
        ),
        a::<crate::kotlinfill::FillMissingArguments>("Code", "code.fillMissingArguments", "Fill Missing Arguments"),
        a::<crate::kotlinfill::FillAllArguments>("Code", "code.fillAllArguments", "Fill All Arguments"),
        a::<crate::golang::GoModGet>("Code", "go.addModule", "Add Go Module\u{2026}"),
        a::<crate::templates::InsertLiveTemplate>("Code", "code.insertLiveTemplate", "Insert Live Template\u{2026}"),
        a::<crate::templates::SurroundWith>("Code", "code.surroundWith", "Surround With\u{2026}"),
        a::<crate::actions::Unwrap>("Code", "code.unwrap", "Unwrap/Remove\u{2026}"),
        a::<crate::templates::SurroundWithLiveTemplate>(
            "Code",
            "code.surroundWithLiveTemplate",
            "Surround with Live Template\u{2026}",
        ),
        a::<CommentLine>("Code", "code.commentLine", "Comment with Line Comment"),
        a::<CommentBlock>("Code", "code.commentBlock", "Comment with Block Comment"),
        a::<ExtendSelection>("Code", "code.extendSelection", "Extend Selection"),
        a::<ShrinkSelection>("Code", "code.shrinkSelection", "Shrink Selection"),
        a::<DuplicateLine>("Code", "code.duplicateLine", "Duplicate Line or Selection"),
        a::<DeleteLine>("Code", "code.deleteLine", "Delete Line"),
        a::<MoveLineUp>("Code", "code.moveLineUp", "Move Line Up"),
        a::<MoveLineDown>("Code", "code.moveLineDown", "Move Line Down"),
        a::<MoveStatementUp>("Code", "code.moveStatementUp", "Move Statement Up"),
        a::<MoveStatementDown>("Code", "code.moveStatementDown", "Move Statement Down"),
        a::<crate::actions::MoveElementLeft>("Code", "code.moveElementLeft", "Move Element Left"),
        a::<crate::actions::MoveElementRight>("Code", "code.moveElementRight", "Move Element Right"),
        a::<crate::actions::FillParagraph>("Edit", "code.fillParagraph", "Fill Paragraph"),
        a::<crate::actions::NextEditPoint>("Navigate", "emmet.nextEditPoint", "Next Emmet Edit Point"),
        a::<crate::actions::PreviousEditPoint>("Navigate", "emmet.previousEditPoint", "Previous Emmet Edit Point"),
        a::<JoinLines>("Code", "code.joinLines", "Join Lines"),
        a::<crate::actions::CompleteStatement>("Code", "code.completeStatement", "Complete Current Statement"),
        a::<ToggleCase>("Code", "code.toggleCase", "Toggle Case"),
        a::<CycleCase>("Code", "code.cycleCase", "Cycle Identifier Case"),
        a::<crate::mdstyle::ToggleBold>("Markdown", "markdown.toggleBold", "Bold"),
        a::<crate::mdstyle::ToggleItalic>("Markdown", "markdown.toggleItalic", "Italic"),
        a::<crate::mdstyle::ToggleStrikethrough>("Markdown", "markdown.toggleStrikethrough", "Strikethrough"),
        a::<crate::mdstyle::ToggleCodeSpan>("Markdown", "markdown.toggleCodeSpan", "Code"),
        a::<crate::mdstyle::CreateLink>("Markdown", "markdown.createLink", "Create Link"),
        a::<crate::mdexport::ExportMarkdown>("Markdown", "markdown.exportHtml", "Export Markdown File to HTML\u{2026}"),
        a::<EscapeEntities>("Edit", "code.escapeEntities", "Encode XML/HTML Special Characters"),
        a::<TextStart>("Edit", "editor.textStart", "Move Caret to Text Start"),
        a::<TextEnd>("Edit", "editor.textEnd", "Move Caret to Text End"),
        a::<TextStartWithSelection>("Edit", "editor.textStartWithSelection", "Move Caret to Text Start with Selection"),
        a::<TextEndWithSelection>("Edit", "editor.textEndWithSelection", "Move Caret to Text End with Selection"),
        a::<NextWordInDifferentHumpsMode>(
            "Edit",
            "editor.nextWordInDifferentHumpsMode",
            "Move Caret to Next Word in Different \"CamelHumps\" Mode",
        ),
        a::<PreviousWordInDifferentHumpsMode>(
            "Edit",
            "editor.previousWordInDifferentHumpsMode",
            "Move Caret to Previous Word in Different \"CamelHumps\" Mode",
        ),
        a::<NextWordInDifferentHumpsModeWithSelection>(
            "Edit",
            "editor.nextWordInDifferentHumpsModeWithSelection",
            "Move Caret to Next Word in Different \"CamelHumps\" Mode with Selection",
        ),
        a::<PreviousWordInDifferentHumpsModeWithSelection>(
            "Edit",
            "editor.previousWordInDifferentHumpsModeWithSelection",
            "Move Caret to Previous Word in Different \"CamelHumps\" Mode with Selection",
        ),
        a::<DeleteToWordStartInDifferentHumpsMode>(
            "Edit",
            "code.deleteToWordStartInDifferentHumpsMode",
            "Delete to Word Start in Different \"CamelHumps\" Mode",
        ),
        a::<DeleteToWordEndInDifferentHumpsMode>(
            "Edit",
            "code.deleteToWordEndInDifferentHumpsMode",
            "Delete to Word End in Different \"CamelHumps\" Mode",
        ),
        a::<crate::actions::CopyJsonPointer>("Edit", "editor.copyJsonPointer", "Copy JSON Pointer"),
        a::<CopyPathWithLineNumber>("Edit", "editor.copyPathWithLineNumber", "Copy Path with Line Number"),
        a::<CopyAbsolutePathWithLineNumber>(
            "Edit",
            "editor.copyAbsolutePathWithLineNumber",
            "Copy Absolute Path with Line Number",
        ),
        a::<crate::viewopts::ToggleInlayHints>("View", "editor.toggleInlayHints", "Toggle Inlay Hints Globally"),
        a::<StartNewLine>("Code", "code.startNewLine", "Start New Line"),
        a::<PasteFromHistory>("Code", "code.pasteFromHistory", "Paste from History\u{2026}"),
        a::<crate::jsonstructs::PasteJsonAsStructs>("Code", "rust.pasteJsonAsStructs", "Paste JSON as Structs"),
        a::<crate::gojson::JsonToGoStruct>("Code", "go.jsonToStruct", "JSON to Go Struct\u{2026}"),
        a::<crate::goplayground::OpenInGoPlayground>("Code", "go.openInPlayground", "Open in Go Playground\u{2026}"),
        a::<AddNextOccurrence>("Code", "code.addCaretNextOccurrence", "Add Selection for Next Occurrence"),
        a::<SelectAllOccurrences>("Code", "code.selectAllOccurrences", "Select All Occurrences"),
        a::<UnselectOccurrence>("Code", "code.unselectOccurrence", "Unselect Occurrence"),
        a::<CaretsToLineEnds>("Code", "code.addCaretsToLineEnds", "Add Carets to Ends of Selected Lines"),
        a::<ToggleColumnMode>("Code", "editor.toggleColumnSelection", "Column Selection Mode"),
        a::<RenameSymbol>("Refactor", "refactor.rename", "Rename\u{2026}"),
        a::<RefactorThis>("Refactor", "refactor.thisMenu", "Refactor This\u{2026}"),
        a::<RefactorMove>("Refactor", "refactor.move", "Move\u{2026}"),
        a::<RefactorVariable>("Refactor", "refactor.extractVariable", "Introduce Variable\u{2026}"),
        a::<RefactorMethod>("Refactor", "refactor.extractMethod", "Extract Method\u{2026}"),
        a::<RefactorConstant>("Refactor", "refactor.extractConstant", "Introduce Constant\u{2026}"),
        a::<RefactorField>("Refactor", "refactor.extractField", "Introduce Field\u{2026}"),
        a::<RefactorParameter>("Refactor", "refactor.extractParameter", "Introduce Parameter\u{2026}"),
        a::<RefactorInline>("Refactor", "refactor.inline", "Inline\u{2026}"),
        a::<RefactorSignature>("Refactor", "refactor.changeSignature", "Change Signature\u{2026}"),
        a::<crate::lsp::RefactorInterface>("Refactor", "refactor.extractInterface", "Extract Interface\u{2026}"),
        a::<crate::lsp::RefactorSuperclass>("Refactor", "refactor.extractSuperclass", "Extract Superclass\u{2026}"),
        a::<crate::lsp::RefactorTypeAlias>("Refactor", "refactor.extractTypeAlias", "Extract Type Alias\u{2026}"),
        a::<crate::lsp::RefactorPullUp>("Refactor", "refactor.pullMembersUp", "Pull Members Up\u{2026}"),
        a::<crate::lsp::RefactorPushDown>("Refactor", "refactor.pushMembersDown", "Push Members Down\u{2026}"),
        a::<RefactorSafeDelete>("Refactor", "refactor.safeDelete", "Safe Delete\u{2026}"),
        a::<crate::kotlin_replace::ReplaceDeprecatedUsages>(
            "Refactor",
            "refactor.replaceDeprecatedUsages",
            "Replace Deprecated Usages\u{2026}",
        ),
        a::<tree::ConvertToPackage>("Refactor", "project.convertToPythonPackage", "Convert to Python Package"),
        a::<tree::ConvertToModule>("Refactor", "project.convertToPythonModule", "Convert to Python Module"),
        a::<crate::viewopts::IncreaseFontSize>("View", "editor.increaseFontSize", "Increase Font Size"),
        a::<crate::viewopts::DecreaseFontSize>("View", "editor.decreaseFontSize", "Decrease Font Size"),
        a::<crate::filetypes::OverrideFileType>("File", "file.overrideFileType", "Override File Type\u{2026}"),
        a::<crate::viewopts::ResetFontSize>("View", "editor.resetFontSize", "Reset Font Size"),
        a::<crate::viewopts::ZoomIdeIn>("View", "view.zoomIn", "Zoom IDE In"),
        a::<crate::viewopts::ZoomIdeOut>("View", "view.zoomOut", "Zoom IDE Out"),
        a::<crate::viewopts::ZoomIdeReset>("View", "view.resetZoom", "Reset IDE Zoom"),
        a::<crate::wintabs::NextProjectWindow>("Window", "window.next", "Next Project Window"),
        a::<crate::wintabs::PreviousProjectWindow>("Window", "window.previous", "Previous Project Window"),
        a::<crate::wintabs::HideAllToolWindows>("Window", "toolwindow.hideAll", "Hide All Tool Windows"),
        a::<crate::wintabs::ToggleLeftToolWindows>("Window", "toolwindow.toggleLeft", "Toggle Left Tool Windows"),
        a::<crate::wintabs::ToggleRightToolWindows>("Window", "toolwindow.toggleRight", "Toggle Right Tool Windows"),
        a::<crate::wintabs::ToggleBottomToolWindows>("Window", "toolwindow.toggleBottom", "Toggle Bottom Tool Windows"),
        a::<crate::wintabs::MaximizeToolWindow>("Window", "toolwindow.maximize", "Maximize Tool Window"),
        a::<crate::wintabs::MaximizeActiveView>("Window", "window.maximizeActiveView", "Maximize Active View"),
        a::<RunSelected>("Run", "run.run", "Run"),
        a::<crate::xmldtd::GenerateDtd>("Tools", "xml.generateDtd", "Generate DTD from XML File"),
        a::<crate::cargo::ShowPublishOrder>("Run", "cargo.showPublishOrder", "Show Publish Order"),
        a::<InstallCMake>("Run", "run.cmakeInstall", "CMake Install…"),
        a::<ImportIdeaRuns>("Run", "run.importJetBrains", "Import JetBrains Run Configurations…"),
        a::<crate::testtree::ToggleNavigateWithSingleClick>(
            "Run",
            "run.toggleNavigateWithSingleClick",
            "Navigate with Single Click",
        ),
        a::<AutoRerunTests>("Run", "run.autoRerunTests", "Rerun Automatically…"),
        a::<crate::run::ClearConsole>("Run", "console.clearAll", "Clear All in Console"),
        a::<crate::python::ConfigurePythonInterpreter>(
            "Tools",
            "python.interpreterPopup",
            "Configure Python Interpreter",
        ),
        a::<crate::python::PythonInterpreterSettings>("Tools", "python.interpreterSettings", "Interpreter Settings"),
        a::<crate::pyconsole::ClearPythonConsole>("Tools", "python.console.clear", "Clear Console"),
        a::<crate::pyconsole::ShowVariables>("Tools", "python.console.showVariables", "Show Variables"),
        a::<FlutterChooseDevice>("Flutter", "run.flutterChooseDevice", "Choose Flutter Device"),
        a::<FlutterRestartDaemon>("Flutter", "run.flutterRestartDaemon", "Restart Flutter Daemon"),
        a::<AndroidAttach>("Run", "debug.androidAttach", "Attach Debugger to Android Process"),
        a::<FlutterAttach>("Flutter", "run.flutterAttach", "Flutter Attach"),
        a::<FlutterHotReload>("Flutter", "run.flutterHotReload", "Hot Reload"),
        a::<FlutterHotRestart>("Flutter", "run.flutterHotRestart", "Hot Restart"),
        a::<FlutterDebugHotReload>("Flutter", "debug.hotReload", "Debug: Hot Reload"),
        a::<FlutterDebugHotRestart>("Flutter", "debug.hotRestart", "Debug: Hot Restart"),
        a::<FlutterApk>("Flutter", "flutter.build.apk", "Build APK"),
        a::<FlutterBundle>("Flutter", "flutter.build.aab", "Build App Bundle"),
        a::<FlutterWeb>("Flutter", "flutter.build.web", "Build Web"),
        a::<FlutterIos>("Flutter", "flutter.build.ios", "Build iOS"),
        a::<FlutterXcode>("Flutter", "flutter.xcode.open", "Open Module in Xcode"),
        a::<FlutterStudio>("Flutter", "flutter.androidstudio.open", "Open Android Module in Android Studio"),
        a::<FlutterGet>("Flutter", "dart.pubGet", "Pub Get"),
        a::<FlutterUpgrade>("Flutter", "dart.pubUpgrade", "Pub Upgrade"),
        a::<FlutterOutdated>("Flutter", "dart.pubOutdated", "Pub Outdated"),
        a::<FlutterDoctor>("Flutter", "flutter.doctor", "Flutter Doctor"),
        a::<FlutterDevTools>("Flutter", "flutter.devTools", "Open Flutter DevTools in Browser"),
        a::<FlutterProperties>("Flutter", "flutter.propertyEditor", "Flutter Property Editor"),
        a::<FlutterInspector>("Flutter", "flutter.inspector", "Flutter Inspector"),
        a::<FlutterExtensions>("Flutter", "flutter.extensions", "DevTools Extensions"),
        a::<FlutterDeepLinks>("Flutter", "flutter.deepLinks", "Deep Links"),
        a::<FlutterWidgetPreview>("Flutter", "flutter.widgetPreview", "Widget Preview"),
        a::<RunContext>("Run", "run.runContext", "Run Context Configuration"),
        a::<DebugContext>("Run", "run.debugContext", "Debug Context Configuration"),
        a::<StopSelected>("Run", "run.stop", "Stop"),
        #[cfg(target_os = "macos")]
        a::<XcodeClean>("Build", "xcode.cleanBuildFolder", "Clean Build Folder"),
        #[cfg(target_os = "macos")]
        a::<XcodeDelete>("Build", "xcode.deleteDerivedData", "Delete DerivedData"),
        #[cfg(target_os = "macos")]
        a::<XcodeRegenerate>("Build", "xcode.regenerateProject", "Regenerate Xcode Project"),
        #[cfg(target_os = "macos")]
        a::<XcodeCheck>("Build", "xcode.bsp.check", "Check Xcode Build Server"),
        #[cfg(target_os = "macos")]
        a::<PodInstall>("Build", "cocoapods.install", "Pod Install"),
        #[cfg(target_os = "macos")]
        a::<PodUpdate>("Build", "cocoapods.update", "Pod Update"),
        a::<BuildProject>("Run", "build.buildProject", "Build Project"),
        a::<StartDebug>("Run", "run.debug", "Debug"),
        a::<StopDebug>("Debugger", "debug.stop", "Stop Debugging"),
        a::<ToggleBreakpoint>("Debugger", "debug.toggleBreakpoint", "Toggle Line Breakpoint"),
        a::<crate::debug::ToggleMethodBreakpoint>(
            "Debugger",
            "debug.toggleMethodBreakpoint",
            "Toggle Method Breakpoint",
        ),
        a::<StepOver>("Debugger", "debug.stepOver", "Step Over"),
        a::<StepInto>("Debugger", "debug.stepInto", "Step Into"),
        a::<StepOut>("Debugger", "debug.stepOut", "Step Out"),
        a::<Resume>("Debugger", "debug.resume", "Resume Program"),
        a::<RunToCursor>("Debugger", "debug.runToCursor", "Run to Cursor"),
        a::<SetNextStatement>("Debugger", "debug.setNextStatement", "Set Next Statement"),
        a::<ViewBreakpoints>("Debugger", "debug.viewBreakpoints", "View Breakpoints\u{2026}"),
        a::<ShowExecutionPoint>("Debugger", "debug.showExecutionPoint", "Show Execution Point"),
        a::<EvaluateDialog>("Debugger", "debug.evaluate", "Evaluate Expression\u{2026}"),
        a::<crate::debug::AddInlineWatch>("Debugger", "debug.addInlineWatch", "Add Inline Watch"),
        a::<crate::debug::MarkObject>("Debugger", "debug.markObject", "Mark Object"),
        a::<crate::debug::PinToTop>("Debugger", "debug.pinToTop", "Pin to Top"),
        a::<MoveWatchUp>("Debugger", "debug.moveWatchUp", "Move Watch Up"),
        a::<MoveWatchDown>("Debugger", "debug.moveWatchDown", "Move Watch Down"),
        a::<GitCommit>("Version Control", "vcs.commit", "Commit\u{2026}"),
        a::<GitCommitAndPush>("Version Control", "vcs.commitAndPush", "Commit and Push\u{2026}"),
        a::<GitGenerateCommitMessage>(
            "Version Control",
            "agents.generateCommitMessage",
            "Generate Commit Message with Agent",
        ),
        a::<crate::git::ReformatMessage>("Version Control", "vcs.reformatCommitMessage", "Reformat Commit Message"),
        a::<GitPull>("Version Control", "vcs.update", "Update Project\u{2026}"),
        a::<GitPush>("Version Control", "vcs.push", "Push\u{2026}"),
        a::<RecentChanges>("Version Control", "localHistory.recentChanges", "Recent Changes"),
        a::<crate::agent::ExportConversation>(
            "Tools",
            "agents.exportMarkdown",
            "Export Conversation as Markdown\u{2026}",
        ),
        a::<crate::db::ExecuteQuery>("Tools", "db.executeQuery", "Execute"),
        a::<crate::db::StopQuery>("Tools", "db.stopQuery", "Stop Query"),
        a::<crate::db::ExpandColumnList>("Tools", "db.expandColumnList", "Expand Column List"),
        a::<crate::db::AddRow>("Tools", "db.addRow", "Add Row"),
        a::<crate::db::DuplicateRows>("Tools", "db.duplicateRows", "Duplicate Row"),
        a::<crate::db::SubmitChanges>("Tools", "db.submitChanges", "Submit"),
        a::<crate::db::DeleteRows>("Tools", "db.deleteRows", "Delete Rows"),
        a::<crate::db::GoToRelatedRows>("Tools", "db.goToRelatedRows", "Go to Related Rows"),
        a::<crate::db::EditFilterCriteria>("Tools", "db.editFilterCriteria", "Edit Filter Criteria"),
        a::<crate::db::EditOrdering>("Tools", "db.editOrdering", "Edit Ordering"),
        a::<crate::db::RunSqlScript>("Tools", "db.runSqlScript", "Run SQL Script\u{2026}"),
        a::<crate::db::ShowTableSizes>("Tools", "db.showTableSizes", "Show Table Sizes"),
        a::<crate::db::DropObjects>("Tools", "db.drop", "Drop Tables and Views\u{2026}"),
    ]
}
