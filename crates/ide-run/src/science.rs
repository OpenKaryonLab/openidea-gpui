//! Run a program inside an existing local image. Keep executable and arguments separate.
use crate::{DirectStop, RunConfig};
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

fn runtime(config: &RunConfig) -> &str {
    config.extras.params.get("runtime").map_or("", String::as_str)
}

pub fn invalid_image(config: &RunConfig) -> Option<&'static str> {
    let image = config.args.first().map_or("", String::as_str);
    if image.is_empty() || image.starts_with('-') || image.contains("://") || image.chars().any(char::is_control) {
        return Some("Choose an existing image or a local SIF file");
    }
    match runtime(config) {
        "docker" | "podman" if image.contains(char::is_whitespace) => Some("Image names cannot contain spaces"),
        "docker" | "podman" => None,
        "singularity" | "apptainer" if image.to_ascii_lowercase().ends_with(".sif") => None,
        "singularity" | "apptainer" => Some("Select a local .sif file"),
        _ => Some("Unknown container runtime"),
    }
}

fn inside(s: &str, cwd: &Path) -> String {
    Path::new(s)
        .strip_prefix(cwd)
        .map_or_else(|_| s.to_string(), |rel| format!("/workspace/{}", rel.to_string_lossy().replace('\\', "/")))
}

pub(crate) fn prepare(
    config: &RunConfig,
    cwd: &Path,
    env: &mut BTreeMap<String, String>,
) -> IdeResult<(RunConfig, Option<DirectStop>)> {
    if let Some(reason) = invalid_image(config) {
        return Err(IdeError::invalid(reason));
    }
    if config.extras.target.as_deref().is_some_and(|t| !t.is_empty())
        || config.extras.stop_command.as_ref().is_some_and(|s| !s.trim().is_empty())
    {
        return Err(IdeError::invalid("Choose a local target and leave the custom stop command empty"));
    }
    let [image, tool, rest @ ..] = config.args.as_slice() else {
        return Err(IdeError::invalid("Specify an image and a program"));
    };
    if tool.trim().is_empty() || tool.starts_with('-') {
        return Err(IdeError::invalid("Expected an executable inside the image"));
    }
    let host = dunce::canonicalize(cwd)?;
    let dir = host
        .to_str()
        .filter(|s| !s.contains([',', '\n', '\r', '"']))
        .ok_or_else(|| IdeError::invalid("Unsupported mount path"))?;
    let readonly = config.extras.params.get("readOnly").is_some_and(|s| s == "true");
    let mut prepared = config.clone();
    let mut args = Vec::<String>::new();
    let mut stop = None;
    let oci = matches!(runtime(config), "docker" | "podman");
    for key in config.env.keys() {
        if key.is_empty()
            || key.starts_with(|c: char| c.is_ascii_digit())
            || !key.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            return Err(IdeError::invalid("Invalid container environment name"));
        }
    }
    if oci {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let name = format!("kf-run-{}-{stamp}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let mode = if readonly { ",readonly" } else { "" };
        args.extend(
            [
                "run",
                "--pull=never",
                "--rm",
                "--init",
                "--name",
                &name,
                "--mount",
                &format!("type=bind,src={dir},dst=/workspace{mode}"),
                "--workdir",
                "/workspace",
                "--entrypoint",
                &inside(tool, &host),
            ]
            .map(str::to_string),
        );
        for key in config.env.keys() {
            args.extend(["--env".into(), key.clone()]);
        }
        args.push(image.clone());
        stop = Some(DirectStop {
            program: config.command.trim().into(),
            args: vec!["stop".into(), "--time".into(), "2".into(), name],
            display: "Stopping the study container".into(),
            verify: None,
        });
    } else {
        if dir.contains(':') {
            return Err(IdeError::invalid("Use a native Linux working directory for a SIF image"));
        }
        let path = host.join(image);
        if !path.is_file() {
            return Err(IdeError::not_found("Select an existing local SIF file"));
        }
        let path = path.to_str().ok_or_else(|| IdeError::invalid("Unsupported image path"))?;
        let mode = if readonly { ":ro" } else { ":rw" };
        args.extend(
            ["exec", "--no-eval", "--cleanenv", "--bind", &format!("{dir}:/workspace{mode}"), "--pwd", "/workspace"]
                .map(str::to_string),
        );
        let prefix = if runtime(config) == "apptainer" { "APPTAINERENV_" } else { "SINGULARITYENV_" };
        for (k, v) in &config.env {
            env.insert(format!("{prefix}{k}"), v.clone());
        }
        args.extend([path.to_owned(), inside(tool, &host)]);
    }
    args.extend(rest.iter().map(|s| inside(s, &host)));
    prepared.args = args;
    Ok((prepared, stop))
}
