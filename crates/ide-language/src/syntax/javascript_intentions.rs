//! WebStorm's intentions for JavaScript and TypeScript: Flip 'if-else', De Morgan's laws, 'if else' to '?:' and
//! back, splitting and joining `if` statements, flipping a comparison, and 'switch' to 'if' and back. The code
//! does the same after each; where that can't be told, the intention isn't offered.

use super::Syntax;
use ide_core::LanguageId;
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

type Edit = (Range<usize>, String);

/// One intention: its title with the names that go into it, the edits (byte ranges of the text as given,
/// in order, not touching) and the caret after them, in the edited text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaScriptIntention {
    pub title: &'static str,
    pub names: Vec<(&'static str, &'static str)>,
    pub edits: Vec<Edit>,
    pub caret: usize,
}

impl Syntax {
    /// The intentions at `caret` (an empty selection) of a script, or of a `<script>` in a Vue or Svelte
    /// component. `unit` is the text of one indent level.
    pub fn javascript_intentions(
        &self,
        lang: &LanguageId,
        text: &str,
        caret: usize,
        unit: &str,
    ) -> Vec<JavaScriptIntention> {
        if matches!(lang.as_str(), "vue" | "svelte" | "html") {
            let regions = self
                .analyze(&LanguageId::new("html"), text, |_, tree, text| Some(super::sfc::script_regions(tree, text)));
            let region = regions.into_iter().flatten().find(|r| r.base <= caret && caret <= r.base + r.text.len());
            let Some(region) = region else { return Vec::new() };
            let mut found = self.javascript_intentions(&region.language, &region.text, caret - region.base, unit);
            for intention in &mut found {
                intention.caret += region.base;
                for (range, _) in &mut intention.edits {
                    *range = range.start + region.base..range.end + region.base;
                }
            }
            return found;
        }
        self.analyze(lang, text, |g, tree, text| {
            matches!(g.spec.name, "javascript" | "typescript" | "tsx")
                .then(|| intentions(tree.root_node(), text, caret, unit))
        })
        .unwrap_or_default()
    }
}

fn intentions(root: Node, text: &str, caret: usize, unit: &str) -> Vec<JavaScriptIntention> {
    if !text.is_char_boundary(caret) {
        return Vec::new();
    }
    let s = Script { root, text, unit };
    let mut out = Vec::new();
    let mut add = |title, names: &[(&'static str, &'static str)], change: Option<Change>| {
        if let Some(Change { edits, caret: at }) = change {
            let edits = joined(edits);
            let caret = at.place(caret, text, &edits);
            out.push(JavaScriptIntention { title, names: names.to_vec(), edits, caret });
        }
    };
    add("Flip 'if-else'", &[], s.flip_if(caret));
    if let Some((change, symbol)) = s.de_morgan(caret) {
        add("Replace '{from}' with '{to}'", &[("from", symbol), ("to", opposite(symbol).unwrap())], Some(change));
    }
    add("Replace '{from}' with '{to}'", &[("from", "if else"), ("to", "?:")], s.if_to_conditional(caret));
    add("Replace '{from}' with '{to}'", &[("from", "?:"), ("to", "if else")], s.conditional_to_if(caret));
    add("Split into 2 'if' statements", &[], s.split_if(caret));
    add("Join two 'if' statements", &[], s.join_if(caret));
    if let Some((change, operator, flipped)) = s.flip_comparison(caret) {
        if operator == flipped {
            add("Flip '{operator}'", &[("operator", operator)], Some(change));
        } else {
            add("Flip '{operator}' to '{flipped}'", &[("operator", operator), ("flipped", flipped)], Some(change));
        }
    }
    add("Replace '{from}' with '{to}'", &[("from", "switch"), ("to", "if")], s.switch_to_if(caret));
    add("Replace '{from}' with '{to}'", &[("from", "if"), ("to", "switch")], s.if_to_switch(caret));
    out
}

/// Where the caret goes.
enum Caret {
    /// Stays at the code it was at.
    Stay,
    /// Stays where it was, but not behind this offset of the edited text.
    Before(usize),
    /// At this offset of the edited text.
    At(usize),
}

struct Change {
    edits: Vec<Edit>,
    caret: Caret,
}

impl Caret {
    fn place(self, caret: usize, text: &str, edits: &[Edit]) -> usize {
        match self {
            Caret::At(at) => at,
            Caret::Stay => {
                let mut at = caret;
                for (range, insert) in edits.iter().take_while(|(r, _)| r.start < caret) {
                    at = if range.end <= caret { at + insert.len() - range.len() } else { at - (caret - range.start) };
                }
                at
            }
            Caret::Before(end) => {
                let edited = apply(text, edits);
                let mut at = caret.min(end);
                while !edited.is_char_boundary(at) {
                    at -= 1;
                }
                at
            }
        }
    }
}

/// `edits` in order, those that touch made one.
fn joined(mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.retain(|(range, insert)| !range.is_empty() || !insert.is_empty());
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out: Vec<Edit> = Vec::with_capacity(edits.len());
    for (range, insert) in edits {
        match out.last_mut() {
            Some((last, text)) if last.end == range.start => {
                last.end = range.end;
                text.push_str(&insert);
            }
            _ => out.push((range, insert)),
        }
    }
    out
}

fn apply(text: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, insert) in edits {
        out.push_str(&text[at..range.start]);
        out.push_str(insert);
        at = range.end;
    }
    out + &text[at..]
}

fn opposite(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "&&" => "||",
        "||" => "&&",
        "==" => "!=",
        "!=" => "==",
        "===" => "!==",
        "!==" => "===",
        _ => return None,
    })
}

/// The comparison `operator` as the grammar has it, and what it is with the operands swapped.
fn swapped(operator: &str) -> Option<(&'static str, &'static str)> {
    Some(match operator {
        "==" => ("==", "=="),
        "!=" => ("!=", "!="),
        "===" => ("===", "==="),
        "!==" => ("!==", "!=="),
        "<" => ("<", ">"),
        ">" => (">", "<"),
        "<=" => ("<=", ">="),
        ">=" => (">=", "<="),
        _ => return None,
    })
}

fn is_comment(node: Node) -> bool {
    matches!(node.kind(), "comment" | "html_comment")
}

/// Where `node` ends, without the comment behind it that a statement or block without a `;` takes in.
fn end(node: Node) -> usize {
    let last = children(node).into_iter().rev().find(|n| !is_comment(*n) && !n.byte_range().is_empty());
    last.map_or(node.end_byte(), end)
}

fn range(node: Node) -> Range<usize> {
    node.start_byte()..end(node)
}

fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// Goes through `node` and all in it, skipping what is in a node `f` returns false for.
fn walk<'t>(node: Node<'t>, f: &mut impl FnMut(Node<'t>) -> bool) {
    if f(node) {
        for child in children(node) {
            walk(child, f);
        }
    }
}

fn any<'t>(node: Node<'t>, test: impl Fn(Node<'t>) -> bool) -> bool {
    let mut found = false;
    walk(node, &mut |n| {
        found = found || test(n);
        !found
    });
    found
}

/// The expression in `parentheses`, after any comments.
fn content(parentheses: Node) -> Option<Node> {
    children(parentheses).into_iter().find(|n| n.is_named() && !is_comment(*n))
}

fn without_parentheses(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        let Some(inner) = content(node) else { break };
        node = inner;
    }
    node
}

/// The nodes between the braces of `node`.
fn inside(node: Node) -> Vec<Node> {
    children(node).into_iter().skip_while(|n| n.kind() != "{").skip(1).take_while(|n| n.kind() != "}").collect()
}

fn last_statement<'t>(nodes: &[Node<'t>]) -> Option<Node<'t>> {
    nodes.iter().rev().find(|n| !is_comment(**n)).copied()
}

fn left(node: Node) -> Option<Node> {
    node.child_by_field_name("left")
}

fn right(node: Node) -> Option<Node> {
    node.child_by_field_name("right")
}

fn is_assignment(node: Node) -> bool {
    matches!(node.kind(), "assignment_expression" | "augmented_assignment_expression")
}

fn is_cast(node: Node) -> bool {
    matches!(node.kind(), "as_expression" | "satisfies_expression")
}

/// Holds a list of statements.
fn is_list(node: Node) -> bool {
    matches!(node.kind(), "program" | "statement_block" | "switch_case" | "switch_default")
}

/// May stand in either branch of an `if` without braces.
fn is_simple(node: Node) -> bool {
    matches!(
        node.kind(),
        "expression_statement"
            | "return_statement"
            | "throw_statement"
            | "break_statement"
            | "continue_statement"
            | "debugger_statement"
            | "empty_statement"
    )
}

/// Needs parentheses in front of a `?` and as an operand of `&&`.
fn is_looser(node: Node) -> bool {
    is_assignment(node)
        || matches!(node.kind(), "arrow_function" | "ternary_expression" | "sequence_expression" | "yield_expression")
}

/// Whether a comment in `node` is in none of the `kept` ranges, and would get lost.
fn loses_comment(node: Node, kept: &[Range<usize>]) -> bool {
    let to = end(node);
    any(node, |n| {
        is_comment(n) && n.start_byte() < to && !kept.iter().any(|k| k.start <= n.start_byte() && end(n) <= k.end)
    })
}

fn ranges(nodes: &[Node]) -> Vec<Range<usize>> {
    nodes.iter().map(|n| range(*n)).collect()
}

fn is_word(c: char) -> bool {
    c.is_alphabetic() || c.is_ascii_digit() || matches!(c, '_' | '$')
}

/// Whether `text` starts with the whole word `word`.
fn starts_with_word(text: &str, word: &str) -> bool {
    text.strip_prefix(word).is_some_and(|rest| !rest.starts_with(is_word))
}

/// Can't start a statement or the body of an arrow function: it would be read as a block or a declaration.
fn needs_parentheses_in_front(text: &str) -> bool {
    let function = |t: &str| starts_with_word(t, "function");
    text.starts_with('{')
        || function(text)
        || ["class", "let"].iter().any(|w| starts_with_word(text, w))
        || text.strip_prefix("async").is_some_and(|t| t.starts_with(char::is_whitespace) && function(t.trim_start()))
}

/// Whether a statement without a `;` ends where `after` starts, and not on a line that starts with `(` or `[`.
fn ends_statement(after: &str) -> bool {
    let next = after.trim_start();
    if next.is_empty() || next.starts_with('}') {
        return true;
    }
    after[..after.len() - next.len()].contains('\n')
        && next.starts_with(|c: char| is_word(c) || matches!(c, '@' | '"' | '\'' | '{'))
}

fn starts_comment(after: &str) -> bool {
    let after = after.trim_start_matches(|c: char| c.is_whitespace() && c != '\n');
    after.starts_with("//") || after.starts_with("/*")
}

struct If<'t> {
    node: Node<'t>,
    /// With its parentheses.
    condition: Node<'t>,
    /// The condition without any parentheses around it.
    expression: Node<'t>,
    body: Node<'t>,
    otherwise: Option<Else<'t>>,
}

struct Else<'t> {
    keyword: Node<'t>,
    body: Node<'t>,
}

/// What a branch of an `if` returns or assigns.
struct Branch<'t> {
    /// The source in front of the value: `return` or `a.b =`.
    head: String,
    value: Node<'t>,
    assignment: Option<Node<'t>>,
    semicolon: bool,
}

/// The labels of a `switch` that run the same code.
#[derive(Default)]
struct Group<'t> {
    values: Vec<Node<'t>>,
    is_default: bool,
    /// The statements and comments, without the `break` at the end.
    body: Vec<Node<'t>>,
    /// The names it declares for the whole `switch`, not for a block of its own.
    names: HashSet<&'t str>,
}

struct Script<'t> {
    root: Node<'t>,
    text: &'t str,
    unit: &'t str,
}

impl<'t> Script<'t> {
    fn of(&self, node: Node) -> &'t str {
        &self.text[range(node)]
    }

    /// The nodes with the character after `pos` and the one before it.
    fn around(&self, pos: usize) -> [Option<Node<'t>>; 2] {
        let next = self.text[pos..].chars().next().map(|c| (pos, pos + c.len_utf8()));
        let previous = self.text[..pos].chars().next_back().map(|c| (pos - c.len_utf8(), pos));
        [next, previous].map(|side| side.and_then(|(from, to)| self.root.descendant_for_byte_range(from, to)))
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text[at..].find('\n').map_or(self.text.len(), |i| at + i)
    }

    fn line(&self, at: usize) -> &'t str {
        &self.text[self.line_start(at)..self.line_end(at)]
    }

    /// The indentation of the line at `at`.
    fn indent(&self, at: usize) -> &'t str {
        let line = self.line(at);
        &line[..line.len() - line.trim_start().len()]
    }

    fn operator(&self, node: Node) -> &'t str {
        node.child_by_field_name("operator").map_or("", |o| self.of(o))
    }

    /// `&&` or `||` when `node` is such an expression.
    fn logical(&self, node: Node) -> Option<&'static str> {
        match (node.kind(), self.operator(node)) {
            ("binary_expression", "&&") => Some("&&"),
            ("binary_expression", "||") => Some("||"),
            _ => None,
        }
    }

    fn is_not(&self, node: Node) -> bool {
        node.kind() == "unary_expression" && self.operator(node) == "!"
    }

    /// Whether `node` is `a && b`, `a || b` or an (in)equality: what is negated from within.
    fn negatable(&self, node: Node) -> bool {
        node.kind() == "binary_expression" && opposite(self.operator(node)).is_some()
    }

    /// The source of the opposite of `node`, for a place where only its truthiness counts. Comments and line
    /// breaks inside stay. `<` and the like are wrapped in `!(…)`: `>=` differs for NaN and undefined.
    fn negated(&self, node: Node, nested: bool) -> String {
        let text = self.of(node);
        match node.kind() {
            "true" => return "false".into(),
            "false" => return "true".into(),
            "parenthesized_expression" => {
                if let Some(inner) = content(node)
                    && (inner.kind() == "parenthesized_expression" || self.negatable(inner))
                {
                    let before = &self.text[node.start_byte()..inner.start_byte()];
                    let after = &self.text[end(inner)..end(node)];
                    return format!("{before}{}{after}", self.negated(inner, true));
                }
            }
            "unary_expression" if self.is_not(node) => {
                let Some(operand) = node.child_by_field_name("argument") else { return format!("!({text})") };
                if !nested
                    && operand.kind() == "parenthesized_expression"
                    && let Some(inner) = content(operand)
                {
                    // A comment inside may need the closing parenthesis on the next line.
                    let around = [node.start_byte()..inner.start_byte(), end(inner)..end(operand)]
                        .map(|r| self.text[r].split_whitespace().collect::<String>());
                    if around == ["!(", ")"] {
                        return self.of(inner).into();
                    }
                }
                return text[1..].trim_start().into();
            }
            "binary_expression" if self.negatable(node) => {
                if let (Some(left), Some(right), Some(operator)) =
                    (left(node), right(node), node.child_by_field_name("operator"))
                {
                    let logical = self.logical(node);
                    let side = |operand: Node| {
                        if logical.is_none() {
                            return self.of(operand).to_owned();
                        }
                        let result = self.negated(operand, true);
                        // `a && b || c` → `(!a || !b) && !c`
                        let grouped = logical == Some("||") && self.logical(operand) == Some("&&");
                        if grouped { format!("({result})") } else { result }
                    };
                    return format!(
                        "{}{}{}{}{}",
                        side(left),
                        &self.text[end(left)..operator.start_byte()],
                        opposite(self.of(operator)).unwrap_or_default(),
                        &self.text[end(operator)..right.start_byte()],
                        side(right)
                    );
                }
            }
            "identifier"
            | "undefined"
            | "member_expression"
            | "subscript_expression"
            | "call_expression"
            | "await_expression"
            | "this" => return format!("!{text}"),
            _ => return format!("!({text})"),
        }
        if node.kind() == "parenthesized_expression" { format!("!{text}") } else { format!("!({text})") }
    }

    /// The `if` or `switch` (`kind`) statement whose keyword or condition is at `pos`, and its parentheses.
    fn statement_at(&self, pos: usize, kind: &str) -> Option<(Node<'t>, Node<'t>)> {
        self.around(pos).into_iter().flatten().find_map(|token| {
            let mut node = token;
            // Not from a function inside the condition.
            while node.kind() != kind {
                if node.kind() == "statement_block" {
                    return None;
                }
                node = node.parent()?;
            }
            let field = if kind == "if_statement" { "condition" } else { "value" };
            let parentheses = node.child_by_field_name(field)?;
            let at = node.start_byte()..=end(parentheses);
            (at.contains(&pos) && !node.has_error() && !self.misread(parentheses)).then_some((node, parentheses))
        })
    }

    /// Whether `node` may have comparisons that the grammar takes for type arguments: `a < b && c > (d)`.
    fn misread(&self, node: Node<'t>) -> bool {
        any(node, |n| n.kind() == "type_arguments" && self.of(n).contains(['&', '|']))
    }

    fn parts(&self, node: Node<'t>) -> Option<If<'t>> {
        let condition = node.child_by_field_name("condition")?;
        let otherwise = node.child_by_field_name("alternative").and_then(|clause| {
            let body = children(clause).into_iter().find(|n| n.is_named() && !is_comment(*n))?;
            Some(Else { keyword: clause.child(0)?, body })
        });
        Some(If {
            node,
            condition,
            expression: without_parentheses(condition),
            body: node.child_by_field_name("consequence")?,
            otherwise,
        })
    }

    fn if_at(&self, pos: usize) -> Option<If<'t>> {
        self.parts(self.statement_at(pos, "if_statement")?.0)
    }

    /// The multi-line strings of `node`: lines that start in one keep their spaces.
    fn strings(&self, node: Node) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        walk(node, &mut |n| {
            let string = matches!(n.kind(), "template_string" | "string");
            if string {
                found.push(range(n));
            }
            !string
        });
        found
    }

    /// The starts of the lines below that of `from`, up to `to`, without blank ones and those that start in a string.
    fn line_starts(&self, node: Node, from: usize, to: usize) -> Vec<usize> {
        let strings = self.strings(node);
        let mut starts = Vec::new();
        let mut at = self.line_end(from) + 1;
        while at <= to {
            let in_string = strings.iter().any(|s| s.start < at && at <= s.end);
            if !in_string && !self.line(at).trim().is_empty() {
                starts.push(at);
            }
            at = self.line_end(at) + 1;
        }
        starts
    }

    /// The source of `node` with its later lines moved from the indentation `outer` to `inner`, except in strings.
    fn reindented(&self, node: Node, outer: &str, inner: &str) -> String {
        let mut text = String::new();
        let mut done = node.start_byte();
        for at in self.line_starts(node, node.start_byte(), end(node)) {
            if self.text[at..end(node)].starts_with(outer) {
                text.push_str(&self.text[done..at]);
                text.push_str(inner);
                done = at + outer.len();
            }
        }
        text + &self.text[done..end(node)]
    }

    /// `statement` in braces, one level deeper than `indent`.
    fn in_braces(&self, statement: Node, indent: &str) -> String {
        let inner = format!("{indent}{}", self.unit);
        let text = self.reindented(statement, self.indent(statement.start_byte()), &inner);
        format!("{{\n{inner}{text}\n{indent}}}")
    }

    /// `value` on a line indented by `indent`; its later lines follow, wherever they were aligned to.
    fn placed(&self, value: Node, indent: &str) -> String {
        let starts = self.line_starts(value, value.start_byte(), end(value));
        let outer = starts.iter().map(|at| self.indent(*at)).min_by_key(|i| i.len()).unwrap_or_default();
        // `foo({ … })` ends at the indentation of its first line, `foo⏎.bar()` one level deeper.
        let last = self.line(end(value)).trim_start();
        let closed = [")", "]", "}", "</", "/>"].iter().any(|c| last.starts_with(c));
        let inner = if closed { indent.to_owned() } else { format!("{indent}{}", self.unit) };
        self.reindented(value, outer, &inner)
    }

    /// Whether another statement can stand in place of `statement`, and mean the same.
    fn holds_statements(&self, statement: Node) -> bool {
        // Svelte declares the variable of `$: x = …`, but not of an assignment in a block.
        !statement.parent().is_some_and(|p| {
            p.kind() == "labeled_statement" && p.child_by_field_name("label").is_some_and(|l| self.of(l) == "$")
        })
    }

    fn flip_if(&self, pos: usize) -> Option<Change> {
        let If { node, condition, body: yes, otherwise, .. } = self.if_at(pos)?;
        let Else { keyword, body: no } = otherwise?;
        let after = &self.text[end(no)..];
        // A comment next to a branch would end up at the other one.
        if loses_comment(node, &ranges(&[condition, yes, no])) || starts_comment(after) {
            return None;
        }
        let inner = content(condition)?;
        let flipped = format!(
            "{}{}{}",
            &self.text[condition.start_byte()..inner.start_byte()],
            self.negated(inner, false),
            &self.text[end(inner)..end(condition)]
        );
        let indent = self.indent(node.start_byte());
        // Puts `statement` where `old` is; `before` is the end of what comes before it.
        let put = |statement: Node, old: Node, before: usize, ends_line: bool| -> Edit {
            let text = self.of(statement);
            if is_simple(statement) {
                // `else{ … }` has no space to keep.
                let space = if old.start_byte() == end(keyword) { " " } else { "" };
                let end = if text.ends_with(';') || ends_line { "" } else { ";" };
                return (range(old), format!("{space}{text}{end}"));
            }
            let is_block = statement.kind() == "statement_block";
            let insert = if is_block { text.to_owned() } else { self.in_braces(statement, indent) };
            // An unbraced statement may be on its own line; a brace goes after the condition or `else`.
            if old.kind() == "statement_block" {
                (range(old), insert)
            } else {
                let space = if before < old.start_byte() { " " } else { "" };
                (before..end(old), format!("{space}{insert}"))
            }
        };
        let own_line = self.text[end(yes)..keyword.start_byte()].contains('\n');
        let caret = Caret::Before(condition.start_byte() + flipped.len());
        Some(Change {
            edits: vec![
                (range(condition), flipped),
                put(no, yes, end(condition), own_line),
                // Without a `;`, a line that starts with `(` or `[` would continue the statement.
                put(yes, no, end(keyword), ends_statement(after)),
            ],
            caret,
        })
    }

    /// Whether the value of `node` is always `true` or `false`; with `opposite`, whether that of its `negated` source is.
    fn is_boolean(&self, node: Node, opposite: bool) -> bool {
        if node.kind() == "parenthesized_expression" {
            return content(node).is_some_and(|n| self.is_boolean(n, opposite));
        }
        if self.logical(node).is_some() {
            return [left(node), right(node)].into_iter().flatten().all(|n| self.is_boolean(n, opposite));
        }
        // The opposite of `!a` is `a`; that of anything else starts with a `!` or is a comparison.
        if opposite {
            let operand = node.child_by_field_name("argument");
            return !self.is_not(node) || operand.is_some_and(|n| self.is_boolean(n, false));
        }
        match node.kind() {
            "binary_expression" => {
                let operator = self.operator(node);
                swapped(operator).is_some() || matches!(operator, "in" | "instanceof")
            }
            "true" | "false" => true,
            _ => self.is_not(node),
        }
    }

    /// Whether only the truthiness of `node` counts, as in a condition.
    fn is_condition(&self, mut node: Node<'t>) -> bool {
        let Some(mut parent) = node.parent() else { return false };
        while parent.kind() == "parenthesized_expression" || self.logical(parent).is_some() || self.is_not(parent) {
            if self.is_not(parent) {
                return true;
            }
            // The parentheses of an `if` are a part of it.
            let Some(next) = parent.parent() else { return false };
            (node, parent) = (parent, next);
        }
        let is_field = |name| parent.child_by_field_name(name).is_some_and(|c| c.id() == node.id());
        match parent.kind() {
            "if_statement" | "while_statement" | "do_statement" | "ternary_expression" => is_field("condition"),
            // The condition is a statement of its own in some versions of the grammar.
            "for_statement" => is_field("condition"),
            "expression_statement" => parent.parent().is_some_and(|f| {
                f.kind() == "for_statement" && f.child_by_field_name("condition").is_some_and(|c| c.id() == parent.id())
            }),
            _ => false,
        }
    }

    /// The whole `a && b && c` whose operator, or the `!` in front of its parentheses, is at `pos`.
    fn logical_at(&self, pos: usize) -> Option<(Node<'t>, &'static str)> {
        self.around(pos).into_iter().flatten().find_map(|token| {
            if !matches!(token.kind(), "&&" | "||" | "!") {
                return None;
            }
            let mut node = token.parent()?;
            if self.is_not(node) {
                node = node.child_by_field_name("argument").filter(|n| n.kind() == "parenthesized_expression")?;
                node = content(node)?;
            }
            let symbol = self.logical(node)?;
            while let Some(parent) = node.parent().filter(|p| self.logical(*p) == Some(symbol)) {
                node = parent;
            }
            Some((node, symbol))
        })
    }

    /// Rewrites `a && b` as `!(!a || !b)` and `!(a && b)` as `!a || !b`, and the same for `||`.
    fn de_morgan(&self, pos: usize) -> Option<(Change, &'static str)> {
        let (node, symbol) = self.logical_at(pos)?;
        let change = |range: Range<usize>, insert: String| {
            let end = range.start + insert.len();
            Some((Change { edits: vec![(range, insert)], caret: Caret::Before(end) }, symbol))
        };
        let parent = node.parent()?;
        let not = Some(parent)
            .filter(|p| p.kind() == "parenthesized_expression")
            .and_then(|p| p.parent())
            .filter(|n| self.is_not(*n));
        // What is around it may be read wrongly next to an error; `a && b!` is read as `(a && b)!`.
        if self.misread(node)
            || parent.kind() == "non_null_expression"
            || node.has_error()
            || parent.has_error()
            || not.is_some_and(|n| n.parent().is_none_or(|p| p.has_error()))
        {
            return None;
        }
        let Some(not) = not else {
            if !self.is_condition(node) && !self.is_boolean(node, false) {
                return None;
            }
            return change(range(node), format!("!({})", self.negated(node, false)));
        };
        if !self.is_condition(not) && !self.is_boolean(node, true) {
            return None;
        }
        // A comment next to the parentheses would have no place to go.
        let around = [not.start_byte()..node.start_byte(), end(node)..end(not)]
            .map(|r| self.text[r].split_whitespace().collect::<String>());
        if around != ["!(", ")"] {
            return None;
        }
        let parent = not.parent()?;
        let outer = self.logical(parent);
        // Where `a || b` can stand without parentheses.
        let loose = is_assignment(parent)
            || outer == Some("||")
            || (outer == Some("&&") && symbol == "||")
            || matches!(
                parent.kind(),
                "parenthesized_expression"
                    | "variable_declarator"
                    | "ternary_expression"
                    | "arrow_function"
                    | "return_statement"
                    | "expression_statement"
                    | "arguments"
                    | "array"
                    | "pair"
                    | "for_statement"
                    | "template_substitution"
                    | "jsx_expression"
            );
        let text = self.negated(node, false);
        // A comment in front may have a line break, which would end a `return`.
        if !loose || text.starts_with('/') {
            return change(range(not), format!("({text})"));
        }
        // `return!(!a && b)`
        let space = if self.text[..not.start_byte()].ends_with(is_word) { " " } else { "" };
        change(range(not), format!("{space}{text}"))
    }

    /// Whether evaluating `node` may change what a variable or a property holds.
    fn has_effects(&self, node: Node<'t>) -> bool {
        any(node, |n| {
            is_assignment(n)
                || matches!(
                    n.kind(),
                    "await_expression"
                        | "call_expression"
                        | "new_expression"
                        | "yield_expression"
                        | "update_expression"
                )
                || self.is_delete(n)
        })
    }

    fn is_delete(&self, node: Node) -> bool {
        node.kind() == "unary_expression" && self.operator(node) == "delete"
    }

    /// Whether the target of `assignment` and `condition` can be evaluated in either order: `target = a ? b : c`
    /// evaluates the target first, `if (a) target = b` last.
    fn independent(&self, assignment: Node<'t>, condition: Node<'t>) -> bool {
        let Some(target) = left(assignment) else { return false };
        if assignment.kind() == "assignment_expression" {
            let of_this = target.kind() == "member_expression"
                && target.child_by_field_name("object").is_some_and(|o| o.kind() == "this");
            if target.kind() == "identifier" || of_this {
                return true;
            }
        } else if matches!(self.operator(assignment), "??=" | "||=" | "&&=") {
            // `a ??= b ? c : d` evaluates `b` only if it assigns.
            return false;
        }
        !self.has_effects(condition) && !self.has_effects(target)
    }

    /// The value a branch of an `if` returns or assigns, when it does nothing else.
    fn branch(&self, node: Node<'t>) -> Option<Branch<'t>> {
        let statement = if node.kind() == "statement_block" {
            let [statement] = inside(node)[..] else { return None };
            statement
        } else {
            node
        };
        let parts = children(statement);
        let semicolon = parts.last().is_some_and(|n| n.kind() == ";" && !n.byte_range().is_empty());
        let first = parts.into_iter().find(|n| n.is_named() && !is_comment(*n));
        match statement.kind() {
            "return_statement" => Some(Branch { head: "return".into(), value: first?, assignment: None, semicolon }),
            "expression_statement" => {
                let assignment = first.filter(|n| is_assignment(*n))?;
                let target = left(assignment)?;
                let named = matches!(target.kind(), "identifier" | "member_expression" | "subscript_expression");
                // A line that starts with `(` or `[` could continue the statement above it.
                if !named || !self.of(target).starts_with(is_word) {
                    return None;
                }
                Some(Branch {
                    head: format!("{} {}", self.of(target), self.assigns(assignment)),
                    value: right(assignment)?,
                    assignment: Some(assignment),
                    semicolon,
                })
            }
            _ => None,
        }
    }

    /// `=`, `+=` and the like.
    fn assigns(&self, assignment: Node) -> &'t str {
        if assignment.kind() == "assignment_expression" { "=" } else { self.operator(assignment) }
    }

    fn if_to_conditional(&self, pos: usize) -> Option<Change> {
        let If { node, condition, body, otherwise, .. } = self.if_at(pos)?;
        let condition = content(condition)?;
        let (yes, no) = (self.branch(body)?, self.branch(otherwise?.body)?);
        if yes.head != no.head || loses_comment(node, &ranges(&[condition, yes.value, no.value])) {
            return None;
        }
        if yes.assignment.is_some_and(|a| !self.independent(a, condition)) {
            return None;
        }
        let indent = self.indent(node.start_byte());
        let operand = |value: Node| {
            let text = self.reindented(value, self.indent(value.start_byte()), indent);
            if value.kind() == "sequence_expression" { format!("({text})") } else { text }
        };
        // `a as T ? b : c` may be read as the type `T?`.
        let mut last = condition;
        while last.kind() == "binary_expression" {
            last = right(last)?;
        }
        let test = self.of(condition);
        let test = if is_looser(condition) || is_cast(last) { format!("({test})") } else { test.into() };
        let start = format!("{} {test} ", yes.head);
        let semicolon = yes.semicolon || no.semicolon || !ends_statement(&self.text[end(node)..]);
        let end = if semicolon { ";" } else { "" };
        let caret = Caret::At(node.start_byte() + start.len());
        let insert = format!("{start}? {} : {}{end}", operand(yes.value), operand(no.value));
        Some(Change { edits: vec![(range(node), insert)], caret })
    }

    /// A conditional expression that is returned, assigned, the value of a declared variable or a statement.
    fn conditional_to_if(&self, pos: usize) -> Option<Change> {
        let conditional = self
            .around(pos)
            .into_iter()
            .flatten()
            .filter(|token| matches!(token.kind(), "?" | ":"))
            .find_map(|token| token.parent().filter(|p| p.kind() == "ternary_expression"))?;
        let condition = conditional.child_by_field_name("condition")?;
        let mut value = conditional;
        while let Some(parent) = value.parent().filter(|p| p.kind() == "parenthesized_expression") {
            value = parent;
        }
        let owner = value.parent()?;
        let mut statement = owner;
        // The source in front of the value in each branch.
        let mut head = String::new();
        let mut declaration = String::new();
        match owner.kind() {
            "return_statement" => head = "return ".into(),
            "expression_statement" => {}
            "assignment_expression" | "augmented_assignment_expression" => {
                statement = owner.parent().filter(|p| p.kind() == "expression_statement")?;
                if right(owner)?.id() != value.id() || !self.independent(owner, condition) {
                    return None;
                }
                head = format!("{} {} ", self.of(left(owner)?), self.assigns(owner));
            }
            "variable_declarator" => {
                statement = owner.parent()?;
                let keyword = statement.child(0)?;
                let kind = match self.of(keyword) {
                    "const" | "let" => "let",
                    "var" => "var",
                    _ => return None,
                };
                let name = owner.child_by_field_name("name").filter(|n| n.kind() == "identifier")?;
                let equals = children(owner).into_iter().find(|n| n.kind() == "=")?;
                let one = children(statement).iter().filter(|n| n.kind() == "variable_declarator").count() == 1;
                // An exported variable, or the one of a `for`, has to stay where it is.
                if !one || !statement.parent().is_some_and(is_list) {
                    return None;
                }
                head = format!("{} = ", self.of(name));
                declaration = format!("{kind}{}", self.text[end(keyword)..equals.start_byte()].trim_end());
            }
            _ => return None,
        }
        let yes = conditional.child_by_field_name("consequence")?;
        let no = conditional.child_by_field_name("alternative")?;
        if statement.has_error()
            || self.misread(condition)
            || !self.holds_statements(statement)
            || loses_comment(statement, &ranges(&[condition, yes, no]))
        {
            return None;
        }

        let outer = self.indent(statement.start_byte());
        // The body of an `if` or a loop without braces gets them.
        let bare = !statement.parent().is_some_and(is_list);
        let indent = if bare { format!("{outer}{}", self.unit) } else { outer.to_owned() };
        let semicolon = if self.of(statement).ends_with(';') { ";" } else { "" };
        let inner = format!("{indent}{}", self.unit);
        let branch = |node: Node| {
            let mut text = self.placed(node, &inner);
            if head.is_empty() && needs_parentheses_in_front(&text) {
                text = format!("({text})");
            }
            format!("{{\n{inner}{head}{text}{semicolon}\n{indent}}}")
        };
        let mut before = String::new();
        if bare {
            before = format!("{{\n{indent}");
        }
        if !declaration.is_empty() {
            before += &format!("{declaration}{semicolon}\n{indent}");
        }
        let mut test = self.placed(condition, &indent);
        if condition.kind() != "parenthesized_expression" {
            test = format!("({test})");
        }
        let close = if bare { format!("\n{outer}}}") } else { String::new() };
        let insert = format!("{before}if {test} {} else {}{close}", branch(yes), branch(no));
        let caret = Caret::At(statement.start_byte() + before.len());
        Some(Change { edits: vec![(range(statement), insert)], caret })
    }

    /// Splitting at an `&&` nests the right operand in its own `if`; at an `||` it becomes an `else if` with a
    /// copy of the body.
    fn split_if(&self, pos: usize) -> Option<Change> {
        let If { node, condition, expression, body, otherwise } = self.if_at(pos)?;
        let symbol = self.logical(expression)?;
        let mut operation = expression;
        loop {
            if self.logical(operation) != Some(symbol) {
                return None;
            }
            let operator = operation.child_by_field_name("operator")?;
            if (operator.start_byte()..=end(operator)).contains(&pos) {
                break;
            }
            operation = left(operation)?;
        }
        let first = range(without_parentheses(left(operation)?));
        let last = right(operation)?;
        let second = if operation.id() == expression.id() {
            range(without_parentheses(last))
        } else {
            last.start_byte()..end(expression)
        };
        let kept = [first.clone(), second.clone(), body.start_byte()..end(node)];
        if loses_comment(node, &kept) {
            return None;
        }
        let indent = self.indent(node.start_byte());
        let mut edits = vec![(condition.start_byte()..first.start, "(".to_owned())];
        if symbol == "||" {
            edits.push((first.end..end(condition), ")".into()));
            let or_else = format!("else if ({})", &self.text[second]);
            if body.kind() == "statement_block" {
                let gap = &self.text[end(condition)..body.start_byte()];
                let before = if gap.contains('\n') { format!("\n{indent}") } else { " ".into() };
                let copy = format!("{before}{or_else}{gap}{}", self.of(body));
                edits.push((end(body)..end(body), copy));
            } else {
                let block = self.in_braces(body, indent);
                edits.push((end(condition)..end(body), format!(" {block} {or_else} {block}")));
            }
            return Some(Change { edits, caret: Caret::Stay });
        }
        // The `else` would run for the left operand only.
        if otherwise.is_some() {
            return None;
        }
        let unit = self.unit;
        edits.push((first.end..second.start, format!(") {{\n{indent}{unit}if (")));
        edits.push((second.end..end(condition), ")".into()));
        edits.extend(
            self.line_starts(node, second.start, end(node))
                .into_iter()
                .filter(|at| *at < second.end || *at > end(condition))
                .map(|at| (at..at, unit.to_owned())),
        );
        edits.push((end(node)..end(node), format!("\n{indent}}}")));
        Some(Change { edits, caret: Caret::Stay })
    }

    /// The only statement of an `if`, when that is another `if`.
    fn nested_if(&self, body: Node<'t>) -> Option<If<'t>> {
        let node = if body.kind() == "statement_block" {
            let statements: Vec<_> = inside(body).into_iter().filter(|n| !is_comment(*n)).collect();
            let [statement] = statements[..] else { return None };
            statement
        } else {
            body
        };
        (node.kind() == "if_statement").then(|| self.parts(node))?
    }

    /// Whether `statement` ends with one that a `;` ends, and doesn't have it.
    fn lacks_semicolon(&self, statement: Node<'t>) -> bool {
        let mut last = statement;
        while matches!(
            last.kind(),
            "if_statement"
                | "else_clause"
                | "for_statement"
                | "for_in_statement"
                | "while_statement"
                | "labeled_statement"
        ) {
            let Some(next) = last_statement(&children(last)) else { break };
            last = next;
        }
        let ends = is_simple(last) || matches!(last.kind(), "lexical_declaration" | "variable_declaration");
        ends && !self.of(last).ends_with(';')
    }

    /// Turns an `if` that holds nothing but another `if` into one `&&` condition; the caret may be on either.
    fn join_if(&self, pos: usize) -> Option<Change> {
        let at = self.if_at(pos)?;
        let around = at.node.parent().and_then(|p| if p.kind() == "statement_block" { p.parent() } else { Some(p) });
        let around = around.filter(|p| p.kind() == "if_statement").and_then(|p| self.parts(p));
        [Some(at), around].into_iter().flatten().find_map(|outer| self.join(&outer))
    }

    fn join(&self, outer: &If<'t>) -> Option<Change> {
        let inner = self.nested_if(outer.body)?;
        let node = outer.node;
        if outer.otherwise.is_some() || inner.otherwise.is_some() || node.has_error() || self.misread(inner.condition) {
            return None;
        }
        let (left, right, body) = (outer.expression, inner.expression, inner.body);
        if loses_comment(node, &ranges(&[left, right, body])) {
            return None;
        }
        let parentheses = |operand: Node| {
            let or = operand.kind() == "binary_expression" && matches!(self.operator(operand), "||" | "??");
            if or || is_looser(operand) { ("(", ")") } else { ("", "") }
        };
        let ((left_open, left_close), (right_open, right_close)) = (parentheses(left), parentheses(right));
        let mut edits = vec![
            (outer.condition.start_byte()..left.start_byte(), format!("({left_open}")),
            (end(left)..right.start_byte(), format!("{left_close} && {right_open}")),
            (end(right)..end(inner.condition), format!("{right_close})")),
        ];
        let (base, indent) = (self.indent(node.start_byte()), self.indent(inner.node.start_byte()));
        if indent.starts_with(base) {
            edits.extend(
                self.line_starts(node, right.start_byte(), end(body))
                    .into_iter()
                    .filter(|at| *at < end(right) || *at > end(inner.condition))
                    .filter(|at| self.text[*at..].starts_with(indent))
                    .map(|at| (at + base.len()..at + indent.len(), String::new())),
            );
        }
        if end(body) < end(node) {
            // Without the brace after it, a line that starts with `(` or `[` could continue the statement.
            let open = self.lacks_semicolon(body) && !ends_statement(&self.text[end(node)..]);
            edits.push((end(body)..end(node), if open { ";".into() } else { String::new() }));
        }
        Some(Change { edits, caret: Caret::Stay })
    }

    /// The variables in `node`, with the names in `{ a }` and `[a] = b`.
    fn variables(&self, node: Node<'t>) -> HashSet<&'t str> {
        let mut names = HashSet::new();
        walk(node, &mut |n| {
            if matches!(
                n.kind(),
                "identifier"
                    | "shorthand_property_identifier"
                    | "shorthand_property_identifier_pattern"
                    | "this"
                    | "super"
            ) {
                names.insert(self.of(n));
            }
            true
        });
        names
    }

    /// Whether `user` has a variable that `setter` changes, as in `(n = f()) > n / 2`.
    fn uses_variable_set_in(&self, setter: Node<'t>, user: Node<'t>) -> bool {
        let used = self.variables(user);
        any(setter, |n| {
            let target = if is_assignment(n) {
                left(n)
            } else if n.kind() == "update_expression" || self.is_delete(n) {
                n.child_by_field_name("argument")
            } else {
                None
            };
            target.is_some_and(|t| !self.variables(t).is_disjoint(&used))
        })
    }

    /// Whether `insert` in place of `node` could be read as a part of the line above, which has no `;`.
    fn continues_line(&self, node: Node<'t>, insert: &str) -> bool {
        if !insert.starts_with(['(', '[', '`', '+', '-', '/', '<', '.']) {
            return false;
        }
        let mut statement = node;
        while statement.kind() != "expression_statement" {
            match statement.parent() {
                Some(p) if p.start_byte() == node.start_byte() => statement = p,
                _ => return false,
            }
        }
        let mut before = statement.prev_sibling();
        while let Some(comment) = before.filter(|n| is_comment(*n)) {
            before = comment.prev_sibling();
        }
        before.is_some_and(|b| !self.of(b).ends_with([';', '{']))
    }

    /// Whether the code may have more type arguments when the operands of `node` trade places around `middle`.
    fn adds_type_arguments(&self, node: Node<'t>, [first, last]: [Node<'t>; 2], middle: &str) -> bool {
        // What type arguments that start in one of the operands can reach across.
        let mut outer = node;
        while let Some(parent) = outer.parent() {
            outer = parent;
            let operation = is_assignment(parent)
                || is_cast(parent)
                || matches!(
                    parent.kind(),
                    "binary_expression" | "ternary_expression" | "sequence_expression" | "arrow_function"
                );
            if !operation {
                break;
            }
        }
        let start = self.text.ceil_char_boundary(node.start_byte().saturating_sub(500)).max(outer.start_byte());
        let to = self.text.floor_char_boundary(end(node) + 500).min(end(outer));
        let (before, after) = (&self.text[start..node.start_byte()], &self.text[end(node)..to]);
        let was = &self.text[end(first)..last.start_byte()];
        let (first, last) = (self.of(first), self.of(last));
        let had = type_argument_starts([before, first, was, last, after]);
        let moved = |part| match part {
            1 => 3,
            3 => 1,
            other => other,
        };
        type_argument_starts([before, last, middle, first, after])
            .iter()
            .any(|(part, at)| !had.contains(&(moved(*part), *at)))
    }

    /// Swaps the operands of the `a < b` at `pos`, which becomes `b > a`. Also the operators before and after.
    fn flip_comparison(&self, pos: usize) -> Option<(Change, &'static str, &'static str)> {
        let node = self.around(pos).into_iter().flatten().find_map(|token| {
            let mut node = token;
            loop {
                // Code of its own inside an operand: a caret there is not on the comparison around it.
                if matches!(node.kind(), "statement_block" | "arrow_function" | "class_body" | "jsx_expression") {
                    return None;
                }
                if node.kind() == "binary_expression" && swapped(self.operator(node)).is_some() {
                    return Some(node);
                }
                node = node.parent()?;
            }
        })?;
        let broken = |n: Option<Node>| n.is_some_and(|n| n.is_error());
        if node.has_error() || broken(node.next_sibling()) || broken(node.prev_sibling()) {
            return None;
        }
        let (first, last) = (left(node)?, right(node)?);
        // The grammar may read `a in b < c` as `a in (b < c)`, and `a < b!` as `(a < b)!`.
        let relational = |n: Node| {
            let operator = if n.kind() == "binary_expression" { self.operator(n) } else { "" };
            operator.starts_with(['<', '>', 'i']) && !matches!(operator, "<<" | ">>" | ">>>")
        };
        let parent = node.parent()?;
        if (relational(node) && relational(last))
            || (relational(parent) && relational(node) && right(parent)?.id() == node.id())
            || parent.kind() == "non_null_expression"
            || self.misread(node)
        {
            return None;
        }
        if self.uses_variable_set_in(first, last) || self.uses_variable_set_in(last, first) {
            return None;
        }
        let at = node.child_by_field_name("operator")?;
        let (operator, flipped) = swapped(self.of(at))?;

        // `a == b == c` is `(a == b) == c`, and the type of a cast may continue in what follows.
        let is_equality = |symbol: &str| symbol.starts_with(['!', '=']);
        let inner = self.operator(first);
        let chained = first.kind() == "binary_expression"
            && (swapped(inner).is_some() || matches!(inner, "in" | "instanceof"))
            && is_equality(inner) == is_equality(operator);
        let parenthesized = is_cast(first) || chained;

        let mut front = self.of(last).to_owned();
        if needs_parentheses_in_front(&front) {
            front = format!("({front})");
        }
        let mut back = self.of(first).to_owned();
        if parenthesized {
            back = format!("({back})");
        }
        let middle = format!(
            "{}{flipped}{}{}",
            &self.text[end(first)..at.start_byte()],
            &self.text[end(at)..last.start_byte()],
            if parenthesized { "(" } else { "" }
        );
        if self.continues_line(node, &front) || self.adds_type_arguments(node, [first, last], &middle) {
            return None;
        }
        // `return(a)===b`, and `a!` in front of `==`.
        if self.text[..node.start_byte()].ends_with(is_word) && front.starts_with(is_word) {
            front.insert(0, ' ');
        }
        if front.ends_with('!') && end(first) == at.start_byte() {
            front.push(' ');
        }
        if self.text[end(node)..].starts_with(is_word) {
            back.push(' ');
        }
        // The operands touch the operator in `a<b`, which stays an edit of its own only when it changes.
        let edits = vec![(range(first), front), (range(at), flipped.to_owned()), (range(last), back)];
        Some((Change { edits, caret: Caret::Stay }, operator, flipped))
    }

    /// Whether the code after `statement` never runs.
    fn leaves(&self, statement: Option<Node<'t>>) -> bool {
        let Some(statement) = statement else { return false };
        match statement.kind() {
            "return_statement" | "throw_statement" | "continue_statement" | "break_statement" => true,
            "statement_block" => self.leaves(last_statement(&inside(statement))),
            "if_statement" => self
                .parts(statement)
                .is_some_and(|p| p.otherwise.is_some_and(|e| self.leaves(Some(p.body)) && self.leaves(Some(e.body)))),
            _ => false,
        }
    }

    /// The names that `nodes` declare for the block they are in.
    fn declared(&self, nodes: &[Node<'t>]) -> HashSet<&'t str> {
        let mut names = HashSet::new();
        for node in nodes {
            let mut node = *node;
            while node.kind() == "labeled_statement" {
                let Some(body) = node.child_by_field_name("body") else { break };
                node = body;
            }
            match node.kind() {
                "lexical_declaration" => {
                    for declarator in children(node).into_iter().filter(|n| n.kind() == "variable_declarator") {
                        if let Some(name) = declarator.child_by_field_name("name") {
                            self.bound(name, &mut names);
                        }
                    }
                }
                "ambient_declaration" => names.extend(self.declared(&children(node))),
                "variable_declaration" => {}
                kind if kind.ends_with("_declaration") => {
                    names.extend(node.child_by_field_name("name").map(|n| self.of(n)));
                }
                _ => {}
            }
        }
        names
    }

    /// The names the pattern `node` binds.
    fn bound(&self, node: Node<'t>, names: &mut HashSet<&'t str>) {
        walk(node, &mut |n| match n.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                names.insert(self.of(n));
                true
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = left(n) {
                    self.bound(left, names);
                }
                false
            }
            "computed_property_name" => false,
            _ => true,
        });
    }

    fn mentions(&self, nodes: &[Node<'t>], names: &HashSet<&'t str>) -> bool {
        !names.is_empty()
            && nodes.iter().any(|node| {
                any(*node, |n| {
                    matches!(
                        n.kind(),
                        "identifier"
                            | "type_identifier"
                            | "shorthand_property_identifier"
                            | "shorthand_property_identifier_pattern"
                    ) && names.contains(self.of(n))
                })
            })
    }

    /// `nodes` on lines indented by `indent`, with the blank lines between them.
    fn placed_all(&self, nodes: &[Node<'t>], indent: &str) -> String {
        let mut text = String::new();
        for (i, node) in nodes.iter().enumerate() {
            let gap = if i == 0 { "\n" } else { &self.text[end(nodes[i - 1])..node.start_byte()] };
            let space = &gap[gap.trim_end().len()..];
            if space == gap && !gap.contains('\n') {
                text.push_str(gap);
            } else {
                text.push_str(if space.matches('\n').count() > 1 { "\n\n" } else { "\n" });
                text.push_str(indent);
            }
            text.push_str(&self.reindented(*node, self.indent(node.start_byte()), indent));
        }
        text
    }

    /// The labels of a `switch` with the code they run, or none when one falls through to the next.
    fn groups(&self, body: Node<'t>) -> Option<Vec<Group<'t>>> {
        let mut groups = vec![Group::default()];
        for item in inside(body) {
            if is_comment(item) {
                groups.last_mut()?.body.push(item);
                continue;
            }
            let parts = children(item);
            let colon = parts.iter().position(|n| n.kind() == ":")?;
            let mut group = groups.last_mut()?;
            if let Some(last) = last_statement(&group.body) {
                // Comments on the lines above a label are about that label.
                let line = self.line_end(end(last));
                let (own, above) = std::mem::take(&mut group.body).into_iter().partition(|n| n.start_byte() <= line);
                group.body = own;
                groups.push(Group { body: above, ..Group::default() });
                group = groups.last_mut()?;
            }
            if parts[..colon].iter().any(|n| any(*n, is_comment)) {
                return None;
            }
            match item.kind() {
                "switch_case" => group.values.push(item.child_by_field_name("value")?),
                "switch_default" => group.is_default = true,
                _ => return None,
            }
            group.body.extend(&parts[colon + 1..]);
        }
        if groups.iter().filter(|g| g.is_default).count() > 1 {
            return None;
        }
        let count = groups.len();
        for (i, group) in groups.iter_mut().enumerate() {
            group.names = self.declared(&group.body);
            let mut ends = without_break(&mut group.body);
            let statements: Vec<_> = group.body.iter().filter(|n| !is_comment(**n)).copied().collect();
            if let [block] = statements[..]
                && block.kind() == "statement_block"
            {
                let body = std::mem::take(&mut group.body);
                group.body =
                    body.into_iter().flat_map(|n| if n.id() == block.id() { inside(n) } else { vec![n] }).collect();
                ends |= without_break(&mut group.body);
            }
            if !ends && i + 1 < count && !self.leaves(last_statement(&group.body)) {
                return None;
            }
            if breaks_out(&group.body) {
                return None;
            }
        }
        Some(groups)
    }

    /// Whether `statement` is in a list of statements, where another can take its place.
    fn in_list(&self, statement: Node<'t>) -> bool {
        statement.parent().is_some_and(is_list) && self.holds_statements(statement)
    }

    fn switch_to_if(&self, pos: usize) -> Option<Change> {
        let (node, parentheses) = self.statement_at(pos, "switch_statement")?;
        if !self.in_list(node) {
            return None;
        }
        let groups = self.groups(node.child_by_field_name("body")?)?;
        let subject = content(parentheses)?;
        let default = groups.iter().position(|g| g.is_default);
        let branches: Vec<_> = groups.iter().filter(|g| !g.is_default).collect();
        let tests: Vec<_> = branches.iter().flat_map(|g| g.values.iter().copied()).collect();
        let unused = default.map_or(&[][..], |i| &groups[i].values);
        if tests.is_empty() || unused.iter().any(|v| self.has_effects(*v)) {
            return None;
        }
        // A later `case` with the same value as one next to `default` would run instead.
        if !unused.is_empty() && default != Some(groups.len() - 1) {
            return None;
        }
        // The `if` evaluates the subject again for every test.
        if tests.len() > 1 && tests.iter().chain([&subject]).any(|v| self.has_effects(*v)) {
            return None;
        }
        // All of a `switch` is one block, each branch of an `if` is its own.
        for (i, group) in groups.iter().enumerate() {
            let mut elsewhere: Vec<_> = tests.iter().chain(unused).copied().collect();
            elsewhere
                .extend(groups.iter().enumerate().filter(|(j, _)| *j != i).flat_map(|(_, g)| g.body.iter().copied()));
            if self.mentions(&elsewhere, &group.names) {
                return None;
            }
        }
        let mut kept: Vec<_> = groups.iter().flat_map(|g| g.body.iter().copied()).collect();
        kept.push(subject);
        if loses_comment(node, &ranges(&kept)) {
            return None;
        }

        let operand = |value: Node| {
            let bare = match value.kind() {
                "binary_expression" => matches!(self.operator(value), "+" | "-" | "*" | "/" | "%" | "**"),
                "identifier"
                | "undefined"
                | "member_expression"
                | "subscript_expression"
                | "call_expression"
                | "parenthesized_expression"
                | "unary_expression"
                | "await_expression"
                | "template_string"
                | "string"
                | "number"
                | "true"
                | "false"
                | "null"
                | "this" => true,
                _ => false,
            };
            if bare { self.of(value).to_owned() } else { format!("({})", self.of(value)) }
        };
        let is_true = subject.kind() == "true";
        let test = |value: &Node<'t>| {
            if is_true && self.is_boolean(*value, false) {
                self.of(*value).to_owned()
            } else {
                format!("{} === {}", operand(subject), operand(*value))
            }
        };
        let indent = self.indent(node.start_byte());
        let inner = format!("{indent}{}", self.unit);
        let block = |body: &[Node<'t>]| format!("{{{}\n{indent}}}", self.placed_all(body, &inner));
        let mut parts: Vec<_> = branches
            .iter()
            .map(|g| {
                let tests: Vec<_> = g.values.iter().map(test).collect();
                format!("if ({}) {}", tests.join(" || "), block(&g.body))
            })
            .collect();
        if let Some(i) = default.filter(|i| !groups[*i].body.is_empty()) {
            parts.push(block(&groups[i].body));
        }
        let caret = Caret::At(node.start_byte());
        Some(Change { edits: vec![(range(node), parts.join(" else "))], caret })
    }

    /// The sides of every `===` in `a === b || a === c`, or none when `condition` has anything else.
    fn comparisons(&self, condition: Node<'t>) -> Option<Vec<[Node<'t>; 2]>> {
        let condition = without_parentheses(condition);
        if condition.kind() != "binary_expression" {
            return None;
        }
        let (left, right) = (left(condition)?, right(condition)?);
        match self.operator(condition) {
            "||" => {
                let mut all = self.comparisons(left)?;
                all.extend(self.comparisons(right)?);
                Some(all)
            }
            "===" => Some(vec![[left, right]]),
            _ => None,
        }
    }

    /// An `if` whose conditions compare one expression.
    fn if_to_switch(&self, pos: usize) -> Option<Change> {
        let node = self.if_at(pos)?.node;
        if !self.in_list(node) {
            return None;
        }
        let mut branches = Vec::new();
        let mut otherwise = Some(node);
        while let Some(statement) = otherwise.filter(|n| n.kind() == "if_statement") {
            let parts = self.parts(statement)?;
            branches.push((self.comparisons(parts.condition)?, parts.body));
            otherwise = parts.otherwise.map(|e| e.body);
        }
        let all: Vec<_> = branches.iter().flat_map(|(c, _)| c.iter().copied()).collect();
        let subject = all[0].into_iter().map(|side| (side.kind(), self.of(side))).find(|(kind, text)| {
            !matches!(*kind, "string" | "number" | "true" | "false" | "null")
                && all.iter().all(|sides| sides.iter().any(|side| self.of(*side) == *text))
        });
        let (_, subject) = subject?;
        // The `switch` evaluates the subject once.
        if all.len() < 2 || all.iter().flatten().any(|side| self.has_effects(*side)) {
            return None;
        }
        let bodies: Vec<_> = branches.iter().map(|(_, body)| *body).chain(otherwise).collect();
        // A `break` for the loop around the `if` would end the `switch`.
        if breaks_out(&bodies) || loses_comment(node, &ranges(&bodies)) {
            return None;
        }

        let outer = self.indent(node.start_byte());
        let label_indent = format!("{outer}{}", self.unit);
        let inner = format!("{label_indent}{}", self.unit);
        let clause = |labels: &[String], body: Node<'t>| {
            let nodes = if body.kind() == "statement_block" { inside(body) } else { vec![body] };
            let last = last_statement(&nodes);
            let mut code = self.placed_all(&nodes, &inner);
            if !self.leaves(last) {
                let end = if last.is_some_and(|n| !self.of(n).ends_with([';', '}'])) { "break" } else { "break;" };
                code += &format!("\n{inner}{end}");
            }
            let labels: String = labels.iter().map(|label| format!("\n{label_indent}{label}:")).collect();
            if self.declared(&nodes).is_empty() {
                labels + &code
            } else {
                format!("{labels} {{{code}\n{label_indent}}}")
            }
        };
        let mut clauses = String::new();
        for (comparisons, body) in &branches {
            let labels: Vec<_> = comparisons
                .iter()
                .map(|[a, b]| format!("case {}", self.of(if self.of(*a) == subject { *b } else { *a })))
                .collect();
            clauses += &clause(&labels, *body);
        }
        if let Some(body) = otherwise.filter(|n| n.kind() != "statement_block" || !inside(*n).is_empty()) {
            clauses += &clause(&["default".into()], body);
        }
        let insert = format!("switch ({subject}) {{{clauses}\n{outer}}}");
        Some(Change { edits: vec![(range(node), insert)], caret: Caret::At(node.start_byte()) })
    }
}

fn is_break(node: Node) -> bool {
    node.kind() == "break_statement" && node.child_by_field_name("label").is_none()
}

/// Takes the `break` at the end of `body` away; whether there was one.
fn without_break(body: &mut Vec<Node>) -> bool {
    match body.iter().rposition(|n| !is_comment(*n)) {
        Some(i) if is_break(body[i]) => {
            body.remove(i);
            true
        }
        _ => false,
    }
}

/// Whether one of `nodes` has a `break` that ends the statement around them.
fn breaks_out(nodes: &[Node]) -> bool {
    let mut found = false;
    for node in nodes {
        walk(*node, &mut |n| {
            found |= is_break(n);
            // What an unlabeled `break` ends, and functions, which none leaves.
            !matches!(
                n.kind(),
                "for_statement"
                    | "for_in_statement"
                    | "while_statement"
                    | "do_statement"
                    | "switch_statement"
                    | "arrow_function"
                    | "method_definition"
            ) && !n.kind().contains("function")
                && !n.kind().starts_with("class")
        });
    }
    found
}

/// Whether `code`, which follows a `<`, starts with type arguments and a call: `a < b, c > (d)` calls `a`.
fn are_type_arguments(code: &str) -> bool {
    let (mut angles, mut brackets) = (1, 0);
    let mut chars = code.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '=' if code[at + 1..].starts_with('>') => {
                chars.next();
            }
            '&' if code[at + 1..].starts_with('&') => return false,
            '|' if code[at + 1..].starts_with('|') => return false,
            '(' | '[' | '{' => brackets += 1,
            ')' | ']' | '}' => {
                brackets -= 1;
                if brackets < 0 {
                    return false;
                }
            }
            '<' if brackets == 0 => angles += 1,
            '>' if brackets == 0 => {
                angles -= 1;
                if angles == 0 {
                    let after = &code[at + 1..];
                    let next = after.trim_start();
                    return next.starts_with(['(', '`']) || after[..after.len() - next.len()].contains('\n');
                }
            }
            '<' | '>' => {}
            // Can't be a part of type arguments.
            c if c.is_ascii()
                && !c.is_ascii_alphanumeric()
                && !c.is_ascii_whitespace()
                && !"_$.,:\"'`&|!-".contains(c) =>
            {
                return false;
            }
            _ => {}
        }
    }
    false
}

/// Which `<` in the code made of `parts` could start type arguments, as the part and the offset in it.
fn type_argument_starts(parts: [&str; 5]) -> HashSet<(usize, usize)> {
    let code = parts.map(without_comments);
    let mut starts = HashSet::new();
    for (i, part) in code.iter().enumerate() {
        let after = code[i + 1..].concat();
        for (at, _) in part.match_indices('<') {
            if are_type_arguments(&format!("{}{after}", &part[at + 1..])) {
                starts.insert((i, at));
            }
        }
    }
    starts
}

/// `code` with a space for each comment.
fn without_comments(code: &str) -> String {
    let mut out = String::new();
    let mut rest = code;
    while let Some(at) = rest.find("/*").into_iter().chain(rest.find("//")).min() {
        out.push_str(&rest[..at]);
        out.push(' ');
        let end = if rest[at..].starts_with("//") {
            rest[at..].find('\n').map(|i| at + i)
        } else {
            rest[at + 2..].find("*/").map(|i| at + i + 4)
        };
        rest = end.map_or("", |end| &rest[end..]);
    }
    out + rest
}

#[cfg(test)]
mod tests;
