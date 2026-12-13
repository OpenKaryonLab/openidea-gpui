//! Ruby with the real tools, on `fixtures/ruby-app`: the Minitest and RSpec test trees built from the
//! host reporter's records (which never reach the console), Rerun Failed, the gutter's Run targets
//! through Rake, Minitest, RSpec and Bundler, and debug sessions through rdbg.
//!
//! Needs `ruby` and `bundle` with the fixture's gems (rake, minitest, rspec, debug) installed; the
//! tests are ignored by default: `cargo test -p ide-gpui --test ruby -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use ide_gpui::targets;
use ide_gpui::testtree::Status::{Failed, Passed};
use ide_gpui::testtree::{self, RECORD_MARK};
use std::path::{Path, PathBuf};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted rig on a copy of `fixtures/ruby-app`.
fn shelf(cx: &mut TestAppContext) -> Rig {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ruby-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        if !project.join("Gemfile.lock").exists() {
            let lock = std::process::Command::new("bundle").args(["lock", "--local"]).current_dir(project).status();
            assert!(lock.is_ok_and(|s| s.success()), "bundle lock --local in the fixture copy");
        }
    });
    rig.trust();
    rig
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn config(kind: &str, command: &str, args: &[&str], cwd: &Path, is_test: bool) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: format!("test:{kind}"),
        name: kind.into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: Some(cwd.to_path_buf().into()),
        env: [("OPENIDEA_FAIL".to_owned(), "1".to_owned())].into_iter().collect(),
        detected: false,
        is_test,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Starts `config` and waits for its end in whichever tab it opens: the tab and its console text.
fn run_ended(rig: &mut Rig, config: ide_run::RunConfig) -> (usize, String) {
    let run = run(rig);
    let ids = |r: &Run| (0..r.tab_count()).filter_map(|t| r.run_id(t)).collect::<Vec<_>>();
    let before = run.read_with(&rig.cx, |r, _| ids(r));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let r = run.clone();
    let tab = std::rc::Rc::new(std::cell::Cell::new(0));
    let found = tab.clone();
    rig.until("the run to end", move |cx| {
        r.read_with(cx, |r, _| {
            let new = (0..r.tab_count())
                .find(|&t| r.run_id(t).is_some_and(|id| !before.contains(&id)) && r.exit_code(t).is_some());
            new.inspect(|&t| found.set(t)).is_some()
        })
    });
    let tab = tab.get();
    let out = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    (tab, out)
}

fn names(path: &[&str]) -> Vec<String> {
    path.iter().map(|n| (*n).to_owned()).collect()
}

#[test]
#[ignore = "needs ruby with rake"]
fn rake_debug_uses_the_tasks_pattern_libraries_and_prerequisites() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("support")).unwrap();
    std::fs::create_dir(root.join("checks")).unwrap();
    std::fs::write(root.join("support/helper.rb"), "raise unless ENV['READY'] == 'yes'").unwrap();
    std::fs::write(
        root.join("Rakefile"),
        "require 'rake/testtask'\n\
         task(:setup) { ENV['READY'] = 'yes' }\n\
         Rake::TestTask.new(test: :setup) do |t|\n\
         t.libs << 'support'\n\
         t.pattern = 'checks/**/*_check.rb'\n\
         end\n",
    )
    .unwrap();
    std::fs::write(
        root.join("checks/#{season}_check.rb"),
        "require 'helper'\nraise unless ARGV == ['--name=Book spec#test_price', '-v']\nputs 'done'",
    )
    .unwrap();
    let mut c = config("rake", "rake", &["test", "TESTOPTS=--name='Book spec#test_price' -v"], root, true);
    c.debug_adapter = Some("rdbg".into());
    for _ in 0..2 {
        let launch = ide_gpui::launch::launch_config(&c, root.to_str().unwrap()).unwrap();
        let out = std::process::Command::new(launch.program.unwrap())
            .args(launch.args)
            .envs(launch.env)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "done");
        c.args.push("TEST=checks/#{season}_check.rb".into());
    }
}

#[gpui_kit::test]
#[ignore = "needs ruby"]
fn ruby_console_keeps_literal_marker_and_partial_suffix_at_exit(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[], false, |_| {});
    rig.trust();
    let root = rig.project();
    let c = config("ruby", "ruby", &["-e", "puts '@@OPENIDEA@@literal'; print 'support@'"], &root, true);
    let (_, out) = run_ended(&mut rig, c);
    assert!(out.lines().any(|line| line.trim() == "@@OPENIDEA@@literal"), "{out}");
    assert!(out.lines().any(|line| line.trim() == "support@"), "{out}");
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with rake and minitest"]
fn a_minitest_run_fills_the_tree_keeps_records_out_of_the_console_and_reruns_the_failed_test(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let rake = config("rake", "bundle", &["exec", "rake", "test"], &root, true);
    let (tab, out) = run_ended(&mut rig, testtree::with_reporting(rake.clone()));
    assert!(!out.contains(RECORD_MARK), "the reporter's records stay out of the console: {out}");
    assert!(out.contains("4 runs") || out.contains("4 tests"), "{out}");

    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |path: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&names(path)));
    assert_eq!(state(&["LibraryTest", "test_by_author"]), Some(Passed), "{out}");
    assert_eq!(state(&["LibraryTest", "test_opt_in_failure"]), Some(Failed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (3, 1, 0), "{out}");
    let gutter = run.read_with(&rig.cx, |r, cx| r.test_state(&names(&["LibraryTest", "test_classics"]), cx));
    assert_eq!(gutter, Some(Passed));

    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [names(&["LibraryTest", "test_opt_in_failure"])]);
    let rerun = testtree::rerun_failed(&testtree::with_reporting(rake), &failed).unwrap();
    assert!(rerun.args.iter().any(|a| a == "TESTOPTS=-v --name=LibraryTest#test_opt_in_failure"), "{:?}", rerun.args);
    let (tab, out) = run_ended(&mut rig, rerun);
    assert!(out.contains("1 runs") || out.contains("1 tests"), "only the failed test ran again: {out}");
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the new tree", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 0);
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with rspec"]
fn an_rspec_run_nests_groups_and_reruns_the_failed_example_by_its_full_description(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let rspec = config("rspec", "bundle", &["exec", "rspec"], &root, true);
    let (tab, out) = run_ended(&mut rig, testtree::with_reporting(rspec.clone()));
    assert!(!out.contains(RECORD_MARK), "{out}");
    assert!(out.contains("4 examples, 1 failure"), "RSpec's own output is kept: {out}");

    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |path: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&names(path)));
    assert_eq!(state(&["Shelf::Book", "#classic?", "is true after fifty years"]), Some(Passed));
    let failing = ["Shelf::Book", "when OPENIDEA_FAIL is set", "fails on purpose"];
    assert_eq!(state(&failing), Some(Failed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (3, 1));

    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [names(&failing)]);
    let rerun = testtree::rerun_failed(&testtree::with_reporting(rspec), &failed).unwrap();
    assert_eq!(rerun.args, ["exec", "rspec", "-e", "Shelf::Book when OPENIDEA_FAIL is set fails on purpose"]);
    let (_, out) = run_ended(&mut rig, rerun);
    assert!(out.contains("1 example, 1 failure"), "only the failed example ran again: {out}");

    // Without the variable the example is pending: a skipped node.
    let mut quiet = config("rspec", "bundle", &["exec", "rspec", "spec/book_spec.rb"], &root, true);
    quiet.env.clear();
    let (tab, _) = run_ended(&mut rig, testtree::with_reporting(quiet));
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the skipped example", move |cx| p.read_with(cx, |p, _| p.counts().skipped == 1));
    assert!(panel.read_with(&rig.cx, |p, _| p.failed().is_empty() && p.state_of(&names(&failing)).is_none()));
}

/// Runs the gutter configuration of the target named `name` in `rel` and returns it with the console text.
fn run_target(rig: &mut Rig, rel: &str, name: &str) -> (ide_run::RunConfig, String) {
    let file = rig.project().join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find(rel, &text);
    let target = found.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name} in {found:?}"));
    let mut config = targets::config(target, &file, rel).unwrap();
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    let out = run_ended(rig, config.clone()).1;
    (config, out)
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with rake, minitest and rspec"]
fn gutter_targets_run_one_test_one_class_one_example_and_a_script_through_bundler(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);

    let (config, out) = run_target(&mut rig, "test/library_test.rb", "LibraryTest#test_by_author");
    assert_eq!(config.args[..3], ["exec", "rake", "test"], "{:?}", config.args);
    assert!(out.contains("1 runs, 1 assertions, 0 failures"), "one test, not the class: {out}");
    assert!(!out.contains(RECORD_MARK), "{out}");

    let (_, out) = run_target(&mut rig, "test/library_test.rb", "LibraryTest");
    assert!(out.contains("4 runs") && out.contains("1 failures"), "the whole class: {out}");

    let (config, out) = run_target(&mut rig, "spec/book_spec.rb", "Shelf::Book#classic?");
    assert_eq!(config.args, ["exec", "rspec", "spec/book_spec.rb:12"]);
    assert!(out.contains("2 examples, 0 failures"), "{out}");

    let (config, out) = run_target(&mut rig, "bin/shelf", "main");
    assert_eq!(
        (config.command.as_str(), config.args.as_slice()),
        ("bundle", &["exec", "ruby", "bin/shelf"].map(String::from)[..])
    );
    assert!(out.contains("Dune by Frank Herbert") && out.contains("1 classic(s)"), "{out}");

    let (config, out) = run_target(&mut rig, "Rakefile", "report");
    assert_eq!(
        (config.kind.as_str(), config.args.as_slice()),
        ("rake", &["exec", "rake", "report"].map(String::from)[..])
    );
    assert!(out.contains("Dune by Frank Herbert"), "the Rake task prints the report: {out}");
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn breakpoint(rig: &mut Rig, file: &Path, line: u32) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(file, line, cx)));
}

/// Waits for a stop with `name` among the variables, or fails with the debugger's message.
fn wait_stop(rig: &mut Rig, dbg: &Entity<Debugger>, what: &str, name: &'static str) {
    let d = dbg.clone();
    rig.until(what, move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none() && d.missing().is_none(), "{:?} {:?}", d.message(), d.missing());
            d.is_stopped() && !d.variable_rows().is_empty()
        })
    });
    let rows = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert!(rows.iter().any(|v| v.1 == name), "{name} in {rows:?}");
}

/// Debugs the gutter configuration of `name` in `rel`, as the gutter's Debug item does.
fn debug_target(rig: &mut Rig, rel: &str, name: &str) -> Entity<Debugger> {
    let file = rig.project().join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find(rel, &text);
    let target = found.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name} in {found:?}"));
    let config = targets::config(target, &file, rel).unwrap();
    assert_eq!(config.debug_adapter.as_deref(), Some("rdbg"));
    let dbg = debugger(rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    dbg
}

fn resume_and_wait_end(rig: &mut Rig, dbg: &Entity<Debugger>) {
    let id = dbg.read_with(&rig.cx, |d, _| d.active().expect("stopped session"));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the session to terminate", move |cx| {
        d.read_with(cx, |d, _| !d.sessions().iter().any(|(session, _)| *session == id))
    });
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().expect("the debugger received Terminated");
        // Some versions of rdbg send only Terminated, without an Exited event.
        if let Some(code) = finished.code {
            assert_eq!(code, 0);
        }
    });
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with the debug gem"]
fn an_rdbg_session_stops_in_a_script_evaluates_and_ends(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let script = root.join("bin/shelf");
    // The block on the preceding line can bind a breakpoint inside the block instead.
    breakpoint(&mut rig, &script, 10);
    let dbg = debug_target(&mut rig, "bin/shelf", "main");

    wait_stop(&mut rig, &dbg, "the breakpoint in the script", "library");
    let location = dbg.read_with(&rig.cx, |d, _| d.location());
    assert_eq!(location, Some((script.clone(), 10)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.evaluate("library.count + 40".into(), cx)));
    let d = dbg.clone();
    rig.until("the evaluation", move |cx| d.read_with(cx, |d, _| d.console_text().lines().any(|l| l.trim() == "42")));

    resume_and_wait_end(&mut rig, &dbg);
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with the debug gem, minitest and rspec"]
fn rdbg_stops_in_a_minitest_test_and_an_rspec_example_from_the_gutter(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();

    let test = root.join("test/library_test.rb");
    breakpoint(&mut rig, &test, 12);
    let dbg = debug_target(&mut rig, "test/library_test.rb", "LibraryTest#test_by_author");
    wait_stop(&mut rig, &dbg, "the breakpoint in the test", "%self");
    let (location, frames) = dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames()));
    assert_eq!(location, Some((test.clone(), 12)), "{frames:?}");
    assert!(frames[0].0.contains("test_by_author"), "{frames:?}");
    resume_and_wait_end(&mut rig, &dbg);

    let spec = root.join("spec/book_spec.rb");
    breakpoint(&mut rig, &spec, 8);
    let dbg = debug_target(&mut rig, "spec/book_spec.rb", "Shelf::Book strips the title");
    wait_stop(&mut rig, &dbg, "the breakpoint in the example", "%self");
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some((spec.clone(), 8)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.evaluate("book.title".into(), cx)));
    let d = dbg.clone();
    rig.until("the evaluation", move |cx| d.read_with(cx, |d, _| d.console_text().contains("\"Dune\"")));
    resume_and_wait_end(&mut rig, &dbg);
}

fn rubies(rig: &Rig) -> Entity<ide_gpui::rubies::Rubies> {
    rig.ws.read_with(&rig.cx, |w, cx| w.status_bar().read(cx).rubies().clone())
}

fn ruby_label(rig: &mut Rig, rubies: &Entity<ide_gpui::rubies::Rubies>) -> String {
    let r = rubies.clone();
    rig.until("the project Ruby", move |cx| r.read_with(cx, |r, _| !r.busy() && r.status().is_some()));
    rubies.read_with(&rig.cx, |r, _| r.status().unwrap().label())
}

#[cfg(unix)] // the chosen Ruby is a sh script
#[gpui_kit::test]
#[ignore = "needs ruby"]
fn the_status_bar_names_the_project_ruby_and_a_chosen_one_runs_the_project(cx: &mut TestAppContext) {
    let mut fake = None;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ruby-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        let bin = project.parent().unwrap().join("fake-ruby/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'ruby 3.9.9 (2030-01-01 revision 0) [x86_64-linux]'; else echo \"fake ruby ran $*\"; fi\n";
        std::fs::write(bin.join("ruby"), script).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(bin.join("ruby"), std::fs::Permissions::from_mode(0o755)).unwrap();
        fake = Some(bin.join("ruby"));
    });
    let fake = fake.unwrap();
    rig.trust();
    let rubies = rubies(&rig);
    let first = ruby_label(&mut rig, &rubies);
    assert!(first.starts_with("Ruby 3"), "the Ruby on PATH: {first}");

    rig.cx.update(|_, cx| rubies.update(cx, |r, cx| r.select(fake.clone(), cx)));
    let settings = rig.project().join(".openidea/settings.toml");
    let want = fake.to_string_lossy().into_owned();
    rig.until("the setting", |_| std::fs::read_to_string(&settings).is_ok_and(|s| s.contains(&want)));
    let r = rubies.clone();
    rig.until("the label follows", move |cx| {
        r.read_with(cx, |r, _| r.status().is_some_and(|s| s.label() == "Ruby 3.9"))
    });

    let root = rig.project().canonicalize().unwrap();
    let mut script = config("ruby", "ruby", &["bin/shelf"], &root, false);
    script.env.clear();
    let (_, out) = run_ended(&mut rig, script);
    assert!(out.contains("fake ruby ran bin/shelf"), "the run uses the chosen Ruby: {out}");

    std::fs::remove_dir_all(fake.parent().unwrap().parent().unwrap()).unwrap();
    rig.cx.update(|_, cx| rubies.update(cx, |r, cx| r.refresh(cx)));
    let r = rubies.clone();
    rig.until("the invalid Ruby", move |cx| {
        r.read_with(cx, |r, _| !r.busy() && r.status().is_some_and(|s| s.label() == "Invalid Ruby"))
    });

    // Auto clears the setting.
    rig.cx.update(|_, cx| rubies.update(cx, |r, cx| r.select(PathBuf::new(), cx)));
    let r = rubies.clone();
    rig.until("Auto", move |cx| {
        r.read_with(cx, |r, _| r.status().is_some_and(|s| s.configured.is_empty() && s.label().starts_with("Ruby 3.")))
    });
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle"]
fn a_new_ruby_script_configuration_from_its_form_runs_the_script(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let ty = ide_gpui::runtypes::type_for("ruby").unwrap();
    let mut params = ty.new_params();
    params.insert("script".into(), "bin/shelf".into());
    params.insert("bundler".into(), "true".into());
    let mut blank = config("ruby", "", &[], &root, false);
    blank.env.clear();
    let script = ty.apply(blank, params);
    assert_eq!(
        (script.command.as_str(), script.args.as_slice()),
        ("bundle", &["exec", "ruby", "bin/shelf"].map(String::from)[..])
    );
    let (_, out) = run_ended(&mut rig, script);
    assert!(out.contains("Piranesi by Susanna Clarke (2020)"), "{out}");
}

#[gpui_kit::test]
#[ignore = "needs ruby, gem and bundle"]
fn a_gemfile_with_missing_gems_offers_install_and_shows_the_locked_versions(cx: &mut TestAppContext) {
    let spec = "Gem::Specification.new do |s|\n  s.name = \"oi_shelf_fixture\"\n  s.version = \"0.1.0\"\n  s.summary = \"t\"\n  s.authors = [\"t\"]\n  s.files = [\"lib/oi_shelf_fixture.rb\"]\nend\n";
    let files: &[(&str, &[u8])] = &[
        ("Gemfile", b"gem \"oi_shelf_fixture\", \"0.1.0\"\n"),
        (".bundle/config", b"---\nBUNDLE_PATH: \"vendor/bundle\"\n"),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        // A gem only the project's cache has: `bundle install` needs no network.
        let gem = project.parent().unwrap().join("gem");
        std::fs::create_dir_all(gem.join("lib")).unwrap();
        std::fs::write(gem.join("oi.gemspec"), spec).unwrap();
        std::fs::write(gem.join("lib/oi_shelf_fixture.rb"), "module OiShelfFixture; end\n").unwrap();
        let built = std::process::Command::new("gem").args(["build", "oi.gemspec"]).current_dir(&gem).output().unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        std::fs::create_dir_all(project.join("vendor/cache")).unwrap();
        std::fs::copy(gem.join("oi_shelf_fixture-0.1.0.gem"), project.join("vendor/cache/oi_shelf_fixture-0.1.0.gem"))
            .unwrap();
    });
    rig.trust();
    let gemfile = rig.project().join("Gemfile");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(gemfile.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), gemfile.clone());
    rig.until("the Gemfile", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().clone());
    let bundle = view.read_with(&rig.cx, |v, _| v.bundle.clone().expect("a Gemfile has its bundle"));
    let b = bundle.clone();
    rig.until("the banner", move |cx| b.read_with(cx, |b, _| b.banner().is_some()));
    let missing = bundle.read_with(&rig.cx, |b, _| b.banner().unwrap().to_owned());
    assert!(missing.contains("missing"), "{missing}");
    assert!(rig.cx.debug_bounds("bundler-banner").is_some(), "the banner is shown above the Gemfile");

    rig.cx.update(|_, cx| bundle.update(cx, |b, cx| b.install(cx)));
    let b = bundle.clone();
    rig.until("the installed bundle", move |cx| {
        b.read_with(cx, |b, _| !b.busy() && b.check().is_some_and(|c| c.missing.is_none()))
    });
    assert!(rig.project().join("vendor/bundle").is_dir());
    assert!(rig.cx.debug_bounds("bundler-banner").is_none());
    let locked = bundle.read_with(&rig.cx, |b, _| b.check().unwrap().locked.clone());
    assert_eq!(locked.get("oi_shelf_fixture").map(String::as_str), Some("0.1.0"));
    let v = view.clone();
    rig.until("the version after the gem line", move |cx| v.read_with(cx, |v, _| v.hints().has_values()));
}

/// Opens `rel` and puts the caret on the first `needle`, plus `skip` columns.
fn open_at(rig: &mut Rig, rel: &str, needle: &str, skip: u32) -> Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let (row, line) = text.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
    let col = line.find(needle).unwrap() as u32 + skip;
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.clone());
    rig.until("the file", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().clone());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(row as u32, col), window, cx);
        s.focus(window, cx);
    });
    view
}

/// The active editor's file and 0-based caret line.
fn caret(rig: &Rig) -> (std::path::PathBuf, u32) {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        (v.path.clone(), ide_gpui::lsp::pos_at(s.text(), s.cursor()).line)
    })
}

#[gpui_kit::test]
fn related_symbol_and_go_to_declaration_follow_rails_conventions(cx: &mut TestAppContext) {
    let controller = "class UsersController < ApplicationController\n  before_action :load_user, only: [:show]\n\n  def index\n    @users = User.all\n  end\n\n  def show\n  end\nend\n";
    let application =
        "class ApplicationController < ActionController::Base\n  private\n\n  def load_user\n  end\nend\n";
    let files: &[(&str, &[u8])] = &[
        ("Gemfile", b"gem \"rails\"\n"),
        ("app/controllers/users_controller.rb", controller.as_bytes()),
        ("app/controllers/application_controller.rb", application.as_bytes()),
        ("app/views/users/index.html.erb", b"<h1>Users</h1>\n"),
        ("app/views/users/show.html.erb", b"<h1>User</h1>\n"),
        (
            "config/routes.rb",
            b"Rails.application.routes.draw do\n  get \"profile\", to: \"users#show\"\n  resources :users\nend\n",
        ),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let root = rig.project();

    // From the index action, the index view alone.
    open_at(&mut rig, "app/controllers/users_controller.rb", "User.all", 0);
    rig.cx.dispatch_action(ide_gpui::lsp::GotoRelated);
    let want = root.join("app/views/users/index.html.erb");
    let (ws, w) = (rig.ws.clone(), want.clone());
    rig.until("the action's view", move |cx| {
        ws.read_with(cx, |ws, cx| ws.editors().read(cx).active().is_some_and(|v| v.read(cx).path == w))
    });

    // From the view back to the action.
    rig.cx.dispatch_action(ide_gpui::lsp::GotoRelated);
    let file = root.join("app/controllers/users_controller.rb");
    let f = file.clone();
    let ws = rig.ws.clone();
    rig.until("the controller", move |cx| {
        ws.read_with(cx, |ws, cx| ws.editors().read(cx).active().is_some_and(|v| v.read(cx).path == f))
    });

    // A route's action, and a callback defined in ApplicationController.
    open_at(&mut rig, "config/routes.rb", "users#show", 7);
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let f = file.clone();
    let ws = rig.ws.clone();
    rig.until("the routed action", move |cx| {
        ws.read_with(cx, |ws, cx| ws.editors().read(cx).active().is_some_and(|v| v.read(cx).path == f))
    });
    assert_eq!(caret(&rig), (file.clone(), 7), "the `def show` line");

    open_at(&mut rig, "app/controllers/users_controller.rb", ":load_user", 3);
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let base = root.join("app/controllers/application_controller.rb");
    let b = base.clone();
    let ws = rig.ws.clone();
    rig.until("the callback's method", move |cx| {
        ws.read_with(cx, |ws, cx| ws.editors().read(cx).active().is_some_and(|v| v.read(cx).path == b))
    });
    assert_eq!(caret(&rig), (base, 3));
}

/// The console's tab once IRB shows its prompt: the tab and its process.
fn console_ready(rig: &mut Rig, other_than: Option<ide_core::RunId>) -> (usize, ide_core::RunId) {
    let run = run(rig);
    let r = run.clone();
    rig.until("the IRB prompt", move |cx| {
        r.read_with(cx, |r, cx| {
            r.ready_tab(ide_gpui::irb::CONFIG_ID, cx).and_then(|t| r.run_id(t)).is_some_and(|id| Some(id) != other_than)
        })
    });
    run.read_with(&rig.cx, |r, cx| {
        let tab = r.ready_tab(ide_gpui::irb::CONFIG_ID, cx).unwrap();
        (tab, r.run_id(tab).unwrap())
    })
}

fn console_shows(rig: &mut Rig, tab: usize, what: &'static str) {
    let run = run(rig);
    rig.until(what, move |cx| {
        // A console that is starting is polled for its prompt on a timer.
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        run.read_with(cx, |r, cx| r.view(tab).is_some_and(|v| v.read(cx).text().contains(what)))
    });
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with irb"]
fn the_irb_console_runs_on_the_bundle_takes_a_selection_and_restarts(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    std::fs::write(rig.project().join("sample.rb"), "puts \"count=#{Shelf::Library.new.count + 42}\"\n").unwrap();
    rig.cx.dispatch_action(ide_gpui::irb::RunIrbConsole);
    let (tab, first) = console_ready(&mut rig, None);
    let config = run(&rig).read_with(&rig.cx, |r, _| r.selected_config().cloned());
    assert!(config.is_none_or(|c| c.id != ide_gpui::irb::CONFIG_ID), "the console is no saved configuration");
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.send_input(tab, "require \"shelf\"\nShelf::VERSION\n".into(), cx)));
    console_shows(&mut rig, tab, "\"0.1.0\"");

    // The caret's line of a Ruby file, sent from the editor.
    open_at(&mut rig, "sample.rb", "puts", 0);
    rig.cx.dispatch_action(ide_gpui::irb::ExecuteSelectionInIrbConsole);
    console_shows(&mut rig, tab, "count=42");
    let focused = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path.clone());
    assert!(focused.ends_with("sample.rb"));

    // Restart: a new IRB, which has not loaded the library yet.
    let root = rig.project();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.kill_and_restart(ide_gpui::irb::console_config(&root), cx)));
    let (tab, second) = console_ready(&mut rig, Some(first));
    assert_ne!(first, second);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.send_input(tab, "defined?(Shelf) ? :loaded : :fresh\n".into(), cx)));
    console_shows(&mut rig, tab, ":fresh");

    // Choosing the project Ruby starts a new IRB on it.
    let rubies = rubies(&rig);
    ruby_label(&mut rig, &rubies);
    rig.cx.update(|_, cx| rubies.update(cx, |r, cx| r.select(PathBuf::new(), cx)));
    let (_, third) = console_ready(&mut rig, Some(second));
    assert_ne!(third, second);
}

/// Execute Selection with no console starts one (after saving the edited file) and sends the line once its prompt
/// shows; a Stop interrupts IRB, which keeps taking code; closing its tab kills it.
#[cfg(unix)]
#[gpui_kit::test]
#[ignore = "needs ruby and bundle with irb"]
fn execute_selection_starts_irb_survives_a_stop_and_closing_the_tab_ends_it(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    std::fs::write(rig.project().join("sample.rb"), "\n").unwrap();
    let view = open_at(&mut rig, "sample.rb", "", 0);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let line = "File.write(\"irb.pid\", Process.pid.to_s); puts \"started=#{6 * 7}\"";
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(line.to_owned(), window, cx)));
    rig.cx.dispatch_action(ide_gpui::irb::ExecuteSelectionInIrbConsole);
    let (tab, _) = console_ready(&mut rig, None);
    console_shows(&mut rig, tab, "started=42");

    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(tab, cx)));
    std::thread::sleep(std::time::Duration::from_millis(500));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("puts \"again=#{6 * 8}\"", window, cx);
            s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        })
    });
    rig.cx.dispatch_action(ide_gpui::irb::ExecuteSelectionInIrbConsole);
    console_shows(&mut rig, tab, "again=48");

    let pid: i32 = std::fs::read_to_string(rig.project().join("irb.pid")).unwrap().trim().parse().unwrap();
    let alive = move || {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    assert!(alive());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(tab, cx)));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
    }
    assert!(!alive(), "IRB is gone with its tab");
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle"]
fn opening_a_gemfile_checks_the_bundle_without_writing_a_lock_file(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[("Gemfile", b"source \"https://rubygems.org\"\n")], false, |_| {});
    rig.trust();
    let gemfile = rig.project().join("Gemfile");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(gemfile.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), gemfile.clone());
    rig.until("the Gemfile", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().clone());
    let bundle = view.read_with(&rig.cx, |v, _| v.bundle.clone().expect("a Gemfile has its bundle"));
    rig.until("the check", move |cx| bundle.read_with(cx, |b, _| !b.busy() && b.check().is_some()));
    assert!(!rig.project().join("Gemfile.lock").exists(), "bundle check wrote a lock file");
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle"]
fn a_gemfile_outside_the_project_is_not_run(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[("Gemfile", b"source \"https://rubygems.org\"\n")], false, |_| {});
    rig.trust();
    let other = tempfile::tempdir().unwrap();
    let mark = other.path().join("mark");
    let gemfile = other.path().join("Gemfile");
    std::fs::write(&gemfile, "File.write(ENV[\"MARK\"], \"x\")\n").unwrap();
    // The Gemfile is evaluated by `bundle check`, which sees this variable.
    unsafe { std::env::set_var("MARK", &mark) };
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(gemfile.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), gemfile.clone());
    rig.until("the Gemfile", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().clone());
    let bundle = view.read_with(&rig.cx, |v, _| v.bundle.clone().expect("a Gemfile has its bundle"));
    rig.until("the check", move |cx| bundle.read_with(cx, |b, _| !b.busy() && b.check().is_some()));
    assert!(!mark.exists(), "the Gemfile of another folder ran");
}
