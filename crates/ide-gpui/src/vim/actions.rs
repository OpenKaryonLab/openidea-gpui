//! The IDE actions `.ideavimrc` and `:action` name: IntelliJ's ids, the ids of the Keymap page and the app's own names.

use crate::chooser::{Item, Picked};
use crate::keymap::keymap_actions;
use crate::workspace::Workspace;
use gpui_kit::*;

/// IntelliJ's action ids, sorted: an id of the Keymap page, or the name of an action it does not list.
#[rustfmt::skip]
const IDEA: &[(&str, &str)] = &[
    ("ActivateCommitToolWindow", "toolwindow.commit"),
    ("ActivateDatabaseToolWindow", "database::ViewDatabase"),
    ("ActivateFindToolWindow", "toolwindow.find"),
    ("ActivateProjectToolWindow", "toolwindow.project"),
    ("ActivateServicesToolWindow", "services::ViewServices"),
    ("ActivateStructureToolWindow", "toolwindow.structure"),
    ("ActivateTerminalToolWindow", "toolwindow.terminal"),
    ("Annotate", "blame::ToggleAnnotate"),
    ("Back", "navigate.back"),
    ("ByteCodeViewer", "bytecode::ShowBytecode"),
    ("CallHierarchy", "navigate.callHierarchy"),
    ("ChangeSignature", "refactor.changeSignature"),
    ("ChangeSplitOrientation", "ide::ChangeSplitterOrientation"),
    ("CheckinProject", "vcs.commit"),
    ("CloseContent", "editor.closeTab"),
    ("CloseEditor", "editor.closeTab"),
    ("CodeCleanup", "inspect::CodeCleanup"),
    ("CodeCompletion", "input::ShowCompletions"),
    ("CollapseAllRegions", "edit::FoldAll"),
    ("CommentByBlockComment", "code.commentBlock"),
    ("CommentByLineComment", "code.commentLine"),
    ("CompileDirty", "build.buildProject"),
    ("CopyPathWithLineNumber", "editor.copyPathWithLineNumber"),
    ("CopyPaths", "edit::CopyReference"),
    ("Debug", "run.debug"),
    ("DebugClass", "run.debugContext"),
    ("Debugger.AddInlineWatch", "debug.addInlineWatch"),
    ("EditorChooseLookupItemReplace", "editor.chooseLookupItemReplace"),
    ("EditorCompleteStatement", "code.completeStatement"),
    ("EditorDecreaseFontSize", "editor.decreaseFontSize"),
    ("EditorDeleteLine", "code.deleteLine"),
    ("EditorDeleteToLineEnd", "input::DeleteToEndOfLine"),
    ("EditorDeleteToLineStart", "input::DeleteToBeginningOfLine"),
    ("EditorDeleteToWordEndInDifferentHumpsMode", "code.deleteToWordEndInDifferentHumpsMode"),
    ("EditorDeleteToWordStartInDifferentHumpsMode", "code.deleteToWordStartInDifferentHumpsMode"),
    ("EditorDown", "input::MoveDown"),
    ("EditorDuplicate", "code.duplicateLine"),
    ("EditorIncreaseFontSize", "editor.increaseFontSize"),
    ("EditorJoinLines", "code.joinLines"),
    ("EditorLeft", "input::MoveLeft"),
    ("EditorLineEnd", "input::MoveEnd"),
    ("EditorLineStart", "input::MoveHome"),
    ("EditorNextWordInDifferentHumpsMode", "editor.nextWordInDifferentHumpsMode"),
    ("EditorNextWordInDifferentHumpsModeWithSelection", "editor.nextWordInDifferentHumpsModeWithSelection"),
    ("EditorPreviousWordInDifferentHumpsMode", "editor.previousWordInDifferentHumpsMode"),
    ("EditorPreviousWordInDifferentHumpsModeWithSelection", "editor.previousWordInDifferentHumpsModeWithSelection"),
    ("EditorResetFontSize", "viewopts::ResetFontSize"),
    ("EditorRight", "input::MoveRight"),
    ("EditorSelectWord", "code.extendSelection"),
    ("EditorStartNewLine", "code.startNewLine"),
    ("EditorTextEnd", "editor.textEnd"),
    ("EditorTextEndWithSelection", "editor.textEndWithSelection"),
    ("EditorTextStart", "editor.textStart"),
    ("EditorTextStartWithSelection", "editor.textStartWithSelection"),
    ("EditorToggleCase", "code.toggleCase"),
    ("EditorToggleShowWhitespaces", "viewopts::ToggleWhitespaces"),
    ("EditorUnSelectWord", "code.shrinkSelection"),
    ("EditorUp", "input::MoveUp"),
    ("EmmetNextEditPoint", "emmet.nextEditPoint"),
    ("EmmetPreviousEditPoint", "emmet.previousEditPoint"),
    ("EscapeEntities", "code.escapeEntities"),
    ("EvaluateExpression", "debug.evaluate"),
    ("ExpandAllRegions", "edit::UnfoldAll"),
    ("ExpressionTypeInfo", "code.expressionTypeInfo"),
    ("ExtractInterface", "refactor.extractInterface"),
    ("ExtractMethod", "refactor.extractMethod"),
    ("FileStructurePopup", "navigate.fileStructure"),
    ("FillParagraph", "code.fillParagraph"),
    ("Find", "find.inFile"),
    ("FindInPath", "find.inPath"),
    ("FindNext", "find.next"),
    ("FindPrevious", "find.previous"),
    ("FindUsages", "find.usages"),
    ("FindUsagesInFile", "find.usagesInFile"),
    ("Forward", "navigate.forward"),
    ("Generate", "code.generate"),
    ("Git.Branches", "menu::GitBranches"),
    ("Git.Commit.And.Push.Executor", "vcs.commitAndPush"),
    ("Git.Fetch", "menu::GitFetch"),
    ("Git.Pull", "menu::GitPull"),
    ("GotoAction", "navigate.findAction"),
    ("GotoClass", "navigate.gotoClass"),
    ("GotoDeclaration", "navigate.declaration"),
    ("GotoFile", "navigate.gotoFile"),
    ("GotoImplementation", "navigate.implementation"),
    ("GotoLine", "navigate.gotoLine"),
    ("GotoNextError", "navigate.nextError"),
    ("GotoPreviousError", "navigate.prevError"),
    ("GotoRelated", "lsp::GotoRelated"),
    ("GotoSuperMethod", "navigate.superMethod"),
    ("GotoSymbol", "navigate.gotoSymbol"),
    ("GotoTest", "navigate::GotoTest"),
    ("GotoTypeDeclaration", "navigate.typeDeclaration"),
    ("ImplementMethods", "generate::ImplementMethods"),
    ("Inline", "refactor.inline"),
    ("InsertLiveTemplate", "code.insertLiveTemplate"),
    ("IntroduceConstant", "refactor.extractConstant"),
    ("IntroduceField", "refactor.extractField"),
    ("IntroduceParameter", "refactor.extractParameter"),
    ("IntroduceVariable", "refactor.extractVariable"),
    ("JsonCopyPointer", "editor.copyJsonPointer"),
    ("MaximizeEditorInSplit", "ide::MaximizeEditor"),
    ("MemberPushDown", "lsp::RefactorPushDown"),
    ("MembersPullUp", "lsp::RefactorPullUp"),
    ("MethodHierarchy", "hierarchy::CallHierarchy"),
    ("Move", "refactor.move"),
    ("MoveElementLeft", "code.moveElementLeft"),
    ("MoveElementRight", "code.moveElementRight"),
    ("MoveLineDown", "code.moveLineDown"),
    ("MoveLineUp", "code.moveLineUp"),
    ("MoveStatementDown", "code.moveStatementDown"),
    ("MoveStatementUp", "code.moveStatementUp"),
    ("MoveTabDown", "ide::SplitAndMoveDown"),
    ("MoveTabRight", "ide::SplitAndMoveRight"),
    ("NewScratchFile", "scratch::NewScratchFile"),
    ("NextSplitter", "ide::NextSplitter"),
    ("NextTab", "editor.nextTab"),
    ("OpenFile", "ide::OpenFolder"),
    ("OptimizeImports", "code.optimizeImports"),
    ("OverrideMethods", "generate::OverrideMethods"),
    ("ParameterInfo", "code.parameterInfo"),
    ("Pause", "debug::PauseDebug"),
    ("PrevSplitter", "ide::PrevSplitter"),
    ("PreviousTab", "editor.prevTab"),
    ("QuickJavaDoc", "code.quickDocumentation"),
    ("RearrangeCode", "code.rearrange"),
    ("RecentChanges", "localHistory.recentChanges"),
    ("RecentFiles", "navigate.recentFiles"),
    ("RecentLocations", "navigate.recentLocations"),
    ("RefactoringMenu", "refactor.thisMenu"),
    ("Refactorings.QuickListPopupAction", "refactor.thisMenu"),
    ("ReformatCode", "code.reformat"),
    ("RenameElement", "refactor.rename"),
    ("ReopenClosedTab", "editor.reopenClosedTab"),
    ("Replace", "find.replaceInFile"),
    ("ReplaceInPath", "find.replaceInPath"),
    ("Rerun", "debug::RerunDebug"),
    ("Resume", "debug.resume"),
    ("Run", "run.run"),
    ("RunClass", "run.runContext"),
    ("RunToCursor", "debug.runToCursor"),
    ("SafeDelete", "refactor.safeDelete"),
    ("SaveAll", "file.save"),
    ("SaveDocument", "ide::Save"),
    ("SearchEverywhere", "everywhere::SearchEverywhere"),
    ("SelectAllOccurrences", "code.selectAllOccurrences"),
    ("SelectNextOccurrence", "code.addCaretNextOccurrence"),
    ("ShowBookmarks", "navigate.showBookmarks"),
    ("ShowExecutionPoint", "debug.showExecutionPoint"),
    ("ShowIntentionActions", "code.showIntentions"),
    ("ShowNavBar", "navigate.navigationBar"),
    ("ShowSettings", "file.settings"),
    ("ShowUsages", "find.showUsages"),
    ("SplitHorizontally", "ide::SplitDown"),
    ("SplitVertically", "editor.splitRight"),
    ("StepInto", "debug.stepInto"),
    ("StepOut", "debug.stepOut"),
    ("StepOver", "debug.stepOver"),
    ("Stop", "run.stop"),
    ("SurroundWith", "code.surroundWith"),
    ("SurroundWithLiveTemplate", "code.surroundWithLiveTemplate"),
    ("SwitchHeaderSource", "lsp::SwitchHeaderSource"),
    ("ToggleBookmark", "navigate.toggleBookmark"),
    ("ToggleDistractionFreeMode", "view::ToggleDistractionFreeMode"),
    ("ToggleLineBreakpoint", "debug.toggleBreakpoint"),
    ("ToggleZenMode", "view::ToggleZenMode"),
    ("TypeHierarchy", "navigate.typeHierarchy"),
    ("UnselectPreviousOccurrence", "code.unselectOccurrence"),
    ("Unsplit", "ide::Unsplit"),
    ("UnsplitAll", "ide::UnsplitAll"),
    ("Unwrap", "code.unwrap"),
    ("Vcs.Push", "vcs.push"),
    ("Vcs.UpdateProject", "vcs.update"),
    ("VcsShowNextChangeMarker", "difftab::NextChange"),
    ("VcsShowPrevChangeMarker", "difftab::PreviousChange"),
    ("ViewBreakpoints", "debug.viewBreakpoints"),
    ("XDebugger.AttachToProcess", "debug::AttachToProcess"),
    ("ZoomInIdeAction", "view.zoomIn"),
    ("ZoomOutIdeAction", "view.zoomOut"),
];

/// The action `id` names, in any of the three ways.
pub fn resolve(id: &str, cx: &App) -> Option<Box<dyn Action>> {
    let own = IDEA.binary_search_by_key(&id, |(idea, _)| idea).ok().map(|i| IDEA[i].1);
    let id = own.or_else(|| ide_host::ops::settings_import::action_id(id)).unwrap_or(id);
    let listed = keymap_actions().into_iter().find(|a| a.id == id).map(|a| a.action);
    listed.or_else(|| cx.build_action(id, None).ok())
}

/// `:actionlist`: the ids mappings can use; Enter copies the picked one.
pub fn show_list(ws: &Entity<Workspace>, pattern: &str, window: &mut Window, cx: &mut App) {
    let mut ids = Vec::new();
    let mut items = Vec::new();
    for a in keymap_actions() {
        let idea = IDEA.iter().filter(|(_, own)| *own == a.id).map(|(idea, _)| *idea).collect::<Vec<_>>();
        let id = idea.first().copied().unwrap_or(a.id);
        let mut detail = vec![crate::locale::text(a.label).to_string()];
        detail.extend(idea.iter().skip(1).map(|s| s.to_string()));
        if !idea.is_empty() {
            detail.push(a.id.to_owned());
        }
        detail.extend(crate::ctxmenu::shortcut(window, a.action.as_ref(), None));
        ids.push(id);
        items.push(Item::new(id).detail(detail.join("  \u{b7}  ")));
    }
    let chooser = ws.read(cx).chooser().clone();
    let pattern = pattern.to_owned();
    chooser.update(cx, |c, cx| {
        c.show(
            "Vim Action List",
            "Enter copies the action ID",
            items,
            false,
            move |picked, _, cx| {
                if let Picked::Item(i) = picked {
                    cx.write_to_clipboard(ClipboardItem::new_string(ids[i].to_owned()));
                }
            },
            window,
            cx,
        );
        c.set_query(&pattern, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_table_is_sorted_and_names_listed_actions() {
        assert!(IDEA.windows(2).all(|w| w[0].0 < w[1].0));
        let ids: Vec<&str> = keymap_actions().iter().map(|a| a.id).collect();
        for (idea, own) in IDEA.iter().filter(|(_, own)| !own.contains("::")) {
            assert!(ids.contains(own), "{idea} \u{2192} {own}");
        }
    }
}
