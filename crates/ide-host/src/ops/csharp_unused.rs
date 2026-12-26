//! "Class is never used" for C#: the types of a document only a reference can show used
//! (`ide_language::Syntax::csharp_types`), and whether anything does. Roslyn reports unused private members only. A
//! type counts as used unless the references, the markup and configuration of the project and the string literals of
//! its code were all searched to the end and none has it.

use super::Channel;
use super::search::search_project;
use crate::{Host, Project};
use ide_core::{CancellationToken, DocId, IdeError, IdeResult, IpcPath, Pos, Range, RequestId};
use ide_language::CsharpType;
use ide_search::{SearchContext, SearchQuery, SearchScope};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

/// A type of the document and what is known about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CsharpTypeUse {
    /// Kind, name and place among the same-named types of the file: the type after an edit has the same.
    pub key: String,
    pub kind: String,
    pub name: String,
    pub at: Range,
    pub usage: CsharpUsage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CsharpUsage {
    /// `by` uses it; `None` for a class of a library, which other code may use.
    Used {
        by: Option<IpcPath>,
    },
    Unused,
    /// A search did not finish.
    Unknown,
    /// Known to the caller, or left for its next request.
    NotAsked,
}

/// Files that name types the C# references don't see: compiled markup, MSBuild, configuration naming types loaded
/// through reflection, and the other .NET languages.
const MENTIONS: &str = "*.cshtml,*.razor,*.xaml,*.axaml,*.json,*.xml,*.config,*.props,*.targets,*.fs,*.vb";
/// Reflection and containers that find types by what they derive from.
const SCAN_FILTERS: &str = "IsAssignableFrom|IsAssignableTo|IsSubclassOf|IsInstanceOfType|GetInterfaces?|\
    AssignableTo\\w*|BasedOn|ImplementationsOf";
/// Registration of every class of an assembly.
const SCAN_ALL: &str = r"\.AddClasses\(\s*(?:publicOnly\s*:\s*)?(?:true|false)?\s*\)|\bRegisterAssemblyTypes\b";

/// The types of the C# document `doc` that may be unused. At most `limit` of those not in `known` are searched for,
/// one after another; cancel with `cancel_request(request)`.
pub async fn check(
    host: &Host,
    window: &str,
    request: RequestId,
    doc: DocId,
    known: Vec<String>,
    limit: u32,
) -> IdeResult<Vec<CsharpTypeUse>> {
    let project = host.project(window)?;
    let snap = project.documents.snapshot(doc)?;
    if snap.large || snap.language.as_str() != "csharp" {
        return Ok(Vec::new());
    }
    let cancel = host.begin_request(request);
    let result = usages(host, window, &project, doc, &cancel, known, limit).await;
    host.end_request(request);
    result
}

async fn usages(
    host: &Host,
    window: &str,
    project: &Arc<Project>,
    doc: DocId,
    cancel: &CancellationToken,
    known: Vec<String>,
    limit: u32,
) -> IdeResult<Vec<CsharpTypeUse>> {
    let snap = project.documents.snapshot(doc)?;
    let syntax = host.syntax();
    let (path, language, text) = (snap.path.0.clone(), snap.language.clone(), snap.text.clone());
    let (types, library) =
        super::blocking(move || Ok((syntax.csharp_types(&language, &text), in_library(&path)))).await?;
    let mut out: Vec<CsharpTypeUse> = Vec::new();
    let mut left = limit;
    let mut scans_all = None;
    for t in types {
        let prefix = format!("{} {} ", t.kind, t.name);
        let key = format!("{prefix}{}", out.iter().filter(|o| o.key.starts_with(&prefix)).count());
        let usage = if library && t.exported {
            CsharpUsage::Used { by: None }
        } else if left == 0 || known.contains(&key) {
            CsharpUsage::NotAsked
        } else {
            left -= 1;
            usage(host, window, project, doc, &snap.path.0, cancel, &t, &mut scans_all).await?
        };
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        out.push(CsharpTypeUse { key, kind: t.kind.to_owned(), name: t.name, at: t.at, usage });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn usage(
    host: &Host,
    window: &str,
    project: &Arc<Project>,
    doc: DocId,
    path: &Path,
    cancel: &CancellationToken,
    t: &CsharpType,
    scans_all: &mut Option<CsharpUsage>,
) -> IdeResult<CsharpUsage> {
    let asked = RequestId::next();
    let references =
        super::lsp::lsp_references(host, window, asked, doc, t.at.start, false, true, false, Channel::new(|_| {}));
    let found = tokio::select! {
        found = references => found,
        () = cancel.cancelled() => {
            host.cancel_request(asked);
            return Err(IdeError::cancelled());
        }
    }?;
    let outside = |at: Pos| at < t.range.start || at >= t.range.end;
    let mut users = found.locations.iter().filter(|l| l.path.0 != path || outside(l.range.start));
    if let Some(user) = users.next() {
        return Ok(CsharpUsage::Used { by: Some(user.path.clone()) });
    }
    if found.incomplete.is_some() {
        return Ok(CsharpUsage::Unknown);
    }
    let named = mention(host, project, cancel, &t.name, false, MENTIONS).await?;
    if named != CsharpUsage::Unused {
        return Ok(named);
    }
    let named = mention(host, project, cancel, &code_mention(&t.name, &t.bases), true, "*.cs").await?;
    if named != CsharpUsage::Unused || !t.instantiable {
        return Ok(named);
    }
    if scans_all.is_none() {
        *scans_all = Some(mention(host, project, cancel, SCAN_ALL, true, "*.cs").await?);
    }
    Ok(scans_all.clone().unwrap_or(CsharpUsage::Unknown))
}

/// What in C# code may use a type without a reference: its name in a string literal, or one of its bases on a line
/// that finds types by their base.
fn code_mention(name: &str, bases: &[String]) -> String {
    let mut pattern = format!(r#""[^"\r\n]*\b{name}\b[^"\r\n]*""#);
    if !bases.is_empty() {
        let base = format!(r"\b(?:{})\b", bases.join("|"));
        let filter = format!(r"\b(?:{SCAN_FILTERS})\b");
        pattern += &format!(r"|{filter}[^\r\n]*{base}|{base}[^\r\n]*{filter}");
    }
    pattern
}

async fn mention(
    host: &Host,
    project: &Arc<Project>,
    cancel: &CancellationToken,
    pattern: &str,
    is_regex: bool,
    include: &str,
) -> IdeResult<CsharpUsage> {
    let scope = SearchScope::Project;
    let query = SearchQuery {
        pattern: pattern.to_owned(),
        is_regex,
        case_sensitive: true,
        whole_word: !is_regex,
        include: vec![include.to_owned()],
        exclude: project.search_excludes_for(&project.root, &scope),
        scope,
        max_matches: 1,
        context: SearchContext::Any,
        include_excluded: false,
        // The summary would not say that a large file was left out.
        skip_large_files: false,
    };
    let (project, syntax, cancel) = (project.clone(), host.syntax(), cancel.clone());
    host.blocking(move || {
        let found = Mutex::new(None);
        let summary = search_project(&project, &syntax, &query, &cancel, &|file| {
            found.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(file.path);
        })?;
        Ok(match found.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(by) => CsharpUsage::Used { by: Some(by) },
            None if summary.cancelled || summary.limit_hit => CsharpUsage::Unknown,
            None => CsharpUsage::Unused,
        })
    })
    .await
}

/// Whether the C# file belongs to a class library, by its nearest project file; one without a project file, or whose
/// project can't be read, may be used from outside too.
fn in_library(path: &Path) -> bool {
    for dir in path.ancestors().skip(1) {
        let Ok(entries) = std::fs::read_dir(dir) else { return true };
        let project = entries
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("csproj")));
        if let Some(project) = project {
            return !std::fs::read_to_string(project).is_ok_and(|text| is_application(&text));
        }
    }
    true
}

/// Whether a project file builds an application or tests, whose public types nothing outside the solution uses.
fn is_application(project: &str) -> bool {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?i)<OutputType>\s*(?:Win)?Exe\s*</OutputType>",
            r#"(?i)<Project\b[^>]*\bSdk\s*=\s*["']Microsoft\.NET\.Sdk\.(?:Web|Worker|BlazorWebAssembly)["']"#,
            r"(?i)<IsTestProject>\s*true\s*</IsTestProject>",
            r#"(?i)<PackageReference\b[^>]*\bInclude\s*=\s*["'](?:Microsoft\.NET\.Test\.Sdk|xunit(?:\.v3)?|NUnit|MSTest(?:\.TestFramework)?)["']"#,
        ]
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    });
    PATTERNS.iter().any(|p| p.is_match(project))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_and_tests_are_no_libraries() {
        for (project, application) in [
            ("<Project Sdk=\"Microsoft.NET.Sdk\"><OutputType>WinExe</OutputType></Project>", true),
            ("<Project Sdk='Microsoft.NET.Sdk.Web'/>", true),
            ("<Project Sdk=\"Microsoft.NET.Sdk\"><IsTestProject> true </IsTestProject></Project>", true),
            ("<Project><PackageReference Version=\"3\" Include=\"xunit.v3\"/></Project>", true),
            ("<Project Sdk=\"Microsoft.NET.Sdk\"><OutputType>Library</OutputType></Project>", false),
            ("<Project Sdk=\"Microsoft.NET.Sdk\"/>", false),
        ] {
            assert_eq!(is_application(project), application, "{project}");
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("src/A.cs");
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("App.csproj"), "<OutputType>Exe</OutputType>").unwrap();
        assert!(!in_library(&file));
        std::fs::write(dir.path().join("src/Lib.csproj"), "<Project/>").unwrap();
        assert!(in_library(&file), "the nearest project counts");
    }

    #[test]
    fn code_uses_a_type_by_its_name_in_a_string_or_by_its_base_in_a_scan() {
        let pattern = Regex::new(&code_mention("Plugin", &["IPlugin".into(), "Base".into()])).unwrap();
        for used in [
            r#"Type.GetType("App.Plugin")"#,
            "typeof(IPlugin).IsAssignableFrom(t)",
            "t.IsSubclassOf(typeof(Base))",
            "scan.AssignableTo<IPlugin>()",
        ] {
            assert!(pattern.is_match(used), "{used}");
        }
        for other in [r#""App.PluginHost""#, "class Other : IPlugin", "typeof(IOther).IsAssignableFrom(t)"] {
            assert!(!pattern.is_match(other), "{other}");
        }
        let all = Regex::new(SCAN_ALL).unwrap();
        assert!(all.is_match("s.AddClasses(publicOnly: false)") && !all.is_match("s.AddClasses(c => c.X())"));
    }
}
