//! An explicit renv project replaces the user's startup profile. The Plots
//! profile chains this one before it installs the graphics device.
use crate::RunConfig;
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn prepare(config: &RunConfig, cwd: &Path, env: &mut BTreeMap<String, String>) -> IdeResult<()> {
    let Some(project) = config.extras.params.get("renvProject").map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let flags = config.extras.params.get("interpreterOptions").map_or("", String::as_str);
    if crate::import::split_args(flags).iter().any(|a| matches!(a.as_str(), "--vanilla" | "--no-init-file")) {
        return Err(IdeError::invalid("Remove --vanilla and --no-init-file to load renv"));
    }
    let dir = cwd.join(project);
    if !dir.join("renv.lock").is_file() {
        return Err(IdeError::not_found(format!("Missing renv.lock in {}", dir.display())));
    }
    let profile = install().map_err(|e| IdeError::internal(format!("Cannot prepare renv: {e}")))?;
    env.insert("KARYOFORGE_RENV_PROJECT".into(), dir.to_string_lossy().into_owned());
    env.insert("R_PROFILE_USER".into(), profile.to_string_lossy().into_owned());
    Ok(())
}

fn install() -> std::io::Result<std::path::PathBuf> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = LOCK.lock();
    let source = include_bytes!("renv.R");
    let backend = ide_core::private_temp::dir("r")?;
    let profile = backend.join(format!("renv-{}-{}.R", std::process::id(), blake3::hash(source)));
    if !std::fs::read(&profile).is_ok_and(|bytes| bytes == source) {
        ide_core::private_temp::write_private(&profile, source)?;
    }
    Ok(profile)
}
