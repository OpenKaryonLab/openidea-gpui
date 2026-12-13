//! The Database tool window against a real SQLite file: connect, query, a SQL error, a cell edit, CSV export.

mod common;

use common::rig_with;
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use ide_gpui::db::{Console, DatabasePanel, TableView};
use ide_gpui::workspace::ToolId;

fn click(rig: &mut common::Rig, selector: &'static str, count: usize) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    for click_count in 1..=count {
        rig.cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        rig.cx.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    rig.cx.run_until_parked();
}

fn on_screen(rig: &mut common::Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn run(rig: &mut common::Rig, console: &Entity<Console>, sql: &str) {
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text(sql, window, cx)));
    click(rig, "db-console-run", 1);
    let c = console.clone();
    rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
}

#[gpui_kit::test]
fn a_sqlite_file_connects_runs_queries_keeps_errors_in_the_console_edits_cells_and_exports_csv(
    cx: &mut TestAppContext,
) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());

    // Add › SQLite asks for the file, saves the data source and connects.
    click(&mut rig, "db-add-sqlite", 1);
    let file = rig.project().join("app.db");
    let chosen = file.clone();
    rig.cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    let p = panel.clone();
    rig.until("the connection", |cx| p.read_with(cx, |p, _| !p.connected.is_empty()));
    let source = panel.read_with(&rig.cx, |p, _| p.sources[0].clone());
    assert_eq!(source.name, "app.db");

    // The console runs statements against the file.
    click(&mut rig, "db-console", 1);
    let key = ide_gpui::db::console_key(&source.id);
    let console: Entity<Console> = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key))
        .expect("the console tab")
        .downcast()
        .unwrap();
    run(&mut rig, &console, "create table people(id integer primary key, name text)");
    run(&mut rig, &console, "insert into people(name) values ('Ann'), ('Bob, Jr.')");
    run(&mut rig, &console, "select id, name from people order by id");
    let rows = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows.clone()));
    assert_eq!(
        rows,
        Some(vec![vec![Some("1".into()), Some("Ann".into())], vec![Some("2".into()), Some("Bob, Jr.".into())]])
    );
    assert!(on_screen(&mut rig, "db-cell-1-1"), "the results grid shows the rows");

    // A SQL error stays in the console; the connection stays and the next query works.
    run(&mut rig, &console, "select * from missing_table");
    let error = console.read_with(&rig.cx, |c, _| c.outcomes.first().and_then(|o| o.error.clone()));
    assert!(error.as_deref().is_some_and(|e| e.contains("missing_table")), "{error:?}");
    assert!(panel.read_with(&rig.cx, |p, _| p.connected.contains(&source.id)));
    run(&mut rig, &console, "select count(*) as n from people");
    let n = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows[0][0].clone()));
    assert_eq!(n, Some(Some("2".into())));

    // Export writes the result as CSV.
    run(&mut rig, &console, "select id, name from people order by id");
    click(&mut rig, "db-console-export", 1);
    let csv = rig.dir.path().join("people.csv");
    let target = csv.clone();
    rig.cx.simulate_new_path_selection(move |_| Some(target));
    rig.until("the export", |_| csv.exists());
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), "id,name\n1,Ann\n2,\"Bob, Jr.\"\n");

    // Refresh shows the new table; a double-click opens it and a cell is edited in place.
    click(&mut rig, "db-refresh", 1);
    let p = panel.clone();
    rig.until("the sources", |cx| p.read_with(cx, |p, _| !p.sources.is_empty()));
    panel.update(&mut rig.cx, |p, cx| p.toggle(ide_gpui::db::Node::Source(source.id.clone()), cx));
    let (p, id) = (panel.clone(), source.id.clone());
    rig.until("the tables", |cx| p.read_with(cx, |p, _| p.tables(&id, "main").is_some_and(|t| !t.is_empty())));
    click(&mut rig, "db-node-app.db/main/people", 2);
    let key = ide_gpui::db::table_key(&source.id, "main", "people");
    let table: Entity<TableView> =
        rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key)).expect("the table tab").downcast().unwrap();
    let t = table.clone();
    rig.until("the rows", |cx| t.read_with(cx, |t, _| t.page.is_some()));
    click(&mut rig, "db-cell-0-1", 2);
    assert!(on_screen(&mut rig, "db-cell-editor"));
    // Select All; on macOS ctrl-a moves to the line start.
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input("Anna");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(table.read_with(&rig.cx, |t, _| t.error.is_none()));
    let mut seen = None;
    // The table tab is in front now, so the console runs its statement without its button.
    for _ in 0..200 {
        rig.cx.update(|window, cx| {
            console.update(cx, |c, cx| {
                c.set_text("select name from people where id = 1", window, cx);
                c.execute(cx);
            })
        });
        let c = console.clone();
        rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
        seen = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows[0][0].clone()));
        if seen == Some(Some("Anna".into())) {
            break;
        }
    }
    assert_eq!(seen, Some(Some("Anna".into())), "the edit reached the file");
}

fn console_on(rig: &mut common::Rig, panel: &Entity<DatabasePanel>) -> Entity<Console> {
    let file = rig.project().join("app.db");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(file, cx)));
    let p = panel.clone();
    rig.until("the connection", |cx| p.read_with(cx, |p, _| !p.connected.is_empty()));
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    click(rig, "db-console", 1);
    rig.ws
        .read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&ide_gpui::db::console_key(&id)))
        .expect("the console tab")
        .downcast()
        .unwrap()
}

#[gpui_kit::test]
fn a_selection_of_only_whitespace_runs_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    run(&mut rig, &console, "create table people(id integer primary key)");
    run(&mut rig, &console, "insert into people values (1), (2)");
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text("select 1; delete from people", window, cx);
            c.focus_editor(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("home");
    for _ in 0..9 {
        rig.cx.simulate_keystrokes("right");
    }
    rig.cx.simulate_keystrokes("shift-right");
    let before = console.read_with(&rig.cx, |c, _| c.result().cloned());
    click(&mut rig, "db-console-run", 1);
    let c = console.clone();
    rig.until("the click", |cx| c.read_with(cx, |c, _| !c.running));
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().cloned()), before, "nothing ran");
    run(&mut rig, &console, "select count(*) as n from people");
    let n = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows[0][0].clone()));
    assert_eq!(n, Some(Some("2".into())), "the rows are still there");
}

#[gpui_kit::test]
fn adding_a_source_keeps_the_sources_the_project_has_now(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.db", b""), ("b.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let stale = ide_gpui::db::sqlite_source(&rig.project().join("a.db"), &[]);
    panel.update(&mut rig.cx, |p, _| p.sources = vec![stale.clone()]);
    let current = ide_gpui::db::sqlite_source(&rig.project().join("b.db"), &[]);
    futures::executor::block_on(ide_host::ops::db::db_save_sources(&backend.host, &backend.window, vec![current]))
        .unwrap();
    let added = rig.project().join("c.db");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(added, cx)));
    let (host, window) = (backend.host.clone(), backend.window.clone());
    rig.until("the save", |_| {
        ide_host::ops::db::db_sources(&host, &window).is_ok_and(|s| s.iter().any(|s| s.name == "c.db"))
    });
    let names: Vec<_> = ide_host::ops::db::db_sources(&host, &window).unwrap().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["b.db", "c.db"]);
}

#[gpui_kit::test]
fn a_project_change_clears_the_sources_and_closes_the_consoles(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b""), ("sub/x.txt", b"x")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let _console = console_on(&mut rig, &panel);
    assert!(!panel.read_with(&rig.cx, |p, _| p.sources.is_empty()));
    let sub = rig.project().join("sub");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.load_project(sub, None, window, cx)));
    let w = ws.clone();
    rig.until("the new project", |cx| w.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("sub"))));
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.sources.is_empty() && p.connected.is_empty()));
    let keys = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra_keys());
    assert!(keys.iter().all(|k| !k.starts_with("db-")), "{keys:?}");
}

#[gpui_kit::test]
fn a_delete_without_where_waits_for_a_confirmation(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    run(&mut rig, &console, "create table people(id integer primary key)");
    run(&mut rig, &console, "insert into people values (1), (2)");
    run(&mut rig, &console, "delete from people");
    let warning = console.read_with(&rig.cx, |c, _| c.unsafe_warning().map(str::to_owned));
    assert!(warning.as_deref().is_some_and(|w| w.contains("without 'where'")), "{warning:?}");
    assert!(on_screen(&mut rig, "db-console-unsafe"));
    rig.cx.update(|_, cx| console.update(cx, |c, cx| c.cancel_unsafe(cx)));
    run(&mut rig, &console, "select count(*) as n from people");
    let n = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows[0][0].clone()));
    assert_eq!(n, Some(Some("2".into())), "nothing was deleted");

    run(&mut rig, &console, "delete from people");
    rig.cx.update(|_, cx| console.update(cx, |c, cx| c.confirm_unsafe(cx)));
    let c = console.clone();
    rig.until("the delete", |cx| c.read_with(cx, |c, _| !c.running));
    run(&mut rig, &console, "select count(*) as n from people");
    let n = console.read_with(&rig.cx, |c, _| c.result().map(|r| r.rows[0][0].clone()));
    assert_eq!(n, Some(Some("0".into())), "the confirmed delete ran");
}

#[gpui_kit::test]
fn export_writes_a_long_value_whole_not_the_prefix_the_grid_shows(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    let long = "x".repeat(3000);
    run(&mut rig, &console, "create table notes(id integer primary key, body text)");
    run(&mut rig, &console, &format!("insert into notes values (1, 'short'), (2, '{long}')"));
    run(&mut rig, &console, "select id, body from notes order by id");
    let shown = console.read_with(&rig.cx, |c, _| c.result().cloned()).expect("a result");
    assert!(!shown.truncated.is_empty(), "the grid shows the long value cut short");
    let statement = console.read_with(&rig.cx, |c, _| c.result_statement().cloned()).expect("its statement");
    let done = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = done.clone();
    rig.cx.update(|_, cx| {
        let task = console.read(cx).complete_rows(shown, statement, cx);
        cx.spawn(async move |_| *slot.lock().unwrap() = Some(task.await)).detach();
    });
    rig.until("the rows read again", |_| done.lock().unwrap().is_some());
    let whole = done.lock().unwrap().take().unwrap().expect("rows read again");
    assert!(whole.truncated.is_empty());
    assert_eq!(whole.rows[1][1].as_deref(), Some(long.as_str()));
    let csv = ide_gpui::db::to_csv(&["id".into(), "body".into()], &whole.rows);
    assert!(csv.contains(&long), "the exported row carries the whole value");
}

#[gpui_kit::test]
fn opening_another_project_asks_before_a_console_with_sql_closes(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text("select 1", window, cx)));
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("project"))));
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.consoles_with_sql(cx)), 1, "the console stays");

    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Open Project", window, cx)));
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
}

#[gpui_kit::test]
fn sources_read_for_the_previous_project_do_not_land_in_the_next(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let file = rig.project().join("app.db");
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.add_sqlite(file, cx);
            p.reset(cx);
        })
    });
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let saved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    while !saved.load(std::sync::atomic::Ordering::SeqCst) {
        let (flag, task) = (
            saved.clone(),
            rig.cx.update(|_, cx| backend.call(cx, |host, w| async move { ide_host::ops::db::db_sources(&host, &w) })),
        );
        rig.cx.update(|_, cx| {
            cx.spawn(async move |_| {
                flag.store(task.await.is_ok_and(|s| !s.is_empty()), std::sync::atomic::Ordering::SeqCst)
            })
            .detach()
        });
        rig.until("the source list", |_| true);
        for _ in 0..20 {
            rig.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(panel.read_with(&rig.cx, |p, _| p.sources.is_empty() && p.connected.is_empty()));
}

#[gpui_kit::test]
fn csv_edits_and_column_drags_use_the_same_undo_history_as_text(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("data.csv", b"a,b\n1,2\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("data.csv");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the CSV tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    click(&mut rig, "delimited-Data", 1);
    click(&mut rig, "data-cell-1-1", 2);
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        let area = overlay.read(cx).area().unwrap().clone();
        area.update(cx, |s, cx| s.set_value("two,too".to_owned(), window, cx));
        overlay.update(cx, |o, cx| o.choose("Apply", window, cx));
    });
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "a,b\n1,\"two,too\"\n");
    let from = rig.cx.debug_bounds("data-column-0").unwrap().center();
    let to = rig.cx.debug_bounds("data-column-1").unwrap().center();
    rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_move(
        gpui_kit::point(from.x + gpui_kit::px(12.), from.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    rig.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    click(&mut rig, "delimited-Text", 1);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "b,a\n\"two,too\",1\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "a,b\n1,\"two,too\"\n");
    click(&mut rig, "delimited-Data", 1);
    assert!(on_screen(&mut rig, "data-cell-1-1"));
}

#[gpui_kit::test]
fn related_rows_restore_selection_and_diagram_nodes_open_data(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    for sql in [
        "create table parent(region text, id integer, primary key(region,id))",
        "create table child(zone text, code integer, foreign key(zone,code) references parent(region,id))",
        "insert into parent values ('O''Brien',1),('O''Brien',2)",
        "insert into child values ('O''Brien',2),('O''Brien',2)",
    ] {
        run(&mut rig, &console, sql);
    }
    let source = panel.read_with(&rig.cx, |p, _| p.sources[0].clone());
    let key = ide_gpui::db::table_key(&source.id, "main", "child");
    rig.cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            w.open_db_table(source, "main".into(), "child".into(), window, cx);
        })
    });
    let table: Entity<TableView> =
        ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key)).unwrap().downcast().unwrap();
    let ready = |rig: &mut common::Rig| {
        rig.until("foreign key metadata", |cx| {
            table.read_with(cx, |t, _| !t.loading) && cx.debug_bounds("db-diagram").is_some()
        });
        rig.cx.run_until_parked();
    };
    ready(&mut rig);
    click(&mut rig, "db-cell-1-1", 1);
    click(&mut rig, "db-link-0-0", 1);
    ready(&mut rig);
    assert_eq!(table.read_with(&rig.cx, |t, _| t.page.as_ref().unwrap().result.rows.len()), 1);
    click(&mut rig, "db-cell-0-0", 1);
    click(&mut rig, "db-link-0-1", 1);
    ready(&mut rig);
    assert_eq!(table.read_with(&rig.cx, |t, _| t.page.as_ref().unwrap().result.rows.len()), 2);
    click(&mut rig, "related-back", 1);
    click(&mut rig, "related-back", 1);
    assert_eq!(table.read_with(&rig.cx, |t, cx| t.grid().read(cx).selected), Some((1, 1)));
    click(&mut rig, "db-diagram", 1);
    assert!(on_screen(&mut rig, "db-diagram-node-0"));
    click(&mut rig, "db-diagram-node-1", 1);
    ready(&mut rig);
    assert_eq!(table.read_with(&rig.cx, |t, _| t.page.as_ref().unwrap().result.columns[0].name.clone()), "region");
}

fn open_table(rig: &mut common::Rig, panel: &Entity<DatabasePanel>, id: &str, table: &str) -> Entity<TableView> {
    click(rig, "db-refresh", 1);
    let p = panel.clone();
    rig.until("the sources", |cx| p.read_with(cx, |p, _| !p.sources.is_empty()));
    panel.update(&mut rig.cx, |p, cx| p.toggle(ide_gpui::db::Node::Source(id.to_owned()), cx));
    let (p, i, t) = (panel.clone(), id.to_owned(), table.to_owned());
    rig.until("the tables", |cx| p.read_with(cx, |p, _| p.tables(&i, "main").is_some_and(|ts| ts.contains(&t))));
    let node: &'static str = format!("db-node-app.db/main/{table}").leak();
    click(rig, node, 2);
    let key = ide_gpui::db::table_key(id, "main", table);
    let view: Entity<TableView> =
        rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key)).expect("the table tab").downcast().unwrap();
    let v = view.clone();
    rig.until("the rows and relationships", |cx| v.read_with(cx, |v, _| !v.loading && !v.relations_loading()));
    view
}

#[gpui_kit::test]
fn a_table_loads_relationships_once_and_keeps_their_error_off_the_page(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    let source = panel.read_with(&rig.cx, |p, _| p.sources[0].clone());
    let id = source.id.clone();
    run(&mut rig, &console, "create table people(id integer primary key, name text)");
    run(&mut rig, &console, "create table pets(id integer primary key, owner integer references people(id))");
    run(&mut rig, &console, "insert into people(name) values ('Ann')");
    let people = open_table(&mut rig, &panel, &id, "people");
    assert!(on_screen(&mut rig, "db-link-0-1"), "people links to its pets");

    // A view of a missing table breaks the whole database's metadata, not a table's page.
    // The table tab is in front, so the console runs its statement without its button.
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text("create view broken as select x from gone", window, cx);
            c.execute(cx);
        })
    });
    let c = console.clone();
    rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
    let pets = open_table(&mut rig, &panel, &id, "pets");
    let error = pets.read_with(&rig.cx, |t, _| t.relations_error().map(str::to_owned));
    assert!(error.as_deref().is_some_and(|e| e.contains("gone")), "{error:?}");
    assert!(pets.read_with(&rig.cx, |t, _| t.error.is_none() && t.page.is_some()));
    assert!(on_screen(&mut rig, "db-relations-error"));

    // Following a link in people reads the related rows, not the metadata it already has.
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| {
        ws.update(cx, |w, cx| w.open_db_table(source, "main".into(), "people".into(), window, cx))
    });
    click(&mut rig, "db-cell-0-0", 1);
    click(&mut rig, "db-link-0-1", 1);
    let t = people.clone();
    rig.until("the related rows", |cx| t.read_with(cx, |t, _| !t.loading && !t.relations_loading()));
    assert!(people.read_with(&rig.cx, |t, _| t.error.is_none() && t.relations_error().is_none()));
    // An explicit Reload reads it again, and its error still leaves the page alone.
    click(&mut rig, "db-table-reload", 1);
    rig.until("the reload", |cx| t.read_with(cx, |t, _| !t.loading && !t.relations_loading()));
    assert!(people.read_with(&rig.cx, |t, _| t.error.is_none() && t.page.is_some() && t.relations_error().is_some()));
}

#[gpui_kit::test]
fn reload_reads_foreign_keys_added_since_the_table_opened(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    run(&mut rig, &console, "create table people(id integer primary key, name text)");
    run(&mut rig, &console, "create table pets(id integer primary key, owner integer references people(id))");
    let people = open_table(&mut rig, &panel, &id, "people");
    assert!(on_screen(&mut rig, "db-link-0-1"));
    assert!(!on_screen(&mut rig, "db-link-1-1"));
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text("create table toys(id integer primary key, owner integer references people(id))", window, cx);
            c.execute(cx);
        })
    });
    let c = console.clone();
    rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
    click(&mut rig, "db-table-reload", 1);
    let t = people.clone();
    rig.until("the reload", |cx| t.read_with(cx, |t, _| !t.loading && !t.relations_loading()));
    assert!(on_screen(&mut rig, "db-link-1-1"), "the new foreign key is listed");
}
