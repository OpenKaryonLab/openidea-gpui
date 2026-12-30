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
    click(&mut rig, "save-csv", 1);
    let csv = rig.dir.path().join("people.csv");
    let target = csv.clone();
    rig.cx.simulate_new_path_selection(move |_| Some(target));
    rig.until("the export", |_| std::fs::metadata(&csv).is_ok_and(|f| f.len() > 0));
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
    // Connected and listed by two answers, in either order.
    rig.until("the connection", |cx| p.read_with(cx, |p, _| !p.connected.is_empty() && !p.sources.is_empty()));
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

/// A trusted project with `app.db`, its panel, a console on it and the statements of `sql` run.
fn prepared(cx: &mut TestAppContext, sql: &[&str]) -> (common::Rig, Entity<DatabasePanel>, Entity<Console>) {
    let mut rig = rig_with(cx, &[("app.db", b"")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    let console = console_on(&mut rig, &panel);
    for sql in sql {
        run(&mut rig, &console, sql);
        let error = console.read_with(&rig.cx, |c, _| c.outcomes.first().and_then(|o| o.error.clone()));
        assert_eq!(error, None, "{sql}");
    }
    (rig, panel, console)
}

fn source_id(rig: &common::Rig, panel: &Entity<DatabasePanel>) -> String {
    panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone())
}

fn rows_of(rig: &common::Rig, table: &Entity<TableView>) -> Vec<Vec<Option<String>>> {
    table.read_with(&rig.cx, |t, cx| t.grid().read(cx).rows.clone())
}

fn loaded(rig: &mut common::Rig, table: &Entity<TableView>) {
    let t = table.clone();
    rig.until("the rows", |cx| t.read_with(cx, |t, _| !t.loading && !t.relations_loading()));
    rig.cx.run_until_parked();
}

fn press(rig: &mut common::Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

const NUMBERS: [&str; 2] = [
    "create table n(id integer primary key, v integer, t text)",
    "insert into n values (1, 0, 'a'), (2, 50, 'b'), (3, 100, 'c')",
];

#[gpui_kit::test]
fn explaining_a_select_keeps_the_previous_grid_and_rejects_writes(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &NUMBERS);
    run(&mut rig, &console, "SELECT 42");
    for sql in ["SELECT * FROM n WHERE id=2", "DELETE FROM n"] {
        rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text(sql, window, cx)));
        click(&mut rig, "db-explain", 1);
        rig.until("query plan", |cx| console.read_with(cx, |c, _| !c.running));
        assert_eq!(on_screen(&mut rig, "db-plan"), sql.starts_with("SELECT"));
        assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("42".into()));
    }
    run(&mut rig, &console, "SELECT count(*) FROM n");
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("3".into()));
}

#[gpui_kit::test]
fn row_stripes_and_table_color_mapping_are_picked_from_the_grid(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    let heat = |rig: &common::Rig, row| table.read_with(&rig.cx, |t, cx| t.grid().read(cx).heat_of(row, 1));
    assert!(!on_screen(&mut rig, "db-stripe-1"), "the grid is plain until asked");
    assert_eq!(heat(&rig, 0), None);
    click(&mut rig, "db-cell-0-0", 1);
    assert!(on_screen(&mut rig, "db-current-row-0"));

    click(&mut rig, "db-table-coloring", 1);
    click(&mut rig, "db-coloring-6", 1);
    rig.until("the stripes", |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("db-stripe-1").is_some()
    });
    assert!(!on_screen(&mut rig, "db-stripe-0"));

    click(&mut rig, "db-table-coloring", 1);
    click(&mut rig, "db-coloring-2", 1);
    let t = table.clone();
    rig.until("the shades", |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        t.read_with(cx, |t, cx| t.grid().read(cx).heat_of(0, 1).is_some())
    });
    let (low, high) = (heat(&rig, 0).unwrap(), heat(&rig, 2).unwrap());
    assert!(!low.high && high.high && low.intensity > 0.9 && high.intensity > 0.9, "{low:?} {high:?}");
    assert_eq!(table.read_with(&rig.cx, |t, cx| t.grid().read(cx).heat_of(0, 2)), None, "text has no shade");
}

#[gpui_kit::test]
fn the_details_panel_shows_the_record_the_value_and_the_aggregates(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    open_table(&mut rig, &panel, &id, "n");
    assert!(!on_screen(&mut rig, "db-details"));
    click(&mut rig, "db-table-details", 1);
    click(&mut rig, "db-cell-1-1", 1);
    assert!(on_screen(&mut rig, "db-value"));
    click(&mut rig, "db-details-Record", 1);
    assert!(on_screen(&mut rig, "db-record-2"));
    click(&mut rig, "db-details-Aggregates", 1);
    assert!(on_screen(&mut rig, "db-aggregates"));

    // Its edge is dragged, and it moves below the grid.
    let before = rig.cx.debug_bounds("db-details").unwrap();
    let from = rig.cx.debug_bounds("db-details-resize").unwrap().center();
    drag(&mut rig, from, gpui_kit::point(from.x - gpui_kit::px(60.), from.y));
    assert!(on_screen(&mut rig, "db-details"));
    let after = rig.cx.debug_bounds("db-details").unwrap();
    assert!(after.size.width > before.size.width + gpui_kit::px(40.), "{before:?} {after:?}");
    // At the top right, where no balloon covers the button.
    click(&mut rig, "db-details-close", 1);
    assert!(!on_screen(&mut rig, "db-details"));
    click(&mut rig, "db-table-details", 1);
    click(&mut rig, "db-details-move", 1);
    assert!(on_screen(&mut rig, "db-details"));
    let below = rig.cx.debug_bounds("db-details").unwrap();
    let cell = rig.cx.debug_bounds("db-cell-1-1").unwrap();
    assert!(below.top() >= cell.bottom() && below.size.width > after.size.width);
}

fn drag(rig: &mut common::Rig, from: gpui_kit::Point<gpui_kit::Pixels>, to: gpui_kit::Point<gpui_kit::Pixels>) {
    let none = Modifiers::none();
    rig.cx.simulate_mouse_down(from, MouseButton::Left, none);
    let step = gpui_kit::point(from.x + (to.x - from.x) * 0.5, from.y + (to.y - from.y) * 0.5);
    rig.cx.simulate_mouse_move(step, MouseButton::Left, none);
    rig.cx.simulate_mouse_move(to, MouseButton::Left, none);
    rig.cx.simulate_mouse_up(to, MouseButton::Left, none);
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn selected_rows_are_deleted_after_a_confirmation(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    click(&mut rig, "db-delete-rows", 1);
    assert!(!on_screen(&mut rig, "db-delete-question"), "nothing is selected");
    click(&mut rig, "db-cell-1-0", 1);
    press(&mut rig, "shift-down");
    click(&mut rig, "db-delete-rows", 1);
    assert!(on_screen(&mut rig, "db-delete-question"));
    press(&mut rig, "escape");
    assert!(!on_screen(&mut rig, "db-delete-question"));
    assert_eq!(rows_of(&rig, &table).len(), 3, "Escape keeps the rows");

    if cfg!(target_os = "macos") {
        click(&mut rig, "db-delete-rows", 1);
    } else {
        press(&mut rig, "ctrl-y");
    }
    assert!(on_screen(&mut rig, "db-delete-question"));
    press(&mut rig, "enter");
    loaded(&mut rig, &table);
    assert_eq!(rows_of(&rig, &table), [[Some("1".into()), Some("0".into()), Some("a".into())]]);
    assert!(table.read_with(&rig.cx, |t, _| t.error.is_none()));
}

#[gpui_kit::test]
fn where_and_order_by_filter_the_rows_and_come_back_from_the_history(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    let ids = |rig: &common::Rig| -> Vec<String> {
        rows_of(rig, &table).into_iter().map(|r| r[0].clone().unwrap()).collect()
    };
    click(&mut rig, "db-cell-0-0", 1);
    rig.cx.dispatch_action(ide_gpui::db::EditFilterCriteria);
    // Escape goes back to the grid, where the arrow keys move the selection.
    press(&mut rig, "escape");
    press(&mut rig, "down");
    assert_eq!(table.read_with(&rig.cx, |t, cx| t.grid().read(cx).selected), Some((1, 0)));
    rig.cx.dispatch_action(ide_gpui::db::EditFilterCriteria);
    rig.cx.simulate_input("v >= 50");
    press(&mut rig, "enter");
    loaded(&mut rig, &table);
    assert_eq!(ids(&rig), ["2", "3"]);
    rig.cx.dispatch_action(ide_gpui::db::EditOrdering);
    rig.cx.simulate_input("v desc");
    press(&mut rig, "enter");
    loaded(&mut rig, &table);
    assert_eq!(ids(&rig), ["3", "2"]);

    // A condition the database refuses leaves the rows and is not remembered.
    let set = |rig: &mut common::Rig, field, text: &str| {
        rig.cx.update(|window, cx| table.update(cx, |t, cx| t.set_filter(field, text, window, cx)));
        loaded(rig, &table);
    };
    set(&mut rig, ide_gpui::db::Field::Where, "nope = 1");
    assert!(on_screen(&mut rig, "db-table-error"));
    assert_eq!(ids(&rig), ["3", "2"]);
    set(&mut rig, ide_gpui::db::Field::Where, "");
    assert_eq!(ids(&rig), ["3", "2", "1"]);
    set(&mut rig, ide_gpui::db::Field::OrderBy, "v; drop table n");
    assert!(on_screen(&mut rig, "db-table-error"));
    set(&mut rig, ide_gpui::db::Field::OrderBy, "");
    assert_eq!(ids(&rig), ["1", "2", "3"]);

    // The history holds the one condition that worked, also in a tab opened anew.
    let ws = rig.ws.clone();
    let source = panel.read_with(&rig.cx, |p, _| p.sources[0].clone());
    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let again = rig.cx.update(|window, cx| {
        gpui_kit::AppContext::new(cx, |cx| TableView::new(backend, source, "main".into(), "n".into(), window, cx))
    });
    drop(again);
    click(&mut rig, "db-where-history", 1);
    assert!(on_screen(&mut rig, "db-history-0") && !on_screen(&mut rig, "db-history-2"));
    click(&mut rig, "db-history-0", 1);
    loaded(&mut rig, &table);
    assert_eq!(ids(&rig), ["2", "3"]);
    click(&mut rig, "db-where-history", 1);
    click(&mut rig, "db-history-1", 1);
    click(&mut rig, "db-where-history", 1);
    assert!(!on_screen(&mut rig, "db-history-1"), "the history is cleared");
}

#[gpui_kit::test]
fn go_to_related_rows_follows_the_only_link_and_asks_between_several(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(
        cx,
        &[
            "create table a(id integer primary key)",
            "create table b(id integer primary key, a integer references a(id))",
            "create table c(id integer primary key, a integer references a(id))",
            "insert into a values (1), (2)",
            "insert into b values (7, 2)",
            "insert into c values (8, 2), (9, 2)",
        ],
    );
    let id = source_id(&rig, &panel);
    let b = open_table(&mut rig, &panel, &id, "b");
    click(&mut rig, "db-cell-0-0", 1);
    rig.cx.dispatch_action(ide_gpui::db::GoToRelatedRows);
    loaded(&mut rig, &b);
    assert_eq!(rows_of(&rig, &b), [[Some("2".into())]], "the row of a that b refers to");
    let a = open_table(&mut rig, &panel, &id, "a");
    click(&mut rig, "db-cell-1-0", 1);
    rig.cx.dispatch_action(ide_gpui::db::GoToRelatedRows);
    rig.cx.run_until_parked();
    assert!(on_screen(&mut rig, "db-related-0") && on_screen(&mut rig, "db-related-1"));
    click(&mut rig, "db-related-1", 1);
    loaded(&mut rig, &a);
    assert_eq!(rows_of(&rig, &a).len(), 2);
}

fn text_of(rig: &common::Rig, console: &Entity<Console>) -> String {
    console.read_with(&rig.cx, |c, cx| c.editor().read(cx).value().to_string())
}

#[gpui_kit::test]
fn a_table_unfolds_into_columns_that_open_the_table_and_drop_into_the_console(cx: &mut TestAppContext) {
    let (mut rig, panel, console) = prepared(
        cx,
        &[
            "create table n(id integer primary key, \"Full Name\" text default 'x', v integer)",
            "insert into n(v) values (5)",
        ],
    );
    let id = source_id(&rig, &panel);
    click(&mut rig, "db-refresh", 1);
    panel.update(&mut rig.cx, |p, cx| p.toggle(ide_gpui::db::Node::Source(id.clone()), cx));
    let (p, i) = (panel.clone(), id.clone());
    rig.until("the tables", |cx| p.read_with(cx, |p, _| p.tables(&i, "main").is_some()));
    // The arrow keys unfold the table.
    click(&mut rig, "db-node-app.db/main/n", 1);
    press(&mut rig, "right");
    rig.until("the columns", |cx| p.read_with(cx, |p, _| p.columns(&i, "main", "n").is_some()));
    let columns = panel.read_with(&rig.cx, |p, _| p.columns(&id, "main", "n").unwrap());
    assert_eq!(columns[1].0, "Full Name");
    assert_eq!(columns[1].1.to_lowercase(), "text = 'x'");

    // Both columns dragged onto the console are written at the pointer.
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text("select ", window, cx)));
    click(&mut rig, "db-node-app.db/main/n/id", 1);
    press(&mut rig, "shift-down");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selection().len()), 2);
    let from = rig.cx.debug_bounds("db-node-app.db/main/n/id").unwrap().center();
    let to = rig.cx.debug_bounds("db-console-editor").unwrap().center();
    drag(&mut rig, from, to);
    assert_eq!(text_of(&rig, &console), "select id, `Full Name`".replace('`', "\""));

    // A double-click on a column opens the table at it.
    click(&mut rig, "db-node-app.db/main/n/v", 2);
    let key = ide_gpui::db::table_key(&id, "main", "n");
    let table: Entity<TableView> =
        rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key)).expect("the table tab").downcast().unwrap();
    loaded(&mut rig, &table);
    assert_eq!(table.read_with(&rig.cx, |t, cx| t.grid().read(cx).selected), Some((0, 2)));
}

#[gpui_kit::test]
fn the_console_expands_a_star_and_names_the_values_of_an_insert(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &NUMBERS);
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text("select * from n", window, cx);
            c.focus_editor(window, cx);
        })
    });
    press(&mut rig, "home");
    for _ in 0..8 {
        press(&mut rig, "right");
    }
    press(&mut rig, "alt-enter");
    let c = console.clone();
    rig.until("the columns", |cx| {
        c.read_with(cx, |c, cx| c.editor().read(cx).value().as_ref() == "select id, v, t from n")
    });
    let hints = |rig: &common::Rig| -> Vec<String> {
        console
            .read_with(&rig.cx, |c, cx| c.editor().read(cx).inlay_hints().iter().map(|h| h.label.to_string()).collect())
    };
    assert!(hints(&rig).is_empty());
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text("", window, cx)));
    rig.cx.simulate_input("insert into n values (4, 5, 'd')");
    rig.cx.run_until_parked();
    assert_eq!(hints(&rig), ["id: ", "v: ", "t: "]);
}

#[gpui_kit::test]
fn selected_tables_and_views_are_dropped_together_views_first(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(
        cx,
        &["create table a(id integer)", "create table b(id integer)", "create view w as select id from b"],
    );
    let id = source_id(&rig, &panel);
    click(&mut rig, "db-refresh", 1);
    panel.update(&mut rig.cx, |p, cx| p.toggle(ide_gpui::db::Node::Source(id.clone()), cx));
    let p = panel.clone();
    rig.until("the tables", |cx| p.read_with(cx, |p, _| p.tables(&id, "main").is_some_and(|t| t.len() == 3)));
    click(&mut rig, "db-node-app.db/main/b", 1);
    panel.update(&mut rig.cx, |p, cx| {
        p.pick(ide_gpui::db::Node::Table(id.clone(), "main".into(), "w".into()), true, false, cx)
    });
    press(&mut rig, "delete");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let body = overlay.read_with(&rig.cx, |o, _| o.body().map(str::to_owned)).expect("the question");
    let (view, table) = (body.find("DROP VIEW").unwrap(), body.find("DROP TABLE").unwrap());
    assert!(view < table, "{body}");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Drop", window, cx)));
    rig.until("the drop", |cx| p.read_with(cx, |p, _| p.tables(&id, "main").is_some_and(|t| t == ["a"])));
}

#[gpui_kit::test]
fn a_script_runs_on_every_selected_source_and_closes_what_it_opened(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &["create table t(id integer)"]);
    let file = rig.project().join("other.db");
    std::fs::write(&file, b"").unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(file, cx)));
    let p = panel.clone();
    rig.until("the second source", |cx| p.read_with(cx, |p, _| p.connected.len() == 2));
    let ids: Vec<String> = panel.read_with(&rig.cx, |p, _| p.sources.iter().map(|s| s.id.clone()).collect());
    let other = ids.iter().find(|i| i.contains("other")).unwrap().clone();
    rig.until("the tables", |cx| p.read_with(cx, |p, _| ids.iter().all(|i| p.tables(i, "main").is_some())));
    panel.update(&mut rig.cx, |p, cx| {
        p.pick(ide_gpui::db::Node::Source(other.clone()), false, false, cx);
        p.disconnect_selected(cx);
    });
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let connected = || ide_host::ops::db::db_connected(&backend.host, &backend.window).unwrap();
    rig.until("the disconnect", |_| connected().len() == 1);

    // The first source already has the table, so its run fails; the second one still runs.
    let script = rig.dir.path().join("setup.sql");
    std::fs::write(&script, "create table t(id integer);\ninsert into t values (1);\ninsert into t values (2);\n")
        .unwrap();
    panel.update(&mut rig.cx, |p, cx| {
        let first = ids.iter().find(|i| **i != other).unwrap().clone();
        p.pick(ide_gpui::db::Node::Source(first), false, false, cx);
        p.pick(ide_gpui::db::Node::Source(other.clone()), true, false, cx);
    });
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.ask_script(window, cx)));
    rig.cx.simulate_path_prompt_response(move |_| Some(vec![script]));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the summary", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|n| n.1.starts_with("Script finished")))
    });
    assert!(p.read_with(&rig.cx, |p, _| p.script().is_none()));
    let text = overlay.read_with(&rig.cx, |o, _| o.notice().unwrap().1.clone());
    assert!(text.starts_with("Script finished: 3 statements on 2 databases"), "{text}");
    assert!(text.contains("Failed: 1") && text.contains("app.db"), "{text}");
    assert_eq!(connected().len(), 1, "the connection the run opened is closed");
}

const IDEA: &str = r#"<project version="4"><component name="DataSourceManagerImpl">
<data-source name="orders" uuid="AA"><jdbc-url>jdbc:sqlite:$PROJECT_DIR$/app.db</jdbc-url></data-source>
</component></project>"#;

#[gpui_kit::test]
fn data_sources_of_the_idea_folder_are_offered_once_the_project_is_trusted(cx: &mut TestAppContext) {
    let mut rig = common::rig_undecided(cx, &[("app.db", b""), (".idea/dataSources.xml", IDEA.as_bytes())]);
    let ws = rig.ws.clone();
    // The answer of the question a project's first open asks.
    let root = ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    ws.update(&mut rig.cx, |w, cx| w.decide_trust(root, ide_gpui::trust::Decision::TrustProject, cx));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let offer = |cx: &mut gpui_kit::VisualTestContext| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|n| n.1.contains("orders")))
    };
    rig.until("the offer", offer);
    let action = |rig: &mut common::Rig, name: &str| {
        let run = overlay.read_with(&rig.cx, |o, _| {
            let entry = o.log().iter().rev().find(|e| e.text.contains("orders")).unwrap();
            entry.actions.iter().find(|(label, _)| *label == name).unwrap().1.clone()
        });
        rig.cx.update(|window, cx| run(window, cx));
        rig.cx.run_until_parked();
    };
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    action(&mut rig, "Import");
    let p = panel.clone();
    rig.until("the source", |cx| p.read_with(cx, |p, _| p.sources.iter().any(|s| s.id == "jetbrains-aa")));

    // Removed again and ignored, it is not offered any more.
    panel.update(&mut rig.cx, |p, cx| {
        p.pick(ide_gpui::db::Node::Source("jetbrains-aa".into()), false, false, cx);
        p.remove_selected(cx);
    });
    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until("the removal", |_| ide_host::ops::db::db_sources(&backend.host, &backend.window).unwrap().is_empty());
    let again = |rig: &mut common::Rig| {
        overlay.update(&mut rig.cx, |o, cx| o.clear_notice(cx));
        panel.update(&mut rig.cx, |p, cx| p.offer_idea_sources(cx));
    };
    again(&mut rig);
    rig.until("the second offer", offer);
    action(&mut rig, "Ignore");
    again(&mut rig);
    rig.settle(std::time::Duration::from_millis(500));
    assert!(!offer(&mut rig.cx));
}

#[gpui_kit::test]
fn export_starts_in_the_folder_of_the_last_export(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &["select 1 as a"]);
    let folder = rig.dir.path().join("exports");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join("one.csv");
    let target = file.clone();
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.export_csv(window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_new_path_selection(move |_| Some(target));
    rig.until("the export", |_| file.exists());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.export_csv(window, cx)));
    rig.cx.run_until_parked();
    let asked = std::rc::Rc::new(std::cell::RefCell::new(None));
    let seen = asked.clone();
    rig.cx.simulate_new_path_selection(move |dir| {
        *seen.borrow_mut() = Some(dir.to_path_buf());
        None
    });
    assert_eq!(asked.borrow().as_deref(), Some(folder.as_path()));
}

/// The list read before a source was added and answered after it does not take the source away again.
#[gpui_kit::test]
fn a_source_added_while_the_list_is_read_stays(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"")]);
    rig.trust();
    let panel: Entity<DatabasePanel> = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    for n in 1..=10 {
        let file = rig.project().join(format!("{n}.db"));
        std::fs::write(&file, "").unwrap();
        panel.update(&mut rig.cx, |p, cx| {
            p.add_sqlite(file, cx);
            // Enough of them for one to be read before the source is saved.
            for _ in 0..20 {
                p.load(cx);
            }
        });
        // The window gets to the answers once all are there, the addition first.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let p = panel.clone();
        rig.until("the connection", |cx| p.read_with(cx, |p, _| p.connected.len() == n || p.error.is_some()));
        assert_eq!(panel.read_with(&rig.cx, |p, _| p.error.clone()), None, "source {n}");
        assert_eq!(panel.read_with(&rig.cx, |p, _| p.sources.len()), n);
    }
}

#[gpui_kit::test]
fn sql_folds_statements_and_their_subqueries(cx: &mut TestAppContext) {
    let sql = "SELECT a\nFROM t\nWHERE x IN (\n  SELECT y FROM s\n  WHERE z > 1\n);\n\nINSERT INTO t (a)\nSELECT x\nFROM s;\n";
    let mut rig = rig_with(cx, &[("q.sql", sql.as_bytes())]);
    let ws = rig.ws.clone();
    let file = rig.project().join("q.sql");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let starts = |cx: &mut gpui_kit::VisualTestContext| -> Vec<usize> {
        let view = ws.read_with(cx, |w, cx| w.active_editor(cx));
        view.map(|v| v.read_with(cx, |v, cx| v.state.read(cx).fold_candidates().iter().map(|f| f.start_line).collect()))
            .unwrap_or_default()
    };
    // A parse over its two milliseconds goes on in the background after a timer.
    rig.until_clocked("the folds", |cx| !starts(cx).is_empty());
    let starts = starts(&mut rig.cx);
    // The parentheses of `IN (`, and the INSERT with its SELECT.
    assert!(starts.contains(&2) && starts.contains(&7), "{starts:?}");
}

fn right_click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let position = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    let button = MouseButton::Right;
    rig.cx.simulate_mouse_down(position, button, Modifiers::none());
    rig.cx.simulate_mouse_up(position, button, Modifiers::none());
    rig.cx.run_until_parked();
}

fn clipboard(rig: &mut common::Rig) -> String {
    rig.cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
}

const COPY: &str = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" };
const PASTE: &str = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };

#[gpui_kit::test]
fn batch_review_rolls_back_both_rows_on_an_unrelated_column_conflict(cx: &mut TestAppContext) {
    let (mut rig, panel, console) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    click(&mut rig, "db-batch", 1);
    let grid = table.read_with(&rig.cx, |t, _| t.grid().clone());
    for row in 0..2 {
        rig.cx.update(|window, cx| {
            grid.update(cx, |g, cx| {
                g.edit(row, 2, window, cx);
                g.commit(Some("draft".into()), window, cx);
            })
        });
    }
    assert!(on_screen(&mut rig, "db-review"));
    let query = |rig: &mut common::Rig, sql: &str| {
        rig.cx.update(|window, cx| {
            console.update(cx, |c, cx| {
                c.set_text(sql, window, cx);
                c.execute(cx);
            })
        });
        rig.until("the other writer", |cx| console.read_with(cx, |c, _| !c.running));
        assert!(console.read_with(&rig.cx, |c, _| c.outcomes[0].error.is_none()));
    };
    query(&mut rig, "UPDATE n SET v=51 WHERE id=2");
    click(&mut rig, "db-submit", 1);
    loaded(&mut rig, &table);
    assert!(on_screen(&mut rig, "db-table-error"));
    assert_eq!(rows_of(&rig, &table)[0][2].as_deref(), Some("draft"));
    query(&mut rig, "SELECT t FROM n WHERE id=1");
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("a".into()));
    click(&mut rig, "db-revert", 1);
    assert!(!on_screen(&mut rig, "db-review"));
    assert_eq!(rows_of(&rig, &table)[0][2].as_deref(), Some("a"));
    query(&mut rig, "UPDATE n SET v=50 WHERE id=2");
    click(&mut rig, "db-cell-0-1", 1);
    click(&mut rig, "db-delete-rows", 1);
    click(&mut rig, "db-delete-confirm", 1);
    click(&mut rig, "db-add-row", 1);
    click(&mut rig, "db-submit", 1);
    loaded(&mut rig, &table);
    assert!(!on_screen(&mut rig, "db-review"));
    let rows = rows_of(&rig, &table);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0][0].as_deref(), Some("2"));
    assert_eq!(rows[2][0].as_deref(), Some("4"));
}

#[gpui_kit::test]
fn added_and_duplicated_rows_are_written_together_by_submit(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    let some = |s: &str| Some(s.to_owned());

    // The copies leave out the primary key, which the database fills in.
    click(&mut rig, "db-cell-1-1", 1);
    press(&mut rig, "shift-down");
    press(&mut rig, if cfg!(target_os = "macos") { "cmd-d" } else { "ctrl-d" });
    assert_eq!(rows_of(&rig, &table)[3..], [[None, some("50"), some("b")], [None, some("100"), some("c")]]);
    assert_eq!(table.read_with(&rig.cx, |t, cx| t.grid().read(cx).selected), Some((3, 1)));

    // An added row is edited in place, and nothing is in the table before Submit.
    click(&mut rig, "db-add-row", 1);
    click(&mut rig, "db-cell-5-2", 2);
    rig.cx.simulate_input("new");
    press(&mut rig, "enter");
    // One of them is taken back without a question.
    click(&mut rig, "db-cell-4-1", 1);
    click(&mut rig, "db-delete-rows", 1);
    assert!(!on_screen(&mut rig, "db-delete-question"));
    assert_eq!(rows_of(&rig, &table).len(), 5);
    // A reload keeps the rows that wait.
    click(&mut rig, "db-table-reload", 1);
    loaded(&mut rig, &table);
    assert_eq!(rows_of(&rig, &table).len(), 5);

    click(&mut rig, "db-submit", 1);
    loaded(&mut rig, &table);
    assert_eq!(table.read_with(&rig.cx, |t, _| t.error.clone()), None);
    assert_eq!(
        rows_of(&rig, &table)[3..],
        [[some("4"), some("50"), some("b")], [some("5"), None, some("new")]],
        "read back from the table"
    );
    assert!(!on_screen(&mut rig, "db-submit"), "nothing waits any more");
}

#[gpui_kit::test]
fn a_refused_submit_keeps_the_added_rows(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &["create table u(id integer primary key, name text not null)"]);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "u");
    click(&mut rig, "db-add-row", 1);
    click(&mut rig, "db-submit", 1);
    loaded(&mut rig, &table);
    assert!(table.read_with(&rig.cx, |t, _| t.error.as_ref().is_some_and(|e| e.contains("NOT NULL"))));
    assert_eq!(rows_of(&rig, &table), [[None, None]]);
    click(&mut rig, "db-revert", 1);
    assert!(rows_of(&rig, &table).is_empty());
}

#[gpui_kit::test]
fn a_copied_insert_fills_a_new_row_by_column_name(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "n");
    click(&mut rig, "db-cell-1-2", 1);
    press(&mut rig, COPY);
    assert_eq!(clipboard(&mut rig), "b");
    press(&mut rig, "shift-down");
    press(&mut rig, COPY);
    assert_eq!(clipboard(&mut rig), "2\t50\tb\n3\t100\tc");

    // The menu copies the column's qualified name and the row as a statement.
    right_click(&mut rig, "db-cell-0-1");
    click(&mut rig, "db-cell-menu-2", 1);
    assert_eq!(clipboard(&mut rig), "main.n.v");
    right_click(&mut rig, "db-cell-0-1");
    click(&mut rig, "db-cell-menu-1", 1);
    let insert = clipboard(&mut rig);
    assert!(insert.starts_with("INSERT INTO \"main\".\"n\" "), "{insert}");

    press(&mut rig, PASTE);
    assert_eq!(rows_of(&rig, &table).len(), 3, "rows of the table are not pasted over");
    click(&mut rig, "db-add-row", 1);
    press(&mut rig, PASTE);
    let first = rows_of(&rig, &table)[0].clone();
    assert_eq!(rows_of(&rig, &table)[3], first);

    // A statement for another table is refused, other text goes into the cell.
    rig.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("INSERT INTO other (v) VALUES (1);".into()));
    press(&mut rig, PASTE);
    assert_eq!(rows_of(&rig, &table)[3], first);
    assert!(table.read_with(&rig.cx, |t, _| t.error.is_some()));
    rig.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("7".into()));
    press(&mut rig, PASTE);
    assert_eq!(rows_of(&rig, &table)[3][0].as_deref(), Some("7"));
}

#[gpui_kit::test]
fn a_new_row_is_scrolled_to_and_long_column_names_fit(cx: &mut TestAppContext) {
    let sql = [
        "create table w(id integer primary key, a_rather_long_column_name_for_delivery_addresses text)",
        "with recursive i(n) as (select 1 union all select n + 1 from i where n < 200) insert into w select n, 'x' from i",
    ];
    let (mut rig, panel, _) = prepared(cx, &sql);
    let id = source_id(&rig, &panel);
    let table = open_table(&mut rig, &panel, &id, "w");
    click(&mut rig, "db-add-row", 1);
    assert!(on_screen(&mut rig, "db-cell-200-0"));
    let cell = rig.cx.debug_bounds("db-cell-200-0").unwrap();
    let grid = table.read_with(&rig.cx, |t, cx| t.grid().read(cx).view());
    assert!(cell.top() >= grid.top() && cell.bottom() <= grid.bottom(), "{cell:?} in {grid:?}");
}

#[gpui_kit::test]
fn stop_cancels_the_running_statement(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &[]);
    let endless = "with recursive i(n) as (select 1 union all select n + 1 from i) select count(*) from i";
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.set_text(endless, window, cx)));
    click(&mut rig, "db-console-run", 1);
    let c = console.clone();
    rig.until("the run", |cx| c.read_with(cx, |c, _| c.is_stoppable()));
    click(&mut rig, "db-console-stop", 1);
    let c = console.clone();
    rig.until("the end of the statement", |cx| c.read_with(cx, |c, _| !c.running));
    run(&mut rig, &console, "select 1");
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("1".into()));
}

#[gpui_kit::test]
fn the_status_bar_shows_the_path_of_the_table_in_front(cx: &mut TestAppContext) {
    use ide_gpui::db::Node;
    let (mut rig, panel, _) = prepared(cx, &NUMBERS);
    let id = source_id(&rig, &panel);
    assert!(!on_screen(&mut rig, "crumb-0"), "a console has no path");
    let table = open_table(&mut rig, &panel, &id, "n");
    let labels = table.read_with(&rig.cx, |t, _| t.crumbs().into_iter().map(|c| c.label).collect::<Vec<_>>());
    assert_eq!(labels, ["app.db", "main", "n"]);
    let schema = Node::Schema(id.clone(), "main".into());
    click(&mut rig, "crumb-1", 1);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected.clone()), Some(schema.clone()));
    // A table that is folded away is unfolded to.
    panel.update(&mut rig.cx, |p, cx| p.toggle(Node::Source(id.clone()), cx));
    click(&mut rig, "crumb-2", 1);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected.clone()), Some(Node::Table(id, "main".into(), "n".into())));
}

#[gpui_kit::test]
fn a_file_runs_its_selection_without_replacing_the_console(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &["select 7"]);
    let path = rig.project().join("query.sql");
    std::fs::write(&path, "select 12 as mean_value; select 14 as mean_value;").unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("SQL file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let doc = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.simulate_keystrokes("ctrl-a ctrl-enter");
    rig.until("choose a source", |cx| ws.read_with(cx, |w, cx| w.chooser().read(cx).is_open()));
    rig.cx.simulate_keystrokes("enter");
    rig.until("query results", |cx| {
        doc.read_with(cx, |d, cx| d.sql_console.as_ref().is_some_and(|c| c.read(cx).outcomes.len() == 2))
    });
    let file = doc.read_with(&rig.cx, |d, _| d.sql_console.clone()).unwrap();
    assert_eq!(file.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("14".into()));
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("7".into()));
}

#[gpui_kit::test]
fn setup_lists_notebooks_without_writing_the_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("results/chart.ipynb", b"{}"), (".venv/no.ipynb", b"{}"), ("readme.md", b"hi")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.project_setup(window, cx)));
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("setup", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    let labels = chooser.read_with(&rig.cx, |c, _| c.labels());
    assert!(labels.iter().any(|s| s.ends_with("chart.ipynb")));
    assert!(!labels.iter().any(|s| s.contains("no.ipynb")));
    assert!(!rig.project().join(".idea/dataSources.xml").exists());
}

#[gpui_kit::test]
fn an_open_transaction_requires_a_decision_before_close(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(
        cx,
        &["create table data(v integer)", "insert into data values(10)", "begin", "update data set v=100 where v=10"],
    );
    assert!(console.read_with(&rig.cx, |c, _| c.transaction_open));
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let key = console.read_with(&rig.cx, |c, _| ide_gpui::db::console_key(&c.source.id));
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_extra_asking(&key, window, cx)));
    assert!(area.read_with(&rig.cx, |a, _| a.extra(&key).is_some()));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    assert!(console.read_with(&rig.cx, |c, _| c.transaction_open));
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_extra_asking(&key, window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Roll back", window, cx)));
    rig.until("explicit rollback", |cx| console.read_with(cx, |c, _| !c.running));
    assert!(!console.read_with(&rig.cx, |c, _| c.transaction_open));
    run(&mut rig, &console, "select v from data");
    assert_eq!(console.read_with(&rig.cx, |c, _| c.result().unwrap().rows[0][0].clone()), Some("10".into()));
}

#[gpui_kit::test]
fn diagram_action_opens_neighbors_from_the_tree(cx: &mut TestAppContext) {
    let (mut rig, panel, _) = prepared(
        cx,
        &[
            "create table a(id integer primary key)",
            "create table b(id integer primary key,owner integer references a(id))",
        ],
    );
    let id = source_id(&rig, &panel);
    panel.update(&mut rig.cx, |p, _| p.selected = Some(ide_gpui::db::Node::Table(id, "main".into(), "a".into())));
    rig.cx.dispatch_action(ide_gpui::db::ShowDiagram);
    rig.until("tables in diagram", |cx| cx.debug_bounds("db-diagram-node-1").is_some());
}

#[gpui_kit::test]
fn study_preview_is_local_and_never_overwrites_a_folder(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("flow.dot", b"digraph { a -> b; }")]);
    rig.trust();
    let ws = rig.ws.clone();
    let file = rig.project().join("flow.dot");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("DOT", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.preview_dot(window, cx)));
    rig.until("graph", |cx| cx.debug_bounds("study-graph").is_some());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.new_study(window, cx)));
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    assert!(chooser.read_with(&rig.cx, |c, _| c.is_open()));
    let folder = rig.project().join("study");
    assert!(!folder.exists());
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let create = |rig: &mut common::Rig| {
        rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.pick(window, cx)));
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Create", window, cx)));
    };
    create(&mut rig);
    let note = folder.join("README.md");
    rig.until("notes", |_| std::fs::read_to_string(&note).is_ok_and(|s| s.contains("## Question")));
    let existing = folder.join("keep.txt");
    std::fs::write(&existing, "original").unwrap();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.new_study(window, cx)));
    create(&mut rig);
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(existing).unwrap(), "original");
}

#[gpui_kit::test]
fn explicit_setup_discovers_new_xml_but_only_imports_checked_rows(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("one.db", b""), ("two.db", b"")]);
    rig.trust();
    let ws = rig.ws.clone();
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    let xml = r#"<project><component name="DataSourceManagerImpl">
        <data-source name="One" uuid="one"><jdbc-url>jdbc:sqlite:$PROJECT_DIR$/one.db</jdbc-url></data-source>
        <data-source name="Two" uuid="two"><jdbc-url>jdbc:sqlite:$PROJECT_DIR$/two.db</jdbc-url></data-source>
        </component></project>"#;
    let path = rig.project().join(".idea/dataSources.xml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, xml).unwrap();
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    let changed = xml.replace("</component>",r#"<data-source name="Third" uuid="three"><jdbc-url>jdbc:sqlite:$PROJECT_DIR$/three.db</jdbc-url></data-source></component>"#);
    for (round, expected) in [2, 1, 2, 1].into_iter().enumerate() {
        if round == 2 {
            std::fs::write(rig.project().join("three.db"), b"").unwrap();
            std::fs::write(&path, &changed).unwrap();
        }
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.project_setup(window, cx)));
        rig.until("inventory", |cx| chooser.read_with(cx, |c, _| c.is_open()));
        rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("Data sources", window, cx)));
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.pick(window, cx)));
        rig.until("pending imports", |cx| {
            chooser.read_with(cx, |c, _| c.is_open() && c.title() == "Import Data Sources")
        });
        assert_eq!(chooser.read_with(&rig.cx, |c, _| c.labels()).len(), expected);
        if expected == 2 {
            if round == 2 {
                assert!(chooser.read_with(&rig.cx, |c, _| c.labels()).iter().any(|label| label.contains("Third")));
                rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("Third", window, cx)));
                rig.cx.run_until_parked();
            }
            rig.cx.update(|window, cx| {
                chooser.update(cx, |c, cx| {
                    c.tick_selected(cx);
                    c.pick(window, cx)
                })
            });
            rig.until("one additional imported source", |cx| {
                panel.read_with(cx, |p, _| p.sources.len() == 1 + round / 2)
            });
        } else {
            rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.close(window, cx)));
        }
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
}

#[gpui_kit::test]
fn full_export_is_ordered_and_cancellation_preserves_the_destination(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(
        cx,
        &[
            "create table t(id integer primary key)",
            "with recursive n(i) as (select 1 union all select i+1 from n where i<15000) insert into t select i from n",
            "select id from t order by id desc",
        ],
    );
    let csv = rig.dir.path().join("full.csv");
    std::fs::write(&csv, "original").unwrap();
    let export = |rig: &mut common::Rig| {
        click(rig, "db-console-export", 1);
        click(rig, "save-all-csv", 1);
        let target = csv.clone();
        rig.cx.simulate_new_path_selection(move |_| Some(target));
    };
    export(&mut rig);
    rig.until("all rows", |cx| console.read_with(cx, |c, _| !c.exporting()));
    let data = std::fs::read_to_string(&csv).unwrap();
    let mut lines = data.lines();
    assert_eq!(lines.next(), Some("id"));
    assert!(lines.eq((1..=15000).rev().map(|n| n.to_string())));
    click(&mut rig, "csv-status", 1);
    run(&mut rig, &console, "select a.id from t a cross join t b");
    export(&mut rig);
    rig.until("export running", |cx| cx.debug_bounds("csv-status").is_some());
    click(&mut rig, "csv-status", 1);
    rig.until("cancel", |cx| console.read_with(cx, |c, _| !c.exporting()));
    assert_eq!(std::fs::read_to_string(csv).unwrap(), data);
}

fn changed_while_choosing(cx: &mut TestAppContext, edit: bool) {
    let (mut rig, _, _) = prepared(cx, &["select 7"]);
    let path = rig.project().join("changed.sql");
    std::fs::write(&path, "select 12").unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("SQL file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let doc = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = doc.read_with(&rig.cx, |d, _| d.state.clone());
    rig.cx.simulate_keystrokes("ctrl-a ctrl-enter");
    rig.until("choose source", |cx| ws.read_with(cx, |w, cx| w.chooser().read(cx).is_open()));
    state.update_in(&mut rig.cx, |s, window, cx| {
        if edit {
            s.insert("select 77".to_owned(), window, cx);
        } else {
            s.set_selected_range(0..3, cx);
        }
    });
    rig.cx.run_until_parked();
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.pick(window, cx)));
    rig.until("attached session", |cx| doc.read_with(cx, |d, _| d.sql_console.is_some()));
    doc.read_with(&rig.cx, |d, cx| {
        let c = d.sql_console.as_ref().unwrap().read(cx);
        assert!(!c.running && c.outcomes.is_empty());
    });
}
#[gpui_kit::test]
fn selection_changed_during_source_picker(cx: &mut TestAppContext) {
    changed_while_choosing(cx, false)
}
#[gpui_kit::test]
fn text_changed_during_source_picker(cx: &mut TestAppContext) {
    changed_while_choosing(cx, true)
}

#[gpui_kit::test]
fn running_query_keeps_its_tab_until_stopped(cx: &mut TestAppContext) {
    let (mut rig, _, console) = prepared(cx, &["select 1"]);
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let key = console.read_with(&rig.cx, |c, _| ide_gpui::db::console_key(&c.source.id));
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text(
                "with recursive n(i) as (select 1 union all select i+1 from n where i<5000000) select max(i) from n",
                window,
                cx,
            )
        })
    });
    click(&mut rig, "db-console-run", 1);
    assert!(console.read_with(&rig.cx, |c, _| c.running));
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_extra_asking(&key, window, cx)));
    assert!(area.read_with(&rig.cx, |a, _| a.extra(&key).is_some()));
    console.read_with(&rig.cx, |c, _| c.stop());
    rig.until("stopped", |cx| console.read_with(cx, |c, _| !c.running));
}

#[gpui_kit::test]
fn preview_scientific_records_without_modifying_input(cx: &mut TestAppContext) {
    let input = b">example\nABC\n";
    let mut rig = rig_with(cx, &[("data.fa", input)]);
    let ws = rig.ws.clone();
    let path = rig.project().join("data.fa");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    rig.until("preview action", |cx| cx.debug_bounds("preview-records").is_some());
    click(&mut rig, "preview-records", 1);
    rig.until("record table", |cx| cx.debug_bounds("record-view").is_some());
    assert_eq!(std::fs::read(path).unwrap(), input);
}
