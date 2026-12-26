//! The gutter play icon on the first block of a Terraform or OpenTofu file (upstream `features/run/terraformGutter.ts`):
//! Init, Validate, Plan, Apply and Destroy for the file's folder (its root module).

use crate::targets::{Kind, Target};
use ide_run::RunConfig;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const COMMANDS: [&str; 5] = ["init", "validate", "plan", "apply", "destroy"];

pub fn is_terraform(rel: &str) -> bool {
    rel.ends_with(".tf") || rel.ends_with(".tofu")
}

/// The line of the first block; none in a file without blocks.
pub fn targets(text: &str) -> Vec<Target> {
    /// What precedes the first block: whitespace and comments.
    static LEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\s|(?:#|//)[^\n]*|/\*(?s:.*?)\*/)+").unwrap());
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^[\p{L}_][\p{L}\p{N}_-]*(?:[ \t]*"(?:[^"\\\n]|\\.)*"|[ \t]+[\p{L}_][\p{L}\p{N}_-]*)*[ \t]*\{"#)
            .unwrap()
    });
    let lead = LEADING.find(text).map_or("", |m| m.as_str());
    if !BLOCK.is_match(&text[lead.len()..]) {
        return Vec::new();
    }
    let row = lead.matches('\n').count() as u32;
    vec![Target { row, kind: Kind::Terraform, name: "plan".into(), path: Vec::new() }]
}

/// The targets of the menu the icon opens, one for each command.
pub fn commands(target: &Target) -> Vec<Target> {
    if target.kind != Kind::Terraform {
        return Vec::new();
    }
    COMMANDS.iter().map(|c| Target { name: (*c).to_owned(), ..target.clone() }).collect()
}

/// The tool the files of `dir` tell: OpenTofu's own files, else whose `init` wrote the lock file, else Terraform.
fn tool(dir: &Path) -> &'static str {
    static LOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^#.*"(terraform|tofu) init""#).unwrap());
    let own = |name: &str| name.ends_with(".tofu") || name.ends_with(".tofu.json");
    let mut files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    if files.any(|f| f.file_name().to_str().is_some_and(own)) {
        return "tofu";
    }
    let lock = std::fs::read_to_string(dir.join(".terraform.lock.hcl")).unwrap_or_default();
    if LOCK.captures(&lock).is_some_and(|m| &m[1] == "tofu") { "tofu" } else { "terraform" }
}

/// What the menu says of a folder whose `init` hasn't run.
pub fn not_initialized(target: &Target, file: &Path) -> Option<String> {
    let dir = file.parent().filter(|d| target.kind == Kind::Terraform && !d.join(".terraform").exists())?;
    Some(crate::locale::message("Not initialized yet: '{tool} init' may be needed", "tool", tool(dir)))
}

/// The run of the command `target` names in the folder of `file`.
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let tool = tool(dir);
    let command = &target.name;
    let folder = rel.rsplit_once('/').map_or("", |(dir, _)| dir);
    let prefix = if folder.is_empty() { String::new() } else { format!("{folder}: ") };
    Some(RunConfig {
        id: format!("context:{tool}:{folder}:{command}"),
        name: format!("{prefix}{tool} {command}"),
        kind: "shell".into(),
        command: tool.into(),
        args: vec![command.clone()],
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras {
            // Apply and Destroy ask for confirmation.
            emulate_terminal: true,
            ..Default::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_icon_is_on_the_first_block() {
        let rows = |text: &str| targets(text).iter().map(|t| t.row).collect::<Vec<_>>();
        assert_eq!(rows("terraform {\n}\n"), [0]);
        assert_eq!(rows("# a {\n// b\n/* c {\n */\n\nresource \"aws_s3_bucket\" \"b\" {\n}\nvariable \"x\" {}"), [5]);
        assert_eq!(rows("locals{\n}"), [0]);
        for text in ["", "# only\n", "/* open\nlocals {", "a = 1\nlocals {\n}"] {
            assert_eq!(rows(text), [] as [u32; 0], "{text}");
        }
        assert!(is_terraform("infra/main.tf") && is_terraform("a.tofu") && !is_terraform("a.tfvars"));
    }

    #[test]
    fn commands_run_in_the_files_folder_with_its_tool() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("infra/main.tf");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let target = &targets("locals {}")[0];
        let run = |t: &Target| config(t, &file, "infra/main.tf").unwrap();
        let all: Vec<String> = commands(target).iter().map(|t| run(t).name).collect();
        assert_eq!(all, ["init", "validate", "plan", "apply", "destroy"].map(|c| format!("infra: terraform {c}")));
        let plan = run(target);
        assert_eq!((plan.command.as_str(), plan.args.as_slice()), ("terraform", &["plan".to_owned()][..]));
        assert_eq!(plan.cwd.as_ref().unwrap().0, file.parent().unwrap());
        assert!(plan.extras.emulate_terminal);
        assert!(not_initialized(target, &file).is_some());
        std::fs::create_dir(file.with_file_name(".terraform")).unwrap();
        assert_eq!(not_initialized(target, &file), None);
        let lock = file.with_file_name(".terraform.lock.hcl");
        std::fs::write(&lock, "# This file is maintained automatically by \"tofu init\".\n").unwrap();
        assert_eq!(run(target).command, "tofu");
        std::fs::write(&lock, "# This file is maintained automatically by \"terraform init\".\n").unwrap();
        assert_eq!(run(target).command, "terraform");
        std::fs::write(file.with_file_name("extra.tofu"), "").unwrap();
        assert_eq!(run(target).command, "tofu");
    }
}
