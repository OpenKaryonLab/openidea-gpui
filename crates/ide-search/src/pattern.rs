//! IDEA-style scope patterns for custom (named) scopes:
//! `file:src//*.ts&&!file:*test*`, `file:*.rs||file:docs//*`, `!(file:gen//*)`.
//!
//! A term is `file:<glob>` (the `file:` prefix and a `[module]` qualifier are
//! optional); `//` means "any depth" (`src//*` = `src/**/*`), a trailing `/`
//! means everything below. Globs without a `/` match the file name, others the
//! project-relative path, like [`crate::FileMask`]. Terms combine with `!`,
//! `&&`, `||` (in that precedence) and parentheses.
//!
//! `src:com.acme..*` and `test:com.acme..*` match the package and name of a file in a source or test
//! root, with `.` for `/`; `$Name` stands for the scope of that name. Both need a [`ScopeContext`].

use globset::{GlobBuilder, GlobMatcher};
use ide_core::{IdeError, IdeResult};

#[derive(Debug)]
pub struct ScopePattern(Node);

/// What the terms about source roots and other scopes are matched against. `()` knows neither.
pub trait ScopeContext {
    /// Whether the file is in the scope called `name`.
    fn in_scope(&self, name: &str) -> bool;
    /// The file's path in its source root and whether that is a test root; `None` in no root.
    fn in_root(&self) -> Option<(&str, bool)>;
}

impl ScopeContext for () {
    fn in_scope(&self, _: &str) -> bool {
        false
    }

    fn in_root(&self) -> Option<(&str, bool)> {
        None
    }
}

#[derive(Debug)]
enum Node {
    Glob { glob: GlobMatcher, by_name: bool },
    Package { glob: GlobMatcher, test: bool },
    Scope(String),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
}

impl ScopePattern {
    pub fn parse(source: &str) -> IdeResult<Self> {
        let mut p = Parser { s: source, pos: 0 };
        p.skip_ws();
        if p.at_end() {
            return Err(IdeError::invalid("Empty scope pattern"));
        }
        let node = p.or()?;
        p.skip_ws();
        if !p.at_end() {
            return Err(p.error("Unexpected input"));
        }
        Ok(Self(node))
    }

    /// `rel_path` is project-relative and `/`-separated.
    pub fn matches(&self, rel_path: &str) -> bool {
        self.matches_in(Some(rel_path), &())
    }

    /// `rel_path` is `None` for a file outside the project. There a term has to match it: `!$Tests` alone does not take
    /// in every other file of the disk.
    pub fn matches_in(&self, rel_path: Option<&str>, context: &dyn ScopeContext) -> bool {
        (rel_path.is_some() || self.0.any_term(context)) && self.0.matches(rel_path, context)
    }
}

impl Node {
    fn matches(&self, rel: Option<&str>, context: &dyn ScopeContext) -> bool {
        match self {
            Self::Glob { glob, by_name } => {
                rel.is_some_and(|rel| glob.is_match(if *by_name { rel.rsplit('/').next().unwrap_or(rel) } else { rel }))
            }
            Self::Package { glob, test } => context.in_root().is_some_and(|(path, in_test)| {
                let name = path.rfind('/').map_or(0, |i| i + 1);
                let end = path[name..].rfind('.').filter(|&i| i > 0).map_or(path.len(), |i| name + i);
                in_test == *test && glob.is_match(path[..end].replace('.', "/"))
            }),
            Self::Scope(name) => context.in_scope(name),
            Self::Not(n) => !n.matches(rel, context),
            Self::And(all) => all.iter().all(|n| n.matches(rel, context)),
            Self::Or(any) => any.iter().any(|n| n.matches(rel, context)),
        }
    }

    fn any_term(&self, context: &dyn ScopeContext) -> bool {
        match self {
            Self::Not(n) => n.any_term(context),
            Self::And(all) | Self::Or(all) => all.iter().any(|n| n.any_term(context)),
            term => term.matches(None, context),
        }
    }
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.s[self.pos..]
    }

    fn at_end(&self) -> bool {
        self.pos >= self.s.len()
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
    }

    fn eat(&mut self, token: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(token) {
            self.pos += token.len();
            true
        } else {
            false
        }
    }

    fn error(&self, what: &str) -> IdeError {
        IdeError::invalid(format!("{what} at column {} of the scope pattern", self.s[..self.pos].chars().count() + 1))
    }

    fn or(&mut self) -> IdeResult<Node> {
        let mut items = vec![self.and()?];
        while self.eat("||") {
            items.push(self.and()?);
        }
        Ok(if items.len() == 1 { items.remove(0) } else { Node::Or(items) })
    }

    fn and(&mut self) -> IdeResult<Node> {
        let mut items = vec![self.unary()?];
        while self.eat("&&") {
            items.push(self.unary()?);
        }
        Ok(if items.len() == 1 { items.remove(0) } else { Node::And(items) })
    }

    fn unary(&mut self) -> IdeResult<Node> {
        if self.eat("!") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        if self.eat("(") {
            let node = self.or()?;
            if !self.eat(")") {
                return Err(self.error("Missing `)`"));
            }
            return Ok(node);
        }
        self.term()
    }

    fn term(&mut self) -> IdeResult<Node> {
        self.skip_ws();
        let rest = self.rest();
        if let Some(name) = rest.strip_prefix('$') {
            // Only an operator can follow, so a name may have spaces.
            let end = name.find(['(', ')', '|', '&', '!']).unwrap_or(name.len());
            let name = name[..end].trim().to_owned();
            if name.is_empty() {
                return Err(self.error("Expected a scope name"));
            }
            self.pos += 1 + end;
            return Ok(Node::Scope(name));
        }
        let end = ["&&", "||", ")"].iter().filter_map(|t| rest.find(t)).min().unwrap_or(rest.len());
        let raw = rest[..end].trim();
        if raw.is_empty() {
            return Err(self.error("Expected a file pattern"));
        }
        if let Some((test, package)) = package(raw) {
            if package.is_empty() || package.contains(['/', ' ']) {
                return Err(self.error("Expected a package pattern"));
            }
            let glob = matcher(&package.replace('.', "/").replace("//", "/**/"), package)?;
            self.pos += end;
            return Ok(Node::Package { glob, test });
        }
        let glob = strip_prefix(raw, "file").unwrap_or(raw);
        if glob.is_empty() {
            return Err(self.error("Expected a file pattern"));
        }
        let node = glob_node(glob)?;
        self.pos += end;
        Ok(node)
    }
}

/// `file:x`, `file[module]:x` → `x`.
fn strip_prefix<'a>(term: &'a str, kind: &str) -> Option<&'a str> {
    let rest = term.strip_prefix(kind)?;
    let rest = match rest.strip_prefix('[') {
        Some(r) => &r[r.find(']')? + 1..],
        None => rest,
    };
    rest.strip_prefix(':').map(str::trim)
}

/// Whether a `src:x` or `test:x` term is about tests, and its `x`.
fn package(term: &str) -> Option<(bool, &str)> {
    strip_prefix(term, "src").map(|p| (false, p)).or_else(|| Some((true, strip_prefix(term, "test")?)))
}

fn glob_node(pattern: &str) -> IdeResult<Node> {
    let mut glob = pattern.trim_start_matches("./").replace("//", "/**/");
    if glob.ends_with('/') {
        glob.push_str("**");
    }
    let by_name = !glob.contains('/');
    let glob = if by_name { glob } else { glob.trim_start_matches('/').to_owned() };
    Ok(Node::Glob { glob: matcher(&glob, pattern)?, by_name })
}

fn matcher(glob: &str, pattern: &str) -> IdeResult<GlobMatcher> {
    Ok(GlobBuilder::new(glob)
        .literal_separator(true)
        .backslash_escape(true)
        .case_insensitive(cfg!(any(target_os = "macos", target_os = "windows")))
        .build()
        .map_err(|e| IdeError::invalid(format!("Invalid file pattern `{pattern}`: {}", e.kind())))?
        .compile_matcher())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ScopePattern {
        ScopePattern::parse(s).unwrap()
    }

    #[test]
    fn idea_recursive_directory_globs() {
        let s = p("file:src//*.ts");
        assert!(s.matches("src/a.ts"));
        assert!(s.matches("src/x/y/a.ts"));
        assert!(!s.matches("lib/a.ts"));
        assert!(!s.matches("src/a.rs"));
        assert!(p("src/").matches("src/deep/a.rs"));
        assert!(!p("file:src/*").matches("src/deep/a.rs"));
    }

    #[test]
    fn names_operators_and_grouping() {
        let s = p("file:src//*&&!file:*test*");
        assert!(s.matches("src/main.rs"));
        assert!(!s.matches("src/main_test.rs"));
        let s = p("*.md || file[app]:docs//*");
        assert!(s.matches("README.md"));
        assert!(s.matches("docs/x/y.txt"));
        assert!(!s.matches("src/a.rs"));
        let s = p("!(file:gen//* || *.lock) && *.*");
        assert!(s.matches("src/a.rs"));
        assert!(!s.matches("gen/a.rs"));
        assert!(!s.matches("Cargo.lock"));
    }

    /// A file in a root, with every scope but `Tests` holding it.
    struct In(&'static str, bool);

    impl ScopeContext for In {
        fn in_scope(&self, name: &str) -> bool {
            name != "Tests"
        }

        fn in_root(&self) -> Option<(&str, bool)> {
            Some((self.0, self.1))
        }
    }

    #[test]
    fn package_patterns_match_the_package_and_name_in_a_root() {
        let has = |pattern: &str, path: &'static str| p(pattern).matches_in(Some("x"), &In(path, false));
        assert!(has("src:com.acme.*", "com/acme/App.java"));
        assert!(!has("src:com.acme.*", "com/acme/api/Client.java"));
        assert!(has("src:com.acme..*", "com/acme/App.java"));
        assert!(has("src:com.acme..*", "com/acme/api/v1/Client.java"));
        assert!(!has("src:com.acme..*", "com/acmex/App.java"));
        assert!(has("src:com.acme.App", "com/acme/App.java"));
        assert!(has("src:*..*Service", "com/acme/api/UserService.java"));
        assert!(has("src:App", "App.java") && !has("src:App", "com/App.java"));
        assert!(has("src[web]:api.user.service", "api/user.service.ts"), "only the last extension goes");
        assert!(!has("test:com.acme..*", "com/acme/App.java"));
        assert!(p("test:com.acme..*").matches_in(Some("x"), &In("com/acme/AppTest.java", true)));
        assert!(!p("src:com..*").matches("com/acme/App.java"), "nothing is known about roots");
    }

    #[test]
    fn a_name_stands_for_the_scope() {
        let file = In("a", false);
        assert!(p("$My Docs && !$Tests").matches_in(Some("a"), &file));
        assert!(!p("$Tests||file:b").matches_in(Some("a"), &file));
        assert!(p("$Other && !file:*.md").matches_in(None, &file));
        assert!(!p("!$Tests").matches_in(None, &file), "outside the project a term has to match");
    }

    #[test]
    fn errors() {
        for bad in ["", "  ", "file:", "a &&", "(a", "a)", "file:a[", "src:", "src:com/acme//*", "file:a || $ "] {
            assert!(ScopePattern::parse(bad).is_err(), "{bad:?}");
        }
    }
}
