//! The built-in server's `/api/file/<path>:<line>`: links in logs and web pages open a file of an open project. Off
//! until it is switched on in Settings; a request that comes from a web page asks first.

use crate::backend::Backend;
use crate::prompt::{Choice, Prompt};
use crate::workspace::Workspace;
use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use gpui_kit::{App, Global};
use ide_core::{IdeError, IdeResult, Pos};
use ide_host::Host;
use ide_web::FileApiHandler;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A question nobody answers is a no.
const CONFIRM_LIMIT: Duration = Duration::from_secs(300);

enum Ask {
    Confirm { root: PathBuf, source: String, file: PathBuf, line: Option<u32>, reply: oneshot::Sender<bool> },
    Open { root: PathBuf, file: PathBuf, at: Option<Pos> },
}

struct Links {
    handler: Arc<Handler>,
    /// The project of the window used last: its files win when several projects have the path.
    front: Arc<Mutex<Option<PathBuf>>>,
}

impl Global for Links {}

struct Handler {
    host: Arc<Host>,
    front: Arc<Mutex<Option<PathBuf>>>,
    tx: mpsc::UnboundedSender<Ask>,
}

impl FileApiHandler for Handler {
    fn open_projects(&self) -> Vec<PathBuf> {
        let front = self.front.lock().unwrap().clone();
        let mut roots: Vec<PathBuf> = self.host.projects().into_iter().map(|p| p.root.clone()).collect();
        roots.sort();
        roots.dedup();
        roots.sort_by_key(|r| Some(r) != front.as_ref());
        roots
    }

    fn files_named(&self, root: &Path, name: &str) -> Vec<PathBuf> {
        let project = self.host.projects().into_iter().find(|p| p.root == root);
        project.map(|p| p.index.files_named(name)).unwrap_or_default()
    }

    fn confirm_untrusted(
        &self,
        root: PathBuf,
        source: String,
        file: PathBuf,
        line: Option<u32>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let (reply, answer) = oneshot::channel();
        let sent = self.tx.unbounded_send(Ask::Confirm { root, source, file, line, reply }).is_ok();
        Box::pin(async move { sent && matches!(tokio::time::timeout(CONFIRM_LIMIT, answer).await, Ok(Ok(true))) })
    }

    fn open_file(&self, root: PathBuf, file: PathBuf, line: Option<u32>, column: Option<u32>) -> IdeResult<()> {
        let at = line.map(|l| Pos::new(l.saturating_sub(1), column.unwrap_or(1).saturating_sub(1)));
        let sent = self.tx.unbounded_send(Ask::Open { root, file, at });
        sent.map_err(|_| IdeError::unavailable("The IDE is closing"))
    }
}

/// Answers the server's requests in this process and starts it when the settings say so.
pub fn startup(cx: &mut App) {
    let host = Backend::core(cx).host();
    let (tx, mut rx) = mpsc::unbounded();
    let front = Arc::<Mutex<Option<PathBuf>>>::default();
    let handler = Arc::new(Handler { host, front: front.clone(), tx });
    cx.set_global(Links { handler, front });
    cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
        while let Some(ask) = rx.next().await {
            cx.update(|cx| answer(ask, cx));
        }
    })
    .detach();
    apply(cx);
}

/// Starts, moves or stops the server as the settings say.
pub fn apply(cx: &App) {
    let Some(links) = cx.try_global::<Links>() else { return };
    let (handler, host) = (links.handler.clone(), links.handler.host.clone());
    let settings = ide_host::ops::project::settings_get_global(&host).debugger;
    host.runtime.clone().spawn(async move {
        if !settings.built_in_server {
            host.web.stop_file_api().await;
        } else if let Err(error) = host.web.start_file_api(settings.built_in_server_port, handler).await {
            tracing::warn!(port = settings.built_in_server_port, %error, "cannot start the built-in server");
        }
    });
}

/// The window of the project at `root` came to the front.
pub fn front(root: Option<&Path>, cx: &App) {
    if let (Some(links), Some(root)) = (cx.try_global::<Links>(), root) {
        *links.front.lock().unwrap() = Some(root.to_path_buf());
    }
}

fn answer(ask: Ask, cx: &mut App) {
    match ask {
        Ask::Open { root, file, at } => {
            let Some(ws) = Workspace::find_containing(&root, cx) else { return };
            cx.activate(true);
            Workspace::update_in_window(&ws, cx, |w, window, cx| {
                window.activate_window();
                w.open_file(file, at, window, cx)
            });
        }
        Ask::Confirm { root, source, file, line, reply } => {
            let Some(ws) = Workspace::find_containing(&root, cx) else { return };
            cx.activate(true);
            Workspace::update_in_window(&ws, cx, |w, window, cx| {
                window.activate_window();
                let place = line.map_or_else(|| file.display().to_string(), |l| format!("{}:{l}", file.display()));
                let values = [("source", source.as_str()), ("file", place.as_str())];
                let prompt = Prompt {
                    title: "Open File from a Web Page".into(),
                    body: crate::locale::messages("{source} asks to open {file}.", &values),
                    input: None,
                    choices: vec![
                        Choice::cancel(),
                        Choice::new("Open", move |_, _, _| {
                            reply.send(true).ok();
                        })
                        .primary(),
                    ],
                };
                w.overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
            });
        }
    }
}
