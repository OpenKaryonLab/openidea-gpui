//! Open an existing local DuckDB file with an explicitly chosen driver.
use super::*;
use ide_core::{IdeError, IdeResult};
use ide_db::DbJdbcDriver;

const CLASS: &str = "org.duckdb.DuckDBDriver";

fn source(path: &Path, driver: String, sources: &[DataSource]) -> IdeResult<DataSource> {
    let file = path
        .to_str()
        .filter(|s| path.is_absolute() && !s.contains([';', '?', '#']) && !s.chars().any(char::is_control))
        .ok_or_else(|| IdeError::invalid("Choose a local database path without JDBC options"))?;
    let name = path.file_name().ok_or_else(|| IdeError::invalid("Choose a DuckDB file"))?.to_string_lossy().to_string();
    let id = (1..).map(|i| format!("duckdb-{i}")).find(|id| !sources.iter().any(|s| &s.id == id)).unwrap();
    Ok(DataSource {
        id,
        name,
        driver: DbDriver::Jdbc,
        vendor: "duckdb".into(),
        jdbc_driver: driver,
        url: format!("jdbc:duckdb:{file}"),
        file: Some(path.into()),
        read_only: true,
        ..Default::default()
    })
}

fn choose(prompt: &str, cx: &mut App) -> impl Future<Output = Option<PathBuf>> + use<> {
    let asked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    async move { asked.await.ok()?.ok()??.into_iter().next() }
}

impl DatabasePanel {
    pub(super) fn ask_duckdb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.host.remote_link().is_some() {
            self.error = Some("Open a local project to attach a DuckDB file".into());
            cx.notify();
            return;
        }
        let generation = self.generation;
        let db = choose("Open DuckDB file (read-only)", cx);
        cx.spawn_in(window,async move |this,cx| {
            let Some(path)=db.await else {return};
            let Ok(jar) = this.update(cx,|_,cx|choose("Select a trusted DuckDB JDBC driver JAR (Java 17+)",cx)) else {return};
            let Some(jar) = jar.await else {return};
            this.update_in(cx,|this,window,cx| {
                if this.generation!=generation {return;}
                let panel = cx.entity();
                let prompt = Prompt {
                    title:"Open DuckDB".into(),
                    body:format!("Open {} read-only?\n\nThe JDBC driver will run code on this computer. Only continue if you trust this file:\n{}",path.display(), jar.display()),
                    input:None,
                    choices:vec![Choice::cancel(),Choice::new("Trust driver and open",move |_,_,cx|{
                        panel.update(cx,|this,cx|if this.generation==generation {this.open_duckdb(path,jar,cx)});
                    })]
                };
                this.overlay.clone().update(cx,|o,cx| o.ask(prompt,window,cx));
            }).ok();
        }).detach();
    }

    fn open_duckdb(&mut self, path: PathBuf, jar: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !path.is_file() || !jar.is_absolute() || !jar.is_file() {
                return Err(IdeError::invalid("Choose an existing database and driver file"));
            }
            let jars = vec![jar.into_os_string().into_string().map_err(|_| IdeError::invalid("Invalid driver path"))?];
            let classes = ops::db::db_jdbc_driver_classes(&host, &w, jars.clone()).await?;
            if !classes.iter().any(|s| s == CLASS) {
                return Err(IdeError::invalid("The JAR has no DuckDB JDBC driver"));
            }
            let drivers = ops::db::db_jdbc_drivers(&host, &w)?;
            let id = if let Some(d) = drivers
                .iter()
                .find(|d| d.class_name == CLASS && d.jars == jars && d.vendor.as_deref() == Some("duckdb"))
            {
                d.id.clone()
            } else {
                let id =
                    (1..).map(|i| format!("duckdb-local-{i}")).find(|id| !drivers.iter().any(|d| &d.id == id)).unwrap();
                ops::db::db_save_jdbc_driver(
                    &host,
                    &w,
                    DbJdbcDriver {
                        id: id.clone(),
                        name: "DuckDB".into(),
                        vendor: Some("duckdb".into()),
                        jars,
                        class_name: CLASS.into(),
                        url_template: "jdbc:duckdb:".into(),
                    },
                )?;
                id
            };
            let mut sources = ops::db::db_sources(&host, &w)?;
            let source = source(&path, id, &sources)?;
            ops::db::db_approve_jdbc_source(&host, &w, source.clone())?;
            ops::db::db_test(&host, &w, source.clone(), None, None).await?;
            if ops::db::db_sources(&host, &w)? != sources {
                return Err(IdeError::invalid("Data sources changed. Please try again."));
            }
            sources.push(source.clone());
            ops::db::db_save_sources(&host, &w, sources.clone()).await?;
            Ok((sources, source))
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((sources, source)) => {
                        this.listing += 1;
                        this.sources = sources;
                        this.selected = Some(Node::Source(source.id.clone()));
                        this.toggle(Node::Source(source.id), cx);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[core::prelude::v1::test]
    fn duckdb_is_read_only_and_never_takes_options_from_the_filename() {
        let dir = std::env::temp_dir();
        let db = source(&dir.join("my data.duckdb"), "driver".into(), &[]).unwrap();
        assert!(db.read_only && db.url.starts_with("jdbc:duckdb:"));
        assert_eq!(db.vendor, "duckdb");
        assert!(source(&dir.join("file;mode=rw"), "driver".into(), &[]).is_err());
    }
}
