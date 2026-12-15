//! Profiling a Go test with the real `go` tool: `go test -cpuprofile` and `-memprofile`, read back as
//! a call tree whose frames open the test's source. Without `go` on the search path the tests return early.

use ide_profiler::{Profile, ProfileMode, ProfilePrepared, ProfileSpec, collect, prepare};
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const TEST: &str = r#"package calc

import (
	"testing"
	"time"
)

func fib(n int) int {
	if n < 2 {
		return n
	}
	return fib(n-1) + fib(n-2)
}

var sink [][]byte

func grow() {
	for i := 0; i < 64; i++ {
		sink = append(sink, make([]byte, 1<<20))
	}
}

// Half a second of work: the profiler samples 100 times a second of CPU time, and one fib(32) can take
// less than one interval.
func TestFib(t *testing.T) {
	for start := time.Now(); time.Since(start) < 500*time.Millisecond; {
		if fib(25) == 0 {
			t.Fatal("zero")
		}
	}
}

func TestGrow(t *testing.T) {
	grow()
}
"#;

fn go() -> bool {
    Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

fn module() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("go.mod"), "module example.com/calc\n\ngo 1.21\n").unwrap();
    std::fs::write(dir.path().join("calc_test.go"), TEST).unwrap();
    dir
}

fn run(dir: &Path, test: &str, mode: ProfileMode) -> (String, Profile, tempfile::TempDir) {
    let config = RunConfig {
        id: "t".into(),
        name: test.into(),
        kind: "go".into(),
        command: "go".into(),
        args: vec!["test".into(), "-run".into(), format!("^{test}$")],
        cwd: Some(dir.to_path_buf().into()),
        env: BTreeMap::new(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = tempfile::tempdir().unwrap();
    let ProfilePrepared::Ready { profiler, launch, spec } = prepare(dir, &config, out.path(), mode, "auto") else {
        panic!("not ready");
    };
    let status = Command::new(&launch.command).args(&launch.args).current_dir(dir).status().unwrap();
    assert!(status.success());
    assert!(matches!(&spec, ProfileSpec::SnapshotFile { .. }));
    (profiler, collect(&spec).unwrap(), out)
}

#[test]
fn a_cpu_profile_of_a_go_test_maps_functions_to_their_source() {
    if !go() {
        return eprintln!("skipped: no go");
    }
    let dir = module();
    let root = dir.path().canonicalize().unwrap();
    let (profiler, p, _out) = run(&root, "TestFib", ProfileMode::Cpu);
    assert_eq!((profiler.as_str(), p.unit.as_str(), p.mode), ("go test -cpuprofile", "ms", ProfileMode::Cpu));
    let fib = p.methods.iter().find(|m| p.frames[m.frame as usize].name == "example.com/calc.fib").expect("fib");
    assert!(fib.self_weight > 0.0 && p.total >= fib.self_weight);
    let frame = &p.frames[fib.frame as usize];
    // Go names the file with `/` on Windows too; resolved, it is the test file.
    let file = frame.file.as_deref().map(|f| f.canonicalize().unwrap());
    assert_eq!(file, Some(root.join("calc_test.go")));
    assert!(frame.line.is_some_and(|l| (7..=12).contains(&l)), "{:?}", frame.line);
    assert!(!root.join("calc.test").exists(), "the test binary stays out of the package folder");
}

#[test]
fn a_heap_profile_of_a_go_test_weighs_allocated_bytes() {
    if !go() {
        return eprintln!("skipped: no go");
    }
    let dir = module();
    let root = dir.path().canonicalize().unwrap();
    let (profiler, p, _out) = run(&root, "TestGrow", ProfileMode::Allocations);
    assert_eq!(
        (profiler.as_str(), p.unit.as_str(), p.mode),
        ("go test -memprofile", "bytes", ProfileMode::Allocations)
    );
    let grow = p.methods.iter().find(|m| p.frames[m.frame as usize].name == "example.com/calc.grow").expect("grow");
    assert!(grow.total >= 32.0 * 1024.0 * 1024.0, "64 MiB allocated, sampled: {}", grow.total);
}
