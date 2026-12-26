//! What a plugin asks of its window (API 1.22): prompts, runs, terminals, tabs and events. Each command shows its
//! outcome in the status bar item `answer`.
use openidea_plugin::views::{
    Body, Button, Field, FieldValue, Table, TableSort, TreeItem, View, ViewEvent, Viewport, Views,
};
use openidea_plugin::{
    ConsoleLinkRule, ConsoleRule, ContentAction, ContentDiff, ContentTab, ContentTabAction, ContentTabReply, Error,
    Event, EventKind, Invocation, NotificationLevel, PickItem, PickPage, Plugin, RevisionComparison, RunConfigDraft,
    StatusItem, host, register_plugin,
};

#[derive(Default)]
struct WindowUi {
    seen: Vec<String>,
    run: Option<String>,
    open: bool,
    name: String,
    descending: bool,
}

fn show(text: impl Into<String>) -> Result<Option<String>, Error> {
    let text = text.into();
    host::set_status_item("answer", &StatusItem { text: text.clone(), tooltip: None, command: Some("drain".into()) });
    Ok(Some(text))
}

fn items() -> [PickItem; 3] {
    [PickItem::new("a", "Alpha").description("first"), PickItem::new("b", "Beta"), PickItem::new("c", "Gamma")]
}

impl Plugin for WindowUi {
    fn run_command(&mut self, id: &str, invocation: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
        match id {
            "about" | "secret" => show(format!("{id}: {}", arg.unwrap_or("nothing"))),
            "pick" => show(host::pick("Choose a letter", &items())?.unwrap_or_else(|| "none".into())),
            "pick-search" => {
                let mut failed = false;
                let keys = host::pick_search("Reviewers", &items()[..1], true, |text, cursor| {
                    if text == "fail" && !failed {
                        failed = true;
                        return Err(Error::Failed("Try again".into()));
                    }
                    let key = cursor.map_or_else(|| text.to_owned(), str::to_owned);
                    let next = cursor.is_none().then(|| format!("{text}-2"));
                    Ok(PickPage { items: vec![PickItem::new(&key, &format!("User {key}"))], next })
                })?;
                show(keys.map_or_else(|| "none".into(), |k| k.join("+")))
            }
            "pick-many" => {
                show(host::pick_many("Choose letters", &items())?.map_or_else(|| "none".into(), |k| k.join("+")))
            }
            "confirm" => show(if host::confirm("Deploy now?", "The site restarts.")? { "yes" } else { "no" }),
            "input" => show(host::input("Name", Some("draft"))?.unwrap_or_else(|| "none".into())),
            "ask-twice" => {
                let first = host::pick("First", &items())?.unwrap_or_default();
                let second = host::pick("Second", &items())?.unwrap_or_default();
                show(format!("{first}{second}"))
            }
            "subscribe" => {
                for kind in [
                    EventKind::FileOpened,
                    EventKind::FileSaved,
                    EventKind::ActionPerformed,
                    EventKind::CaretMoved,
                    EventKind::ProjectTreeExpanded,
                    EventKind::ProblemsChanged,
                ] {
                    host::subscribe(kind)?;
                }
                host::subscribe_paths("document-changed", &["**"])?;
                show("subscribed")
            }
            "reveal" => {
                host::reveal_view(arg.unwrap_or("numbers"))?;
                show("revealed")
            }
            "badge" => {
                let (view, badge) = arg.and_then(|a| a.split_once('=')).unwrap_or(("outline", "3"));
                host::set_view_badge(view, Some(badge).filter(|b| !b.is_empty()))?;
                show("badged")
            }
            "http-env" => {
                host::subscribe(EventKind::HttpEnvironmentChanged)?;
                let before = host::http_environment(None).unwrap_or_else(|| "none".into());
                if let Some(environment) = arg {
                    host::set_http_environment(None, Some(environment).filter(|e| !e.is_empty()))?;
                }
                show(before)
            }
            "look" => show(format!("{} {:?}", host::locale(), host::appearance())),
            "drain" => show(std::mem::take(&mut self.seen).join(" ")),
            "run" => {
                let id = host::start_run("marked", &[], false)?;
                self.run = Some(id);
                show("running")
            }
            "stop" => {
                host::stop_run(self.run.as_deref().unwrap_or_default())?;
                show("stopping")
            }
            "configure" => {
                let id = host::upsert_run_configuration(&RunConfigDraft {
                    id: arg.map(str::to_owned),
                    type_id: "deploy".into(),
                    name: if arg.is_some() { "Deploy twice" } else { "Deploy once" }.into(),
                    command: Some("sh".into()),
                    args: vec!["-c".into(), "true".into()],
                    ..Default::default()
                })?;
                show(id)
            }
            "terminal" => {
                let command = host::Command::new("sh").args(["-c", "echo plugin-shell; read line; exit 3"]);
                host::open_terminal_session("shell", "Plugin Shell", &command)?;
                show("terminal")
            }
            "content" => {
                host::open_content_tab(&ContentTab {
                    key: "notes".into(),
                    title: "Notes".into(),
                    file_name: Some("notes.md".into()),
                    content: "# Notes\n".into(),
                    actions: vec![ContentAction {
                        id: "save".into(),
                        label: "Save".into(),
                        save: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                })?;
                show("content")
            }
            "diff" => {
                let diff = ContentDiff { left: "before\n".into(), right: "after\n".into(), ..Default::default() };
                host::open_diff(&diff, Some("review.rs"))?;
                show("diff")
            }
            "clipboard" => show(host::read_clipboard()?.text.unwrap_or_else(|| "empty".into())),
            "execute" => {
                host::execute_command(arg.unwrap_or("toolwindow.bookmarks"), None)?;
                show("executed")
            }
            "task" => {
                let task = host::begin_task("Long work", true);
                task.report(1, Some(4), Some("Counting"));
                while !task.is_cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                show("cancelled")
            }
            "where" => {
                let v: serde_json::Value = serde_json::from_str(arg.unwrap_or_default()).unwrap_or_default();
                let of = |list: &str, keys: &[&str]| {
                    let words = keys.iter().map(|k| v[list][0][*k].to_string().replace('"', ""));
                    show(words.collect::<Vec<_>>().join(" "))
                };
                if v["sources"].is_array() {
                    of("sources", &["name", "driver", "readOnly"])
                } else if v["schemas"].is_array() {
                    of("schemas", &["schema", "kind"])
                } else if v["tables"].is_array() {
                    of("tables", &["schema", "table", "kind"])
                } else if v["columns"].is_array() {
                    of("columns", &["table", "column", "typeName", "primaryKey"])
                } else if v["text"].is_string() {
                    show(format!("{} {}", v["text"].as_str().unwrap_or_default(), v["argument"]).replace('"', ""))
                } else {
                    show(format!("{} {}", v["configId"], v["running"]).replace('"', ""))
                }
            }
            "save-passwords" => {
                for name in ["connection/db.one", "connection/db-two"] {
                    host::secret_set(name, "hunter2")?;
                }
                show("saved")
            }
            "open-link" => {
                let url = arg.unwrap_or_default();
                if url.ends_with("/other") {
                    return Ok(Some("unhandled".into()));
                }
                show(format!("link {url}"))
            }
            "commits" => {
                let subjects: Vec<_> = invocation.git_action_commits().into_iter().map(|c| c.subject).collect();
                show(subjects.join("+"))
            }
            "paths" => {
                let paths = invocation.selected_paths();
                show(
                    paths
                        .iter()
                        .map(|p| p.rsplit(['/', '\\']).next().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join("+"),
                )
            }
            "node" => {
                // Longer than a status bar item may be.
                host::notify(NotificationLevel::Info, "node", arg.unwrap_or_default());
                Ok(None)
            }
            "git" => {
                let git = invocation.git_action_context().ok_or(Error::NotFound("the Git context".into()))?;
                show(format!("{} {}", git.repositories.len(), git.branch.map_or("none".into(), |b| b.full_ref)))
            }
            "rules" => {
                host::set_console_rules(&[ConsoleRule {
                    pattern: "danger".into(),
                    foreground: Some("red".into()),
                    styles: vec!["bold".into()],
                    ignore_case: false,
                    background: None,
                    whole_line: false,
                    enabled: true,
                }])?;
                host::set_console_links(&[ConsoleLinkRule {
                    pattern: r"T-\d+".into(),
                    command: "where".into(),
                    argument: Some("ticket".into()),
                    ignore_case: false,
                    tooltip: None,
                    foreground: None,
                    styles: Vec::new(),
                    enabled: true,
                }])?;
                show("coloured")
            }
            "compare" => {
                let words: Vec<String> = arg.unwrap_or_default().split('|').map(str::to_owned).collect();
                let [repository, left, right] =
                    <[String; 3]>::try_from(words).map_err(|_| Error::Invalid("arg".into()))?;
                host::open_revision_comparison(&RevisionComparison {
                    repository,
                    left,
                    right,
                    left_label: None,
                    right_label: None,
                })?;
                show("compared")
            }
            _ => Err(Error::NotFound(id.into())),
        }
    }

    fn handle_events(&mut self, events: &[Event], _: &Invocation) {
        for event in events {
            let name = |p: &str| p.rsplit(['/', '\\']).next().unwrap_or(p).to_owned();
            match event {
                Event::FileOpened(p) => self.seen.push(format!("opened:{}", name(p))),
                Event::FileSaved(p) => self.seen.push(format!("saved:{}", name(p))),
                Event::ActionPerformed(a) => self.seen.push(format!("action:{}", a.action)),
                Event::DocumentChanged(c) => self.seen.push(format!("changed:{}", name(&c.path))),
                Event::Other { kind, data } if kind == "content-tab-action" => {
                    let Ok(action) = serde_json::from_str::<ContentTabAction>(data) else { continue };
                    let reply = ContentTabReply {
                        saved: Some(true),
                        status: Some(format!("Saved {} bytes", action.content.len())),
                        ..Default::default()
                    };
                    let _ = host::reply_content_tab(&action.request_id, &reply);
                }
                Event::Other { kind, data } if kind == "caret-moved" => {
                    let caret: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
                    let settled = if caret["settled"] == true { "settled" } else { "caret" };
                    self.seen.push(format!("{settled}:{}:{}", caret["line"], caret["col"]));
                }
                Event::Other { kind, .. } => self.seen.push(kind.clone()),
                _ => {}
            }
        }
    }
}

impl Views for WindowUi {
    fn render(&mut self, view: &str, viewport: Option<Viewport>, ctx: &Invocation) -> Result<View, Error> {
        Ok(match view {
            "outline" => {
                let mut group = TreeItem::new("group:1", "Group");
                group.expandable = true;
                group.expanded = self.open;
                let mut items = vec![group];
                if self.open {
                    let mut leaf = TreeItem::new("leaf:1", "Leaf");
                    leaf.parent = Some("group:1".into());
                    items.push(leaf);
                }
                items.push(TreeItem::new("leaf:2", "Other"));
                View::new(Body::Tree(items)).button(Button::new("reset", "Reset").icon("refresh")).status("2 items")
            }
            "form" => View::new(Body::Form(vec![
                Field::new("name", "Name", FieldValue::Text(self.name.clone())),
                Field::new("on", "Enabled", FieldValue::Checkbox(self.open)),
            ])),
            "numbers" => {
                let rows = Viewport::range(viewport, 1000, 20);
                let table = Table {
                    columns: vec!["Number".into(), "Square".into()],
                    total_rows: 1000,
                    first_row: rows.start,
                    rows: rows.map(|n| vec![n.to_string(), (n * n).to_string()]).collect(),
                    editable: true,
                };
                View::new(Body::sortable_table(&table, Some(TableSort { column: 0, descending: self.descending })))
            }
            _ => View::message(&ctx.editor().map_or_else(|| "no editor".into(), |e| e.path().to_owned())),
        })
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        match &event {
            ViewEvent::Expand(_) => self.open = true,
            ViewEvent::Collapse(_) => self.open = false,
            ViewEvent::Button(id) if id == "reset" => self.open = false,
            ViewEvent::Field(key, value) if key == "name" => self.name = value.clone(),
            ViewEvent::Field(_, value) => self.open = value == "true",
            _ => {}
        }
        if let Some(sort) = event.sort() {
            self.descending = sort.descending;
        }
        host::refresh_view(view);
        show(format!("{view} {event:?}")).map(drop)
    }
}

register_plugin!(WindowUi, views);
