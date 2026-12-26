//! The shell command at the caret as one line, for an explanation of it: with its pipeline and `&&` / `||` list,
//! without comments, line continuations and the text of here-documents.

use super::rewrites::all_children;
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Node;

/// explainshell.com cuts off the rest of a longer command.
const MAX_COMMAND: usize = 1000;

impl Syntax {
    /// The selected command, or the one an empty `selection` touches. `None` for what cannot be explained on one line:
    /// text with line breaks in it, arithmetic, arrays, tests and compound commands.
    pub fn shell_command(&self, lang: &LanguageId, text: &str, selection: Range<usize>) -> Option<String> {
        self.analyze(lang, text, |g, tree, text| {
            if g.spec.name != "bash" {
                return None;
            }
            let command = if selection.is_empty() {
                line_of(at(tree.root_node(), selection.start)?, text)
            } else {
                let selected = text.get(selection.clone())?.trim();
                let start = selection.start + text[selection.clone()].find(selected)?;
                let whole = selected.contains('\n').then(|| at(tree.root_node(), start)).flatten();
                match whole.filter(|n| n.byte_range() == (start..start + selected.len())) {
                    Some(node) => line_of(node, text),
                    None => selected.to_owned(),
                }
            };
            let fits = !command.is_empty() && command.encode_utf16().count() <= MAX_COMMAND;
            (fits && !command.contains('\n') && !command.contains("$((")).then_some(command)
        })
    }
}

/// The outermost plain command around `at`.
fn at(root: Node, at: usize) -> Option<Node> {
    let mut node = root;
    loop {
        if is_plain(node) {
            return Some(node);
        }
        // Between two commands the caret belongs to the one it touches.
        node = all_children(node)
            .into_iter()
            .filter(|n| n.is_named() && n.kind() != "comment" && n.start_byte() <= at && at <= n.end_byte())
            .max_by_key(|n| (is_plain(*n) || !is_word(*n), n.byte_range().len()))?;
    }
}

fn is_word(node: Node) -> bool {
    matches!(node.kind(), "word" | "variable_name" | "test_operator")
}

fn joins(node: Node) -> bool {
    matches!(node.kind(), "list" | "pipeline" | "redirected_statement" | "negated_command")
}

fn is_plain(node: Node) -> bool {
    match node.kind() {
        "command" | "declaration_command" | "unset_command" => !all_children(node).iter().any(has_array),
        "variable_assignment" => !has_array(&node),
        "test_command" => node.child(0).is_some_and(|open| open.kind() == "["),
        _ if joins(node) => {
            !node.has_error()
                && all_children(node)
                    .into_iter()
                    .all(|n| !n.is_named() || n.kind() == "comment" || n.kind().ends_with("redirect") || is_plain(n))
        }
        _ => false,
    }
}

fn has_array(node: &Node) -> bool {
    node.kind() == "variable_assignment" && all_children(*node).iter().any(|n| n.kind() == "array")
}

/// The words of `node` in order; what is between them keeps its blanks and loses its line breaks.
fn line_of(node: Node, text: &str) -> String {
    let mut words = Vec::new();
    collect(node, &mut words);
    let mut line = String::new();
    let mut end = node.start_byte();
    for word in words {
        let gap = &text[end..word.start];
        line += match gap {
            "\\\n" | "\\\r\n" => "",
            gap if gap.contains('\n') => " ",
            gap => gap,
        };
        line += &text[word.clone()];
        end = word.end;
    }
    line
}

fn collect(node: Node, words: &mut Vec<Range<usize>>) {
    for child in all_children(node) {
        match child.kind() {
            "comment" | "heredoc_body" | "heredoc_end" => {}
            "heredoc_redirect" | "command" | "declaration_command" | "unset_command" => collect(child, words),
            _ if joins(child) => collect(child, words),
            _ => words.push(child.byte_range()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command between two `^`, or at one.
    fn explained(marked: &str) -> Option<String> {
        let mut parts = marked.split('^');
        let (before, selected) = (parts.next().unwrap(), parts.next().unwrap());
        let after = parts.next();
        let text = [before, selected, after.unwrap_or_default()].concat();
        let end = before.len() + if after.is_some() { selected.len() } else { 0 };
        Syntax::new().shell_command(&LanguageId::new("shellscript"), &text, before.len()..end)
    }

    #[test]
    fn the_command_the_caret_touches() {
        for (marked, command) in [
            ("ls\ntar -xzf 'a b.tgz' | gr^ep é+1 && x=%20 # all\n", Some("tar -xzf 'a b.tgz' | grep é+1 && x=%20")),
            ("^ls; pwd", Some("ls")),
            ("ls^; pwd", Some("ls")),
            ("ls;^ pwd", None),
            ("ls # no^te", None),
            ("curl \\\n  -s^ \\\n  -L x", Some("curl -s -L x")),
            ("if ^true; then ls -l; fi", Some("true")),
            ("if true; then ls^ -l; fi", Some("ls -l")),
            ("for f in *; do\n  rm -r^f \"$f\" 2>/dev/null\ndone", Some("rm -rf \"$f\" 2>/dev/null")),
            ("f() {\n  echo $(date ^+%s)\n}", Some("echo $(date +%s)")),
            ("ls |\n  gr^ep a", Some("ls | grep a")),
            ("cat^ <<EOF | wc\nhi\nEOF\n", Some("cat <<EOF | wc")),
            ("ls^ && if a; then b; fi", Some("ls")),
            ("echo \"a\n^b\"", None),
            ("[[ -f ^a ]]", None),
            ("a=(^b c)", None),
            ("shift ^$((OPTIND - 1))", None),
        ] {
            assert_eq!(explained(marked).as_deref(), command, "{marked}");
        }
        assert_eq!(explained(&format!("ec^ho {}", "a".repeat(995))).unwrap().len(), 1000);
        assert_eq!(explained(&format!("ec^ho {}", "a".repeat(996))), None);
        assert_eq!(Syntax::new().shell_command(&LanguageId::new("python"), "ls", 0..0), None);
    }

    #[test]
    fn the_selected_command_on_one_line() {
        for (marked, command) in [
            ("ls | ^grep a ^| wc", Some("grep a")),
            ("^for x in a; do ls; done^", Some("for x in a; do ls; done")),
            ("^curl \\\n  -s x\n^pwd", Some("curl -s x")),
            ("^ls\npwd^", None),
            ("^for x in a; do\n  ls\ndone^", None),
            ("ls^  ^", None),
            ("^echo \"$((1 + 2))\"^", None),
        ] {
            assert_eq!(explained(marked).as_deref(), command, "{marked}");
        }
    }
}
