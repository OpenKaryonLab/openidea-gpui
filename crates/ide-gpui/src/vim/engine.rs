//! The Vim engine (web: `vim/engine.ts`, on codemirror-vim): Normal, Insert, Visual and Visual Line modes, counts,
//! the operators `d` `c` `y` `>` `<` with motions and text objects, registers, `/` and `?` search, and the
//! mappings of the rc file. It works on a copy of the text and answers each key with one edit (the difference
//! it made), the new caret or selection, and undo or redo requests; typing in Insert mode stays with the editor.

use super::objects::object;
use super::text::*;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    /// IdeaVim's widget text.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        }
    }

    fn visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Register {
    pub text: String,
    pub linewise: bool,
}

/// What a key did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The key was Vim's: the editor must not see it.
    pub handled: bool,
    /// The one edit to make: the range of the text before and what replaces it.
    pub edit: Option<(Range<usize>, String)>,
    /// The selection after the edit (a caret when empty); reversed when the caret is at its start.
    pub selection: Option<(Range<usize>, bool)>,
    /// Undo (`true`) or redo this many times, after the edit.
    pub history: Option<(bool, usize)>,
    /// An IDE action to run (`<Action>(id)`, `:action id`, `:w`).
    pub action: Option<String>,
}

/// Which modes a mapping applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MapMode {
    Normal,
    Visual,
    Insert,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rhs {
    Keys(Vec<String>),
    Action(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub lhs: Vec<String>,
    pub rhs: Rhs,
    pub noremap: bool,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    /// The keys of the command being typed.
    pending: Vec<String>,
    /// Keys held while they may still become a mapping.
    typed: Vec<String>,
    registers: HashMap<char, Register>,
    /// `/` or `?` and the pattern while it is typed.
    pub cmdline: Option<String>,
    search: Option<(String, bool)>,
    anchor: usize,
    want_col: Option<usize>,
    last_find: Option<(char, char)>,
    maps: HashMap<MapMode, Vec<Mapping>>,
    /// Working copy of the text and the caret. Shared with the text the key came with until a command changes it, so
    /// a motion neither copies nor compares the document.
    text: Rc<String>,
    cur: usize,
    history: Option<(bool, usize)>,
    action: Option<String>,
    /// Keys mappings may still produce for the key being handled: a mapping that expands into itself stops here.
    budget: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

enum Parsed {
    More,
    Bad,
    Done,
}

/// The most keys mappings expand one typed key into (Vim stops a runaway mapping the same way, with `maxmapdepth`).
const MAPPED_KEYS_LIMIT: usize = 1000;

/// Prefixes of [`Outcome::action`] for what is not an IDE action: `window:l2`, `actionlist:pattern`.
pub const WINDOW_COMMAND: &str = "window:";
pub const ACTION_LIST: &str = "actionlist:";

const WINDOW_KEYS: &str = "hjklwWptbvscqoxrRHJKL";

/// The canonical spelling of special keys in mappings and in [`Vim::key`].
pub fn canonical(key: &str) -> String {
    let lower = key.to_ascii_lowercase();
    match lower.as_str() {
        "<esc>" | "<c-[>" => "<Esc>".into(),
        "<cr>" | "<enter>" | "<return>" => "<CR>".into(),
        "<bs>" | "<backspace>" => "<BS>".into(),
        "<space>" => " ".into(),
        "<tab>" => "<Tab>".into(),
        "<lt>" => "<".into(),
        "<bar>" => "|".into(),
        "<bslash>" => "\\".into(),
        "<del>" | "<delete>" => "<Del>".into(),
        "<left>" => "<Left>".into(),
        "<right>" => "<Right>".into(),
        "<up>" => "<Up>".into(),
        "<down>" => "<Down>".into(),
        _ if lower.starts_with("<c-") && lower.len() == 5 => format!("<C-{}>", &lower[3..4]),
        _ if (lower.starts_with("<a-") || lower.starts_with("<m-")) && lower.len() == 5 => {
            format!("<A-{}>", &lower[3..4])
        }
        _ => key.to_owned(),
    }
}

/// `d<C-r>iw` → `["d", "<C-r>", "i", "w"]`.
pub fn parse_keys(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(end) = rest.find('>').filter(|e| *e > 1 && !rest[1..*e].contains(['<', ' ']))
        {
            out.push(canonical(&rest[..=end]));
            rest = &rest[end + 1..];
            continue;
        }
        out.push(c.to_string());
        rest = &rest[c.len_utf8()..];
    }
    out
}

impl Vim {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, name: char) -> Option<&Register> {
        self.registers.get(&name)
    }

    pub fn has_insert_maps(&self) -> bool {
        self.maps.get(&MapMode::Insert).is_some_and(|m| !m.is_empty())
    }

    /// Whether `key` may start or go on with a mapping of the mode.
    pub fn mapped_key(&self, key: &str) -> bool {
        let maps = self.map_mode().and_then(|m| self.maps.get(&m));
        maps.is_some_and(|m| m.iter().any(|m| m.lhs.get(self.typed.len()).is_some_and(|k| k == key)))
    }

    /// Whether `<C-w>` has been pressed and waits for its window command.
    pub fn window_pending(&self) -> bool {
        self.pending.iter().any(|k| k == "<C-w>")
    }

    /// Normal mode with no command begun: Escape has nothing to end.
    pub fn idle(&self) -> bool {
        self.mode == Mode::Normal && self.pending.is_empty() && self.typed.is_empty() && self.cmdline.is_none()
    }

    pub fn typing_command_line(&self) -> bool {
        self.cmdline.is_some()
    }

    pub fn set_maps(&mut self, maps: HashMap<MapMode, Vec<Mapping>>) {
        self.maps = maps;
    }

    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.pending.clear();
        self.typed.clear();
        self.cmdline = None;
    }

    /// The status bar text: the mode, or the search being typed.
    pub fn status(&self) -> String {
        match &self.cmdline {
            Some(line) => line.clone(),
            None => self.mode.label().to_owned(),
        }
    }

    /// Enters Normal mode from outside (turning Vim on): the caret goes onto a character.
    pub fn enter_normal(&mut self, text: &str, selection: Range<usize>) -> Range<usize> {
        self.reset();
        let at = clamp_normal(text, selection.start);
        at..at
    }

    /// One key (`"d"`, `"<Esc>"`, `"<C-r>"`) with the text and the editor's selection now.
    pub fn key(&mut self, key: &str, text: &str, selection: Range<usize>, reversed: bool) -> Outcome {
        self.key_shared(key, Rc::new(text.to_owned()), selection, reversed)
    }

    /// [`Self::key`] for a text the engine may keep without copying it.
    pub fn key_shared(&mut self, key: &str, text: Rc<String>, selection: Range<usize>, reversed: bool) -> Outcome {
        self.text = text.clone();
        let (start, end) = (selection.start.min(text.len()), selection.end.min(text.len()));
        let last = prev(&text, end.max(next(&text, start)));
        self.cur = if self.mode.visual() && !reversed { last } else { start };
        if self.mode.visual() {
            self.anchor = if reversed { last } else { start };
        }
        self.history = None;
        self.action = None;
        self.budget = MAPPED_KEYS_LIMIT;
        let mode = self.map_mode();
        let handled = self.mapped(key.to_owned(), mode, 0);
        self.finish(&text, handled)
    }

    /// Types the keys held for an Insert mode mapping that will not come now.
    pub fn flush(&mut self, text: &str, selection: Range<usize>) -> Option<Outcome> {
        if self.typed.is_empty() {
            return None;
        }
        let text = Rc::new(text.to_owned());
        self.text = text.clone();
        self.cur = selection.start.min(text.len());
        self.history = None;
        self.action = None;
        let insert = self.mode == Mode::Insert;
        for k in std::mem::take(&mut self.typed) {
            if insert && k.chars().count() == 1 {
                self.insert_text(&k);
            }
        }
        Some(self.finish(&text, false))
    }

    /// Focus moved to another editor: what was being typed is dropped, Insert mode stays.
    pub fn leave_editor(&mut self) {
        let mode = if self.mode == Mode::Insert { Mode::Insert } else { Mode::Normal };
        self.reset();
        self.mode = mode;
    }

    fn map_mode(&self) -> Option<MapMode> {
        // Mappings apply to whole commands, not to the keys of one being typed.
        if self.cmdline.is_some() || !self.pending.is_empty() && self.mode != Mode::Insert {
            return None;
        }
        Some(match self.mode {
            Mode::Normal => MapMode::Normal,
            Mode::Insert => MapMode::Insert,
            Mode::Visual | Mode::VisualLine => MapMode::Visual,
        })
    }

    /// Runs `key` through the mappings of `mode`, then the engine. Returns whether Vim took it.
    fn mapped(&mut self, key: String, mode: Option<MapMode>, depth: usize) -> bool {
        let Some(mode) = mode.filter(|_| depth < 20) else { return self.exec(&key) };
        let maps = self.maps.get(&mode).cloned().unwrap_or_default();
        if maps.is_empty() {
            return self.exec(&key);
        }
        self.typed.push(key);
        let typed = self.typed.clone();
        if let Some(m) = maps.iter().find(|m| m.lhs == typed) {
            self.typed.clear();
            match &m.rhs {
                Rhs::Action(id) => self.action = Some(id.clone()),
                Rhs::Keys(keys) => {
                    for k in keys {
                        if self.budget == 0 {
                            break;
                        }
                        self.budget -= 1;
                        let next = if m.noremap { None } else { self.map_mode() };
                        if !self.mapped(k.clone(), next, depth + 1)
                            && self.mode == Mode::Insert
                            && k.chars().count() == 1
                        {
                            self.insert_text(k);
                        }
                    }
                }
            }
            return true;
        }
        if maps.iter().any(|m| m.lhs.len() > typed.len() && m.lhs.starts_with(&typed)) {
            return true;
        }
        self.typed.clear();
        let mut handled = false;
        for (i, k) in typed.iter().enumerate() {
            if mode == MapMode::Insert && i + 1 < typed.len() && self.mode == Mode::Insert {
                // Keys held for an Insert mode mapping that did not come are typed now.
                if k.chars().count() == 1 {
                    self.insert_text(k);
                    continue;
                }
            }
            let took = self.exec(k);
            if !took && self.mode == Mode::Insert && typed.len() > 1 && k.chars().count() == 1 {
                self.insert_text(k);
                handled = true;
            } else {
                handled |= took;
            }
        }
        handled
    }

    fn insert_text(&mut self, s: &str) {
        Rc::make_mut(&mut self.text).insert_str(self.cur, s);
        self.cur += s.len();
    }

    fn finish(&mut self, before: &Rc<String>, handled: bool) -> Outcome {
        // Still the text the key came with: nothing changed it, so there is nothing to compare.
        let edit = if Rc::ptr_eq(before, &self.text) { None } else { diff(before, &self.text) };
        let t = &self.text;
        let selection = if !handled && edit.is_none() {
            None
        } else if self.mode.visual() {
            let (a, c) = (self.anchor.min(t.len()), self.cur.min(t.len()));
            let range = if self.mode == Mode::VisualLine {
                let (lo, hi) = (a.min(c), a.max(c));
                line_start(t, lo)..line_end(t, hi)
            } else {
                a.min(c)..next(t, a.max(c)).min(t.len())
            };
            Some((range, c < a))
        } else {
            let at = if self.mode == Mode::Insert { self.cur.min(t.len()) } else { clamp_normal(t, self.cur) };
            Some((at..at, false))
        };
        Outcome { handled, edit, selection, history: self.history.take(), action: self.action.take() }
    }

    /// The engine proper; `false` leaves the key to the editor (typing in Insert mode).
    fn exec(&mut self, key: &str) -> bool {
        if let Some(line) = self.cmdline.as_mut() {
            match key {
                "<Esc>" => self.cmdline = None,
                "<CR>" => {
                    let line = self.cmdline.take().unwrap_or_default();
                    self.command_line(&line);
                }
                "<BS>" => {
                    line.pop();
                    if line.is_empty() {
                        self.cmdline = None;
                    }
                }
                k if k.chars().count() == 1 => line.push_str(k),
                _ => {}
            }
            return true;
        }
        if self.mode == Mode::Insert {
            if key == "<Esc>" || key == "<C-c>" {
                self.mode = Mode::Normal;
                if self.cur > line_start(&self.text, self.cur) {
                    self.cur = prev(&self.text, self.cur);
                }
                return true;
            }
            return false;
        }
        if key == "<Esc>" || key == "<C-c>" {
            // With nothing to cancel the editor gets Escape too, to close its popups.
            let was = !self.pending.is_empty() || self.mode.visual();
            self.pending.clear();
            if self.mode.visual() {
                self.mode = Mode::Normal;
            }
            return was;
        }
        self.pending.push(key.to_owned());
        match self.run() {
            Parsed::More => {}
            Parsed::Bad | Parsed::Done => self.pending.clear(),
        }
        true
    }

    fn command_line(&mut self, line: &str) {
        let (kind, rest) = line.split_at(line.chars().next().map_or(0, char::len_utf8));
        match kind {
            "/" | "?" => {
                if !rest.is_empty() {
                    self.search = Some((rest.to_owned(), kind == "?"));
                }
                if let Some(at) = self.find_match(false, 1) {
                    self.cur = at;
                }
            }
            ":" => {
                let cmd = rest.trim();
                if let Ok(n) = cmd.parse::<usize>() {
                    self.cur = first_non_blank(&self.text, start_of_line(&self.text, n.saturating_sub(1)));
                } else if let Some(id) = cmd.strip_prefix("action ") {
                    self.action = Some(id.trim().to_owned());
                } else {
                    match cmd {
                        "w" | "write" => self.action = Some("SaveDocument".into()),
                        "wa" | "wall" => self.action = Some("SaveAll".into()),
                        "q" | "quit" => self.action = Some("CloseContent".into()),
                        "noh" | "nohlsearch" => {}
                        _ => self.window_ex(cmd),
                    }
                }
            }
            _ => {}
        }
    }

    /// `:split`, `:vsplit`, `:only`, `:close`, `:wincmd [count] key` and `:actionlist [pattern]`.
    fn window_ex(&mut self, cmd: &str) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        let whole = |short: &str, long: &str| name.starts_with(short) && long.starts_with(name);
        if whole("actionl", "actionlist") {
            self.action = Some(format!("{ACTION_LIST}{}", arg.trim()));
        } else if whole("winc", "wincmd") {
            let keys = parse_keys(&arg.split_whitespace().collect::<String>());
            let (count, n) = count_of(&keys);
            if let [key] = &keys[n..] {
                self.window_command(key, count.unwrap_or(1));
            }
        } else if whole("sp", "split") {
            self.window_command("s", 1);
        } else if whole("vs", "vsplit") {
            self.window_command("v", 1);
        } else if whole("on", "only") {
            self.window_command("o", 1);
        } else if whole("clo", "close") {
            self.window_command("c", 1);
        }
    }

    fn window_command(&mut self, key: &str, count: usize) {
        let key = match key {
            "<Left>" => "h",
            "<Down>" => "j",
            "<Up>" => "k",
            "<Right>" => "l",
            k => k.strip_prefix("<C-").and_then(|k| k.strip_suffix('>')).unwrap_or(k),
        };
        if key.len() == 1 && WINDOW_KEYS.contains(key) {
            self.action = Some(format!("{WINDOW_COMMAND}{key}{count}"));
        }
    }

    /// The next match of the last search from the caret (`reverse` flips its direction), wrapping around.
    fn find_match(&self, reverse: bool, count: usize) -> Option<usize> {
        let (pattern, back) = self.search.as_ref()?;
        let back = *back != reverse;
        let t = &self.text;
        let mut at = self.cur;
        for _ in 0..count.max(1) {
            at = if back {
                t[..at].rfind(pattern.as_str()).or_else(|| t.rfind(pattern.as_str()))?
            } else {
                let from = next(t, at);
                t[from..].find(pattern.as_str()).map(|p| from + p).or_else(|| t.find(pattern.as_str()))?
            };
        }
        Some(at)
    }

    /// Parses `pending` and runs it when it is a whole command.
    fn run(&mut self) -> Parsed {
        let keys = self.pending.clone();
        let mut i = 0;
        let mut reg = '"';
        if keys.first().map(String::as_str) == Some("\"") {
            let Some(r) = keys.get(1) else { return Parsed::More };
            reg = r.chars().next().unwrap_or('"');
            i = 2;
        }
        let (count1, n) = count_of(&keys[i..]);
        i += n;
        let Some(k) = keys.get(i) else { return Parsed::More };
        let count = count1.unwrap_or(1);
        let visual = self.mode.visual();
        if k == "<C-w>" {
            let (count2, n) = count_of(&keys[i + 1..]);
            let Some(key) = keys.get(i + 1 + n) else { return Parsed::More };
            self.window_command(key, count2.unwrap_or(count));
            return Parsed::Done;
        }
        let op = match k.as_str() {
            "d" | "c" | "y" | ">" | "<" => Some(k.clone()),
            "g" => match keys.get(i + 1).map(String::as_str) {
                None => return Parsed::More,
                Some("u" | "U" | "~") => Some(format!("g{}", keys[i + 1])),
                _ => None,
            },
            _ => None,
        };
        if let Some(op) = op {
            i += op.len();
            if visual {
                let range = self.visual_range();
                self.operate(&op, range, reg);
                return Parsed::Done;
            }
            let (count2, n) = count_of(&keys[i..]);
            i += n;
            let total = count * count2.unwrap_or(1);
            let Some(m) = keys.get(i) else { return Parsed::More };
            // `dd`, `cc`, `yy`, `>>`, `gUU`…
            if *m == op[op.len() - 1..] || (op.len() == 2 && *m == op[1..]) {
                let s = line_start(&self.text, self.cur);
                let last = (line_of(&self.text, self.cur) + total - 1).min(line_count(&self.text) - 1);
                let e = line_end(&self.text, start_of_line(&self.text, last));
                self.operate(&op, (s..e, Kind::Linewise), reg);
                return Parsed::Done;
            }
            if (m == "i" || m == "a") && keys.get(i + 1).is_none() {
                return Parsed::More;
            }
            if m == "i" || m == "a" {
                let kind = keys[i + 1].chars().next().unwrap_or(' ');
                let Some(range) = object(&self.text, self.cur, m == "i", kind) else { return Parsed::Bad };
                self.operate(&op, (range, Kind::Exclusive), reg);
                return Parsed::Done;
            }
            let rest: Vec<String> = keys[i..].to_vec();
            return match self.motion(&rest, total, count1.is_some() || count2.is_some(), Some(&op)) {
                Some(Ok((to, kind))) => {
                    let mut range = self.span(self.cur, to, kind);
                    if op == "c" && matches!(rest[0].as_str(), "w" | "W") {
                        // `cw` changes to the end of the word, not over the blanks after it.
                        let t = &self.text;
                        while range.0.end > range.0.start
                            && char_at(t, prev(t, range.0.end)).is_some_and(char::is_whitespace)
                            && char_at(t, self.cur).is_some_and(|c| !c.is_whitespace())
                        {
                            range.0.end = prev(t, range.0.end);
                        }
                    }
                    self.operate(&op, range, reg);
                    Parsed::Done
                }
                Some(Err(())) => Parsed::Bad,
                None => Parsed::More,
            };
        }
        if visual && (k == "i" || k == "a") {
            let Some(kind) = keys.get(i + 1) else { return Parsed::More };
            if let Some(r) = object(&self.text, self.cur, k == "i", kind.chars().next().unwrap_or(' '))
                && r.end > r.start
            {
                self.anchor = r.start;
                self.cur = prev(&self.text, r.end);
            }
            return Parsed::Done;
        }
        if let Some(done) = self.command(&keys[i..], count, reg, count1.is_some()) {
            return done;
        }
        match self.motion(&keys[i..], count, count1.is_some(), None) {
            Some(Ok((to, kind))) => {
                self.cur = if kind == Kind::Linewise && !matches!(keys[i].as_str(), "j" | "k" | "<Down>" | "<Up>") {
                    first_non_blank(&self.text, to)
                } else {
                    to
                };
                if !matches!(keys[i].as_str(), "j" | "k" | "<Down>" | "<Up>") {
                    self.want_col = None;
                }
                if !visual {
                    self.cur = clamp_normal(&self.text, self.cur);
                }
                Parsed::Done
            }
            Some(Err(())) => Parsed::Bad,
            None => Parsed::More,
        }
    }

    /// The selection of Visual mode as an operator range.
    fn visual_range(&mut self) -> (Range<usize>, Kind) {
        let t = &self.text;
        let (lo, hi) = (self.anchor.min(self.cur), self.anchor.max(self.cur));
        let range = if self.mode == Mode::VisualLine {
            (line_start(t, lo)..line_end(t, hi), Kind::Linewise)
        } else {
            (lo..next(t, hi).min(t.len()), Kind::Exclusive)
        };
        self.mode = Mode::Normal;
        range
    }

    /// The range an operator covers from `from` to `to`.
    fn span(&self, from: usize, to: usize, kind: Kind) -> (Range<usize>, Kind) {
        let t = &self.text;
        let (lo, hi) = (from.min(to), from.max(to));
        match kind {
            Kind::Exclusive => (lo..hi, kind),
            Kind::Inclusive => (lo..next(t, hi).min(t.len()), Kind::Exclusive),
            Kind::Linewise => (line_start(t, lo)..line_end(t, hi), kind),
        }
    }

    fn store(&mut self, reg: char, text: String, linewise: bool, delete: bool) {
        let r = Register { text, linewise };
        if reg == '_' {
            return;
        }
        if reg.is_ascii_uppercase() {
            let e = self.registers.entry(reg.to_ascii_lowercase()).or_default();
            e.text.push_str(&r.text);
            e.linewise |= linewise;
            let r = e.clone();
            self.registers.insert('"', r);
            return;
        }
        if reg != '"' {
            self.registers.insert(reg, r.clone());
        } else if delete {
            if linewise || r.text.contains('\n') {
                for n in (1..9).rev() {
                    if let Some(prev) = self.registers.get(&char::from(b'0' + n)).cloned() {
                        self.registers.insert(char::from(b'1' + n), prev);
                    }
                }
                self.registers.insert('1', r.clone());
            } else {
                self.registers.insert('-', r.clone());
            }
        } else {
            self.registers.insert('0', r.clone());
        }
        self.registers.insert('"', r);
    }

    fn operate(&mut self, op: &str, (range, kind): (Range<usize>, Kind), reg: char) {
        let t = self.text.clone();
        let t = t.as_str();
        match (op, kind) {
            ("y", _) => {
                let text = if kind == Kind::Linewise {
                    format!("{}\n", &t[range.clone()])
                } else {
                    t[range.clone()].to_owned()
                };
                self.store(reg, text, kind == Kind::Linewise, false);
                self.cur = range.start;
            }
            ("d", Kind::Linewise) => {
                self.store(reg, format!("{}\n", &t[range.clone()]), true, true);
                let (s, e) = if range.end < t.len() {
                    (range.start, range.end + 1)
                } else {
                    (range.start.saturating_sub(usize::from(range.start > 0)), range.end)
                };
                Rc::make_mut(&mut self.text).replace_range(s..e, "");
                self.cur = first_non_blank(&self.text, s.min(self.text.len()));
            }
            ("d", _) => {
                self.store(reg, t[range.clone()].to_owned(), false, true);
                Rc::make_mut(&mut self.text).replace_range(range.clone(), "");
                self.cur = range.start;
            }
            ("c", Kind::Linewise) => {
                self.store(reg, format!("{}\n", &t[range.clone()]), true, true);
                let indent = indent_of(t, range.start).to_owned();
                Rc::make_mut(&mut self.text).replace_range(range.clone(), &indent);
                self.cur = range.start + indent.len();
                self.mode = Mode::Insert;
            }
            ("c", _) => {
                self.store(reg, t[range.clone()].to_owned(), false, true);
                Rc::make_mut(&mut self.text).replace_range(range.clone(), "");
                self.cur = range.start;
                self.mode = Mode::Insert;
            }
            (">" | "<", _) => {
                let (first, last) = (line_of(t, range.start), line_of(t, range.end.max(range.start)));
                let mut out = String::new();
                for (n, line) in t.split('\n').enumerate() {
                    if n > 0 {
                        out.push('\n');
                    }
                    if (first..=last).contains(&n) {
                        if op == ">" {
                            if !line.is_empty() {
                                out.push_str("    ");
                            }
                            out.push_str(line);
                        } else {
                            let cut = line.len() - line.trim_start_matches(' ').len();
                            let cut = if line.starts_with('\t') { 1 } else { cut.min(4) };
                            out.push_str(&line[cut..]);
                        }
                    } else {
                        out.push_str(line);
                    }
                }
                self.text = Rc::new(out);
                self.cur = first_non_blank(&self.text, start_of_line(&self.text, first));
            }
            ("gu" | "gU" | "g~", _) => {
                let r = range.clone();
                let s: String = t[r.clone()]
                    .chars()
                    .map(|c| match op {
                        "gu" => c.to_lowercase().next().unwrap_or(c),
                        "gU" => c.to_uppercase().next().unwrap_or(c),
                        _ => toggle_case(c),
                    })
                    .collect();
                if s.len() == r.len() {
                    Rc::make_mut(&mut self.text).replace_range(r.clone(), &s);
                }
                self.cur = r.start;
            }
            _ => {}
        }
    }

    /// A motion with its count: `None` while it needs more keys, `Err` when it is not one.
    fn motion(
        &mut self,
        keys: &[String],
        n: usize,
        counted: bool,
        op: Option<&str>,
    ) -> Option<Result<(usize, Kind), ()>> {
        let t = self.text.clone();
        let t = t.as_str();
        let cur = self.cur;
        let k = keys.first()?.as_str();
        let ok = |at: usize, kind: Kind| Some(Ok((at, kind)));
        match k {
            "h" | "<Left>" | "<BS>" => {
                let s = line_start(t, cur);
                let mut at = cur;
                for _ in 0..n {
                    if at > s {
                        at = prev(t, at);
                    }
                }
                ok(at, Kind::Exclusive)
            }
            "l" | "<Right>" | " " => {
                let e = line_end(t, cur);
                let mut at = cur;
                for _ in 0..n {
                    if at < e {
                        at = next(t, at);
                    }
                }
                if op.is_none() && !self.mode.visual() {
                    at = clamp_normal(t, at);
                }
                ok(at.min(e), Kind::Exclusive)
            }
            "j" | "k" | "<Down>" | "<Up>" | "+" | "-" | "<CR>" => {
                let line = line_of(t, cur);
                let down = matches!(k, "j" | "<Down>" | "+" | "<CR>");
                let target = if down { (line + n).min(line_count(t) - 1) } else { line.saturating_sub(n) };
                let col = *self.want_col.get_or_insert_with(|| column(t, cur));
                let s = start_of_line(t, target);
                if matches!(k, "+" | "-" | "<CR>") {
                    return ok(first_non_blank(t, s), Kind::Linewise);
                }
                ok(at_column(t, s, col, self.mode.visual()), Kind::Linewise)
            }
            "w" | "W" => {
                let big = k == "W";
                let mut at = cur;
                for i in 0..n {
                    let line = line_of(t, at);
                    let next_at = word_forward(t, at, big);
                    if op.is_some() && line_of(t, next_at) > line && (i + 1 == n || next_at >= t.len()) {
                        // An operator stops at the end of the line, as Vim's `dw` on the last word.
                        at = line_end(t, at);
                        break;
                    } else {
                        at = next_at;
                    }
                }
                ok(at.min(t.len()), Kind::Exclusive)
            }
            "e" | "E" => {
                let mut at = cur;
                for _ in 0..n {
                    at = word_end(t, at, k == "E");
                }
                ok(at, Kind::Inclusive)
            }
            "b" | "B" => {
                let mut at = cur;
                for _ in 0..n {
                    at = word_back(t, at, k == "B");
                }
                ok(at, Kind::Exclusive)
            }
            "0" => ok(line_start(t, cur), Kind::Exclusive),
            "^" => ok(first_non_blank(t, cur), Kind::Exclusive),
            "$" => {
                let line = (line_of(t, cur) + n - 1).min(line_count(t) - 1);
                let s = start_of_line(t, line);
                let e = line_end(t, s);
                if op.is_some() {
                    ok(e, Kind::Exclusive)
                } else {
                    self.want_col = Some(usize::MAX);
                    ok(if e > s { prev(t, e) } else { e }, Kind::Inclusive)
                }
            }
            "G" => {
                let line = if counted { n - 1 } else { line_count(t) - 1 };
                ok(start_of_line(t, line.min(line_count(t) - 1)), Kind::Linewise)
            }
            "g" => match keys.get(1).map(String::as_str) {
                None => None,
                Some("g") => ok(start_of_line(t, n.saturating_sub(1)), Kind::Linewise),
                Some("e") => {
                    let mut at = cur;
                    for _ in 0..n {
                        at = word_end_back(t, at, false);
                    }
                    ok(at, Kind::Inclusive)
                }
                _ => Some(Err(())),
            },
            "f" | "F" | "t" | "T" => {
                let c = keys.get(1)?.chars().next()?;
                self.last_find = Some((k.chars().next().unwrap_or('f'), c));
                self.find_char(k.chars().next().unwrap_or('f'), c, n, false)
            }
            ";" | "," => {
                let Some((f, c)) = self.last_find else { return Some(Err(())) };
                let f = if k == "," { flip_find(f) } else { f };
                self.find_char(f, c, n, true)
            }
            "%" => {
                let e = line_end(t, cur);
                let mut i = cur;
                while i < e && !matches!(char_at(t, i), Some('(' | ')' | '[' | ']' | '{' | '}')) {
                    i = next(t, i);
                }
                let c = char_at(t, i).filter(|_| i < e);
                let Some(c) = c else { return Some(Err(())) };
                let (open, close) = match c {
                    '(' | ')' => ('(', ')'),
                    '[' | ']' => ('[', ']'),
                    _ => ('{', '}'),
                };
                let target =
                    if c == open { matching_forward(t, i, open, close) } else { matching_back(t, i, open, close) };
                match target {
                    Some(at) => ok(at, Kind::Inclusive),
                    None => Some(Err(())),
                }
            }
            "n" | "N" => match self.find_match(k == "N", n) {
                Some(at) => ok(at, Kind::Exclusive),
                None => Some(Err(())),
            },
            _ => Some(Err(())),
        }
    }

    fn find_char(&self, f: char, c: char, n: usize, repeat: bool) -> Option<Result<(usize, Kind), ()>> {
        let t = &self.text;
        let (s, e) = (line_start(t, self.cur), line_end(t, self.cur));
        let mut at = self.cur;
        for i in 0..n {
            let skip = repeat && i == 0 && matches!(f, 't' | 'T');
            match f {
                'f' | 't' => {
                    let mut j = next(t, at);
                    if skip || (f == 't' && i > 0) {
                        j = next(t, j);
                    }
                    let from = j;
                    let found = t[from.min(e)..e].find(c).map(|p| from + p);
                    let Some(p) = found else { return Some(Err(())) };
                    at = if f == 't' { prev(t, p) } else { p };
                }
                _ => {
                    let mut j = at;
                    if skip || (f == 'T' && i > 0) {
                        j = prev(t, j);
                    }
                    let found = t[s..j.max(s)].rfind(c).map(|p| s + p);
                    let Some(p) = found else { return Some(Err(())) };
                    at = if f == 'T' { next(t, p) } else { p };
                }
            }
        }
        Some(Ok((at, if matches!(f, 'f' | 't') { Kind::Inclusive } else { Kind::Exclusive })))
    }

    /// Commands that are not motions; `None` when `keys` is not one.
    fn command(&mut self, keys: &[String], n: usize, reg: char, counted: bool) -> Option<Parsed> {
        let k = keys.first()?.as_str();
        let visual = self.mode.visual();
        let t = self.text.clone();
        let t = t.as_str();
        let cur = self.cur;
        let done = Some(Parsed::Done);
        match k {
            "i" | "a" | "I" | "A" | "o" | "O" if !visual => {
                self.mode = Mode::Insert;
                match k {
                    "a" => self.cur = next(t, cur).min(line_end(t, cur)),
                    "I" => self.cur = first_non_blank(t, cur),
                    "A" => self.cur = line_end(t, cur),
                    "o" => {
                        let e = line_end(t, cur);
                        let indent = indent_of(t, cur).to_owned();
                        Rc::make_mut(&mut self.text).insert_str(e, &format!("\n{indent}"));
                        self.cur = e + 1 + indent.len();
                    }
                    "O" => {
                        let s = line_start(t, cur);
                        let indent = indent_of(t, cur).to_owned();
                        Rc::make_mut(&mut self.text).insert_str(s, &format!("{indent}\n"));
                        self.cur = s + indent.len();
                    }
                    _ => {}
                }
                done
            }
            "v" | "V" => {
                let target = if k == "v" { Mode::Visual } else { Mode::VisualLine };
                if self.mode == target {
                    self.mode = Mode::Normal;
                } else {
                    if !visual {
                        self.anchor = cur;
                    }
                    self.mode = target;
                }
                done
            }
            "o" if visual => {
                std::mem::swap(&mut self.anchor, &mut self.cur);
                done
            }
            "x" | "X" | "D" | "C" | "s" | "S" | "Y" if visual => {
                let op = match k {
                    "x" | "X" | "D" => "d",
                    "C" | "s" | "S" => "c",
                    _ => "y",
                };
                let range = if matches!(k, "X" | "D" | "C" | "S" | "Y") {
                    self.mode = Mode::VisualLine;
                    self.visual_range()
                } else {
                    self.visual_range()
                };
                self.operate(op, range, reg);
                done
            }
            "x" | "X" | "D" | "C" | "s" | "S" | "Y" => {
                let expanded = match k {
                    "x" => "dl",
                    "X" => "dh",
                    "D" => "d$",
                    "C" => "c$",
                    "s" => "cl",
                    "S" => "cc",
                    _ => "yy",
                };
                if (k == "x" || k == "s") && line_start(t, cur) == line_end(t, cur) {
                    if k == "s" {
                        self.mode = Mode::Insert;
                    }
                    return done;
                }
                let mut pending: Vec<String> = Vec::new();
                if reg != '"' {
                    pending.extend(["\"".to_owned(), reg.to_string()]);
                }
                if counted {
                    pending.extend(n.to_string().chars().map(|c| c.to_string()));
                }
                pending.extend(expanded.chars().map(|c| c.to_string()));
                self.pending = pending;
                let _ = self.run();
                done
            }
            "p" | "P" => {
                let Some(r) = self.registers.get(&reg).cloned() else { return done };
                if visual {
                    let (range, kind) = self.visual_range();
                    let (range, linewise) = (range, kind == Kind::Linewise);
                    let text = if r.linewise && !linewise {
                        format!("\n{}", r.text.trim_end_matches('\n'))
                    } else if linewise {
                        r.text.trim_end_matches('\n').to_owned()
                    } else {
                        r.text.clone()
                    };
                    let old = t[range.clone()].to_owned();
                    Rc::make_mut(&mut self.text).replace_range(range.clone(), &text);
                    self.cur = range.start;
                    self.store('"', if linewise { old + "\n" } else { old }, linewise, true);
                    return done;
                }
                let body = r.text.repeat(n);
                if r.linewise {
                    let at = if k == "p" {
                        let e = line_end(t, cur);
                        if e >= t.len() {
                            Rc::make_mut(&mut self.text).push('\n');
                            Rc::make_mut(&mut self.text).push_str(body.trim_end_matches('\n'));
                            e + 1
                        } else {
                            Rc::make_mut(&mut self.text).insert_str(e + 1, &body);
                            e + 1
                        }
                    } else {
                        let s = line_start(t, cur);
                        Rc::make_mut(&mut self.text).insert_str(s, &body);
                        s
                    };
                    self.cur = first_non_blank(&self.text, at);
                } else {
                    let at = if k == "p" && line_start(t, cur) < line_end(t, cur) { next(t, cur) } else { cur };
                    Rc::make_mut(&mut self.text).insert_str(at, &body);
                    self.cur = prev(&self.text, at + body.len()).max(at);
                }
                done
            }
            "u" if !visual => {
                self.history = Some((true, n));
                done
            }
            "<C-r>" => {
                self.history = Some((false, n));
                done
            }
            "r" => {
                let Some(c) = keys.get(1) else { return Some(Parsed::More) };
                let c = if c == "<CR>" { "\n" } else { c.as_str() };
                if c.chars().count() != 1 {
                    return Some(Parsed::Bad);
                }
                let e = line_end(t, cur);
                let mut end = cur;
                for _ in 0..n {
                    if end >= e {
                        return Some(Parsed::Bad);
                    }
                    end = next(t, end);
                }
                let count = t[cur..end].chars().count();
                Rc::make_mut(&mut self.text).replace_range(cur..end, &c.repeat(count));
                self.cur = cur + c.len() * count.saturating_sub(1);
                done
            }
            "J" => {
                let times = if visual {
                    let (lo, hi) = (self.anchor.min(cur), self.anchor.max(cur));
                    self.mode = Mode::Normal;
                    self.cur = lo;
                    (line_of(t, hi) - line_of(t, lo)).max(1)
                } else {
                    n.saturating_sub(1).max(1)
                };
                for _ in 0..times {
                    let e = line_end(&self.text, self.cur);
                    if e >= self.text.len() {
                        break;
                    }
                    let rest = &self.text.as_str()[e + 1..];
                    let blanks = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                    let joiner = if rest[blanks..].starts_with(')')
                        || rest[blanks..].starts_with('\n')
                        || e == line_start(&self.text, e)
                    {
                        ""
                    } else {
                        " "
                    };
                    let trimmed_end = self.text.as_str()[..e].trim_end_matches([' ', '\t']).len();
                    Rc::make_mut(&mut self.text).replace_range(trimmed_end..e + 1 + blanks, joiner);
                    self.cur = trimmed_end;
                }
                done
            }
            "~" => {
                let (from, to) = if visual {
                    let (range, _) = self.visual_range();
                    (range.start, range.end)
                } else {
                    let e = line_end(t, cur);
                    let mut to = cur;
                    for _ in 0..n {
                        if to < e {
                            to = next(t, to);
                        }
                    }
                    (cur, to)
                };
                let s: String = t[from..to].chars().map(toggle_case).collect();
                if s.len() == to - from {
                    Rc::make_mut(&mut self.text).replace_range(from..to, &s);
                }
                self.cur = if visual { from } else { to };
                done
            }
            "/" | "?" | ":" => {
                self.cmdline = Some(k.to_owned());
                if visual {
                    self.mode = Mode::Normal;
                }
                done
            }
            "*" | "#" => {
                let r = object(t, cur, true, 'w')?;
                let word = t[r.clone()].to_owned();
                if word.trim().is_empty() {
                    return Some(Parsed::Bad);
                }
                self.search = Some((word, k == "#"));
                self.cur = r.start;
                if let Some(at) = self.find_match(false, n) {
                    self.cur = at;
                }
                done
            }
            _ => None,
        }
    }
}

fn count_of(keys: &[String]) -> (Option<usize>, usize) {
    let mut n = 0usize;
    let mut used = 0;
    for k in keys {
        match k.as_str() {
            d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && !(used == 0 && d == "0") => {
                n = n.saturating_mul(10).saturating_add(usize::from(d.as_bytes()[0] - b'0'));
                used += 1;
            }
            _ => break,
        }
    }
    ((used > 0).then_some(n.min(100_000)), used)
}

fn toggle_case(c: char) -> char {
    if c.is_uppercase() { c.to_lowercase().next().unwrap_or(c) } else { c.to_uppercase().next().unwrap_or(c) }
}

fn flip_find(f: char) -> char {
    match f {
        'f' => 'F',
        'F' => 'f',
        't' => 'T',
        _ => 't',
    }
}

fn kind_at(t: &str, i: usize, big: bool) -> Option<Class> {
    char_at(t, i).map(|c| class(c, big))
}

/// `w`: past the rest of this word, then past blanks; an empty line is a word of its own.
fn word_forward(t: &str, at: usize, big: bool) -> usize {
    let mut i = at;
    if let Some(k) = kind_at(t, i, big).filter(|k| *k != Class::Blank) {
        while kind_at(t, i, big) == Some(k) {
            i = next(t, i);
        }
    }
    while let Some(c) = char_at(t, i) {
        if !c.is_whitespace() {
            break;
        }
        if c == '\n' && char_at(t, next(t, i)) == Some('\n') && i >= at {
            return next(t, i);
        }
        i = next(t, i);
    }
    i
}

fn word_end(t: &str, at: usize, big: bool) -> usize {
    let mut i = next(t, at);
    while kind_at(t, i, big) == Some(Class::Blank) {
        i = next(t, i);
    }
    let Some(k) = kind_at(t, i, big) else { return prev(t, t.len()).max(at) };
    while kind_at(t, next(t, i), big) == Some(k) {
        i = next(t, i);
    }
    i
}

fn word_back(t: &str, at: usize, big: bool) -> usize {
    let mut i = at;
    if i == 0 {
        return 0;
    }
    i = prev(t, i);
    while i > 0 && kind_at(t, i, big) == Some(Class::Blank) {
        if char_at(t, i) == Some('\n') && i > 0 && char_at(t, prev(t, i)) == Some('\n') {
            return i;
        }
        i = prev(t, i);
    }
    let k = kind_at(t, i, big);
    while i > 0 && kind_at(t, prev(t, i), big) == k {
        i = prev(t, i);
    }
    i
}

fn word_end_back(t: &str, at: usize, big: bool) -> usize {
    let mut i = at;
    let k = kind_at(t, i, big);
    while i > 0 && kind_at(t, i, big) == k {
        i = prev(t, i);
    }
    while i > 0 && kind_at(t, i, big) == Some(Class::Blank) {
        i = prev(t, i);
    }
    i
}

fn matching_forward(t: &str, at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = at;
    while i < t.len() {
        match char_at(t, i) {
            Some(c) if c == open => depth += 1,
            Some(c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = next(t, i);
    }
    None
}

fn matching_back(t: &str, at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = next(t, at);
    while i > 0 {
        i = prev(t, i);
        match char_at(t, i) {
            Some(c) if c == close => depth += 1,
            Some(c) if c == open => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The one edit that turns `a` into `b`: their common start and end are kept.
pub fn diff(a: &str, b: &str) -> Option<(Range<usize>, String)> {
    if a == b {
        return None;
    }
    let mut pre = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(pre) || !b.is_char_boundary(pre) {
        pre -= 1;
    }
    let max = a.len().min(b.len()) - pre;
    let mut suf = a.bytes().rev().zip(b.bytes().rev()).take(max).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(a.len() - suf) || !b.is_char_boundary(b.len() - suf) {
        suf -= 1;
    }
    Some((pre..a.len() - suf, b[pre..b.len() - suf].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_commands_name_the_key_and_the_count() {
        let action = |keys: &str| {
            let (mut vim, mut last) = (Vim::new(), None);
            for k in parse_keys(keys) {
                last = vim.key(&k, "one two\n", 0..0, false).action;
            }
            last
        };
        assert_eq!(action("<C-w>l").as_deref(), Some("window:l1"));
        assert_eq!(action("2<C-w><C-w>").as_deref(), Some("window:w2"));
        assert_eq!(action("<C-w>3<Left>").as_deref(), Some("window:h3"));
        assert_eq!(action("<C-w>z"), None);
        assert_eq!(action(":vs<CR>").as_deref(), Some("window:v1"));
        assert_eq!(action(":wincmd 2 j<CR>").as_deref(), Some("window:j2"));
        assert_eq!(action(":only<CR>").as_deref(), Some("window:o1"));
        assert_eq!(action(":actionlist split<CR>").as_deref(), Some("actionlist:split"));
        assert_eq!(action(":set nu<CR>"), None);
    }

    #[test]
    fn a_motion_shares_the_text_and_an_edit_leaves_the_callers_text_alone() {
        let mut vim = Vim::default();
        let text = Rc::new("hello world\n".repeat(1000));
        let out = vim.key_shared("l", text.clone(), 0..0, false);
        assert_eq!((out.edit, out.selection), (None, Some((1..1, false))));
        assert!(Rc::ptr_eq(&vim.text, &text), "the motion kept the text it was given, not a copy");
        let out = vim.key_shared("x", text.clone(), 0..0, false);
        assert_eq!(out.edit, Some((0..1, String::new())));
        assert_eq!(*text, "hello world\n".repeat(1000), "the text the key came with is not changed");
    }

    /// `cargo test -p ide-gpui --lib vim::engine::tests::holding_l -- --ignored --nocapture`: the cost of a motion in
    /// a 5 MB text.
    #[test]
    #[ignore]
    fn holding_l_in_a_large_text() {
        let text = "let value = compute(42); // a line of code\n".repeat(120_000);
        let mut vim = Vim::default();
        let started = std::time::Instant::now();
        for i in 0..200 {
            vim.key("l", &text, i..i, false);
        }
        println!("200 `l` keys in {} bytes: {:?}", text.len(), started.elapsed());
    }

    /// Feeds `keys` to the engine as the editor would: each edit applied, the caret moved.
    pub fn play(vim: &mut Vim, text: &str, at: usize, keys: &str) -> (String, usize) {
        let mut text = text.to_owned();
        let mut sel = at..at;
        let mut rev = false;
        let mut undo: Vec<String> = Vec::new();
        let mut redo: Vec<String> = Vec::new();
        for k in parse_keys(keys) {
            let out = vim.key(&k, &text, sel.clone(), rev);
            if !out.handled {
                assert_eq!(vim.mode, Mode::Insert, "only Insert mode leaves keys to the editor: {k}");
                text.insert_str(sel.start, &k);
                sel = sel.start + k.len()..sel.start + k.len();
                continue;
            }
            if let Some((range, with)) = out.edit {
                undo.push(text.clone());
                redo.clear();
                text.replace_range(range, &with);
            }
            if let Some((r, rv)) = out.selection {
                sel = r;
                rev = rv;
            }
            if let Some((back, n)) = out.history {
                for _ in 0..n {
                    let (from, to) = if back { (&mut undo, &mut redo) } else { (&mut redo, &mut undo) };
                    if let Some(prev) = from.pop() {
                        to.push(std::mem::replace(&mut text, prev));
                    }
                }
                sel = clamp_normal(&text, sel.start)..clamp_normal(&text, sel.start);
            }
        }
        (text, sel.start)
    }

    fn run(text: &str, at: usize, keys: &str) -> (String, usize) {
        play(&mut Vim::new(), text, at, keys)
    }

    #[test]
    fn visual_anchor_follows_the_editor_selection() {
        let mut vim = Vim::new();
        vim.key("v", "aaa", 2..2, false);
        let out = vim.key("l", "a\u{e9}", 1..1, false);
        assert_eq!(out.selection, Some((1..3, false)));
    }

    fn mapped(lhs: &str, rhs: &str, mode: MapMode) -> HashMap<MapMode, Vec<Mapping>> {
        let m = Mapping { lhs: parse_keys(lhs), rhs: Rhs::Keys(parse_keys(rhs)), noremap: true };
        HashMap::from([(mode, vec![m])])
    }

    #[test]
    fn a_mapping_types_its_text_in_insert_mode() {
        let mut vim = Vim::new();
        vim.set_maps(mapped("Q", "ciwTODO<Esc>", MapMode::Normal));
        assert_eq!(play(&mut vim, "foo bar", 0, "Q").0, "TODO bar");
    }

    #[test]
    fn a_mapping_that_expands_into_itself_stops_quickly() {
        let mut vim = Vim::new();
        let mut maps = HashMap::new();
        maps.insert(
            MapMode::Normal,
            vec![Mapping { lhs: parse_keys("x"), rhs: Rhs::Keys(parse_keys("xxx")), noremap: false }],
        );
        vim.set_maps(maps);
        let started = std::time::Instant::now();
        play(&mut vim, &"a".repeat(50), 0, "x");
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn colon_w_saves_the_file_and_colon_wa_saves_all() {
        let mut vim = Vim::new();
        let last = |vim: &mut Vim, keys: &str| {
            parse_keys(keys).iter().map(|k| vim.key(k, "x", 0..0, false).action).last().flatten()
        };
        assert_eq!(last(&mut vim, ":w<CR>").as_deref(), Some("SaveDocument"));
        assert_eq!(last(&mut vim, ":write<CR>").as_deref(), Some("SaveDocument"));
        assert_eq!(last(&mut vim, ":wa<CR>").as_deref(), Some("SaveAll"));
    }

    #[test]
    fn repeating_a_find_before_any_find_fails_and_the_next_key_works() {
        let mut vim = Vim::new();
        assert_eq!(play(&mut vim, "ab", 0, ";iX").0, "Xab");
        assert_eq!(vim.mode, Mode::Insert);
    }

    #[test]
    fn a_count_of_two_digits_applies_to_x() {
        let mut vim = Vim::new();
        assert_eq!(play(&mut vim, "abcdefghijklmn", 0, "12x").0, "mn");
        assert_eq!(play(&mut vim, "abcdefghijklmn", 0, "10X").0, "abcdefghijklmn", "nothing before the caret");
    }

    #[test]
    fn a_held_insert_prefix_is_typed_before_a_special_key() {
        let mut vim = Vim::new();
        vim.set_maps(mapped("jk", "<Esc>", MapMode::Insert));
        vim.mode = Mode::Insert;
        assert!(vim.key("j", "", 0..0, false).handled);
        let out = vim.key("<CR>", "", 0..0, false);
        assert!(!out.handled);
        assert_eq!(out.edit, Some((0..0, "j".into())));
        assert_eq!(out.selection, Some((1..1, false)));
    }

    #[test]
    fn held_keys_are_flushed_and_insert_mode_survives_leaving_an_editor() {
        let mut vim = Vim::new();
        vim.set_maps(mapped("jk", "<Esc>", MapMode::Insert));
        vim.mode = Mode::Insert;
        assert!(vim.key("j", "", 0..0, false).handled);
        let out = vim.flush("", 0..0).unwrap();
        assert_eq!(out.edit, Some((0..0, "j".into())));
        assert!(vim.flush("j", 1..1).is_none());
        vim.key("j", "j", 1..1, false);
        vim.leave_editor();
        assert_eq!(vim.mode, Mode::Insert);
        assert!(vim.flush("j", 1..1).is_none());
        vim.set_maps(mapped("gd", "x", MapMode::Normal));
        vim.mode = Mode::Normal;
        assert!(vim.key("g", "abc", 0..0, false).handled);
        assert_eq!(vim.flush("abc", 0..0).unwrap().edit, None);
        assert!(vim.flush("abc", 0..0).is_none());
        vim.mode = Mode::Visual;
        vim.leave_editor();
        assert_eq!(vim.mode, Mode::Normal);
    }

    #[test]
    fn dw_stops_at_the_line_end_before_an_indented_line() {
        assert_eq!(run("one\n  two", 0, "dw"), ("\n  two".into(), 0));
    }

    #[test]
    fn a_count_of_one_goes_to_the_first_line() {
        let t = "a\nb\nc";
        assert_eq!(run(t, 2, "d1G"), ("c".into(), 0));
        assert_eq!(run(t, 4, "1G").1, 0);
    }

    #[test]
    fn visual_line_paste_keeps_the_displaced_line_linewise() {
        assert_eq!(run("one\ntwo\nthree", 0, "yyjVpp").0, "one\none\ntwo\nthree");
    }

    #[test]
    fn motions() {
        let t = "foo bar.baz\n  qux";
        assert_eq!(run(t, 0, "w").1, 4);
        assert_eq!(run(t, 0, "ww").1, 7);
        assert_eq!(run(t, 0, "W").1, 4);
        assert_eq!(run(t, 0, "2W").1, 14);
        assert_eq!(run(t, 0, "e").1, 2);
        assert_eq!(run(t, 8, "b").1, 7);
        assert_eq!(run(t, 0, "$").1, 10);
        assert_eq!(run(t, 5, "0").1, 0);
        assert_eq!(run(t, 5, "j").1, 16);
        assert_eq!(run(t, 0, "G").1, 14);
        assert_eq!(run(t, 14, "gg").1, 0);
        assert_eq!(run(t, 0, "fz").1, 10);
        assert_eq!(run(t, 0, "tz").1, 9);
        assert_eq!(run(t, 0, "fa;").1, 9);
        assert_eq!(run("f(a(b))", 1, "%").1, 6);
        assert_eq!(run("f(a(b))", 6, "%").1, 1);
        assert_eq!(run(t, 0, "3l").1, 3);
        assert_eq!(run(t, 0, "99l").1, 10, "never past the last character");
    }

    #[test]
    fn delete_word_change_inner_word_and_lines() {
        assert_eq!(run("foo bar baz", 4, "dw"), ("foo baz".into(), 4));
        assert_eq!(run("foo bar\nbaz", 4, "dw"), ("foo \nbaz".into(), 3));
        assert_eq!(run("foo bar baz", 0, "2dw"), ("baz".into(), 0));
        assert_eq!(run("foo bar baz", 5, "ciwqux<Esc>"), ("foo qux baz".into(), 6));
        assert_eq!(run("foo bar baz", 4, "cwx<Esc>"), ("foo x baz".into(), 4));
        assert_eq!(run("a(b, c)d", 3, "di("), ("a()d".into(), 2));
        assert_eq!(run("say \"hi there\" now", 6, "ci\"yo<Esc>"), ("say \"yo\" now".into(), 6));
        assert_eq!(run("one\ntwo\nthree", 4, "dd"), ("one\nthree".into(), 4));
        assert_eq!(run("one\ntwo\nthree", 8, "dd"), ("one\ntwo".into(), 4));
        assert_eq!(run("one\ntwo\nthree", 0, "2dd"), ("three".into(), 0));
        assert_eq!(run("  one\ntwo", 3, "ccx<Esc>"), ("  x\ntwo".into(), 2));
        assert_eq!(run("abc", 1, "x"), ("ac".into(), 1));
        assert_eq!(run("abc def", 1, "D"), ("a".into(), 0));
        assert_eq!(run("abc", 0, "rz"), ("zbc".into(), 0));
        assert_eq!(run("a\n  b", 0, "J"), ("a b".into(), 1));
        assert_eq!(run("aBc", 0, "~~"), ("Abc".into(), 2));
        assert_eq!(run("foo bar", 0, "gUiw"), ("FOO bar".into(), 0));
        assert_eq!(run("a\nb", 0, ">j"), ("    a\n    b".into(), 4));
    }

    #[test]
    fn delete_paste_and_undo_a_line() {
        let mut vim = Vim::new();
        let t = "one\ntwo\nthree";
        let (after, at) = play(&mut vim, t, 0, "ddp");
        assert_eq!((after.as_str(), at), ("two\none\nthree", 4));
        assert_eq!(vim.register('"').unwrap(), &Register { text: "one\n".into(), linewise: true });
        assert_eq!(play(&mut vim, t, 0, "ddpu").0, "two\nthree");
        assert_eq!(play(&mut vim, t, 0, "ddpuu").0, t);
        assert_eq!(play(&mut vim, t, 0, "ddpuu<C-r>").0, "two\nthree");
        assert_eq!(play(&mut Vim::new(), t, 4, "yyP").0, "one\ntwo\ntwo\nthree");
        assert_eq!(play(&mut Vim::new(), t, 8, "yyp").0, "one\ntwo\nthree\nthree");
        assert_eq!(play(&mut Vim::new(), "ab", 0, "ylp").0, "aab");
        assert_eq!(play(&mut Vim::new(), "ab", 0, "\"ayl\"bylx\"ap").0, "ba");
    }

    #[test]
    fn insert_commands() {
        assert_eq!(run("ab", 0, "ix<Esc>"), ("xab".into(), 0));
        assert_eq!(run("ab", 0, "ax<Esc>"), ("axb".into(), 1));
        assert_eq!(run("  ab", 3, "Ix<Esc>"), ("  xab".into(), 2));
        assert_eq!(run("ab", 0, "Ax<Esc>"), ("abx".into(), 2));
        assert_eq!(run("  ab\ncd", 0, "ox<Esc>"), ("  ab\n  x\ncd".into(), 7));
        assert_eq!(run("ab\ncd", 3, "Ox<Esc>"), ("ab\nx\ncd".into(), 3));
    }

    #[test]
    fn visual_mode() {
        assert_eq!(run("foo bar", 0, "vlld"), (" bar".into(), 0));
        assert_eq!(run("foo bar", 0, "veyP"), ("foofoo bar".into(), 2));
        assert_eq!(run("a\nb\nc", 0, "Vjd"), ("c".into(), 0));
        assert_eq!(run("foo bar", 5, "viwc!<Esc>"), ("foo !".into(), 4));
        let mut vim = Vim::new();
        let out = vim.key("v", "abc", 0..0, false);
        assert_eq!((vim.mode, out.selection), (Mode::Visual, Some((0..1, false))));
        let out = vim.key("l", "abc", 0..1, false);
        assert_eq!(out.selection, Some((0..2, false)));
        vim.key("<Esc>", "abc", 0..2, false);
        assert_eq!(vim.mode, Mode::Normal);
    }

    #[test]
    fn search_forward_backward_and_repeat() {
        let t = "a foo b foo c";
        let mut vim = Vim::new();
        assert_eq!(play(&mut vim, t, 0, "/foo<CR>").1, 2);
        assert_eq!(vim.status(), "NORMAL");
        assert_eq!(play(&mut vim, t, 2, "n").1, 8);
        assert_eq!(play(&mut vim, t, 8, "n").1, 2, "wraps around");
        assert_eq!(play(&mut vim, t, 8, "N").1, 2);
        assert_eq!(play(&mut vim, t, 12, "?b<CR>").1, 6);
        assert_eq!(run(t, 2, "*").1, 8);
        let mut typing = Vim::new();
        typing.key("/", t, 0..0, false);
        typing.key("f", t, 0..0, false);
        assert_eq!(typing.status(), "/f");
    }

    #[test]
    fn mappings_from_the_rc_file() {
        let mut vim = Vim::new();
        let mut maps = HashMap::new();
        maps.insert(
            MapMode::Normal,
            vec![
                Mapping { lhs: parse_keys("Y"), rhs: Rhs::Keys(parse_keys("y$")), noremap: true },
                Mapping { lhs: parse_keys(" w"), rhs: Rhs::Action("SaveAll".into()), noremap: true },
                Mapping { lhs: parse_keys("H"), rhs: Rhs::Keys(parse_keys("0")), noremap: true },
            ],
        );
        maps.insert(
            MapMode::Insert,
            vec![Mapping { lhs: parse_keys("jk"), rhs: Rhs::Keys(parse_keys("<Esc>")), noremap: true }],
        );
        vim.set_maps(maps);
        assert_eq!(play(&mut vim, "ab cd", 3, "YP").0, "ab cdcd");
        assert_eq!(play(&mut vim, "ab cd", 3, "H").1, 0);
        let out = vim.key(" ", "x", 0..0, false);
        assert!(out.handled && out.action.is_none());
        assert_eq!(vim.key("w", "x", 0..0, false).action.as_deref(), Some("SaveAll"));
        assert_eq!(play(&mut vim, "ab", 0, "ixjk").0, "xab");
        assert_eq!(vim.mode, Mode::Normal);
        assert_eq!(play(&mut vim, "ab", 0, "ijx<Esc>").0, "jxab", "a held key is typed when the mapping does not come");
    }

    #[test]
    fn keys_parse_in_vim_notation() {
        assert_eq!(parse_keys("d<c-R><esc><Space>x"), ["d", "<C-r>", "<Esc>", " ", "x"]);
        assert_eq!(parse_keys("a<b"), ["a", "<", "b"]);
    }

    #[test]
    fn diffs_keep_the_common_ends() {
        assert_eq!(diff("abc", "abc"), None);
        assert_eq!(diff("abc", "aXc"), Some((1..2, "X".into())));
        assert_eq!(diff("aaa", "aa"), Some((2..3, "".into())));
        assert_eq!(diff("é", "è"), Some((0..2, "è".into())));
    }
}
