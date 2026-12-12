//! Gradle's output file names can be customized. A ONE_OF_MANY output is a whole APK,
//! whereas the per-device splits extracted by bundletool must be installed together.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static SELECTOR: OnceLock<PathBuf> = OnceLock::new();

/// Registered by the desktop entry point only. Never start a test harness as a helper.
pub fn register(exe: PathBuf) {
    let _ = SELECTOR.set(exe);
}

pub(crate) fn executable() -> &'static str {
    SELECTOR.get().and_then(|exe| exe.to_str()).unwrap_or("")
}

#[derive(Deserialize)]
struct Metadata {
    elements: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    output_file: String,
    #[serde(default)]
    filters: Vec<Filter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filter {
    filter_type: String,
    #[serde(alias = "identifier")]
    value: String,
}

fn density_bucket(density: &str) -> &'static str {
    match density.lines().rev().find_map(|l| l.split_whitespace().next_back()?.parse::<u32>().ok()) {
        None => "",
        Some(0..=139) => "ldpi",
        Some(140..=199) => "mdpi",
        Some(200..=279) => "hdpi",
        Some(280..=399) => "xhdpi",
        Some(400..=559) => "xxhdpi",
        Some(_) => "xxxhdpi",
    }
}

/// Print only local file names, never a command line. The calling shell passes each as a single argument.
pub fn select(dir: &Path, abis: &str, density: &str, locale: &str) -> Result<Vec<String>, String> {
    let abis: Vec<_> = abis.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    let density = density_bucket(density);
    let metadata = dir.join("output-metadata.json");
    let names = if metadata.exists() {
        let file = std::fs::File::open(metadata).map_err(|e| e.to_string())?;
        let meta: Metadata = serde_json::from_reader(file).map_err(|e| format!("Invalid output-metadata.json: {e}"))?;
        let file = meta
            .elements
            .into_iter()
            .filter_map(|output| {
                let mut rank = (abis.len(), true);
                for filter in output.filters {
                    match filter.filter_type.as_str() {
                        "ABI" => rank.0 = abis.iter().position(|abi| *abi == filter.value)?,
                        "DENSITY" if filter.value == density => rank.1 = false,
                        _ => return None,
                    }
                }
                Some((rank, output.output_file))
            })
            .min_by_key(|(rank, _)| *rank)
            .ok_or_else(|| "No compatible APK in output-metadata.json".to_owned())?;
        vec![file.1]
    } else {
        // A directory of extracted base-module APKs (bundletool extract-apks).
        let mut names = vec!["base-master.apk".to_owned()];
        let files = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect::<Vec<_>>();
        let split = |tag: &str| format!("base-{tag}.apk");
        let has = |tag: &str| files.contains(&split(tag));
        let abi = abis.iter().map(|abi| abi.replace('-', "_")).find(|abi| has(abi));
        if let Some(abi) = abi {
            names.push(split(&abi));
        } else if ["arm64_v8a", "armeabi_v7a", "x86_64", "x86", "riscv64"].into_iter().any(has) {
            return Err("No compatible base module ABI split".to_owned());
        }
        let language = locale.split(['-', '_']).next().unwrap_or_default();
        for tag in [density, language] {
            if !tag.is_empty() && has(tag) {
                names.push(split(tag));
            }
        }
        names
    };
    for name in &names {
        if name.contains(['/', '\\', '\r', '\n'])
            || !name.ends_with(".apk")
            || !dir.join(name).symlink_metadata().is_ok_and(|m| m.is_file())
        {
            return Err("Missing or invalid APK file in Android build output".to_owned());
        }
    }
    Ok(names)
}
