//! Bold, Italic, Strikethrough and Code in a Markdown file: the selection gets the markers, or loses them when all of
//! it has the style; a caret starts an empty pair, and takes it away again. Every line, and every cell of a table, is
//! styled on its own.

use crate::actions::{Out, Sel};
use crate::editor::DocView;
use gpui_kit::*;
use std::ops::Range;

actions!(markdown, [ToggleBold, ToggleItalic, ToggleStrikethrough, ToggleCodeSpan, CreateLink]);

pub(crate) type Span = Range<usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Strike,
    Code,
}

impl Style {
    fn marker(self) -> &'static str {
        match self {
            Style::Bold => "**",
            Style::Italic => "*",
            Style::Strike => "~~",
            Style::Code => "`",
        }
    }
}

/// Styled text, or (`style` None) a link, picture or address, with the text between its markers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Inline {
    pub style: Option<Style>,
    pub all: Span,
    pub content: Span,
}

impl Inline {
    /// Markers inside would be text.
    pub fn atom(&self) -> bool {
        self.style == Some(Style::Code) || self.style.is_none() && self.content == self.all
    }

    fn markers(&self) -> [Span; 2] {
        [self.all.start..self.content.start, self.content.end..self.all.end]
    }
}

pub(crate) fn overlap(a: &Span, b: &Span) -> bool {
    a.start < b.end && b.start < a.end
}

pub(crate) fn covers(outer: &Span, inner: &Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

pub(crate) fn trimmed(text: &str, span: Span) -> Span {
    let part = &text[span.clone()];
    let start = span.start + part.len() - part.trim_start().len();
    start..(span.start + part.trim_end().len()).max(start)
}

pub(crate) fn word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// The inline Markdown of `span`, in the order it starts, an outer one before those in it.
pub(crate) fn inlines(text: &str, span: &Span) -> Vec<Inline> {
    let bytes = text.as_bytes();
    let run = |at: usize| bytes[at..span.end].iter().take_while(|b| **b == bytes[at]).count();
    let mut out: Vec<Inline> = Vec::new();
    // The emphasis runs still open: their byte, where they start and how many of their markers are left.
    let mut open: Vec<(u8, usize, usize)> = Vec::new();
    // The ends of links whose text is being read.
    let mut at = span.start;
    while at < span.end {
        match bytes[at] {
            b'\\' => at += 1 + text[at + 1..span.end].chars().next().map_or(0, char::len_utf8),
            b'`' => {
                let ticks = run(at);
                let mut close = at + ticks;
                while close < span.end && !(bytes[close] == b'`' && run(close) == ticks) {
                    close += if bytes[close] == b'`' { run(close) } else { 1 };
                }
                if close < span.end {
                    let mut content = at + ticks..close;
                    let code = &text[content.clone()];
                    if code.len() > 2 && code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty() {
                        content = content.start + 1..content.end - 1;
                    }
                    out.push(Inline { style: Some(Style::Code), all: at..close + ticks, content });
                    at = close + ticks;
                } else {
                    at += ticks;
                }
            }
            b'!' if bytes.get(at + 1) == Some(&b'[') && link(text, at + 1, span.end).is_some() => {
                let all = at..link(text, at + 1, span.end).unwrap().1;
                at = all.end;
                out.push(Inline { style: None, all: all.clone(), content: all });
            }
            b'[' => {
                if let Some((close, end)) = link(text, at, span.end) {
                    out.push(Inline { style: None, all: at..end, content: at + 1..close });
                    out.extend(inlines(text, &(at + 1..close)));
                    at = end;
                } else {
                    at += 1;
                }
            }
            b'<' => match text[at..span.end].find('>') {
                Some(len) if text[at + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') => {
                    out.push(Inline { style: None, all: at..at + len + 1, content: at..at + len + 1 });
                    at += len + 1;
                }
                _ => at += 1,
            },
            b'*' | b'_' | b'~' => {
                let (mark, length) = (bytes[at], run(at));
                let before = text[span.start..at].chars().next_back();
                let after = text[at + length..span.end].chars().next();
                let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
                let punct = |c: Option<char>| !space(c) && !word(c);
                let left = !space(after) && (!punct(after) || space(before) || punct(before));
                let right = !space(before) && (!punct(before) || space(after) || punct(after));
                let (opens, closes) =
                    if mark == b'_' { (left && !word(before), right && !word(after)) } else { (left, right) };
                let (mut from, mut left_over) = (at, length);
                while closes && left_over > 0 {
                    let Some(i) = open.iter().rposition(|(m, _, n)| *m == mark && *n > 0) else { break };
                    let (_, start, count) = open[i];
                    let take = if count >= 2 && left_over >= 2 { 2 } else { 1 };
                    if mark == b'~' && take < 2 {
                        break;
                    }
                    let style = match (mark, take) {
                        (b'~', _) => Style::Strike,
                        (_, 2) => Style::Bold,
                        _ => Style::Italic,
                    };
                    let content = start + count..from;
                    out.push(Inline { style: Some(style), all: content.start - take..from + take, content });
                    open.truncate(i + 1);
                    open[i].2 -= take;
                    if open[i].2 == 0 {
                        open.pop();
                    }
                    (from, left_over) = (from + take, left_over - take);
                }
                if opens && left_over > 0 && (mark != b'~' || left_over == 2) {
                    open.push((mark, from, left_over));
                }
                at += length;
            }
            _ => at += 1,
        }
    }
    out.sort_by_key(|i| (i.all.start, std::cmp::Reverse(i.all.end)));
    out
}

/// The `]` and the end of the link whose text starts at the `[` at `at`.
pub(crate) fn link(text: &str, at: usize, end: usize) -> Option<(usize, usize)> {
    let closing = |at: usize, open: u8, close: u8| {
        let (mut depth, mut skip) = (0usize, false);
        text.as_bytes()[at..end].iter().position(|b| {
            if std::mem::take(&mut skip) {
                return false;
            }
            skip = *b == b'\\';
            depth += usize::from(*b == open);
            depth -= usize::from(*b == close);
            depth == 0
        })
    };
    let close = at + closing(at, b'[', b']')?;
    let tail = match text.as_bytes()[..end].get(close + 1)? {
        b'(' => closing(close + 1, b'(', b')')?,
        b'[' => closing(close + 1, b'[', b']')?,
        _ => return None,
    };
    Some((close, close + 1 + tail + 1))
}

/// The text of every line that is inline Markdown, without what marks its block; the cells of a table's rows.
pub(crate) fn blocks(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut html = false;
    let mut blank = true;
    let mut front = text.starts_with("---\n") && text[4..].lines().any(|l| matches!(l.trim_end(), "---" | "..."));
    let mut at = 0;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let start = at;
        at += line.len();
        let line = line.trim_end();
        if front {
            front = n == 0 || !matches!(line, "---" | "...");
            continue;
        }
        let after_blank = std::mem::replace(&mut blank, line.is_empty());
        let end = start + line.len();
        let mut from = start;
        let mut listed = false;
        loop {
            let rest = &text[from..end];
            let body = rest.trim_start();
            let indent = rest.len() - body.len();
            let digits = body.bytes().take_while(u8::is_ascii_digit).count();
            let mark = if body.starts_with(['>', '-', '+', '*']) {
                1
            } else if digits > 0 && body[digits..].starts_with(['.', ')']) {
                digits + 1
            } else {
                0
            };
            let spaced = body[mark..].starts_with([' ', '\t']) || mark == body.len();
            if mark == 0 || !(body.starts_with('>') || spaced) || fence.is_some() {
                break;
            }
            listed |= !body.starts_with('>');
            from += indent + mark;
        }
        let body = text[from..end].trim_start();
        let mark = body.bytes().next().unwrap_or(b' ');
        let ticks = body.bytes().take_while(|b| *b == mark).count();
        if let Some((open, length)) = fence {
            if mark == open && ticks == body.len() && ticks >= length {
                fence = None;
            }
            continue;
        }
        if matches!(mark, b'`' | b'~') && ticks >= 3 && !(mark == b'`' && body[ticks..].contains('`')) {
            fence = Some((mark, ticks));
            continue;
        }
        html = if line.is_empty() { false } else { html || html_block(body) };
        let code = after_blank && !listed && (text[from..end].starts_with("    ") || text[from..end].starts_with('\t'));
        let compact: String = body.split_whitespace().collect();
        let rule = compact.bytes().all(|b| matches!(b, b'-' | b'|' | b':' | b'=')) && !compact.is_empty()
            || compact.len() >= 3 && ["*", "_"].iter().any(|m| compact.replace(m, "").is_empty());
        if html || code || rule || body.is_empty() || definition(body) {
            continue;
        }
        let mut from = end - body.len();
        let mut end = end;
        let hashes = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with([' ', '\t']) {
            from += hashes;
            let kept = text[from..end].trim_end_matches('#');
            if kept.ends_with([' ', '\t']) {
                end = from + kept.len();
            }
        } else if listed && ["[ ] ", "[x] ", "[X] "].iter().any(|t| body.starts_with(t)) {
            from += 3;
        }
        if body.starts_with('|') {
            let mut cell = from + 1;
            for (i, _) in text[from..end].match_indices('|').skip(1).filter(|(i, _)| !text[..from + i].ends_with('\\'))
            {
                out.push(trimmed(text, cell..from + i));
                cell = from + i + 1;
            }
            out.push(trimmed(text, cell..end));
        } else {
            out.push(trimmed(text, from..end));
        }
    }
    out.retain(|b| !b.is_empty());
    out
}

fn html_block(body: &str) -> bool {
    let Some(rest) = body.strip_prefix('<') else { return false };
    let name = rest.trim_start_matches('/');
    let length = name.bytes().take_while(u8::is_ascii_alphanumeric).count();
    rest.starts_with("!--") || length > 0 && !name[length..].starts_with([':', '@', '.', '-', '+'])
}

/// `[name]: address`.
fn definition(body: &str) -> bool {
    body.starts_with('[') && body.find("]:").is_some_and(|i| !body[1..i].contains(']'))
}

/// Widens `span` until no link, code or style other than `style` is cut in half.
pub(crate) fn widen(mut span: Span, inlines: &[Inline], style: Option<Style>) -> Span {
    loop {
        let before = span.clone();
        for i in inlines {
            if !overlap(&i.all, &span) || covers(&span, &i.all) {
                continue;
            }
            if style.is_some() && i.style == style {
                // Its own markers move as a whole.
                if i.all.start < span.start && span.start < i.content.start {
                    span.start = i.all.start;
                }
                if i.content.end < span.end && span.end < i.all.end {
                    span.end = i.all.end;
                }
            } else if !covers(&i.content, &span) || i.atom() || style.is_some_and(|s| cut_apart(inlines, i, s)) {
                span = span.start.min(i.all.start)..span.end.max(i.all.end);
            }
        }
        if span == before {
            return span;
        }
    }
}

/// Whether text of the style lies around `inline`: taking the style off a part of it would cut it.
fn cut_apart(inlines: &[Inline], inline: &Inline, style: Style) -> bool {
    inlines.iter().any(|o| o.style == Some(style) && covers(&o.content, &inline.all))
}

fn subtract(span: &Span, cuts: &[Span]) -> Vec<Span> {
    let mut cuts = cuts.to_vec();
    cuts.sort_by_key(|c| c.start);
    let (mut out, mut from) = (Vec::new(), span.start);
    for cut in cuts.iter().filter(|c| overlap(c, span)) {
        if cut.start > from {
            out.push(from..cut.start);
        }
        from = from.max(cut.end);
    }
    if from < span.end {
        out.push(from..span.end);
    }
    out
}

fn letters(text: &str, spans: &[Span]) -> usize {
    spans.iter().map(|s| text[s.clone()].chars().filter(|c| c.is_alphanumeric()).count()).sum()
}

/// The markers to put around `span`, moved in to where they work: not beside a space, nor with punctuation inside and
/// a letter outside.
fn wrap(text: &str, span: Span, style: Style, removed: &[Span], edits: &mut Vec<(Span, String)>) {
    let mut span = trimmed(text, span);
    if style == Style::Code {
        let code: String = subtract(&span, removed).into_iter().map(|s| &text[s]).collect();
        let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let ticks = "`".repeat(longest + 1);
        let pad = if code.starts_with('`') || code.ends_with('`') { " " } else { "" };
        if !span.is_empty() {
            edits.push((span.start..span.start, format!("{ticks}{pad}")));
            edits.push((span.end..span.end, format!("{pad}{ticks}")));
        }
        return;
    }
    let kept = |from: usize, forward: bool| {
        let at = removed.iter().find(|r| if forward { r.start == from } else { r.end == from });
        let at = at.map_or(from, |r| if forward { r.end } else { r.start });
        if forward { text[at..].chars().next() } else { text[..at].chars().next_back() }
    };
    let markup = |c: char| matches!(c, '[' | ']' | '(' | ')' | '`' | '!' | '<' | '>' | '*' | '_' | '~');
    let loose = |c: Option<char>| c.is_some_and(|c| !c.is_alphanumeric() && !markup(c));
    while !span.is_empty() && word(kept(span.start, false)) && loose(text[span.clone()].chars().next()) {
        span.start += text[span.clone()].chars().next().unwrap().len_utf8();
        span = trimmed(text, span);
    }
    while !span.is_empty() && word(kept(span.end, true)) && loose(text[span.clone()].chars().next_back()) {
        span.end -= text[span.clone()].chars().next_back().unwrap().len_utf8();
        span = trimmed(text, span);
    }
    if span.is_empty() {
        return;
    }
    let mut marker = style.marker();
    // Beside the asterisks of another run the markers would be read as one longer run.
    let (before, after) = (kept(span.start, false), kept(span.end, true));
    if (before == Some('*')) != (after == Some('*')) && !word(before) && !word(after) {
        marker = match marker {
            "**" => "__",
            "*" => "_",
            m => m,
        };
    }
    edits.push((span.start..span.start, marker.into()));
    edits.push((span.end..span.end, marker.into()));
}

/// The markers of an empty pair around the caret (`**|**`).
fn empty_pair(text: &str, at: usize, style: Style) -> Option<Span> {
    let marker = style.marker();
    let mark = marker.chars().next()?;
    let before = text[..at].chars().rev().take_while(|c| *c == mark).count();
    let after = text[at..].chars().take_while(|c| *c == mark).count();
    let run = before.min(after);
    (run == marker.len() || mark == '*' && run == 3).then(|| at - marker.len()..at + marker.len())
}

/// The edit that puts `style` on every selection, or takes it off when all of them have it; None where no text can
/// have it.
pub fn toggle(text: &str, sels: &[Sel], style: Style) -> Option<Out> {
    let blocks: Vec<(Span, Vec<Inline>)> = blocks(text).into_iter().map(|b| (b.clone(), inlines(text, &b))).collect();
    // The blocks with the parts of them to style.
    let mut parts: Vec<(usize, Vec<Span>)> = Vec::new();
    let mut add = |b: usize, span: Span| match parts.iter_mut().find(|(i, _)| *i == b) {
        Some((_, spans)) => spans.push(span),
        None => parts.push((b, vec![span])),
    };
    let mut edits: Vec<(Span, String)> = Vec::new();
    let mut carets: Vec<Option<(usize, usize)>> = vec![None; sels.len()];
    let (mut styled, mut plain) = (false, false);
    let mut pairs = Vec::new();
    for (n, sel) in sels.iter().enumerate() {
        let range = sel.anchor.min(sel.head)..sel.anchor.max(sel.head);
        if range.is_empty() {
            let at = range.start;
            let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
            let line = line..text[line..].find('\n').map_or(text.len(), |i| line + i);
            // The space typed after a line's last word is not in its block.
            let found = blocks.iter().position(|(b, _)| b.start <= at && at <= b.end).or_else(|| {
                let last = blocks.iter().rposition(|(b, _)| line.start <= b.start && b.end < at)?;
                text[blocks[last].0.end..at].trim().is_empty().then_some(last)
            });
            // `****` alone on a line reads as a rule, and an empty line holds no text yet.
            let bare = text[line.clone()].trim().chars().all(|c| matches!(c, '*' | '~' | '`'));
            let inside = found.map_or(&[][..], |b| &blocks[b].1);
            if inside.iter().any(|i| {
                i.all.start < at
                    && at < i.all.end
                    && (i.style.is_none() || i.atom() && style != Style::Code)
                    && !inside
                        .iter()
                        .any(|o| o.style == Some(style) && covers(&i.all, &o.all) && overlap(&o.all, &(at..at + 1)))
            }) {
                continue;
            }
            if let Some(pair) = empty_pair(text, at, style).filter(|_| found.is_some() || bare && !in_code(text, at)) {
                styled = true;
                pairs.push(pair);
                continue;
            }
            if let Some(i) = inside.iter().find(|i| i.style == Some(style) && i.all.start < at && at < i.all.end) {
                styled = true;
                add(found?, i.content.clone());
                continue;
            }
            let at = match inside.iter().find(|i| i.style == Some(style) && (i.all.start == at || i.all.end == at)) {
                Some(i) => (if i.all.end == at { i.content.end } else { i.content.start }, 0),
                None if found.is_some() => (at, style.marker().len()),
                None if text[line.clone()].trim().is_empty() && !in_code(text, at) => (at, style.marker().len()),
                // Before what marks the line's block.
                None => match blocks.iter().find(|(b, _)| covers(&line, b) && at < b.start) {
                    Some((b, _)) if !text[line.clone()].trim_start().starts_with('|') => {
                        (b.start, style.marker().len())
                    }
                    _ => continue,
                },
            };
            plain = true;
            carets[n] = Some(at);
            continue;
        }
        for (b, (block, inside)) in blocks.iter().enumerate().filter(|(_, (b, _))| overlap(b, &range)) {
            let span = trimmed(text, range.start.max(block.start)..range.end.min(block.end));
            if span.is_empty() {
                continue;
            }
            let span = widen(span, inside, Some(style));
            let mut markers: Vec<Span> =
                inside.iter().filter(|i| !i.atom() || i.style.is_some()).flat_map(Inline::markers).collect();
            let all = letters(text, &subtract(&span, &markers));
            markers.extend(inside.iter().filter(|i| i.style == Some(style)).map(|i| i.content.clone()));
            let rest = letters(text, &subtract(&span, &markers));
            if all == 0
                && inside.iter().filter(|i| i.all == span).all(|i| i.style.is_some())
                && subtract(&span, &markers).is_empty()
            {
                continue;
            }
            if all > 0 && rest == 0 {
                styled = true
            } else {
                plain = true
            }
            add(b, span);
        }
    }
    if !styled && !plain {
        return None;
    }
    if plain {
        for (at, length) in carets.iter().flatten().filter(|(_, n)| *n > 0) {
            edits.push((*at..*at, style.marker().repeat(2)));
            debug_assert_eq!(*length, style.marker().len());
        }
    } else {
        edits.extend(pairs.into_iter().map(|p| (p, String::new())));
    }
    for (b, spans) in &parts {
        let own: Vec<&Inline> = blocks[*b].1.iter().filter(|i| i.style == Some(style)).collect();
        if plain {
            let mut added: Vec<Span> =
                spans.iter().filter(|s| !own.iter().any(|i| covers(&i.content, s))).cloned().collect();
            let near = |a: &Span, b: &Span| a.start <= b.end && b.start <= a.end;
            let touched: Vec<Span> =
                own.iter().filter(|i| added.iter().any(|s| near(s, &i.all))).map(|i| i.all.clone()).collect();
            let removed: Vec<Span> =
                own.iter().filter(|i| touched.contains(&i.all)).flat_map(|i| i.markers()).collect();
            added.extend(touched);
            added.sort_by_key(|s| s.start);
            let mut merged: Vec<Span> = Vec::new();
            for s in added {
                match merged.last_mut() {
                    Some(last) if s.start <= last.end => last.end = last.end.max(s.end),
                    _ => merged.push(s),
                }
            }
            edits.extend(removed.iter().map(|r| (r.clone(), String::new())));
            merged.into_iter().for_each(|s| wrap(text, s, style, &removed, &mut edits));
        } else {
            let touched: Vec<&&Inline> = own.iter().filter(|i| spans.iter().any(|s| overlap(s, &i.all))).collect();
            let removed: Vec<Span> = touched.iter().flat_map(|i| i.markers()).collect();
            edits.extend(removed.iter().map(|r| (r.clone(), String::new())));
            for i in touched {
                subtract(&i.content, spans).into_iter().for_each(|s| wrap(text, s, style, &removed, &mut edits));
            }
        }
    }
    if edits.is_empty() && carets.iter().all(Option::is_none) {
        return None;
    }
    // An opening marker goes after the one it replaces, a closing one before it.
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let map = |at: usize, after: bool| {
        let mut to = at as isize;
        for (r, new) in &edits {
            if r.end < at || r.end == at && (after || !r.is_empty()) {
                to += new.len() as isize - r.len() as isize;
            } else if r.start < at {
                to -= (at - r.start) as isize;
            }
        }
        to as usize
    };
    let sels = sels
        .iter()
        .zip(&carets)
        .map(|(sel, caret)| match caret {
            Some((at, inside)) if plain => Sel::caret(map(*at, false) + inside),
            _ if sel.anchor == sel.head => Sel::caret(map(sel.head, true)),
            _ => {
                let (from, to) = (sel.anchor.min(sel.head), sel.anchor.max(sel.head));
                let from = map(from, true);
                let to = map(to, false).max(from);
                if sel.anchor < sel.head { Sel { anchor: from, head: to } } else { Sel { anchor: to, head: from } }
            }
        })
        .collect();
    Some(Out { edits, sels })
}

/// Whether the line at `at` is in a fence, front matter or an HTML block: a letter put there makes no text block.
pub(crate) fn in_code(text: &str, at: usize) -> bool {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[line..].find('\n').map_or(text.len(), |i| line + i);
    let probe = format!("{}a{}", &text[..line], &text[end..]);
    !blocks(&probe).iter().any(|b| b.start == line)
}

/// Toggles `style` in the Markdown file of `view`; false when there is nothing to style, so the shortcut keeps its
/// other meaning.
pub(crate) fn apply(view: &mut DocView, style: Style, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if view.read_only || !matches!(view.language.as_str(), "markdown" | "mdx") || !view.focused(window, cx) {
        return false;
    }
    view.state.clone().update(cx, |s, cx| {
        let Some(out) = toggle(&s.text().to_string(), &crate::actions::selections(s), style) else { return false };
        crate::actions::apply(s, out, window, cx);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// `‹…›` marks a selection, `|` a caret; the same marks in the answer, None without a change.
    fn toggled(source: &str, style: Style) -> Option<String> {
        let (mut text, mut sels, mut anchor) = (String::new(), Vec::new(), 0);
        for c in source.chars() {
            match c {
                '|' => sels.push(Sel::caret(text.len())),
                '‹' => anchor = text.len(),
                '›' => sels.push(Sel { anchor, head: text.len() }),
                c => text.push(c),
            }
        }
        let out = toggle(&text, &sels, style)?;
        let mut new = text.clone();
        for (r, s) in out.edits.iter().rev() {
            new.replace_range(r.clone(), s);
        }
        for s in out.sels.iter().rev() {
            if s.anchor == s.head {
                new.insert(s.head, '|');
            } else {
                new.insert(s.head, '›');
                new.insert(s.anchor, '‹');
            }
        }
        Some(new)
    }

    #[track_caller]
    fn bold(before: &str, after: &str) {
        assert_eq!(toggled(before, Style::Bold).as_deref(), Some(after), "{before}");
    }

    #[test]
    fn a_style_is_added_and_taken_off_again() {
        for (style, before, after) in [
            (Style::Bold, "a ‹word› b", "a **‹word›** b"),
            (Style::Italic, "a ‹word› b", "a *‹word›* b"),
            (Style::Strike, "a ‹word› b", "a ~~‹word›~~ b"),
            (Style::Code, "a ‹word› b", "a `‹word›` b"),
            (Style::Bold, "a | b", "a **|** b"),
            (Style::Code, "a | b", "a `|` b"),
            (Style::Bold, "a |", "a **|**"),
            (Style::Bold, "|", "**|**"),
            (Style::Strike, "|", "~~|~~"),
            (Style::Italic, "**‹word›**", "***‹word›***"),
            (Style::Bold, "‹one\n\ntwo›", "**‹one**\n\n**two›**"),
            (Style::Bold, "‹- one\n- [ ] two›", "‹- **one**\n- [ ] **two›**"),
            (Style::Bold, "‹## one ##›", "‹## **one** ##›"),
        ] {
            assert_eq!(toggled(before, style).as_deref(), Some(after), "{before}");
            assert_eq!(toggled(after, style).as_deref(), Some(before), "{after}");
        }
        assert_eq!(toggled("***|***", Style::Italic).as_deref(), Some("**|**"));
    }

    #[test]
    fn the_style_comes_off_the_selected_part() {
        bold("a ‹**word**› b", "a ‹word› b");
        bold("a ‹__word__› b", "a ‹word› b");
        bold("a **wo|rd** b", "a wo|rd b");
        bold("**one ‹two› three**", "**one** ‹two› **three**");
        bold("**one ‹two›**", "**one** ‹two›");
        bold("**o|n|e**", "o|n|e");
        bold("‹**one**\n\n**two**›", "‹one\n\ntwo›");
        bold("**foo ‹bar›, baz**", "**foo** ‹bar›, **baz**");
        bold("***‹word›***", "*‹word›*");
        bold("[**do|cs**](url)", "[do|cs](url)");
    }

    #[test]
    fn a_selection_joins_the_styled_text_it_touches() {
        bold("‹one **two** three›", "**‹one two three›**");
        bold("**one t‹wo** three›", "**one t‹wo three›**");
        bold("**one**‹two›", "**one‹two›**");
        bold("**‹one›** ‹two›", "**‹one›** **‹two›**");
        bold("**word**|", "**word|**");
    }

    #[test]
    fn links_code_and_other_styles_stay_whole() {
        bold("‹see [the› docs](url) now", "**‹see [the› docs](url)** now");
        bold("[the ‹docs›](url)", "[the **‹docs›**](url)");
        bold("[docs](‹url›)", "**[docs](‹url›)**");
        bold("run `np‹m i›` now", "run **`np‹m i›`** now");
        bold("‹one *two› three*", "**‹one *two› three***");
        bold("**one [two ‹three›](u) four**", "**one** [two ‹three›](u) **four**");
    }

    #[test]
    fn markers_go_where_they_work() {
        bold("a‹ word ›b", "a‹ **word** ›b");
        bold("‹Note:›text", "**‹Note**:›text");
        bold("‹Note:› text", "**‹Note:›** text");
        bold("> a\n‹> b›", "> a\n‹> **b›**");
        bold("|# Head", "# **|**Head");
        bold("|- [ ] task", "- [ ] **|**task");
        assert_eq!(toggled("‹a`b›", Style::Code).as_deref(), Some("``‹a`b›``"));
        assert_eq!(toggled("‹`a›", Style::Code).as_deref(), Some("`` ‹`a› ``"));
        assert_eq!(toggled("**one**‹two›", Style::Italic).as_deref(), Some("**one**_‹two›_"));
    }

    #[test]
    fn a_tables_cells_are_styled_and_not_its_rows() {
        let table = "| a | b |\n| - | - |\n| c | d |";
        let bold = "| **a** | **b** |\n| - | - |\n| **c** | **d** |";
        let run = |text: &str| {
            let out = toggle(text, &[Sel { anchor: 0, head: text.len() }], Style::Bold).unwrap();
            let mut new = text.to_owned();
            out.edits.iter().rev().for_each(|(r, s)| new.replace_range(r.clone(), s));
            new
        };
        assert_eq!(run(table), bold);
        assert_eq!(run(bold), table);
        assert!(toggle(table, &[Sel::caret(0)], Style::Bold).is_none());
    }

    #[test]
    fn code_html_front_matter_and_links_are_left_alone() {
        for text in [
            "```\n‹code›\n```",
            "```\nco|de\n```",
            "```\n**|**\n```",
            "<div>\n‹text›\n</div>",
            "    ‹code›",
            "`a|b`",
            "---\ntit|le: x\n---\n",
            "[do|cs](url)",
            "[docs](#u|rl)",
            "<https://a|.b>",
            "![al|t](url)",
            "|---",
        ] {
            assert_eq!(toggled(text, Style::Bold), None, "{text}");
        }
        bold("‹---\ntitle: x\n---\n\ntext›", "‹---\ntitle: x\n---\n\n**text›**");
    }
}
