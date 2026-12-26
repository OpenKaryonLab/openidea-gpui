//! Inspection profiles (web: `platform/inspections.ts`). Every diagnostic producer is an inspection:
//! a language server (`lsp:<server>`), refined per diagnostic code (`lsp:<server>:<code>`), or a
//! check the IDE runs itself. The profile in effect drops disabled inspections and remaps severities
//! before the editor and the Problems view show them.

use ide_core::settings::{InspectionLevel, InspectionOverride, Settings};
use ide_core::{Diagnostic, Severity};
use std::collections::BTreeMap;

pub type Profile = BTreeMap<String, InspectionOverride>;

/// A check the IDE runs itself: id, the producer its diagnostics arrive under, name, group, the
/// level when the profile sets none, whether it is on when the profile does not say.
pub struct Builtin {
    pub id: &'static str,
    pub producer: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub level: Option<InspectionLevel>,
    pub enabled: bool,
}

const fn builtin(
    id: &'static str,
    producer: &'static str,
    name: &'static str,
    group: &'static str,
    level: Option<InspectionLevel>,
) -> Builtin {
    Builtin { id, producer, name, group, level, enabled: true }
}

pub const BUILTINS: &[Builtin] = &[
    builtin(
        "builtin:merge-conflict-markers",
        "merge-conflict-markers",
        "Unresolved merge conflict markers",
        "Version control",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:dependency-versions",
        "dependency-versions",
        "Newer dependency version available",
        "Cargo",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin("builtin:syntax", "syntax", "Syntax errors", "General", Some(InspectionLevel::Error)),
    builtin("builtin:file-references", "file-references", "Unresolved file references", "General", None),
    builtin("builtin:build", "build", "Build problems", "General", None),
    builtin("builtin:spelling", "spelling", "Typo", "Proofreading", Some(InspectionLevel::Typo)),
    builtin(
        "builtin:cpp-unimplemented",
        crate::cppcode::PRODUCER,
        "Function declared but never defined",
        "C/C++",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:pydantic-fields",
        crate::pydantic::PRODUCER,
        "Undeclared field in a Pydantic validator",
        "Python",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:csharp-unused-types",
        crate::csharpunused::PRODUCER,
        "Type is never used",
        "C#",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:http-json-body",
        crate::httpjson::PRODUCER,
        "Invalid JSON request body",
        "HTTP Client",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-undefined-needs",
        crate::workflowneeds::UNDEFINED,
        "Undefined job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-cyclic-needs",
        crate::workflowneeds::CYCLIC,
        "Cyclic job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:editorconfig-invalid-value",
        crate::editorconfig::INVALID_VALUE,
        "Invalid property value",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-duplicate-property",
        crate::editorconfig::DUPLICATE_PROPERTY,
        "Duplicate property",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-misplaced-root",
        crate::editorconfig::MISPLACED_ROOT,
        "'root' inside a section",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-duplicate-dependencies",
        crate::pomdup::PRODUCER,
        "Duplicate dependencies",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:cucumber-undefined-step",
        crate::cucumber::PRODUCER,
        "Undefined step",
        "Gherkin",
        Some(InspectionLevel::Warning),
    ),
];

fn by_producer(producer: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.producer == producer)
}

/// Inspection id of everything `producer` reports.
pub fn producer_id(producer: &str) -> String {
    by_producer(producer).map_or_else(|| format!("lsp:{producer}"), |b| b.id.to_owned())
}

/// Whether inspection `id` is on when the profile does not say.
pub fn enabled_by_default(id: &str) -> bool {
    BUILTINS.iter().find(|b| b.id == id).is_none_or(|b| b.enabled)
}

/// The editor severity a highlighting level is shown with.
pub fn severity(level: InspectionLevel) -> Severity {
    match level {
        InspectionLevel::Error => Severity::Error,
        InspectionLevel::Warning | InspectionLevel::ServerProblem => Severity::Warning,
        InspectionLevel::WeakWarning | InspectionLevel::Typo => Severity::Info,
        InspectionLevel::None => Severity::Hint,
    }
}

/// The overrides of the profile in effect.
pub fn profile_of(settings: &Settings) -> Profile {
    settings.inspections.active().clone()
}

/// `items` of `producer` under `profile`: disabled inspections dropped, severity overrides applied
/// (a code's own override wins over its producer's, which wins over a built-in check's level).
/// Whether `profile` shows what `producer` reports: a check whose problems nobody sees need not run.
pub fn is_on(profile: &Profile, producer: &str) -> bool {
    let base = producer_id(producer);
    profile.get(&base).and_then(|o| o.enabled).unwrap_or_else(|| enabled_by_default(&base))
}

pub fn apply(profile: &Profile, producer: &str, items: &[Diagnostic]) -> Vec<Diagnostic> {
    let base = producer_id(producer);
    let own = profile.get(&base);
    if !is_on(profile, producer) {
        return Vec::new();
    }
    let fallback = by_producer(producer).and_then(|b| b.level);
    items
        .iter()
        .filter_map(|d| {
            let code = d.code.as_ref().and_then(|c| profile.get(&format!("{base}:{c}")));
            if code.and_then(|c| c.enabled) == Some(false) {
                return None;
            }
            let level = code.and_then(|c| c.severity).or(own.and_then(|o| o.severity)).or(fallback);
            let mut d = d.clone();
            if let Some(level) = level {
                d.severity = severity(level);
            }
            Some(d)
        })
        .collect()
}
