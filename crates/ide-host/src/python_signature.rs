//! Change Signature for Python. rope (from the pylsp-rope environment) finds the function, its
//! overrides and calls and renames parameters; `python_signature.py` rewrites the parameter list
//! and the arguments. The language server adds the call sites rope can't resolve without types;
//! calls neither of them resolves come back for review. Nothing is written here: the answer is a
//! workspace edit (with the warnings and the unresolved calls) for the preview and undo.
use crate::Host;
use ide_core::TextEdit;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, DocId, FileEdit, IdeError, IdeResult, IpcPath, Pos, WorkspaceEdit};
use ide_lsp::types::{MethodSignature, ProblemSeverity, RefactoringProblem, ServerRefactored, SignatureParameter};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const HELPER: &str = include_str!("python_signature.py");
/// Windows limits a command line to 32767 characters, so the helper arrives on stdin: its length
/// on the first line, the script, then the request.
const BOOTSTRAP: &str = "import sys; r = sys.stdin.buffer; \
    exec(compile(r.read(int(r.readline())), 'python_signature.py', 'exec'))";
const TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Deserialize)]
struct Answer {
    ok: bool,
    error: Option<String>,
    result: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    name: String,
    params: Vec<Row>,
    #[serde(rename = "returnType")]
    return_type: String,
    file: PathBuf,
    line: u32,
    col: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: String,
    default_value: String,
    original_index: i32,
    #[serde(rename = "type")]
    type_name: String,
}

#[derive(Deserialize)]
struct Changed {
    files: BTreeMap<PathBuf, String>,
    /// The text each file had when the new one was computed from it.
    before: BTreeMap<PathBuf, String>,
    warnings: Vec<String>,
    #[serde(default)]
    unresolved: Vec<String>,
    /// How many there were before the helper cut the list.
    #[serde(default)]
    unresolved_total: usize,
}

pub(crate) struct Context {
    pub(crate) root: PathBuf,
    pub(crate) file: PathBuf,
    pub(crate) pos: Pos,
    pub(crate) overlay: BTreeMap<PathBuf, String>,
    /// The project's configured interpreter, tried before the pylsp-rope environment's.
    pub(crate) python: Option<PathBuf>,
}

/// The interpreter the project uses for `file`.
pub(crate) async fn interpreter(
    host: &Host,
    project: &std::sync::Arc<crate::Project>,
    file: &Path,
) -> IdeResult<Option<PathBuf>> {
    let (config_dir, project, near) = (host.config_dir.clone(), project.clone(), file.parent().map(PathBuf::from));
    crate::ops::blocking(move || Ok(crate::ops::sdk::effective_python(&config_dir, &project, near.as_deref()))).await
}

async fn context(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
) -> IdeResult<(std::sync::Arc<crate::Project>, Context)> {
    let project = host.project(window)?;
    project.require_trust()?;
    let snap = project.documents.snapshot(doc)?;
    if snap.language.as_str() != "python" {
        return Err(IdeError::invalid("Change Signature of a Python function needs a Python file"));
    }
    let mut overlay = BTreeMap::new();
    for id in project.documents.open_documents() {
        if let Ok(other) = project.documents.snapshot(id)
            && other.language.as_str() == "python"
            && (other.dirty || id == doc)
            && other.path.0.is_absolute()
        {
            overlay.insert(other.path.0.clone(), other.text);
        }
    }
    let file = snap.path.0.clone();
    let python = interpreter(host, &project, &file).await?;
    Ok((project.clone(), Context { root: project.root.to_path_buf(), file, pos, overlay, python }))
}

/// Runs `helper` with `request` on the project's interpreter, else on the pylsp-rope
/// environment's when rope is not importable there. The answer is the `result`, a refusal is an
/// invalid-input error.
pub(crate) async fn run(
    host: &Host,
    helper: &str,
    mut request: Value,
    cx: &Context,
    cancel: &CancellationToken,
) -> IdeResult<Value> {
    request["root"] = json!(cx.root);
    request["file"] = json!(cx.file);
    request["line"] = json!(cx.pos.line);
    request["col"] = json!(cx.pos.col);
    request["overlay"] = json!(cx.overlay);
    let payload = format!("{}\n{helper}{request}", helper.len());
    let tools = ide_tools::Tools::new(&host.local_data_dir);
    let mut commands = Vec::new();
    if let Some(python) = &cx.python {
        commands.push(tools.script_command(python));
    }
    if let Ok(command) = tools.rope_command() {
        commands.push(command);
    }
    first_answer(commands, |command| run_with(command, &payload, cancel)).await
}

/// How one interpreter failed: `Stop` ends the search (cancelled, too slow), `Next` tries the next one.
enum Attempt {
    Stop(IdeError),
    Next(IdeError),
}

/// The first interpreter that answers wins; a refusal in its answer is final. When all fail, the last
/// reason is the error.
async fn first_answer<C, F, Fut>(candidates: Vec<C>, mut attempt: F) -> IdeResult<Value>
where
    F: FnMut(C) -> Fut,
    Fut: std::future::Future<Output = Result<Answer, Attempt>>,
{
    let mut last = IdeError::missing_tool("pylsp");
    for candidate in candidates {
        match attempt(candidate).await {
            Ok(answer) => {
                return match (answer.ok, answer.result) {
                    (true, Some(result)) => Ok(result),
                    _ => Err(IdeError::invalid(answer.error.unwrap_or_else(|| "rope refused the change".into()))),
                };
            }
            Err(Attempt::Stop(error)) => return Err(error),
            Err(Attempt::Next(error)) => last = error,
        }
    }
    Err(last)
}

/// One run of the helper.
async fn run_with(
    mut command: std::process::Command,
    payload: &str,
    cancel: &CancellationToken,
) -> Result<Answer, Attempt> {
    command.arg("-c").arg(BOOTSTRAP);
    ide_core::process::prepare(&mut command);
    ide_core::process::own_group(&mut command);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let mut child =
        command.spawn().map_err(|e| Attempt::Next(IdeError::unavailable(format!("cannot start Python: {e}"))))?;
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("piped");
    let payload = payload.to_owned();
    tokio::spawn(async move {
        let _ = stdin.write_all(payload.as_bytes()).await;
    });
    let cancelled = async {
        cancel.cancelled().await;
        if let Some(pid) = pid {
            let _ = tokio::task::spawn_blocking(move || ide_core::process::kill_tree_of(pid)).await;
        }
    };
    let output = tokio::select! {
        output = tokio::time::timeout(TIMEOUT, child.wait_with_output()) => match output {
            Ok(output) => output.map_err(|e| Attempt::Stop(IdeError::internal(e.to_string())))?,
            Err(_) => return Err(Attempt::Stop(IdeError::unavailable("rope took too long to analyse the project"))),
        },
        () = cancelled => return Err(Attempt::Stop(IdeError::cancelled())),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    serde_json::from_slice(&output.stdout).map_err(|_| {
        if stderr.contains("No module named 'rope'") {
            return Attempt::Next(IdeError::missing_tool("pylsp"));
        }
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no answer");
        Attempt::Next(IdeError::new(ErrorKind::Protocol, format!("rope failed: {last}")))
    })
}

/// The signature of the Python function at `pos`, for the dialog: parameters are rows of the
/// parameter list in source order, `*args` / `**kwargs` / `*` / `/` among them.
pub async fn signature_info(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    cancel: CancellationToken,
) -> IdeResult<MethodSignature> {
    let (_, cx) = context(host, window, doc, pos).await?;
    let info: Info = serde_json::from_value(run(host, HELPER, json!({ "op": "info" }), &cx, &cancel).await?)
        .map_err(|e| IdeError::new(ErrorKind::Protocol, e.to_string()))?;
    Ok(MethodSignature {
        method_identifier: "python".into(),
        modifier: String::new(),
        return_type: info.return_type,
        method_name: info.name,
        parameters: info
            .params
            .into_iter()
            .map(|r| SignatureParameter {
                type_name: r.type_name,
                name: r.name,
                default_value: r.default_value,
                original_index: r.original_index,
            })
            .collect(),
        exceptions: Vec::new(),
    })
}

/// Checks the new signature and computes the edit for the function, its overrides and its calls.
/// The edit always comes with the warnings (calls that can't be updated, decorators) and the calls
/// nothing could resolve; the preview is where they are reviewed.
pub async fn change_signature(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    signature: MethodSignature,
    cancel: CancellationToken,
) -> IdeResult<ServerRefactored> {
    let (project, cx) = context(host, window, doc, pos).await?;
    // Calls a type-aware server resolves and rope can't (`def f(o: Base): o.run()`). They are asked
    // for at the function's own name: the caret may be on something else in its header.
    let info: Info = serde_json::from_value(run(host, HELPER, json!({ "op": "info" }), &cx, &cancel).await?)
        .map_err(|e| IdeError::new(ErrorKind::Protocol, e.to_string()))?;
    let at = if info.file == cx.file { Pos::new(info.line, info.col) } else { pos };
    let sites = match project.lsp.references_streaming(doc, at, false, true, false, cancel.clone(), None).await {
        Ok(found) => found
            .locations
            .iter()
            .filter(|l| l.uri.is_none() && l.range.start.line == l.range.end.line)
            .map(|l| {
                json!({
                    "path": l.path.0, "line": l.range.start.line, "col": l.range.start.col,
                    "len": l.range.end.col - l.range.start.col,
                })
            })
            .collect(),
        Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
        Err(_) => Vec::<Value>::new(),
    };
    let rows: Vec<Value> = signature
        .parameters
        .iter()
        .map(|p| json!({ "name": p.name, "defaultValue": p.default_value, "originalIndex": p.original_index, "type": "" }))
        .collect();
    let request = json!({
        "op": "change",
        "sites": sites,
        "change": { "name": signature.method_name, "params": rows, "hierarchy": true },
    });
    let changed: Changed = serde_json::from_value(run(host, HELPER, request, &cx, &cancel).await?)
        .map_err(|e| IdeError::new(ErrorKind::Protocol, e.to_string()))?;
    let mut problems = problems(&changed.warnings, &changed.unresolved);
    if let Some(more) = changed.unresolved_total.checked_sub(changed.unresolved.len()).filter(|m| *m > 0) {
        problems.push(RefactoringProblem {
            severity: ProblemSeverity::Warning,
            message: format!("and {more} more calls were not resolved"),
        });
    }
    let edit = to_edit(&project, changed.files, &changed.before)?;
    Ok(ServerRefactored { problems, edit: Some(edit), confirmation: None })
}

fn problems(warnings: &[String], unresolved: &[String]) -> Vec<RefactoringProblem> {
    warnings
        .iter()
        .chain(unresolved)
        .map(|message| RefactoringProblem { severity: ProblemSeverity::Warning, message: message.clone() })
        .collect()
}

/// The text of `path` as the editor has it or would open it: decoded in its own encoding and
/// without a byte order mark, so the edits computed against it apply to the same characters.
fn current_text(project: &crate::Project, path: &std::path::Path) -> IdeResult<String> {
    ide_workspace::file_moves::read_text(&project.documents, path)
}

/// Editor text and the helper's compare without byte order mark and line ending differences.
fn same_text(a: &str, b: &str) -> bool {
    let plain = |t: &str| t.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    plain(a) == plain(b)
}

/// One edit per changed line when no line is added or removed, so the preview counts each changed
/// call instead of one block of adjacent lines.
fn line_edits(before: &str, after: &str) -> Vec<TextEdit> {
    let (old, new): (Vec<_>, Vec<_>) = (before.split('\n').collect(), after.split('\n').collect());
    if old.len() != new.len() {
        return crate::formatter::diff_edits(&ide_text::Document::new(before), after);
    }
    let mut edits = Vec::new();
    for (line, (a, b)) in old.iter().zip(&new).enumerate().filter(|(_, (a, b))| a != b) {
        for mut edit in crate::formatter::diff_edits(&ide_text::Document::new(a), b) {
            edit.range.start.line = line as u32;
            edit.range.end.line = line as u32;
            edits.push(edit);
        }
    }
    edits
}

pub(crate) fn to_edit(
    project: &crate::Project,
    files: BTreeMap<PathBuf, String>,
    computed_from: &BTreeMap<PathBuf, String>,
) -> IdeResult<WorkspaceEdit> {
    let mut edit = WorkspaceEdit::default();
    for (path, after) in files {
        let before = current_text(project, &path)?;
        if computed_from.get(&path).is_some_and(|seen| !same_text(seen, &before)) {
            return Err(IdeError::invalid(format!(
                "{} changed while the refactoring was being computed; run it again",
                path.display()
            )));
        }
        let edits = line_edits(&before, &after);
        if !edits.is_empty() {
            edit.files.push(FileEdit::Edit { path: IpcPath(path), edits, version: None });
        }
    }
    Ok(edit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_changed_lines_stay_separate_edits() {
        let edits = line_edits("f(1, 2)\nf(3, 4)\n", "f(2, 1)\nf(4, 3)\n");
        assert_eq!(edits.iter().map(|e| e.range.start.line).collect::<Vec<_>>(), [0, 1]);
    }

    fn answer(ok: bool) -> Answer {
        Answer { ok, error: (!ok).then(|| "refused".into()), result: ok.then(|| json!(1)) }
    }

    #[tokio::test]
    async fn a_broken_interpreter_hands_over_to_the_next_one() {
        let broken = || Attempt::Next(IdeError::new(ErrorKind::Protocol, "rope failed: boom"));
        let run = |tries: Vec<Result<Answer, Attempt>>| {
            let mut tries = tries.into_iter();
            first_answer(vec![(); 2], move |()| std::future::ready(tries.next().unwrap()))
        };
        assert_eq!(run(vec![Err(broken()), Ok(answer(true))]).await.unwrap(), json!(1));
        let all = run(vec![Err(Attempt::Next(IdeError::missing_tool("pylsp"))), Err(broken())]).await;
        assert!(all.unwrap_err().message.contains("boom"), "the last reason");
        assert_eq!(run(vec![Err(broken()), Ok(answer(false))]).await.unwrap_err().kind, ErrorKind::InvalidInput);
        let stop = Attempt::Stop(IdeError::cancelled());
        assert_eq!(run(vec![Err(stop)]).await.unwrap_err().kind, ErrorKind::Cancelled);
    }

    #[test]
    fn warnings_and_unresolved_calls_travel_as_warnings() {
        let found = problems(&["a.py:1: skipped".into()], &["b.py:2: o.run(1)".into()]);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|p| p.severity == ProblemSeverity::Warning));
        assert_eq!(found[1].message, "b.py:2: o.run(1)");
    }

    #[test]
    fn a_text_changed_meanwhile_is_told_apart_from_line_endings() {
        assert!(same_text("\u{feff}a\r\n", "a\n"));
        assert!(!same_text("a\n", "b\n"));
    }
}
