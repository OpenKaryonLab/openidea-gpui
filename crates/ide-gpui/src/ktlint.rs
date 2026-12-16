//! ktlint for Kotlin projects that configure it in `.editorconfig` (a `[*.kt]` / `[*.{kt,kts}]` section or a
//! `ktlint_*` key): Reformat Code runs `ktlint --format`, which follows the file's `.editorconfig` (`indent_size`,
//! `ktlint_code_style`, `max_line_length`…), and its violations are problems of the file, checked when it opens,
//! after a save and after a reformat, in a trusted project. Without `ktlint` on the `PATH` (`brew install ktlint`)
//! nothing changes.

use crate::editor::DocView;
use gpui_kit::*;
use ide_core::{CancellationToken, Diagnostic, IdeError, IdeResult, Pos, Range, Severity, TextEdit};
use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};

/// The producer of the problems in the Problems view.
pub const SOURCE: &str = "ktlint";

fn kotlin(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "kt" || e == "kts")
}

/// `ktlint` on the `PATH` (on Windows `ktlint.exe`, `ktlint.bat`… by `PATHEXT`).
pub fn binary() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    ide_core::process::find_executable("ktlint", &path)
}

/// Whether an `.editorconfig` content sets up ktlint or Kotlin files.
fn configures(editorconfig: &str) -> bool {
    editorconfig.lines().map(str::trim).any(|l| {
        let section = l.starts_with('[') && l.ends_with(']');
        (section && l.contains("kt")) || (!section && l.to_ascii_lowercase().starts_with("ktlint_"))
    })
}

/// Whether the `.editorconfig` files above `file`, up to the one with `root = true`, configure ktlint.
pub fn configured(file: &Path) -> bool {
    for dir in file.ancestors().skip(1) {
        let Ok(text) = std::fs::read_to_string(dir.join(".editorconfig")) else { continue };
        if configures(&text) {
            return true;
        }
        let root = text.lines().any(|l| l.replace(' ', "").eq_ignore_ascii_case("root=true"));
        if root {
            return false;
        }
    }
    false
}

/// ktlint formats and checks `file`.
pub fn applies(file: &Path) -> bool {
    kotlin(file) && configured(file) && binary().is_some()
}

/// The newest check of each file, by number: a newer one stops the one running, whose answer is dropped.
static CHECKS: LazyLock<Mutex<HashMap<PathBuf, (u64, CancellationToken)>>> = LazyLock::new(Default::default);

/// Starts a check of `file`, stopping the one still running: its number and its token.
fn begin_check(file: &Path) -> (u64, CancellationToken) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = CancellationToken::new();
    if let Some((_, older)) = CHECKS.lock().unwrap().insert(file.to_path_buf(), (number, token.clone())) {
        older.cancel();
    }
    (number, token)
}

/// Whether check `number` of `file` is still the newest; it is over either way.
fn end_check(file: &Path, number: u64) -> bool {
    let mut checks = CHECKS.lock().unwrap();
    let newest = checks.get(file).is_some_and(|(n, _)| *n == number);
    if newest {
        checks.remove(file);
    }
    newest
}

fn run(bin: &Path, file: &Path, text: &str, args: &[&str]) -> IdeResult<std::process::Output> {
    run_until(bin, file, text, args, &CancellationToken::new())
}

/// [`run`], killing ktlint once `cancel` is cancelled.
fn run_until(
    bin: &Path,
    file: &Path,
    text: &str,
    args: &[&str],
    cancel: &CancellationToken,
) -> IdeResult<std::process::Output> {
    let mut command = Command::new(bin);
    command
        .arg("--stdin")
        .arg(format!("--stdin-path={}", file.display()))
        .arg("--log-level=none")
        .args(args)
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child =
        ide_core::process::prepare(&mut command).spawn().map_err(|e| IdeError::unavailable(format!("ktlint: {e}")))?;
    let mut stdin = child.stdin.take().ok_or_else(|| IdeError::internal("ktlint: no stdin"))?;
    let input = text.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes).ok();
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let failed = |e: std::io::Error| IdeError::internal(format!("ktlint: {e}"));
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if cancel.is_cancelled() {
            child.kill().ok();
            child.wait().ok();
            return Err(IdeError::cancelled());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    writer.join().ok();
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn last_line(stderr: &[u8]) -> String {
    let err = String::from_utf8_lossy(stderr);
    let line = err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("failed").trim();
    format!("ktlint: {line}")
}

/// The UTF-16 column of the 1-based code point column `column` on `line` of `text`.
fn utf16_col(text: &str, line: u32, column: u32) -> u32 {
    let row = text.lines().nth(line as usize).unwrap_or_default();
    row.chars().take(column.saturating_sub(1) as usize).map(char::len_utf16).sum::<usize>() as u32
}

/// The problems of a `--reporter=json` answer for `text`.
pub fn problems(json: &str, text: &str) -> Vec<Diagnostic> {
    let files: serde_json::Value = serde_json::from_str(json.trim()).unwrap_or_default();
    let errors = files.as_array().into_iter().flatten().flat_map(|f| f["errors"].as_array().into_iter().flatten());
    errors
        .map(|e| {
            let line = e["line"].as_u64().unwrap_or(1).saturating_sub(1) as u32;
            let col = utf16_col(text, line, e["column"].as_u64().unwrap_or(1) as u32);
            let rule = e["rule"].as_str().map(|r| r.strip_prefix("standard:").unwrap_or(r).to_owned());
            Diagnostic {
                range: Range::new(Pos::new(line, col), Pos::new(line, col)),
                severity: Severity::Warning,
                message: e["message"].as_str().unwrap_or_default().to_owned(),
                source: Some(SOURCE.to_owned()),
                code: rule,
                unnecessary: false,
                deprecated: false,
                server: Some(SOURCE.to_owned()),
            }
        })
        .collect()
}

/// ktlint's violations in `text`, the content of `file`; in stdin mode it reports them on stderr.
pub fn check(bin: &Path, file: &Path, text: &str) -> IdeResult<Vec<Diagnostic>> {
    check_until(bin, file, text, &CancellationToken::new())
}

fn check_until(bin: &Path, file: &Path, text: &str, cancel: &CancellationToken) -> IdeResult<Vec<Diagnostic>> {
    let out = run_until(bin, file, text, &["--reporter=json"], cancel)?;
    let report = [&out.stderr, &out.stdout].into_iter().find(|b| b.trim_ascii_start().starts_with(b"["));
    match report {
        Some(report) => Ok(problems(&String::from_utf8_lossy(report), text)),
        // ktlint exits with 1 when violations remain, so only a missing report is a failure.
        None if out.status.success() => Ok(Vec::new()),
        None => Err(IdeError::invalid(last_line(&out.stderr))),
    }
}

/// `text` formatted by ktlint.
pub fn format(bin: &Path, file: &Path, text: &str) -> IdeResult<String> {
    let out = run(bin, file, text, &["--format"])?;
    if out.stdout.is_empty() && !text.is_empty() {
        return Err(IdeError::invalid(last_line(&out.stderr)));
    }
    String::from_utf8(out.stdout).map_err(|e| IdeError::internal(format!("ktlint: {e}")))
}

pub(crate) fn pos_of(text: &str, at: usize) -> Pos {
    let before = &text[..at];
    let line = before.matches('\n').count() as u32;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    Pos::new(line, before[start..].encode_utf16().count() as u32)
}

/// The one edit that turns `before` into `after`: the changed middle between the equal ends.
pub fn edits(before: &str, after: &str) -> Vec<TextEdit> {
    if before == after {
        return Vec::new();
    }
    let start = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or(before.len().min(after.len()), |((i, _), _)| i);
    let mut end = 0;
    for (a, b) in before[start..].chars().rev().zip(after[start..].chars().rev()) {
        if a != b {
            break;
        }
        end += a.len_utf8();
    }
    let range = Range::new(pos_of(before, start), pos_of(before, before.len() - end));
    vec![TextEdit { range, new_text: after[start..after.len() - end].to_owned() }]
}

impl DocView {
    /// Checks the file with ktlint when it applies; its problems replace the previous ones.
    pub fn ktlint_check(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        if !applies(&path) {
            return;
        }
        let Some(bin) = binary() else { return };
        let text = self.state.read(cx).text().to_string();
        let intel = self.intel.clone();
        // One ktlint per file: a check of an older text stops, and only the newest one's problems are shown.
        let (number, cancel) = begin_check(&path);
        // ktlint runs only in a trusted project, as every tool the project configures.
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            host.blocking(move || check_until(&bin, &path, &text, &cancel).map(|found| (path, found))).await
        });
        let file = self.path.clone();
        cx.spawn(async move |_, cx| {
            let result = task.await;
            if end_check(&file, number)
                && let Ok((path, found)) = result
            {
                intel.update(cx, |intel, cx| intel.publish(path, SOURCE, found, cx));
            }
        })
        .detach();
    }

    /// Reformat Code through ktlint: the whole file, as one edit.
    pub(crate) fn ktlint_format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bin) = binary() else { return };
        let path = self.path.clone();
        self.ask(
            move |host, w, _, doc, _| async move {
                let snap = ide_host::ops::doc::doc_snapshot(&host, &w, doc).await?;
                let file = path.clone();
                let text = snap.text.clone();
                let formatted = host.blocking(move || format(&bin, &file, &text)).await?;
                let edits = edits(&snap.text, &formatted);
                let lines = crate::editor::formatted_lines(&edits);
                if !edits.is_empty() {
                    crate::editor::apply_format(&host, &w, path, edits, snap.version).await?;
                }
                Ok(lines)
            },
            |this, lines, _, cx| {
                this.say(crate::prompt::Level::Info, crate::editor::formatted_message(lines), cx);
                this.ktlint_check(cx);
            },
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// ktlint is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[test]
    fn ktlint_runs_prepared() {
        use std::os::unix::fs::PermissionsExt as _;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("ktlint");
        std::fs::write(&bin, "#!/bin/sh\ncat > /dev/null\necho \"prepared=$OPENIDEA_TEST_PREPARED\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = run(&bin, &dir.path().join("A.kt"), "fun a() = 1\n", &[]).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "prepared=yes");
    }

    #[test]
    fn reads_the_report_and_the_configuration() {
        let text = "package shop\n\nfun total(a: Int,b: Int): Int = a+b\n";
        let json = r#"[{"file":"<stdin>","errors":[{"line":3,"column":17,"message":"Missing spacing after \",\"","rule":"standard:comma-spacing"}]}]"#;
        let found = problems(json, text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].range.start, Pos::new(2, 16));
        assert_eq!(found[0].code.as_deref(), Some("comma-spacing"));
        assert_eq!(found[0].source.as_deref(), Some(SOURCE));
        assert!(problems("", text).is_empty());

        assert!(configures("root = true\n[*.{kt,kts}]\nindent_size = 2\n"));
        assert!(configures("[*]\nktlint_code_style = ktlint_official\n"));
        assert!(!configures("root = true\n[*.java]\nindent_size = 2\n"));
    }

    #[cfg(unix)]
    fn shim(script: &str) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("ktlint");
        std::fs::write(&bin, format!("#!/bin/sh\ncat >/dev/null\n{script}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, bin)
    }

    #[test]
    #[cfg(unix)]
    fn check_reads_the_report_from_stderr() {
        let json = r#"[{"file":"<stdin>","errors":[{"line":1,"column":1,"message":"m","rule":"standard:indent"}]}]"#;
        let (dir, bin) = shim(&format!("echo '{json}' >&2; exit 1"));
        let found = check(&bin, &dir.path().join("A.kt"), "x\n").unwrap();
        assert_eq!(found.len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn a_newer_check_of_a_file_stops_the_older_one() {
        let (dir, bin) = shim("sleep 30");
        let file = dir.path().join("A.kt");
        let (first, cancel) = begin_check(&file);
        let running = std::thread::spawn({
            let (bin, file) = (bin.clone(), file.clone());
            move || check_until(&bin, &file, "x\n", &cancel)
        });
        let (second, _) = begin_check(&file);
        let started = std::time::Instant::now();
        let err = running.join().unwrap().unwrap_err();
        assert_eq!(err.kind, ide_core::error::ErrorKind::Cancelled);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the older ktlint is killed");
        assert!(!end_check(&file, first), "the older answer is dropped");
        assert!(end_check(&file, second));
        assert!(!end_check(&file, second), "once");
    }

    #[test]
    fn a_windows_launcher_is_found_by_pathext() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ktlint.bat"), "").unwrap();
        let search = dir.path().as_os_str();
        assert_eq!(
            ide_core::process::find_executable_in("ktlint", search, true, Some(".COM;.EXE;.BAT;.CMD")),
            Some(dir.path().join("ktlint.bat"))
        );
        assert_eq!(ide_core::process::find_executable_in("ktlint", search, false, None), None);
    }

    #[test]
    #[cfg(unix)]
    fn format_refuses_an_empty_answer() {
        let (dir, bin) = shim("echo boom >&2");
        let err = format(&bin, &dir.path().join("A.kt"), "fun f() {}\n").unwrap_err();
        assert!(err.to_string().contains("boom"), "{err}");
    }

    #[test]
    fn one_edit_for_the_changed_middle() {
        let before = "fun f() {\n    return 1\n}\n";
        let after = "fun f() {\n  return 1\n}\n";
        let e = edits(before, after);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].range, Range::new(Pos::new(1, 2), Pos::new(1, 4)));
        assert_eq!(e[0].new_text, "");
        assert!(edits(after, after).is_empty());
    }
}
