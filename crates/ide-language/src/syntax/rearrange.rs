//! Rearrange Code: class members in arrangement order, each group in its original order.
//!
//! Python: within each class, `__new__` / `__init__` / `__post_init__`, other dunder methods,
//! public, `_protected`, then `__private` methods. The docstring and class attributes before the
//! first method stay put; a method moves with its decorators and the comment lines directly above
//! it; definitions sharing a name (property accessors, `@overload` stubs) move together. A class is
//! left alone when moving could change it: other statements or standalone comments among its
//! methods, or a decorator, default or annotation naming another method.
//!
//! TypeScript and JavaScript: the constructor, then static methods, then instance methods, each
//! public, protected, then private (`private` or `#name`). Fields and static blocks before the
//! first method stay put, since their initializers run in order. A method moves with its
//! decorators and the comments directly above it; overload signatures and a getter/setter pair
//! move together. A class is left alone when a field, static block or index signature sits among
//! its methods, a method name is computed (evaluated in order), the move would swap two decorated
//! methods (decorators run in source order), a region or tool marker (`// #region`,
//! `// prettier-ignore`, `/* eslint-disable */`) sits among the members, a method's last line holds
//! more than one comment or anything else, or the result no longer parses to the same tree.

use crate::{LanguageId, Syntax};
use ide_core::LineMove;
use std::ops::Range;
use tree_sitter::Node;

impl Syntax {
    /// `text` with its class members rearranged; `None` when nothing moves, the text has syntax
    /// errors, or the language has no arrangement.
    pub fn rearranged(&self, lang: &LanguageId, text: &str) -> Option<String> {
        self.rearranged_with_moves(lang, text).map(|(text, _)| text)
    }

    /// [`Self::rearranged`] and the runs of whole lines it moved, for carets inside them.
    pub fn rearranged_with_moves(&self, lang: &LanguageId, text: &str) -> Option<(String, Vec<LineMove>)> {
        self.analyze(lang, text, |g, tree, text| match g.spec.name {
            "python" => rearranged_classes(tree.root_node(), text, Arrangement::Python),
            // A field without `;` can swallow the method that becomes first (`x = 1` then `*gen() {}`):
            // the result must parse again to a tree of the same size.
            "typescript" | "tsx" | "javascript" => rearranged_classes(tree.root_node(), text, Arrangement::Script)
                .filter(|(out, _)| {
                    super::parse(&g.language, out, None).is_some_and(|t| {
                        !t.root_node().has_error()
                            && t.root_node().descendant_count() == tree.root_node().descendant_count()
                    })
                }),
            _ => None,
        })
    }
}

/// One class whose methods move: their line ranges, the blank lines between them (which stay in
/// place), and the order to write the methods in.
struct Change {
    region: Range<usize>,
    methods: Vec<Range<usize>>,
    gaps: Vec<Range<usize>>,
    order: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arrangement {
    Python,
    /// TypeScript, TSX and JavaScript.
    Script,
}

/// Every class of the parsed `text` rearranged in one pass: a moved method carries the classes
/// rearranged inside it.
fn rearranged_classes(root: Node, text: &str, arrangement: Arrangement) -> Option<(String, Vec<LineMove>)> {
    if root.has_error() {
        return None;
    }
    let mut changes = Vec::new();
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        // An empty block (`if x:` with nothing under it) is an error the parser lets through.
        if arrangement == Arrangement::Python && node.kind() == "block" && node.named_child_count() == 0 {
            return None;
        }
        let change = match (arrangement, node.kind()) {
            (Arrangement::Python, "class_definition") => class_change(node, text),
            (Arrangement::Script, "class_body") => script_class_change(node, text),
            _ => None,
        };
        changes.extend(change);
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    if changes.is_empty() {
        return None;
    }
    changes.sort_by_key(|c| c.region.start);
    let mut out = String::with_capacity(text.len());
    let mut moves = Moves {
        line_starts: std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect(),
        len: text.len(),
        ends_open: !text.ends_with('\n'),
        out_at: 0,
        out_line: 0,
        moves: Vec::new(),
    };
    emit(text, &changes, 0..text.len(), &mut out, &mut moves);
    (out != text).then_some((out, moves.moves))
}

/// The line runs written so far, in output order.
struct Moves {
    line_starts: Vec<usize>,
    len: usize,
    ends_open: bool,
    /// The output offset and line the last move was counted at.
    out_at: usize,
    out_line: u32,
    moves: Vec<LineMove>,
}

impl Moves {
    fn line_of(&self, offset: usize) -> u32 {
        (self.line_starts.partition_point(|&s| s <= offset) - 1) as u32
    }

    /// `old` (whole lines of the original) is about to be written at the end of `out`.
    fn push(&mut self, old: &Range<usize>, out: &str) {
        self.out_line += out[self.out_at..].matches('\n').count() as u32;
        self.out_at = out.len();
        let end = self.line_of(old.end) + u32::from(old.end == self.len && self.ends_open);
        self.moves.push(LineMove { from: self.line_of(old.start), end, to: self.out_line });
    }
}

/// `text[range]` with the changes inside it applied.
fn emit(text: &str, changes: &[Change], range: Range<usize>, out: &mut String, moves: &mut Moves) {
    let mut pos = range.start;
    let first = changes.partition_point(|c| c.region.start < range.start);
    for change in &changes[first..] {
        if change.region.start >= range.end {
            break;
        }
        // Inside a change already written, or the change `range` is a method of.
        if change.region.start < pos || change.region.end > range.end {
            continue;
        }
        out.push_str(&text[pos..change.region.start]);
        for (position, &method) in change.order.iter().enumerate() {
            moves.push(&change.methods[method], out);
            emit(text, changes, change.methods[method].clone(), out, moves);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if let Some(gap) = change.gaps.get(position) {
                out.push_str(&text[gap.clone()]);
            }
        }
        if !text[..change.region.end].ends_with('\n') {
            out.pop();
        }
        pos = change.region.end;
    }
    out.push_str(&text[pos..range.end]);
}

fn method_name<'a>(member: Node, text: &'a str) -> Option<&'a str> {
    function_of(member)?.child_by_field_name("name").map(|n| &text[n.byte_range()])
}

fn function_of(member: Node) -> Option<Node> {
    match member.kind() {
        "function_definition" => Some(member),
        "decorated_definition" => {
            member.child_by_field_name("definition").filter(|d| d.kind() == "function_definition")
        }
        _ => None,
    }
}

/// Arrangement group of a method name.
fn group(name: &str) -> u8 {
    match name {
        "__new__" | "__init__" | "__post_init__" => 0,
        _ if name.starts_with("__") && name.ends_with("__") => 1,
        _ if name.starts_with("__") => 4,
        _ if name.starts_with('_') => 3,
        _ => 2,
    }
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |i| i + 1)
}

/// Just past the end of the line holding `offset` (a char boundary).
fn line_end(text: &str, offset: usize) -> usize {
    text[offset..].find('\n').map_or(text.len(), |i| offset + i + 1)
}

/// Whether `node` is the first thing on its line.
fn starts_line(node: Node, text: &str) -> bool {
    let before = text[..node.start_byte()].trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
    before.is_empty() || before.ends_with('\n')
}

/// Whether the comments `above` sit on the lines right above `node`, at its column.
fn directly_above(above: &[Node], node: Node, text: &str) -> bool {
    let mut next = node;
    above.iter().rev().all(|comment| {
        let fits = comment.start_position().column == node.start_position().column
            && comment.end_position().row + 1 == next.start_position().row
            && starts_line(*comment, text);
        next = *comment;
        fits
    })
}

/// A comment that marks a position rather than describing a method (`# region`, `# fmt: off`).
fn is_marker(comment: Node, text: &str) -> bool {
    let body = text[comment.byte_range()].trim_start_matches('#').trim_start();
    ["region", "endregion", "fmt:", "yapf:", "isort:", "<editor-fold", "</editor-fold"]
        .iter()
        .any(|m| body.starts_with(m))
}

/// A script comment that marks a position or a tool-controlled range (`//#region`,
/// `// prettier-ignore`, `/* eslint-disable */`, `/* c8 ignore start */`); the one-line forms
/// (`eslint-disable-next-line`) are not.
fn is_script_marker(comment: &str) -> bool {
    let body = comment.trim_start_matches(['/', '*']).trim_start();
    let body = body.strip_prefix('#').unwrap_or(body);
    let ranged = ["eslint-disable", "oxlint-disable", "tslint:disable"].iter().any(|m| {
        body.strip_prefix(m).is_some_and(|rest| !rest.starts_with("-next-line") && !rest.starts_with("-line"))
    });
    ranged
        || [
            "region",
            "endregion",
            "<editor-fold",
            "</editor-fold",
            "prettier-ignore",
            "@formatter:o",
            "eslint-enable",
            "oxlint-enable",
            "tslint:enable",
            "c8 ignore start",
            "c8 ignore stop",
            "v8 ignore start",
            "v8 ignore stop",
            "biome-ignore-start",
            "biome-ignore-end",
        ]
        .iter()
        .any(|m| body.starts_with(m))
}

/// Pre-order walk of `root`'s subtree, stopping early when `visit` returns true.
fn any_in(root: Node, mut visit: impl FnMut(Node) -> bool) -> bool {
    let mut cursor = root.walk();
    loop {
        if visit(cursor.node()) {
            return true;
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() || cursor.node() == root {
                return false;
            }
        }
    }
}

/// Whether a method's decorators, parameter defaults or annotations name one of `others`: they
/// run when the class body does, so they must stay below what they name.
fn header_names_any(member: Node, text: &str, others: &[&str]) -> bool {
    let mut roots = Vec::new();
    let mut cursor = member.walk();
    roots.extend(member.named_children(&mut cursor).filter(|c| c.kind() == "decorator"));
    if let Some(function) = function_of(member) {
        roots.extend(function.child_by_field_name("return_type"));
        if let Some(params) = function.child_by_field_name("parameters") {
            let mut cursor = params.walk();
            for param in params.named_children(&mut cursor) {
                roots.extend(param.child_by_field_name("type"));
                roots.extend(param.child_by_field_name("value"));
            }
        }
    }
    roots
        .into_iter()
        .any(|root| any_in(root, |node| node.kind() == "identifier" && others.contains(&&text[node.byte_range()])))
}

/// The methods of `class` in arrangement order; `None` when they already are or moving them could
/// change the class.
fn class_change(class: Node, text: &str) -> Option<Change> {
    let body = class.child_by_field_name("body")?;
    let mut cursor = body.walk();
    let members: Vec<Node> = body.named_children(&mut cursor).collect();
    let first = members.iter().position(|m| method_name(*m, text).is_some())?;
    if members.iter().any(|m| m.kind() == "comment" && is_marker(*m, text)) {
        return None;
    }
    // The comments directly above the first method move with it.
    let mut lead = first;
    while lead > 0
        && members[lead - 1].kind() == "comment"
        && directly_above(&members[lead - 1..first], members[first], text)
    {
        lead -= 1;
    }
    // Compare identifier spellings directly. Python's NFKC-equivalent spellings can differ here.
    let mut methods = Vec::new();
    let mut comments: Vec<Node> = members[lead..first].to_vec();
    for member in &members[first..] {
        if member.kind() == "comment" {
            comments.push(*member);
            continue;
        }
        let name = method_name(*member, text)?;
        let column = member.start_position().column;
        // Methods at different columns: indentation Python would reject.
        if column != members[first].start_position().column {
            return None;
        }
        // A dedented comment the parser put inside the method belongs to the class.
        let class_comment = any_in(*member, |n| n.kind() == "comment" && n.start_position().column <= column);
        if !starts_line(*member, text) || !directly_above(&comments, *member, text) || class_comment {
            return None;
        }
        let start = comments.first().map_or(member.start_byte(), |c| c.start_byte());
        methods.push((*member, name, line_start(text, start)));
        comments.clear();
    }
    // A comment after the last method belongs to no method.
    if !comments.is_empty() {
        return None;
    }
    for (member, name, _) in &methods {
        let others: Vec<&str> = methods.iter().map(|m| m.1).filter(|n| n != name).collect();
        if header_names_any(*member, text, &others) {
            return None;
        }
    }
    // Same-named definitions form one unit, placed by its first definition.
    let mut units: Vec<(u8, &str, Vec<usize>)> = Vec::new();
    for (i, (_, name, _)) in methods.iter().enumerate() {
        let name = *name;
        match units.iter_mut().find(|u| u.1 == name) {
            Some(unit) => unit.2.push(i),
            None => units.push((group(name), name, vec![i])),
        }
    }
    units.sort_by_key(|u| u.0);
    let order: Vec<usize> = units.into_iter().flat_map(|u| u.2).collect();
    if order.iter().enumerate().all(|(i, &m)| i == m) {
        return None;
    }
    let methods: Vec<Range<usize>> =
        methods.iter().map(|(member, _, start)| *start..line_end(text, member.end_byte())).collect();
    let mut gaps = Vec::new();
    for pair in methods.windows(2) {
        // Only blank lines between methods; anything else stays where it is, with the class.
        if pair[0].end > pair[1].start || !text[pair[0].end..pair[1].start].trim().is_empty() {
            return None;
        }
        gaps.push(pair[0].end..pair[1].start);
    }
    Some(Change { region: methods[0].start..methods.last()?.end, methods, gaps, order })
}

/// A TypeScript / JavaScript class member that moves: a method, an overload signature or an
/// abstract method.
fn is_script_method(member: Node) -> bool {
    matches!(member.kind(), "method_definition" | "method_signature" | "abstract_method_signature")
}

/// Arrangement group of a TypeScript / JavaScript method, and its name; `None` for a computed name.
fn script_group<'a>(member: Node, text: &'a str) -> Option<(u8, bool, &'a str)> {
    let name = member.child_by_field_name("name")?;
    if !matches!(name.kind(), "property_identifier" | "private_property_identifier" | "string" | "number") {
        return None;
    }
    let private = name.kind() == "private_property_identifier";
    let name = text[name.byte_range()].trim_matches(['"', '\'']);
    let mut cursor = member.walk();
    let mut is_static = false;
    let mut visibility = 0;
    for child in member.children(&mut cursor) {
        match child.kind() {
            "static" => is_static = true,
            "accessibility_modifier" => {
                visibility = match &text[child.byte_range()] {
                    "protected" => 1,
                    "private" => 2,
                    _ => 0,
                }
            }
            _ => {}
        }
    }
    if private {
        visibility = 2;
    }
    let group = match (name, is_static) {
        ("constructor", false) => 0,
        (_, true) => 1 + visibility,
        (_, false) => 4 + visibility,
    };
    Some((group, is_static, name))
}

/// Whether the comments and decorators `attached` lead into `member`: each on the line right above
/// the next (a decorator may share its line), the first one starting its line.
fn leads_into(attached: &[Node], member: Node, text: &str) -> bool {
    let mut next = member;
    for prev in attached.iter().rev() {
        let same_line = prev.kind() == "decorator" && prev.end_position().row == next.start_position().row;
        if !same_line && prev.end_position().row + 1 != next.start_position().row {
            return false;
        }
        next = *prev;
    }
    starts_line(next, text)
}

/// Where `node` ends without the trailing comments the grammar folds into it.
fn code_end(node: Node) -> usize {
    let mut cursor = node.walk();
    match node.children(&mut cursor).filter(|n| n.kind() != "comment").last() {
        Some(last) => code_end(last),
        None => node.end_byte(),
    }
}

fn blanks(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_whitespace() && c != '\n')
}

/// What follows the member ending at `end` on its line: `Some(None)` for nothing but an optional `;`,
/// `Some(Some(comment))` for one comment after it, `None` for anything else. Walks only over what it accepts.
fn line_tail(text: &str, end: usize) -> Option<Option<&str>> {
    let rest = blanks(&text[end..]);
    let rest = blanks(rest.strip_prefix(';').unwrap_or(rest));
    if rest.is_empty() || rest.starts_with(['\n', '\r']) {
        return Some(None);
    }
    if rest.starts_with("//") {
        return Some(Some(&rest[..rest.find('\n').unwrap_or(rest.len())]));
    }
    let comment = rest.strip_prefix("/*").and_then(|c| c.find("*/")).map(|i| &rest[..i + 4])?;
    let after = blanks(&rest[comment.len()..]);
    (!comment.contains('\n') && (after.is_empty() || after.starts_with(['\n', '\r']))).then_some(Some(comment))
}

/// The methods of a TypeScript / JavaScript class body in arrangement order; `None` when they
/// already are or moving them could change the class.
fn script_class_change(body: Node, text: &str) -> Option<Change> {
    let mut cursor = body.walk();
    let members: Vec<Node> = body.named_children(&mut cursor).collect();
    let first = members.iter().position(|m| is_script_method(*m))?;
    if members.iter().any(|m| m.kind() == "comment" && is_script_marker(&text[m.byte_range()])) {
        return None;
    }
    // `get`, `set` or `static` left bare by a missing `;` would join the method that becomes first.
    if let Some(field) = members[..first].iter().rev().find(|m| !matches!(m.kind(), "comment" | "decorator"))
        && matches!(field.kind(), "public_field_definition" | "field_definition")
        && let Some(name) = field.child_by_field_name("name").or_else(|| field.child_by_field_name("property"))
        && name.end_byte() == code_end(*field)
        && !text[name.end_byte()..].trim_start().starts_with(';')
        && matches!(&text[name.byte_range()], "get" | "set" | "static" | "async" | "accessor")
    {
        return None;
    }
    let attachable = |m: &Node| matches!(m.kind(), "comment" | "decorator");
    // Members sharing a line (minified code) end here, before anything costs more.
    let shares_line = first > 0
        && attachable(&members[first - 1])
        && members[first - 1].end_position().row == members[first].start_position().row;
    if !shares_line && !starts_line(members[first], text) {
        return None;
    }
    let mut lead = first;
    while lead > 0 && attachable(&members[lead - 1]) && leads_into(&members[lead - 1..first], members[first], text) {
        lead -= 1;
    }
    // (member, group, static, name, first line, decorated)
    let column = members[lead].start_position().column;
    let mut methods = Vec::new();
    let mut attached: Vec<Node> = members[lead..first].to_vec();
    let mut previous_row = None;
    for member in &members[first..] {
        // A comment after a member on its last line is part of that member's lines.
        if member.kind() == "comment" && previous_row == Some(member.start_position().row) {
            continue;
        }
        if attachable(member) {
            attached.push(*member);
            continue;
        }
        previous_row = Some(member.end_position().row);
        // A field, static block or index signature among the methods stays where it is: leave the class.
        if !is_script_method(*member) {
            return None;
        }
        let (group, is_static, name) = script_group(*member, text)?;
        match line_tail(text, code_end(*member))? {
            Some(comment) if is_script_marker(comment) => return None,
            _ => {}
        }
        let head = attached.first().copied().unwrap_or(*member);
        if head.start_position().column != column || !leads_into(&attached, *member, text) {
            return None;
        }
        let mut cursor = member.walk();
        let decorated = (group != 0 || is_static)
            && (attached.iter().any(|n| n.kind() == "decorator")
                || member.children(&mut cursor).any(|c| c.kind() == "decorator")
                || member
                    .child_by_field_name("parameters")
                    .is_some_and(|params| any_in(params, |n| n.kind() == "decorator")));
        methods.push((*member, group, is_static, name, head, decorated));
        attached.clear();
    }
    if !attached.is_empty() {
        return None;
    }
    // Adjacent overloads and accessor pairs are one block, spacing inside it kept.
    let mut blocks: Vec<(u8, bool, &str, Range<usize>, bool)> = Vec::new();
    for (member, group, is_static, name, head, decorated) in &methods {
        let range = line_start(text, head.start_byte())..line_end(text, member.end_byte());
        match blocks.last_mut() {
            Some(last) if last.1 == *is_static && last.2 == *name => {
                last.3.end = range.end;
                last.4 |= decorated;
            }
            _ => blocks.push((*group, *is_static, name, range, *decorated)),
        }
    }
    // Same-named blocks elsewhere join the first one.
    let mut units: Vec<(u8, bool, &str, Vec<usize>)> = Vec::new();
    for (i, (group, is_static, name, ..)) in blocks.iter().enumerate() {
        match units.iter_mut().find(|u| u.1 == *is_static && u.2 == *name) {
            Some(unit) => unit.3.push(i),
            None => units.push((*group, *is_static, name, vec![i])),
        }
    }
    units.sort_by_key(|u| u.0);
    let order: Vec<usize> = units.into_iter().flat_map(|u| u.3).collect();
    if order.iter().enumerate().all(|(i, &m)| i == m) {
        return None;
    }
    // Decorators run in source order while the class is defined: decorated methods keep their relative order.
    let decorated: Vec<usize> = order.iter().copied().filter(|&i| blocks[i].4).collect();
    if decorated.windows(2).any(|w| w[0] > w[1]) {
        return None;
    }
    let ranges: Vec<Range<usize>> = blocks.into_iter().map(|b| b.3).collect();
    // A method moved to the top would continue a field left open above it when it starts with an
    // operator: `x = 1` then `*gen() {}` reads as `1 * gen()`.
    let children: Vec<Node> = body.children(&mut body.walk()).filter(|n| n.kind() != "comment").collect();
    let top = children.iter().find(|n| n.start_byte() >= ranges[order[0]].start);
    let above = children.iter().rev().find(|n| n.end_byte() <= ranges[0].start);
    if order[0] != 0
        && top.is_some_and(|n| n.child(0).is_some_and(|c| matches!(&text[c.byte_range()], "*" | "in" | "instanceof")))
        && !above.is_some_and(|n| n.kind() == "class_static_block" || text[n.byte_range()].ends_with(['{', ';']))
    {
        return None;
    }
    // Whole lines move: what shares the last method's last line (the closing brace, a comment
    // running on below it) stays at the end, so the last method must too.
    let end = ranges.last()?.end;
    if order.last() != Some(&(ranges.len() - 1))
        && (end >= body.end_byte()
            || body.children(&mut body.walk()).any(|n| n.start_byte() < end && n.end_byte() > end))
    {
        return None;
    }
    let mut gaps = Vec::new();
    for pair in ranges.windows(2) {
        // Only blank lines between methods; anything else stays with the class.
        if pair[0].end > pair[1].start || !text[pair[0].end..pair[1].start].trim().is_empty() {
            return None;
        }
        gaps.push(pair[0].end..pair[1].start);
    }
    Some(Change { region: ranges[0].start..ranges.last()?.end, methods: ranges, gaps, order })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rearranged(text: &str) -> Option<String> {
        Syntax::default().rearranged(&LanguageId::new("python"), text)
    }

    #[test]
    fn methods_follow_the_arrangement_with_their_decorators_and_comments() {
        let text = r#"class Task:
    """A task."""

    done = False

    def _mark(self):
        pass

    # Shown in lists.
    @property
    def title(self):
        return self._title

    def __repr__(self):
        return "Task"

    def __secret(self):
        pass

    def __init__(self, title):
        self._title = title
"#;
        let expected = r#"class Task:
    """A task."""

    done = False

    def __init__(self, title):
        self._title = title

    def __repr__(self):
        return "Task"

    # Shown in lists.
    @property
    def title(self):
        return self._title

    def _mark(self):
        pass

    def __secret(self):
        pass
"#;
        assert_eq!(rearranged(text).as_deref(), Some(expected));
        assert_eq!(rearranged(expected), None);
    }

    #[test]
    fn same_named_definitions_move_together_and_nested_classes_are_rearranged() {
        let text = "class A:\n    def _helper(self): ...\n    @property\n    def x(self): ...\n    @x.setter\n    def x(self, v): ...\n    def __init__(self):\n        class B:\n            def b(self): ...\n            def __init__(self): ...\n";
        let expected = "class A:\n    def __init__(self):\n        class B:\n            def __init__(self): ...\n            def b(self): ...\n    @property\n    def x(self): ...\n    @x.setter\n    def x(self, v): ...\n    def _helper(self): ...\n";
        assert_eq!(rearranged(text).as_deref(), Some(expected));
        assert_eq!(rearranged(expected), None);
    }

    #[test]
    fn non_ascii_text_and_a_missing_final_newline_are_kept() {
        let text = "class A:\n    def b(self):\n        self.名前 = 1  # 名前\n\n    def __init__(self):\n        self.x = 1  # 初始化";
        let expected = "class A:\n    def __init__(self):\n        self.x = 1  # 初始化\n\n    def b(self):\n        self.名前 = 1  # 名前";
        assert_eq!(rearranged(text).as_deref(), Some(expected));
    }

    #[test]
    fn classes_that_moving_could_change_stay() {
        for text in [
            // A statement among the methods.
            "class A:\n    def b(self): ...\n    alias = b\n    def __init__(self): ...\n",
            // A decorator, a default and a registration naming another method.
            "class A:\n    def _retry(fn): return fn\n    @_retry\n    def fetch(self): ...\n",
            "class A:\n    def _default(self): ...\n    def run(self, cb=_default): ...\n",
            "class A:\n    @singledispatchmethod\n    def _visit(self, x): ...\n    @_visit.register\n    def visit_int(self, x: int): ...\n",
            // A section comment or region markers apart from the methods.
            "class A:\n    def b(self): ...\n\n    # ---- construction ----\n\n    def __init__(self): ...\n",
            "class A:\n    # region api\n    def b(self): ...\n    # endregion\n    def __init__(self): ...\n",
            "class A:\n    def b(self): ...\n    # fmt: off\n    def __init__(self): ...\n",
            // Two definitions on one line, and broken syntax.
            "class A:\n    def _b(self): pass; def a(self): pass\n",
            "class A:\n    def b(self): ...\n    def a(self\n    def __init__(self): ...\n",
            "class A:\n    def _b(self):\n        if x:\n\n    def a(self):\n        pass\n",
        ] {
            assert_eq!(rearranged(text), None, "{text}");
        }
        assert_eq!(Syntax::default().rearranged(&LanguageId::new("rust"), "fn main() {}\n"), None);
    }

    #[test]
    fn a_hash_line_inside_a_string_is_not_a_comment() {
        let text = "class A:\n    SQL = \"\"\"\n    # not a comment\"\"\"\n    def b(self): ...\n    def __init__(self): ...\n";
        let expected = "class A:\n    SQL = \"\"\"\n    # not a comment\"\"\"\n    def __init__(self): ...\n    def b(self): ...\n";
        assert_eq!(rearranged(text).as_deref(), Some(expected));
    }

    #[test]
    fn unicode_names_in_method_headers_match_their_source_spelling() {
        let text = "class A:\n    def _装飾(fn): return fn\n    @_装飾\n    def public(self): ...\n";
        assert_eq!(rearranged(text), None);
    }

    #[test]
    fn constructor_methods_keep_their_relative_order() {
        let text = "class A:\n    def b(self): ...\n    def __post_init__(self): ...\n    def __init__(self): ...\n    def __new__(cls): ...\n";
        let expected = "class A:\n    def __post_init__(self): ...\n    def __init__(self): ...\n    def __new__(cls): ...\n    def b(self): ...\n";
        assert_eq!(rearranged(text).as_deref(), Some(expected));
    }

    #[test]
    fn many_classes_are_rearranged_in_one_parse() {
        let class = "class A:\n    def c(self): ...\n    def _b(self): ...\n    def __init__(self): ...\n\n";
        let sorted = "class A:\n    def __init__(self): ...\n    def c(self): ...\n    def _b(self): ...\n\n";
        let started = std::time::Instant::now();
        assert_eq!(rearranged(&class.repeat(3000)), Some(sorted.repeat(3000)));
        // Linear: well under a second in release builds; a reparse per class took minutes.
        assert!(started.elapsed().as_secs() < 30);
    }

    fn script(lang: &str, text: &str) -> Option<String> {
        Syntax::default().rearranged(&LanguageId::new(lang), text)
    }

    const TS: [&str; 2] = ["typescript", "typescriptreact"];
    const ALL: [&str; 4] = ["typescript", "typescriptreact", "javascript", "javascriptreact"];

    /// `text` becomes `expected` in each of `langs`, and a second pass changes nothing.
    fn moves(langs: &[&str], text: &str, expected: &str) {
        for lang in langs {
            assert_eq!(script(lang, text).as_deref(), Some(expected), "{lang}: {text}");
            assert_eq!(script(lang, expected), None, "{lang}: {expected}");
        }
    }

    fn stays(langs: &[&str], text: &str) {
        for lang in langs {
            assert_eq!(script(lang, text), None, "{lang}: {text}");
        }
    }

    #[test]
    fn typescript_methods_follow_constructor_static_then_instance_by_visibility() {
        let text = r#"class Store {
  private items: string[] = [];
  static count = 0;

  @log()
  private load(): void {}

  // Adds one.
  add(item: string): void;
  add(items: string[]): void;
  add(x: string | string[]) {}

  protected get size() { return 1; }
  protected set size(v: number) {}

  static create(): Store { return new Store(); }

  #secret() {}

  constructor(readonly name: string) {}

  private static reset() {}
}
"#;
        let expected = r#"class Store {
  private items: string[] = [];
  static count = 0;

  constructor(readonly name: string) {}

  static create(): Store { return new Store(); }

  private static reset() {}

  // Adds one.
  add(item: string): void;
  add(items: string[]): void;
  add(x: string | string[]) {}

  protected get size() { return 1; }
  protected set size(v: number) {}

  @log()
  private load(): void {}

  #secret() {}
}
"#;
        moves(&TS, text, expected);
    }

    #[test]
    fn javascript_and_jsx_classes_are_rearranged_too() {
        let text = "class A {\n  #p() {}\n  render() { return <div />; }\n  static of() {}\n  constructor() {}\n}\n";
        let expected =
            "class A {\n  constructor() {}\n  static of() {}\n  render() { return <div />; }\n  #p() {}\n}\n";
        moves(&ALL[1..], text, expected);
        let tsx = "const A = class {\n  b() { return <B />; }\n  constructor() {}\n};\n";
        let tsx_expected = "const A = class {\n  constructor() {}\n  b() { return <B />; }\n};\n";
        moves(&["typescriptreact", "javascriptreact"], tsx, tsx_expected);
    }

    #[test]
    fn script_classes_that_could_change_are_left_alone() {
        for text in [
            // A field among the methods: its initializer runs in order.
            "class A {\n  b() {}\n  x = 1;\n  constructor() {}\n}\n",
            // A static block among the methods.
            "class A {\n  b() {}\n  static {}\n  constructor() {}\n}\n",
            // A computed name is evaluated in order.
            "class A {\n  [key]() {}\n  constructor() {}\n}\n",
            // Two decorated methods that would swap.
            "class A {\n  @bind(A.prototype.b) private a() {}\n  @log b() {}\n}\n",
            // A region marker.
            "class A {\n  // #region helpers\n  b() {}\n  // #endregion\n  constructor() {}\n}\n",
            // Two members on one line.
            "class A {\n  b() {} constructor() {}\n}\n",
            // The closing brace on the last method's line would move with it.
            "class A {\n  b() {}\n  constructor() {} }\n",
            "const A = class {\n  b() {}\n  constructor() {} };",
            // So would the first line of a comment running on below it.
            "class A {\n  b() {}\n  constructor() {}; /* note\n  */\n}\n",
            // A generator moved below a field without a semicolon would continue its initializer,
            // and so would one moved above the semicolon ending it.
            "class A {\n  x = 1\n  #p() {}\n  *gen() {}\n}\n",
            "class A {\n  x = {}\n  #p() {}\n  *gen() {}\n}\n",
            "class A {\n  x = 1\n  #p() {}\n  in(a) {}\n}\n",
            "class A {\n  x = 1\n  #p() {}\n  instanceof(a) {}\n}\n",
            "class A {\n  x = 1\n  /* c */ ;\n  #p() {}\n  *gen() {}\n}\n",
            // A syntax error anywhere in the file.
            "class A {\n  b() {}\n  constructor() {}\n}\nlet = ;\n",
        ] {
            stays(&ALL, text);
        }
    }

    #[test]
    fn decorators_on_the_method_line_and_trailing_comments_move_with_their_method() {
        let text = "class A {\n  @log b() {} // second\n  constructor() {}\n}\n";
        let expected = "class A {\n  constructor() {}\n  @log b() {} // second\n}\n";
        moves(&ALL, text, expected);
    }

    #[test]
    fn a_last_method_sharing_its_line_stays_last() {
        let text = "class A {\n  b() {}\n  static of() {}\n  c() {} }";
        assert_eq!(script("typescript", text).as_deref(), Some("class A {\n  static of() {}\n  b() {}\n  c() {} }"));
        let text = "class A {\n  b() {}\n  static of() {}\n  c() {} /* note\n  */\n}\n";
        let expected = "class A {\n  static of() {}\n  b() {}\n  c() {} /* note\n  */\n}\n";
        assert_eq!(script("javascript", text).as_deref(), Some(expected));
        // Below the last method's line: an empty class element, or a space only JavaScript knows.
        let text = "class A {\n  b() {}\n  constructor() {}\n  ;\n}\n";
        assert_eq!(script("typescript", text).as_deref(), Some("class A {\n  constructor() {}\n  b() {}\n  ;\n}\n"));
        let text = "class A {\n  b() {}\n  constructor() {}\n  \u{feff}}\n";
        assert_eq!(
            script("javascript", text).as_deref(),
            Some("class A {\n  constructor() {}\n  b() {}\n  \u{feff}}\n")
        );
    }

    #[test]
    fn a_generator_moves_to_the_top_only_below_a_closed_member() {
        let text = "class A {\n  x = 1;\n  #p() {}\n  *gen() {}\n}\n";
        let expected = "class A {\n  x = 1;\n  *gen() {}\n  #p() {}\n}\n";
        assert_eq!(script("javascript", text).as_deref(), Some(expected));
        let text = "class A {\n  static {}\n  #p() {}\n  *gen() {}\n}\n";
        let expected = "class A {\n  static {}\n  *gen() {}\n  #p() {}\n}\n";
        assert_eq!(script("javascript", text).as_deref(), Some(expected));
        // The first method stays first, so the field's line ending is untouched.
        let text = "class A {\n  x = 1\n  /* c */ ;\n  constructor() {}\n  #p() {}\n  *gen() {}\n}\n";
        let expected = "class A {\n  x = 1\n  /* c */ ;\n  constructor() {}\n  *gen() {}\n  #p() {}\n}\n";
        assert_eq!(script("typescript", text).as_deref(), Some(expected));
        assert_eq!(script("javascript", text).as_deref(), Some(expected));
    }

    #[test]
    fn static_and_instance_methods_with_one_name_stay_separate() {
        let text = "class A {\n  of() {}\n  static of() {}\n}\n";
        moves(&ALL, text, "class A {\n  static of() {}\n  of() {}\n}\n");
    }

    #[test]
    fn a_member_line_holding_anything_else_leaves_the_class_alone() {
        for text in [
            "class A {\n  b() {}\n  constructor() {} }\n",
            "class A {\n  b() {}\n  constructor() {} x = 1;\n}\n",
            "class A {\n  b() {}\n  constructor() {} /* a\n  b */\n}\n",
            "class A {\n  b() {}\n  constructor() {} /* a */ /* b */\n}\n",
            "class A {\n  b() {} /* a\n  */\n  constructor() {}\n}\n",
            "class A {\n  b() {}; foo = 1;\n  constructor() {}\n}\n",
        ] {
            stays(&ALL, text);
        }
        moves(
            &ALL,
            "class A {\n  b() {}; /* one */\n  constructor() {} // two\n}\n",
            "class A {\n  constructor() {} // two\n  b() {}; /* one */\n}\n",
        );
    }

    #[test]
    fn decorated_methods_keep_their_relative_order() {
        moves(
            &ALL,
            "class A {\n  b() {}\n  @log a() {}\n  constructor() {}\n}\n",
            "class A {\n  constructor() {}\n  b() {}\n  @log a() {}\n}\n",
        );
        moves(
            &ALL,
            "class A {\n  @log static a() {}\n  b() {}\n  static c() {}\n}\n",
            "class A {\n  @log static a() {}\n  static c() {}\n  b() {}\n}\n",
        );
        moves(
            &TS,
            "class A {\n  @a private p() {}\n  b() {}\n  c() {}\n}\n",
            "class A {\n  b() {}\n  c() {}\n  @a private p() {}\n}\n",
        );
        stays(&ALL, "class A {\n  @a b() {}\n  @c static d() {}\n}\n");
        // A decorator on a parameter counts; the constructor's do not.
        stays(&TS, "class A {\n  b(@inject() x: X) {}\n  @c static d() {}\n}\n");
        moves(
            &TS,
            "class A {\n  b(@inject() x: X) {}\n  constructor(@inject() y: Y) {}\n}\n",
            "class A {\n  constructor(@inject() y: Y) {}\n  b(@inject() x: X) {}\n}\n",
        );
        moves(
            &TS,
            "class A {\n  @c static d() {}\n  constructor(@inject() y: Y) {}\n}\n",
            "class A {\n  constructor(@inject() y: Y) {}\n  @c static d() {}\n}\n",
        );
    }

    #[test]
    fn quoted_names_pair_with_plain_ones() {
        moves(
            &ALL,
            "class A {\n  get \"a\"() { return 1; }\n  b() {}\n  set a(v) {}\n  static s() {}\n}\n",
            "class A {\n  static s() {}\n  get \"a\"() { return 1; }\n  set a(v) {}\n  b() {}\n}\n",
        );
        moves(
            &ALL,
            "class A {\n  b() {}\n  \"constructor\"() {}\n}\n",
            "class A {\n  \"constructor\"() {}\n  b() {}\n}\n",
        );
        // A quoted `#x` is a public name.
        moves(&ALL, "class A {\n  #p() {}\n  \"#q\"() {}\n}\n", "class A {\n  \"#q\"() {}\n  #p() {}\n}\n");
    }

    #[test]
    fn position_and_tool_markers_leave_the_class_alone() {
        for marker in [
            "//#region x",
            "// #region x",
            "// #endregion",
            "// <editor-fold desc=\"x\">",
            "// prettier-ignore",
            "// prettier-ignore-start",
            "/* eslint-disable no-console */",
            "// eslint-enable",
            "/* c8 ignore start */",
            "// c8 ignore stop",
            "// v8 ignore start",
            "/* v8 ignore stop */",
            "// biome-ignore-start lint: x",
            "// biome-ignore-end lint: x",
            "// @formatter:off",
            "// @formatter:on",
            "/* oxlint-disable */",
            "// oxlint-enable",
            "// tslint:disable",
            "// tslint:enable",
        ] {
            stays(&ALL, &format!("class A {{\n  {marker}\n  b() {{}}\n  constructor() {{}}\n}}\n"));
        }
        for comment in [
            "// tslint:disable-next-line",
            "// oxlint-disable-next-line",
            "/* eslint-disable-line */",
            "// c8 ignore next",
        ] {
            let text = format!("class A {{\n  b() {{}}\n  {comment}\n  constructor() {{}}\n}}\n");
            let expected = format!("class A {{\n  {comment}\n  constructor() {{}}\n  b() {{}}\n}}\n");
            moves(&ALL, &text, &expected);
        }
    }

    #[test]
    fn a_result_that_parses_differently_is_dropped() {
        // `x = 1` would swallow the generator that becomes first: `1 * gen() {}`.
        stays(&ALL, "class A {\n  x = 1\n  #b() {}\n  *gen() {}\n}\n");
        // A field named `get` would turn the next method into a getter.
        stays(&TS, "class A {\n  get\n  private b() {}\n  foo() {}\n}\n");
        stays(&TS, "class A {\n  static\n  private b() {}\n  foo() {}\n}\n");
    }

    #[test]
    fn a_bare_modifier_name_before_the_first_method_leaves_the_class_alone() {
        stays(&TS, "class A {\n  static get\n  @log b() {}\n  constructor() {}\n}\n");
        stays(&TS, "class A {\n  get // note\n  b() {}\n  constructor() {}\n}\n");
        stays(&TS, "class A {\n  get\n  /** doc */\n  b() {}\n  constructor() {}\n}\n");
        // With a `;`, a type or an initializer the field is complete.
        moves(
            &TS,
            "class A {\n  get;\n  b() {}\n  constructor() {}\n}\n",
            "class A {\n  get;\n  constructor() {}\n  b() {}\n}\n",
        );
        moves(
            &TS,
            "class A {\n  get: number\n  b() {}\n  constructor() {}\n}\n",
            "class A {\n  get: number\n  constructor() {}\n  b() {}\n}\n",
        );
    }

    #[test]
    fn a_marker_comment_ending_a_member_line_leaves_the_class_alone() {
        stays(&ALL, "class A {\n  b() {} /* eslint-enable */\n  constructor() {}\n}\n");
        stays(&ALL, "class A {\n  b() {}\n  constructor() {} // prettier-ignore\n}\n");
        stays(&ALL, "class A {\n  b() {}; /* c8 ignore start */\n  constructor() {}\n}\n");
    }

    #[test]
    fn moved_line_runs_are_reported_for_carets() {
        let sx = Syntax::default();
        let moved = |lang: &str, text: &str| sx.rearranged_with_moves(&LanguageId::new(lang), text).unwrap().1;
        let line = |from, end, to| LineMove { from, end, to };
        assert_eq!(moved("typescript", "class A {\n  b() {}\n  constructor() {}\n}\n"), [line(2, 3, 1), line(1, 2, 2)]);
        assert_eq!(
            moved("python", "class A:\n    def b(self): ...\n    def __init__(self): ..."),
            [line(2, 3, 1), line(1, 2, 2)]
        );
    }

    #[test]
    fn minified_one_line_files_are_left_alone_in_linear_time() {
        let line = "class A{b(){}constructor(){}}".repeat(3000);
        let started = std::time::Instant::now();
        assert_eq!(script("javascript", &line), None);
        assert!(started.elapsed().as_secs() < 30);
    }
}
