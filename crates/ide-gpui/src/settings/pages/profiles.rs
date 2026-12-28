//! Local, portable OpenIDEA-compatible bundles. Validate the existing bundle format against a scratch
//! SettingsStore. Only an explicit confirmation writes selected global keys to the real store.
use crate::locale::text;
use crate::settings::{Draft, PageScope};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::{IdeError, IdeEvent, IdeResult};
use ide_workspace::{settings::SettingsStore, settings_sync};
use serde_json::{Value as Json, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 8 * 1024 * 1024;
const CATEGORIES: [(&str, &str); 4] =
    [("appearance", "Appearance"), ("editor", "Editor"), ("keymaps", "Keymaps"), ("other", "General and Terminal")];

type Selection = [bool; CATEGORIES.len()];

/// Use the same exclusions in both directions. A bundle from an older frontend can contain
/// unfiltered passwords, shell commands and per-project values. None enter a preview or export.
fn portable(layer: &Json, selection: Selection) -> Json {
    let mut out = json!({});
    for ((category, _), enabled) in CATEGORIES.into_iter().zip(selection) {
        if !enabled {
            continue;
        }
        let safe = settings_sync::clean(category, layer);
        for (key, value) in safe.as_object().into_iter().flatten() {
            if !matches!(
                key.as_str(),
                "appearance"
                    | "fileColors"
                    | "editor"
                    | "inspections"
                    | "actionsOnSave"
                    | "spelling"
                    | "keymap"
                    | "keymapOverrides"
                    | "customKeymaps"
                    | "general"
                    | "terminal"
            ) {
                continue;
            }
            let mut value = value.clone();
            if let Some(map) = value.as_object_mut() {
                match key.as_str() {
                    "spelling" => {
                        map.remove("projectWords");
                    }
                    "inspections" => {
                        map.remove("profile");
                        map.remove("project");
                    }
                    "terminal" => map.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "fontSize"
                                | "fontFamily"
                                | "scrollbackLines"
                                | "useEditorFont"
                                | "lineHeight"
                                | "columnWidth"
                                | "fallbackFontFamily"
                                | "shellIntegration"
                                | "cursorShape"
                                | "cursorBlink"
                                | "copyOnSelection"
                        )
                    }),
                    "general" => map.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "confirmExit"
                                | "reopenLastProject"
                                | "closeWithoutWelcome"
                                | "closeTabsWithWindow"
                                | "openProjectIn"
                                | "saveOnIdle"
                                | "showWhatsNewAfterUpdate"
                        )
                    }),
                    _ => {}
                }
                if map.is_empty() {
                    continue;
                }
            }
            out[key] = value;
        }
    }
    out
}

// import_bundle can contain credentials from an older client. On Unix tempfile defaults to
// the process umask for directories, so make every file in this scratch store user-only.
fn private_scratch() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("openidea-settings-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

fn read_profile(path: &Path) -> IdeResult<Json> {
    let invalid = || IdeError::invalid("Choose a valid KaryoForge settings file up to 8 MiB.");
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    let scratch = private_scratch()?;
    let bundle = scratch.path().join("profile.json");
    ide_vfs::write_atomic_private(&bundle, &bytes)?;
    let store = SettingsStore::load(scratch.path(), None);
    store.import_bundle(&bundle).map_err(|_| invalid())?;
    Ok(portable(&store.global_layer()?, [true; 4]))
}

fn write_profile(path: &Path, data: &Json) -> IdeResult<()> {
    let scratch = private_scratch()?;
    let bundle = scratch.path().join("profile.json");
    let store = SettingsStore::load(scratch.path(), None);
    store.apply_global_changes(&settings_sync::changes(&json!({}), data), true)?;
    store.export_bundle(&bundle, Default::default())?;
    let bytes = std::fs::read(&bundle)?;
    if bytes.len() as u64 > LIMIT {
        return Err(IdeError::invalid("Profile exceeds 8 MiB."));
    }
    let dir = path.parent().ok_or_else(|| IdeError::invalid("Choose a file name."))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&bytes)?;
    file.persist_noclobber(path).map_err(|e| match e.error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            IdeError::invalid("Choose a new file name. The existing file was left unchanged.")
        }
        _ => e.error.into(),
    })?;
    Ok(())
}

struct Preview {
    path: PathBuf,
    importing: bool,
    profile: Json,
    before: Json,
    selected: Selection,
    counts: [usize; CATEGORIES.len()],
}

impl Preview {
    fn new(store: &SettingsStore, path: PathBuf, importing: bool) -> IdeResult<Self> {
        let before = portable(&store.global_layer()?, [true; 4]);
        let profile = if importing { read_profile(&path)? } else { before.clone() };
        let counts = CATEGORIES
            .map(|(category, _)| settings_sync::changes(&json!({}), &settings_sync::clean(category, &profile)).len());
        if counts.iter().all(|n| *n == 0) {
            return Err(IdeError::invalid("No portable settings in this profile."));
        }
        Ok(Self { path, importing, profile, before, selected: counts.map(|n| n > 0), counts })
    }

    fn confirm(&self, store: &SettingsStore) -> IdeResult<()> {
        let data = portable(&self.profile, self.selected);
        let changes = settings_sync::changes(&json!({}), &data);
        if changes.is_empty() {
            return Err(IdeError::invalid("Choose at least one category."));
        }
        if portable(&store.global_layer()?, [true; 4]) != self.before {
            return Err(IdeError::invalid("Settings changed. Open the preview again."));
        }
        if self.importing {
            // Missing keys are left alone. The store validates the whole edit before one atomic write.
            store.apply_global_changes(&changes, true)
        } else {
            write_profile(&self.path, &data)
        }
    }
}

pub(super) fn render(draft: &Entity<Draft>, _: PageScope, window: &mut Window, cx: &mut App) -> AnyElement {
    let draft = draft.clone();
    window
        .use_keyed_state("openidea-settings-profiles", cx, move |_, _| Profiles {
            draft,
            preview: None,
            busy: false,
            status: String::new(),
        })
        .into_any_element()
}

struct Profiles {
    draft: Entity<Draft>,
    preview: Option<Preview>,
    busy: bool,
    status: String,
}

impl Profiles {
    fn choose(&mut self, importing: bool, cx: &mut Context<Self>) {
        let backend = self.draft.read(cx).backend().clone();
        let pending: Task<Option<PathBuf>> = if importing {
            let answer = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(text("Import Settings")),
            });
            cx.spawn(async move |_, _| answer.await.ok()?.ok()??.into_iter().next())
        } else {
            let answer =
                cx.prompt_for_new_path(&dirs::home_dir().unwrap_or_default(), Some("karyoforge-settings.json"));
            cx.spawn(async move |_, _| answer.await.ok()?.ok()?)
        };
        self.busy = true;
        self.status.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = if let Some(path) = pending.await {
                let host = backend.host.clone();
                Some(
                    cx.background_executor()
                        .spawn(async move { Preview::new(&host.global_settings, path, importing) })
                        .await,
                )
            } else {
                None
            };
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Some(Ok(p)) => this.preview = Some(p),
                    Some(Err(e)) => this.status = text(&e.message).to_string(),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let d = self.draft.read(cx);
        if d.modified() || d.applying() {
            return;
        }
        let backend = d.backend().clone();
        let Some(p) = self.preview.take() else { return };
        self.status = match p.confirm(&backend.host.global_settings) {
            Ok(()) if p.importing => {
                if let Ok(project) = backend.host.project(&backend.window) {
                    project.settings.reload();
                }
                self.draft.update(cx, |d, cx| {
                    d.reload();
                    cx.notify();
                });
                backend.emit(IdeEvent::SettingsChanged { key: "settings.toml".into() });
                text("Selected settings imported.").to_string()
            }
            Ok(()) => text("Selected settings exported.").to_string(),
            Err(e) => text(&e.message).to_string(),
        };
        cx.notify();
    }
}

impl Render for Profiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let d = self.draft.read(cx);
        let pending = d.modified() || d.applying();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .child(text("Portable global settings only. Accounts, paths and commands are excluded."));
        if pending {
            panel = panel.child(text("Apply or reset pending changes first."));
        }
        if let Some(p) = &self.preview {
            panel = panel.child(p.path.display().to_string()).child(text(if p.importing {
                "Confirm to update selected settings now. Other keys stay unchanged."
            } else {
                "Confirm to save the selected settings in a new file."
            }));
            for (i, (_, label)) in CATEGORIES.into_iter().enumerate() {
                if p.counts[i] == 0 {
                    continue;
                }
                panel = panel.child(
                    Checkbox::new(("profile-category", i))
                        .label(format!("{} ({})", text(label), p.counts[i]))
                        .checked(p.selected[i])
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            if let Some(p) = this.preview.as_mut() {
                                p.selected[i] = *on;
                            }
                            cx.notify();
                        })),
                );
            }
            panel = panel.child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("profile-confirm")
                            .small()
                            .primary()
                            .label(text(if p.importing { "Import Selected" } else { "Export Selected" }))
                            .disabled(pending || !p.selected.contains(&true))
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    )
                    .child(Button::new("profile-cancel").small().label(text("Cancel")).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.preview = None;
                            cx.notify();
                        },
                    ))),
            );
        } else {
            panel = panel.child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("profile-export")
                            .small()
                            .label(text("Export Settings…"))
                            .disabled(self.busy || pending)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(false, cx))),
                    )
                    .child(
                        Button::new("profile-import")
                            .small()
                            .label(text("Import Settings…"))
                            .disabled(self.busy || pending)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(true, cx))),
                    ),
            );
        }
        panel.child(self.status.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_workspace::settings::SettingsScope::Global;
    use std::prelude::v1::test;

    #[test]
    fn importing_a_legacy_bundle_does_not_replace_shell_or_credentials() {
        let dir = private_scratch().unwrap();
        let input = dir.path().join("legacy.json");
        let a = SettingsStore::load(&dir.path().join("source"), None);
        a.set(Global, "editor.tabSize", json!(3)).unwrap();
        a.set(Global, "proxy.password", json!("foreign")).unwrap();
        a.set(Global, "terminal.shellPath", json!("/foreign/shell")).unwrap();
        a.set(Global, "settingsSync.webdavUrl", json!("https://foreign.example")).unwrap();
        a.export_bundle(&input, Default::default()).unwrap();
        let b = SettingsStore::load(&dir.path().join("target"), None);
        b.set(Global, "terminal.shellPath", json!("/local/shell")).unwrap();
        b.set(Global, "proxy.password", json!("local")).unwrap();
        let preview = Preview::new(&b, input, true).unwrap();
        assert_eq!(preview.profile, json!({"editor":{"tabSize":3}}));
        preview.confirm(&b).unwrap();
        let settings = b.effective();
        assert_eq!(settings.editor.tab_size, 3);
        assert_eq!(settings.terminal.shell_path, "/local/shell");
        assert_eq!(settings.proxy.password, "local");
        assert!(settings.settings_sync.webdav_url.is_empty());
    }

    #[test]
    fn bundle_preview_is_inert_and_confirmation_is_selective_and_private() {
        let dir = private_scratch().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(dir.path().metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        let path = dir.path().join("profile.json");
        let a = SettingsStore::load(&dir.path().join("source"), None);
        let b = SettingsStore::load(&dir.path().join("target"), None);
        a.set(Global, "editor.fontSize", json!(17)).unwrap();
        a.set(Global, "general.confirmExit", json!(false)).unwrap();
        a.set(Global, "terminal.scrollbackLines", json!(2048)).unwrap();
        a.set(Global, "terminal.shellPath", json!("secret-shell-arg")).unwrap();
        a.set(Global, "proxy.password", json!("sensitive")).unwrap();
        a.set(Global, "settingsSync.repository", json!("private-repository")).unwrap();
        a.set(Global, "keymapOverrides", json!({"file.save": ["Ctrl+S"]})).unwrap();
        b.set(Global, "editor.tabSize", json!(7)).unwrap();
        let plan = Preview::new(&a, path.clone(), false).unwrap();
        assert!(!path.exists());
        plan.confirm(&a).unwrap();
        assert!(plan.confirm(&a).is_err());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("sensitive") && !text.contains("private-repository") && !text.contains("secret-shell-arg")
        );
        assert!(text.contains("scrollbackLines"));
        let mut plan = Preview::new(&b, path.clone(), true).unwrap();
        assert_ne!(b.effective().editor.font_size, 17.);
        plan.selected[3] = false;
        plan.confirm(&b).unwrap();
        assert_eq!((b.effective().editor.font_size, b.effective().editor.tab_size), (17., 7));
        assert!(b.effective().general.confirm_exit);
        assert_eq!(b.global_layer().unwrap()["keymapOverrides"]["file.save"], json!(["Ctrl+S"]));
        let stale = Preview::new(&b, path.clone(), true).unwrap();
        b.set(Global, "editor.fontSize", json!(16)).unwrap();
        assert!(stale.confirm(&b).is_err());
        std::fs::write(&path, b"malformed").unwrap();
        assert!(Preview::new(&b, path, true).is_err());
        assert_eq!(b.effective().editor.font_size, 16.);
    }
}
