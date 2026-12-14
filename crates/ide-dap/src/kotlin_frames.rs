//! Kotlin stepping, evaluation and values for kotlin-debug-adapter, read through the JDWP link.
//! A step that stops in a Kotlin library's inlined code, a `$default` bridge or the runtime goes
//! on to the user's code, the way IntelliJ's Kotlin stepping does. An expression the adapter can't
//! evaluate is read from the frame instead. The Variables view shows a failed `Result`, a `lazy`
//! delegate and a value class the way Kotlin prints them.

use crate::session::Session;
use crate::{REQUEST_TIMEOUT, StepKind, Variable};
use futures::future::BoxFuture;
use ide_jdwp::{Evaluated, HiddenStep, LinkInspector, StepDepth, StepThrough};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// A stop must not wait long on the JVM to decide whether it is shown.
const INSPECT_TIMEOUT: Duration = Duration::from_secs(3);

/// What the session reads from the stopped JVM; the link's inspector, a stand-in in tests.
pub(crate) trait KotlinFrames: Send + Sync {
    /// Why a step that stopped at the top of `thread` goes on; `None` stops it there.
    fn hidden_step(&self, thread: u64) -> BoxFuture<'_, Option<HiddenStep>>;
    fn evaluate(&self, thread: u64, depth: u32, text: String) -> BoxFuture<'_, Result<Evaluated, String>>;
    /// The frame's locals that read differently in Kotlin, by name.
    fn locals(&self, thread: u64, depth: u32) -> BoxFuture<'_, Vec<(String, Evaluated)>>;
}

impl KotlinFrames for LinkInspector {
    fn hidden_step(&self, thread: u64) -> BoxFuture<'_, Option<HiddenStep>> {
        Box::pin(async move { LinkInspector::hidden_step(self, thread).await.ok().flatten() })
    }

    fn evaluate(&self, thread: u64, depth: u32, text: String) -> BoxFuture<'_, Result<Evaluated, String>> {
        Box::pin(async move { self.evaluate_kotlin(thread, depth, &text).await.map_err(|e| e.to_string()) })
    }

    fn locals(&self, thread: u64, depth: u32) -> BoxFuture<'_, Vec<(String, Evaluated)>> {
        Box::pin(async move { self.kotlin_locals_display(thread, depth).await.unwrap_or_default() })
    }
}

/// A session's Kotlin state: where its frames stand and the step in flight.
#[derive(Default)]
pub(crate) struct KotlinState {
    frames: Mutex<Option<Arc<dyn KotlinFrames>>>,
    /// The thread of the step the user asked for, and how it goes through hidden code.
    step: Mutex<Option<(i64, StepThrough)>>,
    /// DAP frame id → (thread, depth) of the frames listed since the last stop.
    depths: Mutex<HashMap<i64, (i64, u32)>>,
    /// Scope `variablesReference` → its frame id.
    scopes: Mutex<HashMap<i64, i64>>,
}

impl KotlinState {
    pub(crate) fn install(&self, frames: Arc<dyn KotlinFrames>) {
        *self.frames.lock() = Some(frames);
    }

    pub(crate) fn clear(&self) {
        self.frames.lock().take();
        self.forget_stop();
    }

    fn frames(&self) -> Option<Arc<dyn KotlinFrames>> {
        self.frames.lock().clone()
    }

    fn forget_stop(&self) {
        self.step.lock().take();
        self.depths.lock().clear();
        self.scopes.lock().clear();
    }

    /// The user asked for a line step of `thread`.
    pub(crate) fn step_sent(&self, thread: i64, kind: StepKind, by_line: bool) {
        let depth = match kind {
            StepKind::Into => StepDepth::Into,
            StepKind::Over => StepDepth::Over,
            StepKind::Out => StepDepth::Out,
        };
        *self.step.lock() = (by_line && self.frames.lock().is_some()).then(|| (thread, StepThrough::new(depth)));
    }

    /// The frames `stack_trace` listed for `thread`, top first.
    pub(crate) fn listed(&self, thread: i64, frame_ids: impl IntoIterator<Item = i64>) {
        if self.frames.lock().is_none() {
            return;
        }
        let mut depths = self.depths.lock();
        depths.retain(|_, (t, _)| *t != thread);
        depths.extend(frame_ids.into_iter().zip(0..).map(|(id, depth)| (id, (thread, depth))));
    }

    pub(crate) fn scopes_listed(&self, frame_id: i64, references: impl IntoIterator<Item = i64>) {
        if self.depths.lock().contains_key(&frame_id) {
            self.scopes.lock().extend(references.into_iter().filter(|r| *r > 0).map(|r| (r, frame_id)));
        }
    }

    fn frame(&self, frame_id: i64) -> Option<(u64, u32)> {
        let (thread, depth) = *self.depths.lock().get(&frame_id)?;
        Some((u64::try_from(thread).ok()?, depth))
    }
}

fn command(depth: StepDepth) -> &'static str {
    match depth {
        StepDepth::Into => "stepIn",
        StepDepth::Over => "next",
        StepDepth::Out => "stepOut",
    }
}

/// A `stopped` event: `true` when it ends in hidden code and the step goes on instead of showing it.
pub(crate) async fn step_goes_on(s: &Arc<Session>, thread: Option<i64>, reason: &str) -> bool {
    let state = &s.kotlin;
    let Some(frames) = state.frames() else { return false };
    let stepping = state.step.lock().take();
    state.depths.lock().clear();
    state.scopes.lock().clear();
    let (Some((stepped, mut through)), Some(thread)) = (stepping, thread) else { return false };
    if reason != "step" || stepped != thread {
        return false;
    }
    let Ok(jdwp_thread) = u64::try_from(thread) else { return false };
    let hidden = tokio::time::timeout(INSPECT_TIMEOUT, frames.hidden_step(jdwp_thread)).await.ok().flatten();
    let Some(next) = through.next(hidden.as_ref()) else { return false };
    *state.step.lock() = Some((thread, through));
    let s = s.clone();
    // The reply comes through the event loop this stop is handled on.
    tokio::spawn(async move {
        let sent = s.conn.request_timeout(command(next), json!({ "threadId": thread }), REQUEST_TIMEOUT).await;
        if let Err(e) = sent {
            tracing::warn!(session = s.id.0, thread, "stepping on through hidden Kotlin code: {e}");
            s.kotlin.step.lock().take();
        }
    });
    true
}

/// `expression` read from the frame when the adapter could not evaluate it; `None` when the
/// frame is not one the session listed.
pub(crate) async fn evaluate(s: &Session, frame_id: Option<i64>, expression: &str) -> Option<Result<Variable, String>> {
    let frames = s.kotlin.frames()?;
    let (thread, depth) = s.kotlin.frame(frame_id?)?;
    let evaluated = tokio::time::timeout(REQUEST_TIMEOUT, frames.evaluate(thread, depth, expression.to_owned()))
        .await
        .unwrap_or_else(|_| Err("the evaluation timed out".into()));
    Some(evaluated.map(|e| Variable {
        name: expression.to_owned(),
        value: e.value,
        type_name: Some(e.type_name).filter(|t| !t.is_empty()),
        variables_reference: 0,
        evaluate_name: Some(expression.to_owned()),
        lazy: false,
        read_only: true,
        memory_reference: None,
    }))
}

/// The variables of scope `reference` as Kotlin shows them: `x$delegate` is the delegated `x`,
/// and the values the adapter prints raw read as in Kotlin.
pub(crate) async fn variables(s: &Session, reference: i64, mut vars: Vec<Variable>) -> Vec<Variable> {
    let Some(frames) = s.kotlin.frames() else { return vars };
    let Some(frame) = s.kotlin.scopes.lock().get(&reference).copied() else { return vars };
    let Some((thread, depth)) = s.kotlin.frame(frame) else { return vars };
    let shown = tokio::time::timeout(INSPECT_TIMEOUT, frames.locals(thread, depth)).await.unwrap_or_default();
    let shown: HashMap<String, Evaluated> = shown.into_iter().collect();
    for var in &mut vars {
        if let Some(e) = shown.get(&var.name) {
            var.value = e.value.clone();
            var.type_name = Some(e.type_name.clone());
        }
        if let Some(name) = var.name.strip_suffix("$delegate") {
            var.name = name.to_owned();
        }
    }
    vars
}

/// The scope references in a `scopes` reply.
pub(crate) fn scope_references(body: &Value) -> Vec<i64> {
    body.get("scopes")
        .and_then(Value::as_array)
        .map(|scopes| scopes.iter().filter_map(|s| s.get("variablesReference").and_then(Value::as_i64)).collect())
        .unwrap_or_default()
}
