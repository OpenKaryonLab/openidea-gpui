//! The expui icon set and the bundled fonts, embedded from `assets/`.
//!
//! An icon whose files hold only the two standard greys is drawn as a tinted mask (`svg()`); every other one keeps
//! its own colours and is drawn as an image, the `_dark` file when the dark palette is in effect.

mod table;

use crate::theme;
use gpui_kit::{
    AnyElement, App, AssetSource, Global, IntoElement, Pixels, RenderOnce, SharedString, Styled, Window, img, px, svg,
};
use rust_embed::RustEmbed;
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(RustEmbed)]
#[folder = "assets/"]
struct Embedded;

/// The expui icon drawn where a widget of the vendored kit asks for its Lucide one.
fn kit_replacement(path: &str) -> Option<&'static str> {
    Some(match path {
        "icons/chevron-right.svg" => "ui-icons/expui/general/chevronRight.svg",
        "icons/chevron-down.svg" => "ui-icons/expui/general/chevronDown.svg",
        "icons/chevron-up.svg" => "ui-icons/expui/general/chevronUp.svg",
        "icons/chevron-left.svg" => "ui-icons/expui/general/chevronLeft.svg",
        "icons/x.svg" | "icons/close.svg" => "ui-icons/expui/general/close.svg",
        "icons/search.svg" => "ui-icons/expui/general/search.svg",
        "icons/check.svg" => "ui-icons/expui/actions/checked.svg",
        "icons/plus.svg" => "ui-icons/expui/general/add.svg",
        "icons/minus.svg" => "ui-icons/expui/general/remove.svg",
        _ => return None,
    })
}

/// The app's assets (fonts, icons), then the breakpoint dot, then the kit's own icons.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        match Embedded::get(path).or_else(|| Embedded::get(kit_replacement(path)?)) {
            Some(file) => Ok(Some(file.data)),
            None => crate::breakpoints::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        crate::breakpoints::Assets.list(path)
    }
}

const FONTS: [&str; 8] = [
    "fonts/Inter-Regular.ttf",
    "fonts/Inter-Medium.ttf",
    "fonts/Inter-SemiBold.ttf",
    "fonts/InterVariable-Italic.ttf",
    "fonts/JetBrainsMono-Regular.ttf",
    "fonts/JetBrainsMono-Bold.ttf",
    "fonts/JetBrainsMono-Italic.ttf",
    "fonts/JetBrainsMono-BoldItalic.ttf",
];

/// Makes Inter and JetBrains Mono known to the text system.
pub fn register_fonts(cx: &App) {
    let fonts = FONTS.iter().filter_map(|f| Embedded::get(f)).map(|f| f.data).collect();
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("cannot register the bundled fonts: {e}");
    }
}

/// An icon of the app's set, looked up when it is drawn.
#[derive(IntoElement)]
pub struct IconChild(pub String);

impl RenderOnce for IconChild {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        icon(&self.0, crate::theme::metrics::ICON, cx)
    }
}

/// Gutter icons are drawn as masks by the editor, so they are paths and not names.
pub const GUTTER_RUN: &str = "ui-icons/expui/gutter/run.svg";
pub const GUTTER_RUN_PASSED: &str = "ui-icons/expui/gutter/runSuccess.svg";
pub const GUTTER_RUN_FAILED: &str = "ui-icons/expui/gutter/runError.svg";
pub const GUTTER_IMPLEMENTED: &str = "ui-icons/expui/gutter/implementedMethod.svg";
pub const GUTTER_RECURSIVE: &str = "ui-icons/expui/gutter/recursiveMethod.svg";
pub const GUTTER_OVERRIDING: &str = "ui-icons/expui/gutter/overridingMethod.svg";
/// The web's `gutter-navigate`: a Python declaration's stub, or a stub's implementation.
pub const GUTTER_STUB: &str = "ui-icons/expui/general/autoscrollToSource.svg";
/// A Spring request mapping.
pub const GUTTER_ENDPOINT: &str = "ui-icons/openidea/gutter/endpoint.svg";
/// A colour of a style sheet, in that colour.
pub const GUTTER_COLOR: &str = "ui-icons/openidea/color.svg";
/// The checkbox of a Cargo feature.
pub const GUTTER_CHECKBOX: &str = "ui-icons/expui/diff/gutterCheckBox.svg";
pub const GUTTER_CHECKBOX_ON: &str = "ui-icons/expui/diff/gutterCheckBoxSelected.svg";
pub const GUTTER_BREAKPOINT: &str = "ui-icons/expui/breakpoints/breakpoint.svg";
pub const GUTTER_BULB: &str = "ui-icons/expui/codeInsight/intentionBulb.svg";
/// The execution point of the languages CLion, RustRover and Rider debug.
pub const GUTTER_NEXT_STATEMENT: &str = "ui-icons/expui/debugger/nextStatement.svg";
pub const GUTTER_BP_DISABLED: &str = "ui-icons/expui/breakpoints/breakpointDisabled.svg";
pub const GUTTER_BOOKMARK: &str = "ui-icons/expui/toolwindows/bookmarks.svg";
pub const GUTTER_BP_INVALID: &str = "ui-icons/expui/breakpoints/breakpointInvalid.svg";

const MONO_LIGHT: &str = "#6c707e";
const MONO_DARK: &str = "#ced0d6";

#[derive(Clone, Copy)]
struct Entry {
    mono: bool,
    dark: bool,
    large: bool,
}

#[derive(Default)]
struct Icons(HashMap<&'static str, Entry>);

impl Global for Icons {}

fn colours(svg: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(svg).to_ascii_lowercase();
    let mut found = Vec::new();
    for (i, _) in text.match_indices('#') {
        let run: String = text[i + 1..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if matches!(run.len(), 3 | 4 | 6 | 8) {
            found.push(format!("#{run}"));
        }
    }
    found
}

fn only(svg: &[u8], grey: &str) -> bool {
    let found = colours(svg);
    !found.is_empty() && found.iter().all(|c| c == grey)
}

fn file(base: &str, suffix: &str) -> String {
    format!("ui-icons/{base}{suffix}.svg")
}

fn entry(base: &str) -> Option<Entry> {
    let light = Embedded::get(&file(base, ""))?;
    let dark = Embedded::get(&file(base, "_dark"));
    let mono = only(&light.data, MONO_LIGHT) && dark.as_ref().is_none_or(|d| only(&d.data, MONO_DARK));
    Some(Entry { mono, dark: dark.is_some(), large: Embedded::get(&file(base, "@20x20")).is_some() })
}

/// Reads every embedded icon once and records how each is drawn.
pub fn load(cx: &mut App) {
    let map = table::NAMES.iter().filter_map(|(_, base)| entry(base).map(|e| (*base, e))).collect();
    cx.set_global(Icons(map));
}

fn base(name: &str) -> Option<&'static str> {
    let at = table::NAMES.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(table::NAMES[at].1)
}

/// Draws the icon `name`, `size` square; `tint` recolours a monochrome icon.
pub fn icon_tinted(name: &str, size: Pixels, tint: Option<gpui_kit::Hsla>, cx: &App) -> AnyElement {
    let Some((base, entry)) = base(name).and_then(|b| cx.try_global::<Icons>()?.0.get(b).map(|e| (b, *e))) else {
        return gpui_kit::div().size(size).into_any_element();
    };
    let dark = theme::is_dark(cx);
    let large = entry.large && size >= px(18.);
    let mut suffix = String::from(if large { "@20x20" } else { "" });
    if dark && !entry.mono && entry.dark {
        suffix.push_str("_dark");
    }
    let path = file(base, &suffix);
    if entry.mono {
        let color = tint.unwrap_or(theme::palette(cx).fg_icon);
        svg().path(path).size(size).flex_none().text_color(color).into_any_element()
    } else {
        img(path).size(size).flex_none().into_any_element()
    }
}

/// The file of the icon `name`, for what paints icons by path.
pub fn path(name: &str) -> Option<String> {
    base(name).map(|b| file(b, ""))
}

/// Whether `name` is an icon of the table.
pub fn known(name: &str) -> bool {
    base(name).is_some()
}

/// Draws the icon `name` in the muted icon grey.
pub fn icon(name: &str, size: Pixels, cx: &App) -> AnyElement {
    icon_tinted(name, size, None, cx)
}

/// The icon name for a file: exact name, name pattern, two-part extension, extension (`fileIconName` of the web version).
pub fn file_icon_name(file_name: &str) -> &'static str {
    let lower = file_name.to_lowercase();
    let find = |t: &'static [(&'static str, &'static str)], k: &str| {
        t.binary_search_by(|(n, _)| (*n).cmp(k)).ok().map(|at| t[at].1)
    };
    if file_name.ends_with("_test.go") && !file_name.starts_with(['_', '.']) {
        return "file-go-test";
    }
    if let Some(icon) = find(table::FILE_NAMES, &lower).or_else(|| by_pattern(&lower)) {
        return icon;
    }
    let Some(dot) = lower.rfind('.').filter(|d| *d > 0) else { return "file-text" };
    let two = lower[..dot].rfind('.').filter(|d| *d > 0).map(|d| &lower[d + 1..]);
    two.and_then(|e| find(table::EXTS, e)).or_else(|| find(table::EXTS, &lower[dot + 1..])).unwrap_or(
        if matches!(&lower[dot + 1..], "nim" | "wit" | "wat" | "sol" | "v" | "sv") {
            "file-code"
        } else {
            "file-unknown"
        },
    )
}

fn by_pattern(name: &str) -> Option<&'static str> {
    let ext = |e: &str| name.ends_with(e);
    let docker = name.starts_with("dockerfile") || name.starts_with("containerfile");
    if (docker && name[10..].starts_with(['.', '-'])) || (name.contains("compose") && (ext(".yml") || ext(".yaml"))) {
        return Some("file-docker");
    }
    if name == ".env" || name.starts_with(".env.") {
        return Some("file-dotenv");
    }
    let stem = name.split('.').next().unwrap_or("");
    if (stem == "license" || stem == "licence" || stem == "copying")
        && (name == stem || ext(".md") || ext(".txt") || ext(".rst"))
    {
        return Some("file-license");
    }
    if name.starts_with("requirements") && (ext(".txt") || ext(".in")) {
        return Some("file-requirements");
    }
    let config = (name.starts_with("tsconfig") || name.starts_with("jsconfig")) && ext(".json")
        || [".config.js", ".config.ts", ".config.mjs", ".config.cjs", ".config.mts", ".config.cts"]
            .iter()
            .any(|e| ext(e))
        || [
            ".eslintrc",
            ".prettierrc",
            ".stylelintrc",
            ".babelrc",
            ".swcrc",
            ".lintstagedrc",
            ".commitlintrc",
            ".markdownlintrc",
        ]
        .iter()
        .any(|p| name == *p || name.starts_with(&format!("{p}.")));
    config.then_some("file-config")
}

/// What a folder is for in the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderKind {
    /// An ordinary folder.
    Plain,
    /// Sources root.
    Source,
    /// Test sources root.
    Test,
    /// Resources root.
    Resources,
    /// Test resources root.
    TestResources,
    /// Excluded from the project.
    Excluded,
    /// Library folder.
    Library,
    /// A module.
    Module,
    /// A Java package.
    Package,
    /// Generated sources.
    Generated,
    /// Generated test sources.
    GeneratedTest,
}

/// Draws the icon of a folder of that kind.
pub fn folder_icon(kind: FolderKind, size: Pixels, cx: &App) -> AnyElement {
    icon(
        match kind {
            FolderKind::Plain => "folder",
            FolderKind::Source => "folder-source",
            FolderKind::Test => "folder-test",
            FolderKind::Resources => "folder-resources",
            FolderKind::TestResources => "folder-test-resources",
            FolderKind::Excluded => "folder-excluded",
            FolderKind::Library => "folder-library",
            FolderKind::Module => "module",
            FolderKind::Package => "package",
            FolderKind::Generated => "folder-generated-source",
            FolderKind::GeneratedTest => "folder-generated-test",
        },
        size,
        cx,
    )
}

/// Draws the icon of a file by its name.
pub fn file_icon(file_name: &str, size: Pixels, cx: &App) -> AnyElement {
    icon(file_icon_name(file_name), size, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_font_is_embedded_and_the_ui_italic_family_is_in_the_italic_face() {
        for f in FONTS {
            assert!(Embedded::get(f).is_some(), "{f}");
        }
        let italic = Embedded::get("fonts/InterVariable-Italic.ttf").unwrap().data;
        let family = crate::theme::UI_ITALIC_FONT.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
        assert!(italic.windows(family.len()).any(|w| w == family.as_slice()));
    }

    #[test]
    fn every_tool_window_has_its_icon() {
        for tool in crate::workspace::ToolId::ALL {
            assert!(known(tool.icon()), "{tool:?}");
        }
    }

    #[test]
    fn names_resolve_like_the_web_version() {
        assert_eq!(file_icon_name("main.rs"), "file-rust");
        assert_eq!(file_icon_name("Cargo.toml"), "file-cargo");
        assert_eq!(file_icon_name("build.gradle.kts"), "file-gradle-kts");
        assert_eq!(file_icon_name("Dockerfile"), "file-docker");
        assert_eq!(file_icon_name("docker-compose.yml"), "file-docker");
        assert_eq!(file_icon_name(".env.local"), "file-dotenv");
        assert_eq!(file_icon_name("README"), "file-readme");
        assert_eq!(file_icon_name("vite.config.ts"), "file-config");
        assert_eq!(file_icon_name("shape.gleam"), "file-gleam");
        assert_eq!(file_icon_name("tint.wgsl"), "file-wgsl");
        assert_eq!(file_icon_name("noext"), "file-text");
        assert_eq!(file_icon_name("a.zzz"), "file-unknown");
        assert_eq!(file_icon_name("x_test.go"), "file-go-test");
    }

    #[test]
    fn no_icon_paints_with_a_css_variable() {
        for (name, base) in table::NAMES {
            let svg = Embedded::get(&file(base, "")).unwrap();
            assert!(!String::from_utf8_lossy(&svg.data).contains("var(--"), "{name} paints with a CSS variable");
        }
    }

    #[test]
    fn the_thread_state_icons_have_a_dark_variant_the_loader_picks() {
        for name in ["thread-breakpoint", "thread-running", "thread-suspended"] {
            let base = base(name).unwrap();
            assert!(Embedded::get(&file(base, "_dark")).is_some(), "{name} has no _dark file");
            let e = entry(base).unwrap();
            assert!(e.dark && !e.mono, "{name} is drawn as a single-colour mask");
        }
    }

    #[test]
    fn every_name_has_its_file_and_the_tables_are_sorted() {
        for (name, base) in table::NAMES {
            assert!(Embedded::get(&file(base, "")).is_some(), "{name}: {base}");
        }
        for t in [table::NAMES, table::FILE_NAMES, table::EXTS] {
            assert!(t.windows(2).all(|w| w[0].0 < w[1].0));
        }
        for (_, icon) in table::FILE_NAMES.iter().chain(table::EXTS) {
            assert!(base(icon).is_some(), "{icon}");
        }
    }

    #[test]
    fn stripes_are_grey_masks_and_file_types_keep_colour() {
        assert!(entry("expui/toolwindows/project").unwrap().mono);
        assert!(!entry("expui/fileTypes/rust").unwrap().mono);
    }

    #[test]
    fn no_kit_icon_path_is_left_in_the_sources() {
        let skip = ["breakpoints.rs", "hints.rs", "icons.rs"];
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if !name.ends_with(".rs") || skip.contains(&name.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("\"icons/"), "{name} uses a kit icon");
        }
        for path in [
            GUTTER_IMPLEMENTED,
            GUTTER_OVERRIDING,
            GUTTER_RECURSIVE,
            GUTTER_BULB,
            GUTTER_BP_DISABLED,
            GUTTER_BP_INVALID,
            GUTTER_NEXT_STATEMENT,
        ] {
            assert!(Embedded::get(path).is_some(), "{path}");
        }
    }

    #[test]
    fn the_kit_widgets_get_expui_icons_and_the_breakpoint_dot_is_embedded() {
        let chevron = Assets.load("icons/chevron-right.svg").unwrap().unwrap();
        assert_eq!(chevron, Embedded::get("ui-icons/expui/general/chevronRight.svg").unwrap().data);
        let close = Embedded::get("ui-icons/expui/general/close.svg").unwrap().data;
        assert_eq!(Assets.load("icons/x.svg").unwrap().unwrap(), close);
        assert!(Embedded::get(GUTTER_BREAKPOINT).is_some());
    }

    #[test]
    fn the_fonts_are_embedded() {
        assert!(FONTS.iter().all(|f| Embedded::get(f).is_some()));
        assert!(Assets.load("ui-icons/expui/toolwindows/project.svg").unwrap().is_some());
    }
}
