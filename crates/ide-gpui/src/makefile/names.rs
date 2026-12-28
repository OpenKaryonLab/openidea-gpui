//! Go to Declaration and completion in makefiles, which have no language server: a prerequisite leads to its rule, a
//! variable to its assignments and an `include` to the file. Included files count too.

use regex::Regex;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

const MAX_INCLUDED: usize = 50;
const MAX_INCLUDED_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Target,
    Variable,
    Include,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    pub range: Range<usize>,
}

/// The prerequisites of a rule: up to its recipe or comment, and the targets they belong to.
#[derive(Debug)]
struct Prerequisites {
    range: Range<usize>,
    targets: Vec<String>,
}

/// The targets and variables a makefile defines and the places that name them.
#[derive(Default, Debug)]
struct Makefile {
    targets: Vec<Name>,
    /// One for each assignment (`+=` too) and `define`.
    variables: Vec<Name>,
    references: Vec<(Kind, Name)>,
    prerequisites: Vec<Prerequisites>,
}

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("makefile pattern"));
    };
}
pattern!(ASSIGNMENT, r"^(\s*(?:(?:override|export|private)\s+)*)([^\s:#=;]+?)\s*(?::{1,3}|[+?!])?=");
pattern!(DEFINE, r"^(\s*(?:(?:override|export|private)\s+)*define\s+)([^\s:#=]+?)\s*(?:(?::{1,3}|[+?!])?=\s*)?$");
pattern!(DEFINE_START, r"^\s*(?:(?:override|export|private)\s+)*define(?:\s|$)");
pattern!(INCLUDE, r"^\s*(?:-include|sinclude|include)\s");
// Directives followed by variables: `ifdef NAME`; `export`, `unexport` and `undefine` with names alone.
pattern!(NAMING, r"^\s*(?:(?:else\s+)?ifn?def|(?:override\s+)?(?:un)?export|(?:override\s+)?undefine)(?:\s|$)");
pattern!(CONDITION, r"^\s*(?:else\s+)?ifn?def\s");
pattern!(DIRECTIVE, r"^\s*(?:else|endif|ifeq|ifneq)(?:\s|\(|$)");
pattern!(VPATH, r"^\s*vpath(?:\s|$)");
pattern!(ENDEF, r"^\s*endef\s*$");
// `.PHONY`, `.DEFAULT` and the like: not targets anyone refers to.
pattern!(SPECIAL_TARGET, r"^\.[A-Z_]+$");
// Inside `$(`: a variable's name, or a function that takes one.
pattern!(VARIABLE, r"^(\s*(?:(?:call|origin|flavor|value)\s+)?)([^\s:#=(){}$,]+)");
pattern!(LINE, r"(?:\\\n|[^\n])+");
pattern!(WORD, r"\S+");
// An unclosed `$(` (not the shell's `$$(`) or an `ifdef` before the name being typed.
pattern!(
    VARIABLE_PREFIX,
    r"(?:(?:^|[^$])(?:\$\$)*\$[({]\s*(?:(?:call|origin|flavor|value)\s+)?|^\s*(?:else\s+)?ifn?def\s+)([^\s:#=(){}$,]*)$"
);

/// Make takes `./name` and `name` for the same file.
fn plain(name: &str) -> &str {
    let mut name = name;
    while let Some(rest) = name.strip_prefix("./").map(|r| r.trim_start_matches('/')).filter(|r| !r.is_empty()) {
        name = rest;
    }
    name
}

/// The end of the `$(…)`, `${…}`, `$$` or `$x` at `at`; the end of `text` when it is not closed.
fn reference_end(text: &str, at: usize) -> usize {
    let Some(open) = text[at + 1..].chars().next() else { return text.len() };
    let close = match open {
        '(' => ')',
        '{' => '}',
        c => return at + 1 + c.len_utf8(),
    };
    let mut depth = 0;
    for (i, c) in text[at + 1..].char_indices() {
        depth += i32::from(c == open) - i32::from(c == close);
        if depth == 0 {
            return at + 1 + i + 1;
        }
    }
    text.len()
}

/// `text` with every `$…` replaced by `$` characters and, outside a recipe, without its comment.
fn code_of(text: &str, recipe: bool) -> String {
    let mut code = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if c == '$' {
            let end = reference_end(text, at);
            code.extend(std::iter::repeat_n('$', end - at));
            at = end;
        } else if c == '#' && !recipe && !text[..at].ends_with('\\') {
            break;
        } else {
            code.push(c);
            at += c.len_utf8();
        }
    }
    code
}

fn words(code: &str, offset: usize) -> Vec<Name> {
    let name = |m: regex::Match| Name { name: m.as_str().to_owned(), range: offset + m.start()..offset + m.end() };
    WORD.find_iter(code).map(name).collect()
}

/// A word that spells a file or target name in full.
fn literal(name: &Name) -> bool {
    !name.name.contains(['$', '%', '*', '?', '[', ']', '|'])
}

/// The variables `text` expands: `$(NAME)`, `${NAME:.c=.o}`, `$(call NAME,…)`, `$X`.
fn expansions(text: &str, offset: usize, out: &mut Vec<(Kind, Name)>) {
    let mut add = |range: Range<usize>| {
        let name = text[range.clone()].to_owned();
        out.push((Kind::Variable, Name { name, range: offset + range.start..offset + range.end }));
    };
    let mut from = 0;
    while let Some(at) = text[from..].find('$').map(|i| from + i) {
        let Some(open) = text[at + 1..].chars().next() else { break };
        from = at + 1 + open.len_utf8();
        if !matches!(open, '(' | '{') {
            if open.is_ascii_alphanumeric() || open == '_' {
                add(at + 1..from);
            }
            continue;
        }
        let Some(found) = VARIABLE.captures(&text[from..]) else { continue };
        let name = from + found[1].len()..from + found[0].len();
        // `$(NAME` ends or takes a substitution here; before a space it is a function (`$(wildcard …)`).
        let after = &text[name.end..];
        let ends = if found[1].trim().is_empty() {
            after.is_empty() || after.starts_with([':', ')', '}'])
        } else {
            after.trim_start().is_empty() || after.trim_start().starts_with([',', ')', '}'])
        };
        from = name.end;
        if ends {
            add(name);
        }
    }
}

impl Makefile {
    fn parse(text: &str) -> Self {
        let mut file = Self::default();
        let mut defines = 0usize;
        // A tab starts a recipe line only after a rule; an assignment or a directive other than a condition ends it.
        let mut in_rule = false;
        for found in LINE.find_iter(text) {
            let (line, from) = (found.as_str().replace("\\\n", "  "), found.start());
            let recipe = line.starts_with('\t') && (in_rule || defines > 0);
            let code = code_of(&line, recipe);
            expansions(&line[..code.len()], from, &mut file.references);
            if recipe && defines == 0 {
                continue;
            }
            if DEFINE_START.is_match(&code) {
                in_rule = false;
                if defines == 0
                    && let Some(define) = DEFINE.captures(&code).filter(|d| !d[2].contains('$'))
                {
                    let start = from + define[1].len();
                    file.variables.push(Name { name: define[2].to_owned(), range: start..start + define[2].len() });
                }
                defines += 1;
                continue;
            }
            if defines > 0 {
                defines -= usize::from(ENDEF.is_match(&code));
                continue;
            }
            if file.assignment(&code, from) {
                in_rule = false;
                continue;
            }
            let kind = if INCLUDE.is_match(&code) {
                Some(Kind::Include)
            } else {
                NAMING.is_match(&code).then_some(Kind::Variable)
            };
            if let Some(kind) = kind {
                in_rule &= CONDITION.is_match(&code);
                let names = words(&code, from).into_iter().filter(literal);
                let names = names.skip_while(|w| matches!(w.name.as_str(), "else" | "override")).skip(1);
                file.references.extend(names.map(|n| (kind, n)));
                continue;
            }
            let colon = code.find(':').unwrap_or(0);
            if VPATH.is_match(&code) {
                in_rule = false;
            } else if colon > 0 && !DIRECTIVE.is_match(&code) {
                in_rule = file.rule(&code, from, colon);
            }
        }
        file
    }

    /// Whether a recipe can follow: not after `target: NAME = value`.
    fn rule(&mut self, code: &str, from: usize, colon: usize) -> bool {
        let heads = &code[..colon];
        let heads = words(heads.strip_suffix('&').unwrap_or(heads), from);
        let own = |w: &Name| Name { name: plain(&w.name).to_owned(), range: w.range.clone() };
        let targets: Vec<Name> =
            heads.iter().filter(|t| literal(t) && !SPECIAL_TARGET.is_match(&t.name)).map(own).collect();
        self.targets.extend(targets.iter().cloned());

        let mut start = colon + 1 + usize::from(code[colon + 1..].starts_with(':'));
        // `target: NAME = value` sets a variable for that target.
        if self.assignment(&code[start..], from + start) {
            return false;
        }
        let end = code[start..].find(';').map_or(code.len(), |i| start + i);
        // `targets: target-pattern: prerequisite-patterns`
        start += code[start..end].find(':').map_or(0, |i| i + 1);
        let prerequisites = words(&code[start..end], from + start);
        self.references.extend(prerequisites.iter().filter(|w| literal(w)).map(|w| (Kind::Target, own(w))));
        let targets = targets.into_iter().map(|t| t.name).collect();
        self.prerequisites.push(Prerequisites { range: from + start..from + end, targets });
        true
    }

    fn assignment(&mut self, code: &str, offset: usize) -> bool {
        let Some(found) = ASSIGNMENT.captures(code) else { return false };
        if !found[2].contains('$') {
            let from = offset + found[1].len();
            self.variables.push(Name { name: found[2].to_owned(), range: from..from + found[2].len() });
        }
        true
    }
}

/// The path an `include` names. Make reads it from the folder it runs in, taken to be the open file's.
fn included(from: &Path, name: &str) -> Option<PathBuf> {
    if name.starts_with("//") || name.starts_with("\\\\") {
        return None;
    }
    let mut out = PathBuf::new();
    for part in from.parent()?.join(name).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    Some(out)
}

/// The makefile and the ones it includes, itself first. A device or a huge generated file is not read.
fn sources(path: &Path, text: &str) -> Vec<(PathBuf, String, Makefile)> {
    let mut out = vec![(path.to_owned(), text.to_owned(), Makefile::parse(text))];
    let mut at = 0;
    while at < out.len() {
        let names: Vec<_> = out[at].2.references.iter().filter(|r| r.0 == Kind::Include).map(|r| &r.1.name).collect();
        let paths: Vec<PathBuf> = names.into_iter().filter_map(|n| included(path, n)).collect();
        for next in paths {
            let readable = std::fs::metadata(&next).is_ok_and(|m| m.is_file() && m.len() <= MAX_INCLUDED_BYTES);
            if !readable || out.len() > MAX_INCLUDED || out.iter().any(|(p, ..)| *p == next) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&next) {
                let text = text.replace("\r\n", "\n");
                let makefile = Makefile::parse(&text);
                out.push((next, text, makefile));
            }
        }
        at += 1;
    }
    out
}

/// A file, its text and the byte offset of a definition in it.
pub type Definition = (PathBuf, String, usize);

/// What the name at byte `offset` leads to: the range of the name and the definitions.
pub fn definitions(path: &Path, text: &str, offset: usize) -> Option<(Range<usize>, Vec<Definition>)> {
    let makefile = Makefile::parse(text);
    let (kind, name) =
        makefile.references.into_iter().find(|(_, n)| n.range.start <= offset && offset <= n.range.end)?;
    if kind == Kind::Include {
        let file = included(path, &name.name).filter(|p| p.is_file())?;
        return Some((name.range, vec![(file, String::new(), 0)]));
    }
    let mut found = Vec::new();
    for (path, text, makefile) in sources(path, text) {
        let all = if kind == Kind::Target { &makefile.targets } else { &makefile.variables };
        found.extend(all.iter().filter(|d| d.name == name.name).map(|d| (path.clone(), text.clone(), d.range.start)));
    }
    (!found.is_empty()).then_some((name.range, found))
}

/// The targets or variables that can be named at `offset`, which of the two they are, and the range they replace.
pub fn completion(path: &Path, text: &str, offset: usize) -> Option<(Range<usize>, Kind, Vec<String>)> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[start..offset];
    if before.trim_start_matches(' ').starts_with('#') {
        return None;
    }
    let line = &text[offset..];
    let (kind, word, own, stop): (_, _, _, &[char]) = if let Some(found) = VARIABLE_PREFIX.captures(before) {
        let stop = &[':', '#', '=', '(', ')', '{', '}', '$', ','][..];
        (Kind::Variable, found[1].len(), Vec::new(), stop)
    } else {
        let makefile = Makefile::parse(text);
        let rule = makefile.prerequisites.into_iter().find(|p| p.range.start <= offset && offset <= p.range.end)?;
        let word = before.len() - before.rfind([' ', '\t', ':', '|']).map_or(0, |i| i + 1);
        (Kind::Target, word, rule.targets, &[':', '|', ';', '#', '$'][..])
    };
    if before[before.len() - word..].contains('$') {
        return None;
    }
    let rest = line.find(|c: char| c.is_whitespace() || stop.contains(&c)).unwrap_or(line.len());
    let mut names: Vec<String> = Vec::new();
    for (_, _, makefile) in sources(path, text) {
        let all = if kind == Kind::Target { makefile.targets } else { makefile.variables };
        for name in all.into_iter().map(|n| n.name).filter(|n| !own.contains(n)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    (!names.is_empty()).then_some((offset - word..offset + rest, kind, names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn names(list: &[Name]) -> Vec<&str> {
        list.iter().map(|n| n.name.as_str()).collect()
    }

    fn refs(text: &str, kind: Kind) -> Vec<String> {
        let file = Makefile::parse(text);
        file.references.into_iter().filter(|r| r.0 == kind).map(|r| r.1.name).collect()
    }

    #[test]
    fn rules_name_targets() {
        let text = ".PHONY: all\nall: build-all\nclean lint: ; echo a: b\ntest:: x\na.h b.c &: gen\n./out/app: main.o\n\
                    \x20 indented : y\n%.o: %.c\n$(OBJ): z\n构建: all # not: this\n# commented: out\n\techo recipe: line\n\
                    .env: .env.example\nlast:";
        let file = Makefile::parse(text);
        let want = ["all", "clean", "lint", "test", "a.h", "b.c", "out/app", "indented", "构建", ".env", "last"];
        assert_eq!(names(&file.targets), want);
        let all = file.targets.iter().chain(&file.variables).chain(file.references.iter().map(|r| &r.1));
        all.for_each(|n| assert_eq!(plain(&text[n.range.clone()]), n.name));
    }

    #[test]
    fn every_form_of_assignment_names_a_variable() {
        let text = "A = a:b\nB := 1\nC ::= 1\nD :::= 1\nE ?= 1\nF+=1\nG != date\nexport H := 1\noverride private I = 1\n\
                    debug: CFLAGS += -g\ndebug: export J := x: y\ndefine K =\nhidden: L = 1\ndefine NESTED\nendef\nendef\n\
                    $(M) = 1\nifeq ($(A),x=y)\nendif\nN = one \\\n  O = two";
        let file = Makefile::parse(text);
        let want = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "CFLAGS", "J", "K", "N"];
        assert_eq!(names(&file.variables), want);
        assert_eq!(names(&file.targets), ["debug", "debug"]);
    }

    #[test]
    fn a_tab_starts_a_recipe_only_after_a_rule() {
        let text = "ifdef DEBUG\n\tLD = a # $(NOT)\n\tinclude a.mk\n\tall: b\n\t\tX = 1\nendif\n\tY = 1\nZ = 1\n\
                    \tW = $(LD)\nc: CFLAGS = 1\n\tV = 1\nd:\nvpath %.c a:b\n\tU = 1\ne:\nexport\n\tT = 1";
        let file = Makefile::parse(text);
        assert_eq!(names(&file.variables), ["LD", "Z", "W", "CFLAGS", "V", "U", "T"]);
        assert_eq!(names(&file.targets), ["all", "c", "d", "e"]);
        let all: Vec<_> = file.references.iter().map(|r| r.1.name.as_str()).collect();
        assert_eq!(all, ["DEBUG", "a.mk", "b", "LD"]);
    }

    #[test]
    fn prerequisites_end_at_the_recipe_or_comment() {
        assert_eq!(refs("all: a ./b | dir/c ; echo d # e", Kind::Target), ["a", "b", "dir/c"]);
        assert_eq!(refs("all: a \\\n\tb # c", Kind::Target), ["a", "b"]);
        assert_eq!(refs("x.o y.o: %.o: %.c common.h", Kind::Target), ["common.h"]);
        assert_eq!(refs("all: $(addprefix o/, a b) *.c $(X)/y c", Kind::Target), ["c"]);
        assert!(refs("all: X = a b\nc:\n\ta: b\nifneq (a:b,c)\nvpath %.c a:b", Kind::Target).is_empty());
    }

    #[test]
    fn expansions_name_variables_and_not_functions() {
        let all = "X = $(A) ${B} $(C:.c=.o) $(call D,$(E)) $(origin F) $(value G) $H";
        assert_eq!(refs(all, Kind::Variable).concat(), "ABCDEFGH");
        assert_eq!(refs("X = $(wildcard $(A)/*.c) $(B_$(C)) $(shell echo)", Kind::Variable), ["A", "C"]);
        assert_eq!(refs("t:\n\techo $$(A) $$B $$$(C) # $(D)", Kind::Variable), ["C", "D"]);
        assert!(refs("X = 1 # $(A)\n# $(B)", Kind::Variable).is_empty());
        let directives = "ifdef A\nelse ifndef B\nendif\nexport C D\nunexport E\nundefine F\nexport";
        assert_eq!(refs(directives, Kind::Variable).concat(), "ABCDEF");
    }

    /// `file:row` of what the name at `|` leads to.
    fn follow(root: &Path, marked: &str) -> Vec<String> {
        let at = marked.find('|').unwrap();
        let found = definitions(&root.join("app/Makefile"), &marked.replacen('|', "", 1), at);
        let place = |(path, text, at): (PathBuf, String, usize)| {
            let path = path.strip_prefix(root).unwrap().display().to_string().replace('\\', "/");
            format!("{path}:{}", text[..at].matches('\n').count())
        };
        found.map(|(_, all)| all.into_iter().map(place).collect()).unwrap_or_default()
    }

    #[test]
    fn a_name_leads_to_its_definitions_in_the_file_and_its_includes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/mk")).unwrap();
        std::fs::create_dir_all(root.join("mk")).unwrap();
        std::fs::write(root.join("mk/a.mk"), "include mk/b.mk ../mk/a.mk\nCC = gcc").unwrap();
        std::fs::write(root.join("app/mk/b.mk"), "lint:\n").unwrap();
        assert_eq!(follow(root, "all: build-|all\nbuild-all: x"), ["app/Makefile:1"]);
        assert_eq!(follow(root, "F = 1\nF += 2\nt:\n\tcc $(F|)"), ["app/Makefile:0", "app/Makefile:1"]);
        assert!(follow(root, "CC = 1\nall: C|C").is_empty());
        assert!(follow(root, "a|ll: x\nx:").is_empty());
        assert_eq!(follow(root, "include ../mk/|a.mk gone.mk\n"), ["mk/a.mk:0"]);
        assert!(follow(root, "include ../mk/a.mk |gone.mk\n").is_empty());
        assert_eq!(follow(root, "include ../mk/a.mk\nall: |lint"), ["app/mk/b.mk:0"]);
        assert_eq!(follow(root, "include ../mk/a.mk\nCC ?= cc\nX = $(|CC)"), ["app/Makefile:1", "mk/a.mk:1"]);
    }

    fn offered(marked: &str) -> Option<(String, Vec<String>)> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        completion(Path::new("/nowhere/Makefile"), &text, at).map(|(r, _, names)| (text[r].to_owned(), names))
    }

    #[test]
    fn targets_complete_among_prerequisites() {
        let rules = "build-all:\ntest: \nCC = gcc\n";
        let names = vec!["build-all".to_owned(), "test".to_owned()];
        assert_eq!(offered(&format!("{rules}all: |")), Some((String::new(), names.clone())));
        assert_eq!(offered(&format!("{rules}all: test build|-all")), Some(("build-all".into(), names.clone())));
        assert_eq!(offered(&format!("{rules}all: x \\\n  t|")).unwrap().1, names);
        assert_eq!(offered(&format!("{rules}test: b|")).unwrap().1, ["build-all"]);
        for line in ["al|", "all: ; t|", "all: # t|", "all: X = t|", "all:\n\tt|", "all: $(O)/t|"] {
            assert_eq!(offered(&format!("test:\n{line}")), None, "{line}");
        }
    }

    #[test]
    fn variables_complete_where_one_is_named() {
        let text = "CC = gcc\nCC += -m64\nall:\n";
        assert_eq!(offered(&format!("{text}\t$(C|FLAGS)")), Some(("CFLAGS".into(), vec!["CC".into()])));
        for line in ["\t${|}", "all: $(call |", "ifdef |", "all: $(L|", "\t$$$(|"] {
            assert_eq!(offered(&format!("{text}{line}")).unwrap().1, ["CC"], "{line}");
        }
        for line in ["\t$$(C|", "# $(C|", "X = C|", "\t$(wildcard C|"] {
            assert_eq!(offered(&format!("{text}{line}")), None, "{line}");
        }
    }
}
