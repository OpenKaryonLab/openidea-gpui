//! The Database tool window against real servers: the network form, the tree, row edits, DDL, a console transaction and
//! Stop. Each test is skipped unless `OPENIDEA_TEST_MYSQL` / `OPENIDEA_TEST_POSTGRES` (`host:port:user:password`)
//! names a throwaway server.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use ide_db::DbDriver;
use ide_gpui::db::{Console, DatabasePanel, Node, TableView, console_key, table_key};
use ide_gpui::workspace::ToolId;
use std::time::{Duration, Instant};

const SCHEMA: &str = "oi_gui";

struct Client {
    rig: Rig,
    panel: Entity<DatabasePanel>,
    console: Entity<Console>,
    id: String,
}

fn click(rig: &mut Rig, selector: &str, count: usize) {
    let selector: &'static str = selector.to_owned().leak();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let position = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    for click_count in 1..=count {
        rig.cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count });
    }
    rig.cx.run_until_parked();
}

fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

/// Fills in the network form for the server `variable` names, and opens a console on it.
fn connect(cx: &mut TestAppContext, variable: &str, driver: DbDriver, database: &str) -> Option<Client> {
    let server = std::env::var(variable).ok()?;
    let mut server = server.splitn(4, ':').map(str::to_owned);
    let mut part = || server.next().unwrap_or_default();
    let (host, port, user, password) = (part(), part(), part(), part());
    let mut rig = rig_with(cx, &[("a.txt", b"")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    click(&mut rig, "db-network", 1);
    if driver == DbDriver::Mysql {
        click(&mut rig, "db-driver", 1);
    }
    for (field, value) in [(0, "server"), (1, &host), (2, &port), (3, database), (4, &user), (5, &password)] {
        click(&mut rig, &format!("db-field-{field}"), 1);
        press(&mut rig, if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
        rig.cx.simulate_input(value);
    }
    for _ in 0..3 {
        click(&mut rig, "db-tls", 1);
    }
    click(&mut rig, "db-store", 1);
    click(&mut rig, "db-save", 1);
    let p = panel.clone();
    rig.until("the connection", |cx| p.read_with(cx, |p, _| !p.connected.is_empty()));
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    click(&mut rig, "db-console", 1);
    let console = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&console_key(&id)));
    Some(Client { console: console.expect("the console").downcast().unwrap(), rig, panel, id })
}

impl Client {
    fn start(&mut self, sql: &str) {
        let console = self.console.clone();
        self.rig.cx.update(|window, cx| {
            console.update(cx, |c, cx| {
                c.set_text(sql, window, cx);
                c.execute(cx);
            })
        });
    }

    fn finish(&mut self) -> Option<String> {
        let c = self.console.clone();
        self.rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
        self.console.update(&mut self.rig.cx, |c, cx| {
            if c.unsafe_warning().is_some() {
                c.confirm_unsafe(cx)
            }
        });
        let c = self.console.clone();
        self.rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
        self.console
            .read_with(&self.rig.cx, |c, _| c.error.clone().or_else(|| c.outcomes.iter().find_map(|o| o.error.clone())))
    }

    fn run(&mut self, sql: &str) {
        self.start(sql);
        assert_eq!(self.finish(), None, "{sql}");
    }

    fn query(&mut self, sql: &str) -> Vec<Vec<Option<String>>> {
        self.run(sql);
        self.console.read_with(&self.rig.cx, |c, _| c.result().unwrap().rows.clone())
    }

    fn value(&mut self, sql: &str) -> String {
        self.query(sql)[0][0].clone().unwrap_or_default()
    }

    /// Reads the tree again and opens the rows of `table`.
    fn open(&mut self, table: &str) -> Entity<TableView> {
        click(&mut self.rig, "db-refresh", 1);
        let schema = Node::Schema(self.id.clone(), SCHEMA.into());
        let (p, id) = (self.panel.clone(), self.id.clone());
        self.rig.until("the sources", |cx| p.read_with(cx, |p, _| !p.sources.is_empty()));
        p.update(&mut self.rig.cx, |p, cx| p.connect(id.clone(), cx).detach());
        self.rig.until("the schemas", |cx| p.read_with(cx, |p, _| p.connected.contains(&id)));
        if p.read_with(&self.rig.cx, |p, _| p.tables(&id, SCHEMA).is_none()) {
            p.update(&mut self.rig.cx, |p, cx| p.toggle(schema, cx));
        }
        let name = table.to_owned();
        self.rig
            .until("the tables", |cx| p.read_with(cx, |p, _| p.tables(&id, SCHEMA).is_some_and(|t| t.contains(&name))));
        let node = Node::Table(id.clone(), SCHEMA.into(), table.into());
        p.update(&mut self.rig.cx, |p, cx| p.reveal(node, cx));
        click(&mut self.rig, &format!("db-node-server/{SCHEMA}/{table}"), 2);
        let key = table_key(&self.id, SCHEMA, table);
        let view = self.rig.ws.read_with(&self.rig.cx, |w, cx| w.editors().read(cx).extra(&key));
        let view: Entity<TableView> = view.expect("the table").downcast().unwrap();
        self.loaded(&view);
        view
    }

    fn loaded(&mut self, table: &Entity<TableView>) {
        self.rig.until("the rows", |cx| table.read_with(cx, |t, _| !t.loading && !t.relations_loading()));
        self.rig.cx.run_until_parked();
    }

    fn rows(&self, table: &Entity<TableView>) -> Vec<Vec<Option<String>>> {
        table.read_with(&self.rig.cx, |t, cx| t.grid().read(cx).rows.clone())
    }

    fn error(&self, table: &Entity<TableView>) -> Option<String> {
        table.read_with(&self.rig.cx, |t, _| t.error.clone())
    }

    fn type_into(&mut self, table: &Entity<TableView>, row: usize, col: usize, text: &str) {
        self.rig.cx.update(|window, cx| {
            table.update(cx, |t, cx| t.grid().clone().update(cx, |g, cx| g.edit(row, col, window, cx)))
        });
        press(&mut self.rig, if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
        self.rig.cx.simulate_input(text);
        press(&mut self.rig, "enter");
    }

    fn ddl(&mut self, table: &str) -> String {
        let backend = self.rig.ws.read_with(&self.rig.cx, |w, _| w.backend().clone());
        let (id, table) = (self.id.clone(), table.to_owned());
        let (host, window) = (backend.host.clone(), backend.window.clone());
        let task = backend
            .host
            .runtime
            .spawn(async move { ide_host::ops::db::db_ddl(&host, &window, id, SCHEMA.into(), table).await });
        backend.host.runtime.block_on(task).unwrap().unwrap()
    }
}

fn some(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|v| (*v != "<null>").then(|| (*v).to_owned())).collect()
}

/// The flows both servers share. The table is `item(id auto, name not null, price, made, data, flag)`.
fn flows(client: &mut Client, sleep: &str) {
    // The tree, and the rows of a table with each value as the server writes it.
    let table = client.open("item");
    assert_eq!(client.error(&table), None);
    let rows = client.rows(&table);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][..4], some(&["1", "it's \u{00e9} \\ 雪", "12.50", "2024-02-29 13:14:15"]));
    assert_eq!(rows[1][1..5], some(&["two", "<null>", "<null>", "<null>"]));
    let columns = client.panel.clone();
    let node = Node::Table(client.id.clone(), SCHEMA.into(), "item".into());
    columns.update(&mut client.rig.cx, |p, cx| p.toggle(node, cx));
    let id = client.id.clone();
    client.rig.until("the columns", |cx| columns.read_with(cx, |p, _| p.columns(&id, SCHEMA, "item").is_some()));

    // A cell with quotes and a backslash, a key that stays, an added and a duplicated row.
    client.type_into(&table, 1, 1, "o'two \\ \"x\"");
    client.rig.cx.run_until_parked();
    client.rig.cx.update(|window, cx| table.update(cx, |t, cx| t.add_row(window, cx)));
    client.type_into(&table, 2, 1, "three");
    table.update(&mut client.rig.cx, |t, cx| t.grid().clone().update(cx, |g, cx| g.select(0, 1, false, cx)));
    client.rig.cx.update(|window, cx| table.update(cx, |t, cx| t.duplicate_rows(window, cx)));
    let writable = Instant::now() + Duration::from_secs(20);
    while client.value(&format!("select name from {SCHEMA}.item where id = 2")) != "o'two \\ \"x\"" {
        assert!(Instant::now() < writable, "the edited cell reaches the table: {:?}", client.error(&table));
    }
    table.update(&mut client.rig.cx, |t, cx| t.submit(cx));
    client.loaded(&table);
    assert_eq!(client.error(&table), None);
    let rows = client.rows(&table);
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert_eq!(rows[2][..2], some(&["3", "three"]));
    assert_eq!(rows[3][0].as_deref(), Some("4"));
    assert_eq!(rows[3][1..], rows[0][1..], "a duplicate has every value but the key");

    // Rows that break a constraint are all refused, with the server's reason.
    client.rig.cx.update(|window, cx| {
        table.update(cx, |t, cx| {
            t.add_row(window, cx);
            t.add_row(window, cx);
        })
    });
    client.type_into(&table, 4, 1, "fine");
    table.update(&mut client.rig.cx, |t, cx| t.submit(cx));
    client.loaded(&table);
    assert!(client.error(&table).is_some_and(|e| e.contains("name")), "{:?}", client.error(&table));
    assert_eq!(client.value(&format!("select count(*) from {SCHEMA}.item")), "4");
    table.update(&mut client.rig.cx, |t, cx| t.revert(cx));

    // Delete Rows.
    table.update(&mut client.rig.cx, |t, cx| t.grid().clone().update(cx, |g, cx| g.select(2, 0, false, cx)));
    client.rig.cx.update(|window, cx| table.update(cx, |t, cx| t.ask_delete(window, cx)));
    client.rig.cx.update(|window, cx| table.update(cx, |t, cx| t.confirm_delete(window, cx)));
    client.loaded(&table);
    assert_eq!(client.rows(&table).len(), 3);

    // DDL recreates the table under another name.
    let ddl = client.ddl("item");
    assert!(ddl.contains("item") && ddl.to_lowercase().contains("price"), "{ddl}");

    // A transaction of the console: seen by it, by nobody else, and gone or there at its end.
    let count = format!("select count(*) from {SCHEMA}.item");
    for (end, left) in [("rollback", 3), ("commit", 2)] {
        client.run("begin");
        client.run(&format!("delete from {SCHEMA}.item where id = 4"));
        assert_eq!(client.value(&count), "2");
        table.update(&mut client.rig.cx, |t, cx| t.reload(cx));
        client.loaded(&table);
        assert_eq!(client.rows(&table).len(), 3, "the table's own connection doesn't see it");
        client.run(end);
        table.update(&mut client.rig.cx, |t, cx| t.reload(cx));
        client.loaded(&table);
        assert_eq!(client.rows(&table).len(), left, "{end}");
    }

    // Stop ends the statement in the server, inside a transaction too, and the console goes on.
    for transaction in [false, true] {
        if transaction {
            client.run("begin");
            client.run(&format!("delete from {SCHEMA}.item"));
        }
        client.start(sleep);
        let c = client.console.clone();
        client.rig.until("the run", |cx| c.read_with(cx, |c, _| c.is_stoppable()));
        std::thread::sleep(Duration::from_millis(500));
        let stopped = Instant::now();
        client.console.update(&mut client.rig.cx, |c, _| c.stop());
        let error = client.finish();
        assert!(stopped.elapsed() < Duration::from_secs(10), "it stopped after {:?}", stopped.elapsed());
        assert_eq!(error.as_deref(), Some("cancelled"));
        if transaction {
            // The console says once that its transaction is gone.
            client.start(&count);
            assert!(client.finish().is_some_and(|e| e.contains("rolled back")));
        }
        assert_eq!(client.value(&count), "2");
    }

    // A script without semicolons is two statements.
    client.start(&format!("select 1 from {SCHEMA}.item\nselect 2 as two"));
    assert_eq!(client.finish(), None);
}

#[gpui_kit::test]
fn mysql_or_mariadb(cx: &mut TestAppContext) {
    let Some(mut client) = connect(cx, "OPENIDEA_TEST_MYSQL", DbDriver::Mysql, "") else { return };
    client.run(&format!("drop database if exists {SCHEMA}"));
    client.run(&format!("create database {SCHEMA} character set utf8mb4"));
    client.run(&format!(
        "create table {SCHEMA}.item (id int auto_increment primary key, name varchar(40) not null, \
         price decimal(8,2), made datetime, data varbinary(8), flag bool)"
    ));
    client.run(&format!(
        "insert into {SCHEMA}.item (name, price, made, data, flag) values \
         ('it''s \u{00e9} \\\\ 雪', 12.5, '2024-02-29 13:14:15', x'00ff27', true), ('two', null, null, null, null)"
    ));
    flows(&mut client, "select sleep(60)");
    let left = "select count(*) from information_schema.processlist where info like 'select sleep(60)%'";
    assert_eq!(client.value(left), "0", "nothing keeps running in the server");
    client.run(&format!("drop database {SCHEMA}"));
}

#[gpui_kit::test]
fn postgresql(cx: &mut TestAppContext) {
    let Some(mut client) = connect(cx, "OPENIDEA_TEST_POSTGRES", DbDriver::Postgres, "postgres") else { return };
    client.run(&format!("drop schema if exists {SCHEMA} cascade"));
    client.run(&format!("create schema {SCHEMA}"));
    client.run(&format!(
        "create table {SCHEMA}.item (id serial primary key, name varchar(40) not null, \
         price numeric(8,2), made timestamp, data bytea, flag boolean, tags text[], doc jsonb)"
    ));
    client.run(&format!(
        "insert into {SCHEMA}.item (name, price, made, data, flag, tags, doc) values \
         ('it''s \u{00e9} \\ 雪', 12.5, '2024-02-29 13:14:15', '\\x00ff27', true, '{{a,\"b c\"}}', '{{\"k\": [1]}}'), \
         ('two', null, null, null, null, null, null)"
    ));
    flows(&mut client, "select pg_sleep(60)");
    let left = "select count(*) from pg_stat_activity where state = 'active' and query like 'select pg_sleep(60)%'";
    assert_eq!(client.value(left), "0", "nothing keeps running in the server");
    client.run(&format!("drop schema {SCHEMA} cascade"));
}

/// Closing the tab asks for a transaction decision. Use a disposable table to
/// observe both decisions without changing the existing row-editing scenario.
#[gpui_kit::test]
fn postgres_console_decisions_and_ordered_export(cx: &mut TestAppContext) {
    let Some(mut client) = connect(cx, "OPENIDEA_TEST_POSTGRES", DbDriver::Postgres, "postgres") else { return };
    let table = format!("console_decision_{}", std::process::id());
    client.run(&format!("create table {table}(id integer primary key, n integer)"));
    client.run(&format!("insert into {table} values(1,0)"));
    let key = console_key(&client.id);
    let area = client.rig.ws.read_with(&client.rig.cx, |w, _| w.editors().clone());
    let overlay = client.rig.ws.read_with(&client.rig.cx, |w, _| w.overlay().clone());
    let console = client.console.clone();
    let select = format!("select n from {table} where id=1");
    for (action, n) in [("Commit", 71), ("Roll back", 99)] {
        client.run("begin");
        client.run(&format!("update {table} set n={n} where id=1"));
        assert_eq!(client.value(&select), n.to_string());
        assert!(console.read_with(&client.rig.cx, |c, _| c.transaction_open));
        client.rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_extra_asking(&key, window, cx)));
        client.rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(action, window, cx)));
        assert_eq!(client.finish(), None);
        assert!(!console.read_with(&client.rig.cx, |c, _| c.transaction_open));
        assert_eq!(client.value(&select), "71", "{action}");
    }
    client.run(&format!("drop table {table}"));
    client.run("select id from generate_series(1,15000) id order by id desc");
    let csv = client.rig.dir.path().join("ordered.csv");
    click(&mut client.rig, "db-console-export", 1);
    click(&mut client.rig, "save-all-csv", 1);
    let target = csv.clone();
    client.rig.cx.simulate_new_path_selection(move |_| Some(target));
    client.rig.until("all rows", |cx| console.read_with(cx, |c, _| !c.exporting()));
    let data = std::fs::read_to_string(csv).unwrap();
    let mut lines = data.lines();
    assert_eq!(lines.next(), Some("id"));
    assert!(lines.eq((1..=15000).rev().map(|n| n.to_string())));
}
