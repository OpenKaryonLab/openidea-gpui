//! Mesa chooses its worker count before GPUI can inspect the selected device.
//! Keep automatic tuning specific to small VMware guests with only virtual SVGA.
use ide_core::settings::RenderingMode;
use std::path::Path;

fn vmware_only(drm: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(drm) else { return false };
    let mut found = false;
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { return false };
        if !name.strip_prefix("renderD").is_some_and(|id| id.parse::<u32>().is_ok()) {
            continue;
        }
        let device = entry.path().join("device");
        let matches = |field: &str, expected: &str| {
            std::fs::read_to_string(device.join(field)).is_ok_and(|s| s.trim() == expected)
        };
        if !matches("vendor", "0x15ad") || !matches("device", "0x0405") {
            return false;
        }
        found = true;
    }
    found
}

fn software_driver(drm: &Path, icds: &Path) -> Option<String> {
    if !vmware_only(drm) {
        return None;
    }
    std::fs::read_dir(icds).ok()?.filter_map(Result::ok).find_map(|file| {
        let name = file.file_name().into_string().ok()?;
        if !name.starts_with("lvp_icd")
            || !name.ends_with(".json")
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        {
            return None;
        }
        let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok()?;
        // The loader accepts prefix/suffix globs, not wildcards inside a pattern.
        manifest.get("ICD")?.get("library_path")?.as_str()?.contains("vulkan_lvp").then_some("lvp_icd*".into())
    })
}

/// The known small SVGA guest uses lavapipe. Keep unrelated Vulkan drivers out of that client.
pub(super) fn software_driver_requested() -> Option<String> {
    let cpus = std::thread::available_parallelism().ok()?.get();
    if !(2..=4).contains(&cpus) {
        return None;
    }
    software_driver(Path::new("/sys/class/drm"), Path::new("/usr/share/vulkan/icd.d"))
}

fn limit(mode: RenderingMode, cpus: usize, drm: &Path) -> bool {
    match mode {
        RenderingMode::Standard => false,
        RenderingMode::Economy => true,
        RenderingMode::Auto => (2..=4).contains(&cpus) && vmware_only(drm),
    }
}

pub(super) fn limit_requested(mode: RenderingMode) -> bool {
    let cpus = std::thread::available_parallelism().map_or(0, usize::from);
    let enabled = std::env::var_os("LP_NUM_THREADS").is_none()
        && std::env::var_os("KARYOFORGE_FULL_REDRAW").is_none()
        && limit(mode, cpus, Path::new("/sys/class/drm"));
    if std::env::var_os("KARYOFORGE_DAMAGE_TRACE").is_some() {
        eprintln!("kf-render mode={mode:?} cpus={cpus} limit={enabled}");
    }
    enabled
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn software_filter_requires_the_known_guest_and_a_valid_installed_driver() {
        let temp = tempfile::tempdir().unwrap();
        let drm = temp.path().join("drm");
        let icds = temp.path().join("icds");
        fs::create_dir_all(&icds).unwrap();
        fs::write(icds.join("lvp_icd.json"), r#"{"ICD":{"library_path":"libvulkan_lvp.so"}}"#).unwrap();
        assert!(software_driver(&drm, &icds).is_none());
        let device = drm.join("renderD128/device");
        fs::create_dir_all(&device).unwrap();
        fs::write(device.join("vendor"), "0x15ad\n").unwrap();
        fs::write(device.join("device"), "0x0405\n").unwrap();
        assert_eq!(software_driver(&drm, &icds).as_deref(), Some("lvp_icd*"));
        fs::rename(icds.join("lvp_icd.json"), icds.join("lvp_icd.x86_64.json")).unwrap();
        assert_eq!(software_driver(&drm, &icds).as_deref(), Some("lvp_icd*"));
        fs::rename(icds.join("lvp_icd.x86_64.json"), icds.join("lvp_icd.json")).unwrap();
        fs::write(icds.join("lvp_icd.json"), "{bad json").unwrap();
        assert!(software_driver(&drm, &icds).is_none());
        fs::write(icds.join("lvp_icd.json"), r#"{"ICD":{"library_path":"another_driver.so"}}"#).unwrap();
        assert!(software_driver(&drm, &icds).is_none());
        fs::write(icds.join("lvp_icd.json"), r#"{"ICD":{"library_path":"libvulkan_lvp.so"}}"#).unwrap();
        fs::write(device.join("vendor"), "0x1234\n").unwrap();
        assert!(software_driver(&drm, &icds).is_none());
    }

    #[test]
    fn automatic_requires_a_known_small_guest_without_another_render_device() {
        let dir = tempfile::tempdir().unwrap();
        let drm = dir.path();
        let auto = RenderingMode::Auto;
        assert!(!limit(auto, 4, drm));
        assert!(limit(RenderingMode::Economy, 8, drm));
        let gpu = drm.join("renderD128/device");
        fs::create_dir_all(&gpu).unwrap();
        fs::write(gpu.join("vendor"), "0x15ad\n").unwrap();
        assert!(!limit(auto, 4, drm));
        fs::write(gpu.join("device"), "0x0405\n").unwrap();
        assert!(limit(auto, 2, drm));
        assert!(limit(auto, 4, drm));
        assert!(!limit(auto, 8, drm));
        assert!(!limit(auto, 0, drm));
        assert!(!limit(RenderingMode::Standard, 4, drm));
        fs::create_dir(drm.join("renderD129")).unwrap();
        assert!(!limit(auto, 4, drm));
    }
}
