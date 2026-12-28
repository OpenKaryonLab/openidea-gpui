//! File › Export to HTML… (`features/export-html` of the web): the file in the editor or its selection as one page in
//! the editor's colours that needs no other files, with the file's line numbers if asked.

use crate::editor::DocView;
use crate::theme;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::{Path, PathBuf};

actions!(export_html, [ExportToHtml]);

const OPTIONS_KEY: &str = "export-html";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub line_numbers: bool,
    pub open_in_browser: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { line_numbers: true, open_in_browser: true }
    }
}

/// What a page shows around its text.
pub struct Page<'a> {
    pub title: &'a str,
    pub tab_size: usize,
    pub line_numbers: bool,
    pub font: &'a str,
    pub color: Hsla,
    pub background: Hsla,
}

pub(crate) fn escaped(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub(crate) fn css(color: Hsla) -> String {
    let c = Rgba::from(color);
    let byte = |v: f32| (v * 255.).round() as u8;
    match byte(c.a) {
        255 => format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b)),
        a => format!("#{:02x}{:02x}{:02x}{a:02x}", byte(c.r), byte(c.g), byte(c.b)),
    }
}

pub(crate) fn declarations(style: &HighlightStyle) -> String {
    let mut out = Vec::new();
    out.extend(style.color.map(|c| format!("color: {}", css(c))));
    out.extend(style.background_color.map(|c| format!("background-color: {}", css(c))));
    out.extend(style.font_weight.filter(|w| *w != FontWeight::NORMAL).map(|w| format!("font-weight: {}", w.0)));
    out.extend(style.font_style.filter(|s| *s == FontStyle::Italic).map(|_| "font-style: italic".to_owned()));
    let lines = [style.underline.map(|_| "underline"), style.strikethrough.map(|_| "line-through")];
    let lines: Vec<&str> = lines.into_iter().flatten().collect();
    out.extend((!lines.is_empty()).then(|| format!("text-decoration: {}", lines.join(" "))));
    out.join("; ")
}

/// `text[range]` as a page; `styles` are its styles in order, by offsets into `text`. The line numbers are generated
/// content, so they stay out of text copied from the page.
pub fn page(text: &str, range: Range<usize>, styles: &[(Range<usize>, HighlightStyle)], page: &Page) -> String {
    let mut code = String::with_capacity(range.len() * 2);
    let mut push = |part: Range<usize>, style: String| {
        // A token can span lines; each line is an element of its own.
        for (i, line) in text[part].split('\n').enumerate() {
            if i > 0 {
                code.push_str("\n</span><span class=\"line\">");
            }
            let line = escaped(line.trim_end_matches('\r'));
            match style.is_empty() || line.is_empty() {
                true => code.push_str(&line),
                false => code.push_str(&format!("<span style=\"{style}\">{line}</span>")),
            }
        }
    };
    let mut at = range.start;
    for (run, style) in styles {
        let run = run.start.max(at)..run.end.min(range.end);
        if run.start >= run.end || text.get(run.clone()).is_none() {
            continue;
        }
        push(at..run.start, String::new());
        push(run.clone(), declarations(style));
        at = run.end;
    }
    push(at..range.end, String::new());

    let first = text[..range.start].matches('\n').count() + 1;
    let digits = (first + text[range].matches('\n').count()).to_string().len();
    // The numbers hang in the padding: tab stops count from where the text starts.
    let numbers = if page.line_numbers {
        format!(
            "\npre {{ counter-reset: line {}; padding-left: calc(12px + {}ch); }}\n\
             .line::before {{ counter-increment: line; content: counter(line); display: inline-block; width: {digits}ch; \
             margin: 0 2ch 0 -{}ch; text-align: right; opacity: 0.5; user-select: none; -webkit-user-select: none; }}",
            first - 1,
            digits + 2,
            digits + 2,
        )
    } else {
        String::new()
    };
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<style>\nbody {{ margin: 0; }}\n\
         pre {{ box-sizing: border-box; min-width: max-content; min-height: 100vh; margin: 0; padding: 12px; \
         tab-size: {tab}; print-color-adjust: exact; -webkit-print-color-adjust: exact; }}{numbers}\n</style>\n</head>\n\
         <body>\n<pre style=\"color: {color}; background-color: {background}; font-family: {font}, monospace\">\
         <span class=\"line\">{code}</span></pre>\n</body>\n</html>\n",
        title = escaped(page.title),
        tab = page.tab_size,
        color = css(page.color),
        background = css(page.background),
        font = escaped(&format!("'{}'", page.font.replace(['\'', '\\'], ""))),
    )
}

pub struct ExportHtmlDialog {
    view: WeakEntity<DocView>,
    data: PathBuf,
    name: String,
    base: PathBuf,
    pub directory: Entity<InputState>,
    pub selection: bool,
    has_selection: bool,
    pub options: Options,
    /// The page's file is there already: the button says Overwrite.
    exists: bool,
    error: Option<String>,
    writing: bool,
    _subscription: Subscription,
}

/// The only selected range; several have no single text to export.
fn selected(view: &DocView, cx: &App) -> Option<Range<usize>> {
    let sels = crate::actions::selections(view.state.read(cx));
    match sels.as_slice() {
        [one] if !one.empty() => Some(one.range()),
        _ => None,
    }
}

impl ExportHtmlDialog {
    fn new(view: &Entity<DocView>, data: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let v = view.read(cx);
        let parent = v.path.parent().map(Path::to_path_buf);
        let local = |dir: &PathBuf| dir.is_dir();
        let base = v.root.clone().filter(local).or(parent.filter(local)).unwrap_or_else(std::env::temp_dir);
        let (name, has_selection) = (v.name(), selected(v, cx).is_some());
        let folder = base.join("exportToHTML").display().to_string();
        let directory = cx.new(|cx| InputState::new(window, cx).default_value(folder));
        let subscription = cx.subscribe_in(&directory, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.changed(cx),
            InputEvent::PressEnter { .. } => this.export(window, cx),
            _ => {}
        });
        let options = crate::session::ui_load(&data, OPTIONS_KEY).unwrap_or_default();
        let mut this = Self {
            view: view.downgrade(),
            data,
            name,
            base,
            directory,
            selection: has_selection,
            has_selection,
            options,
            exists: false,
            error: None,
            writing: false,
            _subscription: subscription,
        };
        this.changed(cx);
        this
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.exists = self.target(cx).is_some_and(|t| t.exists());
        cx.notify();
    }

    /// The file the page goes to; `None` without a directory.
    pub fn target(&self, cx: &App) -> Option<PathBuf> {
        let typed = self.directory.read(cx).value().trim().to_owned();
        let file = self.name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        (!typed.is_empty()).then(|| self.base.join(typed).join(format!("{file}.html")))
    }

    fn set_options(&mut self, options: Options, cx: &mut Context<Self>) {
        self.options = options;
        crate::session::ui_store(&self.data, OPTIONS_KEY, &options);
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::locale::text("Choose").to_string().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                this.directory.update(cx, |d, cx| d.set_value(folder.display().to_string(), window, cx));
                this.changed(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The page of what is chosen, from the text as it is now; `None` when it is gone from the editor.
    fn body(&self, cx: &App) -> Option<String> {
        let view = self.view.upgrade()?;
        let view = view.read(cx);
        let state = view.state.read(cx);
        let text = state.text().to_string();
        let range = if self.selection { selected(view, cx)? } else { 0..text.len() };
        let theme = cx.theme();
        let scheme = &theme.highlight_theme.style;
        let (font, _) = theme::code_font();
        let around = Page {
            title: &self.name,
            tab_size: view.indent.tab_size,
            line_numbers: self.options.line_numbers,
            font: &font,
            color: scheme.editor_foreground.unwrap_or(theme.foreground),
            background: scheme.editor_background.unwrap_or(theme.background),
        };
        Some(page(&text, range.clone(), &state.painted_styles(&range), &around))
    }

    pub fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(cx).filter(|_| !self.writing) else { return };
        // A file made since the dialog looked is not replaced unasked.
        if !self.exists && target.exists() {
            return self.changed(cx);
        }
        let Some(body) = self.body(cx) else {
            self.error = Some(crate::locale::text("The text to export is no longer in the editor.").to_string());
            return cx.notify();
        };
        self.writing = true;
        cx.notify();
        let file = target.clone();
        let task = cx.background_spawn(async move {
            std::fs::create_dir_all(file.parent().unwrap_or(&file)).and_then(|()| std::fs::write(&file, body))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.writing = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        if this.options.open_in_browser
                            && let Err(e) = crate::tree::open_with_system(&target, cx)
                        {
                            tracing::warn!("open {}: {e}", target.display());
                        }
                        cx.emit(Exported(target));
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The page was written to this file.
pub struct Exported(pub PathBuf);

impl EventEmitter<Exported> for ExportHtmlDialog {}

impl Render for ExportHtmlDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let options = self.options;
        let what = RadioGroup::vertical("export-html-what")
            .child(Radio::new("export-html-file").label(crate::locale::message("File '{name}'", "name", &self.name)))
            .child(
                Radio::new("export-html-selection")
                    .label(crate::locale::text("Selected text"))
                    .disabled(!self.has_selection),
            )
            .selected_index(Some(self.selection as usize))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.selection = *i == 1 && this.has_selection;
                cx.notify();
            }));
        let browse = gpui_kit::component::button::Button::new("export-html-browse")
            .label(crate::locale::text("Browse\u{2026}"))
            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let exists = self.target(cx).filter(|_| self.exists).and_then(|t| Some(t.file_name()?.display().to_string()));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(500.))
            .child(what)
            .child(div().text_color(p.fg_muted).child(crate::locale::text("Output directory")))
            .child(
                div().flex().flex_row().gap_1().child(div().flex_1().child(Input::new(&self.directory))).child(browse),
            )
            .child(
                Checkbox::new("export-html-numbers")
                    .label(crate::locale::text("Show line numbers"))
                    .checked(options.line_numbers)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.set_options(Options { line_numbers: *on, ..options }, cx)
                    })),
            )
            .child(
                Checkbox::new("export-html-open")
                    .label(crate::locale::text("Open exported file in browser"))
                    .checked(options.open_in_browser)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.set_options(Options { open_in_browser: *on, ..options }, cx)
                    })),
            )
            .when_some(exists, |d, name| {
                let text = crate::locale::message("File '{name}' already exists.", "name", &name);
                d.child(div().debug_selector(|| "export-html-exists".into()).text_color(p.warning).child(text))
            })
            .when_some(self.error.clone(), |d, e| d.child(div().text_color(p.danger).child(e)))
    }
}

/// Opens the dialog on `view`.
pub fn open(view: &Entity<DocView>, data: PathBuf, window: &mut Window, cx: &mut App) -> Entity<ExportHtmlDialog> {
    use gpui_kit::component::Disableable as _;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::dialog::DialogFooter;
    let dialog = cx.new(|cx| ExportHtmlDialog::new(view, data, window, cx));
    let (shown, field) = (dialog.clone(), dialog.read(cx).directory.clone());
    window.open_dialog(cx, move |d, _, cx| {
        let (run, now) = (shown.clone(), shown.read(cx));
        let ready = !now.writing && now.target(cx).is_some();
        let label = if now.exists { "Overwrite" } else { "Export" };
        d.title(crate::locale::text("Export to HTML")).on_ok(|_, _, _| false).child(shown.clone()).footer(
            DialogFooter::new()
                .child(
                    Button::new("export-html-cancel")
                        .label(crate::locale::text("Cancel"))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("export-html-export")
                        .primary()
                        .disabled(!ready)
                        .label(crate::locale::text(label))
                        .on_click(move |_, window, cx| run.update(cx, |d, cx| d.export(window, cx))),
                ),
        )
    });
    // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
    window.defer(cx, move |window, cx| field.update(cx, |f, cx| f.focus(window, cx)));
    dialog
}

#[cfg(test)]
mod tests {
    use super::{Page, page};
    use gpui_kit::{FontWeight, HighlightStyle, black, rgb, white};

    fn shown(line_numbers: bool) -> Page<'static> {
        Page { title: "a<b>.rs", tab_size: 4, line_numbers, font: "Mono", color: black(), background: white() }
    }

    #[test]
    fn a_page_has_the_text_in_its_colours_line_by_line() {
        let text = "x\nlet a = \"<b>\n&\";\n";
        let red = HighlightStyle { color: Some(rgb(0xff0000).into()), ..Default::default() };
        let start = text.find('"').unwrap();
        let string = start..text.find(';').unwrap();
        let html = page(text, 2..text.len(), &[(string, red)], &shown(true));
        let code = html.split("<pre").nth(1).unwrap().split_once('>').unwrap().1;
        assert_eq!(
            code.split("</pre>").next().unwrap(),
            "<span class=\"line\">let a = <span style=\"color: #ff0000\">&quot;&lt;b&gt;</span>\n</span>\
             <span class=\"line\"><span style=\"color: #ff0000\">&amp;&quot;</span>;\n</span><span class=\"line\"></span>"
        );
        assert!(html.contains("<title>a&lt;b&gt;.rs</title>") && html.contains("counter-reset: line 1;"), "{html}");
        assert!(!page(text, 0..1, &[], &shown(false)).contains("counter"));
    }

    #[test]
    fn styles_outside_the_range_are_cut() {
        let bold = HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let html = page("abcdef", 2..4, &[(0..3, bold), (5..6, bold)], &shown(false));
        assert!(
            html.contains("<span class=\"line\"><span style=\"font-weight: 700\">c</span>d</span></pre>"),
            "{html}"
        );
    }
}
