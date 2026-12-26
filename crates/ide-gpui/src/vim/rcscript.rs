//! The Vim script around the mappings of an rc file: continuation lines, `if` blocks with their conditions, and the
//! blocks that are skipped (functions, loops, text in another language). Nothing here runs a command.

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The file's lines, trimmed, each with the `\` continuation lines after it; `"\ ` lines between those are comments.
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut lines: Vec<(usize, String)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        match (trimmed.strip_prefix('\\'), lines.last_mut()) {
            (Some(more), Some(last)) => last.1.push_str(more),
            _ if trimmed.starts_with("\"\\ ") => {}
            _ => lines.push((i + 1, raw.to_owned())),
        }
    }
    lines.into_iter().map(|(n, l)| (n, bare(&l).to_owned())).collect()
}

/// `command` without what may stand before it: spaces, colons and `silent!`.
fn bare(command: &str) -> &str {
    static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[\s:]|sil(?:ent)?!?\s)+").unwrap());
    command[LEAD.find(command).map_or(0, |m| m.end())..].trim_end()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    If,
    Elseif,
    Else,
    Endif,
    Function,
    Loop,
    Try,
    Catch,
    Finally,
    /// Of a function, a loop or a `try`.
    End,
    Finish,
}

/// The block command a statement is, and what follows the word.
fn block(statement: &str) -> Option<(Block, &str)> {
    static WORDS: LazyLock<Vec<(Block, Regex)>> = LazyLock::new(|| {
        [
            (Block::If, r"^if\b"),
            (Block::Elseif, r"^elseif?\b"),
            (Block::Else, r"^el(?:se?)?\b"),
            (Block::Endif, r"^en(?:d(?:if?)?)?\b"),
            // Without parentheses `:function` only lists functions.
            (Block::Function, r"^fu[nction]*!?\s+[^\s(]+\s*\("),
            (Block::Loop, r"^(?:for|wh(?:i(?:le?)?)?)\b"),
            (Block::Try, r"^try\b"),
            (Block::Catch, r"^cat(?:ch?)?\b"),
            (Block::Finally, r"^fina(?:l(?:ly?)?)?\b"),
            (Block::End, r"^end(?:f[unction]*|for|w[hile]*|t(?:ry?)?)\b"),
            (Block::Finish, r"^fini(?:sh?)?\b"),
        ]
        .map(|(b, re)| (b, Regex::new(re).unwrap()))
        .into()
    });
    WORDS.iter().find_map(|(b, re)| Some((*b, &statement[re.find(statement)?.end()..])))
}

/// The commands of one line: `if has('ide') | set nu | endif` holds three, a line without a block is one.
fn statements(line: &str) -> Vec<&str> {
    // Another line that closes a block after its own command: `call F() | endif`.
    static CLOSING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\|[\s:]*(?:endif|endfor|endw\w*|endt\w*)\s*(?:$|[|"])"#).unwrap());
    // Commands that take the rest of the line, bars included.
    static WHOLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:au(?:tocmd)?|com(?:mand)?|norm(?:al)?|lua|py\w*|(?:arg|buf|tab|win|c|cf|l|lf)do)\b").unwrap()
    });
    // Commands with strings, where a bar or a comment's quote counts. In `nnoremap " x` a quote is a key.
    static STRINGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:let|cons\w*|unl\w*|ec\w*|exe\w*|cal\w*)\b").unwrap());
    let blocks = |s: &str| block(s).is_some_and(|(b, _)| !matches!(b, Block::Function | Block::Finish));
    if !blocks(line) && !CLOSING.is_match(line) {
        return vec![line];
    }
    let (mut out, mut rest) = (Vec::new(), line);
    while !rest.is_empty() && !rest.starts_with('"') {
        let strings = STRINGS.is_match(rest) || blocks(rest) && !matches!(block(rest), Some((Block::Catch, _)));
        let end = if WHOLE.is_match(rest) { rest.len() } else { statement_end(rest, strings) };
        let statement = rest[..end].trim_end();
        if !statement.is_empty() {
            out.push(statement);
        }
        rest = bare(rest.get(end + 1..).unwrap_or(""));
    }
    out
}

/// Where the bar after the first command of `text` is, or the end.
fn statement_end(text: &str, strings: bool) -> usize {
    let mut quote = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match quote {
            _ if c == '\\' && quote != Some('\'') => drop(chars.next()),
            Some(q) => quote = (q != c).then_some(q),
            None if strings && matches!(c, '"' | '\'') => quote = Some(c),
            None if strings && text[i..].starts_with("||") => drop(chars.next()),
            None if c == '|' => return i,
            None => {}
        }
    }
    text.len()
}

/// The line that ends the text started by `lua << EOF` or `let x =<< trim END`.
fn heredoc(line: &str) -> Option<String> {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:let\s[^='"]+=|(?:lua|py|rub|perl|tcl|mz)\w*\s*)<<\s*(?:(?:trim|eval)\s+)*(\S*)$"#).unwrap()
    });
    let marker = START.captures(line)?[1].to_owned();
    Some(if marker.is_empty() { ".".into() } else { marker })
}

#[derive(Clone, Copy, PartialEq)]
enum Branch {
    /// For a condition that holds.
    Waiting,
    Running,
    Done,
    /// The condition can't be read: every branch runs.
    Unknown,
}

/// Calls `run` for every command of `text` that would run, with its line (1-based), and `ignore` for what is not
/// supported. `os` is `std::env::consts::OS`.
pub fn run<S>(
    text: &str,
    os: &str,
    state: &mut S,
    run: impl Fn(&mut S, usize, &str),
    ignore: impl Fn(&mut S, usize, &str),
) {
    let mut ifs: Vec<(Branch, usize, String)> = Vec::new();
    // The function, loop or `catch` being skipped, with how many blocks deep the line is.
    let mut skipped: Option<(usize, usize, String)> = None;
    let mut other: Option<(String, usize, String)> = None;
    let mut assigned = HashSet::new();
    for (line, whole) in logical_lines(text) {
        if let Some((marker, ..)) = &other {
            if whole == *marker {
                other = None;
            }
            continue;
        }
        if whole.is_empty() || whole.starts_with('"') {
            continue;
        }
        for statement in statements(&whole) {
            let current = ifs.last().map(|i| i.0);
            let running = skipped.is_none() && matches!(current, None | Some(Branch::Running | Branch::Unknown));
            let (word, rest) = block(statement).map_or((None, ""), |(w, r)| (Some(w), r));
            if running && ["let", "cons", "unl"].iter().any(|w| statement.starts_with(w)) {
                let names = statement.split(|c: char| !c.is_alphanumeric() && c != '_');
                assigned.extend(names.map(str::to_owned));
            }
            if let Some(marker) = heredoc(statement) {
                if running {
                    ignore(state, line, statement);
                }
                other = Some((marker, line, statement.to_owned()));
                continue;
            }
            if let Some((depth, ..)) = &mut skipped {
                match word {
                    Some(Block::Function | Block::Loop | Block::Try) => *depth += 1,
                    Some(Block::End) => *depth -= 1,
                    Some(Block::Finally) if *depth == 1 => *depth = 0,
                    _ => {}
                }
                if *depth == 0 {
                    skipped = None;
                }
                continue;
            }
            match word {
                Some(Block::Function | Block::Loop | Block::Catch) => {
                    if running {
                        ignore(state, line, statement);
                    }
                    skipped = Some((1, line, statement.to_owned()));
                }
                Some(Block::Elseif | Block::Else | Block::Endif) if current.is_none() => ignore(state, line, statement),
                Some(word @ (Block::If | Block::Elseif)) => {
                    let evaluate = if word == Block::If { running } else { current == Some(Branch::Waiting) };
                    let value = if evaluate { condition(rest, os, &assigned) } else { Some(false) };
                    if value.is_none() {
                        ignore(state, line, statement);
                    }
                    let branch = match value {
                        _ if !evaluate => Branch::Done,
                        None => Branch::Unknown,
                        Some(true) => Branch::Running,
                        Some(false) => Branch::Waiting,
                    };
                    if word == Block::If {
                        ifs.push((branch, line, statement.to_owned()));
                    } else if let Some(open) = ifs.last_mut().filter(|i| i.0 != Branch::Unknown) {
                        open.0 = branch;
                    }
                }
                Some(Block::Else) => {
                    // `else if x` is not `elseif x`: Vim rejects the line.
                    let trailing = !matches!(rest.trim_start().chars().next(), None | Some('"'));
                    if trailing && current == Some(Branch::Waiting) {
                        ignore(state, line, statement);
                    }
                    if let Some(open) = ifs.last_mut() {
                        open.0 = match open.0 {
                            Branch::Waiting if !trailing => Branch::Running,
                            Branch::Unknown => Branch::Unknown,
                            _ => Branch::Done,
                        };
                    }
                }
                Some(Block::Endif) => drop(ifs.pop()),
                _ if !running => {}
                Some(Block::Finish) if ifs.iter().all(|i| i.0 != Branch::Unknown) => return,
                Some(Block::Finish) => ignore(state, line, statement),
                Some(Block::Try | Block::Finally | Block::End) => {}
                None => run(state, line, statement),
            }
        }
    }
    // What never ends hides the lines after it.
    let open = other.map(|(_, n, s)| (n, s)).or(skipped.map(|(_, n, s)| (n, s)));
    for (line, statement) in open.map_or_else(|| ifs.into_iter().map(|(_, n, s)| (n, s)).collect(), |o| vec![o]) {
        ignore(state, line, &statement);
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Text(String),
    Number(i64),
}

impl Value {
    /// What Vim takes for a number: a string counts as the digits it starts with.
    fn number(&self) -> i64 {
        match self {
            Self::Number(n) => *n,
            Self::Text(t) => {
                let digits = t.strip_prefix('-').unwrap_or(t);
                let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
                let value: i64 = digits[..end].parse().unwrap_or(0);
                if digits.len() < t.len() { -value } else { value }
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::Text(t) => t.clone(),
        }
    }
}

fn truth(value: Option<&Value>) -> Option<bool> {
    value.map(|v| v.number() != 0)
}

fn flag(value: bool) -> Value {
    Value::Number(value.into())
}

/// The features IdeaVim's `has()` knows; `None` for a Vim patch level.
fn has(feature: &str, os: &str) -> Option<bool> {
    let feature = feature.to_lowercase();
    if feature.starts_with("patch") {
        return None;
    }
    let system: &[&str] = match os {
        "macos" => &["mac", "macunix", "osx", "osxdarwin", "unix"],
        "windows" => &["win32", "win64"],
        "linux" => &["linux", "unix"],
        _ => &[],
    };
    Some(feature == "ide" || system.contains(&feature.as_str()))
}

/// `text =~ pattern` for patterns of plain words, `.`, `.*`, `\|`, `\c`, `^` and `$`.
fn matches(text: &str, pattern: &str, ignore_case: bool) -> Option<bool> {
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\^?(?:[\w\s-]|\\[cC|]|\.\*?)*\$?$").unwrap());
    if !PLAIN.is_match(pattern) {
        return None;
    }
    let ignore = pattern.contains("\\c") || ignore_case && !pattern.contains("\\C");
    let pattern = pattern.replace("\\c", "").replace("\\C", "").replace("\\|", "|");
    Regex::new(&format!("{}{pattern}", if ignore { "(?i)" } else { "" })).ok().map(|re| re.is_match(text))
}

fn compare(left: Option<Value>, op: &str, ignore_case: bool, right: Option<Value>) -> Option<Value> {
    let (left, right) = (left?, right?);
    if matches!(op, "=~" | "!~") {
        return matches(&left.text(), &right.text(), ignore_case).map(|found| flag(found == (op == "=~")));
    }
    let order = match (&left, &right) {
        (Value::Text(a), Value::Text(b)) if ignore_case => a.to_lowercase().cmp(&b.to_lowercase()),
        (Value::Text(a), Value::Text(b)) => a.cmp(b),
        _ => left.number().cmp(&right.number()),
    };
    Some(flag(match op {
        "==" => order.is_eq(),
        "!=" => order.is_ne(),
        ">" => order.is_gt(),
        ">=" => order.is_ge(),
        "<" => order.is_lt(),
        _ => order.is_le(),
    }))
}

/// Whether the condition of an `if` holds; `None` when it asks for something that is not known here. `assigned` are
/// the names in the `let` and `unlet` lines so far: whether such a variable exists is not known.
fn condition(text: &str, os: &str, assigned: &HashSet<String>) -> Option<bool> {
    let mut reader = Reader { rest: text, os, assigned };
    let value = truth(reader.or().as_ref());
    value.filter(|_| matches!(reader.rest.trim_start().chars().next(), None | Some('"')))
}

struct Reader<'a> {
    rest: &'a str,
    os: &'a str,
    assigned: &'a HashSet<String>,
}

impl<'a> Reader<'a> {
    /// Steps over `token` after spaces.
    fn take(&mut self, token: &str) -> bool {
        let next = self.rest.trim_start().strip_prefix(token);
        self.rest = next.unwrap_or(self.rest);
        next.is_some()
    }

    fn while_(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !f(c)).unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }

    /// A string after its opening quote; `None` when it does not end.
    fn string(&mut self, quote: char) -> Option<String> {
        let (mut out, mut chars) = (String::new(), self.rest.char_indices().peekable());
        while let Some((i, c)) = chars.next() {
            if quote == '"' && c == '\\' {
                out.extend(chars.next().map(|n| n.1));
            } else if c != quote {
                out.push(c);
            } else if quote == '\'' && chars.peek().is_some_and(|n| n.1 == '\'') {
                chars.next();
                out.push('\'');
            } else {
                self.rest = &self.rest[i + 1..];
                return Some(out);
            }
        }
        None
    }

    fn primary(&mut self) -> Option<Value> {
        self.rest = self.rest.trim_start();
        let first = self.rest.chars().next()?;
        if first.is_ascii_digit() {
            return self.while_(|c| c.is_ascii_digit()).parse().ok().map(Value::Number);
        }
        if matches!(first, '"' | '\'') {
            self.rest = &self.rest[1..];
            return self.string(first).map(Value::Text);
        }
        if self.take("(") {
            let value = self.or();
            return if self.take(")") { value } else { None };
        }
        let option = self.take("&");
        let name = self.while_(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '#'));
        if option {
            return (name == "ide").then(|| Value::Text("OpenIDEA".into()));
        }
        if name.is_empty() || !self.rest.starts_with('(') {
            return None;
        }
        self.take("(");
        let mut args = Vec::new();
        if !self.rest.trim_start().starts_with(')') {
            args.push(self.or());
            while self.take(",") {
                args.push(self.or());
            }
        }
        if !self.take(")") {
            return None;
        }
        let Some(Some(Value::Text(arg))) = args.first() else { return None };
        match name {
            "has" => has(arg, self.os).map(flag),
            "exists" => {
                let variable = arg.strip_prefix("g:").unwrap_or(arg);
                let plain = !variable.is_empty() && variable.chars().all(|c| c.is_alphanumeric() || c == '_');
                (plain && !self.assigned.contains(variable)).then_some(Value::Number(0))
            }
            _ => None,
        }
    }

    fn unary(&mut self) -> Option<Value> {
        if self.rest.trim_start().starts_with("!") && self.take("!") {
            return truth(self.unary().as_ref()).map(|v| flag(!v));
        }
        self.primary()
    }

    fn comparison(&mut self) -> Option<Value> {
        let left = self.unary();
        let Some(op) = ["==", "!=", "=~", "!~", ">=", "<=", ">", "<"].into_iter().find(|op| self.take(op)) else {
            return left;
        };
        let ignore_case = self.rest.starts_with('?');
        self.rest = self.rest.strip_prefix(['?', '#']).unwrap_or(self.rest);
        compare(left, op, ignore_case, self.unary())
    }

    /// Leaves out an operand that can't matter, whatever it is made of, up to one of `stops` outside brackets.
    fn skip(&mut self, stops: &[&str]) {
        let mut depth = 0;
        loop {
            let rest = self.rest.trim_start();
            let Some(c) = rest.chars().next() else { return };
            let next = &rest[c.len_utf8()..];
            let mut inside = Reader { rest: next, os: self.os, assigned: self.assigned };
            let string = matches!(c, '"' | '\'') && inside.string(c).is_some();
            // A quote that does not end starts a comment.
            if depth == 0 && (stops.iter().any(|s| rest.starts_with(s)) || c == '"' && !string) {
                return;
            }
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
            // `=~?` compares without case, `?` alone is the ternary operator.
            let mode = matches!(c, '=' | '~' | '<' | '>') && next.starts_with(['?', '#']);
            self.rest = if string { inside.rest } else { &next[usize::from(mode)..] };
        }
    }

    fn and(&mut self) -> Option<Value> {
        let mut value = self.comparison();
        while self.take("&&") {
            if truth(value.as_ref()) == Some(false) {
                self.skip(&["&&", "||", ")", ",", "?"]);
            } else {
                let right = self.comparison();
                value = value.and(right);
            }
        }
        value
    }

    fn or(&mut self) -> Option<Value> {
        let mut value = self.and();
        while self.take("||") {
            if truth(value.as_ref()) == Some(true) {
                self.skip(&["||", ")", ",", "?"]);
            } else {
                let right = self.and();
                value = value.and(right);
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys `nmap <key> x` lines that run map, and the lines ignored.
    fn ran(text: &str) -> (String, Vec<usize>) {
        on("linux", text)
    }

    fn on(os: &str, text: &str) -> (String, Vec<usize>) {
        let mut out = (String::new(), Vec::new());
        run(
            text,
            os,
            &mut out,
            |out, _, s| out.0.extend(s.strip_prefix("nmap ").and_then(|r| r.split(' ').next())),
            |out, n, _| out.1.push(n),
        );
        out
    }

    fn holds(condition: &str) -> String {
        let (keys, ignored) = ran(&format!("if {condition}\nnmap y x\nelse\nnmap n x\nendif"));
        format!("{keys}{}", if ignored.is_empty() { "" } else { "?" })
    }

    #[test]
    fn conditions() {
        for (condition, branch) in [
            ("has('ide')", "y"),
            ("(has('ide'))", "y"),
            ("!has('ide')", "n"),
            ("has('nvim')", "n"),
            ("has('nvim') || has('gui_running') || has('ide')", "y"),
            ("has('nvim') && has('ide') || has('ide')", "y"),
            ("has('nvim') && (has('ide') || has('ide'))", "n"),
            ("has('ide') == 1", "y"),
            ("exists('g:vscode')", "n"),
            ("&ide == \"OpenIDEA\"", "y"),
            ("&ide ==? 'openidea'", "y"),
            ("&ide == 'openidea'", "n"),
            ("&ide =~ 'openidea'", "n"),
            ("&ide =~ '\\copenidea'", "y"),
            ("&ide =~? 'pycharm\\|openidea'", "y"),
            ("&ide !~? 'intellij.*ultimate'", "y"),
            ("1", "y"),
            ("0", "n"),
            ("'text'", "n"),
            ("has(\"ide\") \" in an IDE", "y"),
            ("has('IDE')", "y"),
            // An operand that can't be read, where it can't matter.
            ("has('nvim') && v:version >= 800", "n"),
            ("!has('ide') && empty($TMUX)", "n"),
            ("has('ide') || $TERM == 'xterm'", "y"),
            ("has('nvim') && g:list[0] ==? ')' && 1 || has('ide')", "y"),
            ("(has('ide') || -1 > x) && has('nvim') \" it's (", "n"),
            ("has('ide') || a \" note )", "y"),
            // Every branch runs when there is no telling.
            ("has('ide') || a ? 0 : 1", "yn?"),
            ("$TMUX || has('ide')", "yn?"),
            ("empty(glob('~/.vim/autoload/plug.vim'))", "yn?"),
            ("v:version >= 800", "yn?"),
            ("&term == 'xterm'", "yn?"),
            ("exists(':Plug')", "yn?"),
            ("&ide =~ 'Open\\(IDEA\\)'", "yn?"),
            ("has('ide') && executable('rg')", "yn?"),
            ("has('ide') ? 1 : 0", "yn?"),
            ("has(", "yn?"),
            ("", "yn?"),
            ("has('patch-8.1.0360')", "yn?"),
        ] {
            assert_eq!(holds(condition), branch, "{condition}");
        }
        let unix =
            "if has('unix') | nmap u x | endif\nif has('mac') | nmap m x | endif\nif has('win32') | nmap w x | endif";
        assert_eq!([on("macos", unix).0, on("linux", unix).0, on("windows", unix).0], ["um", "u", "w"]);
    }

    #[test]
    fn blocks() {
        for (text, keys, ignored) in [
            ("if 0\nnmap a x\nelsei 1\nnmap b x\nelseif 1\nnmap c x\nel\nnmap d x\nen\nnmap e x", "be", vec![]),
            ("if 0\nif executable('rg')\nnmap a x\nelse\nnmap b x\nendif\nelse\nnmap c x\nendif", "c", vec![]),
            ("if has('nvim') | nmap a x | else | nmap b x | endif\nnmap c x", "bc", vec![]),
            ("if has('nvim') || 'a|b' == \"a|b\" | nmap a x | endif | nmap b x", "ab", vec![]),
            ("if 1 | nmap a \" | endif\nif 0 \" it's | off\nnmap b x\nendif \" done | here\nnmap c x", "ac", vec![]),
            ("nmap a x\nif has('ide')\nfinish\nendif\nnmap b x", "a", vec![]),
            ("if !has('ide') | finish | endif\nnmap b x", "b", vec![]),
            ("if 1\nnmap a x", "a", vec![1]),
            ("else\nelseif 1\nendif", "", vec![1, 2, 3]),
            (
                "function! s:T() abort\nif &rnu\nnmap b x\nendif\nendfunction\nlua << EOF\nif x then\nEOF\nnmap a x",
                "a",
                vec![1, 6],
            ),
            ("let x =<< trim END\nnmap b x\nEND\nnmap a x", "a", vec![1]),
            ("try\nnmap a x\ncatch /E1/\nfinish\nfinally\nnmap b x\nendtry\nnmap c x", "abc", vec![3]),
            ("lua << EOF\nx\nEOf\nnmap a x", "", vec![1, 1]),
            ("fu F()\nnmap a x", "", vec![1, 1]),
            ("if 0\nif 1 | au BufRead * if 1 | exe 'x' | endif\nendif\nnmap a x\nendif\nnmap b x", "b", vec![]),
            ("if 0\nnmap a x\nelse if 0\nnmap b x\nelse\nnmap c x\nendif", "", vec![3]),
            (":if 0\n:nmap a x\n: else | :nmap b x\n:endif\n:nmap c x", "bc", vec![]),
            ("if 1 | echo 'a | finish' | endif\nnmap a x", "a", vec![]),
            ("silent! python3 << EOF\nif x: y()\nEOF\nsilent nmap a x", "a", vec![1]),
            ("if has('nvim')\ncall F('| endif') | endif\nnmap a x", "a", vec![]),
            ("for i in x\nexe i | endfor\nnmap a x", "a", vec![1]),
            ("let g:sep = '=<<'\nnmap a x", "a", vec![]),
            ("let g:mine = 1\nif exists('g:mine')\nnmap a x\nendif", "a", vec![2]),
            ("nmap a\n\"\\ note\n  \\ x\nnmap b x", "ab", vec![]),
        ] {
            assert_eq!(ran(text), (keys.to_owned(), ignored), "{text}");
        }
    }
}
