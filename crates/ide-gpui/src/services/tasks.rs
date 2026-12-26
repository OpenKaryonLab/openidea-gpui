//! What the Services window asks Docker for beside starting and stopping: pulls, pushes and the scaling of a Compose
//! service, whose output is the log of the node they belong to, a command in a container, and the stream of events.

use super::*;
use ide_core::IdeResult;
use ide_docker::ComposeService;

/// The wait before the stream of events is opened again once it ended (the daemon stopped, or refuses it).
const REOPEN_AFTER: Duration = Duration::from_secs(10);

/// The log pane shows the output of a task on `node` under this id.
pub(super) fn log_id(node: &Node) -> Option<String> {
    match node {
        Node::Image(name) => Some(format!("image:{name}")),
        Node::Images => Some("images".into()),
        Node::Service(project, service) => Some(format!("service:{project}/{service}")),
        _ => None,
    }
}

/// What a finished task says: with `{name}`, and `{error}` when it failed.
struct Said {
    name: String,
    done: &'static str,
    failed: &'static str,
}

impl ServicesPanel {
    /// `docker events` refresh the list. A stream that ends is opened again while the window is shown.
    pub(super) fn watch_events(&mut self, cx: &mut Context<Self>) {
        self._events = Some(cx.spawn(async move |this, cx| {
            loop {
                let (tx, mut rx) = futures::channel::mpsc::unbounded();
                let opened = this.update(cx, |this, cx| {
                    let request = RequestId::next();
                    this.events_request = Some(request);
                    this.backend.call_trusted(cx, move |host, _| async move {
                        let sink = Channel::new(move |e| {
                            tx.unbounded_send(e).ok();
                        });
                        ops::docker::docker_events(&host, request, DockerEndpoint::Default, sink).await
                    })
                });
                let Ok(call) = opened else { return };
                while rx.next().await.is_some() {
                    if this.update(cx, |this, cx| this.refresh_soon(cx)).is_err() {
                        return;
                    }
                }
                drop(call);
                if this.update(cx, |this, cx| this.refresh_soon(cx)).is_err() {
                    return;
                }
                loop {
                    cx.background_executor().timer(REOPEN_AFTER).await;
                    let seen = this.update(cx, |this, cx| {
                        // Drawn again only while it is on screen.
                        cx.notify();
                        std::mem::take(&mut this.seen)
                    });
                    match seen {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(_) => return,
                    }
                }
                // What changed meanwhile sent no event.
                if this.update(cx, |this, cx| this.refresh_soon(cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// Runs `call` with its output in the log of `node`; one at a time.
    fn task<F>(
        &mut self,
        node: Node,
        said: Said,
        cx: &mut Context<Self>,
        call: impl FnOnce(std::sync::Arc<ide_host::Host>, RequestId, Channel<String>) -> F + Send + 'static,
    ) where
        F: Future<Output = IdeResult<()>> + Send + 'static,
    {
        let Some(id) = log_id(&node).filter(|_| self.task.is_none()) else { return };
        if let Some(old) = self.log_request.take() {
            self.backend.host.cancel_request(old);
        }
        let request = RequestId::next();
        self.task = Some(request);
        self.log = Some((id.clone(), Vec::new()));
        self.log_task = None;
        self.follow_end = true;
        self.selected = Some(node);
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
        let call = self.backend.call_trusted(cx, move |host, _| {
            let sink = Channel::new(move |line| {
                tx.unbounded_send(line).ok();
            });
            call(host, request, sink)
        });
        cx.spawn(async move |this, cx| {
            while let Some(text) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    let Some((_, lines)) = this.log.as_mut().filter(|(shown, _)| *shown == id) else { return };
                    lines.push(DockerLogLine { stderr: false, text });
                    let over = lines.len().saturating_sub(MAX_LOG_LINES);
                    lines.drain(..over);
                    if this.follow_end {
                        this.log_scroll.scroll_to_bottom();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
            let result = call.await;
            this.update(cx, |this, cx| {
                this.task = None;
                let name = said.name.as_str();
                match result {
                    Ok(()) => {
                        let text = crate::locale::message(said.done, "name", name);
                        cx.emit(ServicesEvent::Notify(Level::Info, text));
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => {
                        let values = [("name", name), ("error", e.message.as_str())];
                        let text = crate::locale::messages(said.failed, &values);
                        cx.emit(ServicesEvent::Notify(Level::Error, text));
                    }
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Pushes image `source` as `target`, tagging it first when the names differ.
    pub fn push(&mut self, source: String, target: String, cx: &mut Context<Self>) {
        let said = Said { name: target.clone(), done: "Pushed {name}", failed: "Could not push {name}: {error}" };
        self.task(Node::Image(source.clone()), said, cx, move |host, request, out| async move {
            ops::docker::docker_push(&host, request, DockerEndpoint::Default, source, target, out).await
        });
    }

    /// Pulls `reference`, for `platform` (`linux/amd64`) when it names one instead of the daemon's own.
    pub fn pull(&mut self, reference: String, platform: Option<String>, cx: &mut Context<Self>) {
        let said = Said { name: reference.clone(), done: "Pulled {name}", failed: "Could not pull {name}: {error}" };
        self.task(Node::Images, said, cx, move |host, request, out| async move {
            ops::docker::docker_pull(&host, request, DockerEndpoint::Default, reference, platform, out).await
        });
    }

    /// Runs `service` in `count` containers; the ones it keeps are not created again.
    pub fn scale(&mut self, service: ComposeService, count: u32, cx: &mut Context<Self>) {
        let node = Node::Service(service.project.clone(), service.service.clone());
        let said =
            Said { name: service.service.clone(), done: "Scaled {name}", failed: "Could not scale {name}: {error}" };
        self.task(node, said, cx, move |host, request, out| async move {
            ops::docker::docker_compose_scale(&host, request, DockerEndpoint::Default, service, count, out).await
        });
    }

    /// The Compose service of `node` and how many containers it has, stopped ones included.
    pub(super) fn compose_service(&self, node: &Node) -> Option<(ComposeService, usize)> {
        let ids = self.ids(node);
        let mut replicas = ids.iter().filter_map(|id| self.container(id)).filter_map(replica_of).peekable();
        let first = replicas.peek().cloned()?;
        Some((first, replicas.count()))
    }

    /// Runs `command` in the running container `id`, without a shell around it, as `docker exec` does.
    pub fn exec(&mut self, id: &str, command: &str, cx: &mut Context<Self>) {
        let words = ide_run::import::split_args(command);
        let (Some(program), Some(c)) = (words.first(), self.container(id)) else { return };
        let title = format!("{}: {program}", c.name);
        let args = ["exec", "-it", c.id.as_str()].into_iter().map(String::from).chain(words.iter().cloned()).collect();
        self.docker_terminal(title, args, cx);
    }

    /// A Terminal tab running `docker` with `args` on the daemon the window shows.
    pub fn docker_terminal(&self, title: String, args: Vec<String>, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else { return };
        let program = snapshot.executable.clone().unwrap_or_else(|| "docker".into());
        let args = snapshot.global_args.iter().cloned().chain(args).collect();
        cx.emit(ServicesEvent::Terminal { title, program, args });
    }
}

/// The Compose service `c` is a replica of. `None` for `docker compose run` containers, and for dev containers: a second
/// one would carry the same labels without having been set up.
fn replica_of(c: &DockerContainer) -> Option<ComposeService> {
    let label = |name: &str| c.labels.get(&format!("com.docker.compose.{name}")).map_or("", String::as_str);
    let dev = c.labels.contains_key("devcontainer.local_folder");
    let (Some(project), Some(service), false) = (&c.compose_project, &c.compose_service, dev) else { return None };
    (label("oneoff") != "True").then(|| ComposeService {
        project: project.clone(),
        service: service.clone(),
        files: c.compose_files.clone(),
        env_files: label("project.environment_file").split(',').filter(|f| !f.is_empty()).map(String::from).collect(),
        working_dir: c.compose_working_dir.clone(),
    })
}
