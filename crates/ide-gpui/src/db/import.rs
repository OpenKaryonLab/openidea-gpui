//! Offers the data sources of a project's `.idea/dataSources.xml` that the project does not have yet. Passwords stay
//! in the other IDE's credential store, so they are not part of it.

use super::*;
use ide_core::IpcPath;
use ide_db::source::{DbSslMode, parse_url};
use quick_xml::events::{BytesStart, Event};

/// Per project root: the ids of the sources the user does not want.
const IGNORED_KEY: &str = "db-idea-ignored";

#[derive(Debug, Default, PartialEq)]
struct Entry {
    uuid: String,
    name: String,
    url: String,
    user: String,
    remarks: String,
    working_dir: String,
    read_only: bool,
}

fn attribute(e: &BytesStart, name: &str) -> String {
    let found = e.attributes().flatten().find(|a| a.key.as_ref() == name);
    let raw = found.map(|a| a.value.into_owned()).unwrap_or_default();
    quick_xml::escape::unescape(&raw).map(|v| v.trim().to_owned()).unwrap_or_default()
}

/// The `<data-source>` entries of `xml`; a broken file has none.
fn entries(xml: &str) -> Vec<Entry> {
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut out: Vec<Entry> = Vec::new();
    // The elements the reader is in, below the data source.
    let mut path: Vec<String> = Vec::new();
    let mut inside = false;
    let mut text = String::new();
    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(_) => return Vec::new(),
        };
        let (start, empty) = match &event {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            _ => (None, false),
        };
        if let Some(e) = start {
            let tag = e.name().as_ref().to_owned();
            text.clear();
            if tag == "data-source" && !inside {
                out.push(Entry {
                    uuid: attribute(e, "uuid").to_lowercase(),
                    name: attribute(e, "name"),
                    ..Entry::default()
                });
                inside = !empty;
                continue;
            }
            if let (true, Some(entry)) = (inside, out.last_mut()) {
                let in_properties = path.last().is_some_and(|p| p == "properties");
                if tag == "property" && in_properties && attribute(e, "name") == "user" && entry.user.is_empty() {
                    entry.user = attribute(e, "value");
                }
                if !empty {
                    path.push(tag);
                }
            }
            continue;
        }
        match event {
            Event::Eof => return if inside { Vec::new() } else { out },
            Event::Text(t) => text.push_str(&t),
            Event::CData(t) => text.push_str(&t),
            Event::GeneralRef(r) => {
                let name = format!("&{};", &*r);
                text.push_str(&quick_xml::escape::unescape(&name).unwrap_or_default());
            }
            Event::End(_) if inside => {
                let Some(tag) = path.pop() else {
                    inside = false;
                    continue;
                };
                if let (true, Some(entry)) = (path.is_empty(), out.last_mut()) {
                    let value = std::mem::take(&mut text).trim().to_owned();
                    match tag.as_str() {
                        "jdbc-url" => entry.url = value,
                        "user-name" if !value.is_empty() => entry.user = value,
                        "remarks" => entry.remarks = value,
                        "working-dir" => entry.working_dir = value,
                        "read-only" => entry.read_only = value == "true",
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// `text` with the IDE's path variables filled in; `None` when one is left.
fn expand(text: &str, root: &Path) -> Option<String> {
    let home = dirs_home();
    let out = text.replace("$PROJECT_DIR$", &root.to_string_lossy()).replace("$USER_HOME$", &home.to_string_lossy());
    let mut parts = out.split('$');
    parts.next();
    let variable =
        |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    // A `$NAME$` is text between two dollars.
    let known = !(out.matches('$').count() >= 2 && parts.any(variable));
    known.then_some(out)
}

/// The data source an entry stands for; `None` for a database this app has no driver for.
fn source_of(entry: &Entry, root: &Path) -> Option<DataSource> {
    if entry.uuid.is_empty() || entry.name.is_empty() {
        return None;
    }
    let url = parse_url(&expand(&entry.url, root)?).ok()?;
    let driver = url.driver?;
    let mut source = DataSource {
        id: format!("jetbrains-{}", entry.uuid),
        name: entry.name.clone(),
        driver,
        comment: entry.remarks.clone(),
        read_only: entry.read_only,
        ..DataSource::default()
    };
    match driver {
        DbDriver::Sqlite => {
            let raw = url.file?;
            let file = PathBuf::from(raw.strip_prefix("file:").unwrap_or(&raw));
            let file = if file.is_absolute() {
                file
            } else {
                let dir = PathBuf::from(expand(&entry.working_dir, root)?);
                if dir.is_absolute() { dir.join(file) } else { return None }
            };
            if file.file_name().is_none_or(|n| n == ":memory:") {
                return None;
            }
            source.file = Some(IpcPath(file));
        }
        DbDriver::Postgres | DbDriver::Mysql | DbDriver::SqlServer => {
            if url.host.is_empty() {
                return None;
            }
            source.host = url.host;
            source.port = url.port;
            source.database = url.database;
            source.user = if entry.user.is_empty() { url.user } else { entry.user.clone() };
            if let Some((_, mode)) = url.params.iter().find(|(k, _)| k.eq_ignore_ascii_case("sslmode")) {
                source.ssl = match mode.to_ascii_lowercase().as_str() {
                    "disable" | "disabled" => DbSslMode::Disable,
                    "require" | "required" => DbSslMode::Require,
                    "verify-ca" | "verify_ca" => DbSslMode::VerifyCa,
                    "verify-full" | "verify_identity" => DbSslMode::VerifyFull,
                    _ => source.ssl,
                };
            }
        }
        _ => return None,
    }
    Some(source)
}

/// The sources of the two files; user names come from the local one, which is not shared with the project.
fn parse(xml: &str, local: &str, root: &Path) -> Vec<DataSource> {
    let users: HashMap<String, String> =
        entries(local).into_iter().filter(|e| !e.user.is_empty()).map(|e| (e.uuid, e.user)).collect();
    entries(xml)
        .into_iter()
        .filter_map(|mut entry| {
            if let Some(user) = users.get(&entry.uuid) {
                entry.user = user.clone();
            }
            source_of(&entry, root)
        })
        .collect()
}

type Ignored = HashMap<String, Vec<String>>;

impl DatabasePanel {
    /// Explicit project review re-reads XML and includes offers previously dismissed at startup.
    pub(crate) async fn idea_candidates(
        host: &ide_host::Host,
        window: &str,
        root: &Path,
    ) -> ide_core::IdeResult<Option<Vec<DataSource>>> {
        if host.remote_link().is_some() {
            return Ok(None);
        }
        let root = root.to_owned();
        let mut known: HashSet<String> = ops::db::db_sources(host, window)?.into_iter().map(|s| s.id).collect();
        host.blocking(move || {
            let dir = root.join(".idea");
            let Ok(xml) = std::fs::read_to_string(dir.join("dataSources.xml")) else { return Ok(None) };
            let local = std::fs::read_to_string(dir.join("dataSources.local.xml")).unwrap_or_default();
            let mut found = parse(&xml, &local, &root);
            found.retain(|s| known.insert(s.id.clone()));
            Ok(Some(found))
        })
        .await
    }

    /// Reads `.idea/dataSources.xml` of a trusted project and offers the sources the project does not have.
    pub fn offer_idea_sources(&mut self, cx: &mut Context<Self>) {
        let data = self.backend.dirs.data.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let root = host.project(&w)?.root.clone();
            let mut found = Self::idea_candidates(&host, &w, &root).await?.unwrap_or_default();
            let ignored: Ignored = crate::session::ui_load(&data, IGNORED_KEY).unwrap_or_default();
            let ignored = ignored.get(&root.to_string_lossy().into_owned()).cloned().unwrap_or_default();
            found.retain(|s| !ignored.contains(&s.id));
            Ok((root, found))
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            // A restricted project, or none: nothing to offer.
            let Ok((root, found)) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.generation == generation && !found.is_empty() {
                    this.offer(root, found, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn offer(&mut self, root: PathBuf, found: Vec<DataSource>, cx: &mut Context<Self>) {
        self.offered.clone_from(&found);
        cx.notify();
        let names = found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ");
        let text = locale::message(
            ".idea/dataSources.xml lists data sources this project doesn't have: {names}",
            "names",
            &names,
        );
        let ids: Vec<String> = found.iter().map(|s| s.id.clone()).collect();
        let (panel, data, generation) = (cx.weak_entity(), self.backend.dirs.data.clone(), self.generation);
        let import = move |_: &mut Window, cx: &mut App| {
            panel
                .update(cx, |this, cx| {
                    if this.generation == generation {
                        this.import(found.clone(), cx)
                    }
                })
                .ok();
        };
        let clear = cx.weak_entity();
        let ignore = move |_: &mut Window, cx: &mut App| {
            clear
                .update(cx, |this, cx| {
                    if this.generation == generation {
                        this.offered.clear();
                        cx.notify()
                    }
                })
                .ok();
            let mut all: Ignored = crate::session::ui_load(&data, IGNORED_KEY).unwrap_or_default();
            all.entry(root.to_string_lossy().into_owned()).or_default().extend(ids.clone());
            crate::session::ui_store(&data, IGNORED_KEY, &all);
        };
        self.overlay.clone().update(cx, |o, cx| {
            o.offer(Level::Info, text, vec![("Import", Rc::new(import) as _), ("Ignore", Rc::new(ignore) as _)], cx)
        });
    }

    pub(crate) fn pick_sources(
        &mut self,
        chooser: &Entity<crate::chooser::Chooser>,
        sources: Vec<DataSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::chooser::{Item, Picked};
        let generation = self.generation;
        let items = sources.iter().map(|s| Item::new(s.name.clone()).detail(format!("{:?}", s.driver))).collect();
        let weak = cx.weak_entity();
        chooser.update(cx, |c, cx| {
            c.show(
                "Import Data Sources",
                "Tab to select, Enter to import",
                items,
                false,
                move |picked, _, cx| {
                    if let Picked::Many(indices) = picked
                        && !indices.is_empty()
                    {
                        weak.update(cx, |this, cx| {
                            if this.generation == generation {
                                this.import(indices.into_iter().map(|i| sources[i].clone()).collect(), cx);
                            }
                        })
                        .ok();
                    }
                },
                window,
                cx,
            );
            c.set_multiple(true, cx);
        });
    }

    fn import(&mut self, found: Vec<DataSource>, cx: &mut Context<Self>) {
        let imported: HashSet<_> = found.iter().map(|s| s.id.clone()).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut sources = ops::db::db_sources(&host, &w)?;
            let known: HashSet<String> = sources.iter().map(|s| s.id.clone()).collect();
            sources.extend(found.into_iter().filter(|s| !known.contains(&s.id)));
            ops::db::db_save_sources(&host, &w, sources).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.generation != generation => {}
                Ok(()) => {
                    this.offered.retain(|s| !imported.contains(&s.id));
                    cx.notify();
                    this.load(cx)
                }
                Err(e) => this.overlay.clone().update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project version="4">
  <component name="DataSourceManagerImpl" format="xml" multifile-model="true">
    <data-source source="LOCAL" name="shop &amp; co" uuid="AB-1">
      <driver-ref>postgresql</driver-ref>
      <remarks>Orders</remarks>
      <jdbc-url>jdbc:postgresql://db.local:5433/shop?sslmode=require&amp;x=1</jdbc-url>
      <working-dir>$ProjectFileDir$</working-dir>
    </data-source>
    <data-source source="LOCAL" name="app.db" read-only="true" uuid="2">
      <jdbc-url>jdbc:sqlite:$PROJECT_DIR$/data/app.db</jdbc-url>
    </data-source>
    <data-source source="LOCAL" name="old" uuid="3"><jdbc-url>jdbc:db2://h/x</jdbc-url></data-source>
    <data-source source="LOCAL" name="no url" uuid="4"/>
  </component>
</project>"#;

    #[test]
    fn data_sources_come_with_their_user_and_resolved_paths() {
        let local = r#"<project><component name="dataSourceStorageLocal">
            <data-source name="shop" uuid="ab-1"><user-name>ann</user-name></data-source></component></project>"#;
        let root = Path::new(if cfg!(windows) { r"C:\work\p" } else { "/work/p" });
        let found = parse(XML, local, root);
        assert_eq!(found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["jetbrains-ab-1", "jetbrains-2"]);
        let pg = &found[0];
        assert_eq!((pg.name.as_str(), pg.host.as_str(), pg.port), ("shop & co", "db.local", Some(5433)));
        assert_eq!((pg.database.as_str(), pg.user.as_str(), pg.ssl), ("shop", "ann", DbSslMode::Require));
        assert_eq!(pg.comment, "Orders");
        assert_eq!(found[1].file.as_ref().unwrap().0, root.join("data/app.db"));
        assert!(parse("<project><data-source", "", Path::new("/")).is_empty());
    }

    #[test]
    fn unknown_path_variables_are_left_out() {
        assert_eq!(expand("$PROJECT_DIR$/a", Path::new("/p")).as_deref(), Some("/p/a"));
        assert_eq!(expand("$OTHER$/a", Path::new("/p")), None);
        assert_eq!(expand("/a$b", Path::new("/p")).as_deref(), Some("/a$b"));
    }
}
