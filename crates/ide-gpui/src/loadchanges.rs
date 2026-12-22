//! Load Maven Changes and Load Gradle Changes above a build file whose saved change left the imported project behind.

use crate::editor::DocView;
use gpui_kit::*;
use ide_build::BuildTool;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The build files of one window that changed since the last reload, by tool. The Maven and Gradle windows fill it.
#[derive(Default)]
pub struct LoadChanges {
    maven: HashMap<PathBuf, Option<String>>,
    gradle: HashMap<PathBuf, Option<String>>,
}

/// A click on the banner's button: the reload to run, of one Gradle build.
pub struct LoadRequested(pub BuildTool, pub Option<String>);

impl EventEmitter<LoadRequested> for LoadChanges {}

impl LoadChanges {
    /// The files of `tool` that offer the reload, each with the folder of its Gradle build.
    pub fn set(&mut self, tool: BuildTool, files: HashMap<PathBuf, Option<String>>, cx: &mut Context<Self>) {
        let own = if tool == BuildTool::Maven { &mut self.maven } else { &mut self.gradle };
        if *own != files {
            *own = files;
            cx.notify();
        }
    }

    pub fn of(&self, path: &Path) -> Option<(BuildTool, Option<String>)> {
        let maven = self.maven.get(path).map(|dir| (BuildTool::Maven, dir.clone()));
        maven.or_else(|| self.gradle.get(path).map(|dir| (BuildTool::Gradle, dir.clone())))
    }
}

/// Whether an editor of `path` can show the banner.
pub fn applies(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name == "pom.xml" || name.ends_with(".gradle") || name.ends_with(".gradle.kts")
}

pub fn banner(changes: &Entity<LoadChanges>, path: &Path, cx: &mut Context<DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let (tool, dir) = changes.read(cx).of(path)?;
    let (icon, label) = match tool {
        BuildTool::Maven => ("maven-load-changes", "Load Maven Changes"),
        BuildTool::Gradle => ("gradle-load-changes", "Load Gradle Changes"),
    };
    let p = *crate::theme::palette(cx);
    let changes = changes.clone();
    Some(
        div()
            .debug_selector(|| "load-changes-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::icons::icon(icon, crate::theme::metrics::ICON, cx))
            .child(div().flex_1().child("Build files changed since the last reload"))
            .child(
                Button::new("load-changes")
                    .debug_selector(|| "load-changes".into())
                    .small()
                    .label(label)
                    .on_click(move |_, _, cx| changes.update(cx, |_, cx| cx.emit(LoadRequested(tool, dir.clone())))),
            )
            .into_any_element(),
    )
}
