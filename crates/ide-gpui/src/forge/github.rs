//! GitHub through the `gh` CLI and its keyring accounts: an account's calls run with that account's token
//! (`gh auth token --user`), so a choice never changes gh's own active account.

use super::{Account, AccountStatus, Forge, NewRepo, RemoteRepo, Visibility};
use ide_core::cli_process::{CliTool, Decoding};
use ide_core::{IdeError, IdeResult};
use ide_github::GhAvailability;
use serde::Deserialize;
use std::process::Command;
use std::time::Duration;

const GH: CliTool = CliTool::new("gh", Decoding::Utf8Lossy);
const TIMEOUT: Duration = Duration::from_secs(60);
const HOST: &str = "github.com";

pub struct GitHub;

/// Runs gh outside any project (no project token applies) with `token` as `GH_TOKEN` when given.
fn gh(args: &[&str], token: Option<&str>) -> IdeResult<String> {
    let exe = ide_core::tool_path::find_gh_executable()
        .ok_or_else(|| IdeError::unavailable("gh executable not found; install the GitHub CLI"))?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(std::env::temp_dir())
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    match token {
        Some(token) => cmd.env("GH_TOKEN", token),
        None => cmd.env_remove("GH_TOKEN").env_remove("GITHUB_TOKEN"),
    };
    let out = GH.run(cmd, TIMEOUT, None)?;
    if out.success {
        return Ok(out.stdout);
    }
    let message = [out.stderr.trim(), out.stdout.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or("gh failed");
    Err(match ide_github::classify_failure(message) {
        GhAvailability::NotLoggedIn { message } => IdeError::unavailable(message),
        _ if message.contains("HTTP 404") || message.contains("Not Found") => IdeError::not_found(message),
        _ => IdeError::internal(message),
    })
}

fn token(account: &Account) -> IdeResult<String> {
    let token = gh(&["auth", "token", "--hostname", &account.host, "--user", &account.login], None)?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(IdeError::unavailable(format!("No token for {}; run `gh auth login`", account.login)));
    }
    Ok(token)
}

fn as_account(gh_api: &str, account: &Account, extra: &[&str]) -> IdeResult<String> {
    let token = token(account)?;
    let args: Vec<&str> =
        ["api", "--hostname", account.host.as_str(), gh_api].into_iter().chain(extra.iter().copied()).collect();
    gh(&args, Some(&token))
}

#[derive(Deserialize)]
struct RestRepo {
    full_name: String,
    description: Option<String>,
    #[serde(default)]
    private: bool,
    clone_url: String,
    #[serde(default)]
    html_url: String,
}

fn repo(r: RestRepo) -> RemoteRepo {
    RemoteRepo {
        full_name: r.full_name,
        description: r.description.filter(|d| !d.trim().is_empty()),
        private: r.private,
        clone_url: r.clone_url,
        web_url: r.html_url,
    }
}

impl Forge for GitHub {
    fn id(&self) -> &'static str {
        "github"
    }

    fn name(&self) -> &'static str {
        "GitHub"
    }

    fn repo_of_remote(&self, url: &str) -> Option<String> {
        ide_host::github_auth::parse_github_owner_repo(url).map(|(owner, name)| format!("{owner}/{name}"))
    }

    fn sign_in_hint(&self) -> &'static str {
        "Run `gh auth login` in a terminal to add an account"
    }

    fn accounts(&self) -> IdeResult<Vec<Account>> {
        let status = ide_host::github_auth::global_status(String::new());
        if !status.gh_installed {
            return Err(IdeError::unavailable("gh executable not found; install the GitHub CLI"));
        }
        Ok(status
            .accounts
            .into_iter()
            .map(|a| Account { forge: "github", host: HOST.into(), login: a.login, active: a.active })
            .collect())
    }

    fn status(&self, account: &Account, repo: Option<&str>) -> AccountStatus {
        let token = match token(account) {
            Ok(token) => token,
            Err(e) if e.message.contains("not found; install") => return AccountStatus::NotInstalled,
            Err(e) => return AccountStatus::NotLoggedIn(e.message),
        };
        let Some(repo) = repo else {
            return match gh(&["api", "--hostname", &account.host, "user", "--jq", ".login"], Some(&token)) {
                Ok(_) => AccountStatus::Ready,
                Err(e) if e.kind == ide_core::error::ErrorKind::Unavailable => AccountStatus::NotLoggedIn(e.message),
                Err(e) => AccountStatus::Error(e.message),
            };
        };
        let endpoint = format!("repos/{repo}");
        match gh(&["api", "--hostname", &account.host, &endpoint, "--jq", ".full_name"], Some(&token)) {
            Ok(_) => AccountStatus::Ready,
            Err(e) if e.kind == ide_core::error::ErrorKind::NotFound || e.message.contains("HTTP 403") => {
                AccountStatus::NoAccess(repo.to_owned())
            }
            Err(e) if e.kind == ide_core::error::ErrorKind::Unavailable => AccountStatus::NotLoggedIn(e.message),
            Err(e) => AccountStatus::Error(e.message),
        }
    }

    fn repositories(&self, account: &Account) -> IdeResult<Vec<RemoteRepo>> {
        let pages = as_account(
            "user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member",
            account,
            &["--paginate", "--slurp"],
        )?;
        let ssh =
            gh(&["config", "get", "git_protocol", "--host", &account.host], None).is_ok_and(|p| p.trim() == "ssh");
        let list = ide_github::parse_account_repos(&pages, ssh)
            .map_err(|e| IdeError::internal(format!("unexpected gh output: {e}")))?;
        Ok(list
            .into_iter()
            .map(|r| RemoteRepo {
                web_url: format!("https://{}/{}", account.host, r.name_with_owner),
                full_name: r.name_with_owner,
                description: r.description,
                private: r.private,
                clone_url: r.clone_url,
            })
            .collect())
    }

    fn owners(&self, account: &Account) -> IdeResult<Vec<String>> {
        let orgs = as_account("user/orgs", account, &["--jq", ".[].login"])?;
        let mut owners = vec![account.login.clone()];
        owners.extend(orgs.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned));
        Ok(owners)
    }

    fn repo_exists(&self, account: &Account, full_name: &str) -> IdeResult<bool> {
        match as_account(&format!("repos/{full_name}"), account, &["--jq", ".full_name"]) {
            Ok(_) => Ok(true),
            Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn create_repository(&self, account: &Account, new: &NewRepo) -> IdeResult<RemoteRepo> {
        let endpoint = match &new.owner {
            Some(owner) if *owner != account.login => format!("orgs/{owner}/repos"),
            _ => "user/repos".to_owned(),
        };
        let (name, description) =
            (format!("name={}", new.name.trim()), format!("description={}", new.description.trim()));
        let private = format!("private={}", new.visibility != Visibility::Public);
        let out = as_account(&endpoint, account, &["-X", "POST", "-f", &name, "-f", &description, "-F", &private])?;
        let created: RestRepo =
            serde_json::from_str(&out).map_err(|e| IdeError::internal(format!("unexpected gh output: {e}")))?;
        Ok(repo(created))
    }

    fn git_env(&self, account: &Account) -> Vec<(String, String)> {
        match ide_core::tool_path::find_gh_executable() {
            Some(gh) if account.host == HOST && ide_vcs::is_github_login(&account.login) => {
                ide_vcs::github_credential_env(&gh, &account.login)
            }
            _ if account.host == HOST => ide_vcs::github_unavailable_env(),
            _ => Vec::new(),
        }
    }
}
