//! Web links the user clicks in content (chat, Markdown, consoles): a plugin that handles their host runs its command,
//! and the browser opens when none does. Links the IDE opens on its own, such as sign-in pages, never come here.

use super::ui::{self, RunCommand};
use super::when;
use crate::workspace::Workspace;
use futures::FutureExt as _;
use gpui_kit::component::LinkOpener;
use gpui_kit::*;
use ide_core::RequestId;
use serde::Deserialize;
use std::rc::Rc;
use std::time::Duration;
use url::Url;

/// All handlers of one click together may take this long.
const LIMIT: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Handler {
    hosts: Vec<String>,
    #[serde(default)]
    path_prefixes: Vec<String>,
    command: String,
    when: Option<String>,
}

/// Sends the links clicked in the kit's text views and hovers through [`open`].
pub fn install(cx: &mut App) {
    cx.set_global(LinkOpener(Rc::new(|url, window, cx| {
        let workspace = Workspace::of_window(window, cx);
        // A click inside the workspace holds its lease.
        let url = url.to_owned();
        cx.defer(move |cx| open(&url, workspace.map(|w| w.downgrade()).as_ref(), cx));
    })));
}

/// Opens a clicked link: in the first plugin of `workspace` that takes it, else in the browser.
pub fn open(url: &str, workspace: Option<&WeakEntity<Workspace>>, cx: &mut App) {
    let Some(ws) = workspace.and_then(WeakEntity::upgrade) else { return cx.open_url(url) };
    let backend = ws.read(cx).backend().clone();
    let handlers = handlers(url, &backend, cx);
    if handlers.is_empty() {
        return cx.open_url(url);
    }
    let (url, editor) = (url.to_owned(), ws.read(cx).plugin_editor(cx));
    cx.spawn(async move |cx| {
        let mut limit = cx.background_executor().timer(LIMIT).fuse();
        for run in handlers {
            let (request, plugins, editor) = (RequestId::next(), backend.plugins(), editor.clone());
            let answer = cx.update(|cx| {
                backend.call_trusted(cx, move |host, w| async move {
                    let plugins = plugins.ok_or_else(|| ide_core::IdeError::not_found("no plugins"))?;
                    ide_host::plugins::commands::plugin_run_command(
                        &host,
                        &plugins,
                        &w,
                        run.plugin,
                        run.command,
                        run.arg,
                        editor,
                        None,
                        None,
                        None,
                        Some(request),
                    )
                    .await
                })
            });
            futures::select_biased! {
                answer = answer.fuse() => match answer {
                    Ok(answer) if !answer.as_deref().is_some_and(|a| a.trim().eq_ignore_ascii_case("unhandled")) => return,
                    Ok(_) => {}
                    Err(e) => tracing::warn!("a plugin did not open a link: {}", e.message),
                },
                _ = limit => {
                    backend.host.cancel_request(request);
                    break;
                }
            }
        }
        cx.update(|cx| cx.open_url(&url));
    })
    .detach();
}

/// The commands that may open `url`: the closest host first, then the longest path.
fn handlers(url: &str, backend: &crate::backend::Backend, cx: &App) -> Vec<RunCommand> {
    let declared = ui::declarations(ide_host::plugins::ui_points::URL_HANDLERS, &backend.window, cx);
    let Some(link) = Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https")) else {
        return Vec::new();
    };
    let Some(host) = link.host_str().filter(|_| !declared.is_empty()) else { return Vec::new() };
    let facts = ui::facts(backend, cx);
    let mut found: Vec<((usize, usize), RunCommand)> = Vec::new();
    for c in declared {
        let Ok(handler) = serde_json::from_value::<Handler>(c.decl) else { continue };
        let Some(score) = score(&handler, host, link.path()) else { continue };
        if ui::opens_host(&c.plugin_id, host, &backend.window, cx) && when::holds(handler.when.as_deref(), &facts) {
            let arg = Some(url.to_owned());
            let run = RunCommand { plugin: c.plugin_id, command: handler.command, arg, ..Default::default() };
            found.push((score, run));
        }
    }
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    found.into_iter().map(|(_, run)| run).collect()
}

/// How closely the handler names the link; `None` when it is not for it.
fn score(handler: &Handler, host: &str, path: &str) -> Option<(usize, usize)> {
    let hosts = handler.hosts.iter().filter(|h| ide_extension::host_matches(h, host));
    let host = hosts.map(|h| if h.starts_with("*.") { h.len() } else { 1000 + h.len() }).max()?;
    if handler.path_prefixes.is_empty() {
        return Some((host, 0));
    }
    let under = |prefix: &str| {
        path == prefix || path.strip_prefix(prefix).is_some_and(|rest| prefix.ends_with('/') || rest.starts_with('/'))
    };
    let longest = handler.path_prefixes.iter().filter(|p| under(p)).map(String::len).max()?;
    Some((host, longest))
}

#[cfg(test)]
mod tests {
    use super::{Handler, score};

    #[test]
    fn a_closer_host_and_a_longer_path_come_first() {
        let handler = |hosts: &[&str], prefixes: &[&str]| Handler {
            hosts: hosts.iter().map(|s| s.to_string()).collect(),
            path_prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
            command: String::new(),
            when: None,
        };
        let any = handler(&["*.example.com"], &[]);
        assert_eq!(score(&any, "example.com", "/"), None, "the pattern leaves the domain itself out");
        let app = handler(&["app.example.com"], &["/docs", "/docs/api/"]);
        assert!(score(&app, "app.example.com", "/docs/a") > score(&any, "app.example.com", "/docs/a"));
        assert!(score(&app, "app.example.com", "/docs/api/x") > score(&app, "app.example.com", "/docs"));
        assert_eq!(score(&app, "app.example.com", "/docsearch"), None);
    }
}
