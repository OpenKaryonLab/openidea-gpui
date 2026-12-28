//! Create Link in a Markdown file (`markdownLink.ts` of the web): the selection becomes the text of a link and the URL
//! in the clipboard its address, a selected URL the address of a link without text. In a link only its text is left.

use crate::actions::{Out, Sel};
use crate::editor::DocView;
use crate::mdstyle::{Inline, Span, Style, blocks, covers, in_code, inlines, link, overlap, trimmed, widen, word};
use gpui_kit::*;
use regex::Regex;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::sync::LazyLock;

static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:[a-z][a-z\d+.-]*://|mailto:)[^\s<>]+$").unwrap());
static BARE_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:https?://|ftp://|www\.)[^\s<]+").unwrap());
static DEFINITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(?:[ \t>]|[-*+][ \t]|\d+[.)][ \t])*\[((?:[^\]\\\n]|\\.)+)\]:").unwrap());

/// `text` as a link's address when it is a URL.
fn address(text: &str) -> Option<String> {
    let url = text.trim();
    let url = url.strip_prefix('<').and_then(|u| u.strip_suffix('>')).unwrap_or(url);
    if !ADDRESS.is_match(url) {
        return None;
    }
    // A pipe would end a table cell, a backslash would escape what follows.
    let url = url.replace('|', "%7C").replace('\\', "%5C");
    let mut depth = 0i32;
    for c in url.chars() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        if depth < 0 {
            break;
        }
    }
    Some(if depth == 0 { url } else { url.replace('(', "%28").replace(')', "%29") })
}

/// The address a selected URL stands for: a backslash before punctuation is Markdown, not a part of it.
fn selected_address(text: &str) -> Option<String> {
    if text.starts_with('<') {
        return address(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' || !chars.peek().is_some_and(char::is_ascii_punctuation) {
            out.push(c);
        } else {
            out.extend(chars.next());
        }
    }
    address(&out)
}

/// Whether a backslash before `at` escapes what is there.
fn escaped(text: &str, at: usize) -> bool {
    text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

fn label(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A paragraph, heading or table cell: its lines without what marks their block, and the inline Markdown in it.
struct Para {
    lines: Vec<Span>,
    inlines: OnceCell<Vec<Inline>>,
}

impl Para {
    fn span(&self) -> Span {
        self.lines[0].start..self.lines[self.lines.len() - 1].end
    }

    fn inlines(&self, text: &str) -> &[Inline] {
        self.inlines.get_or_init(|| {
            let span = self.span();
            let mut found = inlines(text, &span);
            for url in BARE_URL.find_iter(&text[span.clone()]) {
                let url = span.start + url.start()..span.start + url.end();
                // The address of a link, and one in code.
                let taken =
                    |i: &Inline| overlap(&i.all, &url) && (i.atom() || i.style.is_none() && !covers(&i.content, &url));
                if !found.iter().any(taken) {
                    found.push(Inline { style: None, all: url.clone(), content: url });
                }
            }
            found
        })
    }
}

/// The document as one run of the action reads it.
struct Source<'t> {
    text: &'t str,
    paras: Vec<Para>,
    definitions: OnceCell<HashSet<String>>,
}

impl<'t> Source<'t> {
    fn new(text: &'t str) -> Self {
        let mut paras: Vec<Para> = Vec::new();
        for block in blocks(text) {
            if let Some(last) = paras.last_mut().filter(|p| continues(text, p.span().end, block.start)) {
                last.lines.push(block);
            } else {
                paras.push(Para { lines: vec![block], inlines: OnceCell::new() });
            }
        }
        Self { text, paras, definitions: OnceCell::new() }
    }

    fn defined(&self, name: &str) -> bool {
        let all = self
            .definitions
            .get_or_init(|| DEFINITION.captures_iter(self.text).map(|found| label(&found[1])).collect());
        all.contains(&label(name))
    }

    /// The `[text](address)` around `range`.
    fn link_around(&self, range: &Span) -> Option<&Inline> {
        let para = self.paras.iter().find(|p| covers(&p.span(), range))?;
        let caret = range.is_empty();
        let around = |i: &&Inline| {
            self.is_inline_link(i)
                && range.end <= i.all.end
                && i.all.start + usize::from(caret) <= range.start
                && !(caret && range.start == i.all.end)
        };
        para.inlines(self.text).iter().rfind(around)
    }

    fn is_inline_link(&self, i: &Inline) -> bool {
        i.style.is_none() && !i.atom() && self.text[i.content.end + 1..].starts_with('(')
    }

    /// Whether `span` touches a link or a footnote. Brackets without a definition are text.
    fn has_link(&self, para: &Para, span: &Span, autolinks: bool) -> bool {
        let (text, all) = (self.text, para.inlines(self.text));
        let bytes = text.as_bytes();
        let end = para.span().end;
        let mut at = para.span().start;
        while at < span.end {
            if let Some(atom) = all.iter().find(|i| i.all.start == at && i.atom()) {
                let shown = &text[atom.all.clone()];
                if autolinks && shown.starts_with('<') && shown.contains(':') && overlap(&atom.all, span) {
                    return true;
                }
                at = atom.all.end;
                continue;
            }
            match bytes[at] {
                b'\\' => at += 1,
                b'[' => {
                    let found = link(text, at, end).map(|(close, end)| {
                        let tail = &text[close + 2..end - 1];
                        let is_link = bytes[close + 1] == b'('
                            || self.defined(if tail.is_empty() { &text[at + 1..close] } else { tail });
                        (is_link, end)
                    });
                    let (is_link, close) = found.unwrap_or_else(|| {
                        let close = closing(text, at, end).unwrap_or(at);
                        (close > at && self.defined(&text[at + 1..close]), close + 1)
                    });
                    if (is_link || text[at..].starts_with("[^")) && at < span.end && span.start < close {
                        return true;
                    }
                }
                _ => {}
            }
            at += 1;
        }
        false
    }

    /// Whether text at `at` would continue a bare URL, which only a space or `<` ends.
    fn continues_url(&self, para: &Para, at: usize) -> bool {
        let bare = |i: &&Inline| i.atom() && i.style.is_none() && BARE_URL.is_match(&self.text[i.all.clone()]);
        para.inlines(self.text).iter().filter(bare).any(|i| {
            !self.text[i.all.clone()].starts_with(['<', '!']) && i.all.end <= at && {
                !self.text[i.all.end..at].contains(|c: char| c.is_whitespace() || c == '<')
            }
        })
    }

    /// Where a link goes for a caret at `at`; and the paragraph there, unless the line is empty.
    fn place(&self, at: usize) -> Option<(usize, Option<&Para>)> {
        let text = self.text;
        let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line = start..text[at..].find('\n').map_or(text.len(), |i| at + i);
        if text[line.clone()].trim().is_empty() {
            return (!in_code(text, at)).then_some((at, None));
        }
        let mut here = self.paras.iter().filter_map(|p| p.lines.iter().find(|l| covers(&line, l)).map(|l| (p, l)));
        let (para, own) = here
            .clone()
            .find(|(_, l)| l.start <= at && at <= l.end)
            .or_else(|| {
                let before = here.clone().rfind(|(_, l)| l.end < at);
                before.filter(|(_, l)| text[l.end..at].trim().is_empty())
            })
            .or_else(|| {
                // Before what marks the line's block.
                here.next().filter(|(_, l)| at < l.start && !text[line.clone()].trim_start().starts_with('|'))
            })?;
        let at = at.max(own.start);
        let cut = |i: &Inline| i.all.start < at && at < i.all.end && (i.atom() || at > i.content.end);
        (!para.inlines(text).iter().any(cut)).then_some((at, Some(para)))
    }

    /// The only paragraph with text in `range`, and that text.
    fn selected(&self, range: &Span) -> Option<(&Para, Span)> {
        let mut found: Option<(&Para, Span)> = None;
        for para in self.paras.iter().filter(|p| overlap(&p.span(), range)) {
            for line in para.lines.iter().filter(|l| overlap(l, range)) {
                let part = trimmed(self.text, line.start.max(range.start)..line.end.min(range.end));
                match &mut found {
                    _ if part.is_empty() => {}
                    Some((own, _)) if !std::ptr::eq(*own, para) => return None,
                    Some((_, span)) => span.end = part.end,
                    None => found = Some((para, part)),
                }
            }
        }
        found
    }
}

/// The `]` of the `[` at `at`.
fn closing(text: &str, at: usize, end: usize) -> Option<usize> {
    let (mut depth, mut skip) = (0usize, false);
    let found = text.as_bytes()[at..end].iter().position(|b| {
        if std::mem::take(&mut skip) {
            return false;
        }
        skip = *b == b'\\';
        depth += usize::from(*b == b'[');
        depth -= usize::from(*b == b']');
        depth == 0
    })?;
    Some(at + found)
}

/// Whether the line whose text starts at `start` goes on with the paragraph that ended at `end`.
fn continues(text: &str, end: usize, start: usize) -> bool {
    let between = &text[end..start];
    let line = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
    let marks = |at: usize| text[line(at)..].trim_start_matches([' ', '\t', '>']).starts_with(['#', '|']);
    between.matches('\n').count() == 1
        && between.chars().all(|c| c.is_whitespace() || c == '>')
        && !marks(start)
        && !marks(end)
}

/// Takes in the markers of a style that would stop working next to a bracket: between a letter and punctuation they are
/// text (`un**[believ](u)**able`).
fn over_markers(text: &str, para: &Para, mut span: Span) -> Span {
    let all = para.inlines(text);
    let whole = para.span();
    // The innermost style comes last.
    for i in all.iter().rev().filter(|i| i.style.is_some_and(|s| s != Style::Code)) {
        let mark = |c: char| matches!(c, '*' | '_' | '~');
        let before = text[whole.start..i.all.start].trim_end_matches(mark).chars().next_back();
        let after = text[i.all.end..whole.end].trim_start_matches(mark).chars().next();
        if span.start == i.content.start && word(before) || span.end == i.content.end && word(after) {
            span = widen(span.start.min(i.all.start)..span.end.max(i.all.end), all, None);
        }
    }
    span
}

struct NewLink {
    span: Span,
    edits: Vec<(Span, String)>,
    /// The edit the selection is in afterwards, and where in its new text.
    select: (usize, Span),
}

fn new_link(source: &Source, range: Span, clip: Option<&str>) -> Option<NewLink> {
    let text = source.text;
    let mut target = None;
    let mut brackets = Vec::new();
    let (span, para) = if range.is_empty() {
        let (at, para) = source.place(range.start)?;
        if para.is_some_and(|p| source.continues_url(p, at)) {
            return None;
        }
        (at..at, para)
    } else {
        let (para, selected) = source.selected(&range)?;
        let all = para.inlines(text);
        let span = over_markers(text, para, widen(selected, all, None));
        target = selected_address(&text[span.clone()]);
        if source.has_link(para, &span, target.is_none()) {
            return None;
        }
        let shown = |at: usize| {
            // Brackets in a bare URL count as the link's own.
            let own = |i: &Inline| i.atom() && (i.style.is_some() || text[i.all.clone()].starts_with(['<', '!']));
            !escaped(text, at) && !all.iter().any(|i| own(i) && i.all.contains(&at))
        };
        brackets
            .extend(text[span.clone()].match_indices(['[', ']']).map(|(i, _)| span.start + i).filter(|at| shown(*at)));
        (span, Some(para))
    };

    let mut edits = Vec::new();
    // `![` would open an image, `][` the label of a reference.
    let before = text[..span.start].chars().next_back();
    if let Some(mark) = before.filter(|c| matches!(c, '!' | ']') && !escaped(text, span.start - 1)) {
        let at = span.start - 1;
        if let Some(para) = para.filter(|_| mark == ']') {
            let image = |i: &Inline| i.atom() && i.all.end == span.start && text[i.all.clone()].starts_with('!');
            if para.inlines(text).iter().any(image) || source.has_link(para, &(at..span.start), true) {
                return None;
            }
        }
        edits.push((at..at, "\\".to_owned()));
    }
    let open = if escaped(text, span.start) { "\\[" } else { "[" };
    if let Some(address) = target {
        edits.push((span.clone(), format!("{open}]({address})")));
        let select = (edits.len() - 1, open.len()..open.len());
        return Some(NewLink { span, edits, select });
    }
    let clip = clip.unwrap_or_default();
    if span.is_empty() {
        edits.push((span.clone(), format!("{open}]({clip})")));
        let caret = if clip.is_empty() { open.len() + 2 } else { open.len() };
        let select = (edits.len() - 1, caret..caret);
        return Some(NewLink { span, edits, select });
    }
    edits.push((span.start..span.start, open.to_owned()));
    edits.extend(brackets.into_iter().map(|at| (at..at, "\\".to_owned())));
    let close = if escaped(text, span.end) { "\\](" } else { "](" };
    edits.push((span.end..span.end, format!("{close}{clip})")));
    let select = (edits.len() - 1, close.len()..close.len() + clip.len());
    Some(NewLink { span, edits, select })
}

/// The edit that makes every selection a link to the URL in `clip`, or leaves only the text when all of them are in one.
pub fn toggle(text: &str, sels: &[Sel], clip: Option<&str>) -> Option<Out> {
    let source = Source::new(text);
    let mut order: Vec<usize> = (0..sels.len()).collect();
    order.sort_by_key(|i| sels[*i].range().start);
    let wanted = |i: usize| if sels[i].empty() { sels[i].range() } else { trimmed(text, sels[i].range()) };
    let around: Vec<Option<&Inline>> = order.iter().map(|i| source.link_around(&wanted(*i))).collect();
    if around.iter().all(Option::is_some) {
        let mut links: Vec<&Inline> = around.into_iter().flatten().collect();
        links.dedup_by_key(|i| i.all.start);
        let edits: Vec<(Span, String)> = links
            .into_iter()
            .flat_map(|i| [i.all.start..i.content.start, i.content.end..i.all.end])
            .map(|cut| (cut, String::new()))
            .collect();
        let map = |at: usize| at - edits.iter().map(|(cut, _)| at.clamp(cut.start, cut.end) - cut.start).sum::<usize>();
        let sels = sels.iter().map(|s| Sel { anchor: map(s.anchor), head: map(s.head) }).collect();
        return Some(Out { edits, sels });
    }
    if around.iter().any(Option::is_some) {
        return None;
    }

    let clip = clip.and_then(address);
    let mut edits: Vec<(Span, String)> = Vec::new();
    let mut out = vec![Sel::caret(0); sels.len()];
    let (mut last, mut grown) = (None, 0isize);
    for i in order {
        let link = new_link(&source, sels[i].range(), clip.as_deref())?;
        if last.is_some_and(|end| link.span.start <= end) {
            return None;
        }
        last = Some(link.span.end);
        for (n, (range, insert)) in link.edits.into_iter().enumerate() {
            if n == link.select.0 {
                let start = (range.start as isize + grown) as usize;
                out[i] = Sel { anchor: start + link.select.1.start, head: start + link.select.1.end };
            }
            grown += insert.len() as isize - range.len() as isize;
            edits.push((range, insert));
        }
    }
    Some(Out { edits, sels: out })
}

/// Runs the action in the Markdown file of `view`; false where no link can go, so the shortcut keeps its other meaning.
pub(crate) fn apply(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if view.read_only || !matches!(view.language.as_str(), "markdown" | "mdx") || !view.focused(window, cx) {
        return false;
    }
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    view.state.clone().update(cx, |s, cx| {
        let Some(out) = toggle(&s.text().to_string(), &crate::actions::selections(s), clip.as_deref()) else {
            return false;
        };
        crate::actions::apply(s, out, window, cx);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const URL: &str = "https://a.b/c";

    /// `‹…›` marks a selection, `|` a caret, `¦` a pipe; None where the action does not apply.
    fn linked(source: &str, clip: &str) -> Option<String> {
        let (mut text, mut sels, mut anchor) = (String::new(), Vec::new(), 0);
        for c in source.chars() {
            match c {
                '|' => sels.push(Sel::caret(text.len())),
                '‹' => anchor = text.len(),
                '›' => sels.push(Sel { anchor, head: text.len() }),
                '¦' => text.push('|'),
                c => text.push(c),
            }
        }
        let out = toggle(&text, &sels, Some(clip))?;
        let mut new = crate::actions::splice(&text, &out.edits);
        let mut marks: Vec<(usize, &str)> = Vec::new();
        for s in &out.sels {
            if s.empty() {
                marks.push((s.head, "\u{1}"));
            } else {
                marks.extend([(s.anchor, "‹"), (s.head, "›")]);
            }
        }
        marks.into_iter().rev().for_each(|(at, mark)| new.insert_str(at, mark));
        Some(new.replace('|', "¦").replace('\u{1}', "|"))
    }

    #[track_caller]
    fn check(before: &str, clip: &str, after: &str) {
        assert_eq!(linked(before, clip).as_deref(), Some(after), "{before}");
    }

    #[test]
    fn a_selection_or_a_caret_becomes_a_link() {
        for (before, after) in [
            ("the ‹docs› page", "the [docs](|) page"),
            ("‹the docs \n›next", "[the docs](|) \nnext"),
            ("‹## Title›", "## [Title](|)"),
            ("- [ ] ‹task›", "- [ ] [task](|)"),
            ("> ‹one\n> two›", "> [one\n> two](|)"),
            ("> one\n‹> two›", "> one\n> [two](|)"),
            ("‹> one\n> ›two", "> [one](|)\n> two"),
            ("[a](https://a.b)|", "[a](https://a.b)[](|)"),
            ("¦ ‹a› ¦ b ¦\n¦ - ¦ - ¦", "¦ [a](|) ¦ b ¦\n¦ - ¦ - ¦"),
            ("see |", "see [](|)"),
            ("|", "[](|)"),
            ("|# Title", "# [](|)Title"),
        ] {
            check(before, "", after);
        }
    }

    #[test]
    fn the_clipboards_url_is_the_address() {
        for (before, clip, after) in [
            ("the ‹docs› page", URL, "the [docs](‹https://a.b/c›) page"),
            ("see |", " https://a.b/c\n", "see [|](https://a.b/c)"),
            ("‹docs›", "mailto:a@b.c", "[docs](‹mailto:a@b.c›)"),
            ("‹docs›", "https://a.b/x_(y)", "[docs](‹https://a.b/x_(y)›)"),
            ("‹docs›", "https://a.b/x)y(", "[docs](‹https://a.b/x%29y%28›)"),
            ("‹docs›", "https://a.b/x|y\\z", "[docs](‹https://a.b/x%7Cy%5Cz›)"),
            ("‹a› and ‹b›", URL, "[a](‹https://a.b/c›) and [b](‹https://a.b/c›)"),
            ("‹docs›", "some text", "[docs](|)"),
            ("‹docs›", "https://a.b/c and more", "[docs](|)"),
            ("‹docs›", "C:\\docs", "[docs](|)"),
        ] {
            check(before, clip, after);
        }
    }

    #[test]
    fn a_selected_url_is_the_address() {
        check("see ‹https://a.b/c› now", "https://other.com", "see [|](https://a.b/c) now");
        check("see ‹<https://a.b/c>› now", "", "see [|](https://a.b/c) now");
        check("see https://a.‹b›/c now", "", "see [|](https://a.b/c) now");
        check("‹https://a.b/c\\_d›", "", "[|](https://a.b/c_d)");
        check("¦ ‹https://a.b/c\\¦d› ¦ b ¦\n¦ - ¦ - ¦", "", "¦ [|](https://a.b/c%7Cd) ¦ b ¦\n¦ - ¦ - ¦");
    }

    #[test]
    fn styles_code_and_images_stay_whole() {
        check("a **bo‹ld** b›", "", "a [**bold** b](|)");
        check("a **bo‹l›d** b", "", "a **bo[l](|)d** b");
        check("a `f(‹x›)[0]` b", "", "a [`f(x)[0]`](|) b");
        check("‹![alt](img.png)›", "", "[![alt](img.png)](|)");
        // A style that would not work next to a bracket.
        check("这是**‹重点›**内容", "", "这是[**重点**](|)内容");
        check("foo***‹bar›***baz", "", "foo[***bar***](|)baz");
        check("foo **‹bar›** baz", "", "foo **[bar](|)** baz");
    }

    #[test]
    fn what_would_break_the_link_is_escaped() {
        for (before, after) in [
            ("‹list[0] = a]› x", "[list\\[0\\] = a\\]](|) x"),
            ("‹list\\[0\\]› x", "[list\\[0\\]](|) x"),
            ("‹C:\\dir\\› x", "[C:\\dir\\\\](|) x"),
            ("C:\\‹dir› x", "C:\\\\[dir](|) x"),
            ("Hi!‹there›", "Hi\\![there](|)"),
            ("Hi\\!‹there›", "Hi\\![there](|)"),
            ("Hi!‹https://a.b/c›", "Hi\\![|](https://a.b/c)"),
            ("[a]‹b› x", "[a\\][b](|) x"),
            ("‹see https://a.b/c[x›", "[see https://a.b/c\\[x](|)"),
        ] {
            check(before, "", after);
        }
        check("‹a[› b", URL, "[a\\[](‹https://a.b/c›) b");
        check("‹a›!‹b›", URL, "[a](‹https://a.b/c›)\\![b](‹https://a.b/c›)");
        check("a |!| b", URL, "a [|](https://a.b/c)\\![|](https://a.b/c) b");
    }

    #[test]
    fn in_a_link_only_its_text_is_left() {
        for (before, after) in [
            ("the [do|cs](u) page", "the do|cs page"),
            ("the ‹[docs](u)› page", "the ‹docs› page"),
            ("the [docs](‹u›) page", "the docs| page"),
            ("[**a** ‹b›](u \"t\")", "**a** ‹b›"),
            ("[![a|lt](img.png)](u)", "![a|lt](img.png)"),
            ("[](|)", "|"),
            ("‹[docs](u)\n›next", "‹docs\n›next"),
            ("[a|](u) [|b](u)", "a| |b"),
            ("[‹a› ‹b›](u)", "‹a› ‹b›"),
        ] {
            check(before, URL, after);
        }
    }

    #[test]
    fn where_no_link_can_go_nothing_changes() {
        for text in [
            "```\nco|de\n```",
            "`co|de`",
            "<div>\n‹text›\n</div>",
            "---\nti‹tle›: x\n---\n",
            "---\nti|tle: x\n---\n",
            "‹one\n\ntwo›",
            "¦ ‹a ¦ b› ¦\n¦ - ¦ - ¦",
            "‹a [b](u) c›",
            "‹a [b](u)› c",
            "‹a <https://a.b>›",
            "‹a [b] c›\n\n[B]: u",
            "‹a [c][b]›\n\n[b]: u",
            "‹a[^1]›\n\n[^1]: note",
            "[a|](u) b|",
            "---\ntitle: '[a|](u)'\n---\n",
            "[x ‹https://a.b› y][r]\n\n[r]: u",
            "[r]‹b›\n\n[r]: u",
            "‹a [ r ] b›\n\n[r]: u",
            "‹a [r] b›\n\n> [ R ]: u",
            "![alt][r]‹b›\n\n[r]: u",
            "![r]‹b›\n\n[r]: u",
            "see https://a.b/c|",
            "(https://a.b/c).|",
            "a[^1]‹b›\n\n[^1]: note",
            "‹  ›",
            "![al|t](u)",
        ] {
            assert_eq!(linked(text, URL), None, "{text}");
        }
        let far = format!("‹a [b] c›\n\n{}[b]: u", "word word\n\n".repeat(20_000));
        assert_eq!(linked(&far, ""), None);
    }
}
