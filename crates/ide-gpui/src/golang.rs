//! Go commands of the project tree and editor menus (web: `features/run/goGenerate.ts`, `goActions.ts`):
//! `go generate` for a file, its package or one directive, and the `go mod` / `go work` commands.

use ide_run::RunConfig;
use std::path::{Path, PathBuf};

gpui_kit::actions!(
    go,
    [GoGenerateFile, GoGeneratePackage, GoModTidy, GoModDownload, GoModVendor, GoModGet, GoWorkSync, GoWorkUse]
);

/// A `go mod` command on a `go.mod`, or a `go work` command on a `go.work`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModOp {
    Tidy,
    Download,
    Vendor,
    Sync,
    Use,
    Get,
}

impl ModOp {
    pub const MODULE: [ModOp; 4] = [ModOp::Tidy, ModOp::Download, ModOp::Vendor, ModOp::Get];
    pub const WORK: [ModOp; 3] = [ModOp::Sync, ModOp::Use, ModOp::Get];

    pub fn title(self) -> &'static str {
        match self {
            ModOp::Tidy => "Go Mod Tidy",
            ModOp::Download => "Download Go Modules",
            ModOp::Vendor => "Vendor Go Modules",
            ModOp::Sync => "Sync Go Workspace",
            ModOp::Use => "Add Directory to Go Workspace\u{2026}",
            ModOp::Get => "Add Go Module\u{2026}",
        }
    }

    fn file(self) -> &'static str {
        if Self::MODULE.contains(&self) { "go.mod" } else { "go.work" }
    }

    fn words(self) -> [&'static str; 2] {
        match self {
            ModOp::Tidy => ["mod", "tidy"],
            ModOp::Download => ["mod", "download"],
            ModOp::Vendor => ["mod", "vendor"],
            ModOp::Sync => ["work", "sync"],
            ModOp::Use => ["work", "use"],
            ModOp::Get => ["get", "--"],
        }
    }

    pub fn action(self) -> Box<dyn gpui_kit::Action> {
        match self {
            ModOp::Tidy => Box::new(GoModTidy),
            ModOp::Download => Box::new(GoModDownload),
            ModOp::Vendor => Box::new(GoModVendor),
            ModOp::Sync => Box::new(GoWorkSync),
            ModOp::Use => Box::new(GoWorkUse),
            ModOp::Get => Box::new(GoModGet),
        }
    }

    /// The commands a file offers: `go.mod` the module ones, `go.work` the workspace ones.
    pub fn for_file(path: &Path) -> &'static [ModOp] {
        match path.file_name().and_then(|n| n.to_str()) {
            Some("go.mod") => &Self::MODULE,
            Some("go.work") => &Self::WORK,
            _ => &[],
        }
    }
}

/// The command `op` runs for the `go.mod` / `go.work` at `path`, in its folder; `Use` adds `directory`
/// (relative to `go.work` or absolute). A `go work` command works on that `go.work`, whatever `GOWORK` says.
pub fn module_command(op: ModOp, path: &Path, directory: Option<&str>) -> Option<RunConfig> {
    if op == ModOp::Get || path.file_name()? != op.file() {
        return None;
    }
    let dir = path.parent()?;
    let mut args: Vec<String> = op.words().iter().map(|w| (*w).to_owned()).collect();
    let name = format!("go {}", args.join(" "));
    if op == ModOp::Use {
        let directory = directory.map(str::trim).filter(|d| !d.is_empty() && !d.contains('\0'))?;
        args.extend(["--".into(), directory.to_owned()]);
    }
    let mut config = config(format!("go:{}:{}", args[1], path.display()), name, args, dir);
    if op.file() == "go.work" {
        config.env.insert("GOWORK".into(), path.to_string_lossy().into_owned());
    }
    Some(config)
}

/// `go get -- module@version` in the folder of the `go.mod` at `go_mod`. The arguments are checked, never passed
/// through a shell.
pub fn get_command(go_mod: &Path, module: &str, version: &str) -> Option<RunConfig> {
    if go_mod.file_name()? != "go.mod" || !ide_core::go::valid_module_path(module) {
        return None;
    }
    if !ide_core::go::valid_module_version(version) {
        return None;
    }
    let args = vec!["get".to_owned(), "--".into(), format!("{module}@{version}")];
    Some(config(format!("go:get:{}", go_mod.display()), format!("go get {module}@{version}"), args, go_mod.parent()?))
}

/// The command line a run shows: `go` and its arguments.
pub fn command_line(config: &RunConfig) -> String {
    std::iter::once(config.command.as_str()).chain(config.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

/// Whether a finished run was one of these commands: the module folders and libraries may have changed.
pub fn changes_modules(config: &RunConfig) -> bool {
    config.kind == "go"
        && config.id.starts_with("go:")
        && matches!(config.args.first().map(String::as_str), Some("mod" | "work"))
}

/// `module@version` in the module cache, its capitals escaped (`!x`) as `go` writes them.
fn module_cache_dir(cache: &Path, module: &str, version: &str) -> PathBuf {
    let mut escaped = String::with_capacity(module.len());
    for c in module.chars() {
        if c.is_ascii_uppercase() {
            escaped.push('!');
            escaped.push(c.to_ascii_lowercase());
        } else {
            escaped.push(c);
        }
    }
    cache.join(format!("{escaped}@{version}"))
}

/// The module cache: `GOMODCACHE`, else `GOPATH/pkg/mod`, else `~/go/pkg/mod`, from the environment or the
/// `go env -w` file.
pub fn module_cache() -> Option<PathBuf> {
    cache_dir(&Default::default())
}

/// The module cache `go` uses in the project at `root`: its Go settings (module environment, GOPATH) come first.
pub fn project_module_cache(root: &Path, settings: &ide_core::settings::Settings) -> Option<PathBuf> {
    let mut env = ide_sdk::go::module_environment(root, &settings.languages.go.modules);
    if let Some(gopath) = ide_sdk::apply::setting_path(root, &settings.languages.go.gopath) {
        env.entry("GOPATH".into()).or_insert_with(|| gopath.to_string_lossy().into_owned());
    }
    cache_dir(&env)
}

/// The module cache for the variables `project` sets over the environment and the `go env -w` file.
fn cache_dir(project: &std::collections::BTreeMap<String, String>) -> Option<PathBuf> {
    let set =
        |k: &str| project.get(k).cloned().or_else(|| std::env::var_os(k).map(|v| v.to_string_lossy().into_owned()));
    let file = match set("GOENV").filter(|v| !v.is_empty()) {
        Some(v) if v == "off" => None,
        Some(v) => Some(PathBuf::from(v)),
        None => dirs::config_dir().map(|d| d.join("go/env")),
    };
    let written = file.and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let var = |k: &str| set(k).or_else(|| go_env_value(&written, k)).filter(|v| !v.is_empty());
    cache_in(var, dirs::home_dir())
}

/// The value of `key` in a `go env -w` file.
fn go_env_value(text: &str, key: &str) -> Option<String> {
    text.lines().rev().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('=').map(str::to_owned))
}

fn cache_in(var: impl Fn(&str) -> Option<String>, home: Option<PathBuf>) -> Option<PathBuf> {
    var("GOMODCACHE")
        .map(PathBuf::from)
        .or_else(|| var("GOPATH").map(|p| std::env::split_paths(&p).next().unwrap_or_else(|| p.into()).join("pkg/mod")))
        .or_else(|| home.map(|h| h.join("go/pkg/mod")))
}

/// `dir/to` with its `.` and `..` resolved by name (a replace target need not exist yet).
pub fn local(dir: &Path, to: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in ide_core::host_path::join(dir, to).components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn is_local(dir: &Path, path: &str) -> bool {
    path.starts_with("./") || path.starts_with("../") || ide_core::host_path::is_absolute(path, dir)
}

/// The tokens of a `go.mod` line before its comment: each one's value (quotes removed) and byte span.
fn go_mod_tokens(line: &str) -> Vec<(String, std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if line[start..].starts_with("//") {
            break;
        } else if c == '"' || c == '`' {
            chars.next();
            let mut value = String::new();
            let mut end = line.len();
            while let Some((i, d)) = chars.next() {
                if d == c {
                    end = i + 1;
                    break;
                }
                match chars.next_if(|_| c == '"' && d == '\\') {
                    Some((_, e)) => value.push(e),
                    None => value.push(d),
                }
            }
            out.push((value, start..end));
        } else {
            let mut end = line.len();
            while let Some(&(i, d)) = chars.peek() {
                if d.is_whitespace() || line[i..].starts_with("//") {
                    end = i;
                    break;
                }
                chars.next();
            }
            out.push((line[start..end].to_owned(), start..end));
        }
    }
    out
}

/// The folder a Cmd+click at byte `col` of line `row` in the `go.mod` at `path` opens: a `replace` target on disk,
/// or the module cache folder of a required or replaced module (a module replaced by a folder opens that folder).
pub fn go_mod_target(text: &str, row: usize, col: usize, path: &Path, cache: &Path) -> Option<PathBuf> {
    type Token = (String, std::ops::Range<usize>);
    let dir = path.parent()?;
    // Directive of each line: its first word, or that of the block it is in.
    let mut block: Option<String> = None;
    let mut entries: Vec<(String, Vec<Token>, usize)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let mut tokens = go_mod_tokens(raw);
        if block.is_some() && tokens.len() == 1 && tokens[0].0 == ")" {
            block = None;
            continue;
        }
        let directive = match &block {
            Some(d) => d.clone(),
            None if tokens.is_empty() => continue,
            None => {
                let d = tokens.remove(0).0;
                if tokens.len() == 1 && tokens[0].0 == "(" {
                    block = Some(d);
                    continue;
                }
                d
            }
        };
        entries.push((directive, tokens, i));
    }
    let split = |tokens: &[Token]| -> Option<(Vec<Token>, Vec<Token>)> {
        let arrow = tokens.iter().position(|t| t.0 == "=>")?;
        Some((tokens[..arrow].to_vec(), tokens[arrow + 1..].to_vec()))
    };
    // A replacement: the module, the version it is limited to, and what it is replaced by.
    let replaces: Vec<(String, Option<String>, Vec<Token>)> = entries
        .iter()
        .filter(|(d, ..)| d == "replace")
        .filter_map(|(_, tokens, _)| {
            let (left, right) = split(tokens)?;
            Some((left.first()?.0.clone(), left.get(1).map(|t| t.0.clone()), right))
        })
        .collect();
    let replaced_by = |right: &[Token]| -> Option<PathBuf> {
        let to = &right.first()?.0;
        if is_local(dir, to) { Some(local(dir, to)) } else { Some(module_cache_dir(cache, to, &right.get(1)?.0)) }
    };
    // As Go does: a replacement of this version wins over one of every version.
    let target = |module: &str, version: Option<&str>| -> Option<PathBuf> {
        let exact = replaces.iter().find(|(m, v, _)| m == module && v.is_some() && v.as_deref() == version);
        match exact.or_else(|| replaces.iter().find(|(m, v, _)| m == module && v.is_none())) {
            Some((.., right)) => replaced_by(right),
            None => Some(module_cache_dir(cache, module, version?)),
        }
    };
    let (directive, tokens, _) = entries.iter().find(|(.., i)| *i == row)?;
    // The token under the caret, as the text of the line has it.
    let hit = |tokens: &[Token]| tokens.iter().position(|t| t.1.start <= col && col <= t.1.end);
    match directive.as_str() {
        "require" => {
            (hit(tokens)? < 2).then_some(())?;
            target(&tokens.first()?.0, tokens.get(1).map(|t| t.0.as_str()))
        }
        "replace" => {
            let (left, right) = split(tokens)?;
            if hit(&right).is_some_and(|i| i < 2) {
                return replaced_by(&right);
            }
            (hit(&left)? == 0).then_some(())?;
            target(&left.first()?.0, left.get(1).map(|t| t.0.as_str()))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    File,
    Package,
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn config(id: String, name: String, args: Vec<String>, dir: &Path) -> RunConfig {
    RunConfig {
        id,
        name,
        kind: "go".into(),
        command: "go".into(),
        args,
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// `go generate` of the file at `path` or its package, in its own directory; `directives` (full `//go:generate …`
/// lines) narrow it with `-run`, which matches a directive's source text.
pub fn generate(path: &Path, scope: Scope, directives: &[&str]) -> Option<RunConfig> {
    if path.extension().is_none_or(|e| e != "go") {
        return None;
    }
    let dir = path.parent()?;
    let file = path.file_name()?.to_string_lossy().into_owned();
    let pattern = match directives {
        [] => None,
        [one] => Some(format!("^{}$", escape(one.trim_end()))),
        all => Some(format!("^(?:{})$", all.iter().map(|d| escape(d.trim_end())).collect::<Vec<_>>().join("|"))),
    };
    let target = match scope {
        Scope::Package => ".".to_owned(),
        Scope::File if file.starts_with('-') => format!("./{file}"),
        Scope::File => file,
    };
    let mut args = vec!["generate".to_owned()];
    if let Some(p) = &pattern {
        args.extend(["-run".into(), p.clone()]);
    }
    args.push(target.clone());
    let scope = if scope == Scope::File { "file" } else { "package" };
    let id = format!("go:generate:{scope}:{}:{}", path.display(), pattern.unwrap_or_default());
    Some(config(id, format!("go generate {target}"), args, dir))
}

/// The `//go:generate` directive on a line, without its trailing spaces.
fn directive(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("//go:generate")?;
    rest.starts_with([' ', '\t']).then(|| line.trim_end())
}

/// What `go generate -run` must select to run the `directive` on `row` of `text` alone: the `-command` aliases
/// defined above it, then the directive. `None` when another line has the same text: Go's filter selects both.
pub fn directive_run<'a>(text: &'a str, row: usize, directive_text: &'a str) -> Option<Vec<&'a str>> {
    let directive_text = directive_text.trim_end();
    let lines: Vec<&str> = text.lines().filter_map(directive).collect();
    if lines.iter().filter(|l| **l == directive_text).count() > 1 {
        return None;
    }
    let mut out: Vec<&str> = text
        .lines()
        .take(row)
        .filter_map(directive)
        .filter(|l| l["//go:generate".len()..].split_whitespace().next() == Some("-command"))
        .collect();
    out.dedup();
    out.push(directive_text);
    Some(out)
}

/// The directives of `text` whose text another line repeats.
pub fn repeated_directives(text: &str) -> std::collections::HashSet<&str> {
    let mut seen = std::collections::HashSet::new();
    text.lines().filter_map(directive).filter(|l| !seen.insert(*l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_commands_run_beside_their_file() {
        let m = Path::new("/w/app/go.mod");
        let tidy = module_command(ModOp::Tidy, m, None).unwrap();
        assert_eq!(
            (tidy.name.as_str(), tidy.args.as_slice()),
            ("go mod tidy", &["mod".to_owned(), "tidy".to_owned()][..])
        );
        assert_eq!(tidy.cwd.as_ref().unwrap().0, Path::new("/w/app"));
        assert!(changes_modules(&tidy));
        assert_eq!(module_command(ModOp::Vendor, m, None).unwrap().args, ["mod", "vendor"]);
        assert!(module_command(ModOp::Sync, m, None).is_none(), "go work sync is offered on go.work");
        let w = Path::new("/w/go.work");
        let add = module_command(ModOp::Use, w, Some(" ./lib ")).unwrap();
        assert_eq!(add.args, ["work", "use", "--", "./lib"]);
        assert_eq!(add.env.get("GOWORK").map(String::as_str), Some("/w/go.work"), "the go.work chosen, not $GOWORK");
        assert_eq!(module_command(ModOp::Sync, w, None).unwrap().env["GOWORK"], "/w/go.work");
        assert!(tidy.env.is_empty());
        assert!(module_command(ModOp::Use, w, Some("  ")).is_none());
        assert_eq!(ModOp::for_file(w), &ModOp::WORK);
        assert!(ModOp::for_file(Path::new("/w/main.go")).is_empty());
        assert!(!changes_modules(&generate(Path::new("/w/a.go"), Scope::File, &[]).unwrap()));
    }

    #[test]
    fn go_get_adds_one_checked_module_version_in_the_folder_of_its_go_mod() {
        let get = get_command(Path::new("/w/a/go.mod"), "gopkg.in/yaml.v3", "v3.0.1").unwrap();
        assert_eq!(get.args, ["get", "--", "gopkg.in/yaml.v3@v3.0.1"]);
        assert_eq!(command_line(&get), "go get -- gopkg.in/yaml.v3@v3.0.1");
        assert_eq!(get.cwd.as_ref().unwrap().0, Path::new("/w/a"));
        assert!(get.env.is_empty());
        assert_ne!(get.id, get_command(Path::new("/w/b/go.mod"), "gopkg.in/yaml.v3", "v3.0.1").unwrap().id);
        for (module, version) in
            [("-u", "v1.0.0"), ("a b", "v1.0.0"), ("a@v1", "v1.0.0"), ("a", "latest"), ("a", "-v1.0.0")]
        {
            assert!(get_command(Path::new("/w/a/go.mod"), module, version).is_none(), "{module} {version}");
        }
        assert!(get_command(Path::new("/w/go.work"), "a", "v1.0.0").is_none());
        assert!(module_command(ModOp::Get, Path::new("/w/a/go.mod"), None).is_none());
        assert!(ModOp::for_file(Path::new("/w/a/go.mod")).contains(&ModOp::Get));
        assert!(ModOp::for_file(Path::new("/w/go.work")).contains(&ModOp::Get));
    }

    #[test]
    fn go_mod_paths_open_their_module_folder() {
        let text = "module demo\n\ngo 1.21\n\nrequire (\n\tgolang.org/x/text v0.3.0 // indirect\n\texample.com/lib v1.0.0\n\tgithub.com/BurntSushi/toml v1.2.0\n)\n\nrequire example.com/fork v0.1.0\n\nreplace example.com/lib => ../lib\n\nreplace (\n\texample.com/fork v0.1.0 => example.com/other v0.2.0\n)\n";
        let (gomod, cache) = (Path::new("/w/app/go.mod"), Path::new("/c"));
        let at = |row: usize, word: &str| {
            let col = text.lines().nth(row).unwrap().find(word).unwrap() + 1;
            go_mod_target(text, row, col, gomod, cache)
        };
        assert_eq!(at(5, "golang.org"), Some(PathBuf::from("/c/golang.org/x/text@v0.3.0")));
        assert_eq!(at(5, "v0.3.0"), Some(PathBuf::from("/c/golang.org/x/text@v0.3.0")));
        assert_eq!(at(5, "indirect"), None);
        assert_eq!(at(6, "example.com"), Some(PathBuf::from("/w/lib")), "replaced by a folder");
        assert_eq!(at(7, "github.com"), Some(PathBuf::from("/c/github.com/!burnt!sushi/toml@v1.2.0")));
        assert_eq!(at(10, "example.com"), Some(PathBuf::from("/c/example.com/other@v0.2.0")));
        assert_eq!(at(12, "../lib"), Some(PathBuf::from("/w/lib")));
        assert_eq!(at(12, "example.com"), Some(PathBuf::from("/w/lib")));
        assert_eq!(at(15, "example.com/other"), Some(PathBuf::from("/c/example.com/other@v0.2.0")));
        assert_eq!(at(0, "demo"), None);
    }

    #[test]
    fn a_versioned_replace_applies_to_its_version_only() {
        let text = "module demo\n\nrequire example.com/lib v1.2.0\n\nreplace example.com/lib v1.1.0 => ../old\n";
        let (gomod, cache) = (Path::new("/w/app/go.mod"), Path::new("/c"));
        let col = |row: usize, word: &str| text.lines().nth(row).unwrap().find(word).unwrap() + 1;
        let lib = go_mod_target(text, 2, col(2, "example.com"), gomod, cache);
        assert_eq!(lib, Some(PathBuf::from("/c/example.com/lib@v1.2.0")));
        assert_eq!(go_mod_target(text, 4, col(4, "example.com"), gomod, cache), Some(PathBuf::from("/w/old")));
        let both = format!("{text}replace example.com/lib => ../any\n");
        assert_eq!(go_mod_target(&both, 2, col(2, "example.com"), gomod, cache), Some(PathBuf::from("/w/any")));
        assert_eq!(go_mod_target(&both, 4, col(4, "example.com"), gomod, cache), Some(PathBuf::from("/w/old")));
    }

    #[test]
    fn a_quoted_replacement_path_may_hold_spaces() {
        let text =
            "module demo\n\nrequire example.com/lib v1.0.0\n\nreplace example.com/lib => \"../shared lib\" // here\n";
        let (gomod, cache) = (Path::new("/w/app/go.mod"), Path::new("/c"));
        let want = Some(PathBuf::from("/w/shared lib"));
        let col = |row: usize, word: &str| text.lines().nth(row).unwrap().find(word).unwrap() + 1;
        assert_eq!(go_mod_target(text, 2, col(2, "example.com"), gomod, cache), want);
        assert_eq!(go_mod_target(text, 4, col(4, "shared"), gomod, cache), want);
        assert_eq!(go_mod_target(text, 4, col(4, "lib\""), gomod, cache), want);
        assert_eq!(go_mod_target(text, 4, col(4, "here"), gomod, cache), None);
    }

    #[test]
    fn the_module_cache_follows_the_project_go_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ide_core::settings::Settings::default();
        let team = if cfg!(windows) { r"C:\cache\team" } else { "/cache/team" };
        settings.languages.go.modules.env.insert("GOMODCACHE".into(), team.into());
        assert_eq!(project_module_cache(dir.path(), &settings), Some(PathBuf::from(team)));
        settings.languages.go.modules.env.insert("GOMODCACHE".into(), "cache".into());
        assert_eq!(project_module_cache(dir.path(), &settings), Some(dir.path().join("cache")));
        let written = "GOPROXY=direct\nGOPATH=/gp\n";
        let var = |k: &str| go_env_value(written, k);
        assert_eq!(cache_in(var, None), Some(PathBuf::from("/gp/pkg/mod")), "go env -w GOPATH");
        assert_eq!(cache_in(|_| None, Some(PathBuf::from("/h"))), Some(PathBuf::from("/h/go/pkg/mod")));
    }

    #[test]
    fn go_mod_lookup_survives_multibyte_whitespace() {
        let text = "module demo\n\nrequire example.com/lib v1.0.0 // owner:\u{a0}Alice\n";
        let col = text.lines().nth(2).unwrap().find("Alice").unwrap() + 1;
        assert_eq!(go_mod_target(text, 2, col, Path::new("/w/go.mod"), Path::new("/c")), None);
    }

    #[test]
    fn generate_runs_in_the_files_directory_without_a_shell() {
        let path = Path::new("/work/app/tools/generate.go");
        let file = generate(path, Scope::File, &[]).unwrap();
        assert_eq!(
            (file.command.as_str(), file.args.as_slice()),
            ("go", &["generate".into(), "generate.go".into()][..])
        );
        assert_eq!(file.cwd.unwrap().0, Path::new("/work/app/tools"));
        assert!(!file.is_test && file.debug_adapter.is_none());
        assert_eq!(generate(path, Scope::Package, &[]).unwrap().args, ["generate", "."]);
        assert_eq!(generate(Path::new("/w/-name.go"), Scope::File, &[]).unwrap().args, ["generate", "./-name.go"]);
        assert!(generate(Path::new("/w/go.mod"), Scope::File, &[]).is_none());
        let one = generate(path, Scope::File, &["//go:generate go run gen.go -out=$GOFILE  "]).unwrap();
        assert_eq!(one.args, ["generate", "-run", r"^//go:generate go run gen\.go -out=\$GOFILE$", "generate.go"]);
    }

    #[test]
    fn one_directive_runs_with_the_aliases_defined_above_it() {
        let text = "package p\n//go:generate -command gen go run ./cmd/gen\n//go:generate gen\n//go:generate -command late x\n";
        let run = directive_run(text, 2, "//go:generate gen").unwrap();
        assert_eq!(run, ["//go:generate -command gen go run ./cmd/gen", "//go:generate gen"]);
        let config = generate(Path::new("/w/a.go"), Scope::File, &run).unwrap();
        assert_eq!(config.args[2], r"^(?://go:generate -command gen go run \./cmd/gen|//go:generate gen)$");
        assert_eq!(directive_run("//go:generate a\n", 0, "//go:generate a").unwrap(), ["//go:generate a"]);
    }

    #[test]
    fn a_repeated_directive_cannot_run_alone() {
        let text =
            "package p\n//go:generate go run ./cmd/gen\n\n//go:generate go run ./cmd/gen \n//go:generate other\n";
        assert_eq!(directive_run(text, 3, "//go:generate go run ./cmd/gen"), None);
        assert!(directive_run(text, 4, "//go:generate other").is_some());
        assert_eq!(repeated_directives(text).into_iter().collect::<Vec<_>>(), ["//go:generate go run ./cmd/gen"]);
    }
}
