//! Settings › Settings Sync › Sync Now: merges this machine's IDE settings with the ones in the
//! user's settings repository, pushes the result and applies it here.

mod native;
pub mod webdav;

use crate::Host;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use ide_vcs::settings_repo::{SettingsBranch, SettingsRepo};
use ide_workspace::settings_sync::{self as sync, CATEGORIES, STORAGE_CATEGORIES};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use specta::Type;
use std::collections::BTreeMap;

/// How the first sync with a repository that already holds settings treats them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SettingsSyncMode {
    Merge,
    /// The repository's settings replace this machine's.
    ReplaceLocal,
    /// This machine's settings replace the repository's.
    ReplaceRemote,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSyncResult {
    /// The repository holds settings this machine never synced with: sync again with a mode.
    pub needs_choice: bool,
    /// Settings both sides changed, where this machine's value replaced the repository's.
    pub overwritten: Vec<String>,
    /// This machine's global settings changed.
    pub settings_changed: bool,
    /// Frontend storage categories that changed here: category → all its entries now.
    pub storage: BTreeMap<String, BTreeMap<String, String>>,
    /// Plugins other computers have and this one does not: id → name.
    pub plugins_elsewhere: BTreeMap<String, String>,
}

type Files = BTreeMap<String, String>;
type Storage = BTreeMap<String, BTreeMap<String, String>>;

/// One sync at a time, whichever window asks: they share the clone and the settings file.
static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The repository of the settings, and the categories that sync.
/// Whether `url` carries a login or token (`https://user:token@host/…`); such a URL would end up in
/// `settings.toml`, the clone's `remote.origin.url` and git's command line.
pub fn has_credentials(url: &str) -> bool {
    let Some((scheme, rest)) = url.trim().split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((userinfo, _)) = authority.rsplit_once('@') else { return false };
    // An ssh user (`ssh://git@host`) is not a secret; any user of an http(s) URL is a token.
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") || userinfo.contains(':')
}

/// The reason `url` cannot be the settings repository, if any.
pub fn repository_problem(url: &str) -> Option<&'static str> {
    has_credentials(url).then_some(
        "the repository URL contains credentials: use a URL without them and let git's credential helper or SSH keys sign in",
    )
}

fn repository(host: &Host, prompts: bool) -> IdeResult<Option<(SettingsRepo, Vec<&'static str>)>> {
    let config = host.global_settings.effective().settings_sync;
    let url = config.repository.trim();
    if url.is_empty() {
        return Ok(None);
    }
    if let Some(problem) = repository_problem(url) {
        return Err(IdeError::invalid(problem));
    }
    let repo = SettingsRepo::open(&host.data_dir.join("settings-sync"), url, &config.repository_folder, prompts)?;
    Ok(Some((repo, CATEGORIES.into_iter().filter(|c| sync::enabled(&config, c)).collect())))
}

/// What `category` syncs of this computer's settings `layer` and frontend `storage`.
fn local_value(category: &str, layer: &Json, storage: &Storage) -> Json {
    if STORAGE_CATEGORIES.contains(&category) {
        let entries = storage.get(category).into_iter().flatten();
        sync::clean(category, &Json::Object(entries.map(|(k, v)| (k.clone(), Json::String(v.clone()))).collect()))
    } else {
        sync::clean(category, layer)
    }
}

/// Whether this computer's settings or plugin list differ from what it last synced. Reads only the local
/// clone, so an automatic sync after a change that does not sync (a project setting) stays off
/// the network.
pub fn has_local_changes(host: &Host, storage: &Storage) -> IdeResult<bool> {
    local_changes(host, Data::Full(storage))
}

/// [`has_local_changes`] for a caller without the frontend storage: only the settings categories
/// count, as [`sync_settings_only`] syncs them.
pub fn has_local_settings_changes(host: &Host) -> IdeResult<bool> {
    local_changes(host, Data::Settings)
}

/// GPUI supports the template files, while macros and web UI storage remain remote.
pub fn has_local_native_changes(host: &Host) -> IdeResult<bool> {
    local_changes(host, Data::Native)
}

#[derive(Clone, Copy)]
enum Data<'a> {
    Settings,
    Native,
    Full(&'a Storage),
}

impl Data<'_> {
    fn prepare(self, host: &Host, enabled: &mut Vec<&str>) -> IdeResult<Storage> {
        if let Self::Full(storage) = self {
            return Ok(storage.clone());
        }
        let use_templates = matches!(self, Self::Native);
        enabled.retain(|c| !STORAGE_CATEGORIES.contains(c) || use_templates && *c == "templates");
        if use_templates && enabled.contains(&"templates") {
            return Ok(Storage::from([("templates".into(), native::read(host)?)]));
        }
        Ok(Storage::new())
    }
}

fn local_changes(host: &Host, data: Data<'_>) -> IdeResult<bool> {
    let _running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let config = host.global_settings.effective().settings_sync;
    let (files, mut enabled) = if config.use_webdav {
        let Some(base) = webdav::base(host, &config)? else { return Ok(true) };
        (base, CATEGORIES.into_iter().filter(|c| sync::enabled(&config, c)).collect())
    } else {
        let Some((repo, enabled)) = repository(host, false)? else { return Ok(false) };
        let Some(synced) = repo.synced() else { return Ok(true) };
        let mut names: Vec<String> = enabled.iter().map(|c| sync::file_name(c)).collect();
        names.push(sync::PLUGINS_FILE.into());
        (repo.files(&synced, &names)?, enabled)
    };
    let storage = &data.prepare(host, &mut enabled)?;
    if host.global_settings.effective().settings_sync.plugins
        && matches!(data, Data::Full(_))
        && let Some((text, _)) = merge_plugins(&files, &machine_id(host)?, storage)
        && files.get(sync::PLUGINS_FILE) != Some(&text)
    {
        return Ok(true);
    }
    let layer = host.global_settings.global_layer()?;
    let empty = Json::Object(Default::default());
    Ok(enabled.iter().any(|c| {
        let mut synced = sync::from_files(&files, c).unwrap_or(empty.clone());
        if matches!(data, Data::Native) && *c == "templates" {
            native::retain_known(&mut synced);
        }
        local_value(c, &layer, storage) != synced
    }))
}

/// `storage`: the frontend's syncable entries by category (`templates`, `macros`, `ui`), and
/// the installed plugins (`plugins`: id → name).
/// `mode`: `None` unless the user answered [`SettingsSyncResult::needs_choice`].
/// `interactive`: whether git may ask for credentials (Sync Now) or must use saved ones.
pub fn sync_now(
    host: &Host,
    storage: &Storage,
    mode: Option<SettingsSyncMode>,
    interactive: bool,
) -> IdeResult<SettingsSyncResult> {
    run(host, Data::Full(storage), mode, interactive, None, None)
}

/// [`sync_now`] for a caller without the frontend storage: the storage categories and the plugin
/// list stay as the repository has them. Fails when the configured repository is no longer `repository`.
pub fn sync_settings_only(
    host: &Host,
    repository: &str,
    mode: Option<SettingsSyncMode>,
    interactive: bool,
) -> IdeResult<SettingsSyncResult> {
    run(host, Data::Settings, mode, interactive, Some(repository), None)
}

/// Native settings and the allowlisted template files in the local profile.
pub fn sync_native(
    host: &Host,
    repository: &str,
    mode: Option<SettingsSyncMode>,
    interactive: bool,
) -> IdeResult<SettingsSyncResult> {
    run(host, Data::Native, mode, interactive, Some(repository), None)
}

/// A manual sync is two requests separated by an arbitrary amount of time while the user
/// reads the conflict. The first returns a fingerprint of exactly what the choice will affect.
/// Re-fetching a newer ETag is not permission to overwrite a change made during that time.
pub fn sync_native_reviewed(
    host: &Host,
    repository: &str,
    mode: Option<SettingsSyncMode>,
    expected: Option<&str>,
) -> IdeResult<(SettingsSyncResult, Option<String>)> {
    let review = Review { expected, current: Default::default() };
    let result = run(host, Data::Native, mode, true, Some(repository), Some(&review))?;
    let fingerprint = if result.needs_choice { review.current.take() } else { None };
    Ok((result, fingerprint))
}

struct Review<'a> {
    expected: Option<&'a str>,
    current: std::cell::Cell<Option<String>>,
}

/// Includes the backend and account identity so a stale dialog cannot approve a different destination.
pub fn destination(config: &ide_core::settings::SettingsSyncSettings) -> String {
    if config.use_webdav {
        if config.webdav_url.trim().is_empty() {
            return String::new();
        }
        format!("webdav:{}:{}", config.webdav_url.trim(), config.webdav_login.trim())
    } else {
        let (repository, folder) = (config.repository.trim(), config.repository_folder.trim());
        if repository.is_empty() || folder.is_empty() {
            return repository.to_owned();
        }
        format!("{repository}\n{folder}")
    }
}

fn run(
    host: &Host,
    data: Data<'_>,
    mode: Option<SettingsSyncMode>,
    interactive: bool,
    expected: Option<&str>,
    review: Option<&Review<'_>>,
) -> IdeResult<SettingsSyncResult> {
    let _running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let config = host.global_settings.effective().settings_sync;
    if expected.is_some_and(|e| destination(&config) != e.trim()) {
        return Err(IdeError::invalid("the settings repository changed: sync again"));
    }
    let (repo, mut enabled) = if config.use_webdav {
        (None, CATEGORIES.into_iter().filter(|c| sync::enabled(&config, c)).collect())
    } else {
        let Some((repo, enabled)) = repository(host, interactive)? else {
            return Err(IdeError::invalid("choose a settings repository first"));
        };
        (Some(repo), enabled)
    };
    let machine = (config.plugins && matches!(data, Data::Full(_))).then(|| machine_id(host)).transpose()?;
    let storage = data.prepare(host, &mut enabled)?;
    let merge = Merge {
        host,
        enabled: &enabled,
        storage: &storage,
        machine: machine.as_deref(),
        mode,
        check_conflicts: config.use_webdav || matches!(data, Data::Native),
        review,
        native: matches!(data, Data::Native),
    };
    let Some(repo) = repo else {
        return webdav::sync(host, &config, merge);
    };
    // Retry an actual rejected push once. A stale user decision or a failed local
    // write needs a fresh review, never a replay with the old settings snapshot.
    let mut rejected = false;
    let result = sync_once(&repo, merge, &mut rejected);
    if rejected { sync_once(&repo, merge, &mut rejected) } else { result }
}

/// [`sync::merge_plugins`] of the plugin list in `files` with this computer's from `storage`.
fn merge_plugins(
    files: &BTreeMap<String, String>,
    machine: &str,
    storage: &Storage,
) -> Option<(String, BTreeMap<String, String>)> {
    let local = storage.get("plugins").cloned().unwrap_or_default();
    sync::merge_plugins(files.get(sync::PLUGINS_FILE).map(String::as_str), machine, &local)
}

/// This computer's id in the repository's plugin list: random, kept in the data directory.
fn machine_id(host: &Host) -> IdeResult<String> {
    let file = host.data_dir.join("settings-sync-id");
    match std::fs::read_to_string(&file) {
        Ok(id) if !id.trim().is_empty() => Ok(id.trim().to_owned()),
        _ => {
            let id = uuid::Uuid::new_v4().to_string();
            ide_vfs::write_atomic(&file, id.as_bytes())?;
            Ok(id)
        }
    }
}

fn sync_once(repo: &SettingsRepo, merge: Merge<'_>, rejected: &mut bool) -> IdeResult<SettingsSyncResult> {
    let mut names: Vec<String> = CATEGORIES.iter().map(|c| sync::file_name(c)).collect();
    names.push(sync::PLUGINS_FILE.into());
    let branch = repo.fetch()?;
    let remote_files = match &branch.commit {
        Some(commit) => repo.files(commit, &names)?,
        None => BTreeMap::new(),
    };
    let base_files = repo
        .synced()
        .map(|commit| {
            let applied = applied_here(merge.host, &commit)?;
            let mut files = repo.files(&commit, &names)?;
            files.retain(|name, _| applied.contains(name));
            Ok::<_, IdeError>(files)
        })
        .transpose()?;
    let mut pending = None;
    let result = merge.apply(remote_files, base_files, |files, changed| {
        if changed {
            pending = Some(repo.publish_pending(&branch, files, "Sync settings").inspect_err(|err| {
                *rejected = err.kind == ErrorKind::OutOfSync;
            })?);
        } else if let SettingsBranch { commit: Some(commit), .. } = &branch {
            pending = Some(commit.clone());
        }
        Ok(())
    })?;
    if let Some(commit) = pending {
        let files = merge.enabled.iter().map(|c| sync::file_name(c)).collect();
        let record = serde_json::to_vec(&Applied { commit: commit.clone(), files })
            .map_err(|e| IdeError::internal(e.to_string()))?;
        ide_vfs::write_atomic(&applied_file(merge.host), &record)?;
        repo.mark_synced(&commit)?;
    }
    Ok(result)
}

/// The category files this profile applied at the commit it last synced with. That commit also
/// holds the categories that were off here or that an earlier build did not sync, which are no
/// merge base: a merge with them would remove what other computers have.
#[derive(Serialize, Deserialize)]
struct Applied {
    commit: String,
    files: Vec<String>,
}

fn applied_file(host: &Host) -> std::path::PathBuf {
    host.data_dir.join("settings-sync").join("openidea-applied.json")
}

/// The files of `commit` this profile applied. Without a record an earlier build synced, and it
/// also marked commits synced while a category was off: none counts. A record of another commit
/// proves nothing either.
fn applied_here(host: &Host, commit: &str) -> IdeResult<Vec<String>> {
    match std::fs::read(applied_file(host)) {
        Ok(data) => Ok(serde_json::from_slice::<Applied>(&data)
            .ok()
            .filter(|applied| applied.commit == commit)
            .map(|applied| applied.files)
            .unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

#[derive(Clone, Copy)]
struct Merge<'a> {
    host: &'a Host,
    enabled: &'a [&'a str],
    storage: &'a Storage,
    machine: Option<&'a str>,
    mode: Option<SettingsSyncMode>,
    check_conflicts: bool,
    review: Option<&'a Review<'a>>,
    native: bool,
}

impl Merge<'_> {
    fn apply(
        self,
        remote_files: Files,
        base_files: Option<Files>,
        publish: impl FnOnce(&Files, bool) -> IdeResult<()>,
    ) -> IdeResult<SettingsSyncResult> {
        let Self { host, enabled, storage, machine, mode, check_conflicts, review, native } = self;
        let layer = host.global_settings.global_layer()?;
        if let Some(review) = review {
            let bytes = serde_json::to_vec(&(enabled, storage, &layer, &remote_files, &base_files))
                .map_err(|_| IdeError::internal("Unable to compare settings."))?;
            let current = blake3::hash(&bytes).to_hex().to_string();
            if mode.is_some() && review.expected != Some(current.as_str()) {
                return Err(IdeError::new(
                    ErrorKind::OutOfSync,
                    "Settings changed while awaiting your choice. Sync again.",
                ));
            }
            review.current.set(Some(current));
        }
        // A previously disabled category may have no merge base even if other categories synced.
        if mode.is_none()
            && enabled.iter().map(|c| sync::file_name(c)).any(|key| {
                remote_files.contains_key(&key)
                    && base_files.as_ref().is_none_or(|base| check_conflicts && !base.contains_key(&key))
            })
        {
            return Ok(SettingsSyncResult { needs_choice: true, ..Default::default() });
        }
        let mut result = SettingsSyncResult::default();
        let mut files = remote_files.clone();
        let mut layer_changes = Vec::new();
        for &category in enabled {
            let mut local = local_value(category, &layer, storage);
            let remote = sync::from_files(&remote_files, category);
            if native && category == "templates" {
                native::keep_unknown(&mut local, remote.as_ref());
            }
            let name = sync::file_name(category);
            // A file that can't be read says nothing about the settings: only this computer's
            // replacing the repository's may overwrite it.
            if remote.is_none() && remote_files.contains_key(&name) && mode != Some(SettingsSyncMode::ReplaceRemote) {
                return Err(IdeError::invalid(format!(
                    "{name} in the settings repository is not valid; fix or delete it, then sync again"
                )));
            }
            let merged = match mode {
                Some(SettingsSyncMode::ReplaceLocal) => remote.unwrap_or_else(|| local.clone()),
                Some(SettingsSyncMode::ReplaceRemote) => local.clone(),
                Some(SettingsSyncMode::Merge) | None => {
                    // A deleted file is not a removal of every setting: without it there is no base.
                    let base =
                        remote.as_ref().and(base_files.as_ref()).and_then(|files| sync::from_files(files, category));
                    sync::merge3(base.as_ref(), Some(&local), remote.as_ref(), &mut Vec::new(), &mut result.overwritten)
                        .unwrap_or_else(|| Json::Object(Default::default()))
                }
            };
            files.insert(sync::file_name(category), sync::to_file(&merged));
            if merged == local {
                continue;
            }
            if STORAGE_CATEGORIES.contains(&category) {
                let entries = serde_json::from_value(merged).map_err(|e| IdeError::internal(e.to_string()))?;
                result.storage.insert(category.to_owned(), entries);
            } else {
                layer_changes.extend(sync::local_changes(&layer, category, &local, &merged));
            }
        }
        if let Some(machine) = machine {
            match merge_plugins(&remote_files, machine, storage) {
                Some((text, elsewhere)) => {
                    files.insert(sync::PLUGINS_FILE.into(), text);
                    result.plugins_elsewhere = elsewhere;
                }
                None => {
                    tracing::warn!(
                        "{} in the settings repository can't be read: plugins don't sync",
                        sync::PLUGINS_FILE
                    )
                }
            }
        }
        // Check before anything leaves this machine that the merged settings load here.
        host.global_settings.apply_global_changes(&layer_changes, false)?;
        if check_conflicts && mode.is_none() && !result.overwritten.is_empty() {
            result.needs_choice = true;
            result.storage.clear();
            return Ok(result);
        }
        let templates = if native { result.storage.get("templates") } else { None };
        if let Some(entries) = templates {
            native::validate(entries)?;
            native::check_current(host, storage)?;
        }
        if check_conflicts && host.global_settings.global_layer()? != layer {
            return Err(IdeError::new(ErrorKind::OutOfSync, "Local settings changed. Sync again."));
        }
        publish(&files, files != remote_files)?;
        if check_conflicts && host.global_settings.global_layer()? != layer {
            return Err(IdeError::new(ErrorKind::OutOfSync, "Local settings changed. Sync again."));
        }
        if let Some(entries) = templates {
            native::check_current(host, storage)?;
            native::apply(host, entries)?;
            result.settings_changed = true;
        }
        if !layer_changes.is_empty() {
            host.global_settings.apply_global_changes(&layer_changes, true)?;
            result.settings_changed = true;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::has_credentials;

    #[test]
    fn a_url_with_a_login_or_token_is_refused_and_an_ssh_user_is_not() {
        assert!(has_credentials("https://user:ghp_token@github.com/me/settings.git"));
        assert!(has_credentials("https://ghp_token@github.com/me/settings.git"));
        assert!(has_credentials("ssh://git:secret@example.com/settings.git"));
        assert!(!has_credentials("https://github.com/me/settings.git"));
        assert!(!has_credentials("ssh://git@example.com/settings.git"));
        assert!(!has_credentials("git@github.com:me/settings.git"));
        assert!(!has_credentials("https://github.com/me/settings.git?ref=a@b"));
    }
}
