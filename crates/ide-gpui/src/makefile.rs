//! The run icons of a Makefile: the rules of `Makefile`, `makefile`, `GNUmakefile` and `*.mk` files, and the
//! configuration that builds one of their goals. Go to Declaration and completion of targets and variables are in
//! `names`.

pub mod names;

use crate::targets::{Kind, Target};
use ide_run::RunConfig;
use std::path::Path;
use std::sync::LazyLock;

pub fn is_makefile(rel: &str) -> bool {
    let name = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
    is_default(name) || name.strip_suffix(".mk").is_some_and(|n| !n.is_empty())
}

/// The names `make` finds by itself.
fn is_default(name: &str) -> bool {
    matches!(name, "Makefile" | "makefile" | "GNUmakefile")
}

/// The character recipe lines start with below `line`: the first one of the value it gives `.RECIPEPREFIX`, a tab for
/// an empty value, else `current`.
fn recipe_prefix(line: &str, current: char) -> char {
    static SET: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:(?:override|export|private)\s+)*\.RECIPEPREFIX\s*((?::{1,3}|[+?!])?=)\s*(.*)$")
            .unwrap()
    });
    static EMPTY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\$(?:\((?:empty|EMPTY)?\)|\{(?:empty|EMPTY)?\})").unwrap());
    let Some(set) = SET.captures(line) else { return current };
    let (operator, text) = (&set[1], &set[2]);
    // `?=` changes nothing, the variable is always defined.
    if matches!(operator, "?=" | "!=") {
        return current;
    }
    // `:= $(empty) $(empty)` is the way to write a space.
    let value = if operator == "=" { text.into() } else { EMPTY.replace_all(text, "") };
    let first = value.chars().next().filter(|c| *c != '#');
    // What other expansions start with isn't known here.
    if operator != "=" && first == Some('$') {
        return current;
    }
    match operator {
        "+=" if current != '\t' => current,
        _ => first.unwrap_or('\t'),
    }
}

/// The rules of `text`: (row, goals). Assignments, recipes, `define` bodies, special and pattern targets have none.
pub fn rules(text: &str) -> Vec<(u32, String)> {
    static DEFINE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:(?:override|export|private)\s+)*define(?:\s|$)").unwrap());
    // A target-specific assignment sets a variable without declaring a recipe.
    static ASSIGNMENT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^::?\s*(?:(?:override|export|private)\s+)*[\w.-]+\s*(?:[:+?!]|::|:::)?=").unwrap()
    });
    const DIRECTIVES: [&str; 8] = ["export", "override", "include", "-include", "sinclude", "vpath", "ifeq", "ifneq"];
    let mut out = Vec::new();
    let (mut defines, mut continued) = (0usize, false);
    // A tab still starts a recipe line under another prefix, which one branch of a condition alone may set.
    let mut prefix = '\t';
    for (row, raw) in text.lines().enumerate() {
        let skip = std::mem::replace(&mut continued, raw.ends_with('\\'));
        if skip || raw.starts_with([prefix, '\t']) {
            continue;
        }
        let rule = raw.split('#').next().unwrap_or_default().trim();
        if DEFINE.is_match(rule) {
            defines += 1;
        }
        if defines > 0 {
            defines -= usize::from(rule == "endef");
            continue;
        }
        prefix = recipe_prefix(raw, prefix);
        let Some((head, _)) = rule.split_once(':') else { continue };
        let after = &rule[head.len()..];
        let assigned = after.trim_start_matches(':').starts_with('=') || ASSIGNMENT.is_match(after);
        let directive = head.split_whitespace().next().is_some_and(|w| DIRECTIVES.contains(&w) && head.trim() != w);
        if assigned || directive || head.contains('=') || head.starts_with("$(") {
            continue;
        }
        let goals: Vec<&str> = head
            .split_whitespace()
            .filter(|g| !g.starts_with(['.', '-']) && !g.contains(['%', '$', '/', '\\', '(', ')', '&']))
            .collect();
        if !goals.is_empty() {
            out.push((row as u32, goals.join(" ")));
        }
    }
    out
}

/// The goals of a rule after its first one, each as a target of its own.
pub fn other_goals(target: &Target) -> Vec<Target> {
    if target.kind != Kind::Make {
        return Vec::new();
    }
    target.name.split(' ').skip(1).map(|g| Target { name: g.to_owned(), ..target.clone() }).collect()
}

/// `make <goal>` in the file's folder, under the id run detection gives it (`make:test`, `make:test:app` below the
/// root), so a detected configuration and its gutter run are the same one. A `.mk` file is named with `-f`.
pub fn config(goal: &str, file: &Path, rel: &str) -> Option<RunConfig> {
    let name = file.file_name()?.to_str()?;
    let dir = Path::new(rel).parent().filter(|d| !d.as_os_str().is_empty());
    let folder = dir.map(ide_core::ipc_path::to_ipc);
    let (id, args) = if is_default(name) {
        let id = folder.as_ref().map_or(format!("make:{goal}"), |d| format!("make:{goal}:{d}"));
        (id, vec![goal.to_owned()])
    } else {
        (format!("context:make:{rel}:{goal}"), vec!["-f".into(), name.to_owned(), goal.to_owned()])
    };
    Some(RunConfig {
        id,
        name: folder.as_ref().map_or(format!("make {goal}"), |d| format!("{d}: make {goal}")),
        kind: "make".into(),
        command: "make".into(),
        args,
        cwd: dir.map(|d| d.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: matches!(goal, "test" | "check"),
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras { module: folder, ..Default::default() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_rule_has_one_icon_with_its_goals() {
        let text = ".PHONY: proto test\r\n.SUFFIXES: .o .c\r\n%.o: %.c\r\nproto: $(INPUTS)\r\n\t@echo generated: ok\r\n\
                    test:: proto\r\ntest:: more\r\nclean lint: ; echo ok\r\n # comment: no\r\n构建: # comment";
        let found: Vec<_> = rules(text).into_iter().collect();
        let expected = [(3, "proto"), (5, "test"), (6, "test"), (7, "clean lint"), (9, "构建")];
        assert_eq!(found, expected.map(|(row, name)| (row, name.to_owned())));
    }

    #[test]
    fn assignments_directives_and_macro_bodies_have_none() {
        let text = "A := one\nB ::= two\nC :::= three\nD ?= a:b\nE += x:y\nPATHS = \\\nfoo:bar\nexport F := z\n\
                    include foo:bar\ndebug: private CFLAGS += -g\n$(eval fake: dependency)\noverride define RULE\n\
                    hidden:\nendef\n$(TARGET):\n--help:\nall: build";
        assert_eq!(rules(text), [(16, "all".to_owned())]);
    }

    #[test]
    fn recipes_after_the_recipe_prefix_have_none() {
        let rows = |text: &str| rules(text).into_iter().map(|(row, _)| row).collect::<Vec<_>>();
        let text = ".RECIPEPREFIX = >\nbuild:\n> echo done: ok\nother: dep\n.RECIPEPREFIX =\nlast:\n\techo done: ok\n";
        assert_eq!(rows(text), [1, 3, 5]);
        assert_eq!(rows("ifdef GT\n.RECIPEPREFIX = >\nelse\nb:\n\techo tab: x\nendif\n"), [3]);
        for (line, prefix) in [
            (".RECIPEPREFIX = >", '>'),
            (".RECIPEPREFIX=>>", '>'),
            ("export .RECIPEPREFIX := > # not a tab", '>'),
            (".RECIPEPREFIX ::= |", '|'),
            (".RECIPEPREFIX += >", '>'),
            (".RECIPEPREFIX +=", '\t'),
            (".RECIPEPREFIX := $(empty) $(empty)", ' '),
            // Make takes the value of `=` as written.
            (".RECIPEPREFIX = $(empty) $(empty)", '$'),
            (".RECIPEPREFIX := $(PREFIX)", '\t'),
            (".RECIPEPREFIX ?= >", '\t'),
            ("all: .RECIPEPREFIX = >", '\t'),
            ("MY.RECIPEPREFIX = >", '\t'),
        ] {
            assert_eq!(recipe_prefix(line, '\t'), prefix, "{line}");
        }
        for (line, prefix) in [
            (".RECIPEPREFIX = # none", '\t'),
            (".RECIPEPREFIX := $(empty)", '\t'),
            (".RECIPEPREFIX := $(PREFIX)", '>'),
            (".RECIPEPREFIX += x", '>'),
            ("all: dep", '>'),
        ] {
            assert_eq!(recipe_prefix(line, '>'), prefix, "{line}");
        }
    }

    #[test]
    fn a_goal_runs_in_its_folder_under_the_detected_id() {
        let of = |rel: &str| config("test", &Path::new("/p").join(rel), rel).unwrap();
        let root = of("Makefile");
        assert_eq!(
            (root.id.as_str(), root.args.as_slice(), root.is_test),
            ("make:test", &["test".to_owned()][..], true)
        );
        assert!(root.cwd.is_none());
        let nested = of("app/makefile");
        assert_eq!((nested.id.as_str(), nested.cwd.unwrap().0), ("make:test:app", "app".into()));
        let part = of("app/tasks.mk");
        assert_eq!(part.args, ["-f", "tasks.mk", "test"]);
        assert_eq!(part.id, "context:make:app/tasks.mk:test");
    }
}
