//! The per-type forms of the run configuration dialog (web: `features/run/types.ts`, `goTypes.ts`,
//! `pythonTypes.ts`, `jvmTypes.ts`): each type has fields stored in `params`, and the command line they produce.

use crate::run::join_args;
use ide_run::RunConfig;
use ide_run::import::split_args;
use std::collections::BTreeMap;

pub type Params = BTreeMap<String, String>;

pub const CLASSPATH: &str = "${classpath}";
pub const TEST_CLASSPATH: &str = "${testClasspath}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Text,
    Area,
    Select(&'static [(&'static str, &'static str)]),
    Check,
    /// The Python interpreter: Project default, a detected interpreter, or a command of its own.
    Interpreter,
    /// The Node interpreter: Project default (empty), a detected install, or the path typed in the field.
    NodeInterpreter,
}

pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub control: Control,
    pub required: bool,
    pub visible: fn(&Params) -> bool,
}

pub struct Line {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

pub struct Type {
    pub id: &'static str,
    pub label: &'static str,
    pub owns_cwd: bool,
    pub defaults: &'static [(&'static str, &'static str)],
    pub fields: &'static [Field],
    pub line: fn(&Params) -> Line,
    pub from: fn(&RunConfig) -> Option<Params>,
}

const fn f(key: &'static str, label: &'static str) -> Field {
    Field { key, label, control: Control::Text, required: false, visible: |_| true }
}
const fn req(key: &'static str, label: &'static str) -> Field {
    Field { required: true, ..f(key, label) }
}
const fn sel(key: &'static str, label: &'static str, options: &'static [(&'static str, &'static str)]) -> Field {
    Field { control: Control::Select(options), ..f(key, label) }
}
const fn node_interpreter(key: &'static str) -> Field {
    Field { control: Control::NodeInterpreter, ..f(key, "Node interpreter") }
}
const fn check(key: &'static str, label: &'static str) -> Field {
    Field { control: Control::Check, ..f(key, label) }
}
const fn only(field: Field, visible: fn(&Params) -> bool) -> Field {
    Field { visible, ..field }
}

fn p<'a>(params: &'a Params, key: &str) -> &'a str {
    params.get(key).map_or("", String::as_str)
}
fn words(params: &Params, key: &str) -> Vec<String> {
    split_args(p(params, key))
}
fn line(command: impl Into<String>, args: Vec<String>) -> Line {
    Line { command: command.into(), args, cwd: None }
}
/// The JRE's `java` when one is chosen, else the stored executable (`jreJava` in `jvmTypes.ts`).
fn java(params: &Params) -> String {
    let (home, executable) = (p(params, "jre"), p(params, "executable"));
    if home.is_empty() {
        return if executable.is_empty() { "java".to_owned() } else { executable.to_owned() };
    }
    let name = if cfg!(windows) { "java.exe" } else { "java" };
    let slashed = home.to_ascii_lowercase().replace('\\', "/");
    let named = slashed.strip_suffix(".exe").unwrap_or(&slashed).ends_with("/bin/java");
    if named { home.to_owned() } else { format!("{}/bin/{name}", home.trim_end_matches(['/', '\\'])) }
}
fn main_class(args: &[String]) -> Option<&String> {
    let cp = args.iter().position(|a| a == "-cp" || a == "-classpath" || a == "--class-path")?;
    args.get(cp + 2)
}
fn cwd_of(params: &Params, key: &str) -> Option<String> {
    Some(p(params, key).trim().to_owned()).filter(|d| !d.is_empty())
}
fn name_of(command: &str) -> &str {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(base)
}
fn dir(c: &RunConfig) -> String {
    c.cwd.as_ref().map(|d| d.0.display().to_string()).unwrap_or_default()
}
fn params(pairs: &[(&str, String)]) -> Params {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

static SHELL: Type = Type {
    id: "shell",
    label: "Shell Script",
    owns_cwd: false,
    defaults: &[("mode", "file")],
    fields: &[
        sel("mode", "Execute", &[("file", "Script file"), ("text", "Script text"), ("command", "Command line")]),
        only(req("path", "Script path"), |q| p(q, "mode") == "file"),
        only(f("options", "Script options"), |q| p(q, "mode") == "file"),
        only(f("interpreter", "Interpreter path"), |q| p(q, "mode") == "file"),
        only(f("interpreterOptions", "Interpreter options"), |q| {
            p(q, "mode") == "file" && !p(q, "interpreter").is_empty()
        }),
        only(Field { control: Control::Area, ..req("script", "Script text") }, |q| p(q, "mode") == "text"),
        only(req("command", "Command"), |q| p(q, "mode") == "command"),
        only(f("args", "Arguments"), |q| p(q, "mode") == "command"),
    ],
    line: |q| match p(q, "mode") {
        "text" => line(p(q, "script"), vec![]),
        "file" if p(q, "interpreter").trim().is_empty() => line(p(q, "path"), words(q, "options")),
        "file" => {
            let args = [words(q, "interpreterOptions"), vec![p(q, "path").to_owned()], words(q, "options")].concat();
            line(p(q, "interpreter").trim(), args)
        }
        _ => line(p(q, "command"), words(q, "args")),
    },
    from: |c| Some(params(&[("mode", "command".into()), ("command", c.command.clone()), ("args", join_args(&c.args))])),
};

static PROGRAM: Type = Type {
    id: "program",
    label: "Program",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("program", "Executable"), f("arguments", "Program arguments")],
    line: |q| line(p(q, "program"), words(q, "arguments")),
    from: |c| {
        (!c.args.is_empty() || !c.command.contains(char::is_whitespace))
            .then(|| params(&[("program", c.command.clone()), ("arguments", join_args(&c.args))]))
    },
};

const MANAGERS: &[(&str, &str)] = &[("npm", "npm"), ("pnpm", "pnpm"), ("yarn", "yarn"), ("bun", "bun")];
const NPM_COMMANDS: &[(&str, &str)] = &[
    ("run", "run"),
    ("test", "test"),
    ("start", "start"),
    ("install", "install"),
    ("ci", "ci"),
    ("publish", "publish"),
    ("pack", "pack"),
];

static NPM: Type = Type {
    id: "npm",
    label: "npm",
    owns_cwd: true,
    defaults: &[("command", "run")],
    fields: &[
        f("packageDir", "package.json directory"),
        sel("command", "Command", NPM_COMMANDS),
        only(req("script", "Script"), |q| p(q, "command") == "run"),
        f("arguments", "Arguments"),
        sel("packageManager", "Package manager", MANAGERS),
        node_interpreter("nodeInterpreter"),
    ],
    line: |q| {
        let command = if p(q, "command").is_empty() { "run" } else { p(q, "command") };
        let script = if command == "run" { vec![p(q, "script").to_owned()] } else { vec![] };
        let args = [vec![command.to_owned()], script, words(q, "arguments")].concat();
        let manager = if p(q, "packageManager").is_empty() { "npm" } else { p(q, "packageManager") };
        let exec = Some(p(q, "executable")).filter(|e| name_of(e) == manager).unwrap_or(manager);
        Line { command: exec.to_owned(), args, cwd: cwd_of(q, "packageDir") }
    },
    from: |c| {
        let manager = name_of(&c.command);
        let (command, rest) = c.args.split_first()?;
        if !MANAGERS.iter().any(|m| m.0 == manager) || !NPM_COMMANDS.iter().any(|m| m.0 == command) {
            return None;
        }
        let (script, rest) = if command == "run" {
            (rest.first().cloned().unwrap_or_default(), rest.get(1..).unwrap_or(&[]))
        } else {
            (String::new(), rest)
        };
        let mut q = params(&[
            ("packageManager", manager.into()),
            ("command", command.clone()),
            ("script", script),
            ("arguments", join_args(rest)),
            ("packageDir", dir(c)),
        ]);
        if c.command != manager {
            q.insert("executable".into(), c.command.clone());
        }
        Some(q)
    },
};

const NODE_VALUE_OPTIONS: &[&str] = &[
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "-C",
    "--conditions",
    "--env-file",
    "-e",
    "--eval",
    "-p",
    "--print",
    "--run",
    "--watch-path",
    "--input-type",
    "--inspect-port",
    "--debug-port",
    "--test-reporter",
    "--test-reporter-destination",
    "--env-file-if-exists",
    "--disable-warning",
];

/// `(node options, file, application arguments)` of a Node command line; no file when only options follow.
pub fn split_node_args(args: &[String]) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut i = 0;
    while args.get(i).is_some_and(|a| a.starts_with('-')) {
        i += if NODE_VALUE_OPTIONS.contains(&args[i].as_str()) { 2 } else { 1 };
    }
    match args.get(i) {
        None => (args.to_vec(), None, vec![]),
        Some(file) => (args[..i].to_vec(), Some(file.clone()), args[i + 1..].to_vec()),
    }
}

static NODE: Type = Type {
    id: "node",
    label: "Node.js",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        node_interpreter("interpreter"),
        f("nodeOptions", "Node options"),
        req("file", "JavaScript file"),
        f("arguments", "Application arguments"),
    ],
    line: |q| {
        let file = p(q, "file").trim();
        let args = [
            words(q, "nodeOptions"),
            if file.is_empty() { vec![] } else { vec![file.to_owned()] },
            words(q, "arguments"),
        ]
        .concat();
        line(if p(q, "interpreter").trim().is_empty() { "node" } else { p(q, "interpreter").trim() }, args)
    },
    from: |c| {
        if c.is_test || !["node", "tsx", "ts-node"].contains(&name_of(&c.command)) {
            return None;
        }
        let (options, file, rest) = split_node_args(&c.args);
        if file.is_none() && (!c.args.is_empty() || c.extras.params.is_empty()) {
            return None;
        }
        let mut q = params(&[
            ("nodeOptions", join_args(&options)),
            ("file", file.unwrap_or_default()),
            ("arguments", join_args(&rest)),
        ]);
        if c.command != "node" {
            q.insert("interpreter".into(), c.command.clone());
        }
        Some(q)
    },
};

/// `-tags=a,b` from the form's build tags (spaces or commas between them), or nothing.
fn go_tags(params: &Params) -> Vec<String> {
    let tags: Vec<&str> =
        p(params, "buildTags").split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    if tags.is_empty() { vec![] } else { vec![format!("-tags={}", tags.join(","))] }
}

/// The Go kinds that build the program (not Go Remote or Go Core Dump).
fn builds(params: &Params) -> bool {
    !matches!(p(params, "goKind"), "remote" | "core")
}

/// `host:port` of a Go Remote configuration's Delve server.
pub fn go_remote_address(params: &Params) -> String {
    let host = p(params, "host").trim();
    format!("{}:{}", if host.is_empty() { "localhost" } else { host }, p(params, "port").trim())
}

static GO: Type = Type {
    id: "go",
    label: "Go",
    owns_cwd: false,
    defaults: &[
        ("goKind", "build"),
        ("scope", "package"),
        ("target", "."),
        ("runAfterBuild", "true"),
        ("useTags", "true"),
        ("host", "localhost"),
        ("port", "2345"),
    ],
    fields: &[
        sel(
            "goKind",
            "Go configuration",
            &[
                ("build", "Go Build"),
                ("run", "Go Run"),
                ("test", "Go Test"),
                ("remote", "Go Remote"),
                ("core", "Go Core Dump"),
            ],
        ),
        only(req("host", "Host"), |q| p(q, "goKind") == "remote"),
        only(req("port", "Port"), |q| p(q, "goKind") == "remote"),
        only(req("binary", "Executable"), |q| p(q, "goKind") == "core"),
        only(req("coreFile", "Core dump"), |q| p(q, "goKind") == "core"),
        only(sel("scope", "Run kind", &[("directory", "Directory"), ("file", "File"), ("package", "Package")]), builds),
        only(req("target", "Target"), builds),
        only(f("outputDir", "Output directory"), |q| p(q, "goKind") == "build"),
        only(check("runAfterBuild", "Run after build"), |q| p(q, "goKind") == "build"),
        only(f("workDir", "Working directory"), |q| {
            p(q, "goKind") == "run" || (p(q, "goKind") == "build" && p(q, "runAfterBuild") == "true")
        }),
        only(f("pattern", "Pattern"), |q| p(q, "goKind") == "test"),
        only(f("buildTags", "Build tags"), builds),
        only(f("goos", "GOOS"), builds),
        only(f("goarch", "GOARCH"), builds),
        only(f("toolArgs", "Go tool arguments"), builds),
        only(check("useTags", "Use all custom build tags"), builds),
        only(f("programArgs", "Program arguments"), builds),
        f("module", "Module"),
    ],
    line: |q| {
        let tool = [go_tags(q), words(q, "toolArgs")].concat();
        let target = if p(q, "target").trim().is_empty() { "." } else { p(q, "target").trim() };
        let targets: Vec<String> = if p(q, "scope") == "file" {
            target.split('|').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect()
        } else {
            vec![target.to_owned()]
        };
        let command = if p(q, "executable").is_empty() { "go" } else { p(q, "executable") };
        // Debug-only kinds: run, they open Delve's own client on the server or the dump.
        match p(q, "goKind") {
            "remote" => return line("dlv", vec!["connect".into(), go_remote_address(q)]),
            "core" => return line("dlv", vec!["core".into(), p(q, "binary").into(), p(q, "coreFile").into()]),
            _ => {}
        }
        let args = match p(q, "goKind") {
            "test" => {
                let pattern = if p(q, "pattern").is_empty() {
                    vec![]
                } else {
                    vec!["-run".to_owned(), p(q, "pattern").to_owned()]
                };
                let program = if p(q, "programArgs").trim().is_empty() {
                    vec![]
                } else {
                    [vec!["-args".to_owned()], words(q, "programArgs")].concat()
                };
                [vec!["test".to_owned()], tool, pattern, targets, program].concat()
            }
            "run" => [vec!["run".to_owned()], tool, targets, words(q, "programArgs")].concat(),
            _ => [vec!["build".to_owned()], tool, targets].concat(),
        };
        line(command, args)
    },
    from: |c| {
        let (op, rest) = c.args.split_first()?;
        if !["run", "build", "test"].contains(&op.as_str()) || rest.len() != 1 || rest[0].starts_with('-') {
            return None;
        }
        Some(params(&[
            ("goKind", if op == "test" { "test" } else { "build" }.into()),
            ("scope", "package".into()),
            ("target", rest[0].clone()),
            ("runAfterBuild", (op == "run").to_string()),
            ("module", dir(c)),
            ("executable", c.command.clone()),
        ]))
    },
};

fn workflow_line(q: &Params, mode: &str) -> Line {
    let mut args = words(q, "options");
    args.push(mode.to_owned());
    let file = p(q, "script").trim();
    args.push(if file.starts_with('-') { format!("./{file}") } else { file.to_owned() });
    args.extend(words(q, "args"));
    line(p(q, "command").trim(), args)
}

fn workflow_params(c: &RunConfig, name: &str, mode: &str) -> Option<Params> {
    if name_of(&c.command) != name || c.args.first()?.as_str() != mode {
        return None;
    }
    Some(params(&[
        ("command", c.command.clone()),
        ("script", c.args.get(1)?.clone()),
        ("args", join_args(&c.args[2..])),
    ]))
}

static SCIENCE_CONTAINER: Type = Type {
    id: "science-container",
    label: "Scientific Container",
    owns_cwd: false,
    defaults: &[("runtime", "docker"), ("tool", "python3"), ("args", "analysis.py")],
    fields: &[
        sel(
            "runtime",
            "Local runtime",
            &[("docker", "Docker"), ("podman", "Podman"), ("apptainer", "Apptainer"), ("singularity", "Singularity")],
        ),
        f("executable", "Runtime executable override"),
        req("image", "Existing image or local SIF"),
        req("tool", "Executable inside image"),
        f("args", "Arguments in /workspace"),
        check("readOnly", "Mount working directory read-only"),
    ],
    line: |q| {
        let exe = p(q, "executable").trim();
        let mut args = vec![p(q, "image").trim().to_owned(), p(q, "tool").trim().to_owned()];
        args.extend(words(q, "args"));
        line(if exe.is_empty() { p(q, "runtime") } else { exe }, args)
    },
    from: |_| None,
};

static NEXTFLOW: Type = Type {
    id: "nextflow",
    label: "Nextflow",
    owns_cwd: false,
    defaults: &[("command", "nextflow"), ("script", "main.nf")],
    fields: &[
        req("command", "Nextflow executable"),
        f("options", "Launcher options"),
        req("script", "Workflow script"),
        f("args", "Arguments"),
    ],
    line: |q| workflow_line(q, "run"),
    from: |c| workflow_params(c, "nextflow", "run"),
};

static SNAKEMAKE: Type = Type {
    id: "snakemake",
    label: "Snakemake",
    owns_cwd: false,
    defaults: &[("command", "snakemake"), ("script", "Snakefile"), ("args", "--cores 1")],
    fields: &[
        req("command", "Snakemake executable"),
        f("options", "Launcher options"),
        req("script", "Workflow script"),
        f("args", "Arguments"),
    ],
    line: |q| workflow_line(q, "--snakefile"),
    from: |c| workflow_params(c, "snakemake", "--snakefile"),
};

static R_SCRIPT: Type = Type {
    id: "r",
    label: "R Script",
    owns_cwd: false,
    defaults: &[("command", "Rscript"), ("script", "main.R")],
    fields: &[
        req("command", "Rscript executable"),
        f("interpreterOptions", "Interpreter options"),
        req("script", "R script"),
        f("args", "Arguments"),
        f("renvProject", "renv project"),
    ],
    line: |q| {
        let mut args = words(q, "interpreterOptions");
        if !p(q, "renvProject").trim().is_empty() {
            args.extend(["--no-environ".into(), "--no-site-file".into()]);
        }
        let script = p(q, "script").trim();
        args.push(if script.starts_with('-') { format!("./{script}") } else { script.to_owned() });
        args.extend(words(q, "args"));
        line(p(q, "command").trim(), args)
    },
    from: |c| {
        let (script, args) = c.args.split_first()?;
        if !name_of(&c.command).eq_ignore_ascii_case("Rscript") || script.starts_with('-') {
            return None;
        }
        Some(params(&[("command", c.command.clone()), ("script", script.clone()), ("args", join_args(args))]))
    },
};

static PYTHON: Type = Type {
    id: "python",
    label: "Python",
    owns_cwd: false,
    defaults: &[("mode", "script"), ("command", "python3")],
    fields: &[
        sel("mode", "Execute", &[("script", "Script file"), ("module", "Module")]),
        only(req("script", "Script path"), |q| p(q, "mode") != "module"),
        only(req("module", "Module"), |q| p(q, "mode") == "module"),
        f("args", "Arguments"),
        Field { control: Control::Interpreter, ..f("interpreter", "Interpreter") },
        only(req("command", "Command"), crate::python::custom_command_visible),
        f("interpreterOptions", "Interpreter options"),
        f("runnerArgs", "Runner arguments"),
    ],
    line: |q| {
        let module = p(q, "mode") == "module";
        let target = p(q, if module { "module" } else { "script" }).trim();
        let program = match (target.is_empty(), module) {
            (true, _) => vec![],
            (false, true) => vec!["-m".to_owned(), target.to_owned()],
            (false, false) => vec![target.to_owned()],
        };
        let command = if p(q, "command").trim().is_empty() { "python3" } else { p(q, "command").trim() };
        line(command, [words(q, "runnerArgs"), words(q, "interpreterOptions"), program, words(q, "args")].concat())
    },
    from: |c| {
        if c.kind != "python" {
            return None;
        }
        let at = c.args.iter().position(|a| a == "-m" || a.ends_with(".py") || a.ends_with(".pyw"))?;
        let module = c.args[at] == "-m";
        let skip = at + if module { 1 } else { 0 };
        let target = c.args.get(skip)?.clone();
        Some(params(&[
            ("mode", if module { "module" } else { "script" }.into()),
            (if module { "module" } else { "script" }, target),
            ("args", join_args(&c.args[skip + 1..])),
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..at])),
        ]))
    },
};

static PYTEST: Type = Type {
    id: "pytest",
    label: "pytest",
    owns_cwd: false,
    defaults: &[("command", "pytest")],
    fields: &[
        req("command", "Command"),
        f("runnerArgs", "Runner arguments"),
        f("target", "Target"),
        f("options", "pytest options"),
    ],
    line: |q| {
        let mut args = words(q, "runnerArgs");
        args.extend(words(q, "target"));
        args.extend(words(q, "options"));
        line(if p(q, "command").trim().is_empty() { "pytest" } else { p(q, "command").trim() }, args)
    },
    from: |c| {
        if c.kind != "pytest" {
            return None;
        }
        let m = c.args.iter().position(|a| a == "-m");
        let runner = if c.args.starts_with(&["run".into(), "pytest".into()]) {
            2
        } else if let Some(m) = m.filter(|m| c.args.get(m + 1).is_some_and(|a| a == "pytest")) {
            m + 2
        } else if name_of(&c.command) == "pytest" {
            0
        } else {
            return None;
        };
        let rest = &c.args[runner..];
        let (target, options) = match rest.split_first() {
            Some((t, o)) if !t.starts_with('-') => (join_args(std::slice::from_ref(t)), join_args(o)),
            _ => (String::new(), join_args(rest)),
        };
        Some(params(&[
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..runner])),
            ("target", target),
            ("options", options),
        ]))
    },
};

const RUBY_TOOLS: [&str; 4] = ["ruby", "bundle", "rake", "rspec"];

/// The launcher for `want` (`bundle` or the tool) from the Launcher field: the other Ruby tool of the same
/// interpreter (`/v/bin/ruby` with Bundler ticked) means its sibling; anything else (a binstub) stays.
fn ruby_launcher(given: &str, want: &str) -> String {
    let given = given.trim();
    if given.is_empty() {
        return want.to_owned();
    }
    let current = name_of(given);
    if current == want || !RUBY_TOOLS.contains(&current) {
        return given.to_owned();
    }
    let dir = given.rfind(['/', '\\']).map_or("", |i| &given[..=i]);
    let exe = if given.to_ascii_lowercase().ends_with(".exe") { ".exe" } else { "" };
    format!("{dir}{want}{exe}")
}

/// `bundle exec <tool>` or `<tool>`, through the Launcher when one is set.
fn ruby_tool(q: &Params, name: &str) -> (String, Vec<String>) {
    if p(q, "bundler") == "true" {
        (ruby_launcher(p(q, "command"), "bundle"), vec!["exec".into(), name.into()])
    } else {
        (ruby_launcher(p(q, "command"), name), Vec::new())
    }
}

/// `bundle exec <tool> rest…` / `<tool> rest…`: the launcher (empty when bare), the Bundler flag and the rest.
fn ruby_unwrap<'a>(c: &'a RunConfig, name: &str) -> Option<(String, &'static str, &'a [String])> {
    let cmd = name_of(&c.command);
    let launcher = if c.command == cmd { String::new() } else { c.command.clone() };
    if cmd == "bundle" && c.args.first().is_some_and(|a| a == "exec") && c.args.get(1).is_some_and(|a| a == name) {
        return Some((launcher, "true", &c.args[2..]));
    }
    (cmd == name).then_some((launcher, "", &c.args[..]))
}

/// The first operand (script, spec target or task): not an option, nor the value of the option before it.
fn operand_index(args: &[String], value_options: &[&str], operand: fn(&str) -> bool) -> Option<usize> {
    for (i, a) in args.iter().enumerate() {
        if a == "--" {
            return (i + 1 < args.len()).then_some(i + 1);
        }
        if a.starts_with('-') {
            continue;
        }
        let prev = if i > 0 { args[i - 1].as_str() } else { "" };
        let value = prev.starts_with('-') && !prev.contains('=') && (value_options.contains(&prev) || !operand(a));
        if !value {
            return Some(i);
        }
    }
    None
}

const RUBY_VALUE_OPTIONS: &[&str] = &[
    "-I",
    "-r",
    "-C",
    "-E",
    "-e",
    "-F",
    "--encoding",
    "--external-encoding",
    "--internal-encoding",
    "--enable",
    "--disable",
    "--dump",
];
const RSPEC_VALUE_OPTIONS: &[&str] = &[
    "-I",
    "-r",
    "--require",
    "-O",
    "--options",
    "-P",
    "--pattern",
    "--exclude-pattern",
    "--default-path",
    "-o",
    "--out",
    "--deprecation-out",
    "-f",
    "--format",
    "-e",
    "--example",
    "-E",
    "--example-matches",
    "-t",
    "--tag",
    "--seed",
    "--order",
];
const RAKE_VALUE_OPTIONS: &[&str] = &[
    "-f",
    "--rakefile",
    "-I",
    "--libdir",
    "-r",
    "--require",
    "-R",
    "--rakelibdir",
    "-j",
    "--jobs",
    "-C",
    "--directory",
    "-e",
    "--execute",
    "-E",
    "--execute-continue",
    "-p",
    "--execute-print",
];

fn looks_like_script(a: &str) -> bool {
    a.contains(['/', '\\']) || a.ends_with(".rb")
}

/// `spec`, `.`, a path, `a_spec.rb`, `a_spec.rb:12`, `a_spec.rb[1:2]`.
fn looks_like_spec_target(a: &str) -> bool {
    let base = a.split_once(['[', ':']).map_or(a, |(b, _)| b);
    a.contains(['/', '\\']) || base.ends_with(".rb") || a == "spec" || a == "."
}

const BUNDLER: Field = check("bundler", "Run with Bundler (bundle exec)");
const LAUNCHER: Field = f("command", "Launcher");

/// The command line of a .NET project's params (`dotnetCommand` in `dotnetTypes.ts`).
fn dotnet_line(q: &Params) -> Line {
    let executable = p(q, "executable");
    let mut args: Vec<String> = Vec::new();
    if p(q, "watch") == "true" {
        // Without it, an edit hot reload can't apply stops to ask before restarting.
        args.extend(["watch".into(), "--non-interactive".into()]);
    }
    args.extend(["run".into(), "--project".into(), p(q, "project").trim().to_owned()]);
    for (flag, key) in [("--framework", "framework"), ("--configuration", "configuration")] {
        if !p(q, key).trim().is_empty() {
            args.extend([flag.into(), p(q, key).trim().to_owned()]);
        }
    }
    match p(q, "launchProfile").trim() {
        "" => args.push("--no-launch-profile".into()),
        profile => args.extend(["--launch-profile".into(), profile.to_owned()]),
    }
    let program = words(q, "programArgs");
    if !program.is_empty() {
        args.push("--".into());
        args.extend(program);
    }
    line(if executable.is_empty() { "dotnet" } else { executable }, args)
}

/// The fields of a `dotnet run` command line, `None` when it uses anything the form can't show.
fn dotnet_params(c: &RunConfig) -> Option<Params> {
    if name_of(&c.command) != "dotnet" {
        return None;
    }
    let mut args = c.args.iter().map(String::as_str).peekable();
    let mut q = params(&[("project", String::new())]);
    if args.next_if_eq(&"watch").is_some() {
        q.insert("watch".into(), "true".into());
        args.next_if_eq(&"--non-interactive");
    }
    args.next_if_eq(&"run")?;
    while let Some(arg) = args.next() {
        let key = match arg {
            "--" => {
                let rest: Vec<String> = args.map(str::to_owned).collect();
                q.insert("programArgs".into(), join_args(&rest));
                break;
            }
            "--no-launch-profile" => continue,
            "--project" => "project",
            "--framework" => "framework",
            "--configuration" => "configuration",
            "--launch-profile" => "launchProfile",
            _ => return None,
        };
        q.insert(key.into(), args.next()?.to_owned());
    }
    if c.command != "dotnet" {
        q.insert("executable".into(), c.command.clone());
    }
    Some(q)
}

/// The program arguments of a resolved .NET configuration: its own, else its launch profile's.
pub fn dotnet_program_args(params: &Params) -> Vec<String> {
    let key = if p(params, "programArgs").trim().is_empty() { "profileArgs" } else { "programArgs" };
    words(params, key)
}

/// The command line that starts a resolved .NET configuration (`run_dotnet_resolve`). The profile is applied already, so
/// environment and working directory edits also count on older SDKs.
pub fn dotnet_resolved(mut config: RunConfig) -> RunConfig {
    let mut q = config.extras.params.clone();
    q.remove("launchProfile");
    q.remove("programArgs");
    let mut args = dotnet_line(&q).args;
    let program = dotnet_program_args(&config.extras.params);
    if !program.is_empty() {
        args.push("--".into());
        args.extend(program);
    }
    config.args = args;
    // With a piped stdin, dotnet watch outlives Stop's interrupt once an ASP.NET Core app has shut down.
    if p(&q, "watch") == "true" && config.extras.stdin_file.is_none() {
        config.extras.emulate_terminal = true;
    }
    config
}

static DOTNET: Type = Type {
    id: "dotnet",
    label: ".NET Project",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("project", ".NET project"),
        f("framework", "Target framework"),
        f("launchProfile", "Launch profile"),
        f("programArgs", "Program arguments"),
        check("watch", "Run with dotnet watch"),
    ],
    line: dotnet_line,
    from: dotnet_params,
};

static RUBY: Type = Type {
    id: "ruby",
    label: "Ruby",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("script", "Ruby script"),
        f("scriptArgs", "Script arguments"),
        f("rubyArgs", "Ruby arguments"),
        BUNDLER,
        LAUNCHER,
    ],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "ruby");
        args.extend([words(q, "rubyArgs"), words(q, "script"), words(q, "scriptArgs")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "ruby" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "ruby")?;
        let Some(at) = operand_index(rest, RUBY_VALUE_OPTIONS, looks_like_script) else {
            // `ruby` alone is a new configuration; options without a script (`ruby -e …`) stay a command.
            return rest.is_empty().then(|| params(&[("command", command), ("bundler", bundler.into())]));
        };
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("rubyArgs", join_args(&rest[..at])),
            ("script", join_args(&rest[at..=at])),
            ("scriptArgs", join_args(&rest[at + 1..])),
        ]))
    },
};

static RAKE: Type = Type {
    id: "rake",
    label: "Rake",
    owns_cwd: false,
    defaults: &[("bundler", "true")],
    fields: &[f("task", "Task"), f("options", "Rake options"), BUNDLER, LAUNCHER],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "rake");
        args.extend([words(q, "options"), words(q, "task")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "rake" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "rake")?;
        let at = operand_index(rest, RAKE_VALUE_OPTIONS, |_| true).unwrap_or(rest.len());
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("options", join_args(&rest[..at])),
            ("task", join_args(&rest[at..])),
        ]))
    },
};

static RSPEC: Type = Type {
    id: "rspec",
    label: "RSpec",
    owns_cwd: false,
    defaults: &[("bundler", "true")],
    fields: &[f("target", "Target"), f("options", "RSpec options"), BUNDLER, LAUNCHER],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "rspec");
        args.extend([words(q, "options"), words(q, "target")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "rspec" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "rspec")?;
        let at = operand_index(rest, RSPEC_VALUE_OPTIONS, looks_like_spec_target).unwrap_or(rest.len());
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("options", join_args(&rest[..at])),
            ("target", join_args(&rest[at..])),
        ]))
    },
};

fn build_line(q: &Params, wrapper: (&str, &str), vm: fn(&Params) -> Vec<String>) -> Line {
    let (unix, plain) = wrapper;
    let wanted = if p(q, "wrapper") == "true" { unix } else { plain };
    let command = if name_of(p(q, "executable")) == wanted && !p(q, "executable").is_empty() {
        p(q, "executable").to_owned()
    } else if p(q, "wrapper") == "true" {
        format!("./{unix}")
    } else {
        plain.to_owned()
    };
    let args = [words(q, "tasks"), words(q, "arguments"), vm(q)].concat();
    Line { command, args, cwd: cwd_of(q, "projectDir") }
}

fn build_from(c: &RunConfig, unix: &str, plain: &str) -> Option<Params> {
    let name = name_of(&c.command);
    if name != unix && name != plain {
        return None;
    }
    let mut q = params(&[
        ("executable", c.command.clone()),
        ("projectDir", dir(c)),
        ("tasks", join_args(&c.args)),
        ("arguments", String::new()),
    ]);
    if name == unix {
        q.insert("wrapper".into(), "true".into());
    }
    Some(q)
}

const MAVEN_TEST_GOALS: &[&str] = &["test", "verify", "integration-test", "surefire:test", "failsafe:integration-test"];
fn is_spring_run(goal: &str) -> bool {
    goal == "spring-boot:run" || (goal.contains(":spring-boot-maven-plugin:") && goal.ends_with(":run"))
}

fn maven_vm(q: &Params) -> Vec<String> {
    let goals = words(q, "tasks");
    let vm = words(q, "vmOptions");
    let joined = vm
        .iter()
        .map(|a| {
            if !a.is_empty() && !a.contains(char::is_whitespace) && !a.contains(['"', '\'']) {
                a.clone()
            } else if a.contains('"') {
                format!("'{a}'")
            } else {
                format!("\"{a}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = vec![];
    if goals.iter().any(|g| is_spring_run(g)) {
        if !vm.is_empty() {
            out.push(format!("-Dspring-boot.run.jvmArguments={joined}"));
        }
        if !p(q, "activeProfiles").trim().is_empty() {
            out.push(format!("-Dspring-boot.run.profiles={}", p(q, "activeProfiles").trim()));
        }
    } else if !vm.is_empty() && goals.iter().any(|g| MAVEN_TEST_GOALS.contains(&g.as_str())) {
        out.push(format!("-DargLine={joined}"));
    }
    out
}

static GRADLE: Type = Type {
    id: "gradle",
    label: "Gradle",
    owns_cwd: true,
    defaults: &[("wrapper", "true")],
    fields: &[
        f("projectDir", "Gradle project"),
        req("tasks", "Tasks"),
        f("arguments", "Arguments"),
        check("wrapper", "Use the Gradle wrapper"),
    ],
    line: |q| build_line(q, ("gradlew", "gradle"), |_| vec![]),
    from: |c| build_from(c, "gradlew", "gradle"),
};

static MAVEN: Type = Type {
    id: "maven",
    label: "Maven",
    owns_cwd: true,
    defaults: &[],
    fields: &[
        f("projectDir", "Maven project"),
        req("tasks", "Goals"),
        f("arguments", "Arguments"),
        f("vmOptions", "VM options"),
        f("activeProfiles", "Active profiles"),
        check("wrapper", "Use the Maven wrapper"),
    ],
    line: |q| build_line(q, ("mvnw", "mvn"), maven_vm),
    from: |c| build_from(c, "mvnw", "mvn"),
};

fn test_kind(q: &Params) -> &str {
    match p(q, "testKind") {
        "" => "class",
        kind => kind,
    }
}

/// JUnit (and Kotest) tests of a module through its Gradle or Maven build: all, a package, a class, a method or
/// class patterns (`junitType.ts`). The command line is the build's own, so the test tree and Rerun Failed work.
fn junit_line(q: &Params) -> Line {
    let maven = p(q, "runner") == "maven";
    let (class, method, package) = (p(q, "className").trim(), p(q, "methodName").trim(), p(q, "packageName").trim());
    let filters: Vec<String> = match test_kind(q) {
        "package" if !package.is_empty() => {
            vec![if maven { format!("{package}.**.*") } else { format!("{package}.*") }]
        }
        "class" if !class.is_empty() => vec![class.to_owned()],
        "method" if !class.is_empty() && !method.is_empty() => {
            vec![if maven { format!("{class}#{method}") } else { format!("{class}.{method}") }]
        }
        "method" if !class.is_empty() => vec![class.to_owned()],
        "pattern" => p(q, "pattern").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let module = p(q, "module").trim().trim_start_matches(':');
    let wrapper = p(q, "wrapper") == "true";
    let (command, mut args) = if maven {
        let mut args = vec!["test".to_owned()];
        if !module.is_empty() {
            args.extend(["-pl".to_owned(), module.to_owned()]);
        }
        if !filters.is_empty() {
            args.push(format!("-Dtest={}", filters.join(",")));
        }
        (if wrapper { "./mvnw" } else { "mvn" }, args)
    } else {
        let task = if module.is_empty() { "test".to_owned() } else { format!(":{module}:test") };
        let args = std::iter::once(task).chain(filters.into_iter().flat_map(|f| ["--tests".to_owned(), f])).collect();
        (if wrapper { "./gradlew" } else { "gradle" }, args)
    };
    args.extend(words(q, "arguments"));
    Line { command: command.to_owned(), args, cwd: cwd_of(q, "projectDir") }
}

static JUNIT: Type = Type {
    id: "junit",
    label: "JUnit",
    owns_cwd: true,
    defaults: &[("runner", "gradle"), ("testKind", "class"), ("wrapper", "true")],
    fields: &[
        sel("runner", "Build tool", &[("gradle", "Gradle"), ("maven", "Maven")]),
        f("projectDir", "Build project"),
        f("module", "Module (Gradle path or Maven module, empty: all)"),
        sel(
            "testKind",
            "Test kind",
            &[
                ("all", "All in module"),
                ("package", "All in package"),
                ("class", "Class"),
                ("method", "Method"),
                ("pattern", "Pattern"),
            ],
        ),
        only(req("packageName", "Package"), |q| test_kind(q) == "package"),
        only(req("className", "Class"), |q| matches!(test_kind(q), "class" | "method")),
        only(req("methodName", "Method"), |q| test_kind(q) == "method"),
        only(req("pattern", "Pattern (class names or patterns, comma separated)"), |q| test_kind(q) == "pattern"),
        f("arguments", "Arguments"),
        check("wrapper", "Use the build's wrapper"),
    ],
    line: junit_line,
    from: |_| None,
};

static APPLICATION: Type = Type {
    id: "application",
    label: "Application",
    owns_cwd: false,
    defaults: &[("classpath", CLASSPATH)],
    fields: &[
        req("mainClass", "Main class"),
        f("vmOptions", "VM options"),
        f("programArgs", "Program arguments"),
        f("jre", "JRE (JDK home, empty: the module's JDK)"),
        sel(
            "classpath",
            "Classpath",
            &[(CLASSPATH, "Runtime classpath of the module"), (TEST_CLASSPATH, "Test classpath of the module")],
        ),
        sel(
            "shortenCommandLine",
            "Shorten command line",
            &[
                ("", "Automatic"),
                ("none", "None (java -classpath)"),
                ("jarmanifest", "JAR manifest (java -cp classpath.jar)"),
                ("argfile", "@argfile (Java 9+)"),
            ],
        ),
    ],
    line: |q| {
        let main = p(q, "mainClass").trim();
        let cp = if p(q, "classpath").is_empty() { CLASSPATH } else { p(q, "classpath") };
        let args = [
            words(q, "vmOptions"),
            vec!["-cp".to_owned(), cp.to_owned()],
            if main.is_empty() { vec![] } else { vec![main.to_owned()] },
            words(q, "programArgs"),
        ]
        .concat();
        line(java(q), args)
    },
    from: |c| {
        if name_of(&c.command) != "java" {
            return None;
        }
        let cp = c.args.iter().position(|a| a == "-cp" || a == "-classpath" || a == "--class-path")?;
        let classpath = c.args.get(cp + 1)?;
        let main = c.args.get(cp + 2)?;
        if ![CLASSPATH, TEST_CLASSPATH].contains(&classpath.as_str()) || main.starts_with('-') {
            return None;
        }
        let mut q = params(&[
            ("mainClass", main.clone()),
            ("vmOptions", join_args(&c.args[..cp])),
            ("programArgs", join_args(&c.args[cp + 3..])),
            ("classpath", classpath.clone()),
        ]);
        if c.command != "java" {
            q.insert("executable".into(), c.command.clone());
        }
        if let Some(module) = &c.extras.module {
            q.insert("module".into(), if module.is_empty() { ".".into() } else { module.clone() });
        }
        Some(q)
    },
};

static JAR: Type = Type {
    id: "jar-application",
    label: "JAR Application",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("jarPath", "Path to JAR"), f("vmOptions", "VM options"), f("programArgs", "Program arguments")],
    line: |q| {
        let args = [
            words(q, "vmOptions"),
            vec!["-jar".to_owned(), p(q, "jarPath").trim().to_owned()],
            words(q, "programArgs"),
        ]
        .concat();
        line(java(q), args)
    },
    from: |c| {
        if name_of(&c.command) != "java" {
            return None;
        }
        let at = c.args.iter().position(|a| a == "-jar")?;
        let jar = c.args.get(at + 1)?;
        let mut q = params(&[
            ("jarPath", jar.clone()),
            ("vmOptions", join_args(&c.args[..at])),
            ("programArgs", join_args(&c.args[at + 2..])),
        ]);
        if c.command != "java" {
            q.insert("executable".into(), c.command.clone());
        }
        Some(q)
    },
};

const CARGO_COMMANDS: &[(&str, &str)] = &[
    ("run", "run"),
    ("test", "test"),
    ("nextest", "nextest run"),
    ("build", "build"),
    ("check", "check"),
    ("clippy", "clippy"),
    ("bench", "bench"),
    ("doc", "doc"),
];
const CARGO_TARGETS: &[(&str, &str)] = &[
    ("", "Default"),
    ("bin", "Binary (--bin)"),
    ("example", "Example (--example)"),
    ("test", "Integration test (--test)"),
    ("bench", "Benchmark (--bench)"),
    ("lib", "Library (--lib)"),
    ("doc", "Doctests (--doc)"),
];
const CARGO_PROFILES: &[(&str, &str)] = &[("dev", "dev"), ("release", "release")];
const BACKTRACES: &[(&str, &str)] =
    &[("", "As in the environment"), ("0", "Off (0)"), ("1", "On (1)"), ("full", "Full")];

fn named_target(q: &Params) -> bool {
    matches!(p(q, "targetKind"), "bin" | "example" | "test" | "bench")
}

/// Features as cargo takes them: one comma-separated list.
fn feature_list(text: &str) -> String {
    text.split([',', ' ']).map(str::trim).filter(|f| !f.is_empty()).collect::<Vec<_>>().join(",")
}

/// A typed Cargo configuration (RustRover's Cargo command form): `cargo [+toolchain] <command> [-p pkg]
/// [--bin x] [--features a,b] [--all-features] [--no-default-features] [--release] [args] [-- program args]`.
static CARGO: Type = Type {
    id: "cargo",
    label: "Cargo",
    owns_cwd: false,
    defaults: &[("command", "run"), ("profile", "dev")],
    fields: &[
        sel("command", "Command", CARGO_COMMANDS),
        f("package", "Package (-p)"),
        sel("targetKind", "Target", CARGO_TARGETS),
        only(req("target", "Target name"), named_target),
        f("features", "Features"),
        check("allFeatures", "All features"),
        check("noDefaultFeatures", "No default features"),
        sel("profile", "Profile", CARGO_PROFILES),
        f("toolchain", "Toolchain (+toolchain)"),
        f("arguments", "Cargo arguments"),
        f("programArgs", "Program arguments (after --)"),
        sel("backtrace", "RUST_BACKTRACE", BACKTRACES),
    ],
    line: |q| {
        let mut args = Vec::new();
        let toolchain = p(q, "toolchain").trim().trim_start_matches('+');
        if !toolchain.is_empty() {
            args.push(format!("+{toolchain}"));
        }
        match p(q, "command") {
            "" => args.push("run".into()),
            "nextest" => args.extend(["nextest".into(), "run".into()]),
            other => args.push(other.into()),
        }
        let package = p(q, "package").trim();
        if !package.is_empty() {
            args.extend(["-p".into(), package.into()]);
        }
        match p(q, "targetKind") {
            "lib" => args.push("--lib".into()),
            "doc" => args.push("--doc".into()),
            kind if named_target(q) => args.extend([format!("--{kind}"), p(q, "target").trim().to_owned()]),
            _ => {}
        }
        let features = feature_list(p(q, "features"));
        if !features.is_empty() {
            args.extend(["--features".into(), features]);
        }
        if p(q, "allFeatures") == "true" {
            args.push("--all-features".into());
        }
        if p(q, "noDefaultFeatures") == "true" {
            args.push("--no-default-features".into());
        }
        if p(q, "profile") == "release" {
            args.push("--release".into());
        }
        args.extend(words(q, "arguments"));
        let program = words(q, "programArgs");
        if !program.is_empty() {
            args.push("--".into());
            args.extend(program);
        }
        line("cargo", args)
    },
    from: |c| {
        if name_of(&c.command) != "cargo" {
            return None;
        }
        let (cargo, program) = match c.args.iter().position(|a| a == "--") {
            Some(i) => (&c.args[..i], Some(&c.args[i + 1..])),
            None => (&c.args[..], None),
        };
        let mut q = params(&[("profile", "dev".into())]);
        let mut rest = cargo.iter().peekable();
        if let Some(toolchain) = rest.peek().and_then(|a| a.strip_prefix('+')) {
            q.insert("toolchain".into(), toolchain.to_owned());
            rest.next();
        }
        let command = rest.next()?;
        let command = match command.as_str() {
            "nextest" if rest.next_if(|a| *a == "run").is_some() => "nextest",
            other if CARGO_COMMANDS.iter().any(|(id, _)| *id == other && other != "nextest") => other,
            _ => return None,
        };
        q.insert("command".into(), command.into());
        let mut extra = Vec::new();
        while let Some(a) = rest.next() {
            let mut value = |key: &str, q: &mut Params| rest.next().map(|v| q.insert(key.into(), v.clone())).is_some();
            let known = match a.as_str() {
                "-p" | "--package" if !q.contains_key("package") => value("package", &mut q),
                "--bin" | "--example" | "--test" | "--bench" if !q.contains_key("targetKind") => {
                    q.insert("targetKind".into(), a[2..].to_owned());
                    value("target", &mut q)
                }
                "--lib" | "--doc" if !q.contains_key("targetKind") => {
                    q.insert("targetKind".into(), a[2..].to_owned());
                    true
                }
                "--features" | "-F" if !q.contains_key("features") => value("features", &mut q),
                "--all-features" => q.insert("allFeatures".into(), "true".into()).is_none(),
                "--no-default-features" => q.insert("noDefaultFeatures".into(), "true".into()).is_none(),
                "--release" | "-r" => {
                    q.insert("profile".into(), "release".into());
                    true
                }
                _ => false,
            };
            if !known {
                extra.push(a.clone());
            }
        }
        q.insert("arguments".into(), join_args(&extra));
        q.insert("programArgs".into(), program.map(join_args).unwrap_or_default());
        let backtrace = c.env.get("RUST_BACKTRACE").map_or("", String::as_str);
        if BACKTRACES.iter().any(|(v, _)| *v == backtrace) {
            q.insert("backtrace".into(), backtrace.to_owned());
        }
        Some(q)
    },
};

/// Builds an Android app module, installs its APK on the device `ANDROID_SERIAL` names (adb's own variable) and
/// starts it, then runs while the app does. Arguments: Gradle, its task, the APK folder, the package, the launch
/// (`default`, `activity` or `none`), the activity, adb, and `true` to debug: the app then waits for a debugger, its
/// JDWP port is forwarded to a free local one, announced as a JVM agent announces its port, and removed at the end.
/// A ninth argument names the APK selector. It leaves its state where [`ANDROID_STOP_SCRIPT`] finds it.
pub const ANDROID_SCRIPT: &str = r#"gradle=$1 task=$2 apks=$3 package=$4 launch=$5 activity=$6 adb=$7 debug=$8
# What a Stop finds (see ANDROID_STOP_SCRIPT): this run's process group, whether it started the app, its forward.
state=${TMPDIR:-/tmp}/openidea-android-$(id -u)-${ANDROID_SERIAL:-any}-$package
rm -f "$state.launched" "$state.port"
echo $$ > "$state.pid"
port=
trap 'if [ -n "$port" ]; then "$adb" forward --remove "tcp:$port" >/dev/null 2>&1; fi; rm -f "$state.pid" "$state.launched" "$state.port"' EXIT
trap 'exit 130' INT TERM HUP
case $package in
  *[!A-Za-z0-9_.]*|.*|*.|*..*|[0-9_]*|"") echo "Not a valid application ID: $package" >&2; exit 1 ;;
esac
if [ "$launch" = activity ]; then case $activity in
  *[!A-Za-z0-9_.\$]*|*.|*..*|"") echo "Not a valid activity name: $activity" >&2; exit 1 ;;
esac; fi
# One argument for the device's shell, which joins and re-reads what adb shell passes it.
quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
if [ -f "$gradle" ] && [ ! -x "$gradle" ]; then sh "$gradle" "$task"; else "$gradle" "$task"; fi || exit
if [ -f "$apks/output-metadata.json" ] || [ -f "$apks/base-master.apk" ]; then
  abis=$("$adb" shell getprop ro.product.cpu.abilist | tr -d '\r')
  density=$("$adb" shell wm density 2>/dev/null | tr -d '\r')
  locale=$("$adb" shell getprop persist.sys.locale 2>/dev/null | tr -d '\r')
  names=$("$9" --openidea-android-apks "$apks" "$abis" "$density" "$locale") || exit
  set --
  while IFS= read -r name; do set -- "$@" "$apks/$name"; done <<APKS
$names
APKS
  if [ "$#" -gt 1 ]; then install=install-multiple; else install=install; fi
  echo "Installing $*"
  "$adb" "$install" -r -t "$@" || exit
else
  newest() { ls -t "$@" 2>/dev/null | head -n 1; }
  all=$(newest "$apks"/*.apk)
  if [ -z "$all" ]; then echo "No APK in $apks" >&2; exit 1; fi
  apk=$all
  # Several APKs: per-ABI splits of one variant; install the one the device runs, else a universal one.
  if [ "$(ls "$apks"/*.apk | wc -l)" -gt 1 ]; then
    apk=
    for abi in $("$adb" shell getprop ro.product.cpu.abilist 2>/dev/null | tr -d '\r' | tr ',' ' '); do
      apk=$(newest "$apks"/*-"$abi"-*.apk "$apks"/*-"$abi".apk)
      [ -n "$apk" ] && break
    done
    [ -n "$apk" ] || apk=$(newest "$apks"/*-universal-*.apk "$apks"/*-universal.apk)
    if [ -z "$apk" ]; then
      apk=$(ls -t "$apks"/*.apk | grep -v -E -e '-(armeabi|armeabi-v7a|arm64-v8a|x86|x86_64)[-.][^/]*$' | head -n 1)
    fi
    if [ -z "$apk" ]; then echo "No APK in $apks for the device's ABIs" >&2; exit 1; fi
  fi
  echo "Installing $apk"
  "$adb" install -r -t "$apk" || exit
fi
case $launch in
  none) exit 0 ;;
  activity) component=$package/$activity ;;
  *) component=$("$adb" shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER "$(quote "$package")" 2>/dev/null | tail -n 1 | tr -d '\r') ;;
esac
case $component in
  */*)
    if [ "$debug" = true ]; then wait=-D; else wait=; fi
    started=$("$adb" shell am start $wait -n "$(quote "$component")" 2>&1) ;;
  "") echo "No launcher activity in $package" >&2; exit 1 ;;
  *) [ "$debug" = true ] && { echo "No launcher activity in $package to debug" >&2; exit 1; }
    started=$("$adb" shell monkey -p "$(quote "$package")" -c android.intent.category.LAUNCHER 1 2>&1) ;;
esac
status=$?
echo "$started"
[ $status -eq 0 ] || exit $status
# Older devices end adb shell with 0 whatever the command did: their diagnostics start a line.
if printf '%s\n' "$started" | grep -q -e '^Error' -e '^\*\* No activities found'; then exit 1; fi
touch "$state.launched"
# The process the activity runs in: `android:process` can name another one than the package, private to it
# (`<package>:name`) or global (`com.example.remote`). Without a process name from the device, the package's.
process=
case $component in */*)
  process=$("$adb" shell cmd package resolve-activity -n "$(quote "$component")" 2>/dev/null | tr -d '\r' \
    | sed -n 's/^ *processName=\([^ ]*\).*/\1/p' | head -n 1) ;;
esac
case $process in ""|[!A-Za-z]*|*[!A-Za-z0-9_.:]*|*:*:*|*:|*.) process=$package ;; esac
if [ "$debug" = true ]; then
  # pidof can return several PIDs, including ones that have not yet registered with JDWP.
  debug_pid() {
    pids=$("$adb" shell pidof "$(quote "$process")" 2>/dev/null) || return 1
    advertised=$("$adb" jdwp 2>/dev/null) || return 1
    printf '%s\n' "$advertised" | tr -d '\r' | awk -v pids="$(printf '%s' "$pids" | tr -d '\r')" '
      BEGIN { n = split(pids, ids, " ") }
      /^[0-9]+$/ { for (i = 1; i <= n; i++) if ($0 == ids[i]) { print $0; exit } }
    '
  }
  tries=0
  while [ -z "$port" ] && [ "$tries" -lt 20 ]; do
    tries=$((tries + 1))
    pid=$(debug_pid)
    if [ -z "$pid" ]; then sleep 1; continue; fi
    forwarded=$("$adb" forward tcp:0 "jdwp:$pid" 2>&1)
    status=$?
    forwarded=$(printf '%s' "$forwarded" | tr -d '\r')
    case $forwarded in ''|*[!0-9]*|0) status=1 ;; esac
    if [ "$status" -ne 0 ]; then
      [ "$(debug_pid)" = "$pid" ] || continue
      echo "Cannot forward the debug port of $process: $forwarded" >&2
      exit 1
    fi
    port=$forwarded
    echo "$port" > "$state.port"
    # The process can exit or lose its JDWP registration before the forward completes.
    if [ "$(debug_pid)" != "$pid" ]; then
      "$adb" forward --remove "tcp:$port" >/dev/null 2>&1
      port=
      rm -f "$state.port"
    fi
  done
  if [ -z "$port" ]; then echo "No debuggable process for $process" >&2; exit 1; fi
  echo "Listening for transport dt_socket at address: $port"
fi
sleep 1
# Until the app ends, or the IDE that started this is gone.
while kill -0 "$PPID" 2>/dev/null && "$adb" shell pidof "$(quote "$process")" >/dev/null 2>&1; do sleep 1; done
echo "$package is no longer running""#;

/// The Stop of an Android run. Arguments: adb and the package. Before the run started the app it cancels the build
/// or install (an instance already open on the device stays); after, it force-stops the app. Either way it removes
/// the run's debug forward, which a run killed outright cannot do itself.
pub const ANDROID_STOP_SCRIPT: &str = r#"adb=$1 package=$2
state=${TMPDIR:-/tmp}/openidea-android-$(id -u)-${ANDROID_SERIAL:-any}-$package
if [ -f "$state.launched" ]; then
  "$adb" shell am force-stop "'$package'"
else
  pid=$(cat "$state.pid" 2>/dev/null)
  if [ -n "$pid" ]; then kill -TERM "-$pid" 2>/dev/null; fi
fi
port=$(cat "$state.port" 2>/dev/null)
if [ -n "$port" ]; then "$adb" forward --remove "tcp:$port" >/dev/null 2>&1; fi
exit 0"#;

/// Whether `id` can be an application ID: dot-separated Java identifiers, at least two, each starting with a letter.
pub fn valid_application_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Whether `name` can be an activity: a class name, relative to the package when it starts with a dot. Nested
/// classes use `$`.
pub fn valid_activity(name: &str) -> bool {
    let name = name.strip_prefix('.').unwrap_or(name);
    !name.is_empty()
        && name.split('.').all(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
}

/// What is wrong with an Android configuration's application ID or activity, by field key.
pub fn android_errors(q: &Params) -> Vec<(&'static str, &'static str)> {
    let mut errors = Vec::new();
    let package = p(q, "package").trim();
    if !package.is_empty() && !valid_application_id(package) {
        errors.push(("package", "Not a valid application ID"));
    }
    let activity = p(q, "activity").trim();
    if p(q, "launch") == "activity" && !activity.is_empty() && !valid_activity(activity) {
        errors.push(("activity", "Not a valid activity name"));
    }
    errors
}

/// Why `config` cannot start on this platform; `debug` for the steps of a Debug, `has_sh` whether the run finds `sh`.
/// An Android App run's build, install, launch and debug forward are a POSIX shell script: on Windows Git's `sh`
/// builds, installs and starts the app, but the script takes the IDE for gone at once, so a debug session would lose
/// its forward.
pub fn unavailable(
    config: &RunConfig,
    debug: bool,
    windows: bool,
    has_sh: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if config.kind != "android" || !windows {
        return None;
    }
    // A Debug without before launch steps starts the run with the debug field set.
    if debug || p(&config.extras.params, "debug") == "true" {
        return Some(
            "Android Debug is not available on Windows yet. To debug an app already running on the device, use \
             Attach Debugger to Android Process.",
        );
    }
    (!has_sh()).then_some(
        "Android Run on Windows needs sh. Install Git for Windows and add its bin folder (usually \
         C:\\Program Files\\Git\\bin) to PATH.",
    )
}

/// Whether `sh` is on the `PATH` a run of `config` gets, in its directory or else in `root`.
pub fn finds_sh(config: &RunConfig, root: &std::path::Path) -> bool {
    let dir = config.cwd.as_deref().map_or_else(|| root.to_path_buf(), |d| root.join(d));
    ide_core::process::find_executable("sh", &ide_run::wrap::search_path_in(config, &dir)).is_some()
}

/// The Stop of an Android run as one command line for the platform shell; none for an invalid application ID.
fn android_stop(package: &str) -> Option<String> {
    android_stop_with(&adb(), package, cfg!(windows))
}

fn android_stop_with(adb: &str, package: &str, windows: bool) -> Option<String> {
    if !valid_application_id(package) {
        return None;
    }
    if windows {
        // cmd takes `\` as it is: only the path is quoted (an application ID has nothing to quote).
        return Some(format!("\"{adb}\" shell am force-stop {package}"));
    }
    let words = ["sh", "-c", ANDROID_STOP_SCRIPT, "android-stop", adb, package];
    Some(words.iter().map(|w| sh_quote(w)).collect::<Vec<_>>().join(" "))
}

/// `word` as one POSIX shell word.
fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// `freeDebug` → `free/debug`: where the Android Gradle plugin puts a variant's APKs under `build/outputs/apk`.
pub fn apk_dir(variant: &str) -> String {
    let split = variant.rfind(|c: char| c.is_ascii_uppercase());
    match split {
        Some(i) if i > 0 => format!("{}/{}", &variant[..i], variant[i..].to_ascii_lowercase()),
        _ => variant.to_ascii_lowercase(),
    }
}

/// `:app` and `freeDebug` → `:app:assembleFreeDebug`.
pub fn assemble_task(module: &str, variant: &str) -> String {
    let mut chars = variant.chars();
    let variant = chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default();
    format!("{}:assemble{variant}", module.trim_end_matches(':'))
}

fn android_variant(q: &Params) -> &str {
    Some(p(q, "variant").trim()).filter(|v| !v.is_empty()).unwrap_or("debug")
}

/// The adb the IDE uses (the SDK's, found the way Logcat finds it), or `adb` from `PATH`.
pub fn adb() -> String {
    ide_android::adb_executable().map_or_else(|| "adb".to_owned(), |p| p.display().to_string())
}

static FLUTTER: Type = Type {
    id: "flutter",
    label: "Flutter",
    owns_cwd: false,
    defaults: &[("entry", "lib/main.dart"), ("mode", "debug")],
    fields: &[
        req("entry", "Dart entrypoint"),
        f("device", "Device ID"),
        sel("mode", "Build mode", &[("debug", "Debug"), ("profile", "Profile"), ("release", "Release")]),
        f("flavor", "Flavor"),
        f("arguments", "Additional run arguments"),
        f("attachArguments", "Additional attach arguments"),
    ],
    line: |q| line("flutter", crate::flutter::arguments(q)),
    from: crate::flutter::form,
};

static ANDROID: Type = Type {
    id: "android",
    label: "Android App",
    owns_cwd: true,
    defaults: &[("variant", "debug"), ("launch", "default"), ("wrapper", "true")],
    fields: &[
        f("projectDir", "Gradle project"),
        req("module", "Module"),
        req("package", "Application ID"),
        f("variant", "Build variant"),
        sel(
            "launch",
            "Launch",
            &[("default", "Default Activity"), ("activity", "Specified Activity"), ("none", "Nothing")],
        ),
        only(req("activity", "Activity"), |q| p(q, "launch") == "activity"),
        f("device", "Device serial"),
        check("wrapper", "Use the Gradle wrapper"),
    ],
    line: |q| {
        let gradle = if p(q, "wrapper") == "true" { "./gradlew" } else { "gradle" };
        let module = p(q, "module").trim();
        let folder = module.trim_matches(':').replace(':', "/");
        let apks = format!(
            "{}build/outputs/apk/{}",
            if folder.is_empty() { String::new() } else { folder + "/" },
            apk_dir(android_variant(q))
        );
        let args = [
            "-c",
            ANDROID_SCRIPT,
            "android-run",
            gradle,
            &assemble_task(module, android_variant(q)),
            &apks,
            p(q, "package").trim(),
            p(q, "launch"),
            p(q, "activity").trim(),
            &adb(),
            p(q, "debug"),
            crate::android::apk::executable(),
        ];
        Line {
            command: "sh".into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: cwd_of(q, "projectDir"),
        }
    },
    from: |_| None,
};

/// What the console shows for an Android run in place of its script.
pub fn android_display(q: &Params) -> String {
    let gradle = if p(q, "wrapper") == "true" { "./gradlew" } else { "gradle" };
    format!(
        "{gradle} {}, adb install, start {}",
        assemble_task(p(q, "module").trim(), android_variant(q)),
        p(q, "package").trim()
    )
}

/// A file of the run cache named after `file` and its path's hash, so equal names in two folders do not meet; `salt`
/// keeps two outputs of one file apart.
fn compiled(file: &str, salt: &str, ext: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let stem = std::path::Path::new(file).file_stem().map_or("main".into(), |s| s.to_string_lossy());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    file.hash(&mut hasher);
    if !salt.is_empty() {
        salt.hash(&mut hasher);
    }
    let name = format!("{stem}-{:08x}{ext}", hasher.finish() as u32);
    run_dir().join(name).to_string_lossy().into_owned()
}

/// The folder compiled single files run from.
pub fn run_dir() -> std::path::PathBuf {
    ide_sdk::locate::compile_dir().unwrap_or_else(|_| first_run_dir())
}

/// [`run_dir`] of the first versions, still named by the steps saved then.
fn first_run_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("openidea-run")
}

fn exe() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

/// The binary a C/C++ Single File configuration compiles `file` into, in the run cache (web: `compiled`).
pub fn cc_output(file: &str) -> String {
    compiled(file, "", exe())
}

/// The binary a Rust Single File configuration compiles `file` into: the test build and the program differ.
pub fn rustc_output(file: &str, test: bool) -> String {
    compiled(file, if test { "test" } else { "" }, exe())
}

/// The shell line that compiles a C/C++ Single File configuration: its before launch step.
pub fn cc_build_line(q: &Params) -> String {
    cc_line(q, cfg!(windows))
}

/// A word of a compile line: its text, and whether it is quoted strictly (a path, which may hold any character) or
/// as the C/C++ configurations always did (the compiler and the flags, where `~` and `*` are the shell's to expand).
type Word = (String, bool);

/// `sh` runs the line, or `cmd` on Windows, whose `mkdir` has no `-p` and fails on a folder that exists.
fn cc_line(q: &Params, windows: bool) -> String {
    compile_line(&cc_words(q), windows, false)
}

fn cc_words(q: &Params) -> Vec<Word> {
    let file = p(q, "file").trim();
    let compiler = match p(q, "compiler").trim() {
        "" if file.ends_with(".c") => "cc",
        "" => "c++",
        compiler => compiler,
    };
    let lax = |w: String| (w, false);
    let strict = |w: String| (w, true);
    [
        vec![lax(compiler.to_owned()), lax("-g".to_owned())],
        words(q, "flags").into_iter().map(lax).collect(),
        vec![lax("-o".to_owned()), strict(cc_output(file)), strict(file.to_owned())],
    ]
    .concat()
}

/// `words` as the line that creates the run cache folder and then runs them, for `sh` or for `cmd`. `legacy` quotes
/// every word as the first versions did, to recognise a step saved then.
fn compile_line(words: &[Word], windows: bool, legacy: bool) -> String {
    let dir = run_dir().to_string_lossy().into_owned();
    if windows {
        let (compiler, args) = words.split_first().expect("the compiler");
        let words: Vec<String> = std::iter::once(cmd_path(&compiler.0))
            .chain(args.iter().map(|(w, strict)| cmd_word(w, *strict && !legacy)))
            .collect();
        return format!("(if not exist {0} mkdir {0}) && {1}", cmd_path(&dir), words.join(" "));
    }
    let line: Vec<String> = words.iter().map(|(w, strict)| sh_arg(w, *strict && !legacy)).collect();
    format!("mkdir -p {} && {}", sh_arg(&dir, !legacy), line.join(" "))
}

/// A word of an `sh` line: `strict` quotes whatever the shell reads as its own (a leading `~/` stays); else it is
/// quoted only where a blank or a quote needs it.
fn sh_arg(word: &str, strict: bool) -> String {
    if !strict {
        return join_args(&[word.to_owned()]);
    }
    let (home, rest) = word.strip_prefix("~/").map_or(("", word), |rest| ("~/", rest));
    let plain = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:=+,@%".contains(c));
    if plain { word.to_owned() } else { format!("{home}{}", sh_quote(rest)) }
}

/// The compile steps a configuration of type `id` with `q` had under any earlier quoting or run folder, for either
/// shell.
fn step_lines(id: &str, q: &Params) -> Vec<String> {
    let words = match id {
        "cc" => cc_words(q),
        "rustc" => rustc_words(q, None, None),
        "kotlin-file" => kotlin_words(q).unwrap_or_default(),
        _ => return Vec::new(),
    };
    if words.is_empty() {
        return Vec::new();
    }
    [(false, false), (true, false), (false, true), (true, true)]
        .map(|(windows, legacy)| compile_line(&words, windows, legacy))
        .into_iter()
        .flat_map(|line| [line.replace(&*run_dir().to_string_lossy(), &first_run_dir().to_string_lossy()), line])
        .collect()
}

/// The jar a Kotlin File configuration compiles the `.kt` file `file` into, in the run cache.
fn kotlin_jar(file: &str) -> String {
    compiled(file, "", ".jar")
}

fn kotlin_compiler(q: &Params) -> &str {
    Some(p(q, "compiler").trim()).filter(|c| !c.is_empty()).unwrap_or("kotlinc")
}

fn kotlin_words(q: &Params) -> Option<Vec<Word>> {
    let file = p(q, "file").trim();
    let words = [kotlin_compiler(q), file, "-include-runtime", "-d", &kotlin_jar(file)];
    (!file.ends_with(".kts")).then(|| words.map(|w| (w.to_owned(), true)).to_vec())
}

/// The compile step of a Kotlin File configuration: none for a `.kts` script, which `kotlinc -script` runs.
fn kotlin_line(q: &Params, windows: bool) -> Option<String> {
    kotlin_words(q).map(|words| compile_line(&words, windows, false))
}

/// The before launch step of a configuration of type `id` with `q`, as `windows` runs it.
fn build_step(id: &str, q: &Params, windows: bool) -> Option<String> {
    match id {
        "cc" => Some(cc_line(q, windows)),
        "rustc" => Some(compile_line(&rustc_words(q, None, None), windows, false)),
        "kotlin-file" => kotlin_line(q, windows),
        _ => None,
    }
}

/// Why a Kotlin File run of `config` cannot start: a Gradle build script, a `.kt` file on another run target, or a
/// compiler on no path the run searches (a path to it that exists counts). `root` is the project folder.
pub fn kotlin_unavailable(config: &RunConfig, root: &std::path::Path) -> Option<String> {
    if config.kind != "kotlin-file" {
        return None;
    }
    let file = p(&config.extras.params, "file").trim();
    if [file].into_iter().chain(config.args.iter().map(String::as_str)).any(|a| a.ends_with(".gradle.kts")) {
        return Some("A Gradle build script is not run as a Kotlin script: run its tasks with Gradle.".into());
    }
    if config.extras.target.as_deref().is_some_and(|t| !t.is_empty()) {
        let why = "A .kt file is compiled on this machine and cannot run on another run target: choose Local.";
        return file.ends_with(".kt").then(|| why.into());
    }
    let compiler = kotlin_compiler(&config.extras.params);
    let dir = config.cwd.as_deref().map_or_else(|| root.to_path_buf(), |d| root.join(d));
    let found = if compiler.contains(['/', '\\']) {
        dir.join(compiler).is_file()
    } else {
        ide_core::process::find_executable(compiler, &ide_run::wrap::search_path_in(config, &dir)).is_some()
    };
    let install =
        if cfg!(windows) { "`scoop install kotlin`" } else { "`brew install kotlin` or `sdk install kotlin`" };
    (!found).then(|| {
        format!(
            "Kotlin File needs the Kotlin compiler: '{compiler}' was not found. Install it (for example {install}) \
             or set Kotlin compiler in the run configuration."
        )
    })
}

/// The crate name `rustc` is given for `file`: its stem with every character a crate name cannot have replaced.
fn crate_name(file: &str) -> String {
    let stem = std::path::Path::new(file).file_stem().map_or("main".into(), |s| s.to_string_lossy());
    let name: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
}

/// The words of the compile step of a Rust Single File configuration, into `out` (the launch's own folder; the preview
/// path of [`rustc_output`] when none). `compiler` stands for the form's empty compiler (the project's `rustc`).
fn rustc_words(q: &Params, compiler: Option<&str>, out: Option<&str>) -> Vec<Word> {
    let (file, test) = (p(q, "file").trim(), p(q, "test") == "true");
    let compiler = match p(q, "compiler").trim() {
        "" => compiler.unwrap_or("rustc"),
        compiler => compiler,
    };
    let flags = words(q, "flags");
    let named = flags.iter().any(|f| f == "--crate-name" || f.starts_with("--crate-name="));
    let lax = |w: String| (w, false);
    let strict = |w: String| (w, true);
    [
        vec![lax(compiler.to_owned()), lax("-g".to_owned())],
        if test { vec![lax("--test".to_owned())] } else { Vec::new() },
        if named { Vec::new() } else { vec![lax("--crate-name".to_owned()), strict(crate_name(file))] },
        flags.into_iter().map(lax).collect(),
        vec![
            lax("-o".to_owned()),
            strict(out.map_or_else(|| rustc_output(file, test), str::to_owned)),
            strict(file.to_owned()),
        ],
    ]
    .concat()
}

pub fn rustc_build_line(q: &Params) -> String {
    compile_line(&rustc_words(q, None, None), cfg!(windows), false)
}

/// The compile step a Rust Single File configuration runs for its saved `target`: the saved line, with `compiler`
/// (the project's `rustc`) where the form names none and `out` as the output. On Windows a step saved as the `sh`
/// line is the cmd one.
pub fn rustc_step(q: &Params, target: &str, compiler: Option<&str>, out: &str) -> String {
    rustc_step_for(q, target, compiler, out, cfg!(windows))
}

/// Whether `target` is the compile step this configuration saves, the only one whose output goes to the launch's folder.
pub fn rustc_compiles(q: &Params, target: &str) -> bool {
    rustc_compiles_for(q, target)
}

fn rustc_compiles_for(q: &Params, target: &str) -> bool {
    step_lines("rustc", q).iter().any(|l| l == target)
}

fn rustc_step_for(q: &Params, target: &str, compiler: Option<&str>, out: &str, windows: bool) -> String {
    if rustc_compiles_for(q, target) {
        compile_line(&rustc_words(q, compiler, Some(out)), windows, false)
    } else {
        target.to_owned()
    }
}

/// The folder one launch of a Rust Single File configuration compiles into, in the run cache. It is removed when
/// dropped: after the run or debug session ended, or when the launch was refused, failed or cancelled.
pub struct RunDir(std::path::PathBuf);

const RUN_DIR: &str = "rustc-run-";

impl RunDir {
    /// A new folder; the folders of this kind a crash or a quit left over a day ago are removed first.
    pub fn create() -> std::io::Result<RunDir> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let base = ide_sdk::locate::compile_dir()?;
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        for entry in std::fs::read_dir(&base)?.flatten() {
            let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            let name = entry.file_name().to_string_lossy().into_owned();
            let owner = name.strip_prefix(RUN_DIR).and_then(|r| r.split('-').next()?.parse::<u32>().ok());
            if owner.is_some_and(|pid| !ide_core::process::process_alive(pid)) && old.is_some_and(|age| age > day) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = base.join(format!("{RUN_DIR}{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path)?;
        Ok(RunDir(path))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    /// The binary `file` compiles into here.
    pub fn binary(&self, file: &str) -> String {
        let ext = if cfg!(windows) { ".exe" } else { "" };
        self.0.join(format!("{}{ext}", crate_name(file))).to_string_lossy().into_owned()
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The compile step a C/C++ Single File configuration runs for its saved `target`. On Windows a step saved before
/// the step was a cmd line is the `sh` one, whose `mkdir -p` cmd cannot run: the current line runs in its place.
pub fn cc_step(q: &Params, target: &str) -> String {
    cc_step_for(q, target, cfg!(windows))
}

fn cc_step_for(q: &Params, target: &str, windows: bool) -> String {
    let saved_for_sh = |legacy| compile_line(&cc_words(q), false, legacy);
    if windows && (target == saved_for_sh(false) || target == saved_for_sh(true)) {
        cc_line(q, true)
    } else {
        target.to_owned()
    }
}

/// A path as cmd reads a command name or a builtin's argument: quoted when it has a blank or a character of cmd's own.
/// A Windows path has no quote in it.
fn cmd_path(w: &str) -> String {
    let plain = !w.is_empty() && !w.contains(|c: char| c.is_whitespace() || "\"&|<>^()%!,;=".contains(c));
    if plain { w.to_owned() } else { format!("\"{w}\"") }
}

/// An argument of a program cmd starts: quoted as the program's C runtime reads it back (the backslashes before a
/// quote and at the end of the word doubled), then with cmd's own characters escaped, so that cmd hands it on as it
/// is and no `&`, `|` or `>` in it starts another command. `strict` also quotes a word with a character of cmd's own
/// and no blank: a batch file (`kotlinc.bat`) reads its arguments again.
fn cmd_word(w: &str, strict: bool) -> String {
    let special = |c: char| c.is_whitespace() || (if strict { "\"&|<>^()%!,;" } else { "\"" }).contains(c);
    let quoted = if !w.is_empty() && !w.contains(special) {
        w.to_owned()
    } else {
        let mut out = String::from('"');
        let mut slashes = 0;
        for c in w.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            out.extend(std::iter::repeat_n('\\', if c == '"' { 2 * slashes + 1 } else { slashes }));
            out.push(c);
            slashes = 0;
        }
        out.extend(std::iter::repeat_n('\\', 2 * slashes));
        out.push('"');
        out
    };
    let mut out = String::with_capacity(quoted.len());
    for c in quoted.chars() {
        if "()%!^\"<>&|".contains(c) {
            out.push('^');
        }
        out.push(c);
    }
    out
}

static CC: Type = Type {
    id: "cc",
    label: "C/C++ Single File",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("file", "Source file"),
        f("compiler", "Compiler"),
        f("flags", "Compiler flags"),
        f("programArgs", "Program arguments"),
    ],
    line: |q| line(cc_output(p(q, "file").trim()), words(q, "programArgs")),
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

static KOTLIN_FILE: Type = Type {
    id: "kotlin-file",
    label: "Kotlin File",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("file", "Source file"),
        Field { visible: |q| p(q, "file").trim().ends_with(".kt"), ..req("mainClass", "Main class") },
        f("compiler", "Kotlin compiler"),
        f("programArgs", "Program arguments"),
    ],
    line: |q| {
        let file = p(q, "file").trim();
        let args = words(q, "programArgs");
        if file.ends_with(".kts") {
            let separator = if args.is_empty() { vec![] } else { vec!["--".to_owned()] };
            let head = vec!["-script".to_owned(), file.to_owned()];
            return line(kotlin_compiler(q), [head, separator, args].concat());
        }
        let head = vec!["-cp".to_owned(), kotlin_jar(file), p(q, "mainClass").trim().to_owned()];
        line("java", [head, args].concat())
    },
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

static RUSTC: Type = Type {
    id: "rustc",
    label: "Rust Single File",
    owns_cwd: false,
    defaults: &[("flags", "--edition 2024")],
    fields: &[
        req("file", "Source file"),
        f("compiler", "Compiler"),
        f("flags", "Compiler flags"),
        f("programArgs", "Program arguments"),
        check("test", "Build the tests (--test)"),
    ],
    line: |q| line(rustc_output(p(q, "file").trim(), p(q, "test") == "true"), words(q, "programArgs")),
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

/// CLion's CMake Application: the target's binary, built by the before launch step the detection added.
static CMAKE_APPLICATION: Type = Type {
    id: "cmake-application",
    label: "CMake Application",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("executable", "Executable"), f("programArgs", "Program arguments")],
    line: |q| line(p(q, "executable").trim(), words(q, "programArgs")),
    from: |c| Some(params(&[("executable", c.command.clone()), ("programArgs", join_args(&c.args))])),
};

/// A Meson executable, as a CMake Application: built by the before launch step the detection added.
static MESON_APPLICATION: Type = Type { id: "meson-application", label: "Meson Application", ..CMAKE_APPLICATION };

const NATIVE_DEBUGGERS: &[(&str, &str)] = &[("gdb", "GDB"), ("lldb-dap", "LLDB")];

/// `remote=local` pairs, one per comma or line: where the program's sources are here.
pub fn path_mappings(text: &str) -> Vec<(String, String)> {
    text.split([',', '\n'])
        .filter_map(|pair| pair.split_once('='))
        .map(|(remote, local)| (remote.trim().to_owned(), local.trim().to_owned()))
        .filter(|(remote, local)| !remote.is_empty() && !local.is_empty())
        .collect()
}

/// CLion's Remote Debug: GDB (`target remote`) or LLDB (`gdb-remote`) connects to the gdbserver or lldb-server at
/// `target`, with the program's symbols from `program`. Run lets the remote program go on to its end.
static REMOTE_DEBUG: Type = Type {
    id: "remote-debug",
    label: "Remote Debug",
    owns_cwd: false,
    defaults: &[("debugger", "gdb")],
    fields: &[
        sel("debugger", "Debugger", NATIVE_DEBUGGERS),
        req("target", "Target (host:port)"),
        req("program", "Symbol file"),
        only(f("pathMappings", "Path mappings (remote=local, \u{2026})"), |q| p(q, "debugger") == "lldb-dap"),
    ],
    line: |q| {
        let (target, program) = (p(q, "target").trim().to_owned(), p(q, "program").trim().to_owned());
        let (debugger, run, connect) = match p(q, "debugger") {
            "lldb-dap" => ("lldb", ["--batch", "-o"], format!("gdb-remote {target}")),
            _ => ("gdb", ["-batch", "-ex"], format!("target remote {target}")),
        };
        let args = [run[0], run[1], &connect, run[1], "continue", &program];
        line(debugger, args.iter().map(|a| (*a).to_owned()).collect())
    },
    from: |_| None,
};

/// WebStorm's Attach to Node.js/Chrome: the JavaScript debugger attaches to the inspector of a process started with
/// `--inspect` (port 9229 by default). Run attaches too: there is nothing to start.
static NODE_ATTACH: Type = Type {
    id: "node-attach",
    label: "Attach to Node.js",
    owns_cwd: false,
    defaults: &[("host", "localhost"), ("port", "9229")],
    fields: &[
        req("host", "Host"),
        req("port", "Port"),
        f("localRoot", "Local directory"),
        f("remoteRoot", "Remote directory"),
        check("reconnect", "Reconnect automatically"),
    ],
    line: |q| line("node-inspector", vec![node_inspector_address(q)]),
    from: |_| None,
};

/// `host:port` of an Attach to Node.js configuration.
pub fn node_inspector_address(q: &Params) -> String {
    let host = Some(p(q, "host").trim()).filter(|h| !h.is_empty()).unwrap_or("localhost");
    let port = Some(p(q, "port").trim()).filter(|h| !h.is_empty()).unwrap_or("9229");
    format!("{host}:{port}")
}

/// A core dump with the executable that wrote it: Debug opens it in LLDB (GDB's debug adapter cannot open one), Run
/// prints its backtrace.
static CORE_DUMP: Type = Type {
    id: "core-dump",
    label: "Core Dump",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("coreFile", "Core dump"), req("program", "Executable")],
    line: |q| {
        let (core, program) = (p(q, "coreFile").trim().to_owned(), p(q, "program").trim().to_owned());
        line("gdb", vec!["-batch".into(), "-ex".into(), "bt".into(), program, core])
    },
    from: |_| None,
};

static MAKE: Type = Type {
    id: "make",
    label: "Makefile",
    owns_cwd: true,
    defaults: &[],
    fields: &[f("target", "Target"), f("makefileDir", "Makefile directory"), f("arguments", "Arguments")],
    line: |q| {
        let args = [words(q, "arguments"), words(q, "target")].concat();
        let dir = p(q, "makefileDir").trim();
        Line { command: "make".into(), args, cwd: (!dir.is_empty()).then(|| dir.to_owned()) }
    },
    from: |c| {
        if c.command != "make" {
            return None;
        }
        let target = c.args.last().filter(|a| !a.starts_with('-') && !a.contains('='));
        let rest = &c.args[..c.args.len() - usize::from(target.is_some())];
        Some(params(&[
            ("target", target.cloned().unwrap_or_default()),
            ("makefileDir", dir(c)),
            ("arguments", join_args(rest)),
        ]))
    },
};

#[cfg(any(target_os = "macos", test))]
static XCODE: Type = Type {
    id: "xcode",
    label: "Xcode App",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("container", "Project or workspace"),
        req("scheme", "Scheme"),
        f("configuration", "Build configuration"),
        f("simulator", "Destination (UDID or macos)"),
        f("arguments", "Launch arguments"),
    ],
    line: |params| line("xcodebuild", ide_run::xcode::build_args(params, None).unwrap_or_default()),
    from: |c| {
        let mut result = Params::new();
        for pair in c.args.as_chunks::<2>().0 {
            let key = match pair[0].as_str() {
                "-workspace" | "-project" => "container",
                "-scheme" => "scheme",
                "-configuration" => "configuration",
                _ => return None,
            };
            result.insert(key.to_owned(), pair[1].clone());
        }
        Some(result)
    },
};

/// Tests the running Unity Editor runs (`run::unity`): there is no command line.
static UNITY_TEST: Type = Type {
    id: crate::run::unity::TEST,
    label: "Unity Tests",
    owns_cwd: false,
    defaults: &[("mode", "editMode")],
    fields: &[
        sel("mode", "Test mode", &[("editMode", "EditMode"), ("playMode", "PlayMode")]),
        f("filter", "Test name filter"),
    ],
    line: |_| line("", Vec::new()),
    from: |_| None,
};

/// What the running Unity Editor writes to its Console.
static UNITY_CONSOLE: Type = Type {
    id: crate::run::unity::CONSOLE,
    label: "Unity Console",
    owns_cwd: false,
    defaults: &[],
    fields: &[],
    line: |_| line("", Vec::new()),
    from: |_| Some(Params::new()),
};

pub static TYPES: &[&Type] = &[
    #[cfg(target_os = "macos")]
    &XCODE,
    &SHELL,
    &PROGRAM,
    &CARGO,
    &NPM,
    &NODE,
    &PYTHON,
    &PYTEST,
    &R_SCRIPT,
    &NEXTFLOW,
    &SNAKEMAKE,
    &SCIENCE_CONTAINER,
    &GO,
    &APPLICATION,
    &JAR,
    &GRADLE,
    &MAVEN,
    &JUNIT,
    &DOTNET,
    &RUBY,
    &RAKE,
    &RSPEC,
    &ANDROID,
    &FLUTTER,
    &CC,
    &KOTLIN_FILE,
    &RUSTC,
    &CMAKE_APPLICATION,
    &MESON_APPLICATION,
    &MAKE,
    &REMOTE_DEBUG,
    &CORE_DUMP,
    &NODE_ATTACH,
    &UNITY_TEST,
    &UNITY_CONSOLE,
];

pub fn type_for(kind: &str) -> Option<&'static Type> {
    TYPES.iter().copied().find(|t| t.id == kind)
}

impl Type {
    pub fn new_params(&self) -> Params {
        self.defaults.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    /// The params the form edits for `config`: its own, else derived from its command line when the
    /// type reproduces exactly what runs today; `None` when the command line is edited as a command.
    pub fn form_params(&self, config: &RunConfig) -> Option<Params> {
        // Bookkeeping `ide-sdk` writes beside a Ruby configuration's params: not a form field.
        let own: Params = (config.extras.params.iter())
            .filter(|(k, _)| !matches!(k.as_str(), "derivedRubyLauncher" | "derivedRubyPath"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // A CMake target's params are the detection's own (its sources): the form's come from its command line.
        if matches!(self.id, "cmake-application" | "meson-application") {
            let mut merged = own.clone();
            for (key, value) in (self.from)(config)? {
                merged.entry(key).or_insert(value);
            }
            return Some(merged);
        }
        if !own.is_empty() && (self.id != "go" || own.contains_key("goKind")) {
            return Some(own.clone());
        }
        let derived = (self.from)(config)?;
        if self.id == "go" || (self.id == "flutter" && config.command == "flutter") {
            return Some(derived);
        }
        let line = (self.line)(&derived);
        let cwd_ok = !self.owns_cwd || line.cwd.as_deref() == Some(dir(config).as_str()).filter(|d| !d.is_empty());
        (line.command == config.command && line.args == config.args && cwd_ok).then_some(derived)
    }

    /// `config` with `params` and the command line they produce.
    pub fn apply(&self, mut config: RunConfig, params: Params) -> RunConfig {
        let line = (self.line)(&params);
        if matches!(self.id, "cc" | "rustc" | "kotlin-file") {
            // The compile step follows the file, compiler and flags; one saved with older quoting, or as the `sh`
            // line on Windows, goes too.
            let old = step_lines(self.id, &config.extras.params);
            let steps = &mut config.extras.before_launch;
            steps.retain(|t| !(t.kind == "command" && old.contains(&t.target)));
            if let Some(target) = build_step(self.id, &params, cfg!(windows)) {
                steps.insert(0, ide_run::BeforeLaunchTask { kind: "command".into(), target, project_dir: None });
            }
        }
        let new_main = (self.id == "application").then(|| main_class(&line.args).cloned());
        if let Some(main) = new_main {
            config.extras.module = match p(&params, "module") {
                "" if main_class(&config.args) != main.as_ref() => None,
                "" => config.extras.module,
                "." => Some(String::new()),
                module => Some(module.to_owned()),
            };
        }
        config.command = line.command;
        config.args = line.args;
        if self.owns_cwd {
            config.cwd = line.cwd.map(Into::into);
        }
        let had_backtrace = self.form_params(&config).is_some_and(|q| !p(&q, "backtrace").is_empty());
        config.extras.params = params;
        if matches!(self.id, "junit" | crate::run::unity::TEST) {
            config.is_test = true;
        }
        if self.id == "rustc" {
            config.is_test = p(&config.extras.params, "test") == "true";
        }
        if self.id == "cargo" {
            let q = &config.extras.params;
            config.is_test = matches!(p(q, "command"), "test" | "nextest" | "bench");
            match p(q, "backtrace") {
                "" if had_backtrace => {
                    config.env.remove("RUST_BACKTRACE");
                }
                "" => {}
                value => {
                    config.env.insert("RUST_BACKTRACE".into(), value.to_owned());
                }
            }
        }
        if self.id == "flutter" {
            config.debug_adapter = Some("dart".into());
        }
        if self.id == "android" {
            let q = &config.extras.params;
            config.extras.stop_command = android_stop(p(q, "package").trim());
        }
        if self.id == "remote-debug" {
            config.debug_adapter = Some(p(&config.extras.params, "debugger").to_owned()).filter(|d| !d.is_empty());
        }
        if matches!(self.id, "core-dump" | "xcode") {
            config.debug_adapter = Some("lldb-dap".into());
        }
        if self.id == "node-attach" {
            config.debug_adapter = Some("js-debug".into());
        }
        if self.id == "dotnet" && config.debug_adapter.is_none() {
            config.debug_adapter = Some("netcoredbg".into());
        }
        if self.id == "go" {
            let q = &mut config.extras.params;
            q.insert("programArgv".into(), serde_json::to_string(&split_args(p(q, "programArgs"))).unwrap_or_default());
            config.is_test = p(&config.extras.params, "goKind") == "test";
            if config.debug_adapter.is_none() {
                config.debug_adapter = Some("delve".into());
            }
        }
        config
    }

    /// Required fields that are shown and empty, by key.
    pub fn missing(&self, params: &Params) -> Vec<&'static Field> {
        self.fields
            .iter()
            .filter(|fl| fl.required && (fl.visible)(params) && p(params, fl.key).trim().is_empty())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn config(kind: &str, command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "x".into(),
            name: "x".into(),
            kind: kind.into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    #[test]
    fn workflow_forms_preserve_launcher_and_script_arguments() {
        for (kind, mode) in [("nextflow", "run"), ("snakemake", "--snakefile")] {
            let ty = type_for(kind).unwrap();
            let mut q = ty.new_params();
            let defaults = (ty.line)(&q);
            if kind == "snakemake" {
                assert_eq!(defaults.args, ["--snakefile", "Snakefile", "--cores", "1"]);
            } else {
                assert_eq!(defaults.args, ["run", "main.nf"]);
            }
            q.insert("command".into(), format!("/tools dir/{kind}"));
            q.insert("script".into(), "data dir/flow".into());
            q.insert("options".into(), "--flag".into());
            q.insert("args".into(), r#"--label "two words""#.into());
            let saved = ty.apply(config(kind, kind, &[]), q.clone());
            assert_eq!(saved.args, ["--flag", mode, "data dir/flow", "--label", "two words"]);
            assert_eq!(ty.form_params(&saved), Some(q));
            assert!(ty.form_params(&config(kind, kind, &["--help"])).is_none());
        }
    }

    #[test]
    fn r_scripts_use_distinct_arguments_and_preserve_older_commands() {
        let ty = type_for("r").unwrap();
        let mut saved = config("r", "Rscript", &["old script.R", "one two"]);
        let mut q = ty.form_params(&saved).unwrap();
        assert_eq!(q["script"], "old script.R");
        q.insert("renvProject".into(), "lib dir".into());
        q.insert("command".into(), "/R tools/Rscript".into());
        q.insert("interpreterOptions".into(), "--verbose".into());
        q.insert("args".into(), r#""a b" -e "print(2)""#.into());
        saved = ty.apply(saved, q.clone());
        assert_eq!(saved.command, "/R tools/Rscript");
        assert_eq!(
            saved.args,
            ["--verbose", "--no-environ", "--no-site-file", "old script.R", "a b", "-e", "print(2)"]
        );
        assert_eq!(ty.form_params(&saved), Some(q));
        assert!(ty.form_params(&config("r", "Rscript", &["-e", "1"])).is_none());
        let mut plain = ty.new_params();
        assert_eq!((ty.line)(&plain).args, ["main.R"]);
        plain.insert("script".into(), "-e".into());
        assert_eq!((ty.line)(&plain).args, ["./-e"]);
        plain.remove("script");
        assert_eq!(ty.missing(&plain)[0].key, "script");
    }

    #[test]
    fn a_dotnet_project_runs_watched_and_with_its_profile_applied() {
        let ty = type_for("dotnet").unwrap();
        let mut c = config("dotnet", "dotnet", &["run", "--project", "App/App.csproj", "--no-launch-profile"]);
        let mut q = ty.form_params(&c).expect("the form shows it");
        assert_eq!(q["project"], "App/App.csproj");
        q.insert("watch".into(), "true".into());
        q.insert("launchProfile".into(), "https".into());
        c = ty.apply(c, q);
        let shown = ["watch", "--non-interactive", "run", "--project", "App/App.csproj", "--launch-profile", "https"];
        assert_eq!(c.args, shown);
        assert_eq!(dotnet_params(&c).unwrap()["watch"], "true");
        assert_eq!(c.debug_adapter.as_deref(), Some("netcoredbg"));
        // As `run_dotnet_resolve` answers.
        c.extras.params.insert("profileArgs".into(), "--port 1".into());
        let started = dotnet_resolved(c);
        let args = ["watch", "--non-interactive", "run", "--project", "App/App.csproj", "--no-launch-profile"];
        assert_eq!(started.args, [&args[..], &["--", "--port", "1"]].concat());
        assert!(started.extras.emulate_terminal, "Stop ends the watcher");
        // Not a command line the form can show.
        assert!(ty.form_params(&config("dotnet", "dotnet", &["run", "--verbosity", "q"])).is_none());
    }

    #[test]
    fn xcode_app_forms_preserve_launch_arguments_for_the_host() {
        let mut p = XCODE.new_params();
        p.insert("container".into(), "App.xcworkspace".into());
        p.insert("scheme".into(), "App".into());
        p.insert("configuration".into(), "Debug".into());
        p.insert("arguments".into(), "--name 'A B'".into());
        p.insert("simulator".into(), "U1".into());
        let c = XCODE.apply(config("xcode", "", &[]), p.clone());
        assert_eq!(c.command, "xcodebuild");
        assert_eq!(c.args, ["-workspace", "App.xcworkspace", "-scheme", "App", "-configuration", "Debug"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("lldb-dap"));
        assert_eq!(XCODE.form_params(&c), Some(p));
        assert_eq!(
            ide_run::xcode::build_args(&c.extras.params, Some("id=U1")).unwrap()[6..],
            ["-destination", "id=U1"]
        );
    }

    #[test]
    fn junit_runs_a_package_class_method_or_patterns_through_the_build() {
        let line = |pairs: &[(&str, &str)]| {
            let mut q = JUNIT.new_params();
            q.extend(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
            let l = (JUNIT.line)(&q);
            (l.command, l.args.join(" "))
        };
        assert_eq!(line(&[("className", "shop.CartSpec")]), ("./gradlew".into(), "test --tests shop.CartSpec".into()));
        assert_eq!(
            line(&[("testKind", "method"), ("className", "a.B"), ("methodName", "m"), ("module", "app")]),
            ("./gradlew".into(), ":app:test --tests a.B.m".into())
        );
        assert_eq!(line(&[("testKind", "package"), ("packageName", "a"), ("wrapper", "")]).1, "test --tests a.*");
        assert_eq!(line(&[("testKind", "pattern"), ("pattern", "*IT, a.**.B")]).1, "test --tests *IT --tests a.**.B");
        assert_eq!(line(&[("testKind", "all"), ("className", "x")]).1, "test");
        assert_eq!(
            line(&[("runner", "maven"), ("testKind", "method"), ("className", "a.B"), ("methodName", "m")]),
            ("./mvnw".into(), "test -Dtest=a.B#m".into())
        );
        let q = JUNIT.new_params();
        assert_eq!(JUNIT.missing(&q).iter().map(|f| f.key).collect::<Vec<_>>(), ["className"]);
        assert!(JUNIT.apply(config("junit", "", &[]), q).is_test);
    }

    #[test]
    fn the_cpp_forms_read_a_detected_configuration_and_write_its_command_line_back() {
        // CMake Application: the detection's params and before launch build stay.
        let mut app = config("cmake-application", "/p/build/app", &["--fast", "a b"]);
        app.extras.params.insert("cmakeSources".into(), "/p/main.cpp".into());
        app.extras.before_launch.push(ide_run::BeforeLaunchTask {
            kind: "build".into(),
            target: "cmake:target:app:build".into(),
            project_dir: None,
        });
        let q = CMAKE_APPLICATION.form_params(&app).unwrap();
        assert_eq!(
            (p(&q, "executable"), p(&q, "programArgs"), p(&q, "cmakeSources")),
            ("/p/build/app", "--fast \"a b\"", "/p/main.cpp")
        );
        let same = CMAKE_APPLICATION.apply(app.clone(), q.clone());
        assert_eq!((&same.command, &same.args), (&app.command, &app.args));
        assert_eq!(same.extras.before_launch, app.extras.before_launch);
        assert_eq!(same.extras.params.get("cmakeSources"), app.extras.params.get("cmakeSources"));
        let mut edited = q;
        edited.insert("programArgs".into(), "--slow".into());
        let edited = CMAKE_APPLICATION.apply(app.clone(), edited);
        assert_eq!((edited.args.clone(), edited.extras.before_launch.len()), (vec!["--slow".to_owned()], 1));

        // Make: target, directory and arguments.
        let mut make = config("make", "make", &["-j4", "test"]);
        make.cwd = Some(std::path::PathBuf::from("/p/sub").into());
        let q = MAKE.form_params(&make).unwrap();
        assert_eq!((p(&q, "target"), p(&q, "makefileDir"), p(&q, "arguments")), ("test", "/p/sub", "-j4"));
        let again = MAKE.apply(make.clone(), q);
        assert_eq!((&again.command, &again.args, &again.cwd), (&make.command, &make.args, &make.cwd));

        // C/C++ Single File: the binary runs, a before launch step compiles it, and follows the flags.
        let file = "/p/hello.c";
        let q: Params = [("file", file), ("compiler", "gcc"), ("flags", "-O1")]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let cc = CC.apply(config("cc", "", &[]), q.clone());
        assert_eq!(cc.command, cc_output(file));
        assert!(cc.command.ends_with(&format!("hello-{}", cc.command.rsplit('-').next().unwrap())));
        let step = &cc.extras.before_launch[0];
        assert_eq!(step.kind, "command");
        let mkdir = if cfg!(windows) { "(if not exist " } else { "mkdir -p " };
        assert!(
            step.target.starts_with(mkdir)
                && step.target.ends_with(&format!("gcc -g -O1 -o {} /p/hello.c", cc.command)),
            "{}",
            step.target
        );
        assert_eq!(CC.form_params(&cc).unwrap(), q);
        let mut faster = q;
        faster.insert("flags".into(), "-O2".into());
        let mut saved = cc.clone();
        saved.extras.before_launch[0].target = cc_line(&saved.extras.params, false);
        let cc = CC.apply(cc, faster.clone());
        assert_eq!(cc.extras.before_launch.len(), 1, "the compile step was replaced");
        assert!(cc.extras.before_launch[0].target.contains("-O2"));
        assert_eq!(CC.apply(saved, faster).extras.before_launch, cc.extras.before_launch, "a step saved as sh's");
    }

    #[test]
    fn a_kotlin_file_compiles_a_kt_and_runs_a_kts_with_its_arguments() {
        let q = |file: &str, args: &str| -> Params {
            [("file", file), ("mainClass", "app.HelloKt"), ("compiler", "kc"), ("programArgs", args)]
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect()
        };
        let kt = KOTLIN_FILE.apply(config("kotlin-file", "", &[]), q("/p q/Hello.kt", "a 'b c'"));
        let jar = kotlin_jar("/p q/Hello.kt");
        assert_eq!(
            (kt.command.as_str(), kt.args.clone()),
            ("java", vec!["-cp".into(), jar.clone(), "app.HelloKt".into(), "a".into(), "b c".into()])
        );
        assert!(jar.ends_with(".jar") && jar.contains("Hello-"));
        let step = &kt.extras.before_launch[0].target;
        assert!(step.ends_with(&format!("kc '/p q/Hello.kt' -include-runtime -d {jar}")) || cfg!(windows), "{step}");

        let kts = KOTLIN_FILE.apply(kt, q("/p q/run.kts", "a 'b c'"));
        assert_eq!(
            (kts.command.as_str(), kts.args.as_slice()),
            ("kc", &["-script", "/p q/run.kts", "--", "a", "b c"].map(String::from)[..])
        );
        assert!(kts.extras.before_launch.is_empty(), "the compile step of the .kt file is gone");
        let bare = KOTLIN_FILE.apply(kts, q("/p/run.kts", ""));
        assert_eq!(bare.args, ["-script", "/p/run.kts"]);
    }

    #[test]
    fn a_missing_kotlin_compiler_is_reported_with_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = config("kotlin-file", "", &[]);
        c.env.insert("PATH".into(), dir.path().to_string_lossy().into_owned());
        c.extras.params = [("file".to_owned(), "/p/a.kts".to_owned())].into();
        let why = kotlin_unavailable(&c, dir.path()).unwrap();
        assert!(
            why.contains("'kotlinc' was not found") && why.contains("Kotlin compiler in the run configuration"),
            "{why}"
        );
        let tool = dir.path().join(if cfg!(windows) { "kotlinc.exe" } else { "kotlinc" });
        std::fs::write(&tool, "").unwrap();
        assert_eq!(kotlin_unavailable(&c, dir.path()), None);
        std::fs::remove_file(&tool).unwrap();
        c.extras.params.insert("compiler".into(), tool.to_string_lossy().into_owned());
        assert!(kotlin_unavailable(&c, dir.path()).is_some());
        std::fs::write(&tool, "").unwrap();
        assert_eq!(kotlin_unavailable(&c, dir.path()), None);
    }

    #[test]
    fn kotlin_files_that_cannot_run_say_why() {
        let mut c = config("kotlin-file", "", &[]);
        c.extras.params = [("file".to_owned(), "/p/build.gradle.kts".to_owned())].into();
        let why = kotlin_unavailable(&c, "/p".as_ref()).unwrap();
        assert!(why.contains("Gradle build script"), "{why}");
        c.extras.params = [("file".to_owned(), "/p/a.kts".to_owned())].into();
        c.args = vec!["-script".into(), "/p/settings.gradle.kts".into()];
        assert!(kotlin_unavailable(&c, "/p".as_ref()).is_some());
        c.args.clear();

        c.extras.target = Some("ssh".into());
        assert_eq!(kotlin_unavailable(&c, "/p".as_ref()), None, "a script runs on another target");
        c.extras.params.insert("file".into(), "/p/a.kt".into());
        assert!(kotlin_unavailable(&c, "/p".as_ref()).unwrap().contains("another run target"));
        c.extras.target = Some(String::new());
        c.env.insert("PATH".into(), String::new());
        assert!(
            kotlin_unavailable(&c, "/p".as_ref()).unwrap().contains("'kotlinc' was not found"),
            "Some(\"\") is local"
        );
        assert!(KOTLIN_FILE.fields.iter().any(|f| f.key == "mainClass" && f.required));
    }

    #[test]
    fn compile_steps_quote_what_the_shell_and_cmd_read_as_their_own() {
        for file in ["/p/R&D/Hello.kt", "/p/Foo(1)/a;b.kt", "/p/it's #1/a b.kt"] {
            let q: Params = [("file", file), ("mainClass", "A"), ("compiler", "kc")]
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect();
            let line = kotlin_line(&q, false).unwrap();
            assert!(line.contains(&format!(" kc {} -include-runtime", sh_quote(file))), "{line}");
            let win = kotlin_line(&q, true).unwrap();
            assert!(win.contains("^\"") && !win.contains(&format!(" {file} ")), "{win}");
        }
        assert_eq!(sh_arg("-O2", true), "-O2");
        assert_eq!(sh_arg("~/bin/kotlinc", true), "~/bin/kotlinc");
        assert!(cmd_word("R&D", true).starts_with("^\""));
    }

    #[test]
    fn c_compiler_and_flags_keep_their_shell_expansion() {
        let q: Params = [("file", "/p/R&D/a.c"), ("compiler", "~/bin/gcc"), ("flags", "-I ~/include src/*.c")]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let line = cc_line(&q, false);
        assert!(line.contains(" && ~/bin/gcc -g -I ~/include src/*.c -o "), "{line}");
        assert!(line.ends_with(" '/p/R&D/a.c'"), "{line}");
    }

    #[test]
    fn an_older_compile_step_is_replaced_and_a_users_own_step_stays() {
        for file in ["/p q/hello.c", r"C:\my src\hello.c"] {
            let q: Params =
                [("file", file), ("compiler", "gcc")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
            let old = compile_line(&cc_words(&q), false, true);
            assert!(old.starts_with("mkdir -p "));
            assert_eq!(cc_step_for(&q, &old, true), cc_line(&q, true), "{old}");
            let mut cc = CC.apply(config("cc", "", &[]), q.clone());
            let own =
                ide_run::BeforeLaunchTask { kind: "command".into(), target: format!("echo {old}"), project_dir: None };
            cc.extras.before_launch = vec![
                own.clone(),
                ide_run::BeforeLaunchTask { kind: "command".into(), target: old.clone(), project_dir: None },
            ];
            let cc = CC.apply(cc, q);
            assert_eq!(cc.extras.before_launch.len(), 2, "{:?}", cc.extras.before_launch);
            assert_eq!(cc.extras.before_launch[1].target, own.target);
            assert_ne!(cc.extras.before_launch[0].target, old);
        }
    }

    #[test]
    fn the_cc_compile_step_is_a_cmd_line_on_windows() {
        let file = r"C:\my src\hello.c";
        let q: Params = [("file", file), ("compiler", "gcc"), ("flags", "-O1")]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let line = cc_line(&q, true);
        assert!(line.starts_with("(if not exist ") && !line.contains("mkdir -p"), "{line}");
        assert!(line.contains(") && gcc -g -O1 -o ") && line.ends_with(&format!(" ^\"{file}^\"")), "{line}");
        // A configuration saved with the sh line runs the cmd one, on Windows only; another command stays as it is.
        assert_eq!(cc_step_for(&q, &cc_line(&q, false), true), line);
        assert_eq!(cc_step_for(&q, &cc_line(&q, false), false), cc_line(&q, false));
        assert_eq!(cc_step_for(&q, "make hello", true), "make hello");
    }

    fn rustc_test_line(q: &Params, windows: bool) -> String {
        compile_line(&rustc_words(q, None, None), windows, false)
    }

    #[test]
    fn a_path_is_quoted_the_same_in_the_rust_c_and_kotlin_steps() {
        let file = "/p/R&D/a b/x.c";
        let rs: Params = [("file", "/p/R&D/a b/x.rs")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        let c: Params = [("file", file)].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        let kt: Params = [("file", "/p/R&D/a b/x.kt")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        for (id, q, quoted) in [
            ("rustc", &rs, "'/p/R&D/a b/x.rs'"),
            ("cc", &c, "'/p/R&D/a b/x.c'"),
            ("kotlin-file", &kt, "'/p/R&D/a b/x.kt'"),
        ] {
            let line = build_step(id, q, false).unwrap();
            assert!(line.contains(quoted), "{id}: {line}");
            assert!(step_lines(id, q).contains(&line), "{id}");
        }
    }

    fn rustc_params(file: &str, test: bool) -> Params {
        [("file", file), ("flags", "--edition 2024"), ("test", if test { "true" } else { "" })]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn a_rust_single_file_runs_its_binary_after_a_compile_step() {
        let file = "/p/my dir/hello.rs";
        let q = rustc_params(file, false);
        let rc = RUSTC.apply(config("rustc", "", &[]), q.clone());
        let output = rustc_output(file, false);
        assert_eq!((rc.command.as_str(), rc.is_test), (output.as_str(), false), "the preview path");
        assert_ne!(output, rustc_output(file, true));
        assert_ne!(output, rustc_output("/p/other.rs", false));
        let step = &rc.extras.before_launch[0];
        assert_eq!(step.kind, "command");
        let (out, src) = (sh_arg(&output, true), sh_arg(file, true));
        let sh = rustc_test_line(&q, false);
        assert!(sh.starts_with("mkdir -p "), "{sh}");
        assert!(sh.ends_with(&format!(" && rustc -g --crate-name hello --edition 2024 -o {out} {src}")), "{sh}");
        assert_eq!(RUSTC.form_params(&rc).unwrap(), q);

        let test = RUSTC.apply(config("rustc", "", &[]), rustc_params(file, true));
        assert!(test.is_test && test.command == rustc_output(file, true));
        assert!(test.extras.before_launch[0].target.contains(" -g --test --crate-name hello --edition 2024 -o "));

        let mut changed = q;
        changed.insert("flags".into(), "-O --crate-name mine".into());
        changed.insert("programArgs".into(), "a 'b c'".into());
        let again = RUSTC.apply(rc, changed);
        assert_eq!(again.extras.before_launch.len(), 1, "the compile step was replaced");
        assert!(again.extras.before_launch[0].target.contains(" -g -O --crate-name mine -o "));
        assert_eq!(again.args, ["a", "b c"]);
    }

    #[test]
    fn the_crate_name_of_a_source_file_is_always_valid() {
        for (file, name) in [
            ("/p/hello.rs", "hello"),
            ("/p/my file.rs", "my_file"),
            ("/p/a.b.rs", "a_b"),
            ("/p/2fast.rs", "_2fast"),
            ("/p/my-tool.rs", "my_tool"),
        ] {
            assert_eq!(crate_name(file), name);
        }
        let q = rustc_params("/p/my file.rs", false);
        assert!(rustc_test_line(&q, false).contains(" --crate-name my_file "));
    }

    #[test]
    fn the_rust_compile_step_is_a_cmd_line_on_windows_and_uses_the_project_rustc() {
        let file = r"C:\my src\hello.rs";
        let q = rustc_params(file, false);
        let line = rustc_test_line(&q, true);
        assert!(line.starts_with("(if not exist ") && !line.contains("mkdir -p"), "{line}");
        let name = crate_name(file);
        assert!(line.contains(&format!(") && rustc -g --crate-name {name} --edition 2024 -o ")), "{line}");
        assert!(line.ends_with(&format!(" ^\"{file}^\"")), "{line}");
        let saved = rustc_test_line(&q, false);
        let plain = rustc_step_for(&q, &saved, None, r"C:\run\hello.exe", true);
        assert!(plain.contains(r" -o C:\run\hello.exe "), "{plain}");
        let own = rustc_step_for(&q, &line, Some(r"C:\tool chain\bin\rustc.exe"), r"C:\run\hello.exe", true);
        assert!(own.contains(") && \"C:\\tool chain\\bin\\rustc.exe\" -g "), "{own}");
        assert!(own.contains(r" -o C:\run\hello.exe "), "{own}");
        let sh = rustc_step_for(&q, &saved, Some("/tc/bin/rustc"), "/run/hello", false);
        assert!(sh.contains(" && /tc/bin/rustc -g ") && sh.contains(" -o /run/hello "), "{sh}");
        assert_eq!(rustc_step_for(&q, "make hello", Some("/tc/bin/rustc"), "/run/hello", false), "make hello");
        let mut own_compiler = q;
        own_compiler.insert("compiler".into(), "/mine/rustc".into());
        let saved = rustc_test_line(&own_compiler, false);
        let line = rustc_step_for(&own_compiler, &saved, Some("/tc/bin/rustc"), "/run/hello", false);
        assert!(line.contains(" && /mine/rustc -g ") && !line.contains("/tc/"), "{line}");
    }

    #[test]
    fn only_the_saved_compile_step_is_ours() {
        let q = rustc_params("/p/hello.rs", false);
        assert!(rustc_compiles_for(&q, &rustc_test_line(&q, false)));
        assert!(!rustc_compiles_for(&q, "make hello"));
        assert!(!rustc_compiles_for(&q, &rustc_test_line(&rustc_params("/p/other.rs", false), false)));
    }

    #[cfg(unix)]
    #[test]
    fn the_sweep_keeps_the_folder_of_a_live_owner() {
        let base = run_dir();
        let mine = base.join(format!("{RUN_DIR}{}-900000", std::process::id()));
        let gone = base.join(format!("{RUN_DIR}4000000000-1"));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        for dir in [&mine, &gone] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::File::open(dir).unwrap().set_modified(old).unwrap();
        }
        drop(RunDir::create().unwrap());
        let (kept, removed) = (mine.exists(), !gone.exists());
        let _ = std::fs::remove_dir_all(&mine);
        let _ = std::fs::remove_dir_all(&gone);
        assert!(kept && removed);
    }

    #[test]
    fn each_launch_of_a_rust_single_file_has_a_folder_that_goes_with_its_guard() {
        let (a, b) = (RunDir::create().unwrap(), RunDir::create().unwrap());
        assert_ne!(a.path(), b.path());
        assert!(a.path().starts_with(run_dir()));
        let binary = a.binary("/p/my file.rs");
        assert!(binary.ends_with(if cfg!(windows) { "my_file.exe" } else { "my_file" }), "{binary}");
        std::fs::write(&binary, "").unwrap();
        std::fs::create_dir(a.path().join("x.dSYM")).unwrap();
        let (path, kept) = (a.path().to_path_buf(), b.path().to_path_buf());
        drop(a);
        assert!(!path.exists() && kept.exists());
        drop(b);
        assert!(!kept.exists());
    }

    /// What cmd and then the program's C runtime make of the arguments of a line: the words cmd_word quoted come
    /// back as they were, and nothing in them ends the command.
    #[test]
    fn cmd_arguments_reach_the_program_as_they_were() {
        fn after_cmd(line: &str) -> String {
            let mut out = String::new();
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                match c {
                    '^' => out.extend(chars.next()),
                    '&' | '|' | '<' | '>' | '"' => panic!("cmd reads {c:?} as its own in {line}"),
                    c => out.push(c),
                }
            }
            out
        }
        fn crt_words(line: &str) -> Vec<String> {
            let (mut words, mut word, mut quoted, mut started, mut slashes) =
                (Vec::new(), String::new(), false, false, 0);
            for c in line.chars() {
                match c {
                    '\\' => {
                        slashes += 1;
                        started = true;
                        continue;
                    }
                    '"' => {
                        word.extend(std::iter::repeat_n('\\', slashes / 2));
                        if slashes % 2 == 1 {
                            word.push('"');
                        } else {
                            quoted = !quoted;
                        }
                        started = true;
                    }
                    c if c.is_whitespace() && !quoted => {
                        word.extend(std::iter::repeat_n('\\', slashes));
                        if started {
                            words.push(std::mem::take(&mut word));
                        }
                        started = false;
                    }
                    c => {
                        word.extend(std::iter::repeat_n('\\', slashes));
                        word.push(c);
                        started = true;
                    }
                }
                slashes = 0;
            }
            word.extend(std::iter::repeat_n('\\', slashes));
            if started {
                words.push(word);
            }
            words
        }
        let words = [
            r"-IC:\my inc\",
            r"-IC:\inc\",
            r#"-DNAME="a&b""#,
            r#"-DQ=\"x\" & echo hacked"#,
            "a|b>c<d",
            "50%",
            "(x)^",
            "",
            "plain",
        ];
        let line = words.iter().map(|w| cmd_word(w, true)).collect::<Vec<_>>().join(" ");
        assert_eq!(crt_words(&after_cmd(&line)), words, "{line}");
        assert_eq!(cmd_word(r"-IC:\my inc\", true), r#"^"-IC:\my inc\\^""#);
    }

    #[test]
    fn the_types_make_the_command_lines_of_the_web() {
        let line = |t: &Type, pairs: &[(&str, &str)]| {
            let l = (t.line)(&pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect());
            (l.command, l.args, l.cwd)
        };
        assert_eq!(
            line(&NPM, &[("command", "run"), ("script", "dev"), ("arguments", "--host"), ("packageDir", "web")]),
            ("npm".into(), vec!["run".into(), "dev".into(), "--host".into()], Some("web".into()))
        );
        assert_eq!(
            line(
                &GO,
                &[
                    ("goKind", "test"),
                    ("scope", "package"),
                    ("target", "./..."),
                    ("pattern", "TestX"),
                    ("programArgs", "-v")
                ]
            )
            .1,
            ["test", "-run", "TestX", "./...", "-args", "-v"]
        );
        assert_eq!(
            line(
                &GO,
                &[
                    ("goKind", "run"),
                    ("scope", "file"),
                    ("target", "main.go"),
                    ("buildTags", "debug, extra"),
                    ("programArgs", "-port 1")
                ]
            )
            .1,
            ["run", "-tags=debug,extra", "main.go", "-port", "1"]
        );
        assert_eq!(line(&GO, &[("goKind", "build"), ("target", "./cmd"), ("buildTags", "  ")]).1, ["build", "./cmd"]);
        assert_eq!(
            line(&PYTHON, &[("mode", "module"), ("module", "http.server"), ("command", "python3"), ("args", "8000")]).1,
            ["-m", "http.server", "8000"]
        );
        assert_eq!(
            line(
                &PYTHON,
                &[
                    ("script", "app.py"),
                    ("command", "uv"),
                    ("runnerArgs", "run python"),
                    ("interpreterOptions", "-X dev")
                ]
            ),
            ("uv".into(), ["run", "python", "-X", "dev", "app.py"].map(String::from).to_vec(), None)
        );
        assert_eq!(
            line(&MAVEN, &[("tasks", "spring-boot:run"), ("vmOptions", "-Xmx1g"), ("activeProfiles", "dev")]).1,
            ["spring-boot:run", "-Dspring-boot.run.jvmArguments=-Xmx1g", "-Dspring-boot.run.profiles=dev"]
        );
        assert_eq!(
            line(&APPLICATION, &[("mainClass", "a.B"), ("vmOptions", "-Xmx1g")]).1,
            ["-Xmx1g", "-cp", CLASSPATH, "a.B"]
        );
        assert_eq!(line(&JAR, &[("jarPath", "app.jar")]).1, ["-jar", "app.jar"]);
        assert_eq!(line(&GRADLE, &[("tasks", "build"), ("wrapper", "true")]).0, "./gradlew");
    }

    #[test]
    fn cargo_backtrace_as_in_the_environment_drops_the_variable() {
        let params = |b: &str| -> Params {
            [("command", "run"), ("backtrace", b)].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
        };
        let mut before = config("cargo", "cargo", &[]);
        before.env.insert("RUST_BACKTRACE".into(), "short".into());
        let kept = CARGO.apply(before.clone(), params(""));
        assert_eq!(kept.env.get("RUST_BACKTRACE").map(String::as_str), Some("short"));
        before.extras.params = params("1");
        assert!(!CARGO.apply(before, params("")).env.contains_key("RUST_BACKTRACE"));
        let mut derived = config("cargo", "cargo", &["run"]);
        derived.env.insert("RUST_BACKTRACE".into(), "1".into());
        assert!(!CARGO.apply(derived, params("")).env.contains_key("RUST_BACKTRACE"));
    }

    #[test]
    fn the_cargo_form_makes_its_command_line_and_reads_it_back() {
        let q: Params = [
            ("command", "run"),
            ("package", "app"),
            ("targetKind", "bin"),
            ("target", "srv"),
            ("features", "x, y"),
            ("noDefaultFeatures", "true"),
            ("profile", "release"),
            ("toolchain", "+nightly"),
            ("arguments", "--locked"),
            ("programArgs", "--port 1"),
            ("backtrace", "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let made = CARGO.apply(config("cargo", "cargo", &[]), q);
        assert_eq!(
            made.args,
            [
                "+nightly",
                "run",
                "-p",
                "app",
                "--bin",
                "srv",
                "--features",
                "x,y",
                "--no-default-features",
                "--release",
                "--locked",
                "--",
                "--port",
                "1"
            ]
        );
        assert_eq!(made.env.get("RUST_BACKTRACE").map(String::as_str), Some("1"));
        assert!(!made.is_test);
        let back = CARGO.form_params(&RunConfig { extras: Default::default(), ..made.clone() }).unwrap();
        assert_eq!((p(&back, "target"), p(&back, "features"), p(&back, "backtrace")), ("srv", "x,y", "1"));
        assert_eq!(CARGO.apply(made.clone(), back).args, made.args);
    }

    #[test]
    fn detected_cargo_lines_and_nextest_fit_the_form() {
        for args in [&["run", "--bin", "app"][..], &["test"], &["test", "--", "tests::adds", "--exact"], &["build"]] {
            let c = config("cargo", "cargo", args);
            let q = CARGO.form_params(&c).unwrap_or_else(|| panic!("{args:?}"));
            assert_eq!(CARGO.apply(c.clone(), q).args, c.args);
        }
        let q: Params = [("command", "nextest"), ("features", "fast")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let nextest = CARGO.apply(config("cargo", "cargo", &[]), q);
        assert_eq!(nextest.args, ["nextest", "run", "--features", "fast"]);
        assert!(nextest.is_test);
        assert_eq!(p(&CARGO.form_params(&nextest).unwrap(), "command"), "nextest");
        assert!(CARGO.form_params(&config("cargo", "cargo", &["install", "x"])).is_none());
    }

    #[test]
    fn ruby_rake_and_rspec_forms_make_the_command_lines_of_the_web_and_read_them_back() {
        let line = |t: &Type, pairs: &[(&str, &str)]| {
            let l = (t.line)(&pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect());
            (l.command, l.args)
        };
        assert_eq!(
            line(&RUBY, &[("script", "bin/shelf"), ("scriptArgs", "--all 'two words'"), ("rubyArgs", "-Ilib -w")]),
            ("ruby".into(), vec!["-Ilib".into(), "-w".into(), "bin/shelf".into(), "--all".into(), "two words".into()])
        );
        assert_eq!(
            line(&RUBY, &[("script", "bin/shelf"), ("bundler", "true"), ("command", "/v/bin/ruby")]),
            ("/v/bin/bundle".into(), vec!["exec".into(), "ruby".into(), "bin/shelf".into()])
        );
        assert_eq!(
            line(&RAKE, &[("bundler", "true"), ("task", "db:migrate VERSION=2"), ("options", "--trace")]).1,
            ["exec", "rake", "--trace", "db:migrate", "VERSION=2"]
        );
        assert_eq!(line(&RSPEC, &[("target", "spec/a_spec.rb:12"), ("options", "--format d")]).0, "rspec");
        assert_eq!(line(&RSPEC, &[("command", "bin/rspec")]).0, "bin/rspec", "a binstub stays");

        let detected = [
            config("rspec", "bundle", &["exec", "rspec", "spec/a_spec.rb:12", "--format", "d"]),
            config("rspec", "bundle", &["exec", "rspec", "--format", "documentation", "spec"]),
            config("rake", "bundle", &["exec", "rake", "db:migrate"]),
            config("rake", "rake", &[]),
            config("ruby", "bundle", &["exec", "ruby", "-I", "lib", "bin/shelf", "x"]),
            config("ruby", "/opt/ruby/bin/ruby", &["bin/shelf"]),
        ];
        for c in &detected {
            let t = type_for(&c.kind).unwrap();
            let q = t.form_params(c).unwrap_or_else(|| panic!("{} {:?} opens in the form", c.command, c.args));
            let back = t.apply(c.clone(), q.clone());
            assert_eq!((&back.command, &back.args), (&c.command, &c.args), "{q:?}");
        }
        let q = RSPEC.form_params(&detected[1]).unwrap();
        assert_eq!(
            (q["bundler"].as_str(), q["options"].as_str(), q["target"].as_str()),
            ("true", "--format documentation", "spec")
        );
        let q = RUBY.form_params(&detected[4]).unwrap();
        assert_eq!(
            (q["rubyArgs"].as_str(), q["script"].as_str(), q["scriptArgs"].as_str()),
            ("-I lib", "bin/shelf", "x")
        );
        assert_eq!(RUBY.form_params(&detected[5]).unwrap()["command"], "/opt/ruby/bin/ruby");
        assert!(RUBY.form_params(&config("ruby", "ruby", &["-e", "puts 1"])).is_none(), "no script: a command");
        assert!(RUBY.form_params(&config("ruby", "ruby", &[])).is_some(), "a new configuration");
    }

    #[test]
    fn an_android_variant_names_its_task_and_its_apk_folder() {
        assert_eq!(assemble_task(":app", "debug"), ":app:assembleDebug");
        assert_eq!(assemble_task(":feature:demo", "freeRelease"), ":feature:demo:assembleFreeRelease");
        assert_eq!(apk_dir("debug"), "debug");
        assert_eq!(apk_dir("freeRelease"), "free/release");
        assert_eq!(apk_dir("freeArmDebug"), "freeArm/debug");
    }

    fn android_app() -> RunConfig {
        let mut params = Params::new();
        params.insert("module".into(), ":app".into());
        params.insert("package".into(), "com.example.app".into());
        type_for("android").unwrap().apply(config("android", "", &[]), params)
    }

    #[test]
    fn android_debug_is_refused_on_windows_with_the_way_to_attach() {
        let run = android_app();
        let launched = crate::jvmagent::launch(&run, None, None).expect("an Android debug launch");
        for (config, debug) in [(&run, true), (&launched, false)] {
            let why = unavailable(config, debug, true, || true).expect("refused on Windows");
            assert!(why.contains("Debug") && why.contains("Attach Debugger to Android Process"), "{why}");
            assert_eq!(unavailable(config, debug, false, || false), None);
        }
        assert_eq!(unavailable(&config("shell", "sh", &[]), true, true, || false), None);
    }

    #[test]
    fn android_run_on_windows_is_refused_only_without_sh() {
        let run = android_app();
        assert_eq!(unavailable(&run, false, true, || true), None);
        let why = unavailable(&run, false, true, || false).expect("refused without sh");
        assert!(why.contains("needs sh") && why.contains("Git for Windows") && why.contains("PATH"), "{why}");
        assert_eq!(unavailable(&run, false, false, || false), None);
    }

    #[test]
    fn sh_is_looked_up_on_the_path_the_run_gets() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config("android", "sh", &[]);
        config.env.insert("PATH".into(), dir.path().display().to_string());
        assert!(!finds_sh(&config, dir.path()));
        std::fs::write(dir.path().join(if cfg!(windows) { "sh.exe" } else { "sh" }), "").unwrap();
        assert!(finds_sh(&config, dir.path()));
    }

    #[test]
    fn an_android_run_shows_its_console_without_a_test_tree() {
        let mut params = Params::new();
        params.insert("module".into(), ":app".into());
        params.insert("package".into(), "com.example.app".into());
        let app = ANDROID.apply(config("android", "", &[]), params);
        assert!(app.command.contains("gradle") || app.args.iter().any(|a| a.contains("gradle")));
        assert!(!crate::testtree::recognised(&app));
    }

    #[test]
    fn a_command_line_the_form_cannot_reproduce_stays_a_command() {
        let npm = config("npm", "npm", &["run", "dev", "--", "-x"]);
        assert_eq!(NPM.form_params(&npm).unwrap()["script"], "dev");
        assert!(NPM.form_params(&config("npm", "make", &["run"])).is_none());
        assert!(SHELL.form_params(&config("shell", "sh", &["-c", "echo hi"])).is_some());
        let (options, file, rest) =
            split_node_args(&["--require".into(), "./a.js".into(), "main.js".into(), "x".into()]);
        assert_eq!((options.len(), file.as_deref(), rest.len()), (2, Some("main.js"), 1));
    }
}

/// The Android run and stop scripts against a fake adb that logs its calls.
#[cfg(all(test, unix))]
mod android_script {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, SystemTime};

    /// Answers from files next to it: `started` (and `start.exit`) for `am start`, `resolved` for a component's
    /// resolution, `process` is the one `pidof` finds while `running` exists.
    const FAKE_ADB: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls"
last=$(eval echo "\${$#}" | tr -d "'")
case "$*" in
  "shell getprop ro.product.cpu.abilist") echo "arm64-v8a,armeabi-v7a" ;;
  install*) echo Success ;;
  "shell cmd package resolve-activity --brief "*) echo "$last/.MainActivity" ;;
  "shell cmd package resolve-activity -n "*) cat "$d/resolved" 2>/dev/null ;;
  "shell am start "*)
    if [ -f "$d/started" ]; then cat "$d/started"; else echo "Starting: Intent { cmp=$last }"; fi
    exit "$(cat "$d/start.exit" 2>/dev/null || echo 0)" ;;
  "shell pidof "*) [ -f "$d/running" ] && [ "$last" = "$(cat "$d/process")" ] && { cat "$d/pids" 2>/dev/null || echo 4242; } || exit 1 ;;
  jdwp)
    if [ -f "$d/first-jdwp" ]; then cat "$d/first-jdwp"; rm "$d/first-jdwp"
    else cat "$d/jdwp" 2>/dev/null || echo 4242; fi ;;
  "forward tcp:0 "*) echo 45123 ;;
esac
"#;

    struct Device(tempfile::TempDir);

    impl Device {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let adb = dir.path().join("adb");
            ide_core::script::write_executable_script(&adb, FAKE_ADB);
            std::fs::create_dir_all(dir.path().join("apks")).unwrap();
            std::fs::write(dir.path().join("process"), "com.example.app").unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.path().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.path(name), text).unwrap();
        }

        /// An APK built `age` seconds ago.
        fn apk(&self, name: &str, age: u64) {
            let path = self.path("apks").join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.path("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn command(&self, script: &str, name: &str, args: &[&str]) -> Command {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).arg(name).args(args);
            cmd.current_dir(self.0.path()).env("TMPDIR", self.0.path()).env("ANDROID_SERIAL", "s1");
            cmd
        }

        fn run(&self, launch: &str, activity: &str, debug: &str) -> Command {
            let adb = self.path("adb").display().to_string();
            self.command(
                ANDROID_SCRIPT,
                "android-run",
                &["true", ":app:assembleDebug", "apks", "com.example.app", launch, activity, &adb, debug],
            )
        }

        /// Runs the configuration's Stop as the process manager does: its line through `sh -c`.
        fn stop(&self) {
            let mut q = Params::new();
            q.insert("module".into(), ":app".into());
            q.insert("package".into(), "com.example.app".into());
            let mut config = ANDROID.apply(
                RunConfig {
                    id: "a".into(),
                    name: "a".into(),
                    kind: "android".into(),
                    command: String::new(),
                    args: Vec::new(),
                    cwd: None,
                    env: Default::default(),
                    detected: false,
                    is_test: false,
                    debug_adapter: None,
                    allow_parallel: false,
                    extras: Default::default(),
                },
                q,
            );
            let line = config.extras.stop_command.take().unwrap();
            let line = line.replacen(&sh_quote(&adb()), &sh_quote(&self.path("adb").display().to_string()), 1);
            let status = self.command(&line, "stop", &[]).status().unwrap();
            assert!(status.success());
        }
    }

    #[test]
    fn a_nested_activity_reaches_am_start_as_one_device_shell_word() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".Outer$Inner", "false").status().unwrap();
        assert!(status.success());
        assert!(
            device.calls().contains(&"shell am start -n 'com.example.app/.Outer$Inner'".to_owned()),
            "{:#?}",
            device.calls()
        );
    }

    #[test]
    fn an_activity_or_application_id_with_shell_operators_is_refused() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".Main;reboot", "false").status().unwrap();
        assert!(!status.success());
        assert!(device.calls().iter().all(|c| !c.starts_with("shell am start")), "{:#?}", device.calls());

        let mut q = Params::new();
        q.insert("package".into(), "com.example;reboot".into());
        q.insert("launch".into(), "activity".into());
        q.insert("activity".into(), ".Outer$Inner".into());
        assert_eq!(android_errors(&q), [("package", "Not a valid application ID")]);
        assert_eq!(android_stop("com.example;reboot"), None);
        assert_eq!(android_stop_with("adb", "com.example;reboot", true), None);
        assert!(valid_application_id("com.example.app_2") && !valid_application_id("app") && !valid_activity("a b"));
    }

    /// cmd runs the Stop on Windows: `\` stays single, as the path is written there.
    #[test]
    fn the_windows_android_stop_is_a_cmd_line_with_the_path_as_written() {
        let adb = r"C:\Tools\Android SDK\platform-tools\adb.exe";
        assert_eq!(
            android_stop_with(adb, "com.example.app", true).unwrap(),
            format!("\"{adb}\" shell am force-stop com.example.app")
        );
    }

    #[test]
    fn an_activity_named_error_that_started_is_a_successful_launch() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".ErrorActivity", "false").status().unwrap();
        assert_eq!(status.code(), Some(0));
    }

    #[test]
    fn adb_failing_to_start_the_app_fails_the_run() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("started", "error: device offline\n");
        device.write("start.exit", "1");
        assert_eq!(device.run("default", "", "false").status().unwrap().code(), Some(1));
        // An older device ends adb shell with 0 and says what went wrong at the start of a line.
        device.write("started", "Starting: Intent { cmp=com.example.app/.Main }\nError type 3\n");
        device.write("start.exit", "0");
        assert_eq!(device.run("default", "", "false").status().unwrap().code(), Some(1));
    }

    #[test]
    fn the_apk_for_the_devices_abi_is_installed_rather_than_the_newest() {
        let device = Device::new();
        device.apk("app-arm64-v8a-debug.apk", 60);
        device.apk("app-x86_64-debug.apk", 0);
        assert!(device.run("none", "", "false").status().unwrap().success());
        assert!(
            device.calls().contains(&"install -r -t apks/app-arm64-v8a-debug.apk".to_owned()),
            "{:#?}",
            device.calls()
        );
    }

    #[test]
    fn debug_retries_a_disappearing_jdwp_process_and_never_forwards_a_non_debuggable_pid() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("running", "");
        device.write("pids", "42 4242 8989\r\n");
        device.write("first-jdwp", "4242\r\n");
        device.write("jdwp", "8989\r\n");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(out.by_ref().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123"));
        std::fs::remove_file(device.path("running")).unwrap();
        assert!(child.wait().unwrap().success());
        let forwards: Vec<_> = device.calls().into_iter().filter(|c| c.starts_with("forward ")).collect();
        assert_eq!(
            forwards,
            [
                "forward tcp:0 jdwp:4242",
                "forward --remove tcp:45123",
                "forward tcp:0 jdwp:8989",
                "forward --remove tcp:45123"
            ]
        );
    }

    #[test]
    fn debug_forwards_the_process_the_activity_runs_in() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("resolved", "  name=.MainActivity\n  processName=com.example.app:ui\n");
        device.write("process", "com.example.app:ui");
        device.write("running", "");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let announced =
            out.lines().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123");
        assert!(announced, "{:#?}", device.calls());
        assert!(device.calls().contains(&"forward tcp:0 jdwp:4242".to_owned()), "{:#?}", device.calls());
        assert!(device.path(&format!("openidea-android-{}-s1-com.example.app.port", uid())).exists());
        // Stop force-stops the app it started and removes the forward.
        device.stop();
        std::fs::remove_file(device.path("running")).unwrap();
        child.wait().unwrap();
        let calls = device.calls();
        assert!(calls.contains(&"shell am force-stop 'com.example.app'".to_owned()), "{calls:#?}");
        assert!(calls.contains(&"forward --remove tcp:45123".to_owned()), "{calls:#?}");
    }

    #[test]
    fn debug_forwards_an_activity_in_a_process_with_a_global_name() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("resolved", "  name=.MainActivity\n  processName=com.example.remote\n");
        device.write("process", "com.example.remote");
        device.write("running", "");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let announced =
            out.by_ref().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123");
        assert!(announced, "{:#?}", device.calls());
        std::fs::remove_file(device.path("running")).unwrap();
        assert!(child.wait().unwrap().success());
        let calls = device.calls();
        assert!(calls.contains(&"shell pidof 'com.example.remote'".to_owned()), "{calls:#?}");
        assert!(calls.contains(&"forward tcp:0 jdwp:4242".to_owned()), "{calls:#?}");
    }

    #[test]
    fn a_process_name_the_device_cannot_give_falls_back_to_the_package() {
        let answers = [
            None,
            Some("/system/bin/sh: cmd: not found\n"),
            Some("  processName=\n"),
            Some("  processName=:ui\n"),
            Some("  processName=com.example.app:\n"),
            Some("  processName=1st.process\n"),
            Some("  processName=com.example;reboot\n"),
            Some("  processName=$(reboot)\n"),
        ];
        let runs: Vec<_> = answers
            .iter()
            .map(|answer| {
                let device = Device::new();
                device.apk("app-debug.apk", 0);
                if let Some(answer) = answer {
                    device.write("resolved", answer);
                }
                let child = device.run("default", "", "false").stdout(Stdio::null()).spawn().unwrap();
                (device, child)
            })
            .collect();
        for ((device, mut child), answer) in runs.into_iter().zip(answers) {
            assert!(child.wait().unwrap().success(), "{answer:?}");
            let watched: Vec<_> = device.calls().into_iter().filter(|c| c.starts_with("shell pidof ")).collect();
            assert_eq!(watched, ["shell pidof 'com.example.app'"], "{answer:?}");
        }
    }

    #[test]
    fn stop_during_the_build_cancels_it_and_leaves_the_app_alone() {
        let device = Device::new();
        let state = device.path(&format!("openidea-android-{}-s1-com.example.app.pid", uid()));
        // A build in its own process group, as the process manager starts a run.
        let mut build = {
            use std::os::unix::process::CommandExt;
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(format!("echo $$ > '{}'; exec sleep 30", state.display())).process_group(0);
            cmd.spawn().unwrap()
        };
        while !std::fs::read_to_string(&state).is_ok_and(|s| !s.trim().is_empty()) {
            std::thread::sleep(Duration::from_millis(20));
        }
        device.stop();
        let ended = build.wait().unwrap();
        assert!(!ended.success(), "the build was cancelled");
        assert!(device.calls().iter().all(|c| !c.contains("force-stop")), "{:#?}", device.calls());
    }

    fn uid() -> String {
        let out = Command::new("id").arg("-u").output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_stop_line_quotes_each_argument_for_the_shell() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }
}
