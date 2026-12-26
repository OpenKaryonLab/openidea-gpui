//! Kotlin coroutines of a session whose JVM the JDWP link reaches (the Kotlin adapters): the
//! Coroutines tab's list, and the suspended callers stitched into a thread's frames.

use crate::StackFrame;
use crate::session::Session;
use ide_core::{IdeError, IdeResult};
use ide_jvm_inspect::{AsyncStack, Coroutine, CoroutineFrame, InspectError};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Frames of [`stitch`] have ids from here down, which no adapter hands out: selecting one only
/// shows its source.
pub const ASYNC_FRAME_IDS: i64 = -1_000_000;
/// `presentation_hint` of a stitched caller.
pub const ASYNC_HINT: &str = "async";
/// `presentation_hint` of the "Async stack trace" separator.
pub const LABEL_HINT: &str = "label";
/// Stitching must not hold up the Frames list.
const ASYNC_TIMEOUT: Duration = Duration::from_secs(3);

pub fn is_async_frame(id: i64) -> bool {
    id <= ASYNC_FRAME_IDS
}

fn link(session: &Session) -> IdeResult<ide_jdwp::LinkInspector> {
    let link = session.jdwp_link.lock().clone();
    link.map(ide_jdwp::LinkInspector::new)
        .ok_or_else(|| IdeError::unavailable("coroutines are listed for Kotlin debug sessions only"))
}

fn error(e: InspectError) -> IdeError {
    match e {
        InspectError::NotSuspended | InspectError::Stale => IdeError::invalid("the debuggee is running"),
        other => IdeError::unavailable(other.to_string()),
    }
}

pub(crate) async fn list(session: &Session) -> IdeResult<Vec<Coroutine>> {
    link(session)?.coroutines().await.map_err(error)
}

/// The suspended callers of the coroutine `thread` runs, or `None`. `thread` is the adapter's
/// id, which is the JDWP id for java-debug and fwcd's adapter; kotlin-lsp's ids are its own, so
/// its thread is looked up by `name`.
pub(crate) async fn async_stack(session: &Session, thread: i64, name: &str) -> Option<AsyncStack> {
    let inspector = link(session).ok()?;
    let hint = if session.kotlin_lsp_quirks().is_some() { None } else { u64::try_from(thread).ok() };
    match tokio::time::timeout(ASYNC_TIMEOUT, inspector.async_stack(hint, name)).await {
        Ok(Ok(stack)) => stack,
        Ok(Err(e)) => {
            tracing::debug!("no async stack for thread {thread}: {e}");
            None
        }
        Err(_) => None,
    }
}

/// Insert suspended callers immediately before the continuation runtime. fwcd 0.4.4
/// reports bare method names, a synthetic Kotlin invokeSuspend at line -1 and a
/// sourceless resumeWith at line 0. Neither method name alone identifies a coroutine.
pub(crate) fn resume_index(adapter: &str, raw: &[serde_json::Value], frames: &[StackFrame]) -> Option<usize> {
    if let Some(at) = frames.iter().position(|f| f.name.contains("BaseContinuationImpl.resumeWith")) {
        return Some(at);
    }
    if adapter == crate::kotlin::ADAPTER {
        for (i, pair) in raw.windows(2).enumerate() {
            if pair[0]["name"] == "invokeSuspend"
                && pair[0]["line"] == -1
                && pair[0].pointer("/source/name").and_then(|v| v.as_str()).is_some_and(|s| s.ends_with(".kt"))
                && pair[1]["name"] == "resumeWith"
                && pair[1]["line"] == 0
                && pair[1]["source"].is_null()
            {
                return Some(i + 1);
            }
        }
    }
    frames.iter().any(|f| f.name.contains("BaseContinuationImpl")).then_some(frames.len())
}

pub(crate) fn stitch(frames: &mut Vec<StackFrame>, stack: &AsyncStack, root: &Path, at: usize) {
    if stack.frames.is_empty() {
        return;
    }
    let mut id = ASYNC_FRAME_IDS;
    let mut next = || {
        id -= 1;
        id
    };
    let mut stitched = vec![StackFrame {
        id: next(),
        name: format!("Async stack trace of {}", stack.coroutine),
        path: None,
        line: 0,
        column: 0,
        presentation_hint: Some(LABEL_HINT.into()),
        instruction_pointer_reference: None,
        adapter_source: false,
        missing_source: None,
    }];
    for f in &stack.frames {
        let path = source_of(f, frames, root);
        stitched.push(StackFrame {
            id: next(),
            name: format!("{}.{}", simple_class(&f.class_name), f.method),
            path: path.map(Into::into),
            line: f.line.map_or(0, |l| l.saturating_sub(1)),
            column: 0,
            presentation_hint: Some(ASYNC_HINT.into()),
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        });
    }
    frames.splice(at..at, stitched);
}

fn simple_class(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The project file of `f`: a frame of the same file and package already in the list, else a
/// search of the project.
fn source_of(f: &CoroutineFrame, frames: &[StackFrame], root: &Path) -> Option<PathBuf> {
    let file = f.file.as_deref()?;
    let package = f.package_path();
    let matches =
        |p: &Path| p.file_name().is_some_and(|n| n == file) && p.parent().is_some_and(|d| d.ends_with(&package));
    if let Some(known) = frames.iter().filter_map(|fr| fr.path.as_ref()).map(|p| p.to_path_buf()).find(|p| matches(p)) {
        return Some(known);
    }
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            seen += 1;
            if seen > 20_000 {
                return None;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !name.starts_with('.') && !matches!(name.as_ref(), "build" | "target" | "out" | "node_modules") {
                    stack.push(path);
                }
            } else if matches(&path) {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: i64, name: &str, path: Option<&str>) -> StackFrame {
        StackFrame {
            id,
            name: name.into(),
            path: path.map(|p| PathBuf::from(p).into()),
            line: 0,
            column: 0,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        }
    }

    #[test]
    fn callers_go_after_the_resuming_frame() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src/main/kotlin/com/x/Orders.kt");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "package com.x\n").unwrap();
        let mut frames = vec![
            frame(1, "OrdersKt.tick(Orders.kt:36)", Some(source.to_str().unwrap())),
            frame(2, "OrdersKt$priceLoop$1.invokeSuspend(Orders.kt)", None),
            frame(3, "kotlin.coroutines.jvm.internal.BaseContinuationImpl.resumeWith(ContinuationImpl.kt:33)", None),
            frame(4, "kotlinx.coroutines.DispatchedTask.run(DispatchedTask.kt:104)", None),
        ];
        let stack = AsyncStack {
            coroutine: "\"pricing\"".into(),
            frames: vec![CoroutineFrame {
                class_name: "com.x.OrdersKt$main$1$4".into(),
                method: "invokeSuspend".into(),
                file: Some("Orders.kt".into()),
                line: Some(50),
            }],
        };
        let at = resume_index(crate::kotlin::ADAPTER, &[], &frames).unwrap();
        stitch(&mut frames, &stack, dir.path(), at);
        let names: Vec<&str> = frames.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names[2], "Async stack trace of \"pricing\"");
        assert_eq!(names[3], "OrdersKt$main$1$4.invokeSuspend");
        assert!(names[4].contains("resumeWith"));
        assert!(is_async_frame(frames[2].id) && is_async_frame(frames[3].id));
        assert!(frames[3].path.as_ref().is_some_and(|p| p.to_path_buf() == source));
        assert_eq!(frames[3].line, 49);
        assert_eq!(frames[3].presentation_hint.as_deref(), Some(ASYNC_HINT));
    }

    #[test]
    fn fwcd_recognizes_the_synthetic_kotlin_frame_pair_only() {
        use serde_json::json;
        let mut raw = [
            json!({"name": "calculate", "line": 19}),
            json!({"name": "invokeSuspend", "source": {"name": "Orders.kt"}, "line": -1}),
            json!({"name": "resumeWith", "line": 0}),
        ];
        let position = |adapter: &str, raw: &[serde_json::Value]| {
            let frames = raw.iter().map(crate::frame_from).collect::<Vec<_>>();
            resume_index(adapter, raw, &frames)
        };
        let fwcd = crate::kotlin::ADAPTER;
        assert_eq!(position(fwcd, &raw), Some(2));
        assert_eq!(position("java-debug", &raw), None);
        assert_eq!(position(fwcd, &raw[2..]), None);
        raw[2]["source"] = json!({"name": "User.java"});
        assert_eq!(position(fwcd, &raw), None);
        raw[2]["source"] = json!(null);
        raw[1]["source"]["name"] = json!("User.java");
        assert_eq!(position(fwcd, &raw), None);
        raw[1]["source"]["name"] = json!("Orders.kt");
        raw[1]["line"] = json!(1);
        assert_eq!(position(fwcd, &raw), None);
    }

    #[test]
    fn no_callers_no_separator() {
        let mut frames = vec![frame(1, "Main.main", None)];
        stitch(&mut frames, &AsyncStack { coroutine: "\"x\"".into(), frames: vec![] }, Path::new("/nonexistent"), 1);
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn a_frame_of_another_package_is_not_taken() {
        let f =
            CoroutineFrame { class_name: "a.b.X".into(), method: "m".into(), file: Some("X.kt".into()), line: None };
        assert_eq!(source_of(&f, &[frame(1, "c", Some("/p/c/d/X.kt"))], Path::new("/nonexistent")), None);
        assert_eq!(
            source_of(&f, &[frame(1, "c", Some("/p/a/b/X.kt"))], Path::new("/nonexistent")),
            Some("/p/a/b/X.kt".into())
        );
    }
}
