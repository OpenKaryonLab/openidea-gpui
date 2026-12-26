//! Load Maven Changes, Load Gradle Changes and Load sbt Changes above a build file whose saved change left the imported project behind.

use crate::editor::DocView;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadTool {
    Maven,
    Gradle,
    Sbt,
}

/// The build files of one window that changed since the last reload, by tool. The tools' windows fill it.
#[derive(Default)]
pub struct LoadChanges {
    maven: HashMap<PathBuf, Option<String>>,
    gradle: HashMap<PathBuf, Option<String>>,
    sbt: HashMap<PathBuf, Option<String>>,
}

/// A click on the banner's button: the reload to run, of one Gradle build.
pub struct LoadRequested(pub LoadTool, pub Option<String>);

impl EventEmitter<LoadRequested> for LoadChanges {}

impl LoadChanges {
    /// The files of `tool` that offer the reload, each with the folder of its Gradle build.
    pub fn set(&mut self, tool: LoadTool, files: HashMap<PathBuf, Option<String>>, cx: &mut Context<Self>) {
        let own = match tool {
            LoadTool::Maven => &mut self.maven,
            LoadTool::Gradle => &mut self.gradle,
            LoadTool::Sbt => &mut self.sbt,
        };
        if *own != files {
            *own = files;
            cx.notify();
        }
    }

    pub fn of(&self, path: &Path) -> Option<(LoadTool, Option<String>)> {
        let all = [(LoadTool::Maven, &self.maven), (LoadTool::Gradle, &self.gradle), (LoadTool::Sbt, &self.sbt)];
        all.into_iter().find_map(|(tool, files)| files.get(path).map(|dir| (tool, dir.clone())))
    }
}

/// Whether an editor of `path` can show the banner.
pub fn applies(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let sbt_project = || path.parent().is_some_and(|d| d.file_name().is_some_and(|n| n == "project"));
    name == "pom.xml"
        || [".gradle", ".gradle.kts", ".sbt"].iter().any(|e| name.ends_with(e))
        || (name.ends_with(".scala") || name == "build.properties") && sbt_project()
}

pub fn banner(changes: &Entity<LoadChanges>, path: &Path, cx: &mut Context<DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let (tool, dir) = changes.read(cx).of(path)?;
    let (icon, label) = match tool {
        LoadTool::Maven => ("maven-load-changes", "Load Maven Changes"),
        LoadTool::Gradle => ("gradle-load-changes", "Load Gradle Changes"),
        LoadTool::Sbt => ("sbt-load-changes", "Load sbt Changes"),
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
