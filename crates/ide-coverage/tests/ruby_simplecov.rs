//! Run with Coverage of `rake test` on `fixtures/ruby-app` with the real SimpleCov: the plan first asks for the gem in
//! the Gemfile, then (with it there) preloads SimpleCov and the `.resultset.json` reports `lib/shelf/library.rb` line
//! by line. Without `ruby`, `rake` and the simplecov gem the test returns early.

use ide_coverage::{CoveragePrepared, collect, prepare};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::process::Command;

fn ruby_with(gems: &[&str]) -> bool {
    let script = gems.iter().map(|g| format!("gem '{g}';")).collect::<String>();
    Command::new("ruby").args(["-e", &script]).output().is_ok_and(|o| o.status.success())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ruby-app")
}

#[test]
fn rake_test_with_coverage_reports_the_library_line_by_line() {
    if !ruby_with(&["rake", "minitest", "simplecov"]) {
        return eprintln!("skipped: no ruby with rake, minitest and simplecov");
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    copy_dir(&fixture(), &root);
    let config = RunConfig {
        id: "t".into(),
        name: "rake test".into(),
        kind: "rake".into(),
        command: "rake".into(),
        // One test only: what the others cover stays uncovered.
        args: vec!["test".into(), "TESTOPTS=--name=test_by_author".into()],
        cwd: Some(root.clone().into()),
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = tempfile::tempdir().unwrap();
    match prepare(&root, &config, out.path()) {
        CoveragePrepared::MissingTool { tool, install: Some(i), .. } => {
            assert_eq!(tool, "simplecov");
            assert_eq!(i.args, ["add", "simplecov", "--group", "test"]);
        }
        other => panic!("a Gemfile without simplecov: {other:?}"),
    }
    // What `bundle add simplecov --group test` leaves in the Gemfile.
    let gemfile = std::fs::read_to_string(root.join("Gemfile")).unwrap();
    std::fs::write(root.join("Gemfile"), format!("{gemfile}\ngem \"simplecov\", group: :test\n")).unwrap();

    let CoveragePrepared::Ready { runner, launch, report } = prepare(&root, &config, out.path()) else {
        panic!("not ready")
    };
    assert_eq!(runner, "SimpleCov");
    // The fixture's other gems (debug, rubocop) need not be installed: rake runs without Bundler.
    let run = Command::new(&launch.command)
        .args(&launch.args)
        .envs(&launch.env)
        .env_remove("BUNDLE_GEMFILE")
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));

    let suite = collect(&report).unwrap();
    let library = suite
        .files
        .iter()
        .find(|f| f.path.as_ref() as &Path == root.join("lib/shelf/library.rb"))
        .unwrap_or_else(|| panic!("library.rb in {:?}", suite.files.iter().map(|f| &f.path).collect::<Vec<_>>()));
    assert!(library.lines_total > 0 && library.lines_covered > 0, "{library:?}");
    let text = std::fs::read_to_string(root.join("lib/shelf/library.rb")).unwrap();
    let line_of = |needle: &str| text.lines().position(|l| l.contains(needle)).unwrap() as u32;
    let hits = |line: u32| library.lines.iter().find(|l| l.line == line).map(|l| l.hits);
    assert!(hits(line_of("@books << book")).is_some_and(|h| h > 0), "add ran");
    for line in ["unused = @books.size", "book.classic?(today)"] {
        assert_eq!(hits(line_of(line)), Some(0), "no test ran `classics`: {line}");
    }
    assert!(
        suite.files.iter().all(|f| !f.path.starts_with(root.join("test"))),
        "the tests themselves are filtered out"
    );
}
