//! The Android application modules of a Gradle project: where they are, their Gradle path and their application id,
//! read from `build.gradle(.kts)` (the Android Gradle plugin is not run for this), and the "Android App" run
//! configuration detected for each.

pub mod apk;
pub mod attach;
pub mod devices;
pub mod preview;
pub mod unittests;

use crate::chooser::{Item, Picked};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::{App, Context, Window, actions};
use ide_build::android::AndroidModule;
use ide_host::ops;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

actions!(android, [SelectBuildVariant]);

/// Folders never holding a module of the project.
const SKIPPED: [&str; 7] = ["build", ".gradle", ".git", ".idea", "node_modules", ".cxx", ".kotlin"];
/// How deep under the project root modules are looked for.
const DEPTH: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppModule {
    pub dir: PathBuf,
    /// The Gradle path: `:app`, `:feature:demo`.
    pub path: String,
    pub application_id: Option<String>,
    pub namespace: Option<String>,
    /// The build variant selected for the module; the scripts alone say nothing about it.
    pub variant: Option<String>,
}

impl AppModule {
    /// The package the app installs as: its application id, else its namespace.
    pub fn package(&self) -> Option<&str> {
        self.application_id.as_deref().or(self.namespace.as_deref())
    }

    /// The module's name as Android Studio lists it: the last part of the Gradle path.
    pub fn name(&self) -> &str {
        self.path.rsplit(':').next().unwrap_or(&self.path)
    }
}

fn quoted(key: &str) -> Regex {
    // `applicationId = "x"`, `applicationId "x"`, `applicationId("x")`, single or double quotes.
    Regex::new(&format!(r#"\b{key}\s*(?:=\s*|\(\s*)?["']([A-Za-z_][\w.]*)["']"#)).unwrap()
}

static APPLICATION_ID: LazyLock<Regex> = LazyLock::new(|| quoted("applicationId"));
static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| quoted("namespace"));
/// `debug { applicationIdSuffix = ".debug" }` (or `getByName("debug")`): the suffix the debug build installs under.
static DEBUG_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)(?:\bdebug|getByName\(\s*["']debug["']\s*\))\s*\{[^}]*?\bapplicationIdSuffix\s*(?:=\s*|\(\s*)?["']([^"']*)["']"#,
    )
    .unwrap()
});
static APP_PLUGIN: LazyLock<Regex> = LazyLock::new(|| {
    // `id("com.android.application")`, `apply plugin: 'com.android.application'`, `alias(libs.plugins.android.application)`.
    Regex::new(r#"com\.android\.application|plugins\.android\.application\b"#).unwrap()
});

/// What a build script says about an app module, or `None` when it does not apply the application plugin.
pub fn read_script(text: &str) -> Option<(Option<String>, Option<String>)> {
    let code: String = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    // A root script declares the plugin for its modules with `apply false` without applying it.
    if !code.lines().any(|l| APP_PLUGIN.is_match(l) && !l.contains("apply false")) {
        return None;
    }
    let first = |re: &Regex| re.captures(&code).map(|c| c[1].to_owned());
    let (id, namespace) = (first(&APPLICATION_ID), first(&NAMESPACE));
    // shortcut: only the debug build type's plain suffix; product flavors' ids are not read, when needed ask `aapt2 dump badging`.
    let id = match first(&DEBUG_SUFFIX).filter(|s| !s.is_empty()) {
        Some(suffix) => id.or_else(|| namespace.clone()).map(|base| base + &suffix),
        None => id,
    };
    Some((id, namespace))
}

/// The folder `dir` is a Gradle module of: the nearest one up to `root` with a `settings.gradle(.kts)` (Flutter and
/// React Native keep theirs in `android/`), else `root`.
fn gradle_root(dir: &Path, root: &Path) -> PathBuf {
    let has_settings = |d: &Path| ["settings.gradle.kts", "settings.gradle"].iter().any(|f| d.join(f).is_file());
    dir.ancestors().take_while(|d| d.starts_with(root)).find(|d| has_settings(d)).unwrap_or(root).to_path_buf()
}

/// The application modules under `root`, by Gradle path (relative to the Gradle project they belong to).
pub fn app_modules(root: &Path) -> Vec<AppModule> {
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<AppModule>) {
    for script in ["build.gradle.kts", "build.gradle"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(script)) {
            if let Some((application_id, namespace)) = read_script(&text) {
                let rel = dir.strip_prefix(gradle_root(dir, root)).unwrap_or(dir);
                let path = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join(":");
                out.push(AppModule {
                    dir: dir.to_path_buf(),
                    path: format!(":{path}"),
                    application_id,
                    namespace,
                    variant: None,
                });
            }
            break;
        }
    }
    if depth >= DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !SKIPPED.iter().any(|s| e.file_name() == *s))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for sub in dirs {
        walk(root, &sub, depth + 1, out);
    }
}

/// The detected "Android App" configuration of `module`: it builds the debug variant with the project's Gradle
/// (its wrapper when it has one), installs it and starts its launcher activity.
pub fn run_config(root: &Path, module: &AppModule) -> Option<ide_run::RunConfig> {
    let package = module.package()?;
    let mut params = crate::runtypes::Params::new();
    params.insert("module".into(), module.path.clone());
    params.insert("package".into(), package.to_owned());
    params.insert("variant".into(), module.variant.clone().unwrap_or_else(|| "debug".into()));
    params.insert("launch".into(), "default".into());
    let gradle = gradle_root(&module.dir, root);
    if gradle != root {
        params.insert("projectDir".into(), gradle.display().to_string());
    }
    let wrapper = gradle.join("gradlew").is_file();
    params.insert("wrapper".into(), wrapper.to_string());
    let config = ide_run::RunConfig {
        id: format!("android:{}", module.path),
        name: module.name().to_owned(),
        kind: "android".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(gradle.into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    Some(crate::runtypes::type_for("android")?.apply(config, params))
}

/// The detected configurations of the app modules under `root`. What the last Gradle sync reported (`synced`) wins over
/// the scripts: the selected variant with its application id, and modules whose plugin a convention plugin applies.
pub fn run_configs(root: &Path, synced: &[AndroidModule]) -> Vec<ide_run::RunConfig> {
    let mut modules = app_modules(root);
    for reported in synced.iter().filter(|m| m.kind == "application") {
        let dir = PathBuf::from(&reported.dir);
        let at = modules.iter().position(|m| m.dir == dir).unwrap_or_else(|| {
            let (application_id, namespace) = (None, reported.namespace.clone());
            modules.push(AppModule { dir, path: reported.path.clone(), application_id, namespace, variant: None });
            modules.len() - 1
        });
        let module = &mut modules[at];
        module.application_id = reported.application_id.clone().or(module.application_id.take());
        module.variant = Some(reported.selected.clone()).filter(|v| !v.is_empty());
    }
    modules.iter().filter_map(|m| run_config(root, m)).collect()
}

/// A row of Select Build Variant: the variant and the modules (Gradle paths) it is chosen for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    variant: String,
    modules: Vec<String>,
    /// Every one of them uses it now.
    selected: bool,
}

/// The variants several modules have, for all of them at once, then the variants of each module.
fn choices(modules: &[AndroidModule]) -> Vec<Choice> {
    let choice = |variant: &str, of: Vec<&AndroidModule>| Choice {
        variant: variant.to_owned(),
        selected: of.iter().all(|m| m.selected == variant),
        modules: of.iter().map(|m| m.path.clone()).collect(),
    };
    let mut out: Vec<Choice> = Vec::new();
    for variant in modules.iter().flat_map(|m| &m.variants) {
        let having: Vec<_> = modules.iter().filter(|m| m.variants.iter().any(|v| v.name == variant.name)).collect();
        if having.len() > 1 && !out.iter().any(|c| c.variant == variant.name) {
            out.push(choice(&variant.name, having));
        }
    }
    out.extend(modules.iter().flat_map(|m| m.variants.iter().map(move |v| choice(&v.name, vec![m]))));
    out
}

/// Select Build Variant: a list of the variants the last Gradle sync reported. The choice is kept in the project's
/// settings, which marks that variant's source folders and gives the run configurations its task and application id.
pub fn select_variant(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.backend().call(cx, |host, w| async move { ops::build::android_modules(&host, &w).await });
    cx.spawn_in(window, async move |this, cx| {
        let modules = task.await;
        this.update_in(cx, |ws, window, cx| {
            let choices = choices(&modules.unwrap_or_default());
            if choices.is_empty() {
                let text = "No Android build variants. Reload the Gradle projects to read them.";
                return ws.notify(Level::Info, crate::locale::text(text).to_string(), cx);
            }
            let items = choices.iter().map(|c| {
                let section = match &c.modules[..] {
                    [module] => module.clone(),
                    _ => crate::locale::text("All modules").to_string(),
                };
                let item = Item::new(c.variant.clone()).section(section).any_case();
                if c.selected { item.icon("check").detail(crate::locale::text("Selected")) } else { item }
            });
            let (items, me) = (items.collect(), cx.weak_entity());
            let pick = move |picked, _: &mut Window, cx: &mut App| {
                let Picked::Item(i) = picked else { return };
                me.update(cx, |ws, cx| save_variant(ws, choices[i].clone(), cx)).ok();
            };
            ws.chooser().clone().update(cx, |c, cx| {
                let (title, hint) = (crate::locale::text("Select Build Variant"), crate::locale::text("Build variant"));
                c.show(title, hint, items, false, pick, window, cx)
            });
        })
        .ok();
    })
    .detach();
}

fn save_variant(ws: &mut Workspace, choice: Choice, cx: &mut Context<Workspace>) {
    let task = ws.backend().call(cx, move |host, w| async move {
        let mut chosen = host.project(&w)?.settings.effective().languages.android.build_variants;
        chosen.extend(choice.modules.into_iter().map(|m| (m, choice.variant.clone())));
        let value = serde_json::to_string(&chosen).map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
        let scope = ide_workspace::SettingsScope::Project;
        ops::project::settings_set(&host, &w, scope, "languages.android.buildVariants".into(), value).map(drop)
    });
    cx.spawn(async move |this, cx| {
        if let Err(e) = task.await {
            this.update(cx, |ws, cx| ws.notify(Level::Error, e.message, cx)).ok();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_script_applying_the_application_plugin_names_its_ids() {
        let kts = r#"
plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
}
android {
    namespace = "com.example.app"
    defaultConfig {
        applicationId = "com.example.app.demo"
        // applicationId = "com.example.old"
    }
}"#;
        assert_eq!(read_script(kts), Some((Some("com.example.app.demo".into()), Some("com.example.app".into()))));
        let groovy = "apply plugin: 'com.android.application'\nandroid { defaultConfig { applicationId 'org.demo' } }";
        assert_eq!(read_script(groovy), Some((Some("org.demo".into()), None)));
        let library = r#"plugins { id("com.android.library") }
android { namespace = "com.example.lib" }"#;
        assert_eq!(read_script(library), None, "a library is not an app");
    }

    fn synced(path: &str, dir: &Path, variants: &[&str], selected: &str, id: Option<&str>) -> AndroidModule {
        let variants: Vec<_> =
            variants.iter().map(|v| serde_json::json!({ "name": v, "buildType": "debug", "flavors": [] })).collect();
        serde_json::from_value(serde_json::json!({
            "path": path, "dir": dir, "kind": if id.is_some() { "application" } else { "library" },
            "variants": variants, "selected": selected, "applicationId": id,
        }))
        .unwrap()
    }

    #[test]
    fn a_synced_module_runs_its_selected_variant_under_its_application_id() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        let script = "plugins { id 'com.android.application' }\nandroid { defaultConfig { applicationId 'org.demo' } }";
        std::fs::write(app.join("build.gradle"), script).unwrap();
        let read = |modules: &[AndroidModule]| -> Vec<(String, String, String)> {
            let configs = run_configs(dir.path(), modules);
            let param = |c: &ide_run::RunConfig, key: &str| c.extras.params.get(key).cloned().unwrap_or_default();
            configs.iter().map(|c| (c.id.clone(), param(c, "variant"), param(c, "package"))).collect()
        };
        let row = |id: &str, variant: &str, package: &str| (id.to_owned(), variant.to_owned(), package.to_owned());
        assert_eq!(read(&[]), [row("android::app", "debug", "org.demo")]);
        let modules = [
            synced(":app", &app, &["freeDebug", "paidDebug"], "paidDebug", Some("org.demo.paid")),
            synced(":wear", &dir.path().join("wear"), &["debug"], "debug", Some("org.demo.wear")),
            synced(":core", &dir.path().join("core"), &["debug"], "debug", None),
        ];
        let expected =
            [row("android::app", "paidDebug", "org.demo.paid"), row("android::wear", "debug", "org.demo.wear")];
        assert_eq!(read(&modules), expected);
    }

    #[test]
    fn variants_several_modules_have_are_offered_for_all_of_them_first() {
        let dir = Path::new("/p");
        let modules = [
            synced(":app", dir, &["freeDebug", "debug"], "freeDebug", Some("a")),
            synced(":core", dir, &["debug"], "debug", None),
        ];
        let rows = choices(&modules);
        let rows: Vec<_> = rows.iter().map(|c| (c.variant.as_str(), c.modules.join(" "), c.selected)).collect();
        let expected = [
            ("debug", ":app :core".to_owned(), false),
            ("freeDebug", ":app".to_owned(), true),
            ("debug", ":app".to_owned(), false),
            ("debug", ":core".to_owned(), true),
        ];
        assert_eq!(rows, expected);
    }

    #[test]
    fn the_debug_suffix_joins_the_application_id() {
        let kts = r#"plugins { id("com.android.application") }
android {
    namespace = "com.example.app"
    defaultConfig { applicationId = "com.example.app" }
    buildTypes {
        release { isMinifyEnabled = true }
        debug { applicationIdSuffix = ".debug" }
    }
}"#;
        assert_eq!(read_script(kts), Some((Some("com.example.app.debug".into()), Some("com.example.app".into()))));
        let release_only = "plugins { id 'com.android.application' }\nandroid { defaultConfig { applicationId 'a.b' }\nbuildTypes { release { applicationIdSuffix '.x' } } }";
        assert_eq!(read_script(release_only), Some((Some("a.b".into()), None)));
    }

    #[test]
    fn a_module_in_android_uses_the_settings_folder_and_its_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("android/settings.gradle", "include ':app'");
        write("android/gradlew", "");
        write(
            "android/app/build.gradle",
            "apply plugin: 'com.android.application'\nandroid { defaultConfig { applicationId 'org.demo' } }",
        );
        let modules = app_modules(dir.path());
        assert_eq!(modules[0].path, ":app");
        let config = run_config(dir.path(), &modules[0]).unwrap();
        assert_eq!(config.cwd.as_ref().map(|c| c.0.clone()), Some(dir.path().join("android")));
        assert_eq!(config.extras.params.get("projectDir"), Some(&dir.path().join("android").display().to_string()));
        assert_eq!(config.extras.params.get("wrapper").map(String::as_str), Some("true"));
    }

    #[test]
    fn modules_are_found_by_their_gradle_path() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("settings.gradle.kts", "include(\":app\", \":feature:demo\", \":lib\")");
        write("build.gradle.kts", "plugins {\n    alias(libs.plugins.android.application) apply false\n}");
        write(
            "app/build.gradle.kts",
            "plugins { id(\"com.android.application\") }\nandroid { namespace = \"com.example.app\" }",
        );
        write(
            "feature/demo/build.gradle",
            "plugins { id 'com.android.application' }\nandroid { defaultConfig { applicationId \"com.example.demo\" } }",
        );
        write("lib/build.gradle.kts", "plugins { id(\"com.android.library\") }");
        write("app/build/intermediates/build.gradle", "plugins { id 'com.android.application' }");
        let modules = app_modules(dir.path());
        let found: Vec<(&str, Option<&str>)> = modules.iter().map(|m| (m.path.as_str(), m.package())).collect();
        assert_eq!(found, [(":app", Some("com.example.app")), (":feature:demo", Some("com.example.demo"))]);
        assert_eq!(modules[1].name(), "demo");
    }
}
