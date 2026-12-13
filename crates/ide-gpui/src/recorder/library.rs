//! Persistent macro contents. Replay is validated before the first keystroke.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Step {
    /// Replaces the selection (macros saved before `Edit`).
    Text(String),
    Action(String),
    Call(u64),
    /// Replaces the selection widened by `start` and `end` (UTF-16, relative to its ends) and puts
    /// the caret `caret` after the start of the replacement.
    Edit {
        start: i64,
        end: i64,
        text: String,
        caret: i64,
    },
    /// Selects from `tail` to `head`, relative to the caret (UTF-16).
    Move {
        tail: i64,
        head: i64,
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Library {
    next: u64,
    saved: BTreeMap<u64, Saved>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    name: String,
    steps: Vec<Step>,
}

impl Library {
    pub fn load(file: &Path) -> Result<Self, String> {
        match std::fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }
    pub fn save(&self, file: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        ide_vfs::write_atomic_private(file, &data).map(drop).map_err(|e| e.message)
    }
    pub fn names(&self) -> impl Iterator<Item = (u64, &str)> {
        self.saved.iter().map(|(id, saved)| (*id, saved.name.as_str()))
    }
    pub fn insert(&mut self, name: &str, steps: Vec<Step>) -> Result<u64, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err("Enter a macro name".into());
        }
        if self.names().any(|(_, old)| old == name) {
            return Err(format!("A macro named {name} already exists"));
        }
        if steps.is_empty() {
            return Err("Record a macro first".into());
        }
        self.next = self.next.checked_add(1).ok_or("No available macro ID")?;
        self.saved.insert(self.next, Saved { name: name.into(), steps });
        Ok(self.next)
    }
    pub fn remove(&mut self, id: u64) {
        self.saved.remove(&id);
    }
    pub fn expand(&self, steps: &[Step]) -> Result<Vec<Step>, String> {
        fn visit(
            lib: &Library,
            steps: &[Step],
            path: &mut HashSet<u64>,
            out: &mut Vec<Step>,
            bytes: &mut usize,
        ) -> Result<(), String> {
            for step in steps {
                if let Step::Call(id) = step {
                    if !path.insert(*id) {
                        return Err("Recursive macro playback stopped".into());
                    }
                    if path.len() > 64 {
                        return Err("Macro nesting is too deep".into());
                    }
                    let saved = lib.saved.get(id).ok_or("A macro used by this recording was deleted")?;
                    visit(lib, &saved.steps, path, out, bytes)?;
                    path.remove(id);
                } else {
                    if let Step::Text(text) | Step::Edit { text, .. } = step {
                        *bytes += text.len();
                    }
                    if out.len() >= 10_000 || *bytes > 8 * 1024 * 1024 {
                        return Err("Macro is too large to replay".into());
                    }
                    out.push(step.clone());
                }
            }
            Ok(())
        }
        let mut out = Vec::new();
        visit(self, steps, &mut HashSet::new(), &mut out, &mut 0)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_survive_restart_and_deleted_bindings_are_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("macros.json");
        let mut lib = Library::load(&file).unwrap();
        let steps = vec![Step::Text("ÁЖ".into()), Step::Action("input::MoveDown".into())];
        let id = lib.insert("Prefix", steps.clone()).unwrap();
        lib.save(&file).unwrap();
        let mut lib = Library::load(&file).unwrap();
        assert_eq!(lib.names().collect::<Vec<_>>(), [(id, "Prefix")]);
        assert_eq!(lib.expand(&[Step::Call(id)]).unwrap(), steps);
        lib.remove(id);
        lib.save(&file).unwrap();
        let mut lib = Library::load(&file).unwrap();
        assert!(lib.names().next().is_none());
        assert!(lib.expand(&[Step::Call(id)]).is_err());
        assert_ne!(lib.insert("Prefix", steps).unwrap(), id);
    }
    #[test]
    fn cycles_are_reported_before_any_partial_edit() {
        let mut lib = Library::default();
        lib.insert("A", vec![Step::Text("before".into()), Step::Call(2)]).unwrap();
        lib.insert("B", vec![Step::Call(1)]).unwrap();
        assert!(lib.expand(&[Step::Call(1)]).unwrap_err().contains("Recursive"));
    }
}
