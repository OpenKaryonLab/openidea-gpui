//! Colours, metrics and fonts of the window, of the Islands Dark and Islands Light themes.
//!
//! Views read colours through [`palette`] and sizes from [`metrics`]; the kit's own widgets read the same
//! values because both palettes are installed into gpui-component's `Theme` (see [`config`]).

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{GutterColumn, GutterStyle};
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode};
use gpui_kit::{App, FontFeatures, Global, Hsla, Rgba, Styled as _, Window, rgb, rgba};
use ide_core::settings::AppearanceSettings;
use std::rc::Rc;

/// The family the UI text uses.
pub const UI_FONT: &str = "Inter";
/// The family of the bundled italic face of Inter (the static Inter files have none, and the text system draws no slant of its own).
pub const UI_ITALIC_FONT: &str = "Inter Variable";
/// The family the editor and terminal use.
pub const CODE_FONT: &str = "JetBrains Mono";

/// OpenType features of the code font: `->`, `::` and `..` stay separate glyphs unless the user turned ligatures on.
pub fn code_features(ligatures: bool) -> FontFeatures {
    let value = u32::from(ligatures);
    FontFeatures(std::sync::Arc::new(["liga", "clig", "calt"].map(|tag| (tag.to_owned(), value)).to_vec()))
}

/// Gutter columns from the text outward: fold chevrons, change lane, icons, then the numbers at the far left.
pub const GUTTER_ORDER: [GutterColumn; 4] =
    [GutterColumn::FoldIcons, GutterColumn::Decorations, GutterColumn::Icons, GutterColumn::LineNumbers];

/// Line numbers one pixel smaller than the code, in `--fg-line-number` and `--fg-line-number-current`.
pub fn gutter_style(p: &Palette) -> GutterStyle {
    GutterStyle::default()
        .with_line_number_color(p.line_number)
        .with_active_line_number_color(p.line_number_current)
        .with_line_number_font_size(crate::viewopts::code_size() - gpui_kit::px(1.))
}

thread_local! {
    static CODE_LINE_HEIGHT: std::cell::Cell<f32> = const { std::cell::Cell::new(22.) };
    static CODE_FONT_IN_USE: std::cell::RefCell<(gpui_kit::SharedString, f32)> =
        const { std::cell::RefCell::new((gpui_kit::SharedString::new_static(CODE_FONT), DEFAULT_CODE_FONT_SIZE)) };
    static UI_FONT_IN_USE: std::cell::RefCell<(gpui_kit::SharedString, f32)> =
        const { std::cell::RefCell::new((gpui_kit::SharedString::new_static(UI_FONT), DEFAULT_UI_FONT_SIZE)) };
    static COMPACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZOOM: std::cell::Cell<u32> = const { std::cell::Cell::new(100) };
    static GENERATION: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static STORING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STORED: std::cell::RefCell<Vec<futures::channel::oneshot::Sender<()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Counts the palettes installed; views that cache colours compare it to know the theme changed.
pub fn generation() -> u32 {
    GENERATION.get()
}

/// The UI text size of the theme, and the range of `appearance.uiFontSize` (web: `LIMITS.uiFontSize`).
pub const DEFAULT_UI_FONT_SIZE: f32 = 13.;
pub const UI_FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=18.0;

/// The editor text size of the theme, and the range of `editor.fontSize`.
pub const DEFAULT_CODE_FONT_SIZE: f32 = 13.;

pub(crate) fn code_line_height() -> f32 {
    CODE_LINE_HEIGHT.get()
}

pub const CODE_FONT_SIZES: std::ops::RangeInclusive<f32> = 6.0..=72.0;

/// The editor font family and size in effect (`editor.fontFamily`, `editor.fontSize`); UI thread only.
pub fn code_font() -> (gpui_kit::SharedString, f32) {
    CODE_FONT_IN_USE.with_borrow(Clone::clone)
}

/// The UI font family and size in effect; read by the UI thread only.
pub fn ui_font() -> (gpui_kit::SharedString, f32) {
    UI_FONT_IN_USE.with_borrow(Clone::clone)
}

/// The IDE zoom range in percent, as the web's `ZOOM_STEPS`.
pub const MIN_ZOOM: u32 = 50;
pub const MAX_ZOOM: u32 = 300;

/// The IDE zoom in percent (`appearance.zoom`); read by the UI thread only.
pub fn zoom() -> u32 {
    ZOOM.get()
}

/// Whether compact mode (`appearance.compactMode`) is on; read by the UI thread only.
pub fn compact() -> bool {
    COMPACT.get()
}

/// Sizes of the default density; the heights that differ follow compact mode.
pub mod metrics {
    use gpui_kit::{Pixels, px};

    fn dense(normal: f32, compact: f32) -> Pixels {
        px(if super::compact() { compact } else { normal })
    }

    /// Title bar height.
    pub fn titlebar() -> Pixels {
        dense(43., 32.)
    }
    /// Change lane beside the diff viewer (`cm.ts` overview, 12 px).
    pub const OVERVIEW_LANE: Pixels = px(12.);
    /// Dropdown widgets in the title bar.
    pub fn toolbar_widget() -> Pixels {
        dense(30., 26.)
    }
    /// Icon buttons of the title bar.
    pub fn titlebar_button() -> Pixels {
        dense(30., 26.)
    }
    /// Tool window stripe button.
    pub fn stripe_button() -> Pixels {
        dense(30., 24.)
    }
    /// Padding around the stripe buttons.
    pub const STRIPE_PAD: Pixels = px(5.);
    pub fn stripe_width() -> Pixels {
        stripe_button() + STRIPE_PAD + island_gap()
    }
    pub const STRIPE_TOP: Pixels = px(3.);
    pub const STRIPE_SPACING: Pixels = px(10.);
    pub const STRIPE_BADGE_OFFSET: Pixels = px(-2.);
    pub const COUNTER_HEIGHT: Pixels = px(14.);
    pub const COUNTER_PADDING: Pixels = px(3.);
    pub const COUNTER_FONT: Pixels = px(10.);
    pub const LOG_WIDTH: Pixels = px(420.);
    pub const LOG_HEIGHT: Pixels = px(360.);
    /// Tool window and editor tab strip header.
    pub fn header() -> Pixels {
        dense(40., 32.)
    }
    /// One editor tab.
    pub fn tab() -> Pixels {
        dense(28., 24.)
    }
    /// Tree and list rows.
    pub fn row() -> Pixels {
        dense(24., 22.)
    }
    /// Status bar.
    pub fn statusbar() -> Pixels {
        dense(32., 24.)
    }
    /// Text fields and buttons.
    pub fn control() -> Pixels {
        dense(28., 24.)
    }
    /// Gap between the islands.
    pub fn island_gap() -> Pixels {
        dense(6., 4.)
    }
    /// Corner radius of the islands.
    pub fn island_radius() -> Pixels {
        dense(10., 8.)
    }
    /// Corner radius of popups and menus.
    pub const POPUP_RADIUS: Pixels = px(8.);
    /// Corner radius of dialogs.
    pub const DIALOG_RADIUS: Pixels = px(10.);
    pub fn banner_height() -> Pixels {
        dense(39., 32.)
    }
    pub const BANNER_INSET: Pixels = px(6.);
    pub const BANNER_PADDING: Pixels = px(16.);
    pub const BANNER_GAP: Pixels = px(10.);
    pub const TAB_INSET: Pixels = px(6.);
    pub const TAB_GAP: Pixels = px(4.);
    pub const TAB_CLOSE: Pixels = px(16.);
    pub const TREE_TOP: Pixels = px(4.);
    pub const GUTTER_GAP: Pixels = px(3.);
    pub const INSPECTION_GAP: Pixels = px(6.);
    pub const INSPECTION_ARROW: Pixels = px(18.);
    /// Corner radius of tabs; compact mode keeps it.
    pub const TAB_RADIUS: Pixels = px(6.);
    /// Corner radius of toolbar and title bar buttons.
    pub fn toolbar_button_radius() -> Pixels {
        dense(6., 4.)
    }
    /// Corner radius of controls.
    pub fn control_radius() -> Pixels {
        dense(4., 3.)
    }
    /// Corner radius of tooltips.
    pub const TOOLTIP_RADIUS: Pixels = px(6.);
    /// Indent per tree level.
    pub const TREE_INDENT: Pixels = px(20.);
    /// Base text size: `appearance.uiFontSize` while "Use custom font" is on, else 13.
    pub fn fs_ui() -> Pixels {
        px(super::ui_font().1)
    }
    /// Small text (stripe labels, secondary text), one point under [`fs_ui`].
    pub fn fs_small() -> Pixels {
        px(super::ui_font().1 - 1.)
    }
    /// Tiny text, two points under [`fs_ui`].
    pub fn fs_tiny() -> Pixels {
        px(super::ui_font().1 - 2.)
    }
    /// Editor text size (`editor.fontSize`), before the editor zoom.
    pub fn fs_code() -> Pixels {
        px(super::code_font().1)
    }
    /// Editor line height.
    pub const LH_CODE: Pixels = px(22.);
    /// Icon edge in rows, tabs and buttons.
    pub const ICON: Pixels = px(16.);
    /// Icon edge on the stripes.
    pub const ICON_STRIPE: Pixels = px(20.);
}

fn h(v: u32) -> Hsla {
    rgb(v).into()
}

fn ha(v: u32) -> Hsla {
    rgba(v).into()
}

macro_rules! palette {
    ($($(#[$doc:meta])* $f:ident: $d:expr, $l:expr;)*) => {
        /// Every colour of one theme; [`palette`] returns the one in effect.
        #[derive(Clone, Copy, Debug)]
        pub struct Palette {
            $($(#[$doc])* pub $f: Hsla,)*
        }

        impl Palette {
            /// The Islands Dark (`true`) or Islands Light palette.
            pub fn of(dark: bool) -> Palette {
                if dark { Palette { $($f: $d,)* } } else { Palette { $($f: $l,)* } }
            }
        }
    };
}

palette! {
    /// Window, stripes and status bar background (`--bg-frame`).
    frame: h(0x26282c), h(0xe9eaee);
    /// Editor, tree and tool window background (`--bg-island`).
    island: h(0x191a1c), h(0xffffff);
    /// Raised surfaces (`--bg-elev`).
    elev: h(0x212326), h(0xf7f8f9);
    /// Menus and popups (`--bg-popup`).
    popup: h(0x26282c), h(0xffffff);
    /// Dialogs (`--bg-dialog`).
    dialog: h(0x191a1c), h(0xf7f8f9);
    /// Dimming behind dialogs (`--bg-scrim`).
    scrim: ha(0x00000073), ha(0x00000029);
    /// Hovered rows and buttons (`--bg-hover`).
    hover: h(0x2e2f30), h(0xededed);
    /// Selected tree and list row (`--bg-tree-selected`).
    selected: h(0x2a4371), h(0xd0dffe);
    /// Selected row of a tree without focus (`--bg-tree-selected-inactive`).
    selected_inactive: h(0x33353b), h(0xe9eaee);
    /// Active editor tab (`--bg-tab-selected`).
    tab_selected: h(0x233558), h(0xe3ebfe);
    /// Border of the active editor tab.
    tab_selected_border: h(0x2e4d89), h(0xa7c5ff);
    /// Hovered editor tab and tool button (`--bg-tab-hover`).
    tab_hover: ha(0xffffff17), ha(0x00000012);
    /// Control surface (`--bg-control`).
    control: h(0x26282c), h(0xffffff);
    /// Hovered control surface (`--bg-control-hover`).
    control_hover: h(0x33353b), h(0xf7f8f9);
    /// Hovered stripe button (`--bg-stripe-hover`).
    stripe_hover: ha(0xffffff17), ha(0x00000012);
    /// Open tool window stripe button (`--bg-stripe-selected`).
    stripe_selected: ha(0xffffff29), ha(0x00000020);
    /// Hovered toolbar button (`--bg-toolbar-hover`).
    toolbar_hover: ha(0xffffff17), ha(0x00000012);
    /// Tooltip background (`--bg-tooltip`).
    tooltip_bg: h(0x33353b), h(0xffffff);
    /// Tooltip text (`--fg-tooltip`).
    tooltip_fg: h(0xd1d3d9), h(0x000000);
    /// Tooltip border (`--border-tooltip`).
    tooltip_border: h(0x33353b), h(0xd1d3d9);
    /// Counter badge background (`--bg-counter`).
    counter_bg: h(0x73767c), h(0x8b8e94);
    /// Counter badge text (`--fg-counter`).
    counter_fg: h(0x000000), h(0xffffff);
    /// Dividers (`--border`).
    border: h(0x26282c), h(0xe9eaee);
    /// Border of popups and fields (`--border-popup`).
    border_popup: h(0x33353b), h(0xd1d3d9);
    /// Border of buttons and windows (`--border-strong`).
    border_strong: h(0x40434a), h(0xd1d3d9);
    /// Outline of the editor and tool window islands (`--border-island`); the built-in themes draw none.
    border_island: ha(0), ha(0);
    /// Headings (`--fg-strong`).
    fg_strong: h(0xdfe1e5), h(0x000000);
    /// Primary text (`--fg`).
    fg: h(0xd1d3d9), h(0x000000);
    /// Secondary text (`--fg-secondary`).
    fg_secondary: h(0x9fa2a8), h(0x5f6269);
    /// Status bar text (`--fg-muted`).
    fg_muted: h(0x8c8f95), h(0x6c707e);
    /// Hints (`--fg-subtle`).
    fg_subtle: h(0x73767c), h(0x73767c);
    /// Disabled text (`--fg-faint`).
    fg_faint: h(0x5f6269), h(0x9fa2a8);
    /// Monochrome icons (`--fg-icon`).
    fg_icon: h(0xced0d6), h(0x6c707e);
    /// Stripe labels (`--fg-stripe-label`).
    fg_stripe_label: h(0x9fa2a8), h(0x5f6269);
    /// Accent (`--accent`).
    accent: h(0x3871e1), h(0x3871e1);
    /// Text on the accent colour (`--fg-stripe-selected-active`).
    on_accent: h(0xffffff), h(0xffffff);
    /// Links (`--link`).
    link: h(0x71a1fe), h(0x2f5eb9);
    /// Matched letters of the completion list (`--fg-completion-match`).
    completion_match: h(0x538af9), h(0x2f5eb9);
    /// Errors (`--danger`).
    danger: h(0xf57e84), h(0xc54e58);
    /// Warnings (`--warning`).
    warning: h(0xd59637), h(0xa56906);
    /// Success (`--success`).
    success: h(0x6db083), h(0x338555);
    /// Information (`--info`).
    info: h(0x548af7), h(0x3871e1);
    /// Info balloon background.
    feedback_info: h(0x233558), h(0xf7f8ff);
    /// Error balloon background.
    feedback_error: h(0x56272b), h(0xfff6f5);
    /// Warning balloon background.
    feedback_warning: h(0x44321d), h(0xfff6e9);
    /// Success balloon background.
    feedback_success: h(0x203b2a), h(0xf5faf3);
    /// Info balloon border.
    feedback_info_border: h(0x2e4d89), h(0xbdd3ff);
    /// Error balloon border.
    feedback_error_border: h(0x80383e), h(0xffc4c5);
    /// Warning balloon border.
    feedback_warning_border: h(0x694820), h(0xf4cd9a);
    /// Success balloon border.
    feedback_success_border: h(0x29583c), h(0xbbdbc2);
    /// Modified files (`--vcs-modified`).
    vcs_modified: h(0x70aeff), h(0x0033b3);
    /// Added files (`--vcs-added`).
    vcs_added: h(0x73bd79), h(0x067d17);
    /// Deleted files (`--vcs-deleted`).
    vcs_deleted: h(0x6f737a), h(0x6c707e);
    /// Changed lines on the diff lane (`--diff-modified-stripe`).
    diff_modified_stripe: h(0x43698d), h(0xb6d2f2);
    /// Added lines on the diff lane (`--diff-inserted-stripe`).
    diff_inserted_stripe: h(0x447152), h(0xaadeaa);
    /// Removed lines on the diff lane (`--diff-deleted-stripe`).
    diff_deleted_stripe: h(0x656e76), h(0xc8c8c8);
    /// Untracked files (`--vcs-untracked`).
    vcs_untracked: h(0xe88f89), h(0xb23247);
    /// Ignored files (`--vcs-ignored`).
    vcs_ignored: h(0xd69a6b), h(0x8c4f00);
    /// Files in conflict (`--vcs-conflict`).
    vcs_conflict: h(0xde6a66), h(0xde1b2e);
    /// Editor text (`--fg-editor`).
    editor_fg: h(0xbcbec4), h(0x080808);
    /// Caret (`--caret`).
    caret: h(0xced0d6), h(0x000000);
    /// Line of the caret (`--bg-current-line`).
    current_line: h(0x1f2024), h(0xf5f8fe);
    /// Current rows of a striped data grid (`--bg-grid-row-hover`).
    grid_row_hover: h(0x26282c), h(0xedf5fc);
    /// Strongest Table Color Mapping wash of the lowest value (`--db-heatmap-low`).
    heatmap_low: ha(0x57965c70), ha(0x36965099);
    /// Strongest Table Color Mapping wash of the highest value (`--db-heatmap-high`).
    heatmap_high: ha(0xbd575770), ha(0xe46c7899);
    /// Line numbers (`--fg-line-number`).
    line_number: h(0x4b5059), h(0xaeb3c2);
    /// Number of the caret line (`--fg-line-number-current`).
    line_number_current: h(0xa1a3ab), h(0x767a8a);
    /// Gutter border (`--border-gutter`).
    border_gutter: h(0x26282c), h(0xebecf0);
    /// Indent guides (`--border-indent-guide`).
    indent_guide: h(0x323438), h(0xebecf0);
    /// Selection in the focused editor (`--bg-editor-selection`).
    selection: h(0x214283), h(0xa6d2ff);
    /// Selection in an editor without focus.
    selection_inactive: h(0x1d3460), h(0xc9e3ff);
    /// Matching brace (`--bg-matched-brace`).
    matched_brace: h(0x43454a), h(0x93d9d9);
    /// Identifier under the caret, read access.
    identifier_read: h(0x373b39), h(0xedebfc);
    /// Identifier under the caret, write access.
    identifier_write: h(0x402f33), h(0xfce8f4);
    /// Text search result (`--bg-text-search-result`).
    search_result: h(0x114957), h(0xfcd47e);
    /// Find match (`--bg-search-match`).
    search_match: h(0xba9752), h(0xfee6b1);
    /// Current find match.
    search_match_current: h(0xf2c55c), h(0xfcd47e);
    /// Folded code placeholder (`--bg-fold-placeholder`).
    fold_placeholder: h(0x393b40), h(0xe9f5e6);
    /// Inlay hint text (`--fg-inlay`).
    inlay_fg: h(0x868a91), h(0x73767c);
    /// Inlay hint background (`--bg-inlay`).
    inlay_bg: h(0x393b40), ha(0x00000012);
    /// Line the debugger stopped at (`--bg-debug-line`).
    debug_line: h(0x2a5091), h(0xd4e2ff);
    /// Line with a breakpoint (`--bg-breakpoint-line`).
    breakpoint_line: h(0x40252b), h(0xfaeae6);
    /// Error underline (`--wave-error`).
    wave_error: h(0xfa6675), h(0xf50000);
    /// Warning underline (`--wave-warning`).
    wave_warning: h(0xf2c55c), h(0xf2bf57);
    /// Changed lines in the gutter.
    gutter_modified: h(0x375fad), h(0x88adf7);
    /// Added lines in the gutter.
    gutter_added: h(0x549159), h(0x7fc784);
    /// Deleted lines in the gutter.
    gutter_deleted: h(0x868a91), h(0x767a8a);
    /// Scrollbar thumb (`--scrollbar-thumb`).
    scrollbar: ha(0xffffff33), ha(0x00000033);
    /// Hovered scrollbar thumb.
    scrollbar_hover: ha(0xffffff59), ha(0x00000080);
    /// Red of the run console.
    ansi_red: h(0xf0524f), h(0xe5372a);
    /// Green of the run console.
    ansi_green: h(0x5c962c), h(0x367a29);
    /// Blue of the run console.
    ansi_blue: h(0x3993d4), h(0x3866d1);
    /// Rainbow brackets by depth (`--syn-bracket-1..5`).
    bracket_1: h(0xe8c25b), h(0x0431fa);
    bracket_2: h(0xd78bd6), h(0x319331);
    bracket_3: h(0x4ea7f0), h(0x7b3814);
    bracket_4: h(0x6fc28b), h(0xa3157f);
    bracket_5: h(0xe5906f), h(0x00737d);
    /// Rainbow indent guides by level (`--syn-rainbow-1..5`).
    rainbow_1: h(0x6fafbd), h(0x9b3b6a);
    rainbow_2: h(0xd79b6e), h(0x114d77);
    rainbow_3: h(0x9fbf6b), h(0x9c6a2c);
    rainbow_4: h(0xc98bc6), h(0x005910);
    rainbow_5: h(0x8e9cf0), h(0xbc5150);
}

impl Global for Palette {}

/// The built-in themes as the web's `BUILTIN_THEMES`: id, label and whether it is dark.
pub const BUILTIN_THEMES: [(&str, &str, bool); 5] = [
    ("light", "Islands Light", false),
    ("dark", "Islands Dark", true),
    ("dark-hc", "High Contrast", true),
    ("solarized-light", "Solarized Light", false),
    ("solarized-dark", "Solarized Dark", true),
];

/// The built-in theme `id` names, or the Islands theme of its kind for an unknown id (a plugin theme
/// falls back to its base, as on the web).
pub fn builtin(id: &str) -> (&'static str, &'static str, bool) {
    BUILTIN_THEMES.iter().copied().find(|t| t.0 == id).unwrap_or(if id.starts_with("dark") {
        BUILTIN_THEMES[1]
    } else {
        BUILTIN_THEMES[0]
    })
}

/// Mixes `by` (0–1) of `with` into `base`, as CSS `color-mix(in srgb, with by%, base)`.
fn mix(base: Hsla, with: Hsla, by: f32) -> Hsla {
    let (a, b) = (Rgba::from(base), Rgba::from(with));
    Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: 1. }.into()
}

/// The roles of a Solarized palette.
struct Solarized {
    bg: u32,
    panel: u32,
    popup: u32,
    fg: u32,
    hover: u32,
    selection: u32,
    editor_selection: u32,
}

const YELLOW: u32 = 0xb58900;
const ORANGE: u32 = 0xcb4b16;
const RED: u32 = 0xdc322f;
const MAGENTA: u32 = 0xd33682;
const BLUE: u32 = 0x268bd2;
const CYAN: u32 = 0x2aa198;
const GREEN: u32 = 0x859900;

fn solarized(dark: bool) -> Palette {
    let s = if dark {
        Solarized {
            bg: 0x002b36,
            panel: 0x073642,
            popup: 0x073642,
            fg: 0x839496,
            hover: 0x0b4053,
            selection: 0x10506d,
            editor_selection: 0x073642,
        }
    } else {
        Solarized {
            bg: 0xfdf6e3,
            panel: 0xeee8d5,
            popup: 0xfdf6e3,
            fg: 0x657b83,
            hover: 0xe4ddc8,
            selection: 0xc2d3d4,
            editor_selection: 0xeee8d5,
        }
    };
    let (bg, panel, fg, muted) = (h(s.bg), h(s.panel), h(s.fg), h(s.fg));
    let (hover, selection, border) = (h(s.hover), h(s.selection), h(s.panel));
    let tint = |c: u32, by: f32| mix(bg, h(c), by);
    let alpha = |c: Hsla, a: f32| Hsla { a, ..c };
    Palette {
        frame: panel,
        island: bg,
        elev: panel,
        popup: h(s.popup),
        dialog: bg,
        scrim: alpha(bg, 0.68),
        hover,
        selected: selection,
        selected_inactive: hover,
        tab_selected: selection,
        tab_selected_border: h(BLUE),
        tab_hover: hover,
        control: bg,
        control_hover: hover,
        stripe_hover: hover,
        stripe_selected: selection,
        toolbar_hover: hover,
        tooltip_bg: h(s.popup),
        tooltip_fg: fg,
        tooltip_border: border,
        counter_bg: h(BLUE),
        counter_fg: h(0x002b36),
        border,
        border_popup: border,
        border_strong: muted,
        border_island: ha(0),
        fg_strong: fg,
        fg,
        fg_secondary: muted,
        fg_muted: muted,
        fg_subtle: muted,
        fg_faint: muted,
        fg_icon: fg,
        fg_stripe_label: fg,
        accent: h(BLUE),
        on_accent: h(0x002b36),
        link: h(BLUE),
        completion_match: h(BLUE),
        danger: h(RED),
        warning: h(YELLOW),
        success: h(GREEN),
        info: h(BLUE),
        feedback_info: tint(BLUE, 0.12),
        feedback_error: tint(RED, 0.12),
        feedback_warning: tint(YELLOW, 0.12),
        feedback_success: tint(GREEN, 0.12),
        feedback_info_border: tint(BLUE, 0.55),
        feedback_error_border: tint(RED, 0.55),
        feedback_warning_border: tint(YELLOW, 0.55),
        feedback_success_border: tint(GREEN, 0.55),
        vcs_modified: h(BLUE),
        vcs_added: h(GREEN),
        vcs_deleted: muted,
        diff_modified_stripe: tint(BLUE, 0.5),
        diff_inserted_stripe: tint(GREEN, 0.5),
        diff_deleted_stripe: tint(s.fg, 0.35),
        vcs_untracked: h(RED),
        vcs_ignored: h(YELLOW),
        vcs_conflict: h(RED),
        editor_fg: fg,
        caret: h(BLUE),
        current_line: panel,
        grid_row_hover: hover,
        heatmap_low: tint(GREEN, 0.18),
        heatmap_high: tint(RED, 0.18),
        line_number: muted,
        line_number_current: fg,
        border_gutter: border,
        indent_guide: border,
        selection: h(s.editor_selection),
        selection_inactive: h(s.editor_selection),
        matched_brace: selection,
        identifier_read: selection,
        identifier_write: tint(RED, 0.12),
        search_result: tint(YELLOW, 0.22),
        search_match: tint(YELLOW, 0.22),
        search_match_current: tint(YELLOW, 0.36),
        fold_placeholder: panel,
        inlay_fg: muted,
        inlay_bg: panel,
        debug_line: tint(BLUE, 0.12),
        breakpoint_line: tint(RED, 0.12),
        wave_error: h(RED),
        wave_warning: h(YELLOW),
        gutter_modified: h(BLUE),
        gutter_added: h(GREEN),
        gutter_deleted: h(RED),
        scrollbar: alpha(fg, 0.24),
        scrollbar_hover: alpha(fg, 0.42),
        ansi_red: h(RED),
        ansi_green: h(GREEN),
        ansi_blue: h(BLUE),
        bracket_1: h(YELLOW),
        bracket_2: h(MAGENTA),
        bracket_3: h(BLUE),
        bracket_4: h(GREEN),
        bracket_5: h(ORANGE),
        rainbow_1: h(CYAN),
        rainbow_2: h(ORANGE),
        rainbow_3: h(GREEN),
        rainbow_4: h(MAGENTA),
        rainbow_5: h(BLUE),
    }
}

/// High Contrast (`[data-theme="dark-hc"]`): brighter text and lines on a deeper background.
fn high_contrast() -> Palette {
    Palette {
        frame: h(0x1a1b1e),
        island: h(0x000000),
        elev: h(0x0e0f11),
        popup: h(0x111214),
        dialog: h(0x0e0f11),
        scrim: ha(0x00000099),
        hover: h(0x1c1e22),
        selected: h(0x1f3a73),
        selected_inactive: h(0x33353b),
        tab_selected: h(0x1f3a73),
        tab_selected_border: h(0x8fb3ff),
        tab_hover: ha(0xffffff24),
        control: h(0x1c1e22),
        control_hover: h(0x26292e),
        stripe_hover: ha(0xffffff24),
        stripe_selected: ha(0xffffff38),
        toolbar_hover: ha(0xffffff24),
        tooltip_bg: h(0x24262b),
        tooltip_fg: h(0xffffff),
        tooltip_border: h(0x6f737a),
        counter_bg: h(0xb6b8be),
        counter_fg: h(0x000000),
        border: h(0x45474d),
        border_popup: h(0x55585f),
        border_strong: h(0x6f737a),
        border_island: ha(0),
        fg_strong: h(0xffffff),
        fg: h(0xe3e4e8),
        fg_secondary: h(0xccced3),
        fg_muted: h(0xb6b8be),
        fg_subtle: h(0x9fa2a9),
        fg_faint: h(0x8b8e95),
        fg_icon: h(0xe3e4e8),
        fg_stripe_label: h(0xccced3),
        accent: h(0x8fb3ff),
        on_accent: h(0x000000),
        link: h(0xa7c5ff),
        completion_match: h(0x8fb3ff),
        danger: h(0xff9b9f),
        warning: h(0xf2c55c),
        success: h(0x8ec39d),
        info: h(0x92b7ff),
        feedback_info: h(0x1b2c52),
        feedback_error: h(0x4d1f24),
        feedback_warning: h(0x3d2c17),
        feedback_success: h(0x1a3323),
        feedback_info_border: h(0x4a6fb8),
        feedback_error_border: h(0xa0464e),
        feedback_warning_border: h(0x8c6227),
        feedback_success_border: h(0x3d7a52),
        vcs_modified: h(0x92c3ff),
        vcs_added: h(0x8ed694),
        vcs_deleted: h(0xa5a8ae),
        diff_modified_stripe: h(0x1aabff),
        diff_inserted_stripe: h(0x009924),
        diff_deleted_stripe: h(0xa66a32),
        vcs_untracked: h(0xffaaa5),
        vcs_ignored: h(0xe5b48c),
        vcs_conflict: h(0xff8f8a),
        editor_fg: h(0xe3e4e8),
        caret: h(0xffffff),
        current_line: h(0x131418),
        grid_row_hover: h(0x26282c),
        heatmap_low: ha(0x57965c99),
        heatmap_high: ha(0xbd575799),
        line_number: h(0x8b8e95),
        line_number_current: h(0xe3e4e8),
        border_gutter: h(0x45474d),
        indent_guide: h(0x45474d),
        selection: h(0x2a5bb8),
        selection_inactive: h(0x1f3f7a),
        matched_brace: h(0x55585f),
        identifier_read: h(0x3f4a44),
        identifier_write: h(0x553840),
        search_result: h(0x146a7d),
        // The editor text keeps its colour on a find match, so the web's bright fill is darkened to stay readable.
        search_match: h(0x7a6420),
        search_match_current: h(0x9c7f1f),
        fold_placeholder: h(0x33353b),
        inlay_fg: h(0xccced3),
        inlay_bg: h(0x33353b),
        debug_line: h(0x002673),
        breakpoint_line: h(0x4d1f28),
        wave_error: h(0xff6b78),
        wave_warning: h(0xffd36b),
        gutter_modified: h(0x6e95e8),
        gutter_added: h(0x6fb875),
        gutter_deleted: h(0xa5a8ae),
        scrollbar: ha(0xffffff4d),
        scrollbar_hover: ha(0xffffff80),
        ansi_red: h(0xff6b68),
        ansi_green: h(0x7ac74f),
        ansi_blue: h(0x5aaaf0),
        bracket_1: h(0xffd700),
        bracket_2: h(0xee90ee),
        bracket_3: h(0x87cefa),
        bracket_4: h(0x8fef8f),
        bracket_5: h(0xffa07a),
        rainbow_1: h(0x8fd0de),
        rainbow_2: h(0xf0b88a),
        rainbow_3: h(0xbedc8a),
        rainbow_4: h(0xe8a8e4),
        rainbow_5: h(0xb0bcff),
    }
}

impl Palette {
    /// The palette of a built-in theme id (an unknown id gets the Islands theme of its kind), with the
    /// red-green vision adjustment when `red_green` is on.
    pub fn named(id: &str, red_green: bool) -> Palette {
        let (id, _, dark) = builtin(id);
        let mut p = match id {
            "dark-hc" => high_contrast(),
            "solarized-light" => solarized(false),
            "solarized-dark" => solarized(true),
            _ => Palette::of(dark),
        };
        if red_green {
            // Additions in blue, modifications in amber instead of green / blue.
            if dark {
                (p.vcs_added, p.vcs_modified, p.gutter_added, p.gutter_modified) =
                    (h(0x5ea4f2), h(0xd6a24a), h(0x3f7fd0), h(0xa37a2c));
                p.success = h(0x6aa6f0);
            } else {
                (p.vcs_added, p.vcs_modified, p.gutter_added, p.gutter_modified) =
                    (h(0x0a5bd1), h(0x8c5a00), h(0x7aaaf2), h(0xe0b45a));
                p.success = h(0x1f66cc);
            }
            p.diff_inserted_stripe = p.gutter_added;
            p.diff_modified_stripe = p.gutter_modified;
            // The Islands schemes' own red-green variants; other themes keep their editor colours.
            if id == "dark" {
                p.wave_error = h(0xe57132);
                (p.identifier_read, p.identifier_write) = (h(0x32394c), h(0x253873));
                (p.search_result, p.breakpoint_line) = (h(0x363827), h(0x42372b));
            } else if id == "light" {
                (p.identifier_read, p.identifier_write) = (h(0xd9e6ff), h(0xe0e0cc));
            }
        }
        p
    }

    /// The five rainbow bracket colours, outermost first.
    pub fn brackets(&self) -> [Hsla; 5] {
        [self.bracket_1, self.bracket_2, self.bracket_3, self.bracket_4, self.bracket_5]
    }

    /// The five rainbow indent guide colours, outermost first.
    pub fn rainbow(&self) -> [Hsla; 5] {
        [self.rainbow_1, self.rainbow_2, self.rainbow_3, self.rainbow_4, self.rainbow_5]
    }
}

/// WCAG 2.x contrast ratio of two colours (1–21), as the web's `contrast.ts`.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let lum = |c: Hsla| {
        let c = Rgba::from(c);
        let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

type Field = fn(&mut Palette) -> &mut Hsla;

/// The palette colour each design token sets, for themes from plugins.
static TOKENS: &[(&str, Field)] = &[
    ("--bg-frame", |p| &mut p.frame),
    ("--bg-island", |p| &mut p.island),
    ("--bg-elev", |p| &mut p.elev),
    ("--bg-popup", |p| &mut p.popup),
    ("--bg-dialog", |p| &mut p.dialog),
    ("--bg-scrim", |p| &mut p.scrim),
    ("--bg-hover", |p| &mut p.hover),
    ("--bg-tree-selected", |p| &mut p.selected),
    ("--bg-tree-selected-inactive", |p| &mut p.selected_inactive),
    ("--bg-tab-selected", |p| &mut p.tab_selected),
    ("--border-tab-selected", |p| &mut p.tab_selected_border),
    ("--bg-tab-hover", |p| &mut p.tab_hover),
    ("--bg-control", |p| &mut p.control),
    ("--bg-control-hover", |p| &mut p.control_hover),
    ("--bg-stripe-hover", |p| &mut p.stripe_hover),
    ("--bg-stripe-selected", |p| &mut p.stripe_selected),
    ("--bg-toolbar-hover", |p| &mut p.toolbar_hover),
    ("--bg-tooltip", |p| &mut p.tooltip_bg),
    ("--fg-tooltip", |p| &mut p.tooltip_fg),
    ("--border-tooltip", |p| &mut p.tooltip_border),
    ("--bg-counter", |p| &mut p.counter_bg),
    ("--fg-counter", |p| &mut p.counter_fg),
    ("--border", |p| &mut p.border),
    ("--border-popup", |p| &mut p.border_popup),
    ("--border-strong", |p| &mut p.border_strong),
    ("--border-island", |p| &mut p.border_island),
    ("--fg-strong", |p| &mut p.fg_strong),
    ("--fg", |p| &mut p.fg),
    ("--fg-secondary", |p| &mut p.fg_secondary),
    ("--fg-muted", |p| &mut p.fg_muted),
    ("--fg-subtle", |p| &mut p.fg_subtle),
    ("--fg-faint", |p| &mut p.fg_faint),
    ("--fg-icon", |p| &mut p.fg_icon),
    ("--fg-stripe-label", |p| &mut p.fg_stripe_label),
    ("--accent", |p| &mut p.accent),
    ("--fg-stripe-selected-active", |p| &mut p.on_accent),
    ("--link", |p| &mut p.link),
    ("--fg-completion-match", |p| &mut p.completion_match),
    ("--danger", |p| &mut p.danger),
    ("--warning", |p| &mut p.warning),
    ("--success", |p| &mut p.success),
    ("--info", |p| &mut p.info),
    ("--bg-feedback-info", |p| &mut p.feedback_info),
    ("--bg-feedback-error", |p| &mut p.feedback_error),
    ("--bg-feedback-warning", |p| &mut p.feedback_warning),
    ("--bg-feedback-success", |p| &mut p.feedback_success),
    ("--border-feedback-info", |p| &mut p.feedback_info_border),
    ("--border-feedback-error", |p| &mut p.feedback_error_border),
    ("--border-feedback-warning", |p| &mut p.feedback_warning_border),
    ("--border-feedback-success", |p| &mut p.feedback_success_border),
    ("--vcs-modified", |p| &mut p.vcs_modified),
    ("--vcs-added", |p| &mut p.vcs_added),
    ("--vcs-deleted", |p| &mut p.vcs_deleted),
    ("--diff-modified-stripe", |p| &mut p.diff_modified_stripe),
    ("--diff-inserted-stripe", |p| &mut p.diff_inserted_stripe),
    ("--diff-deleted-stripe", |p| &mut p.diff_deleted_stripe),
    ("--vcs-untracked", |p| &mut p.vcs_untracked),
    ("--vcs-ignored", |p| &mut p.vcs_ignored),
    ("--vcs-conflict", |p| &mut p.vcs_conflict),
    ("--fg-editor", |p| &mut p.editor_fg),
    ("--caret", |p| &mut p.caret),
    ("--bg-current-line", |p| &mut p.current_line),
    ("--bg-grid-row-hover", |p| &mut p.grid_row_hover),
    ("--db-heatmap-low", |p| &mut p.heatmap_low),
    ("--db-heatmap-high", |p| &mut p.heatmap_high),
    ("--fg-line-number", |p| &mut p.line_number),
    ("--fg-line-number-current", |p| &mut p.line_number_current),
    ("--border-gutter", |p| &mut p.border_gutter),
    ("--border-indent-guide", |p| &mut p.indent_guide),
    ("--bg-editor-selection", |p| &mut p.selection),
    ("--bg-matched-brace", |p| &mut p.matched_brace),
    ("--bg-text-search-result", |p| &mut p.search_result),
    ("--bg-search-match", |p| &mut p.search_match),
    ("--bg-fold-placeholder", |p| &mut p.fold_placeholder),
    ("--fg-inlay", |p| &mut p.inlay_fg),
    ("--bg-inlay", |p| &mut p.inlay_bg),
    ("--bg-debug-line", |p| &mut p.debug_line),
    ("--bg-breakpoint-line", |p| &mut p.breakpoint_line),
    ("--wave-error", |p| &mut p.wave_error),
    ("--wave-warning", |p| &mut p.wave_warning),
    ("--gutter-modified", |p| &mut p.gutter_modified),
    ("--gutter-added", |p| &mut p.gutter_added),
    ("--gutter-deleted", |p| &mut p.gutter_deleted),
    ("--scrollbar-thumb", |p| &mut p.scrollbar),
    ("--scrollbar-thumb-hover", |p| &mut p.scrollbar_hover),
    ("--fg-on-accent", |p| &mut p.on_accent),
];

/// A CSS colour of a theme file: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
pub fn css_color(value: &str) -> Option<Hsla> {
    if value.trim() == "transparent" {
        return Some(ha(0));
    }
    let hex = value.trim().strip_prefix('#')?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let long: String = match hex.len() {
        3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => hex.to_owned(),
        _ => return None,
    };
    let v = u32::from_str_radix(&long, 16).ok()?;
    Some(if long.len() == 6 { h(v) } else { ha(v) })
}

impl Palette {
    /// This palette with the colours `tokens` set; unknown tokens and values that are not colours are left out.
    pub fn with_tokens<'a>(mut self, tokens: impl IntoIterator<Item = (&'a String, &'a String)>) -> Palette {
        for (token, value) in tokens {
            let Some(color) = css_color(value) else { continue };
            for (_, field) in TOKENS.iter().filter(|(t, _)| *t == token.as_str()) {
                *field(&mut self) = color;
            }
        }
        self
    }
}

/// The user's choice of theme, as the web version reads it from `appearance` in the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    /// A built-in id (`light`, `dark`, ...), `system`, or a plugin theme.
    pub theme: String,
    /// Follow the OS appearance with the two preferred themes.
    pub sync_with_os: bool,
    /// Theme used while the OS is light.
    pub preferred_light: String,
    /// Theme used while the OS is dark.
    pub preferred_dark: String,
    pub compact_mode: bool,
    /// `appearance.zoom` in percent.
    pub zoom: u32,
    /// `appearance.showMainToolbar`.
    pub show_main_toolbar: bool,
    /// `appearance.showStatusBar`.
    pub show_status_bar: bool,
    /// `appearance.mainToolbar`; unset is the default toolbar.
    pub main_toolbar: Option<ide_core::settings::MainToolbarSettings>,
    /// `appearance.redGreenVision`: colours adjusted for red-green vision deficiency.
    pub red_green: bool,
    /// `appearance.backgroundImage`: an image shown through the window.
    pub background: ide_core::settings::BackgroundImageSettings,
    /// `appearance.projectColorsInToolbar` and `projectColorStrength` (percent): the project colour washes
    /// into the title bar.
    pub project_colors: bool,
    pub project_color_strength: u8,
    /// `appearance.projectColorFullWidth`: the colour keeps its strength over the whole title bar.
    pub project_color_full_width: bool,
    /// `appearance.uiFontFamily` and `uiFontSize` while `useCustomFont` is on, else the theme's.
    pub ui_font: (String, f32),
    /// `editor.fontFamily` and `editor.fontSize`.
    pub code_font: (String, f32),
    pub code_line_height: f32,
    /// `editor.colorScheme`: a built-in scheme id, or `theme-default` for the theme's own.
    pub color_scheme: String,
    /// `editor.colorOverrides`: scheme id → attribute id → its colour and font style.
    pub color_overrides: ColorOverrides,
}

/// Editor › Color Scheme edits, by scheme id and attribute id.
pub type ColorOverrides = std::collections::BTreeMap<
    String,
    std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>,
>;

impl Default for Setting {
    fn default() -> Self {
        Self::from(&AppearanceSettings::default())
    }
}

impl From<&AppearanceSettings> for Setting {
    fn from(a: &AppearanceSettings) -> Self {
        Setting {
            theme: a.theme.clone(),
            sync_with_os: a.sync_with_os,
            preferred_light: a.preferred_light_theme.clone(),
            preferred_dark: a.preferred_dark_theme.clone(),
            compact_mode: a.compact_mode,
            zoom: a.zoom.clamp(MIN_ZOOM, MAX_ZOOM),
            show_main_toolbar: a.show_main_toolbar,
            show_status_bar: a.show_status_bar,
            main_toolbar: a.main_toolbar.clone(),
            red_green: a.red_green_vision,
            background: a.background_image.clone(),
            project_colors: a.project_colors_in_toolbar,
            project_color_strength: a.project_color_strength.clamp(10, 70),
            project_color_full_width: a.project_color_full_width,
            ui_font: if a.use_custom_font {
                let family = a.ui_font_family.trim();
                (
                    if family.is_empty() { UI_FONT.to_owned() } else { family.to_owned() },
                    if a.ui_font_size.is_finite() {
                        a.ui_font_size.clamp(*UI_FONT_SIZES.start(), *UI_FONT_SIZES.end())
                    } else {
                        DEFAULT_UI_FONT_SIZE
                    },
                )
            } else {
                (UI_FONT.to_owned(), DEFAULT_UI_FONT_SIZE)
            },
            code_font: (CODE_FONT.to_owned(), DEFAULT_CODE_FONT_SIZE),
            code_line_height: f32::from(metrics::LH_CODE),
            color_scheme: THEME_SCHEME.to_owned(),
            color_overrides: ColorOverrides::new(),
        }
    }
}

impl Setting {
    /// The appearance settings with the editor font of `settings`.
    pub fn from_settings(settings: &ide_core::settings::Settings) -> Self {
        let mut setting = Self::from(&settings.appearance);
        let family = settings.editor.font_family.trim();
        let size = settings.editor.font_size;
        setting.code_font = (
            if family.is_empty() { CODE_FONT.to_owned() } else { family.to_owned() },
            if size.is_finite() {
                size.clamp(*CODE_FONT_SIZES.start(), *CODE_FONT_SIZES.end())
            } else {
                DEFAULT_CODE_FONT_SIZE
            },
        );
        let height = settings.editor.line_height;
        if height.is_finite() && height > 0. {
            setting.code_line_height = height.clamp(8., 144.);
        }
        setting.color_scheme = settings.editor.color_scheme.clone();
        setting.color_overrides = settings.editor.color_overrides.clone();
        setting
    }

    /// The editor scheme in effect for the theme `theme_id`: the chosen built-in one, else the theme's.
    pub fn scheme_id(&self, theme_id: &'static str) -> &'static str {
        BUILTIN_THEMES.iter().find(|t| t.0 == self.color_scheme).map_or(theme_id, |t| t.0)
    }
}

impl Setting {
    /// The theme id in effect, given the OS appearance (`resolveThemeId` of the web version).
    fn chosen(&self, system_dark: bool) -> &str {
        if self.sync_with_os || self.theme == "system" {
            if system_dark { &self.preferred_dark } else { &self.preferred_light }
        } else {
            &self.theme
        }
    }

    /// Whether the dark palette is in effect, given the OS appearance.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        let id = self.chosen(system_dark);
        if id.starts_with("plugin:") { self.sync_with_os && system_dark } else { builtin(id).2 }
    }

    /// The built-in theme in effect: a plugin theme shows the Islands theme of its kind.
    pub fn theme_id(&self, system_dark: bool) -> &'static str {
        let id = self.chosen(system_dark);
        if id.starts_with("plugin:") { if self.is_dark(system_dark) { "dark" } else { "light" } } else { builtin(id).0 }
    }
}

impl Global for Setting {}

fn hex(c: Hsla) -> String {
    let c = Rgba::from(c);
    let b = |v: f32| (v * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b), b(c.a))
}

fn style(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c) })
}

fn italic(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c), "font_style": "italic" })
}

/// Editor syntax colours of a scheme (`--syn-*`).
struct Syn {
    keyword: u32,
    string: u32,
    ty: u32,
    plain: u32,
    property: u32,
    link: u32,
    number: u32,
    comment: u32,
    doc: u32,
    function: u32,
    attribute: u32,
    escape: u32,
    regex: u32,
    tag: u32,
    hint: u32,
    /// Unused symbols and inactive preprocessor branches (`--fg-unused`).
    unused: u32,
}

fn scheme(id: &str, red_green: bool) -> Syn {
    let (id, _, dark) = builtin(id);
    let mut syn = match id {
        "dark-hc" => Syn {
            keyword: 0xe8a885,
            string: 0x8ccc94,
            ty: 0xe3e4e8,
            plain: 0xe3e4e8,
            property: 0xe0a0d6,
            link: 0x8fb3ff,
            number: 0x4fd0dc,
            comment: 0xa5a9b0,
            doc: 0x8fb89c,
            function: 0x7cc0ff,
            attribute: 0xd6d17a,
            escape: 0xe8a885,
            regex: 0x6ad8e6,
            tag: 0xecd39a,
            hint: 0xccced3,
            unused: 0x8b8e95,
        },
        "solarized-light" | "solarized-dark" => {
            let (fg, comment) = if dark { (0x839496, 0x586e75) } else { (0x657b83, 0x93a1a1) };
            Syn {
                keyword: GREEN,
                string: CYAN,
                ty: YELLOW,
                plain: fg,
                property: BLUE,
                link: BLUE,
                number: CYAN,
                comment,
                doc: comment,
                function: BLUE,
                attribute: ORANGE,
                escape: RED,
                regex: CYAN,
                tag: BLUE,
                hint: fg,
                unused: comment,
            }
        }
        _ => {
            let p = |d: u32, l: u32| if dark { d } else { l };
            Syn {
                keyword: p(0xcf8e6d, 0x0033b3),
                string: p(0x6aab73, 0x067d17),
                ty: p(0xbcbec4, 0x000000),
                plain: p(0xbcbec4, 0x080808),
                property: p(0xc77dbb, 0x871094),
                link: p(0x548af7, 0x006dcc),
                number: p(0x2aacb8, 0x1750eb),
                comment: p(0x7a7e85, 0x8c8c8c),
                doc: p(0x5f826b, 0x8c8c8c),
                function: p(0x56a8f5, 0x00627a),
                attribute: p(0xb3ae60, 0x9e880d),
                escape: p(0xcf8e6d, 0x0037a6),
                regex: p(0x42c3d4, 0x264eff),
                tag: p(0xd5b778, 0x0033b3),
                hint: p(0x868a91, 0x73767c),
                unused: p(0x6f737a, 0x8c8c8c),
            }
        }
    };
    // The Islands schemes' red-green variants: no green-red and purple-blue pairs.
    if red_green && id == "dark" {
        (syn.keyword, syn.string, syn.number, syn.property) = (0x597cc2, 0x94907f, 0x66a6ff, 0x828eba);
        (syn.function, syn.attribute, syn.escape) = (0xd9af6c, 0x66a6ff, 0x597cc2);
    } else if red_green && id == "light" {
        (syn.keyword, syn.string, syn.number, syn.property) = (0x00428c, 0x6a84db, 0x3777e6, 0x004b9f);
        (syn.function, syn.attribute) = (0x121314, 0x3381ff);
    }
    syn
}

/// The colours a scheme gives single languages: grammar name, highlight name, style.
type LanguageStyles = serde_json::Map<String, serde_json::Value>;

/// The parts of a documentation comment (`doctags`); the markup of the Solarized schemes keeps the comment's colour.
fn doc_tags(id: &str, keyword: u32, plain: u32) -> Vec<(&'static str, u32)> {
    let (tag, value, markup) = match id {
        "dark" => (0x67a37c, 0xabadb3, Some(0x68a67e)),
        "light" => (0x8c8c8c, 0x3d3d3d, Some(0x8c8c8c)),
        "dark-hc" => (0x8fcca3, 0xd2d4d9, Some(0x90c9a3)),
        _ => (keyword, plain, None),
    };
    let markup = markup.map(|color| ("comment.doc.markup", color));
    [("comment.doc.tag", tag), ("comment.doc.value", value)].into_iter().chain(markup).collect()
}

/// The colour of Java's and Kotlin's type parameters; `None` keeps the type colour.
fn type_parameter(id: &str) -> Option<u32> {
    match id {
        "dark" => Some(0x16baac),
        "light" => Some(0x007e8a),
        "dark-hc" => Some(0x37cccc),
        _ => None,
    }
}

/// Rider's C# colours in its Islands Dark and Light schemes.
fn rider(dark: bool) -> LanguageStyles {
    let p = |d: u32, l: u32| h(if dark { d } else { l });
    let (keyword, text, member) = (p(0x6c95eb, 0x0f54d6), p(0xbdbdbd, 0x383838), p(0x66c3cc, 0x0093a1));
    let (method, ty, value_type) = (p(0x39cc9b, 0x00855f), p(0xc191ff, 0x6b2fba), p(0xe1bfff, 0x300073));
    let (string, comment) = (p(0xc9a26d, 0x8c6c41), p(0x85c46c, 0x248700));
    let mut out = LanguageStyles::new();
    let mut set = |names: &[&str], style: serde_json::Value| {
        names.iter().for_each(|n| _ = out.insert((*n).to_owned(), style.clone()));
    };
    set(&["keyword", "preproc", "boolean", "constant.builtin", "type.builtin"], style(keyword));
    set(&["variable", "variable.special", "embedded"], style(text));
    set(PUNCTUATION, style(text));
    set(&["type", "constructor", "attribute"], style(ty));
    set(&["type.enum", "type.struct", "enum"], style(value_type));
    set(&["constant"], serde_json::json!({ "color": hex(member), "font_weight": 700 }));
    set(&["property"], style(member));
    set(&["function", "function.call", "function.method", "function.macro"], style(method));
    set(&["number"], style(p(0xed94c0, 0xab2f6b)));
    set(&["string", "string.special"], style(string));
    set(&["string.escape"], style(p(0xd688d4, 0x941290)));
    set(&["comment", "comment.doc"], italic(comment));
    out
}

/// RustRover's Rust colours in the Islands Dark and Light schemes.
fn rust_rover(dark: bool) -> LanguageStyles {
    let p = |d: u32, l: u32| h(if dark { d } else { l });
    let (text, member, function) = (p(0xbcbec4, 0x080808), p(0xc77dbb, 0x871094), p(0x56a8f5, 0x00627a));
    let (ty, of_crate, parameter) = (p(0x86985d, 0xa04908), p(0x8d91dc, 0x835dda), p(0x20999d, 0x007e8a));
    let (own_macro, keyword) = (p(0x4eade5, 0xc27203), p(0xcf8e6d, 0x0033b3));
    let mut out = LanguageStyles::new();
    let mut set = |names: &[&str], style: serde_json::Value| {
        names.iter().for_each(|n| _ = out.insert((*n).to_owned(), style.clone()));
    };
    set(&["keyword", "boolean", "constant.builtin", "type.builtin"], style(keyword));
    set(&["variable", "variable.special"], style(text));
    set(&["variable.self", "variable.builtin"], style(p(0xd98eb3, 0x1c5dfe)));
    set(&["type", "constructor"], style(ty));
    set(&["type.enum"], italic(ty));
    set(&["type.trait", "type.namespace"], style(of_crate));
    set(&["type.parameter"], style(parameter));
    set(&["attribute.lifetime", "label"], italic(parameter));
    set(&["constant"], italic(member));
    set(&["constant.static"], style(p(0x9876aa, 0x871094)));
    set(&["constant.variant"], italic(p(0x6da1ab, 0x0e7fc5)));
    set(&["property"], style(member));
    set(&["function", "function.call", "function.method"], style(function));
    set(&["function.call.trait"], italic(function));
    set(&["function.macro", "function.call.macro"], style(own_macro));
    set(&["comment.doc"], italic(p(0x5f826b, 0x8c8c8c)));
    if !dark {
        set(&["comment"], italic(p(0x7a7e85, 0x8c8c8c)));
    }
    out
}

/// What the languages colour in their own way in a scheme. The red-green variants keep to their own colours.
fn language_styles(id: &str, red_green: bool) -> LanguageStyles {
    let mut java = LanguageStyles::new();
    let mut kotlin = LanguageStyles::new();
    if let Some(color) = type_parameter(id) {
        java.insert("type.parameter".into(), style(h(color)));
        kotlin.insert("type.parameter".into(), style(h(color)));
    }
    java.insert("property.static".into(), serde_json::json!({ "font_style": "italic" }));
    for reassigned in ["variable.reassigned", "variable.parameter.reassigned"] {
        java.insert(reassigned.into(), serde_json::json!({ "underline": true }));
    }
    let mut out = LanguageStyles::new();
    out.insert("java".into(), java.into());
    out.insert("kotlin".into(), kotlin.into());
    if !red_green && matches!(id, "dark" | "light") {
        out.insert("csharp".into(), rider(id == "dark").into());
        out.insert("rust".into(), rust_rover(id == "dark").into());
    }
    out
}

/// The highlight styles of a scheme for gpui-component.
fn syntax(id: &str, red_green: bool) -> serde_json::Value {
    let s = scheme(id, red_green);
    let solarized = id.starts_with("solarized");
    let keyword = style(h(s.keyword));
    let string = style(h(s.string));
    let ty = style(h(s.ty));
    let plain = style(h(s.plain));
    let property = style(h(s.property));
    let link = style(h(s.link));
    let number = style(h(s.number));
    // Solarized sets `--syn-comment-style: italic`.
    let comment = if solarized { italic(h(s.comment)) } else { style(h(s.comment)) };
    let mut syntax = serde_json::json!({
        "attribute": style(h(s.attribute)),
        "boolean": number,
        "comment": comment,
        "comment.doc": if solarized { italic(h(s.doc)) } else { style(h(s.doc)) },
        "comment.inactive": style(h(s.unused)),
        "constant": property,
        "constructor": ty,
        "embedded": plain,
        "emphasis": { "font_style": "italic" },
        "emphasis.strong": { "font_weight": 700 },
        "enum": ty,
        "function": style(h(s.function)),
        "hint": style(h(s.hint)),
        "keyword": keyword,
        "label": plain,
        "link_text": link,
        "link_uri": link,
        "number": number,
        "operator": plain,
        "predictive": style(h(s.hint)),
        "preproc": keyword,
        "primary": plain,
        "property": property,
        "punctuation": plain,
        "punctuation.bracket": plain,
        "punctuation.delimiter": plain,
        "punctuation.list_marker": plain,
        "punctuation.special": plain,
        "string": string,
        "string.escape": style(h(s.escape)),
        "string.regex": style(h(s.regex)),
        "string.special": string,
        "string.special.symbol": string,
        "tag": style(h(s.tag)),
        "tag.doctype": comment,
        "text.literal": string,
        "title": italic(h(if builtin(id).2 { s.keyword } else { s.property })),
        "type": ty,
        "variable": plain,
        "variable.special": plain,
        "variant": ty,
    });
    for (name, color) in doc_tags(id, s.keyword, s.plain) {
        syntax[name] = style(h(color));
    }
    if id == "light" {
        syntax["comment.doc.tag"]["underline"] = true.into();
        syntax["comment.doc.markup"]["background"] = hex(h(0xe2ffe2)).into();
    }
    syntax["languages"] = language_styles(id, red_green).into();
    syntax
}

const PUNCTUATION: &[&str] = &[
    "operator",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.list_marker",
    "punctuation.special",
];

/// The Color Scheme attributes the editor draws: their stable id (the key of `editor.colorOverrides`),
/// their name in the settings, and the highlight names they colour.
pub const ATTRIBUTES: &[(&str, &str, &[&str])] = &[
    ("text", "Default text", &[]),
    ("keyword", "Keyword", &["keyword", "preproc"]),
    ("literalKeyword", "Literal keyword", &["boolean"]),
    ("identifier", "Identifiers › Local variable", &["variable", "variable.special"]),
    ("constant", "Identifiers › Constant", &["constant"]),
    ("field", "Identifiers › Instance field", &["property"]),
    ("functionDeclaration", "Identifiers › Function", &["function"]),
    ("className", "Classes › Class name", &["type", "constructor", "enum", "variant"]),
    ("number", "Number", &["number"]),
    ("string", "String › String text", &["string", "string.special", "string.special.symbol", "text.literal"]),
    ("escape", "String › Valid escape sequence", &["string.escape"]),
    ("lineComment", "Comments › Line comment", &["comment"]),
    ("docComment", "Comments › Doc comment", &["comment.doc"]),
    ("metadata", "Metadata", &["attribute"]),
    ("operator", "Braces and Operators", PUNCTUATION),
    ("markupTag", "Markup › Tag", &["tag"]),
    ("mdHeading", "Markdown › Heading", &["title"]),
    ("mdLink", "Markdown › Link", &["link_text", "link_uri"]),
    ("regexp", "Regular expression", &["string.regex"]),
];

const CSHARP: &[&str] = &["csharp"];
const JAVA: &[&str] = &["java"];
const JSON: &[&str] = &["json"];
const KOTLIN: &[&str] = &["kotlin"];
const RUST: &[&str] = &["rust"];
const SCRIPT: &[&str] = &["javascript", "typescript", "tsx"];

/// The attributes of one language: their stable id, their name, the grammars they apply to, and the highlight
/// names they colour there. Unset, they keep the colour of the attribute they are a part of.
pub const LANGUAGE_ATTRIBUTES: &[(&str, &str, &[&str], &[&str])] = &[
    ("csharp.controlFlowKeyword", "Keyword › Control flow keyword", CSHARP, &["keyword.control"]),
    ("csharp.predefinedKeyword", "Classes › Predefined type", CSHARP, &["keyword.type", "type.builtin"]),
    ("csharp.interface", "Classes › Interface name", CSHARP, &["type.interface"]),
    ("csharp.enum", "Classes › Enum name", CSHARP, &["type.enum"]),
    ("csharp.struct", "Classes › Struct name", CSHARP, &["type.struct"]),
    ("csharp.typeParameter", "Classes › Type parameter", CSHARP, &["type.parameter"]),
    ("java.interface", "Classes › Interface name", JAVA, &["type.interface"]),
    ("java.abstractClass", "Classes › Abstract class name", JAVA, &["type.abstract"]),
    ("java.enum", "Classes › Enum name", JAVA, &["type.enum"]),
    // IDEA's Kotlin type parameter falls back to Java's.
    ("java.typeParameter", "Classes › Type parameter", &["java", "kotlin"], &["type.parameter"]),
    ("java.instanceField", "Class Fields › Instance field", JAVA, &["property"]),
    ("java.instanceFinalField", "Class Fields › Instance final field", JAVA, &["property.final"]),
    ("java.staticField", "Class Fields › Static field", JAVA, &["property.static"]),
    ("java.staticFinalField", "Class Fields › Constant (static final field)", JAVA, &["property.static.final"]),
    ("java.reassignedLocal", "Variables › Reassigned local variable", JAVA, &["variable.reassigned"]),
    ("java.reassignedParameter", "Parameters › Reassigned parameter", JAVA, &["variable.parameter.reassigned"]),
    ("javascript.exportedVariable", "Identifiers › Exported variable", SCRIPT, &["variable.exported"]),
    ("jsonBraces", "Braces", JSON, &["punctuation.brace"]),
    ("jsonBrackets", "Brackets", JSON, &["punctuation.square"]),
    ("jsonColon", "Colon", JSON, &["punctuation.colon"]),
    ("jsonComma", "Comma", JSON, &["punctuation.comma"]),
    ("jsonKeyword", "Keyword", JSON, &["boolean", "constant.builtin"]),
    ("jsonNumber", "Number", JSON, &["number"]),
    ("jsonPropertyKey", "Property key", JSON, &["property"]),
    ("jsonString", "String", JSON, &["string"]),
    ("jsonValidEscape", "Valid escape sequence", JSON, &["string.escape"]),
    ("jsonInvalidEscape", "Invalid escape sequence", JSON, &["string.escape.invalid"]),
    ("kotlin.typeParameter", "Classes › Type parameter", KOTLIN, &["type.parameter"]),
    ("rust.macro", "Functions › Macro", RUST, &["function.call.macro", "function.macro"]),
    ("rust.self", "Parameters › Self parameter", RUST, &["variable.self", "variable.builtin"]),
    ("rust.enum", "Types › Enum", RUST, &["type.enum"]),
    ("rust.enumVariant", "Types › Enum variant", RUST, &["constant.variant"]),
    ("rust.trait", "Types › Trait", RUST, &["type.trait"]),
    ("rust.typeParameter", "Types › Type parameter", RUST, &["type.parameter"]),
    ("rust.lifetime", "Lifetime", RUST, &["attribute.lifetime", "label"]),
];

/// `editor.colorScheme` that follows the IDE theme.
pub const THEME_SCHEME: &str = "theme-default";

/// Lays the Color Scheme overrides of one scheme over its highlight styles: foreground, bold and italic
/// of the syntax attributes; foreground and background of Default text.
fn apply_overrides(
    highlight: &mut serde_json::Map<String, serde_json::Value>,
    syntax: &mut serde_json::Value,
    overrides: &std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>,
) {
    let color = |v: &Option<String>| v.as_deref().and_then(css_color).map(hex);
    let common = |id: &str| ATTRIBUTES.iter().find(|a| a.0 == id).map(|a| a.2);
    // The attributes of one language go last: they are laid over the common ones.
    for (id, o) in overrides {
        let Some(names) = common(id) else { continue };
        if *id == "text" {
            if let Some(fg) = color(&o.foreground) {
                highlight.insert("editor.foreground".into(), fg.into());
            }
            if let Some(bg) = color(&o.background) {
                highlight.insert("editor.background".into(), bg.clone().into());
                highlight.insert("editor.gutter.background".into(), bg.into());
            }
            continue;
        }
        for name in names {
            let Some(style) = syntax.get_mut(*name).and_then(serde_json::Value::as_object_mut) else { continue };
            override_style(style, o);
        }
        // What the user chose for every language goes before the scheme's own colours of one.
        for styles in syntax["languages"].as_object_mut().into_iter().flat_map(|l| l.values_mut()) {
            for name in names {
                if let Some(style) = styles.get_mut(*name).and_then(serde_json::Value::as_object_mut) {
                    override_style(style, o);
                }
            }
        }
    }
    for (id, o) in overrides {
        let own = LANGUAGE_ATTRIBUTES.iter().find(|a| a.0 == id).map(|a| (a.2.to_vec(), a.3));
        // `python.keyword` is the Keyword of Python editors.
        let scoped = || {
            let (language, id) = id.split_once('.')?;
            Some((grammars(language), common(id)?))
        };
        let Some((languages, names)) = own.or_else(scoped) else { continue };
        let Some(all) = syntax["languages"].as_object_mut() else { continue };
        for language in languages {
            let styles = all.entry(language).or_insert_with(|| serde_json::json!({}));
            for name in names {
                if styles[*name].is_null() {
                    styles[*name] = serde_json::json!({});
                }
                if let Some(style) = styles[*name].as_object_mut() {
                    override_style(style, o);
                }
            }
        }
    }
}

/// The syntax colours of a theme file and the highlight names they paint.
const SYNTAX_TOKENS: &[(&str, &[&str])] = &[
    ("--fg-editor", &["embedded", "primary", "label"]),
    ("--syn-keyword", &["keyword", "preproc"]),
    ("--syn-string", &["string", "string.special", "string.special.symbol", "text.literal"]),
    ("--syn-type", &["type", "constructor", "enum", "variant"]),
    ("--syn-function", &["function"]),
    ("--syn-function-call", &["function.call"]),
    ("--syn-builtin", &["function.builtin"]),
    ("--syn-comment", &["comment", "tag.doctype"]),
    ("--syn-doc-comment", &["comment.doc"]),
    ("--syn-annotation", &["attribute"]),
    ("--syn-number", &["number", "boolean"]),
    ("--syn-punct", PUNCTUATION),
    ("--syn-variable", &["variable", "variable.special"]),
    ("--syn-param", &["variable.parameter"]),
    ("--syn-self", &["variable.self"]),
    ("--syn-property", &["property"]),
    ("--syn-constant", &["constant"]),
    ("--syn-escape", &["string.escape"]),
    ("--syn-regexp", &["string.regex"]),
    ("--syn-tag", &["tag"]),
    ("--syn-link", &["link_text", "link_uri"]),
    ("--syn-markup-heading", &["title"]),
    ("--fg-unused", &["comment.inactive"]),
    ("--fg-inlay", &["hint", "predictive"]),
];

/// Whether a theme file sets colours of the editor, not only of the windows around it.
pub fn paints_editor(tokens: &std::collections::BTreeMap<String, String>) -> bool {
    let editor = |t: &str| t.starts_with("--syn-") || t == "--fg-editor" || t == "--bg-editor";
    tokens.keys().any(|t| editor(t) && token_color(tokens, t).is_some())
}

/// The colour `tokens` give `name`, through `var(--other)` references between them.
fn token_color(tokens: &std::collections::BTreeMap<String, String>, name: &str) -> Option<Hsla> {
    let mut value = tokens.get(name)?.trim();
    // A theme may name a token that leads back to itself.
    for _ in 0..8 {
        let Some(other) = value.strip_prefix("var(").and_then(|v| v.strip_suffix(')')) else { break };
        value = tokens.get(other.trim())?.trim();
    }
    css_color(value)
}

/// Lays the syntax colours of a theme file over those of a built-in scheme.
fn apply_syntax_tokens(syntax: &mut serde_json::Value, tokens: &std::collections::BTreeMap<String, String>) {
    let mut painted = false;
    for (token, names) in SYNTAX_TOKENS {
        let Some(color) = token_color(tokens, token) else { continue };
        painted |= token.starts_with("--syn-");
        for name in *names {
            if syntax[*name].is_null() {
                syntax[*name] = serde_json::json!({});
            }
            syntax[*name]["color"] = hex(color).into();
        }
    }
    for (token, name) in [("--syn-comment-style", "comment"), ("--syn-comment-style", "comment.doc")] {
        if let Some(style @ ("italic" | "normal")) = tokens.get(token).map(|s| s.trim()) {
            syntax[name]["font_style"] = style.into();
        }
    }
    // The scheme's own colours for C# or Rust belong to the colours just replaced.
    if painted {
        syntax["languages"] = serde_json::json!({});
    }
}

/// The editor grammars of the language a scheme names.
fn grammars(language: &str) -> Vec<&str> {
    match language {
        "typescript" => vec!["typescript", "tsx"],
        "cpp" => vec!["cpp", "c"],
        _ => vec![language],
    }
}

fn override_style(
    style: &mut serde_json::Map<String, serde_json::Value>,
    o: &ide_core::editor_settings::TextAttributesOverride,
) {
    if let Some(fg) = o.foreground.as_deref().and_then(css_color).map(hex) {
        style.insert("color".into(), fg.into());
    }
    if let Some(bold) = o.bold {
        style.insert("font_weight".into(), (if bold { 700 } else { 400 }).into());
    }
    if let Some(italic) = o.italic {
        style.insert("font_style".into(), (if italic { "italic" } else { "normal" }).into());
    }
    match o.effect.as_deref() {
        Some("underline") => _ = style.insert("underline".into(), true.into()),
        Some("none") => _ = style.insert("underline".into(), false.into()),
        _ => {}
    }
}

/// The theme file of one palette for gpui-component: UI colours, fonts, radii and the editor's highlight theme.
pub fn config(dark: bool) -> ThemeConfig {
    config_of(if dark { "dark" } else { "light" }, false)
}

/// The theme file of a built-in theme id, with or without the red-green adjustment.
pub fn config_of(id: &str, red_green: bool) -> ThemeConfig {
    let (id, label, dark) = builtin(id);
    config_with(Palette::named(id, red_green), id, label, dark, red_green, None)
}

/// The editor part of a theme file: the scheme whose colours the editor takes, and the overrides of it.
struct EditorScheme<'a> {
    id: &'static str,
    /// The colours a theme plugin sets on top of the scheme `id`.
    tokens: Option<&'a std::collections::BTreeMap<String, String>>,
    overrides: Option<&'a std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>>,
}

/// The theme file of palette `p`, labelled `label`.
fn config_with(
    p: Palette,
    id: &str,
    label: &str,
    dark: bool,
    red_green: bool,
    editor: Option<EditorScheme>,
) -> ThemeConfig {
    let c = |v: Hsla| serde_json::Value::String(hex(v));
    let mix = |v: Hsla, with: u32, by: f32| {
        let (a, b) = (Rgba::from(v), Rgba::from(h(with)));
        Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: a.a }.into()
    };
    let toward = if dark { 0xffffff } else { 0x000000 };
    let transparent = "#00000000";
    let colors = [
        ("background", c(p.frame)),
        ("foreground", c(p.fg)),
        ("border", c(p.border)),
        ("accent.background", c(p.hover)),
        ("accent.foreground", c(p.fg)),
        ("button.background", c(p.control)),
        ("button.hover.background", c(p.control_hover)),
        ("button.active.background", c(p.control_hover)),
        ("caret", c(p.caret)),
        ("danger.background", c(p.danger)),
        ("danger.hover.background", c(mix(p.danger, toward, 0.12))),
        ("danger.active.background", c(mix(p.danger, toward, 0.2))),
        ("danger.foreground", c(p.island)),
        ("drag.border", c(p.accent)),
        ("info.background", c(p.info)),
        ("info.foreground", c(p.on_accent)),
        ("input.border", c(p.border_strong)),
        ("link", c(p.link)),
        ("link.hover", c(p.link)),
        ("link.active", c(p.link)),
        ("list.background", c(p.island)),
        ("list.active.background", c(p.selected)),
        ("list.even.background", c(p.island)),
        ("list.head.background", c(p.island)),
        ("list.hover.background", c(p.hover)),
        ("muted.background", c(p.elev)),
        ("muted.foreground", c(p.fg_secondary)),
        ("popover.background", c(p.popup)),
        ("popover.foreground", c(p.fg)),
        ("primary.background", c(p.accent)),
        ("primary.hover.background", c(mix(p.accent, 0xffffff, 0.12))),
        ("primary.active.background", c(mix(p.accent, 0x000000, 0.12))),
        ("primary.foreground", c(p.on_accent)),
        ("progress.bar.background", c(p.accent)),
        ("ring", c(p.accent)),
        ("scrollbar.background", transparent.into()),
        ("scrollbar.thumb.background", c(p.scrollbar)),
        ("scrollbar.thumb.hover.background", c(p.scrollbar_hover)),
        ("secondary.background", c(p.control)),
        ("secondary.hover.background", c(p.control_hover)),
        // Also what a ghost button shows while it is toggled on.
        ("secondary.active.background", c(p.selected)),
        ("secondary.foreground", c(p.fg)),
        ("selection.background", c(p.selection)),
        ("sidebar.background", c(p.island)),
        ("sidebar.foreground", c(p.fg)),
        ("sidebar.border", c(p.border)),
        ("sidebar.accent.background", c(p.stripe_hover)),
        ("sidebar.accent.foreground", c(p.fg)),
        ("sidebar.primary.background", c(p.accent)),
        ("sidebar.primary.foreground", c(p.on_accent)),
        ("success.background", c(p.success)),
        ("success.foreground", c(p.island)),
        ("tab.background", transparent.into()),
        ("tab.foreground", c(p.fg_secondary)),
        ("tab.active.background", c(p.tab_selected)),
        ("tab.active.foreground", c(p.fg_strong)),
        ("tab_bar.background", c(p.island)),
        ("table.background", c(p.island)),
        ("table.head.background", c(p.elev)),
        ("table.hover.background", c(p.hover)),
        ("table.active.background", c(p.selected)),
        ("title_bar.background", c(p.frame)),
        ("title_bar.border", c(p.frame)),
        ("status_bar.background", c(p.frame)),
        ("status_bar.border", c(p.frame)),
        ("warning.background", c(p.warning)),
        ("warning.foreground", c(p.island)),
        ("overlay", c(p.scrim)),
        ("window.border", c(p.border_strong)),
        ("base.red", c(p.ansi_red)),
        ("base.green", c(p.ansi_green)),
        ("base.blue", c(p.ansi_blue)),
    ];
    // Another scheme than the theme's brings its own editor surfaces along with its syntax colours.
    let scheme = editor.as_ref().map_or(id, |e| e.id);
    let tokens = editor.as_ref().and_then(|e| e.tokens);
    let e = match tokens {
        Some(tokens) => Palette::named(scheme, red_green).with_tokens(tokens),
        None if scheme == id => p,
        None => Palette::named(scheme, red_green),
    };
    let editor_bg = tokens.and_then(|t| token_color(t, "--bg-editor")).unwrap_or(e.island);
    let gutter_bg = tokens.and_then(|t| token_color(t, "--bg-editor-gutter")).unwrap_or(editor_bg);
    let mut highlight = serde_json::Map::new();
    for (key, value) in [
        ("editor.foreground", c(e.editor_fg)),
        ("editor.background", c(editor_bg)),
        ("editor.active_line.background", c(e.current_line)),
        ("editor.line_number", c(e.line_number)),
        ("editor.active_line_number", c(e.line_number_current)),
        ("editor.invisible", c(e.line_number)),
        ("editor.gutter.background", c(gutter_bg)),
        ("editor.gutter.border", c(e.border_gutter)),
        ("error", c(p.danger)),
        ("error.background", c(p.feedback_error)),
        ("error.border", c(p.feedback_error_border)),
        ("warning", c(p.warning)),
        ("warning.background", c(p.feedback_warning)),
        ("warning.border", c(p.feedback_warning_border)),
        ("info", c(p.info)),
        ("info.background", c(p.feedback_info)),
        ("info.border", c(p.feedback_info_border)),
        ("success", c(p.success)),
        ("success.background", c(p.feedback_success)),
        ("success.border", c(p.feedback_success_border)),
        ("hint", c(p.inlay_fg)),
        ("hint.background", c(p.inlay_bg)),
        ("created", c(p.vcs_added)),
        ("modified", c(p.vcs_modified)),
        ("deleted", c(p.vcs_deleted)),
        ("conflict", c(p.vcs_conflict)),
    ] {
        highlight.insert(key.into(), value);
    }
    let mut syntax = syntax(scheme, red_green);
    if let Some(tokens) = tokens {
        apply_syntax_tokens(&mut syntax, tokens);
    }
    if let Some(overrides) = editor.and_then(|e| e.overrides) {
        apply_overrides(&mut highlight, &mut syntax, overrides);
    }
    highlight.insert("syntax".into(), syntax);
    let mut value = serde_json::Map::new();
    value.insert("name".into(), label.into());
    value.insert("mode".into(), (if dark { "dark" } else { "light" }).into());
    let (family, size) = ui_font();
    value.insert("font.family".into(), family.to_string().into());
    value.insert("font.size".into(), size.into());
    let (family, size) = code_font();
    value.insert("mono_font.family".into(), family.to_string().into());
    value.insert("mono_font.size".into(), size.into());
    value.insert("radius".into(), 4.into());
    value.insert("radius.lg".into(), 10.into());
    value.insert("window.radius".into(), 8.into());
    value.insert("shadow".into(), true.into());
    value.insert(
        "colors".into(),
        colors.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<serde_json::Map<_, _>>().into(),
    );
    value.insert("highlight".into(), highlight.into());
    serde_json::from_value(value.into()).expect("the theme file matches the kit's schema")
}

/// A theme a plugin contributes, as the appearance setting names it (`plugin:<plugin id>/<theme id>`).
#[derive(Clone, Debug, PartialEq)]
pub struct PluginTheme {
    pub reference: String,
    pub name: String,
    pub dark: bool,
    pub tokens: std::collections::BTreeMap<String, String>,
    /// The image the theme shows through the window while the user has chosen none.
    pub background: Option<ide_core::settings::BackgroundImageSettings>,
}

/// The plugin theme the plugin host has selected, if any.
#[derive(Default)]
struct SelectedPluginTheme(Option<PluginTheme>);

impl Global for SelectedPluginTheme {}

/// The themes of the live plugins that paint the editor: each is a colour scheme of its own too.
#[derive(Default)]
struct PluginSchemes(Vec<PluginTheme>);

impl Global for PluginSchemes {}

/// How `editor.colorScheme` names the editor colours of the plugin theme `reference` (`plugin:<plugin>/<theme>`).
fn scheme_ref(reference: &str) -> String {
    format!("plugin-scheme:{}", reference.trim_start_matches("plugin:"))
}

/// The colour schemes theme plugins bring: the value of `editor.colorScheme` and the name.
pub fn plugin_schemes(cx: &App) -> Vec<(String, String)> {
    let list = cx.try_global::<PluginSchemes>().map(|s| s.0.as_slice()).unwrap_or_default();
    list.iter().map(|t| (scheme_ref(&t.reference), t.name.clone())).collect()
}

/// Sets the themes of the live plugins; those that paint the editor are offered as colour schemes.
pub fn set_plugin_schemes(themes: Vec<PluginTheme>, cx: &mut App) {
    let list: Vec<_> = themes.into_iter().filter(|t| paints_editor(&t.tokens)).collect();
    if cx.try_global::<PluginSchemes>().map_or(list.is_empty(), |s| s.0 == list) {
        return;
    }
    cx.set_global(PluginSchemes(list));
    reapply(cx);
}

/// Installs the colours of the setting in effect again.
fn reapply(cx: &mut App) {
    if let Some(setting) = cx.try_global::<Setting>().cloned() {
        let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
        set_setting(setting, system_dark, cx);
    }
}

/// The plugin theme in effect: the selected one, when the setting names it.
fn plugin_theme(cx: &App) -> Option<PluginTheme> {
    let setting = cx.try_global::<Setting>()?;
    let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
    let wanted = setting.chosen(system_dark);
    cx.try_global::<SelectedPluginTheme>()?.0.clone().filter(|t| t.reference == wanted)
}

/// The background image in effect: the user's, else the one of the plugin theme.
pub fn background_image(cx: &App) -> ide_core::settings::BackgroundImageSettings {
    let own = cx.global::<Setting>().background.clone();
    if !own.path.is_empty() {
        return own;
    }
    plugin_theme(cx).and_then(|t| t.background).unwrap_or(own)
}

/// Sets the plugin theme the host selected (or none); every window repaints when it is in effect.
pub fn set_plugin_theme(theme: Option<PluginTheme>, cx: &mut App) {
    if cx.try_global::<SelectedPluginTheme>().is_some_and(|t| t.0 == theme) {
        return;
    }
    cx.set_global(SelectedPluginTheme(theme));
    reapply(cx);
}

fn install(id: &str, red_green: bool, cx: &mut App) {
    let plugin = plugin_theme(cx);
    let id = plugin.as_ref().map_or(id, |t| if t.dark { "dark" } else { "light" });
    let (id, label, dark) = builtin(id);
    GENERATION.set(GENERATION.get().wrapping_add(1));
    let palette = match &plugin {
        Some(t) => Palette::named(if t.dark { "dark" } else { "light" }, red_green).with_tokens(&t.tokens),
        None => Palette::named(id, red_green),
    };
    cx.set_global(palette);
    let setting = cx.try_global::<Setting>();
    let chosen = setting.map_or(THEME_SCHEME, |s| s.color_scheme.as_str());
    let schemes = cx.try_global::<PluginSchemes>().map(|s| s.0.as_slice()).unwrap_or_default();
    let scheme = setting.map_or(id, |s| s.scheme_id(id));
    // The scheme of a plugin that is off or gone shows the theme's own colours until it is back.
    let from_plugin = match schemes.iter().find(|t| scheme_ref(&t.reference) == chosen) {
        Some(t) => Some(t),
        None if BUILTIN_THEMES.iter().any(|t| t.0 == chosen) => None,
        None => plugin.as_ref(),
    };
    let overrides = setting.map(|s| &s.color_overrides);
    let editor = match from_plugin {
        Some(t) => {
            let base = if t.dark { "dark" } else { "light" };
            let own = overrides.and_then(|o| o.get(&scheme_ref(&t.reference)).or_else(|| o.get(base)));
            EditorScheme { id: base, tokens: Some(&t.tokens), overrides: own }
        }
        None => EditorScheme { id: scheme, tokens: None, overrides: overrides.and_then(|o| o.get(scheme)) },
    };
    let current = Rc::new(config_with(palette, id, label, dark, red_green, Some(editor)));
    // The kit's slot of the other kind keeps the Islands theme of that kind.
    let (light, night) = if dark {
        (Rc::new(config_of("light", red_green)), current.clone())
    } else {
        (current.clone(), Rc::new(config_of("dark", red_green)))
    };
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = night;
        theme.apply_config(&current);
    });
}

/// Registers the bundled fonts and installs the palette the saved setting asks for; safe to call again.
pub fn init(cx: &mut App) {
    if cx.has_global::<Setting>() {
        return;
    }
    crate::icons::register_fonts(cx);
    let locale = crate::backend::Backend::appearance(cx).map(|a| a.locale).unwrap_or_default();
    crate::locale::set(&locale);
    let setting = saved(cx);
    let (id, red_green) =
        (setting.theme_id(cx.window_appearance() == gpui_kit::WindowAppearance::Dark), setting.red_green);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    set_ui_font(&setting);
    cx.set_global(setting);
    install(id, red_green, cx);
    Theme::update(cx, |theme| theme.cursor_blink = crate::gfx::caret_policy(crate::gfx::config()));
    crate::icons::load(cx);
}

fn saved(cx: &App) -> Setting {
    crate::backend::Backend::settings(cx).map(|s| Setting::from_settings(&s)).unwrap_or_default()
}

fn set_ui_font(setting: &Setting) {
    let (family, size) = &setting.ui_font;
    UI_FONT_IN_USE.set((gpui_kit::SharedString::from(family.clone()), *size));
    let (family, size) = &setting.code_font;
    CODE_LINE_HEIGHT.set(setting.code_line_height);
    CODE_FONT_IN_USE.set((gpui_kit::SharedString::from(family.clone()), *size));
}

/// Stores appearance values the windows show already (`set_setting` applied them). Until `write` has ended
/// the settings files hold the previous values: [`storing`] tells a re-read of them not to put those back.
pub fn store<Fut>(
    backend: &crate::backend::Backend,
    cx: &mut App,
    write: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>) -> Fut + Send + 'static,
) where
    Fut: std::future::Future<Output = ide_core::IdeResult<()>> + Send + 'static,
{
    STORING.set(STORING.get() + 1);
    let written = backend.call(cx, write);
    cx.spawn(async move |_| {
        if let Err(e) = written.await {
            tracing::warn!("could not store the appearance settings: {}", e.message);
        }
        STORING.set(STORING.get() - 1);
        if !storing() {
            for tx in STORED.take() {
                tx.send(()).ok();
            }
        }
    })
    .detach();
}

/// Whether a [`store`] has not ended yet: the settings files are older than what the windows show.
pub fn storing() -> bool {
    STORING.get() > 0
}

/// Resolves when no [`store`] is running any more (at once when none is).
pub fn stored() -> futures::channel::oneshot::Receiver<()> {
    let (tx, rx) = futures::channel::oneshot::channel();
    if storing() {
        STORED.with_borrow_mut(|waiting| waiting.push(tx));
    } else {
        tx.send(()).ok();
    }
    rx
}

/// Switches to another setting at run time; every window repaints.
pub fn set_setting(setting: Setting, system_dark: bool, cx: &mut App) {
    let (id, red_green) = (setting.theme_id(system_dark), setting.red_green);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    set_ui_font(&setting);
    cx.set_global(setting);
    install(id, red_green, cx);
    for handle in cx.windows() {
        // A window that is being updated right now applies the zoom itself (`apply_zoom`).
        handle.update(cx, |_, window, _| apply_zoom(window)).ok();
    }
}

/// Zooms the whole window to the IDE zoom (`appearance.zoom`). The macOS traffic lights keep their size and
/// x in OS points; their y follows the middle of the zoomed title bar.
pub fn apply_zoom(window: &mut Window) {
    window.set_ui_zoom(zoom() as f32 / 100.);
    #[cfg(target_os = "macos")]
    {
        let z = window.ui_zoom();
        let y = 9. + (f32::from(metrics::titlebar()) * (z - 1.)) / 2.;
        // `set_traffic_light_position` takes logical points and multiplies by the zoom.
        window.set_traffic_light_position(gpui_kit::point(gpui_kit::px(9. / z), gpui_kit::px(y / z)));
    }
}

/// Prepares the app for `window` and keeps the palette in step with the OS appearance while the setting follows it.
pub fn attach(window: &mut Window, cx: &mut App) {
    init(cx);
    apply_zoom(window);
    let system = |window: &Window| window.appearance() == gpui_kit::WindowAppearance::Dark;
    window
        .observe_window_appearance(move |window, cx| {
            let setting = cx.global::<Setting>().clone();
            if setting.sync_with_os || setting.theme == "system" {
                set_setting(setting, system(window), cx);
            }
        })
        .detach();
    let setting = cx.global::<Setting>().clone();
    if setting.sync_with_os || setting.theme == "system" {
        set_setting(setting, system(window), cx);
    }
}

/// A tooltip builder for `.tooltip(..)`, drawn with the tooltip tokens.
pub fn tooltip(
    text: impl Into<gpui_kit::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    tooltip_raw(crate::locale::text(&text.into()))
}

/// [`tooltip`] for text that is data (a variable's value), shown as it is.
pub fn tooltip_raw(
    text: impl Into<gpui_kit::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let p = *palette(cx);
        gpui_kit::component::tooltip::Tooltip::new(text.clone())
            .bg(p.tooltip_bg)
            .text_color(p.tooltip_fg)
            .border_1()
            .border_color(p.tooltip_border)
            .rounded(metrics::TOOLTIP_RADIUS)
            .build(window, cx)
    }
}

/// The colours in effect.
pub fn palette(cx: &App) -> &Palette {
    cx.global::<Palette>()
}

/// Whether the dark palette is in effect.
pub fn is_dark(cx: &App) -> bool {
    cx.global::<Theme>().mode == ThemeMode::Dark
}

/// `--shadow-popup`: `0 6px 20px` at 45% black in the dark theme, 12% in the light one.
pub fn popup_shadow(dark: bool) -> Vec<gpui_kit::BoxShadow> {
    vec![gpui_kit::BoxShadow {
        color: gpui_kit::black().opacity(if dark { 0.45 } else { 0.12 }),
        offset: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(6.)),
        blur_radius: gpui_kit::px(20.),
        spread_radius: gpui_kit::px(0.),
        inset: false,
    }]
}

/// Background of the editor, the diff and the consoles (`--bg-island`), not the frame grey of the kit's `background`.
pub fn code_background(cx: &App) -> Hsla {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    theme.highlight_theme.style.editor_background.unwrap_or(theme.background)
}

/// The editor's highlight theme in effect (syntax colours, gutter and status colours).
pub fn highlight(cx: &App) -> Rc<HighlightTheme> {
    Rc::new((*cx.global::<Theme>().highlight_theme).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_shadow_is_fainter_in_the_light_theme() {
        let (dark, light) = (popup_shadow(true), popup_shadow(false));
        assert_eq!((dark[0].offset.y, dark[0].blur_radius), (gpui_kit::px(6.), gpui_kit::px(20.)));
        assert!(dark[0].color.a > light[0].color.a);
    }

    #[test]
    fn client_frames_keep_the_same_radius_across_themes() {
        for (id, _, _) in BUILTIN_THEMES {
            assert_eq!(config_of(id, false).window_radius, Some(8));
        }
    }

    #[test]
    fn compact_mode_shrinks_the_chrome_heights() {
        use gpui_kit::px;
        assert_eq!((metrics::header(), metrics::row(), metrics::tab()), (px(40.), px(24.), px(28.)));
        assert_eq!((metrics::titlebar(), metrics::statusbar()), (px(43.), px(32.)));
        assert_eq!(metrics::stripe_width(), px(41.));
        assert_eq!(metrics::titlebar_button(), px(30.));
        COMPACT.set(true);
        assert_eq!((metrics::header(), metrics::row(), metrics::tab()), (px(32.), px(22.), px(24.)));
        assert_eq!((metrics::titlebar(), metrics::statusbar()), (px(32.), px(24.)));
        assert_eq!(
            (metrics::island_radius(), metrics::TAB_RADIUS, metrics::control_radius()),
            (px(8.), px(6.), px(3.))
        );
        assert_eq!(metrics::toolbar_button_radius(), px(4.));
        assert_eq!(
            (metrics::toolbar_widget(), metrics::control(), metrics::stripe_button()),
            (px(26.), px(24.), px(24.))
        );
        assert_eq!(metrics::titlebar_button(), px(26.));
        assert_eq!(metrics::stripe_width(), px(33.));
        COMPACT.set(false);
        assert!(!Setting::default().compact_mode);
    }

    #[test]
    fn setting_follows_the_system_only_when_asked() {
        let mut s = Setting::default();
        assert!(!s.is_dark(true));
        s.theme = "dark".into();
        assert!(s.is_dark(false));
        s.theme = "light".into();
        s.sync_with_os = true;
        assert!(s.is_dark(true) && !s.is_dark(false));
        s.sync_with_os = false;
        s.theme = "system".into();
        assert!(s.is_dark(true));
    }

    #[test]
    fn every_built_in_theme_loads_with_its_kind_and_name() {
        for (id, label, dark) in BUILTIN_THEMES {
            for red_green in [false, true] {
                let config = config_of(id, red_green);
                assert_eq!(config.mode, if dark { ThemeMode::Dark } else { ThemeMode::Light }, "{id}");
                assert_eq!(config.name.as_ref(), label);
                assert!(config.highlight.is_some());
            }
            let mut s = Setting { theme: id.into(), ..Setting::default() };
            assert_eq!((s.is_dark(!dark), s.theme_id(!dark)), (dark, id));
            s.sync_with_os = true;
            s.preferred_dark = id.into();
            assert_eq!(s.theme_id(true), id);
        }
        assert_eq!(builtin("plugin:x/y").0, "light");
        assert_eq!(builtin("dark-unknown").0, "dark");
    }

    #[test]
    fn solarized_takes_the_solarized_palette_in_chrome_and_editor() {
        let p = Palette::named("solarized-dark", false);
        assert_eq!((hex(p.island), hex(p.frame)), ("#002b36ff".into(), "#073642ff".into()));
        assert_eq!((hex(p.editor_fg), hex(p.accent)), ("#839496ff".into(), "#268bd2ff".into()));
        let syntax = config_of("solarized-dark", false).highlight.expect("highlight").syntax;
        assert_eq!(syntax.style("keyword").and_then(|s| s.color), Some(h(GREEN)));
        assert_eq!(syntax.style("string").and_then(|s| s.color), Some(h(CYAN)));
        assert_eq!(hex(Palette::named("solarized-light", false).island), "#fdf6e3ff");
    }

    #[test]
    fn high_contrast_keeps_text_readable_in_the_editor_and_tool_windows() {
        let p = Palette::named("dark-hc", false);
        for (what, fg, bg, min) in [
            ("editor text", p.editor_fg, p.island, 7.),
            ("tool window text", p.fg, p.island, 7.),
            ("secondary text", p.fg_secondary, p.island, 7.),
            ("status bar text", p.fg_muted, p.frame, 4.5),
            ("hints", p.fg_subtle, p.island, 4.5),
            ("line numbers", p.line_number, p.island, 4.5),
            ("selected rows", p.fg, p.selected, 4.5),
            ("text on a find match", p.editor_fg, p.search_match, 4.5),
            ("text in the selection", p.editor_fg, p.selection, 4.5),
            ("tooltips", p.tooltip_fg, p.tooltip_bg, 7.),
            ("buttons", p.on_accent, p.accent, 7.),
        ] {
            assert!(contrast(fg, bg) >= min, "{what}: {:.2}", contrast(fg, bg));
        }
        for name in ["keyword", "string", "comment", "function", "number", "property"] {
            let syntax = config_of("dark-hc", false).highlight.expect("highlight").syntax;
            let color = syntax.style(name).and_then(|s| s.color).expect(name);
            assert!(contrast(color, p.island) >= 7., "{name}");
        }
    }

    fn overridden(id: &'static str, overrides: &[(&str, &str)]) -> gpui_kit::component::highlighter::SyntaxColors {
        let overrides = overrides
            .iter()
            .map(|(id, fg)| {
                let o = ide_core::editor_settings::TextAttributesOverride {
                    foreground: Some((*fg).to_owned()),
                    ..Default::default()
                };
                ((*id).to_owned(), o)
            })
            .collect();
        let editor = EditorScheme { id, tokens: None, overrides: Some(&overrides) };
        let (id, label, dark) = builtin(id);
        config_with(Palette::named(id, false), id, label, dark, false, Some(editor))
            .highlight
            .expect("highlight")
            .syntax
    }

    #[test]
    fn a_language_attribute_colours_that_language_only() {
        let red = Some(h(0xff0000));
        let syntax = overridden("dark-hc", &[("java.typeParameter", "#ff0000"), ("python.keyword", "#ff0000")]);
        let color = |lang: &str, name: &str| syntax.style_in(lang, name).and_then(|s| s.color);
        assert_eq!((color("java", "type.parameter"), color("kotlin", "type.parameter")), (red, red));
        assert_eq!(color("rust", "type.parameter"), color("rust", "type"));
        assert_eq!(color("python", "keyword"), red);
        assert_eq!(color("python", "keyword.control"), red, "and what is part of it");
        assert_ne!(color("go", "keyword"), red);
        let syntax = overridden("dark-hc", &[("jsonBraces", "#ff0000")]);
        let color = |name: &str| syntax.style_in("json", name).and_then(|s| s.color);
        assert_eq!(color("punctuation.brace"), red);
        assert_eq!(color("punctuation.square"), color("punctuation"));
    }

    #[test]
    fn c_sharp_and_rust_have_the_colours_of_their_ides_until_the_user_chooses() {
        let color = |s: &gpui_kit::component::highlighter::SyntaxColors, lang: &str, name: &str| {
            s.style_in(lang, name).and_then(|s| s.color)
        };
        let dark = overridden("dark", &[]);
        assert_eq!(color(&dark, "csharp", "keyword.control"), Some(h(0x6c95eb)));
        assert_eq!(color(&dark, "csharp", "type.struct"), Some(h(0xe1bfff)));
        assert_eq!(color(&dark, "rust", "function.macro"), Some(h(0x4eade5)));
        assert_eq!(color(&dark, "go", "keyword"), Some(h(0xcf8e6d)));
        let light = overridden("light", &[]);
        assert_eq!(color(&light, "rust", "type.trait"), Some(h(0x835dda)));
        let chosen = overridden("dark", &[("keyword", "#ff0000")]);
        assert_eq!(color(&chosen, "csharp", "keyword"), Some(h(0xff0000)));
        let both = overridden("dark", &[("keyword", "#ff0000"), ("csharp.keyword", "#00ff00")]);
        assert_eq!(color(&both, "csharp", "keyword"), Some(h(0x00ff00)));
        assert_eq!(color(&both, "go", "keyword"), Some(h(0xff0000)));
    }

    #[test]
    fn java_tells_type_parameters_static_fields_and_reassigned_variables_apart() {
        for (id, want) in [("dark", 0x16baac), ("light", 0x007e8a), ("dark-hc", 0x37cccc), ("solarized-dark", YELLOW)] {
            let syntax = overridden(id, &[]);
            for lang in ["java", "kotlin"] {
                assert_eq!(syntax.style_in(lang, "type.parameter").and_then(|s| s.color), Some(h(want)), "{id} {lang}");
            }
            let field = syntax.style_in("java", "property.static.final").expect("a style");
            assert_eq!(field.color, syntax.style("property").and_then(|s| s.color));
            assert_eq!(field.font_style, Some(gpui_kit::FontStyle::Italic));
            let local = syntax.style_in("java", "variable.reassigned").expect("a style");
            assert_eq!(local.color, syntax.style("variable").and_then(|s| s.color));
            assert!(local.underline.is_some());
        }
    }

    #[test]
    fn a_theme_file_paints_the_syntax_and_leaves_the_rest_to_the_islands_scheme() {
        let tokens = [
            ("--syn-keyword", "#112233"),
            ("--syn-variable", "#445566"),
            ("--syn-param", "var(--syn-variable)"),
            ("--syn-self", "var(--syn-self)"),
            ("--syn-comment-style", "italic"),
            ("--bg-editor", "#010203"),
        ];
        let tokens = tokens.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        assert!(paints_editor(&tokens));
        assert!(!paints_editor(&[("--bg-frame".to_owned(), "#112233".to_owned())].into()));
        let editor = EditorScheme { id: "dark", tokens: Some(&tokens), overrides: None };
        let own = config_with(Palette::of(true), "dark", "T", true, false, Some(editor)).highlight.unwrap();
        let plain = config(true).highlight.unwrap();
        let color = |c: &gpui_kit::component::highlighter::HighlightThemeStyle, language, name| {
            c.syntax.style_in(language, name).and_then(|s| s.color)
        };
        assert_eq!(color(&own, "java", "keyword"), css_color("#112233"));
        assert_eq!(color(&own, "java", "variable.parameter"), css_color("#445566"));
        assert_eq!(color(&own, "java", "variable.self"), css_color("#445566"), "a token naming itself is left out");
        assert_eq!(color(&own, "java", "string"), color(&plain, "java", "string"));
        assert_eq!(color(&own, "csharp", "keyword"), css_color("#112233"), "not Rider's keyword");
        assert_eq!(own.editor_background, css_color("#010203"));
        let comment = own.syntax.style_in("java", "comment").unwrap();
        assert_eq!(comment.font_style, Some(gpui_kit::FontStyle::Italic));
    }

    #[test]
    fn red_green_vision_moves_additions_to_blue() {
        for id in ["light", "dark", "dark-hc", "solarized-dark"] {
            let (plain, adjusted) = (Palette::named(id, false), Palette::named(id, true));
            assert_ne!(plain.vcs_added, adjusted.vcs_added, "{id}");
            let b = Rgba::from(adjusted.vcs_added);
            assert!(b.b > b.g && b.b > b.r, "{id}: additions are blue");
        }
        let syntax =
            |rg| config_of("dark", rg).highlight.expect("highlight").syntax.style("keyword").and_then(|s| s.color);
        assert_ne!(syntax(false), syntax(true));
    }

    #[test]
    fn completion_match_has_the_web_colours() {
        assert_eq!(hex(Palette::of(true).completion_match), "#538af9ff");
        assert_eq!(hex(Palette::of(false).completion_match), "#2f5eb9ff");
    }

    #[test]
    fn hex_round_trips_the_tokens() {
        assert_eq!(hex(h(0x26282c)), "#26282cff");
        assert_eq!(hex(ha(0xffffff17)), "#ffffff17");
        assert_eq!(hex(h(0xe9eaee)), "#e9eaeeff");
    }

    #[test]
    fn both_theme_files_load() {
        assert_eq!(config(true).mode, ThemeMode::Dark);
        assert!(config(false).highlight.is_some());
    }

    #[test]
    fn ligatures_are_off_by_default() {
        let off = code_features(false);
        assert!(["liga", "clig", "calt"].iter().all(|tag| off.0.contains(&((*tag).to_owned(), 0))));
        assert!(code_features(true).0.iter().all(|(_, v)| *v == 1));
    }

    #[test]
    fn gutter_has_the_web_colours_border_and_order() {
        for dark in [true, false] {
            let p = Palette::of(dark);
            let style = gutter_style(&p);
            assert_eq!(style.line_number_color(), Some(p.line_number));
            assert_eq!(style.active_line_number_color(), Some(p.line_number_current));
            assert_eq!(config(dark).highlight.expect("highlight").editor_gutter_border, Some(p.border_gutter));
        }
        assert_eq!(GUTTER_ORDER.last(), Some(&GutterColumn::LineNumbers));
        assert_eq!(GUTTER_ORDER[2], GutterColumn::Icons);
    }

    #[test]
    fn syntax_roles_follow_the_web_scheme() {
        for (dark, number, plain) in [(true, 0x2aacb8, 0xbcbec4), (false, 0x1750eb, 0x080808)] {
            let syntax = config(dark).highlight.expect("highlight").syntax;
            let color = |name: &str| syntax.style(name).and_then(|s| s.color);
            assert_eq!(color("constant.builtin"), Some(h(number)), "literals are numbers");
            for call in ["function.call", "function.macro", "function.method", "operator"] {
                assert_eq!(color(call), Some(h(plain)), "{call} has the default colour");
            }
        }
    }
}
