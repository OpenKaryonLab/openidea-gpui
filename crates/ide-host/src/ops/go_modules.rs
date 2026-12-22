//! Add Go Module: the public modules pkg.go.dev knows for a query, and the versions of one module as `go list`
//! sees them. A query that Go's own settings call private is never sent to pkg.go.dev.
use super::dependencies::{GoModules, go_source};
use crate::Host;
use ide_command::command;
use ide_core::{CancellationToken, IdeError, IdeResult, RequestId};
use ide_workspace::dependencies::go::listed_versions;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const SEARCH_URL: &str = "https://pkg.go.dev";
/// Replaces the pkg.go.dev address, over plain HTTP too: a test serves the answers itself. Debug builds only.
pub const SEARCH_URL_VARIABLE: &str = "OPENIDEA_GO_SEARCH_URL";
const MAX_HITS: usize = 20;
const MAX_QUERY: usize = 200;

/// A module found for a query.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoModuleHit {
    pub module: String,
    pub version: String,
    pub synopsis: String,
    /// A module path Go's settings call private, typed in full: nothing was looked up for it.
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoModuleSearch {
    pub hits: Vec<GoModuleHit>,
    /// Why nothing was sent to pkg.go.dev.
    pub refused: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoModuleVersions {
    /// Newest first, pre-releases included.
    pub versions: Vec<String>,
    /// The newest release.
    pub preselected: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "UPPERCASE")]
struct Privacy {
    goprivate: String,
    gonoproxy: String,
    goproxy: String,
}

enum Verdict {
    /// The words to ask pkg.go.dev for, normalised: the text typed is never sent.
    Send(String),
    Refuse(String),
    /// The one module path of the query is private: it goes straight to `go list`.
    Private(String),
}

#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    module_path: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    synopsis: String,
}

/// One row per module, in the order pkg.go.dev ranks them.
fn hits(text: &str) -> IdeResult<Vec<GoModuleHit>> {
    let found: Found = serde_json::from_str(text).map_err(|_| IdeError::internal("invalid pkg.go.dev response"))?;
    let mut seen = HashSet::new();
    Ok(found
        .items
        .into_iter()
        .filter(|item| ide_core::go::valid_module_path(&item.module_path) && seen.insert(item.module_path.clone()))
        .take(MAX_HITS)
        .map(|i| GoModuleHit { module: i.module_path, version: i.version, synopsis: i.synopsis, private: false })
        .collect())
}

fn matches(glob: &str, text: &str) -> bool {
    globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(text))
}

/// The patterns of a list as Go splits it: at commas, without trimming spaces. `trim` also drops them (the lenient
/// reading the refusals use).
fn globs(patterns: &str, trim: bool) -> impl Iterator<Item = &str> {
    patterns
        .split(',')
        .map(move |glob| if trim { glob.trim() } else { glob }.trim_end_matches('/'))
        .filter(|glob| !glob.is_empty())
}

/// Go's `module.MatchPrefixPatterns`: a pattern matches the same number of leading path elements of `target`.
fn covered(patterns: &str, target: &str, trim: bool) -> bool {
    let parts: Vec<&str> = target.split('/').collect();
    globs(patterns, trim).any(|glob| {
        let n = glob.matches('/').count() + 1;
        parts.len() >= n && matches(glob, &parts[..n].join("/"))
    })
}

/// Whether `target` is the beginning of a path some pattern covers (`github.com` of `github.com/acme/*`).
fn leads(patterns: &str, target: &str) -> bool {
    let parts: Vec<&str> = target.split('/').collect();
    globs(patterns, true).any(|glob| {
        let elements: Vec<&str> = glob.split('/').collect();
        parts.len() < elements.len() && parts.iter().zip(&elements).all(|(part, glob)| matches(glob, part))
    })
}

fn is_version(version: &str) -> bool {
    version == "latest"
        || version.strip_prefix('v').is_some_and(|v| {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.chars().all(|c| c.is_ascii_alphanumeric() || "-.+".contains(c))
        })
}

/// A word of the query as it is sent: no quotes, http(s) scheme, `pkg.go.dev` prefix, `@version`, `.git`, empty
/// or trailing parts; its host in lower case. `None` for anything that could carry more than a module path or a
/// search word: user info (also the scp form), another scheme, other characters than letters, digits and `._~-/`.
fn normalise(word: &str) -> Option<String> {
    let mut rest = word.trim_matches(['"', '\'', '`']);
    if let Some((scheme, after)) = rest.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        // Whatever follows an `@` before the first `/` is a host, so what precedes it is user info.
        if after.split('/').next().is_some_and(|host| host.contains('@')) {
            return None;
        }
        rest = after;
    }
    rest = rest.trim_end_matches('/');
    if let Some((path, version)) = rest.rsplit_once('@') {
        if !is_version(version) {
            return None;
        }
        rest = path;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        parts.push(part);
    }
    if parts.first().is_some_and(|p| p.eq_ignore_ascii_case("pkg.go.dev")) {
        parts.remove(0);
        if parts.first().is_some_and(|p| p.eq_ignore_ascii_case("mod")) {
            parts.remove(0);
        }
    }
    let mut path: Vec<String> = parts.iter().map(|p| p.trim_end_matches('.').to_owned()).collect();
    if let Some(last) = path.last_mut()
        && last.len() > 4
        && last.get(last.len() - 4..).is_some_and(|tail| tail.eq_ignore_ascii_case(".git"))
    {
        last.truncate(last.len() - 4);
        *last = last.trim_end_matches('.').to_owned();
    }
    path.retain(|p| !p.is_empty());
    if path.is_empty() {
        return None;
    }
    let plain = |c: char| c.is_alphanumeric() || "._~-".contains(c);
    path.iter().all(|p| p.chars().all(plain)).then(|| path.join("/"))
}

fn verdict(query: &str, env: &Privacy) -> Verdict {
    if env.goproxy.trim() == "off" {
        return Verdict::Refuse("GOPROXY is off, so Go cannot look modules up; nothing was sent to pkg.go.dev.".into());
    }
    let mut words = Vec::new();
    for word in query.split_whitespace() {
        if word.trim_matches(['"', '\'', '`']).starts_with(['/', '~']) {
            return Verdict::Refuse("A word of the query is a local path; nothing was sent to pkg.go.dev.".into());
        }
        match normalise(word) {
            Some(word) if word.is_empty() => {}
            Some(word) => words.push(word),
            None => {
                return Verdict::Refuse(
                    "A word of the query is not a plain search word or module path (no user name, no scheme but \
                     http or https, only letters, digits and . _ ~ - /); nothing was sent to pkg.go.dev."
                        .into(),
                );
            }
        }
    }
    if words.is_empty() {
        return Verdict::Refuse("There is nothing to search for; nothing was sent to pkg.go.dev.".into());
    }
    let exact = format!("{},{}", env.goprivate, env.gonoproxy);
    let lower = exact.to_lowercase();
    for word in &words {
        let bare = word.get(..4).filter(|www| www.eq_ignore_ascii_case("www.")).and_then(|_| word.get(4..));
        for (i, shape) in std::iter::once(word.as_str()).chain(bare.filter(|b| !b.is_empty())).enumerate() {
            let parts: Vec<&str> = shape.split('/').collect();
            if covered(&exact, shape, false) {
                if i == 0 && words.len() == 1 && ide_core::go::valid_module_path(word) {
                    return Verdict::Private(word.clone());
                }
                return Verdict::Refuse(format!(
                    "`{word}` is private (GOPRIVATE or GONOPROXY); the query was not sent to pkg.go.dev."
                ));
            }
            if covered(&lower, &shape.to_lowercase(), true) {
                return Verdict::Refuse(format!(
                    "`{word}` differs from a GOPRIVATE or GONOPROXY pattern only in case or by spaces around the commas of the pattern list, which Go does not match; nothing was sent to pkg.go.dev and `go list` was not asked."
                ));
            }
            // A copy of a private path inside a longer one: a vendor folder, a module cache path, a proxy URL.
            if (1..parts.len()).any(|i| covered(&lower, &parts[i..].join("/").to_lowercase(), true)) {
                return Verdict::Refuse(format!(
                    "`{word}` contains a private module path (GOPRIVATE or GONOPROXY); the query was not sent to pkg.go.dev."
                ));
            }
        }
    }
    let patterns = lower;
    if let Some(word) = words.iter().find(|w| leads(&patterns, &w.to_lowercase())) {
        return Verdict::Refuse(format!(
            "`{word}` is the beginning of a private module path (GOPRIVATE or GONOPROXY); the query was not sent to pkg.go.dev."
        ));
    }
    Verdict::Send(words.join(" "))
}

/// A GOPRIVATE exported only by the login shell is unknown until the shell was read, which a warm start does in the
/// background. Waits for it once, up to 10 seconds; not where the IDE does not read it.
fn wait_for_login_env(cancel: &CancellationToken) {
    static GAVE_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    if cfg!(not(unix)) || std::env::var_os("OPENIDEA_SKIP_SHELL_ENV").is_some() {
        return;
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ide_core::process::login_env().is_none() && !GAVE_UP.load(Relaxed) && !cancel.is_cancelled() {
        if std::time::Instant::now() >= end {
            GAVE_UP.store(true, Relaxed);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn go_environment(source: &GoModules, cancel: &CancellationToken) -> IdeResult<Privacy> {
    let dir = tempfile::tempdir()?;
    let mut cmd = source.command(dir.path())?;
    cmd.args(["env", "-json", "GOPRIVATE", "GONOPROXY", "GOPROXY"]);
    serde_json::from_str(&source.run(cmd, cancel)?).map_err(|e| IdeError::internal(e.to_string()))
}

fn refused(why: impl Into<String>) -> IdeResult<GoModuleSearch> {
    Ok(GoModuleSearch { hits: Vec::new(), refused: Some(why.into()) })
}

fn search(
    project: &crate::Project,
    config_dir: &Path,
    query: &str,
    registries_only: bool,
    cancel: &CancellationToken,
) -> IdeResult<GoModuleSearch> {
    let query = query.trim();
    if query.is_empty() || query.len() > MAX_QUERY || query.chars().any(char::is_control) {
        return Err(IdeError::invalid("not a search"));
    }
    if registries_only {
        return refused(
            "Settings > Tools > Download Mirrors allows only the configured package registries; pkg.go.dev was not asked.",
        );
    }
    ide_core::project_env::wait(&project.root, cancel);
    wait_for_login_env(cancel);
    let source = go_source(project, config_dir, &project.root)?;
    let env = match go_environment(&source, cancel) {
        Ok(env) => env,
        Err(_) if cancel.is_cancelled() => return Err(IdeError::cancelled()),
        Err(e) => {
            return refused(format!("Cannot read the Go environment ({}); nothing was sent to pkg.go.dev.", e.message));
        }
    };
    let query = match verdict(query, &env) {
        Verdict::Refuse(why) => return refused(why),
        Verdict::Private(module) => {
            let hit = GoModuleHit { module, version: String::new(), synopsis: String::new(), private: true };
            return Ok(GoModuleSearch { hits: vec![hit], refused: None });
        }
        Verdict::Send(query) => query,
    };
    let base = std::env::var(SEARCH_URL_VARIABLE).ok().filter(|base| cfg!(debug_assertions) && !base.is_empty());
    let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let url = format!("{}/v1/search?q={q}&limit=30", base.as_deref().unwrap_or(SEARCH_URL));
    let mut http = ide_tools::Http::new(&std::env::var_os("PATH").unwrap_or_default())?;
    if base.is_some() {
        http = http.allow_insecure();
    }
    let text = http.get_text_limited(&url, Some(4 * 1024 * 1024), cancel)?;
    Ok(GoModuleSearch { hits: hits(&text)?, refused: None })
}

/// The public modules pkg.go.dev lists for `query`. Only the query is sent, and only when Go's settings allow it;
/// otherwise `refused` says why.
#[command(trust = trusted)]
pub async fn go_module_search(
    host: &Host,
    window: &str,
    query: String,
    request: RequestId,
) -> IdeResult<GoModuleSearch> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    let config_dir = host.config_dir.clone();
    let registries_only = host.configured_registries_only();
    let cancel = host.begin_project_request(window, request);
    let result = host.blocking(move || search(&project, &config_dir, &query, registries_only, &cancel)).await;
    host.end_request(request);
    result
}

fn is_prerelease(version: &str) -> bool {
    version.split('+').next().is_some_and(|v| v.contains('-'))
}

/// The versions of `module` that `go list -m -versions` finds with the settings of the module at `go_mod`.
#[command(trust = trusted)]
pub async fn go_module_versions(
    host: &Host,
    window: &str,
    module: String,
    go_mod: PathBuf,
    request: RequestId,
) -> IdeResult<GoModuleVersions> {
    host.require_trust(window)?;
    if !ide_core::go::valid_module_path(&module) || go_mod.file_name().is_none_or(|name| name != "go.mod") {
        return Err(IdeError::invalid("not a module"));
    }
    let project = host.project(window)?;
    let config_dir = host.config_dir.clone();
    let cancel = host.begin_project_request(window, request);
    let result = host
        .blocking(move || {
            ide_core::project_env::wait(&go_mod, &cancel);
            let source = go_source(&project, &config_dir, &go_mod)?;
            let dir = tempfile::tempdir()?;
            let mut cmd = source.command(dir.path())?;
            cmd.args(["list", "-m", "-versions", "-f", "{{range .Versions}}{{println .}}{{end}}", "--", &module]);
            let versions = listed_versions(&source.run(cmd, &cancel)?);
            let preselected = versions.iter().find(|v| !is_prerelease(v)).cloned();
            Ok(GoModuleVersions { versions, preselected })
        })
        .await;
    host.end_request(request);
    result
}

ide_command::domain!(go_modules: go_module_search, go_module_versions);

#[cfg(test)]
mod tests {
    use super::*;

    fn env(private: &str, noproxy: &str, proxy: &str) -> Privacy {
        Privacy { goprivate: private.into(), gonoproxy: noproxy.into(), goproxy: proxy.into() }
    }

    fn refuses(query: &str, env: &Privacy) -> bool {
        matches!(verdict(query, env), Verdict::Refuse(_))
    }

    #[test]
    fn a_pattern_covers_the_same_number_of_leading_elements() {
        assert!(covered("github.com/acme/*", "github.com/acme/tool", false));
        assert!(covered("github.com/acme/*", "github.com/acme/tool/v2/sub", false));
        assert!(!covered("github.com/acme/*", "github.com/spf13/cobra", false));
        assert!(!covered("github.com/acme/*", "github.com/acme", false));
        assert!(covered("*.corp.example", "git.corp.example/x", false));
        assert!(!covered("*.corp.example", "a/b.corp.example", false));
        assert!(covered("a.example,b.example/", "b.example/x", false));
        assert!(leads("github.com/acme/*", "github.com"));
        assert!(leads("github.com/acme/*", "github.com/acme"));
        assert!(!leads("github.com/acme/*", "github.com/spf13"));
        assert!(!leads("github.com/acme/*", "yaml"));
    }

    #[test]
    fn private_words_are_never_sent() {
        let acme = env("github.com/acme/*", "", "https://proxy.golang.org,direct");
        assert!(!refuses("github.com/spf13/cobra", &acme));
        assert!(!refuses("yaml parser", &acme));
        assert!(refuses("github.com/acme/tool extra", &acme));
        assert!(refuses("yaml github.com/acme", &acme));
        assert!(refuses("https://github.com/acme/tool@v1.2.3/ x", &acme));
        assert!(refuses("corp.example/x y", &env("", "corp.example/*", "")));
        assert!(refuses("yaml", &env("", "", "off")));
        assert!(
            matches!(verdict("github.com/acme/tool@v1.0.0", &acme), Verdict::Private(m) if m == "github.com/acme/tool")
        );
    }

    #[test]
    fn every_spelling_of_a_private_module_is_refused_and_only_normalised_words_go_out() {
        let acme = env("github.com/acme/*", "", "");
        for query in [
            "git@github.com:acme/secret.git",
            "ssh://git@github.com/acme/secret",
            "https://tok:x@github.com/acme/secret",
            "\"github.com/acme/secret\"",
            "github.com//acme/secret",
            "GitHub.com/acme/secret",
            "https://pkg.go.dev/github.com/acme/secret",
            "https://pkg.go.dev/mod/github.com/acme/secret@v1.0.0",
            "HTTPS://GITHUB.COM/ACME/Secret.GIT/",
            "github.com/acme/secret/",
            "github.com./acme/secret",
            "github.com/./acme/secret",
            "github.com/x/../acme/secret",
            "github.com/acme/secret?x=1",
            "ghp_token@github.com",
            "github.com:443/acme/secret",
            "yaml github.com/acme/secret.git",
            "~/go/pkg/mod/github.com/acme/secret@v1.2.3",
            "vendor/github.com/acme/secret",
            "/Users/x/go/src/github.com/acme/secret",
            "https://godoc.org/github.com/acme/secret",
            "https://proxy.golang.org/github.com/acme/secret",
            "www.github.com/acme/secret",
            "https://www.GitHub.com/acme/secret",
            "https://ghp_tok@v1.corp.example",
            "https://ghp_tok@github.com",
            "github.com./acme/secret/",
            "vendor/GitHub.com./acme/s",
            "www.github.com/acme/secret/",
            "WWW.github.com./acme/secret",
        ] {
            assert!(!matches!(verdict(query, &acme), Verdict::Send(_)), "{query}");
        }
        for (query, sent) in [
            ("github.com/spf13/cobra", "github.com/spf13/cobra"),
            ("https://GitHub.com/spf13/cobra.git@v1.8.0/", "GitHub.com/spf13/cobra"),
            ("https://www.github.com./spf13/cobra", "www.github.com/spf13/cobra"),
            ("yaml", "yaml"),
            ("http router", "http router"),
            ("\"yaml\"  parser//", "yaml parser"),
        ] {
            assert!(matches!(verdict(query, &acme), Verdict::Send(words) if words == sent), "{query}");
        }
        for query in [
            "https://",
            "https://pkg.go.dev",
            "https://pkg.go.dev/mod/",
            "..",
            "https://ghp_tok@v1.corp.example",
            "https://u@host",
            "~/x",
            "/x",
            "a:b",
            "a%2Fb",
            "tok@github.com/x",
            "c++",
            "ftp://x.example/y",
            "",
            " / ",
        ] {
            assert!(refuses(query, &acme), "{query}");
        }
        assert!(
            matches!(verdict("github.com/acme/Secret.git", &acme), Verdict::Private(m) if m == "github.com/acme/Secret")
        );
        let spaced = env("github.com/a/*, github.com/acme/*", "", "");
        let dotted = env("*.corp.example", "", "");
        for (query, patterns) in [("github.com/acme/secret", &spaced), ("git.corp.example.", &dotted)] {
            assert!(!matches!(verdict(query, patterns), Verdict::Send(_)), "{query}");
        }
        assert!(
            matches!(verdict("github.com/acme/secret", &spaced), Verdict::Refuse(why) if why.contains("spaces")),
            "a list with spaces is not what Go matches"
        );
        for differs in ["GitHub.com/acme/secret", "github.com/ACME/secret"] {
            let why = match verdict(differs, &acme) {
                Verdict::Refuse(why) => why,
                _ => String::new(),
            };
            assert!(why.contains("only in case"), "{differs}: {why}");
        }
    }

    #[test]
    fn one_row_per_module_in_ranking_order() {
        let text = r#"{"items":[
            {"packagePath":"gopkg.in/yaml.v3","modulePath":"gopkg.in/yaml.v3","version":"v3.0.1","synopsis":"Package yaml"},
            {"packagePath":"gopkg.in/yaml.v3/internal","modulePath":"gopkg.in/yaml.v3","version":"v3.0.1"},
            {"packagePath":"x","modulePath":"-bad","version":"v1.0.0"},
            {"packagePath":"github.com/goccy/go-yaml","modulePath":"github.com/goccy/go-yaml","version":"v1.9.0"}],"total":3}"#;
        let found = hits(text).unwrap();
        let modules: Vec<_> = found.iter().map(|h| (h.module.as_str(), h.version.as_str())).collect();
        assert_eq!(modules, [("gopkg.in/yaml.v3", "v3.0.1"), ("github.com/goccy/go-yaml", "v1.9.0")]);
        assert_eq!(found[0].synopsis, "Package yaml");
        assert!(hits("not json").is_err());
    }

    #[test]
    fn pre_releases_are_not_preselected() {
        assert!(is_prerelease("v2.0.0-rc.1") && is_prerelease("v1.0.0-20240101000000-abcdef"));
        assert!(!is_prerelease("v2.0.0") && !is_prerelease("v2.0.0+incompatible"));
    }
}
