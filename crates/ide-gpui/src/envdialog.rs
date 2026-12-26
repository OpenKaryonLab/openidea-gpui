//! The Environment Variables dialog of a run configuration (web: `features/run/EnvDialog.tsx`):
//! an editable table of user variables, Copy / Paste, and the inherited system variables.

use crate::backend::Backend;
use crate::run::parse_env;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use std::collections::{BTreeMap, BTreeSet};

/// The map of the rows; blank rows are ignored. The message names the first row that cannot be kept.
pub fn env_from_rows(rows: &[(String, String)]) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (key, value) in rows {
        let key = key.trim();
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if key.is_empty() {
            return Err("Environment variable names can't be empty".into());
        }
        if env.insert(key.to_owned(), value.clone()).is_some() {
            return Err(format!("Duplicate environment variable: {key}"));
        }
    }
    Ok(env)
}

/// A quoted value at the start of `text`, which may span lines, and the text after its closing quote.
fn quoted_value(text: &str) -> Option<(String, &str)> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut value = String::new();
    let mut chars = text[1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            c if c == quote => return Some((value, &text[i + 2..])),
            '\\' if quote == '"' => value.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                c => c,
            }),
            c => value.push(c),
        }
    }
    None
}

/// `.env` lines, read as `ide_run::envfile` does, except that `${VAR}` stays as written.
fn parse_dotenv(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_start();
        let line = match line.strip_prefix("export") {
            Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
            _ => line,
        };
        i += 1;
        let Some((key, after)) = line.split_once('=').filter(|(k, _)| !k.is_empty() && !line.starts_with('#')) else {
            continue;
        };
        let mut value = after.trim().to_owned();
        if value.starts_with(['"', '\'']) {
            let rest = std::iter::once(after.trim_start()).chain(lines[i..].iter().copied()).collect::<Vec<_>>();
            let rest = rest.join("\n");
            if let Some((quoted, tail)) = quoted_value(&rest) {
                let end = lines.len() - tail.split('\n').count();
                let tail = tail.split('\n').next().unwrap_or_default().trim_start();
                // Text after a quote on a later line: that quote opens another variable's value, this one is unclosed.
                if end + 1 == i || tail.is_empty() || tail.starts_with('#') {
                    value = quoted;
                    i = end + 1;
                }
            }
        } else {
            let comment =
                after.char_indices().zip(after.chars().skip(1)).find(|((_, c), n)| c.is_whitespace() && *n == '#');
            value = after[..comment.map_or(after.len(), |((at, _), _)| at)].trim().to_owned();
        }
        out.push((key.trim().to_owned(), value));
    }
    out
}

/// Pasted variables: `.env` lines, or the text of the one-line field (`A=1 "B=x y"`).
fn parse_pasted(text: &str) -> Vec<(String, String)> {
    let line = text.trim();
    if line.contains('\n') {
        return parse_dotenv(text);
    }
    let one = match line.split_once('=').and_then(|(_, v)| quoted_value(v.trim_start())) {
        Some((_, rest)) => rest.trim().is_empty() || rest.trim_start().starts_with('#'),
        // `A=1 B=2` and `"A=x y"` are the field's.
        None => {
            line.starts_with('#')
                || !line.starts_with(['"', '\'']) && !line.split_whitespace().skip(1).any(is_assignment)
        }
    };
    if one { parse_dotenv(line) } else { parse_env(line).into_iter().collect() }
}

fn is_assignment(word: &str) -> bool {
    word.trim_start_matches(['"', '\'']).split_once('=').is_some_and(|(key, _)| {
        !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }) && !word.starts_with("export")
}

/// A `NAME=value` line that a paste reads back, quoted only when the value needs it.
fn env_line(key: &str, value: &str) -> String {
    let line = format!("{key}={value}");
    // An opening quote could close on a later line.
    if !value.trim_start().starts_with(['"', '\'']) {
        let read = parse_pasted(&line);
        if read.len() == 1 && read[0].1 == value && !value.contains('\n') {
            return line;
        }
    }
    if !value.contains(['\'', '\r']) {
        return format!("{key}='{value}'");
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('\r', "\\r");
    format!("{key}=\"{escaped}\"")
}

/// Pasted variables replace rows with the same name and are appended otherwise.
pub fn paste_rows(rows: &[(String, String)], text: &str) -> Vec<(String, String)> {
    let mut out: Vec<_> = rows.iter().filter(|(k, v)| !k.is_empty() || !v.is_empty()).cloned().collect();
    for (key, value) in parse_pasted(text) {
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some(row) => row.1 = value,
            None => out.push((key, value)),
        }
    }
    out
}

/// The rows selected in the table, as clicks change them.
#[derive(Default)]
pub struct Selection {
    rows: BTreeSet<usize>,
    /// Where a Shift+click starts its range.
    anchor: Option<usize>,
}

impl Selection {
    /// `toggle` is Ctrl (Cmd on macOS), `extend` is Shift.
    pub fn click(&mut self, row: usize, toggle: bool, extend: bool) {
        if extend {
            let from = self.anchor.unwrap_or(row);
            self.rows = (from.min(row)..=from.max(row)).collect();
            self.anchor = Some(from);
            return;
        }
        if !toggle {
            self.rows.clear();
        }
        if !self.rows.remove(&row) {
            self.rows.insert(row);
        }
        self.anchor = Some(row);
    }

    pub fn contains(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }
}

pub struct EnvEditor {
    rows: Vec<(Entity<InputState>, Entity<InputState>)>,
    selected: Selection,
    /// The click that focuses a field has already changed the selection.
    clicked: bool,
    pub include: bool,
    system: Option<Vec<(String, String)>>,
    subs: Vec<Subscription>,
}

impl EnvEditor {
    pub fn new(
        env: &BTreeMap<String, String>,
        include: bool,
        backend: &Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            selected: Selection::default(),
            clicked: false,
            include,
            system: None,
            subs: Vec::new(),
        };
        for (k, v) in env {
            this.add(k, v, window, cx);
        }
        let task = backend.call(cx, |_, _| async { Ok(ops::run::run_system_env()) });
        cx.spawn(async move |this, cx| {
            let vars = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.system = Some(vars.into_iter().collect());
                cx.notify();
            })
            .ok();
        })
        .detach();
        this
    }

    pub fn add(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let make = |text: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text.to_owned()))
        };
        let (k, v) = (make(key, "Name", window, cx), make(value, "Value", window, cx));
        let index = self.rows.len();
        for input in [&k, &v] {
            self.subs.push(cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Focus) {
                    if !std::mem::take(&mut this.clicked) {
                        this.selected.click(index, false, false);
                    }
                    cx.notify();
                }
            }));
        }
        self.rows.push((k, v));
        cx.notify();
    }

    fn reload(&mut self, rows: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        self.subs.clear();
        self.selected = Selection::default();
        for (k, v) in rows {
            self.add(&k, &v, window, cx);
        }
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.rows.is_empty() {
            return;
        }
        let rows = self.values(cx).into_iter().enumerate().filter(|(i, _)| !self.selected.contains(*i));
        let rows = rows.map(|(_, row)| row).collect();
        self.reload(rows, window, cx);
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.click(index, Modifiers::default(), cx);
    }

    fn click(&mut self, index: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        self.selected.click(index, modifiers.secondary(cx), modifiers.shift);
        cx.notify();
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn system(&self) -> Option<&[(String, String)]> {
        self.system.as_deref()
    }

    pub fn set_include(&mut self, include: bool, cx: &mut Context<Self>) {
        self.include = include;
        cx.notify();
    }

    fn values(&self, cx: &App) -> Vec<(String, String)> {
        self.rows.iter().map(|(k, v)| (k.read(cx).value().to_string(), v.read(cx).value().to_string())).collect()
    }

    pub fn env(&self, cx: &App) -> Result<BTreeMap<String, String>, String> {
        env_from_rows(&self.values(cx))
    }

    pub fn copy(&self, cx: &mut Context<Self>) {
        let rows = self.values(cx);
        let all = self.selected.rows.is_empty();
        let rows = rows.iter().enumerate().filter(|(i, _)| all || self.selected.contains(*i));
        let text = rows.map(|(_, (k, v))| env_line(k, v)).collect::<Vec<_>>().join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = paste_rows(&self.values(cx), text);
        self.reload(rows, window, cx);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.paste_text(&text, window, cx);
        }
    }
}

impl Render for EnvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let muted = cx.theme().muted_foreground;
        let error = self.env(cx).err();
        let button = |id: &'static str,
                      label: &'static str,
                      cx: &mut Context<Self>,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .px(px(8.))
                .py(px(2.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
        };
        let overridden: Vec<String> = self.rows.iter().map(|(k, _)| k.read(cx).value().to_string()).collect();
        let user = self.rows.iter().enumerate().map(|(i, (k, v))| {
            div()
                .id(("env-row", i))
                .debug_selector(move || format!("env-row-{i}"))
                .flex()
                .flex_row()
                .gap_2()
                .when(self.selected.contains(i), |d| d.bg(p.tab_selected))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        let (k, v) = &this.rows[i];
                        // A field that has the focus already reports no new one.
                        let focused = [k, v].iter().any(|f| f.read(cx).focus_handle(cx).is_focused(window));
                        // Shift+click in the row being edited extends the text selection of its field.
                        if focused && e.modifiers.shift {
                            return;
                        }
                        this.clicked = !focused;
                        this.click(i, e.modifiers, cx);
                    }),
                )
                .child(div().flex_1().child(Input::new(k)))
                .child(div().flex_1().child(Input::new(v)))
        });
        let user: Vec<_> = user.collect();
        let system = self.system.iter().flatten().map(|(k, v)| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .text_size(metrics::fs_small())
                .when(overridden.contains(k) || !self.include, |d| d.opacity(0.5))
                .child(div().w(px(200.)).flex_none().overflow_hidden().child(k.clone()))
                .child(div().flex_1().overflow_hidden().child(v.clone()))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(520.))
            .child(div().text_color(muted).child("User environment variables:"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(button("env-add", "Add", cx, |this, window, cx| this.add("", "", window, cx)))
                    .child(button("env-remove", "Remove", cx, |this, window, cx| this.remove(window, cx)))
                    .child(button("env-copy", "Copy", cx, |this, _, cx| this.copy(cx)))
                    .child(button("env-paste", "Paste", cx, |this, window, cx| this.paste(window, cx))),
            )
            .child(div().id("env-rows").flex().flex_col().gap_1().max_h(px(180.)).overflow_y_scroll().children(user))
            .children(error.map(|e| {
                div().id("env-error").debug_selector(|| "env-error".into()).text_color(cx.theme().danger).child(e)
            }))
            .child(
                div()
                    .debug_selector(|| "env-include".into())
                    .child(
                        Checkbox::new("env-include-box")
                            .label("Include system environment variables")
                            .checked(self.include),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.set_include(!this.include, cx)),
                    ),
            )
            .child(div().id("env-system").flex().flex_col().max_h(px(180.)).overflow_y_scroll().children(system))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn pasted(text: &str) -> Vec<(String, String)> {
        parse_pasted(text)
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn pasted_env_lines_lose_their_comments_and_quotes() {
        let text = [
            "# database",
            "TITLE=\"My app\"   # shown in the header",
            "export PORT=8080\t# local",
            "EMPTY= # optional",
            "COLOR=#fff",
            "ANCHOR=/docs#top",
            "HASH='a # b'",
            r#"JSON="{\"a\": \"b\"}""#,
            r#"LINES="a\tb\nc""#,
            r"RAW='a\nb'",
            "URL=http://${HOST}/x",
            "bad",
        ]
        .join("\r\n");
        let want = [
            ("TITLE", "My app"),
            ("PORT", "8080"),
            ("EMPTY", ""),
            ("COLOR", "#fff"),
            ("ANCHOR", "/docs#top"),
            ("HASH", "a # b"),
            ("JSON", r#"{"a": "b"}"#),
            ("LINES", "a\tb\nc"),
            ("RAW", r"a\nb"),
            ("URL", "http://${HOST}/x"),
        ];
        assert_eq!(pasted(&text), pairs(&want));
    }

    #[test]
    fn a_quoted_value_spans_lines_and_an_unclosed_quote_does_not() {
        let key = "KEY=\"-----BEGIN KEY-----\r\nabc==\r\n# not a comment\r\n-----END KEY-----\" # key\r\nB=2";
        let value = "-----BEGIN KEY-----\nabc==\n# not a comment\n-----END KEY-----";
        assert_eq!(pasted(key), pairs(&[("KEY", value), ("B", "2")]));
        assert_eq!(pasted("A=\"x\nB='y\nC=3"), pairs(&[("A", "\"x"), ("B", "'y"), ("C", "3")]));
        assert_eq!(
            pasted("DIR=\"C:\\app\\\"\nB=\"2\"\nMSG='tis\nN='bob'"),
            pairs(&[("DIR", "\"C:\\app\\\""), ("B", "2"), ("MSG", "'tis"), ("N", "bob")])
        );
    }

    #[test]
    fn one_pasted_line_is_a_variable_or_the_text_of_the_field() {
        assert_eq!(pasted("export TITLE=\"My app\" # title"), pairs(&[("TITLE", "My app")]));
        assert_eq!(pasted("PORT=8080 # local\n"), pairs(&[("PORT", "8080")]));
        assert_eq!(pasted("A=two words"), pairs(&[("A", "two words")]));
        assert_eq!(pasted("# A=1"), pairs(&[]));
        assert_eq!(pasted("A=1 B=2"), pairs(&[("A", "1"), ("B", "2")]));
        assert_eq!(pasted("A=1 \"B=x y\""), pairs(&[("A", "1"), ("B", "x y")]));
    }

    #[test]
    fn copied_rows_paste_back_unchanged() {
        let values = [
            "",
            "1",
            "a b",
            " a ",
            "a # b",
            "#a",
            "a;b",
            "a\\\\b",
            "\"a\"",
            "it's",
            "'",
            " \"x",
            "'a' # \"$b\"",
            "a \nb",
            "a\r\nb='",
            "1 B=2",
        ];
        let rows: Vec<(String, String)> =
            values.iter().enumerate().map(|(i, v)| (format!("V{i}"), (*v).to_owned())).collect();
        let text = |rows: &[(String, String)]| rows.iter().map(|(k, v)| env_line(k, v)).collect::<Vec<_>>().join("\n");
        assert_eq!(paste_rows(&[], &text(&rows)), rows);
        for row in &rows {
            let row = std::slice::from_ref(row);
            assert_eq!(paste_rows(&[], &text(row)), row, "{}", text(row));
        }
        assert_eq!(text(&pairs(&[("A", "a b"), ("B", "a # b")])), "A=a b\nB='a # b'");
    }

    #[test]
    fn clicks_select_one_row_several_or_a_range() {
        let mut s = Selection::default();
        let rows = |s: &Selection| s.rows.iter().copied().collect::<Vec<_>>();
        s.click(1, false, false);
        s.click(3, true, false);
        assert_eq!(rows(&s), [1, 3]);
        s.click(1, true, false);
        assert_eq!(rows(&s), [3]);
        s.click(2, false, false);
        s.click(4, false, true);
        assert_eq!(rows(&s), [2, 3, 4]);
        s.click(1, false, true);
        assert_eq!(rows(&s), [1, 2]);
        s.click(0, false, false);
        assert_eq!(rows(&s), [0]);
    }
}
