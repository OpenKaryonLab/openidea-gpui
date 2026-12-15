//! The fake `gh` of `fake_gh.py`: its state file and the environment that points the IDE at it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Tests of one binary share the process environment: one fake at a time.
static LOCK: Mutex<()> = Mutex::new(());

pub struct FakeGh {
    pub state: PathBuf,
    /// The program `OPENIDEA_GH` names (see `common::python_program`).
    pub program: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

/// Points `OPENIDEA_GH` at the fake with `state` (its `root` is set to `dir/gh-remotes`).
pub fn fake_gh(dir: &Path, mut state: serde_json::Value) -> FakeGh {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = dir.join("gh-state.json");
    state["root"] = serde_json::Value::String(dir.join("gh-remotes").to_string_lossy().into_owned());
    std::fs::write(&file, state.to_string()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake_gh.py");
    let program = super::python_program(&script, dir, "gh");
    // SAFETY: the lock keeps the tests of this binary that use gh from running at the same time.
    unsafe {
        std::env::set_var("OPENIDEA_GH", &program);
        std::env::set_var("FAKE_GH_STATE", &file);
        std::env::remove_var("GH_TOKEN");
        std::env::remove_var("GITHUB_TOKEN");
    }
    FakeGh { state: file, program, _guard: guard }
}

impl FakeGh {
    pub fn read(&self) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(&self.state).unwrap()).unwrap()
    }

    pub fn edit(&self, f: impl FnOnce(&mut serde_json::Value)) {
        let mut state = self.read();
        f(&mut state);
        let next = self.state.with_extension("next");
        std::fs::write(&next, state.to_string()).unwrap();
        std::fs::rename(next, &self.state).unwrap();
    }

    /// The accounts the calls ran as, for calls whose arguments contain `needle`.
    pub fn callers(&self, needle: &str) -> Vec<String> {
        self.read()["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| {
                c["args"].as_array().is_some_and(|a| a.iter().any(|x| x.as_str().is_some_and(|s| s.contains(needle))))
            })
            .filter_map(|c| c["as"].as_str().map(str::to_owned))
            .collect()
    }
}
