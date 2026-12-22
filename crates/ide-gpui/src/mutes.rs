//! "Don't Show Again" of the balloons that come back with every project or start: the muted ones, everywhere or for one
//! project. Kept in the app data of this computer, never in the project's shared settings.

use crate::backend::Backend;
use crate::prompt::{Level, Overlay};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FILE: &str = "muted-notifications.json";

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

/// What a muted notification is about: `key` tells it apart, `name` is shown in Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Topic {
    pub key: String,
    pub name: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Mutes {
    /// Key to name.
    everywhere: BTreeMap<String, String>,
    projects: BTreeMap<PathBuf, BTreeMap<String, String>>,
}

/// One muted notification; `project` is `None` when it is muted everywhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Muted {
    pub topic: Topic,
    pub project: Option<PathBuf>,
}

fn load(data: &Path) -> Mutes {
    std::fs::read(data.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn change(data: &Path, edit: impl FnOnce(&mut Mutes)) {
    let mut mutes = load(data);
    edit(&mut mutes);
    mutes.projects.retain(|_, keys| !keys.is_empty());
    let write = serde_json::to_vec_pretty(&mutes)
        .map_err(|e| e.to_string())
        .and_then(|bytes| ide_vfs::write_atomic(&data.join(FILE), &bytes).map(drop).map_err(|e| e.message));
    if let Err(e) = write {
        tracing::warn!("muted notifications: {e}");
    }
}

pub fn is_muted(data: &Path, key: &str, project: Option<&Path>) -> bool {
    let mutes = load(data);
    mutes.everywhere.contains_key(key)
        || project.and_then(|p| mutes.projects.get(p)).is_some_and(|keys| keys.contains_key(key))
}

/// Mutes `topic` everywhere, or only in `project`.
pub fn mute(data: &Path, topic: &Topic, project: Option<&Path>) {
    change(data, |m| {
        let keys = match project {
            Some(root) => m.projects.entry(root.to_path_buf()).or_default(),
            None => &mut m.everywhere,
        };
        keys.insert(topic.key.clone(), topic.name.clone());
    });
}

pub fn restore(data: &Path, muted: &Muted) {
    change(data, |m| {
        let keys = match &muted.project {
            Some(root) => m.projects.get_mut(root),
            None => Some(&mut m.everywhere),
        };
        if let Some(keys) = keys {
            keys.remove(&muted.topic.key);
        }
    });
}

/// Every muted notification, those muted everywhere first.
pub fn list(data: &Path) -> Vec<Muted> {
    let mutes = load(data);
    let of = |project: Option<PathBuf>, keys: BTreeMap<String, String>| {
        keys.into_iter().map(move |(key, name)| Muted { topic: Topic { key, name }, project: project.clone() })
    };
    let mut out: Vec<Muted> = of(None, mutes.everywhere).collect();
    out.extend(mutes.projects.into_iter().flat_map(|(root, keys)| of(Some(root), keys)));
    out
}

/// [`Overlay::offer`] with "Don't Show Again" and "Don't Show Again for This Project"; nothing when `topic` is muted.
pub fn offer(
    overlay: &Entity<Overlay>,
    backend: &Backend,
    topic: Topic,
    level: Level,
    text: String,
    mut actions: Vec<(&'static str, Action)>,
    cx: &mut App,
) {
    let data = backend.dirs.data.clone();
    let project = backend.host.project(&backend.window).ok().map(|p| p.root.to_path_buf());
    if is_muted(&data, &topic.key, project.as_deref()) {
        return;
    }
    let silence = |project: Option<PathBuf>| -> Action {
        let (data, topic) = (data.clone(), topic.clone());
        Rc::new(move |_, _| mute(&data, &topic, project.as_deref()))
    };
    actions.push(("Don't Show Again", silence(None)));
    if project.is_some() {
        actions.push(("Don't Show Again for This Project", silence(project)));
    }
    overlay.update(cx, |o, cx| o.offer(level, text, actions, cx));
}
