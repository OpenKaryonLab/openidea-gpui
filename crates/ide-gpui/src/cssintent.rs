//! Introduce ruleset in Show Context Actions (Alt+Enter) on declarations of a CSS, SCSS or Less rule: moves them to a
//! new rule with the same selector, where that changes nothing of what the browser computes.

use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

pub fn applies(language: &str) -> bool {
    matches!(language, "css" | "scss" | "less")
}

macro_rules! regex {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

regex!(VARIABLE_DECLARATION, r"^[$@][\w-]+\s*:");
regex!(DECLARATION, r"^[\w-]+(?:\+_?)?\s*:");
regex!(CALL, r"^[.#][\w-]+(?:\s*>?\s*[.#][\w-]+)*\s*(?:\(|;|\}|!|$)");
regex!(MIXIN_DEFINITION, r"^[.#][\w-]+\s*\(");
regex!(MERGE, r"^[\w-]+\+_?\s*:");
regex!(USED_VARIABLE, r"\$[\w\u{80}-\u{ffff}-]+|@\{?[\w-]+");
regex!(DECLARED_VARIABLE, r"(?:^|[\s;{])([$@][\w-]+)\s*:");
regex!(INTERPOLATED_PROPERTY, r"\$\{([\w-]+)\}");
regex!(PROPERTY_VARIABLE, r"\$([\w-]+)");
regex!(COMMENTS, r"(?s)/\*.*?\*/|//[^\n]*");
regex!(UNCLEAR_SELECTOR, r"&[\w-]|[#@]\{|:where\(|\bwhen\b");
regex!(SAME_SPECIFICITY, r":(?:is|not|has)\(");

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Declaration,
    Variable,
    Extend,
    /// A call of a Less mixin.
    Call,
    /// `@include`, `@media { … }` and the other at-rules.
    At,
    Rule,
    Comment,
}

/// A part of a rule with its `;` and the comment that ends its line.
#[derive(Clone, Debug)]
struct Item {
    range: Range<usize>,
    kind: Kind,
    /// Ends in a `//` comment, so a line break has to follow.
    open: bool,
    /// The braces of its block.
    block: Option<Block>,
}

#[derive(Clone, Debug)]
struct Block {
    /// Where the content starts and ends, without the braces.
    content: Range<usize>,
    items: Vec<Item>,
}

struct Parser<'t> {
    text: &'t str,
    line_comments: bool,
    at: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    /// Skips a comment, a string or a bracketed part that starts here; `None` when it has no end.
    fn skip_piece(&mut self) -> Option<bool> {
        let rest = self.rest();
        let len = match rest.as_bytes().first()? {
            b'/' if rest.starts_with("/*") => rest[2..].find("*/")? + 4,
            b'/' if self.line_comments && rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
            b'"' | b'\'' => {
                let end = crate::helm::string_end(rest.as_bytes(), 0);
                if end < 2 || rest.as_bytes()[end - 1] != rest.as_bytes()[0] {
                    return None;
                }
                end
            }
            // `url(//a.b/c;d)` holds no comment.
            b'u' if rest.starts_with("url(") && !rest[4..].trim_start().starts_with(['"', '\'']) => rest.find(')')? + 1,
            open @ (b'(' | b'[') => {
                let close = if *open == b'(' { ')' } else { ']' };
                self.at += 1;
                while !self.rest().starts_with(close) {
                    if self.rest().starts_with(';') && close == ']' {
                        return None;
                    }
                    if !self.skip_piece()? {
                        self.at += self.rest().chars().next()?.len_utf8();
                    }
                }
                1
            }
            b'#' | b'@' | b'$' if rest[1..].starts_with('{') => rest.find('}')? + 1,
            b'\\' => 1 + rest[1..].chars().next()?.len_utf8(),
            _ => return Some(false),
        };
        self.at += len;
        Some(true)
    }

    /// The items up to the `}` of the block, or to the end of the text at the `top`.
    fn items(&mut self, top: bool) -> Option<Vec<Item>> {
        let mut items: Vec<Item> = Vec::new();
        loop {
            let space = self.rest().len() - self.rest().trim_start().len();
            let same_line = !self.rest()[..space].contains('\n');
            self.at += space;
            let start = self.at;
            let rest = self.rest();
            if rest.is_empty() {
                return top.then_some(items);
            }
            if rest.starts_with('}') {
                return (!top).then_some(items);
            }
            let line_comment = self.line_comments && rest.starts_with("//");
            if rest.starts_with(';') {
                items.last_mut()?.range.end = start + 1;
                self.at += 1;
                continue;
            }
            if line_comment || rest.starts_with("/*") {
                self.skip_piece()?;
                match items.last_mut().filter(|_| same_line) {
                    Some(last) => {
                        last.range.end = self.at;
                        last.open = line_comment;
                    }
                    None => {
                        let range = start..self.at;
                        items.push(Item { range, kind: Kind::Comment, open: line_comment, block: None });
                    }
                }
                continue;
            }
            items.push(self.item(start)?);
        }
    }

    fn item(&mut self, start: usize) -> Option<Item> {
        let mut block = None;
        loop {
            let rest = self.rest();
            if rest.is_empty() || rest.starts_with(['}', ';']) {
                break;
            }
            if rest.starts_with('{') {
                self.at += 1;
                let from = self.at;
                let items = self.items(false)?;
                block = Some(Block { content: from..self.at, items });
                self.at += 1;
                break;
            }
            if !self.skip_piece()? {
                self.at += self.rest().chars().next()?.len_utf8();
            }
        }
        let end = start + self.text[start..self.at].trim_end().len();
        let own = &self.text[start..end];
        let head = block.as_ref().map_or(own, |b| &self.text[start..b.content.start - 1]);
        let kind = if VARIABLE_DECLARATION.is_match(own) {
            Kind::Variable
        } else if own.starts_with("@extend") || own.starts_with("&:extend") {
            Kind::Extend
        } else if own.starts_with('@') {
            Kind::At
        } else if block.is_some() && !head.trim_end().ends_with(':') {
            Kind::Rule
        } else if DECLARATION.is_match(own) {
            Kind::Declaration
        } else if CALL.is_match(own) {
            Kind::Call
        } else {
            return None;
        };
        if self.text[self.at..].starts_with(';') {
            self.at += 1;
            return Some(Item { range: start..self.at, kind, open: false, block });
        }
        self.at = end;
        Some(Item { range: start..end, kind, open: false, block })
    }
}

/// The rule whose own block holds `at`.
fn rule_at<'i>(text: &str, items: &'i [Item], at: &Range<usize>) -> Option<&'i Item> {
    let found = items
        .iter()
        .find(|item| item.block.as_ref().is_some_and(|b| b.content.start <= at.start && at.end <= b.content.end))?;
    // `font: { family: … }` is one declaration of the rule around it, and the steps of an animation are no rules.
    let own = &text[found.range.clone()];
    if matches!(found.kind, Kind::Declaration | Kind::Variable) || own.starts_with('@') && own.contains("keyframes") {
        return None;
    }
    let block = found.block.as_ref()?;
    let holds = block.items.iter().any(|i| {
        i.kind != Kind::Declaration
            && i.block.as_ref().is_some_and(|b| b.content.start <= at.start && at.end <= b.content.end)
    });
    if holds {
        return rule_at(text, &block.items, at);
    }
    (found.kind == Kind::Rule && !MIXIN_DEFINITION.is_match(own)).then_some(found)
}

/// Sass takes `_` and `-` for the same; Less writes `@{x}` in strings.
fn plain(name: &str) -> String {
    if name.starts_with('$') { name.replace('_', "-") } else { name.replace('{', "") }
}

/// What the code of some items gives to, and takes from, the rest of their rule.
#[derive(Default)]
struct Scope {
    declared: HashSet<String>,
    used: HashSet<String>,
    properties: HashSet<String>,
    properties_used: HashSet<String>,
    /// Calls of mixins, which read the variables of the rule and add their own and their properties to it.
    calls: bool,
    /// Whether a call may matter to the items: they use a variable or a property, or are rules that can be called.
    callable: bool,
    indirect: bool,
    /// Less joins the `transform+: …` of one rule.
    merges: bool,
}

fn scope(text: &str, items: &[&Item], less: bool) -> Scope {
    let mut s = Scope::default();
    for item in items {
        let own = &text[item.range.clone()];
        s.used.extend(USED_VARIABLE.find_iter(own).map(|m| plain(m.as_str())));
        s.declared.extend(DECLARED_VARIABLE.captures_iter(own).map(|c| plain(&c[1])));
        s.properties_used.extend(INTERPOLATED_PROPERTY.captures_iter(own).map(|c| c[1].to_owned()));
        if less {
            s.properties_used.extend(PROPERTY_VARIABLE.captures_iter(own).map(|c| c[1].to_owned()));
        }
        s.callable |= item.kind == Kind::Rule || own.contains(['$', '@']);
        s.indirect |= own.contains("@@") || own.contains("$@");
        s.merges |= MERGE.is_match(own);
        s.calls |= item.kind == Kind::Call || own.contains("@include");
        if item.kind == Kind::Declaration {
            let name = own.find(|c: char| !c.is_alphanumeric() && c != '-' && c != '_').unwrap_or(own.len());
            s.properties.insert(own[..name].to_owned());
        }
    }
    s
}

/// Whether `a` and `b` have to stay in one rule because of what `a` gives.
fn bound(a: &Scope, b: &Scope) -> bool {
    !a.declared.is_disjoint(&b.used)
        || !a.properties.is_disjoint(&b.properties_used)
        || !a.declared.is_empty() && b.indirect
        || a.calls && b.callable
        || a.merges && b.merges
}

/// Whether an item gives the rest of the rule more than can be seen: mixins, imports, a variable of the whole file.
fn is_opaque(text: &str, item: &Item) -> bool {
    let own = &text[item.range.clone()];
    ["@mixin", "@import", "!global"].iter().any(|w| own.contains(w))
        || item.kind == Kind::Rule && MIXIN_DEFINITION.is_match(own)
}

/// Whether each selector of a nested rule is more specific than the rule around it.
fn adds_specificity(text: &str, item: &Item) -> bool {
    let Some(block) = &item.block else { return false };
    if text[item.range.clone()].contains("@at-root") {
        return false;
    }
    let selector = COMMENTS.replace_all(&text[item.range.start..block.content.start - 1], "").into_owned();
    // `&-suffix` names another class, and `when` is a condition of Less.
    !UNCLEAR_SELECTOR.is_match(&selector)
        && selector.split(',').all(|part| {
            part.matches('&').count() > 1
                || SAME_SPECIFICITY
                    .replace_all(part, "")
                    .contains(|c: char| !c.is_whitespace() && !matches!(c, '&' | '*' | '>' | '+' | '~' | '(' | ')'))
        })
}

/// Whether the result may depend on which of the two comes first.
fn ordered(text: &str, a: &Item, b: &Item) -> bool {
    let still = |i: &Item| matches!(i.kind, Kind::Comment | Kind::Extend | Kind::Variable);
    let clear = |i: &Item| match i.kind {
        Kind::Declaration => true,
        Kind::Rule => adds_specificity(text, i),
        _ => false,
    };
    if still(a) || still(b) {
        return false;
    }
    if !clear(a) || !clear(b) {
        return true;
    }
    if a.kind != b.kind {
        return false;
    }
    if a.kind == Kind::Rule {
        return true;
    }
    let name = |i: &Item| text[i.range.clone()].split([':', '+']).next().unwrap_or_default().trim().to_owned();
    overlap(&name(a), &name(b))
}

/// The properties a shorthand sets whose names do not start with its own.
fn longhands(property: &str) -> Vec<String> {
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    const ENDS: [&str; 2] = ["start", "end"];
    const PARTS: [&str; 3] = ["width", "style", "color"];
    let list = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    if matches!(property, "margin" | "padding" | "scroll-margin" | "scroll-padding") {
        return SIDES.iter().map(|s| format!("{property}-{s}")).collect();
    }
    if let Some(of) = property.strip_suffix("-block").or(property.strip_suffix("-inline"))
        && matches!(of, "margin" | "padding" | "scroll-margin" | "scroll-padding" | "inset")
    {
        return ENDS.iter().map(|e| format!("{property}-{e}")).collect();
    }
    let border = |edges: &[String], parts: &[&str]| {
        edges.iter().flat_map(|e| parts.iter().map(move |p| format!("border-{e}-{p}"))).collect::<Vec<_>>()
    };
    let sides: Vec<String> = SIDES.iter().map(|s| (*s).to_owned()).collect();
    if let Some(rest) = property.strip_prefix("border-") {
        let (edge, part) = match rest.rsplit_once('-') {
            Some((edge, part)) if PARTS.contains(&part) => (edge, Some(part)),
            _ if PARTS.contains(&rest) => ("", Some(rest)),
            _ => (rest, None),
        };
        let edges: Vec<String> = match edge {
            "" => sides.clone(),
            "block" | "inline" => ENDS.iter().map(|e| format!("{edge}-{e}")).collect(),
            "top" | "right" | "bottom" | "left" | "block-start" | "block-end" | "inline-start" | "inline-end" => {
                vec![edge.to_owned()]
            }
            "radius" => return SIDES.iter().map(|s| format!("border-{s}-radius")).collect(),
            _ => return vec![property.to_owned()],
        };
        return match part {
            Some(part) => border(&edges, &[part]),
            None => border(&edges, &PARTS),
        };
    }
    match property {
        "border" => border(&sides, &PARTS),
        "inset" => sides,
        "font" => list(&["font", "line-height"]),
        "columns" => list(&["column-width", "column-count"]),
        "flex-flow" => list(&["flex-direction", "flex-wrap"]),
        "gap" | "grid-gap" => list(&["row-gap", "column-gap"]),
        "grid-row-gap" => list(&["row-gap"]),
        "grid-column-gap" => list(&["column-gap"]),
        "grid-area" => list(&["grid-row-start", "grid-row-end", "grid-column-start", "grid-column-end"]),
        "grid-row" => list(&["grid-row-start", "grid-row-end"]),
        "grid-column" => list(&["grid-column-start", "grid-column-end"]),
        "place-content" => list(&["align-content", "justify-content"]),
        "place-items" => list(&["align-items", "justify-items"]),
        "place-self" => list(&["align-self", "justify-self"]),
        "contain-intrinsic-size" => list(&["contain-intrinsic-width", "contain-intrinsic-height"]),
        "word-wrap" => list(&["overflow-wrap"]),
        "page-break-before" => list(&["break-before"]),
        "page-break-after" => list(&["break-after"]),
        "page-break-inside" => list(&["break-inside"]),
        _ => vec![property.to_owned()],
    }
}

/// `margin-left` and `margin-inline-start` may be the same side: what is left without the side, and whether the name
/// is a logical one.
fn sideless(longhand: &str) -> (String, bool) {
    let segments: Vec<&str> = longhand.split('-').collect();
    let logical = segments.iter().any(|s| matches!(*s, "block" | "inline"))
        || longhand.starts_with("border-start-")
        || longhand.starts_with("border-end-");
    if matches!(longhand, "top" | "right" | "bottom" | "left") {
        return ("inset".to_owned(), logical);
    }
    let size = ["min-", "max-", "contain-intrinsic-", ""].iter().find_map(|p| {
        let rest = longhand.strip_prefix(p)?;
        matches!(rest, "width" | "height" | "block-size" | "inline-size").then(|| format!("{p}size"))
    });
    if let Some(size) = size {
        return (size, logical);
    }
    if longhand.starts_with("border-") && longhand.ends_with("-radius") {
        return ("radius".to_owned(), logical);
    }
    let mut family = segments.clone();
    let side = |s: &str| matches!(s, "top" | "right" | "bottom" | "left" | "x" | "y" | "block" | "inline");
    if let Some(i) = family.iter().skip(1).position(|s| side(s)).map(|i| i + 1) {
        let edge = matches!(family.remove(i), "block" | "inline");
        if edge && family.get(i).is_some_and(|s| matches!(*s, "start" | "end")) {
            family.remove(i);
        }
    }
    (family.join("-"), logical)
}

/// Whether both properties may set the same thing, so that the later one of the two declarations wins.
fn overlap(a: &str, b: &str) -> bool {
    if a.starts_with("--") || b.starts_with("--") {
        return a == b;
    }
    let known = |name: &str| {
        let name = name.to_ascii_lowercase();
        let name = ["-webkit-", "-moz-", "-ms-", "-o-"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(&name);
        for of in ["margin", "padding", "border"] {
            let Some(rest) = name.strip_prefix(of).and_then(|r| r.strip_prefix('-')) else { continue };
            for (old, new) in [("start", "inline-start"), ("end", "inline-end")] {
                if let Some(rest) = rest.strip_prefix(old)
                    && !rest.starts_with("-start")
                    && !rest.starts_with("-end")
                {
                    return format!("{of}-{new}{rest}");
                }
            }
            for (old, new) in [("before", "block-start"), ("after", "block-end")] {
                if let Some(rest) = rest.strip_prefix(old) {
                    return format!("{of}-{new}{rest}");
                }
            }
        }
        // Older browsers don't have `text-wrap`, so they can't tell that `white-space` sets it.
        name.replacen("logical-width", "inline-size", 1).replacen("logical-height", "block-size", 1).replacen(
            "text-wrap",
            "white-space",
            1,
        )
    };
    let (a, b) = (known(a), known(b));
    let within = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('-'));
    if a == "all" || b == "all" || a == b {
        return true;
    }
    // `border-radius` is no part of `border`.
    let radius = |a: &str, b: &str| a == "border" && b.ends_with("-radius");
    if radius(&a, &b) || radius(&b, &a) {
        return false;
    }
    if within(&a, &b) || within(&b, &a) {
        return true;
    }
    let others = longhands(&b);
    longhands(&a).iter().any(|x| {
        others.iter().any(|y| {
            let (p, q) = (sideless(x), sideless(y));
            x == y || within(x, y) || within(y, x) || p.0 == q.0 && p.1 != q.1
        })
    })
}

type TextEdits = Vec<(Range<usize>, String)>;

/// The edits that move the declarations at `at` to a rule of their own, and the caret after them.
fn introduced(text: &str, at: Range<usize>, language: &str) -> Option<(TextEdits, usize)> {
    let selected = &text[at.clone()];
    let caret = at.is_empty();
    if !caret && selected.trim().is_empty() {
        return None;
    }
    let at = at.end - selected.trim_start().len()..at.start + selected.trim_end().len();
    let mut parser = Parser { text, line_comments: language != "css", at: 0 };
    let all = parser.items(true)?;
    let rule = rule_at(text, &all, &at)?;
    let block = rule.block.as_ref()?;
    let items = &block.items;
    let touched = |i: &Item| at.start < i.range.end && i.range.start < at.end;
    // With the caret between two declarations, the one after it.
    let (start, stop) = if caret {
        let found = items.iter().rposition(|i| i.range.start <= at.start && at.start <= i.range.end)?;
        (found, found)
    } else {
        (items.iter().position(touched)?, items.iter().rposition(touched)?)
    };
    let (before, moved, after) = (&items[..start], &items[start..=stop], &items[stop + 1..]);
    let rest: Vec<&Item> = before.iter().chain(after).collect();
    if !moved.iter().any(|i| i.kind == Kind::Declaration)
        || rest.iter().all(|i| i.kind == Kind::Comment)
        || items.iter().any(|i| is_opaque(text, i))
    {
        return None;
    }
    let less = language == "less";
    let (here, there) = (scope(text, &moved.iter().collect::<Vec<_>>(), less), scope(text, &rest, less));
    if bound(&here, &there) || bound(&there, &here) {
        return None;
    }
    // The new rule follows this one, or precedes it when a declaration that stays has to win.
    let clash = |stay: &[Item]| stay.iter().any(|a| moved.iter().any(|b| ordered(text, a, b)));
    let follows = !clash(after);
    if !follows && clash(before) {
        return None;
    }

    let line = text[..rule.range.start].rfind('\n').map_or(0, |i| i + 1);
    let margin = &text[line..rule.range.start];
    let indent = &margin[..margin.len() - margin.trim_start().len()];
    let (first, last) = (moved.first()?, moved.last()?);
    let cut = before.last().map_or(block.content.start, |i| i.range.end)
        ..after.first().map_or(block.content.end, |i| i.range.start);
    let (gap_before, gap_after) = (&text[cut.start..first.range.start], &text[last.range.end..cut.end]);
    let close = |item: &Item, space: &str| {
        if item.open && !space.contains('\n') { format!("\n{indent}") } else { space.to_owned() }
    };
    let gap = match (before.last(), after.is_empty()) {
        (None, _) => gap_before.to_owned(),
        (Some(item), true) => close(item, gap_after),
        _ if gap_after.matches('\n').count() > gap_before.matches('\n').count() => gap_after.to_owned(),
        _ => gap_before.to_owned(),
    };
    let lead = &gap_before[gap_before.rfind('\n').unwrap_or(0)..];
    let tail = close(last, &text[items.last()?.range.end..block.content.end]);
    let opening = &text[rule.range.start..block.content.start];
    let head = opening[..opening.len() - 1].trim_end().len();
    let new = format!("{opening}{lead}{}{tail}}}", &text[first.range.start..last.range.end]);
    let breaks = if text[block.content.clone()].contains('\n') { "\n\n" } else { "\n" };
    let separator = format!("{breaks}{indent}");
    let end = block.content.end + 1;
    if follows {
        let caret = end - cut.len() + gap.len() + separator.len() + head;
        Some((vec![(cut, gap), (end..end, format!("{separator}{new}"))], caret))
    } else {
        let start = rule.range.start;
        Some((vec![(start..start, format!("{new}{separator}")), (cut, gap)], start + head))
    }
}

pub struct Intentions {
    pub language: String,
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "css-intentions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        if text.len() > 1 << 20 {
            return Task::ready(Ok(Vec::new()));
        }
        let title = crate::locale::text("Introduce ruleset").to_string();
        let language = self.language.clone();
        cx.background_spawn(async move {
            let Some((edits, caret)) = introduced(&text, range, &language) else { return Ok(Vec::new()) };
            let edits = edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
            let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
            Ok(vec![lsp_types::CodeAction {
                title,
                kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                data: serde_json::to_value(carried).ok(),
                ..Default::default()
            }])
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// What the action makes of `text` with the caret at `|` or `«…»` selected, `|` at the caret after it.
    fn run(marked: &str, language: &str) -> Option<String> {
        let mut text = String::new();
        let mut marks = Vec::new();
        for c in marked.chars() {
            if matches!(c, '|' | '«' | '»') { marks.push(text.len()) } else { text.push(c) }
        }
        let (edits, caret) = introduced(&text, marks[0]..*marks.last().unwrap(), language)?;
        let mut out = crate::actions::splice(&text, &edits);
        out.insert(caret, '|');
        Some(out)
    }

    fn becomes(marked: &str, language: &str, expected: &str) {
        assert_eq!(run(marked, language).as_deref(), Some(expected), "{marked}");
    }

    #[test]
    fn the_declaration_at_the_caret_gets_a_rule_after_this_one() {
        let text = "a,\nb > c {\n  color: red;\n  top: |0;\n  left: 0;\n}\n\nd {\n}\n";
        becomes(text, "css", "a,\nb > c {\n  color: red;\n  left: 0;\n}\n\na,\nb > c| {\n  top: 0;\n}\n\nd {\n}\n");
        for caret in ["|top: 0;", "top: 0|;", "top: 0;|"] {
            let out = run(&text.replace("top: |0;", caret), "css").unwrap();
            assert!(out.contains("b > c| {\n  top: 0;\n}"), "{caret}: {out}");
        }
    }

    #[test]
    fn everything_the_selection_touches_moves_in_the_layout_of_the_rule() {
        becomes(
            "a {\n  color: red;\n«  /* where */\n  top: 0; /* why */\n  left: 0;\n»  width: 0;\n}",
            "css",
            "a {\n  color: red;\n  width: 0;\n}\n\na| {\n  /* where */\n  top: 0; /* why */\n  left: 0;\n}",
        );
        becomes(
            "a {\n  color: red;\n  t«op: 0;\n  &:hover {\n    color: blue;\n  }»\n}",
            "scss",
            "a {\n  color: red;\n}\n\na| {\n  top: 0;\n  &:hover {\n    color: blue;\n  }\n}",
        );
        becomes("a { color: red; |top: 0 }", "css", "a { color: red; }\na| { top: 0 }");
        becomes("a {\n  |color: red;\n\n  top: 0;\n}", "css", "a {\n  top: 0;\n}\n\na| {\n  color: red;\n}");
        becomes("a\n{\n\tcolor: red;\n\ttop: |0\n}", "css", "a\n{\n\tcolor: red;\n}\n\na|\n{\n\ttop: 0\n}");
        becomes(
            "@media print {\n  a {\n    color: red;\n    top: |0;\n  }\n}",
            "css",
            "@media print {\n  a {\n    color: red;\n  }\n\n  a| {\n    top: 0;\n  }\n}",
        );
        becomes("a { |top: 0; // c\n  left: 0; }", "scss", "a { left: 0; }\n\na| { top: 0; // c\n}");
        becomes(
            "a { color: red; font: { size: |1px; weight: bold } }",
            "scss",
            "a { color: red; }\na| { font: { size: 1px; weight: bold } }",
        );
        becomes(
            ".a {\n  &:hover {\n    color: red;\n    top: |0;\n  }\n}",
            "scss",
            ".a {\n  &:hover {\n    color: red;\n  }\n\n  &:hover| {\n    top: 0;\n  }\n}",
        );
    }

    #[test]
    fn the_new_rule_comes_first_when_what_stays_has_to_win() {
        becomes(
            "a {\n  |margin: 0;\n  margin-top: 1px;\n}",
            "css",
            "a| {\n  margin: 0;\n}\n\na {\n  margin-top: 1px;\n}",
        );
        becomes("a { |color: red; @include m; }", "scss", "a| { color: red; }\na { @include m; }");
        becomes(
            "a { |color: red; & when (@m = dark) { color: blue } }",
            "less",
            "a| { color: red; }\na { & when (@m = dark) { color: blue } }",
        );
        for nested in ["&, b", "& /* c */", "> *", "& * + *", ":where(b)", "&:is(*)", "&--b"] {
            let out = run(&format!(".a {{ |color: red; {nested} {{ color: blue }} }}"), "scss").unwrap();
            assert!(out.starts_with(".a| { color: red; }\n"), "{out}");
        }
        for nested in ["&:hover", "b", "> .b", "& + &", ".b &", "&.b, #c"] {
            let out = run(&format!(".a {{ |color: red; {nested} {{ color: blue }} }}"), "css").unwrap();
            assert!(out.ends_with("\n.a| { color: red; }"), "{out}");
        }
    }

    #[test]
    fn nothing_is_offered_where_the_result_would_change() {
        for (text, language) in [
            ("a { margin: 0; |margin-top: 1px; margin: 2px }", "css"),
            ("a { @include m; |color: red; @include n; }", "scss"),
            ("a { $x: 1px; |top: $x; left: 0 }", "scss"),
            ("a { |$x: 1px; top: #{$x}; left: 0 }", "scss"),
            ("a { @x: 1px; |top: @x; left: 0 }", "less"),
            ("a { $my-var: 1px; |top: $my_var; left: 0 }", "scss"),
            ("a { |$x: 2px !global; @include m; top: 0 }", "scss"),
            ("a { @x: 1px; |content: \"@{x}\"; left: 0 }", "less"),
            ("a { @mixin m { top: 0 } left: 0; «@include m; right: 0;» }", "scss"),
            ("a { .m() { top: 0 } left: 0; «.m(); right: 0;» }", "less"),
            ("a { .m(); |width: @w; }", "less"),
            ("a { color: red; |background-color: $color; }", "less"),
            ("a { transform+_: scale(2); |transform+_: rotate(1deg); }", "less"),
            ("a { @c: red; |color: @@n; top: 0 }", "less"),
            ("a { |top: $x; &:hover { $x: 2px; left: $x } }", "scss"),
        ] {
            assert_eq!(run(text, language), None, "{text}");
        }
        becomes("a { .m(); |width: 0; }", "less", "a { .m(); }\na| { width: 0; }");
        becomes("a { «$x: 1px; top: $x;» left: 0 }", "scss", "a { left: 0 }\na| { $x: 1px; top: $x; }");
        becomes(
            "a { color: red; |background-color: $color; }",
            "scss",
            "a { color: red; }\na| { background-color: $color; }",
        );
    }

    #[test]
    fn nothing_is_offered_when_there_is_nothing_to_split() {
        for text in [
            "a { top: |0; }",
            "a { /* c */ top: |0; }",
            "a { «top: 0; left: 0;» }",
            "a| { top: 0; left: 0; }",
            "a { top: 0; /* c */\n /* d| */ left: 0; }",
            "a { top: 0; « » left: 0; }",
            "«a { top: 0; left: 0; }»",
            "a { top: 0; «left: 0; } b { top: 0;» left: 0; }",
            "@font-face { font-family: a; src: |url(a); }",
            "@keyframes k { 0% { top: 0; left: |0; } }",
            "a { top: 0; left: |0;",
            "a { *zoom: 1; left: |0; }",
        ] {
            assert_eq!(run(text, "css"), None, "{text}");
        }
        assert_eq!(run("a { &:hover { top: 0 } @media print { top: |0; left: 0 } }", "scss"), None);
        assert_eq!(run("a { «&:hover { top: 0 }» left: 0 }", "scss"), None);
        assert_eq!(run(".m(@i) when (@i > 0) { .m(@i - 1); top: |0; left: 0 }", "less"), None);
    }

    #[test]
    fn properties_that_set_the_same_thing_overlap() {
        for (a, b) in [
            ("margin", "margin-top"),
            ("border-top", "border-color"),
            ("font", "line-height"),
            ("margin-left", "margin-inline-start"),
            ("left", "inset-inline"),
            ("width", "inline-size"),
            ("border-top-color", "border-block-color"),
            ("border-top-left-radius", "border-start-start-radius"),
            ("-webkit-transition", "transition"),
            ("-webkit-padding-start", "padding-left"),
            ("-moz-margin-end", "margin-inline"),
            ("-webkit-margin-before", "margin-top"),
            ("-webkit-logical-width", "width"),
            ("white-space", "text-wrap"),
            ("-x-unknown", "-x-unknown"),
            ("COLOR", "color"),
            ("all", "color"),
            ("--a", "--a"),
        ] {
            assert!(overlap(a, b) && overlap(b, a), "{a} {b}");
        }
        for (a, b) in [
            ("margin-top", "margin-bottom"),
            ("border-top", "border-bottom"),
            ("border-width", "border-color"),
            ("border-color", "border-radius"),
            ("width", "height"),
            ("width", "min-inline-size"),
            ("font-size", "font-weight"),
            ("--a", "--A"),
            ("all", "--a"),
        ] {
            assert!(!overlap(a, b) && !overlap(b, a), "{a} {b}");
        }
    }
}
