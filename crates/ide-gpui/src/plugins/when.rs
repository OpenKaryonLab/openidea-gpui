//! `when` clauses of plugin declarations. `ide_extension::when` checked their syntax when the plugin loaded; this
//! evaluates them over the window's facts. Grammar:
//! `or := and ("||" and)*`, `and := unary ("&&" unary)*`, `unary := "!" unary | "(" or ")" | key (("==" | "!=") value)?`.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// What a window knows, by context key (`editorLangId`, `resourceExtname`, a plugin's own keys).
pub type Facts = BTreeMap<String, Value>;

/// The folder `workspaceContains:<path>` looks in.
pub const PROJECT_ROOT: &str = "projectRoot";
const CONTAINS: &str = "workspaceContains:";

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Op(&'static str),
}

const OPS: [&str; 7] = ["&&", "||", "==", "!=", "!", "(", ")"];

fn tokens(src: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = src.trim_start();
    while let Some(c) = rest.chars().next() {
        if let Some(op) = OPS.iter().find(|op| rest.starts_with(**op)) {
            out.push(Token::Op(op));
            rest = &rest[op.len()..];
        } else if c == '\'' || c == '"' {
            let end = rest[1..].find(c)? + 1;
            out.push(Token::Text(rest[1..end].to_owned()));
            rest = &rest[end + 1..];
        } else {
            let word = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-' | ':' | '/');
            let len = rest.find(|ch: char| !word(ch)).unwrap_or(rest.len());
            if len == 0 {
                return None;
            }
            out.push(Token::Word(rest[..len].to_owned()));
            rest = &rest[len..];
        }
        rest = rest.trim_start();
    }
    Some(out)
}

struct Parser<'a> {
    tokens: &'a [Token],
    facts: &'a Facts,
}

impl Parser<'_> {
    fn contains(&self, path: &str) -> bool {
        let root = self.facts.get(PROJECT_ROOT).and_then(Value::as_str);
        root.is_some_and(|root| Path::new(root).join(path).exists())
    }

    fn eat(&mut self, op: &str) -> bool {
        let hit = matches!(self.tokens.first(), Some(Token::Op(o)) if *o == op);
        if hit {
            self.tokens = &self.tokens[1..];
        }
        hit
    }

    fn next(&mut self) -> Option<Token> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(first.clone())
    }

    fn or(&mut self) -> Option<bool> {
        let mut value = self.and()?;
        while self.eat("||") {
            value |= self.and()?;
        }
        Some(value)
    }

    fn and(&mut self) -> Option<bool> {
        let mut value = self.unary()?;
        while self.eat("&&") {
            value &= self.unary()?;
        }
        Some(value)
    }

    fn unary(&mut self) -> Option<bool> {
        if self.eat("!") {
            return self.unary().map(|v| !v);
        }
        if self.eat("(") {
            let value = self.or()?;
            return self.eat(")").then_some(value);
        }
        let (Token::Word(key) | Token::Text(key)) = self.next()? else { return None };
        let contains = key.strip_prefix(CONTAINS).map(|path| Value::Bool(self.contains(path)));
        let fact = contains.as_ref().or_else(|| self.facts.get(&key)).unwrap_or(&Value::Null);
        let equal = match (self.eat("=="), self.eat("!=")) {
            (true, _) => true,
            (_, true) => false,
            _ => return Some(truthy(fact)),
        };
        let wanted = match self.next()? {
            Token::Text(text) => Value::String(text),
            Token::Word(word) => literal(&word),
            Token::Op(_) => return None,
        };
        Some(same(fact, &wanted) == equal)
    }
}

fn literal(word: &str) -> Value {
    match word {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => word.parse::<f64>().map(Value::from).unwrap_or_else(|_| Value::String(word.to_owned())),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Whether `clause` holds; an absent clause always does, a broken one never.
pub fn holds(clause: Option<&str>, facts: &Facts) -> bool {
    let Some(clause) = clause.filter(|c| !c.trim().is_empty()) else { return true };
    let Some(tokens) = tokens(clause) else { return false };
    let mut parser = Parser { tokens: &tokens, facts };
    parser.or().is_some_and(|value| value && parser.tokens.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn clauses_follow_the_windows_facts() {
        let facts = Facts::from([
            ("editorLangId".to_owned(), Value::from("rust")),
            ("resourceIsDir".to_owned(), Value::Bool(false)),
            ("resourceSelectionCount".to_owned(), Value::from(2)),
            ("acme.ready".to_owned(), Value::Bool(true)),
        ]);
        let yes = |c: &str| assert!(holds(Some(c), &facts), "{c}");
        let no = |c: &str| assert!(!holds(Some(c), &facts), "{c}");
        assert!(holds(None, &facts) && holds(Some(" "), &facts));
        yes("editorLangId == rust");
        yes("editorLangId == 'rust' && !resourceIsDir");
        yes("(missing || acme.ready) && resourceSelectionCount == 2");
        yes("editorLangId != go");
        yes("resourceIsDir == false");
        no("missing");
        no("missing == false");
        no("editorLangId == go || resourceIsDir");
        no("!acme.ready");
        no("(acme.ready");
        no("acme.ready resourceIsDir");
    }

    #[test]
    fn a_clause_can_ask_for_a_file_of_the_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".config")).unwrap();
        std::fs::write(dir.path().join(".config/app.json"), "{}").unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let facts = Facts::from([(PROJECT_ROOT.to_owned(), Value::String(root))]);
        assert!(holds(Some("workspaceContains:.config/app.json"), &facts));
        assert!(holds(Some("!workspaceContains:pom.xml"), &facts));
        assert!(!holds(Some("workspaceContains:.config/app.json"), &Facts::new()), "no project is open");
    }
}
