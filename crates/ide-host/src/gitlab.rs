//! GitLab accounts of this machine (`gitlab-accounts.json` in the data directory: servers, user
//! names, the default account, the account each project uses) and their tokens, kept in the OS
//! credential store (an owner-only file without one), never in a project's files.
//!
//! A project uses the account it was given, else one whose server serves one of its remotes
//! (`origin` first, the default account first): a self-hosted origin picks the account of that
//! server without any setting. A project with no matching account simply has no GitLab features.

use crate::Host;
use crate::agent_secrets::{AgentSecrets, Kept};
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_gitlab::{Account, AccountList, AuthMethod, Client, Connection, Credential, GitLabRemote, User};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(flatten)]
    list: AccountList,
    /// Project root → account id chosen for it.
    #[serde(default)]
    projects: BTreeMap<String, String>,
}

pub struct GitLab {
    file: PathBuf,
    tokens: AgentSecrets,
    lock: Mutex<()>,
    /// One OAuth refresh at a time: GitLab revokes a refresh token once it is used.
    refreshing: tokio::sync::Mutex<()>,
}

/// A project's GitLab side: the account and the project path on its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectLink {
    pub account: Account,
    /// `group/sub/project` on the account's server.
    pub project: String,
    pub remote: GitLabRemote,
    /// The name of that remote in the repository (`origin`).
    pub remote_name: String,
    /// The exact HTTP remote determines the Git password prompt (including any .git suffix).
    http_url: Option<String>,
    /// The repository root the remote belongs to.
    pub root: PathBuf,
}

impl ProjectLink {
    pub fn web_url(&self) -> String {
        ide_gitlab::project_web_url(&self.account.server, &self.project)
    }
}

fn credential_key(id: &str) -> String {
    format!("gitlab/{id}")
}

/// Read once, so a later change to the file cannot silently change an account's trust.
async fn load_ca(path: &str) -> IdeResult<Option<String>> {
    use std::io::Read as _;
    if path.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(path);
    crate::ops::blocking(move || {
        const MAX: u64 = 1024 * 1024;
        if !path.is_absolute() || !path.is_file() {
            return Err(IdeError::invalid("Enter an absolute path to a CA certificate file"));
        }
        let mut pem = String::new();
        std::fs::File::open(path)?.take(MAX + 1).read_to_string(&mut pem)?;
        if pem.len() as u64 > MAX {
            return Err(IdeError::invalid("The CA bundle exceeds 1 MiB"));
        }
        ide_gitlab::ca_roots(&pem)?;
        Ok(Some(pem))
    })
    .await
}

impl GitLab {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            file: data_dir.join("gitlab-accounts.json"),
            tokens: AgentSecrets::named(data_dir, "gitlab-tokens"),
            lock: Mutex::new(()),
            refreshing: tokio::sync::Mutex::new(()),
        }
    }

    fn read(&self) -> Stored {
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!("GitLab accounts: {}: {e}", self.file.display());
                Stored::default()
            }),
            Err(_) => Stored::default(),
        }
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Stored) -> T) -> IdeResult<T> {
        let _g = self.lock.lock();
        let mut stored = match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                IdeError::invalid(format!("{} cannot be read, fix or remove it first: {e}", self.file.display()))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stored::default(),
            Err(e) => return Err(e.into()),
        };
        let out = f(&mut stored);
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| IdeError::internal(e.to_string()))?;
        ide_vfs::write_atomic_private(&self.file, &bytes)?;
        Ok(out)
    }

    pub fn accounts(&self) -> AccountList {
        self.read().list
    }

    pub fn account(&self, id: &str) -> Option<Account> {
        self.read().list.get(id).cloned()
    }

    pub fn credential(&self, id: &str) -> Option<Credential> {
        serde_json::from_str(&self.tokens.get(&credential_key(id))?).ok()
    }

    fn store_credential(&self, id: &str, credential: &Credential) -> IdeResult<Kept> {
        let json = serde_json::to_string(credential).map_err(|e| IdeError::internal(e.to_string()))?;
        self.tokens.set(&credential_key(id), &json)
    }

    /// Where tokens went when the credential store refused them.
    pub fn local_token_file(&self) -> &Path {
        self.tokens.local_file()
    }

    /// Saves `account` with `credential`: an account of the same user on the same server is
    /// replaced (keeping its id, default status and project choices). The first account
    /// becomes the default.
    pub fn save(&self, mut account: Account, credential: &Credential) -> IdeResult<(Account, Kept)> {
        let existing = self.read().list.accounts.into_iter().find(|a| {
            a.server.eq_ignore_ascii_case(&account.server) && a.username.eq_ignore_ascii_case(&account.username)
        });
        if let Some(old) = existing {
            account.id = old.id;
        }
        let kept = self.store_credential(&account.id, credential)?;
        let saved = account.clone();
        self.edit(|s| {
            match s.list.accounts.iter_mut().find(|a| a.id == account.id) {
                Some(slot) => *slot = account,
                None => s.list.accounts.push(account),
            }
            if s.list.default_account.as_ref().is_none_or(|d| s.list.get(d).is_none()) {
                s.list.default_account = s.list.accounts.first().map(|a| a.id.clone());
            }
        })?;
        Ok((saved, kept))
    }

    /// Removes the account, then its credential: a refresh finishing later finds the account
    /// gone and stores nothing ([`Self::store_refreshed`]).
    pub fn remove(&self, id: &str) -> IdeResult<()> {
        self.edit(|s| {
            s.list.accounts.retain(|a| a.id != id);
            if s.list.default_account.as_deref() == Some(id) {
                s.list.default_account = s.list.accounts.first().map(|a| a.id.clone());
            }
            s.projects.retain(|_, a| a != id);
        })?;
        self.tokens.delete(&credential_key(id));
        Ok(())
    }

    /// Stores a refreshed credential only while the account is still listed, checked under the
    /// lock removal edits the list with.
    fn store_refreshed(&self, id: &str, credential: &Credential) -> IdeResult<()> {
        let _g = self.lock.lock();
        if self.read().list.get(id).is_none() {
            return Err(IdeError::not_found("the GitLab account was removed"));
        }
        self.store_credential(id, credential).map(|_| ())
    }

    pub fn set_default(&self, id: &str) -> IdeResult<()> {
        self.edit(|s| {
            if s.list.get(id).is_some() {
                s.list.default_account = Some(id.to_owned());
            }
        })
    }

    fn project_key(root: &Path) -> String {
        root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().into_owned()
    }

    /// The account chosen for the project at `root`; none: automatic.
    pub fn project_account(&self, root: &Path) -> Option<String> {
        self.read().projects.get(&Self::project_key(root)).cloned()
    }

    pub fn set_project_account(&self, root: &Path, id: Option<&str>) -> IdeResult<()> {
        let key = Self::project_key(root);
        self.edit(|s| match id {
            Some(id) => {
                s.projects.insert(key, id.to_owned());
            }
            None => {
                s.projects.remove(&key);
            }
        })
    }

    /// A client for `account`, refreshing an expiring OAuth token first.
    pub async fn client(&self, account: &Account) -> IdeResult<Client> {
        let mut credential = self.credential(&account.id).ok_or_else(|| {
            IdeError::new(
                ide_core::error::ErrorKind::PermissionDenied,
                format!("No token is saved for {}; sign in again", account.label()),
            )
        })?;
        if credential.needs_refresh(ide_gitlab::oauth::now()) {
            let _one = self.refreshing.lock().await;
            // Another caller may have refreshed it while this one waited.
            credential = self.credential(&account.id).unwrap_or(credential);
            if credential.needs_refresh(ide_gitlab::oauth::now())
                && let (Credential::OAuth { refresh_token: Some(refresh), .. }, Some(app)) =
                    (&credential, account.oauth_app_id.as_deref())
            {
                credential =
                    ide_gitlab::oauth::refresh(&account.server, account.ca_pem.as_deref(), app, refresh).await?;
                self.store_refreshed(&account.id, &credential)?;
            }
        }
        Client::new(&Connection {
            server: account.server.clone(),
            ca_pem: account.ca_pem.clone(),
            credential: Some(credential),
        })
    }

    /// Reads who the credential belongs to and its scopes: the account to save.
    async fn identify(
        server: &str,
        ca_pem: Option<String>,
        auth: AuthMethod,
        credential: &Credential,
        oauth_app_id: Option<String>,
    ) -> IdeResult<Account> {
        let client = Client::new(&Connection {
            server: server.to_owned(),
            ca_pem: ca_pem.clone(),
            credential: Some(credential.clone()),
        })?;
        let user: User = client.current_user().await?;
        let scopes = client.token_scopes().await.unwrap_or_default();
        Ok(Account {
            id: uuid::Uuid::new_v4().to_string(),
            server: server.to_owned(),
            username: user.username,
            name: user.name,
            avatar_url: user.avatar_url,
            auth,
            scopes,
            ca_pem,
            oauth_app_id,
        })
    }

    /// Checks `token` against `server` and saves the account.
    pub async fn add_token(&self, server: &str, token: &str, ca_file: &str) -> IdeResult<(Account, Kept)> {
        let server = ide_gitlab::normalize_server(server)?;
        let ca_pem = load_ca(ca_file).await?;
        let token = token.trim();
        if token.is_empty() {
            return Err(IdeError::invalid("enter a personal access token"));
        }
        let credential = Credential::Token { token: token.to_owned() };
        let account = Self::identify(&server, ca_pem, AuthMethod::Token, &credential, None).await?;
        if !account.scopes.is_empty() && !account.scopes.iter().any(|s| s == "api") {
            return Err(IdeError::invalid(format!(
                "The token has the scopes {}; merge requests and pipelines need the api scope",
                account.scopes.join(", ")
            )));
        }
        self.save(account, &credential)
    }

    /// Signs in through the browser: `open` is given the authorization URL to show; waits for
    /// GitLab's redirect to the loopback address, exchanges the code and saves the account.
    pub async fn login_oauth(
        &self,
        server: &str,
        app_id: &str,
        ca_file: &str,
        open: impl FnOnce(&str),
        cancel: &CancellationToken,
    ) -> IdeResult<(Account, Kept)> {
        let server = ide_gitlab::normalize_server(server)?;
        let ca_pem = load_ca(ca_file).await?;
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err(IdeError::invalid(
                "enter the application ID of an OAuth application on the server (Admin › Applications or User Settings › Applications)",
            ));
        }
        let loopback = ide_gitlab::oauth::Loopback::bind(ide_gitlab::oauth::REDIRECT_PORT).await?;
        let redirect = ide_gitlab::oauth::redirect_uri(loopback.port());
        let pkce = ide_gitlab::oauth::pkce();
        open(&ide_gitlab::oauth::authorize_url(&server, app_id, &redirect, &pkce));
        let wait = loopback.code(&pkce.state, cancel);
        let code = tokio::time::timeout(std::time::Duration::from_secs(600), wait)
            .await
            .map_err(|_| IdeError::new(ide_core::error::ErrorKind::TimedOut, "the browser sign-in took too long"))??;
        let credential =
            ide_gitlab::oauth::exchange(&server, ca_pem.as_deref(), app_id, &code, &pkce.verifier, &redirect).await?;
        let account = Self::identify(&server, ca_pem, AuthMethod::OAuth, &credential, Some(app_id.to_owned())).await?;
        self.save(account, &credential)
    }

    /// The user the saved token of `id` belongs to now (the settings page's check).
    pub async fn verify(&self, id: &str) -> IdeResult<User> {
        let account = self.account(id).ok_or_else(|| IdeError::not_found("no such GitLab account"))?;
        self.client(&account).await?.current_user().await
    }

    /// Only a ticket and public settings go into Git's environment. An SSH
    /// operation doesn't need this broker or the account's trust roots.
    fn git_auth(&self, account: &Account, url: Option<&str>) -> IdeResult<GitAuth> {
        self.git_auth_with(account, url, false)
    }

    /// For a Git command that runs the project's hooks: the ticket answers Git's one prompt for
    /// the repository, which comes before the hooks.
    fn git_auth_once(&self, account: &Account, url: &str) -> IdeResult<GitAuth> {
        self.git_auth_with(account, Some(url), true)
    }

    fn git_auth_with(&self, account: &Account, url: Option<&str>, once: bool) -> IdeResult<GitAuth> {
        use std::io::Write as _;
        let Some(url) = url else { return Ok(GitAuth::default()) };
        let mut parsed = url::Url::parse(url.trim_end_matches('/')).map_err(|_| off_server(url))?;
        let user = parsed.username().to_owned();
        let _ = parsed.set_username("");
        // GitLab redirects a project path without `.git` to the one with it, and Git follows no redirect here.
        if !parsed.path().ends_with(".git") {
            let path = format!("{}.git", parsed.path());
            parsed.set_path(&path);
        }
        if !ide_gitlab::repository_url_on(&account.server, parsed.as_str()) {
            return Err(off_server(url));
        }
        let secret = match self.credential(&account.id) {
            Some(Credential::Token { token }) => token,
            Some(Credential::OAuth { access_token, .. }) => access_token,
            None => return Err(IdeError::not_found("the GitLab credential was removed")),
        };
        let repo = parsed.as_str().to_owned();
        // The server as Git names it: this operation's submodules and LFS objects there authenticate too.
        let mut server = parsed.clone();
        server.set_path(url::Url::parse(&account.server).map_err(|_| off_server(url))?.path());
        let server = server.as_str().trim_end_matches('/').to_owned();
        let prefix = |user: &str| format!("{}/", server.replacen("://", &format!("://{user}@"), 1));
        let mut prefixes = vec![prefix("oauth2")];
        if !user.is_empty() {
            let _ = parsed.set_username(&user);
            if user != "oauth2" {
                prefixes.push(prefix(&user));
            }
        }
        #[cfg(target_os = "linux")]
        let transport = ide_vcs::git_http_transport(parsed.scheme() == "https")?;
        let password = if once {
            let mut asked = parsed.clone();
            if user.is_empty() {
                let _ = asked.set_username("oauth2");
            }
            ide_ssh::askpass::ScopedPassword::once(
                asked.as_str(),
                secret,
                #[cfg(target_os = "linux")]
                transport,
            )
        } else {
            ide_ssh::askpass::ScopedPassword::new(
                prefixes,
                secret,
                #[cfg(target_os = "linux")]
                std::iter::once(transport).chain(ide_vcs::git_lfs_program()).collect(),
            )
        };
        let mut config = vec![
            (format!("credential.{server}.helper"), String::new()),
            (format!("credential.{server}.useHttpPath"), "true".to_owned()),
            (format!("credential.{server}.username"), "oauth2".to_owned()),
            (format!("http.{repo}.followRedirects"), "false".to_owned()),
        ];
        let ca_file = if let Some(pem) = &account.ca_pem {
            ide_gitlab::ca_roots(pem)?;
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(pem.as_bytes())?;
            Some(file)
        } else {
            None
        };
        // The repository's own keys keep it ahead of a more specific setting elsewhere.
        for scope in [&server, &repo] {
            config.push((format!("http.{scope}.sslVerify"), "true".to_owned()));
            if let Some(file) = &ca_file {
                config.push((format!("http.{scope}.sslCAInfo"), file.path().to_string_lossy().into_owned()));
                // Git for Windows' schannel backend otherwise ignores sslCAInfo.
                config.push((format!("http.{scope}.schannelUseSSLCAInfo"), "true".to_owned()));
            }
        }
        let mut env = vec![password.env(), ("GIT_CONFIG_COUNT".into(), config.len().to_string())];
        for (i, (key, value)) in config.into_iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{i}"), key));
            env.push((format!("GIT_CONFIG_VALUE_{i}"), value));
        }
        Ok(GitAuth { env, url: Some(parsed.into()), _password: Some(password), _ca_file: ca_file })
    }
}

#[derive(Default)]
struct GitAuth {
    env: Vec<(String, String)>,
    /// The repository URL to give Git: the one the ticket and settings name.
    url: Option<String>,
    _password: Option<ide_ssh::askpass::ScopedPassword>,
    _ca_file: Option<tempfile::NamedTempFile>,
}

impl GitAuth {
    // Borrow the whole guard inside the blocking closure so its resources
    // survive until Git exits, even if the async caller is cancelled.
    fn env(&self) -> &[(String, String)] {
        &self.env
    }
}

/// The GitLab project of the window's primary repository, if an account serves one of its remotes.
pub async fn project_link(host: &Host, window: &str) -> IdeResult<Option<ProjectLink>> {
    let project = host.project(window)?;
    let root = project.repos().primary().map(|r| r.root().to_path_buf());
    let Some(root) = root else { return Ok(None) };
    let remotes = crate::ops::vcs::vcs_remotes(host, window, Some(root.clone())).await.unwrap_or_default();
    Ok(link_for(&host.gitlab, &project.root, &root, &remotes))
}

pub(crate) fn link_for(
    gitlab: &GitLab,
    project_root: &Path,
    repo_root: &Path,
    remotes: &[ide_vcs::Remote],
) -> Option<ProjectLink> {
    let pairs: Vec<(String, String)> =
        remotes.iter().map(|r| (r.name.clone(), r.resolved_url.clone().unwrap_or_else(|| r.url.clone()))).collect();
    let list = gitlab.accounts();
    let chosen = gitlab.project_account(project_root);
    let (account, remote) = ide_gitlab::pick_account(&list, &pairs, chosen.as_deref())?;
    let (name, url) = pairs.iter().find(|(_, url)| {
        ide_gitlab::parse_remote(url).and_then(|r| r.relative_to(&account.server)).as_ref() == Some(&remote)
    })?;
    let http_url = remote.http.then(|| url.clone()).filter(|url| {
        url::Url::parse(url).is_ok_and(|u| u.password().is_none() && u.query().is_none() && u.fragment().is_none())
    });
    Some(ProjectLink {
        account: account.clone(),
        project: remote.path.clone(),
        remote,
        remote_name: name.clone(),
        http_url,
        root: repo_root.to_path_buf(),
    })
}

/// Runs `f` with a client for the window's GitLab project; an error when there is none.
pub async fn with_project<T, Fut>(host: &Host, window: &str, f: impl FnOnce(Client, ProjectLink) -> Fut) -> IdeResult<T>
where
    Fut: Future<Output = IdeResult<T>>,
{
    with_project_bound(host, window, None, f).await
}

/// The account and project a [`ProjectLink`] names: what a shown merge request or form belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProjectKey {
    pub account: String,
    pub project: String,
}

impl ProjectLink {
    pub fn key(&self) -> ProjectKey {
        ProjectKey { account: self.account.id.clone(), project: self.project.clone() }
    }
}

/// Why a write for what is shown was refused: the project's remote now names another GitLab project.
pub const PROJECT_CHANGED: &str = "The project's GitLab remote changed since this was shown; refresh and try again";

/// [`with_project`], refused when the project resolves to another account or project than `expected` (what the
/// user saw when they asked).
pub async fn with_project_bound<T, Fut>(
    host: &Host,
    window: &str,
    expected: Option<&ProjectKey>,
    f: impl FnOnce(Client, ProjectLink) -> Fut,
) -> IdeResult<T>
where
    Fut: Future<Output = IdeResult<T>>,
{
    let link = project_link(host, window).await?.ok_or_else(|| {
        IdeError::unavailable("No GitLab account serves this project's remotes; add one in Git › GitLab › Accounts…")
    })?;
    if expected.is_some_and(|k| *k != link.key()) {
        return Err(IdeError::invalid(PROJECT_CHANGED));
    }
    let client = host.gitlab.client(&link.account).await?;
    f(client, link).await
}

/// Git › GitLab › Clone: clones `url` (the project's HTTPS URL) into `dest` with the token of
/// `account_id`, given to git for this clone only, so the repository's config keeps no secret.
/// Later fetches and pushes use the user's own git credentials.
pub async fn clone(
    host: &Host,
    account_id: &str,
    url: &str,
    dest: PathBuf,
    cancel: CancellationToken,
    on_output: impl Fn(String) + Send + 'static,
) -> IdeResult<()> {
    let server = host.gitlab.account(account_id).map(|a| a.server).unwrap_or_default();
    if !server.is_empty() && !ide_gitlab::repository_url_on(&server, url) {
        return Err(off_server(url));
    }
    clone_from(host, account_id, url, dest, cancel, on_output).await
}

fn off_server(_url: &str) -> IdeError {
    IdeError::invalid("GitLab named a repository outside the server, so it was not used")
}

async fn clone_from(
    host: &Host,
    account_id: &str,
    url: &str,
    dest: PathBuf,
    cancel: CancellationToken,
    on_output: impl Fn(String) + Send + 'static,
) -> IdeResult<()> {
    let settings = host.global_settings.effective();
    if !settings.vcs.git.enabled {
        return Err(IdeError::unavailable("Git integration is disabled in Settings › Version Control › Git"));
    }
    let account =
        host.gitlab.account(account_id).ok_or_else(|| IdeError::not_found("the GitLab account was removed"))?;
    if dest.is_file() || dest.read_dir().is_ok_and(|mut d| d.next().is_some()) {
        return Err(IdeError::invalid(format!("{} already exists and is not an empty folder", dest.display())));
    }
    // Refreshes an OAuth token that is about to expire.
    host.gitlab.client(&account).await?;
    let auth = host.gitlab.git_auth(&account, (!url.starts_with("file:")).then_some(url))?;
    let recurse_submodules = settings.vcs.git.clone_submodules;
    let url = auth.url.clone().unwrap_or_else(|| url.to_owned());
    tokio::task::spawn_blocking(move || {
        ide_vcs::clone_with_env(
            &url,
            &dest,
            &ide_vcs::CloneOptions { depth: None, branch: None, recurse_submodules },
            auth.env(),
            &cancel,
            &on_output,
        )
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))?
}

/// Git › GitLab › Share Project on GitLab: what the dialog asks for.
#[derive(Clone, Debug, Default)]
pub struct ShareRequest {
    pub account: String,
    /// None: the user's own namespace.
    pub namespace_id: Option<u64>,
    pub name: String,
    /// `private`, `internal` or `public`.
    pub visibility: String,
    pub description: String,
    pub remote: String,
}

/// Creates the project on the server, adds it as `remote` and pushes the current branch with its
/// upstream set. A folder that is not a repository yet becomes one, and a repository without
/// commits gets an initial commit of its files (those `.gitignore` does not exclude). A folder
/// inside a larger repository is refused. A name taken on the server is refused with the
/// server's message before anything is changed locally.
pub async fn share(
    host: &Host,
    window: &str,
    req: ShareRequest,
    cancel: CancellationToken,
    on_output: impl Fn(String) + Send + 'static,
) -> IdeResult<ide_gitlab::Project> {
    host.require_trust(window)?;
    host.ensure_git_enabled(window)?;
    let project = host.project(window)?;
    let account =
        host.gitlab.account(&req.account).ok_or_else(|| IdeError::not_found("the GitLab account was removed"))?;
    let remote = req.remote.trim().to_owned();
    if remote.is_empty() || remote.starts_with('-') || remote.contains(char::is_whitespace) {
        return Err(IdeError::invalid("enter a remote name without spaces"));
    }
    let client = host.gitlab.client(&account).await?;
    let root = project.root.clone();
    let prepared = project.clone();
    let check = remote.clone();
    let existing = crate::ops::blocking(move || {
        prepared.refresh_git_repositories();
        let existing = prepared.repos().primary().cloned();
        if let Some(repo) = &existing {
            let (repo_root, project_root) =
                (dunce::canonicalize(repo.root()).ok(), dunce::canonicalize(&prepared.root).ok());
            if repo_root != project_root {
                let inside = repo_root.zip(project_root).is_some_and(|(r, p)| p.starts_with(r));
                return Err(IdeError::invalid(if inside {
                    format!(
                        "This folder is inside the repository at {}; open that folder to share it",
                        repo.root().display()
                    )
                } else {
                    format!(
                        "This folder contains the repository at {}; open that folder to share it",
                        repo.root().display()
                    )
                }));
            }
            if repo.remotes()?.iter().any(|r| r.name == check) {
                return Err(IdeError::invalid(format!("the repository already has a remote named {check}")));
            }
            if repo.head()?.0.is_none() {
                return Err(IdeError::invalid("check out a branch to share"));
            }
        }
        if existing.as_ref().is_none_or(|r| r.head().is_ok_and(|(_, c)| c.is_none())) {
            let has_files = std::fs::read_dir(&prepared.root)?.flatten().any(|e| e.file_name() != ".git");
            if !has_files {
                return Err(IdeError::invalid("the folder is empty: add a file to share"));
            }
            if !ide_vcs::committer_identity_known(&prepared.root) {
                return Err(IdeError::invalid(
                    "Set user.name and user.email in Git first: sharing makes the first commit",
                ));
            }
        }
        Ok(existing)
    })
    .await?;
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let created = client
        .create_project(&ide_gitlab::CreateProject {
            name: req.name,
            namespace_id: req.namespace_id,
            visibility: req.visibility,
            description: req.description,
        })
        .await?;
    let url = created.http_url_to_repo.clone();
    if !ide_gitlab::repository_url_on(&account.server, &url) {
        return Err(off_server(&url));
    }
    // The push runs the project's hooks, so its ticket is spent before them. LFS objects, which
    // Git LFS's pre-push hook would upload, go first with the server's ticket and no hooks.
    let lfs = host.gitlab.git_auth(&account, Some(&url))?;
    let auth = host.gitlab.git_auth_once(&account, &url)?;
    let url = auth.url.clone().unwrap_or(url);
    crate::ops::blocking(move || {
        let repo = match existing {
            Some(repo) => repo,
            None => {
                ide_vcs::init(&root)?;
                project.refresh_repositories();
                project
                    .repos()
                    .primary()
                    .cloned()
                    .ok_or_else(|| IdeError::unavailable("the project folder could not be made a Git repository"))?
            }
        };
        let (branch, commit) = repo.head()?;
        let branch = branch.ok_or_else(|| IdeError::invalid("check out a branch to share"))?;
        if commit.is_none() {
            repo.stage(&[repo.root().to_path_buf()])?;
            repo.commit("Initial commit", false, false)?;
        }
        repo.edit_remote(&ide_vcs::RemoteEdit::Add { name: remote.clone(), url })?;
        let mut env = auth.env().to_vec();
        if repo.uses_lfs() {
            repo.push_lfs_objects_with_env(&remote, &branch, lfs.env(), &cancel, &on_output)?;
            env.push(("GIT_LFS_SKIP_PUSH".into(), "1".into()));
        }
        drop(lfs);
        repo.push_upstream_with_env(&remote, &branch, &env, &cancel, &on_output)
    })
    .await?;
    Ok(created)
}

/// Merge requests › Checkout: fetches the merge request's head with the account's token and
/// returns the remote-tracking branch to check out. A branch of this project is fetched under its
/// own name (`origin/feature`, which then tracks it); one from a fork under
/// `<remote>/merge-requests/<iid>`.
pub async fn fetch_merge_request(
    host: &Host,
    window: &str,
    iid: u64,
    source_branch: &str,
    from_fork: bool,
    cancel: CancellationToken,
) -> IdeResult<String> {
    let link = project_link(host, window)
        .await?
        .ok_or_else(|| IdeError::unavailable("No GitLab account serves this project's remotes"))?;
    host.gitlab.client(&link.account).await?;
    // An SSH remote authenticates with the user's key: the API credential is not handed to Git at all.
    let auth = host.gitlab.git_auth(&link.account, link.http_url.as_deref())?;
    let repo =
        host.project(window)?.repos().all().iter().find(|r| r.root() == link.root).cloned().ok_or_else(|| {
            IdeError::not_found(format!("{} is no longer a repository of the project", link.root.display()))
        })?;
    let (refspec, tracking) = merge_request_refspec(&link.remote_name, iid, source_branch, from_fork)?;
    // Over HTTPS from the URL the ticket names; the refspec still updates the remote's branches.
    let remote = auth.url.clone().unwrap_or(link.remote_name);
    crate::ops::blocking(move || repo.fetch_refspecs_with_env(&remote, &[refspec], auth.env(), &cancel, &|_| {}))
        .await?;
    Ok(tracking)
}

/// What fetches a merge request's head from `remote`, and the remote-tracking branch it lands in.
fn merge_request_refspec(remote: &str, iid: u64, source_branch: &str, from_fork: bool) -> IdeResult<(String, String)> {
    if from_fork {
        return Ok((
            format!("+refs/merge-requests/{iid}/head:refs/remotes/{remote}/merge-requests/{iid}"),
            format!("{remote}/merge-requests/{iid}"),
        ));
    }
    let bad = source_branch.is_empty()
        || source_branch.starts_with(['-', '/'])
        || source_branch.contains(|c: char| c.is_whitespace() || matches!(c, ':' | '^' | '~' | '?' | '*' | '[' | '\\'))
        || source_branch.contains("..");
    if bad {
        return Err(IdeError::invalid(format!("{source_branch} is not a branch name git accepts")));
    }
    Ok((
        format!("+refs/heads/{source_branch}:refs/remotes/{remote}/{source_branch}"),
        format!("{remote}/{source_branch}"),
    ))
}

/// Merge requests › Apply Suggestion: replaces the commented lines of `path` (relative to the
/// repository, as the server names it) in the working tree with `suggestion`. The merge
/// request's head (`head_sha`) has to be checked out, the commented lines have to be unchanged since
/// the commit the note was written on (`note_sha`), and the path has to stay inside the repository once symlinks are resolved.
pub async fn apply_suggestion(
    host: &Host,
    window: &str,
    head_sha: String,
    note_sha: String,
    path: String,
    line: u32,
    suggestion: ide_gitlab::Suggestion,
) -> IdeResult<()> {
    use std::path::Component;
    host.require_trust(window)?;
    let link = project_link(host, window)
        .await?
        .ok_or_else(|| IdeError::unavailable("No GitLab account serves this project's remotes"))?;
    let relative = Path::new(&path);
    if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(IdeError::invalid(format!("{path} is not a path inside the repository")));
    }
    let repo =
        host.project(window)?.repos().all().iter().find(|r| r.root() == link.root).cloned().ok_or_else(|| {
            IdeError::not_found(format!("{} is no longer a repository of the project", link.root.display()))
        })?;
    crate::ops::blocking(move || {
        let (_, commit) = repo.head()?;
        if commit.as_deref() != Some(head_sha.as_str()) {
            return Err(IdeError::invalid(
                "Check out the merge request first: the checked out commit is not the one reviewed",
            ));
        }
        let outside = || IdeError::invalid(format!("{path} is not a path inside the repository"));
        let wanted = repo.root().join(&path);
        let file = dunce::canonicalize(&wanted).map_err(|e| IdeError::not_found(format!("{path}: {e}")))?;
        let root = dunce::canonicalize(repo.root()).map_err(|e| IdeError::internal(e.to_string()))?;
        if !file.starts_with(&root) {
            return Err(outside());
        }
        let text = std::fs::read_to_string(&file).map_err(|e| IdeError::not_found(format!("{path}: {e}")))?;
        let reviewed = repo
            .file_bytes_at(&wanted, Some(&note_sha))
            .ok()
            .flatten()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .ok_or_else(|| {
                IdeError::not_found(format!(
                    "{path} at the commented commit is not available locally; fetch the merge request"
                ))
            })?;
        let changed = ide_gitlab::apply_reviewed_suggestion(&text, Some(&reviewed), line, &suggestion)?;
        std::fs::write(&file, changed).map_err(|e| IdeError::internal(format!("{path}: {e}")))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_gitlab::mock::MockServer;
    use ide_ssh::secrets::testing::use_memory_store;

    fn remote(name: &str, url: &str) -> ide_vcs::Remote {
        ide_vcs::Remote { name: name.into(), url: url.into(), resolved_url: None }
    }

    #[tokio::test]
    async fn a_token_account_is_checked_saved_and_picked_for_its_server() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let s = MockServer::with_fixtures().await;
        let (account, _) = gl.add_token(&s.url, " glpat-1 ", "").await.unwrap();
        assert_eq!((account.username.as_str(), account.scopes.len()), ("user1", 2));
        assert_eq!(gl.accounts().default_account.as_deref(), Some(account.id.as_str()));
        assert_eq!(gl.credential(&account.id), Some(Credential::Token { token: "glpat-1".into() }));
        assert!(!std::fs::read_to_string(dir.path().join("gitlab-accounts.json")).unwrap().contains("glpat"));

        // The same user again replaces the account instead of adding one.
        let (again, _) = gl.add_token(&s.url, "glpat-2", "").await.unwrap();
        assert_eq!(again.id, account.id);
        assert_eq!(gl.accounts().accounts.len(), 1);
        assert_eq!(gl.verify(&account.id).await.unwrap().username, "user1");

        let host_port = s.url.trim_start_matches("http://");
        let remotes = [remote("origin", &format!("http://{host_port}/team/app.git"))];
        let link = link_for(&gl, dir.path(), dir.path(), &remotes).unwrap();
        assert_eq!((link.account.id.as_str(), link.project.as_str()), (account.id.as_str(), "team/app"));
        assert!(link_for(&gl, dir.path(), dir.path(), &[remote("origin", "git@github.com:a/b.git")]).is_none());

        gl.remove(&account.id).unwrap();
        assert!(gl.accounts().accounts.is_empty() && gl.credential(&account.id).is_none());
    }

    #[tokio::test]
    async fn an_invalid_token_or_one_without_api_scope_is_refused() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let s = MockServer::start().await;
        s.on("GET", "/api/v4/user", 401, r#"{"message":"401 Unauthorized"}"#);
        let err = gl.add_token(&s.url, "bad", "").await.unwrap_err();
        assert!(err.message.contains("401"), "{}", err.message);
        s.on("GET", "/api/v4/user", 200, ide_gitlab::mock::fixture::USER);
        s.on("GET", "/api/v4/personal_access_tokens/self", 200, r#"{"scopes":["read_user"]}"#);
        let err = gl.add_token(&s.url, "narrow", "").await.unwrap_err();
        assert!(err.message.contains("api scope"), "{}", err.message);
        assert!(gl.accounts().accounts.is_empty());
    }

    #[tokio::test]
    async fn the_project_choice_overrides_and_expired_oauth_tokens_refresh() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let s = MockServer::with_fixtures().await;
        s.on(
            "POST",
            "/oauth/token",
            200,
            r#"{"access_token":"new","refresh_token":"r2","expires_in":7200,"created_at":4000000000}"#,
        );
        let account = |id: &str, user: &str| Account {
            id: id.into(),
            server: s.url.clone(),
            username: user.into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::OAuth,
            scopes: vec![],
            ca_pem: None,
            oauth_app_id: Some("app".into()),
        };
        let expired =
            Credential::OAuth { access_token: "old".into(), refresh_token: Some("r1".into()), expires_at: Some(10) };
        gl.save(account("a", "alice"), &expired).unwrap();
        gl.save(account("b", "bob"), &Credential::Token { token: "t".into() }).unwrap();
        let remotes = [remote("origin", &format!("{}/team/app.git", s.url))];
        assert_eq!(link_for(&gl, dir.path(), dir.path(), &remotes).unwrap().account.id, "a");
        gl.set_project_account(dir.path(), Some("b")).unwrap();
        assert_eq!(link_for(&gl, dir.path(), dir.path(), &remotes).unwrap().account.id, "b");
        gl.set_project_account(dir.path(), None).unwrap();

        gl.client(&gl.account("a").unwrap()).await.unwrap().current_user().await.unwrap();
        assert_eq!(s.requests_to("GET", "/api/v4/user").last().unwrap().header("authorization"), Some("Bearer new"));
        assert!(matches!(gl.credential("a"), Some(Credential::OAuth { access_token, .. }) if access_token == "new"));
        assert!(s.requests_to("POST", "/oauth/token")[0].body.contains("refresh_token=r1"));
    }

    #[tokio::test]
    async fn a_refresh_that_finishes_after_the_account_is_removed_stores_nothing() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = std::sync::Arc::new(GitLab::new(dir.path()));
        // A token endpoint that answers only once the account is gone.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let (asked_tx, asked) = tokio::sync::oneshot::channel::<()>();
        let (answer, answer_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let _ = asked_tx.send(());
            let _ = answer_rx.await;
            let body = r#"{"access_token":"new","refresh_token":"r2","expires_in":7200,"created_at":4000000000}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
        let account = Account {
            id: "a".into(),
            server,
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::OAuth,
            scopes: vec![],
            ca_pem: None,
            oauth_app_id: Some("app".into()),
        };
        let expired =
            Credential::OAuth { access_token: "old".into(), refresh_token: Some("r1".into()), expires_at: Some(10) };
        gl.save(account.clone(), &expired).unwrap();

        let refreshing = tokio::spawn({
            let gl = gl.clone();
            async move { gl.client(&account).await.map(|_| ()) }
        });
        asked.await.unwrap();
        gl.remove("a").unwrap();
        answer.send(()).unwrap();
        let err = refreshing.await.unwrap().unwrap_err();
        assert!(err.message.contains("removed"), "{}", err.message);
        assert!(gl.credential("a").is_none());
        assert!(gl.account("a").is_none());
    }

    fn token_account(id: &str, server: &str, ca_pem: Option<&str>) -> Account {
        Account {
            id: id.into(),
            server: server.into(),
            username: "u".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec![],
            ca_pem: ca_pem.map(str::to_owned),
            oauth_app_id: None,
        }
    }

    /// The `GIT_CONFIG_*` settings of `auth`, by key.
    fn git_config(auth: &GitAuth) -> BTreeMap<String, String> {
        let env: BTreeMap<_, _> = auth.env().iter().cloned().collect();
        (0..env["GIT_CONFIG_COUNT"].parse().unwrap())
            .map(|i: usize| {
                (env[&format!("GIT_CONFIG_KEY_{i}")].clone(), env[&format!("GIT_CONFIG_VALUE_{i}")].clone())
            })
            .collect()
    }

    #[test]
    fn git_gets_a_ticket_and_settings_for_the_accounts_server_only() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let a = token_account("x", "https://gl.example/gitlab", None);
        let url = "https://gl.example/gitlab/team/app.git";
        assert!(gl.git_auth(&a, Some(url)).is_err());
        gl.save(a.clone(), &Credential::Token { token: "glpat-sample".into() }).unwrap();
        let ssh = [remote("origin", "git@gl.example:team/app.git")];
        let link = link_for(&gl, dir.path(), dir.path(), &ssh).unwrap();
        assert!(link.http_url.is_none());
        assert!(gl.git_auth(&link.account, link.http_url.as_deref()).unwrap().env().is_empty());
        assert!(gl.git_auth(&a, Some("https://gl.example/unrelated/app.git")).is_err());
        let auth = gl.git_auth(&a, Some(url)).unwrap();
        let env: BTreeMap<_, _> = auth.env().iter().cloned().collect();
        assert!(!env[ide_core::process::ASKPASS_SCOPE_ENV].is_empty());
        let config = git_config(&auth);
        let server = "https://gl.example/gitlab";
        assert_eq!(config[&format!("credential.{server}.helper")], "");
        assert_eq!(config[&format!("credential.{server}.useHttpPath")], "true");
        assert_eq!(config[&format!("credential.{server}.username")], "oauth2");
        assert_eq!(config[&format!("http.{url}.followRedirects")], "false");
        for scope in [server, url] {
            assert_eq!(config[&format!("http.{scope}.sslVerify")], "true");
        }
        for value in env.values() {
            assert!(!value.contains("glpat-") && !value.contains("Basic ") && !value.contains("extraHeader"));
        }
        let password = auth._password.as_ref().unwrap();
        assert!(password.answers("Password for 'https://oauth2@gl.example/gitlab/team/app.git': "));
        assert!(password.answers("Password for 'https://oauth2@gl.example/gitlab/libs/core.git': "));
        assert!(!password.answers("Password for 'https://oauth2@gl.example/other/app.git': "));
        assert!(!password.answers("Password for 'https://oauth2@gl.example.com/gitlab/team/app.git': "));
    }

    #[test]
    fn a_project_path_without_git_is_given_to_git_with_it() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let a = token_account("x", "https://gl.example", None);
        gl.save(a.clone(), &Credential::Token { token: "glpat-sample".into() }).unwrap();
        for (given, used) in [
            ("https://gl.example/team/app", "https://gl.example/team/app.git"),
            ("https://gl.example/team/app/", "https://gl.example/team/app.git"),
            ("https://gl.example/team/app.wiki", "https://gl.example/team/app.wiki.git"),
            ("https://alice@gl.example/team/app", "https://alice@gl.example/team/app.git"),
        ] {
            let auth = gl.git_auth(&a, Some(given)).unwrap();
            assert_eq!(auth.url.as_deref(), Some(used));
            let repo = used.replace("alice@", "");
            assert_eq!(git_config(&auth)[&format!("http.{repo}.followRedirects")], "false");
            let user = if given.contains("alice@") { "alice" } else { "oauth2" };
            let prompt = format!("Password for '{}': ", repo.replace("://", &format!("://{user}@")));
            assert!(auth._password.as_ref().unwrap().answers(&prompt), "{prompt}");
        }
    }

    // Git for Windows' schannel backend reads sslCAInfo only when asked to.
    #[test]
    fn a_private_ca_is_also_used_by_schannel() {
        const CA: &str = "-----BEGIN CERTIFICATE-----
MIIBezCCASGgAwIBAgIUC3tgkUGjPYjqaDYrhKBtgzVFDh4wCgYIKoZIzj0EAwIw
EjEQMA4GA1UEAwwHdGVzdC1jYTAgFw0yNjEyMTMwODAyMjFaGA8yMTI2MTExOTA4
MDIyMVowEjEQMA4GA1UEAwwHdGVzdC1jYTBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABGvQKkqvQPEdQIxPOuj+n1+WeFjYrOorYoNuXfA/sKx/qmMB7kZViscVND+r
hwi/B9jLbN1cvJ3IATUBnMIok6OjUzBRMB0GA1UdDgQWBBS7ZzJQavWc85NH5EmY
H7/EHbygfjAfBgNVHSMEGDAWgBS7ZzJQavWc85NH5EmYH7/EHbygfjAPBgNVHRMB
Af8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIBCc2Pyri8Zudt5OcThYPnqjGN3G
B/IH5NMS4kiErbD5AiEA4Wk0F+vxMVJd7sengAP1g8tF/qxaLfK1xNwN8AVElc8=
-----END CERTIFICATE-----
";
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let a = token_account("ca", "https://gl.example", Some(CA));
        gl.save(a.clone(), &Credential::Token { token: "glpat-sample".into() }).unwrap();
        let url = "https://gl.example/team/app.git";
        let auth = gl.git_auth(&a, Some(url)).unwrap();
        let config = git_config(&auth);
        for scope in ["https://gl.example", url] {
            assert_eq!(std::fs::read_to_string(&config[&format!("http.{scope}.sslCAInfo")]).unwrap(), CA);
            assert_eq!(config[&format!("http.{scope}.schannelUseSSLCAInfo")], "true");
        }
    }

    /// The credential Git asks for a submodule or LFS objects on the account's server, as Git words it.
    #[cfg(unix)]
    #[test]
    fn git_asks_the_ticket_for_other_repositories_on_the_server_only() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let a = token_account("x", "https://gl.example/gitlab", None);
        gl.save(a.clone(), &Credential::Token { token: "glpat-sample".into() }).unwrap();
        let auth = gl.git_auth(&a, Some("https://gl.example/gitlab/team/app.git")).unwrap();
        // Answers each prompt with the prompt itself.
        let askpass = dir.path().join("askpass");
        std::fs::write(&askpass, "#!/bin/sh\nprintf '%s\\n' \"$1\"\n").unwrap();
        std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fill = |url: &str| {
            let mut git = std::process::Command::new("git")
                .args(["credential", "fill"])
                .current_dir(dir.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ASKPASS", &askpass)
                .env("LC_ALL", "C")
                .envs(auth.env().iter().map(|(k, v)| (k, v)))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(git.stdin.take().unwrap(), "url={url}\n").unwrap();
            let out = git.wait_with_output().unwrap();
            assert!(out.status.success());
            let out = String::from_utf8(out.stdout).unwrap();
            out.lines().find_map(|l| l.strip_prefix("password=")).unwrap().to_owned()
        };
        let password = auth._password.as_ref().unwrap();
        for url in ["https://gl.example/gitlab/libs/core.git", "https://gl.example/gitlab/team/app.git/info/lfs"] {
            let prompt = fill(url);
            assert_eq!(prompt, format!("Password for '{}': ", url.replace("://", "://oauth2@")));
            assert!(password.answers(&prompt), "{prompt}");
        }
        assert!(!password.answers(&fill("https://other.example/gitlab/libs/core.git")));
    }

    /// GitLab answers a project path without `.git` with a redirect, which Git does not follow with the account.
    #[tokio::test]
    async fn a_clone_from_a_project_path_without_git_needs_no_redirect() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            // An empty repository, as GitLab serves it.
            let pkt = |s: &str| format!("{:04x}{s}", s.len() + 4);
            let refs = format!(
                "{}0000{}0000",
                pkt("# service=git-upload-pack\n"),
                pkt(&format!("{} capabilities^{{}}\0agent=test\n", "0".repeat(40)))
            );
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&request).lines().next().unwrap_or_default().to_owned();
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                seen.lock().push(path.clone());
                let response = match path.as_str() {
                    "/team/app/info/refs?service=git-upload-pack" => {
                        "HTTP/1.1 301 Moved Permanently\r\nLocation: /team/app.git/info/refs?service=git-upload-pack\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    }
                    "/team/app.git/info/refs?service=git-upload-pack" => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{refs}",
                        refs.len()
                    ),
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                };
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        host.gitlab
            .save(token_account("a", &server, None), &Credential::Token { token: "glpat-clone".into() })
            .unwrap();
        let dest = base.join("app");
        let url = format!("{server}/team/app");
        clone(&host, "a", &url, dest.clone(), CancellationToken::new(), |_| {}).await.unwrap();
        assert_eq!(*requests.lock(), ["/team/app.git/info/refs?service=git-upload-pack"]);
        let origin = std::process::Command::new("git")
            .args(["config", "remote.origin.url"])
            .current_dir(&dest)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&origin.stdout).trim(), format!("{url}.git"));
    }

    /// Generate a throwaway self-signed end-entity certificate for localhost only.
    /// The same server must fail when the account has no CA or uses another hostname.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_private_ca_is_scoped_to_one_account_and_still_checks_the_hostname() {
        use std::net::{TcpListener, TcpStream};
        use std::process::{Command, Stdio};
        use std::time::Duration;

        struct Server(std::process::Child);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let mut openssl = Command::new("openssl");
        openssl.current_dir(dir.path()).args([
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-x509",
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-addext",
            "basicConstraints=CA:FALSE",
            "-keyout",
            "key.pem",
            "-out",
            "cert.pem",
        ]);
        let Ok(created) = openssl.output() else {
            eprintln!("openssl is unavailable");
            return;
        };
        assert!(created.status.success(), "{}", String::from_utf8_lossy(&created.stderr));
        let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let _server = Server(
            Command::new("openssl")
                .current_dir(dir.path())
                .args(["s_server", "-www", "-accept", &addr.to_string(), "-cert", "cert.pem", "-key", "key.pem"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        for _ in 0..100 {
            if TcpStream::connect(addr).is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let file = dir.path().join("cert.pem");
        let ca_pem = load_ca(file.to_str().unwrap()).await.unwrap().unwrap();
        let private_key = std::fs::read_to_string(dir.path().join("key.pem")).unwrap();
        assert!(ide_gitlab::ca_roots(&format!("{ca_pem}{private_key}")).is_err());
        let server = format!("https://localhost:{}", addr.port());
        let mut connection = Connection::new(&server, Some(Credential::Token { token: "glpat-local".into() }));
        assert!(Client::new(&connection).unwrap().get_text("user").await.is_err());
        connection.ca_pem = Some(ca_pem.clone());
        let body = Client::new(&connection).unwrap().get_text("user").await.unwrap();
        assert!(!body.is_empty());
        connection.server = format!("https://{addr}");
        let err = Client::new(&connection).unwrap().get_text("user").await.unwrap_err();
        assert!(err.message.to_ascii_lowercase().contains("cert"), "{}", err.message);

        let gl = GitLab::new(dir.path());
        let account = Account {
            id: "local-ca".into(),
            server: server.clone(),
            username: "u".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec![],
            ca_pem: Some(ca_pem.clone()),
            oauth_app_id: None,
        };
        gl.save(account, connection.credential.as_ref().unwrap()).unwrap();
        std::fs::write(&file, "untrusted replacement").unwrap();
        let account = gl.account("local-ca").unwrap();
        let auth = gl.git_auth(&account, Some(&format!("{server}/team/app.git"))).unwrap();
        let temp = PathBuf::from(&git_config(&auth)[&format!("http.{server}.sslCAInfo")]);
        assert_eq!(std::fs::read_to_string(&temp).unwrap(), ca_pem);
        drop(auth);
        assert!(!temp.exists());
    }

    #[tokio::test]
    async fn a_clone_uses_the_token_for_that_clone_only() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let origin = base.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q"]);
        std::fs::write(origin.join("README.md"), "hello\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "first"]);
        let account = Account {
            id: "a".into(),
            server: "https://gitlab.example".into(),
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec!["api".into()],
            ca_pem: None,
            oauth_app_id: None,
        };
        host.gitlab.save(account, &Credential::Token { token: "glpat-clone-secret".into() }).unwrap();
        let url = format!("file://{}", origin.display());

        let dest = base.join("clones/app");
        let err = clone(&host, "a", &url, dest.clone(), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("outside the server"), "{}", err.message);
        assert!(!dest.exists());
        clone_from(&host, "a", &url, dest.clone(), CancellationToken::new(), |_| {}).await.unwrap();
        // As checked out: Git for Windows converts line endings by default.
        assert_eq!(std::fs::read_to_string(dest.join("README.md")).unwrap().replace("\r\n", "\n"), "hello\n");
        let config = std::fs::read_to_string(dest.join(".git/config")).unwrap();
        assert!(!config.contains("glpat-clone-secret") && !config.contains("extraHeader"), "{config}");

        let err = clone_from(&host, "a", &url, dest.clone(), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("not an empty folder"), "{}", err.message);
        let err = clone(&host, "gone", &url, base.join("other"), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("removed"), "{}", err.message);
    }

    #[tokio::test]
    async fn share_creates_the_project_adds_the_remote_and_pushes_the_branch() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let server_repo = base.join("server.git");
        std::fs::create_dir_all(&server_repo).unwrap();
        git(&server_repo, &["init", "-q", "--bare"]);
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        std::fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "first"]);
        host.trust.inherit(&project).unwrap();
        host.open_project("main", &project).unwrap();

        let s = MockServer::start().await;
        let created = format!(
            r#"{{"id":9,"name":"app","path_with_namespace":"team/app","web_url":"{0}/team/app","http_url_to_repo":"{0}/team/app.git","default_branch":"main"}}"#,
            s.url
        );
        // The server's URL is checked as given; Git then reaches it through a local copy.
        git(
            &project,
            &["config", &format!("url.file://{}.insteadOf", server_repo.display()), &format!("{}/team/app.git", s.url)],
        );
        s.on("POST", "/api/v4/projects", 201, &created);
        let account = Account {
            id: "a".into(),
            server: s.url.clone(),
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec!["api".into()],
            ca_pem: None,
            oauth_app_id: None,
        };
        host.gitlab.save(account, &Credential::Token { token: "glpat-share-secret".into() }).unwrap();
        let request = |name: &str, remote: &str| ShareRequest {
            account: "a".into(),
            namespace_id: Some(7),
            name: name.into(),
            visibility: "private".into(),
            description: String::new(),
            remote: remote.into(),
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let hook = project.join(".git/hooks/pre-push");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            // The hook checks every variable, recording only whether it found the sample token.
            use base64::Engine as _;
            let b64 = base64::engine::general_purpose::STANDARD;
            let script = format!(
                r#"#!/bin/sh
if env | grep -Eq 'glpat-share-secret|{}|{}|^GIT_CONFIG_.*(Authorization|extraHeader)'; then
    result=leaked
elif env | grep -q '^GIT_CONFIG_KEY_.*sslVerify'; then
    result=clean
else
    result=missing
fi
echo "$result" > .git/hook-config
"#,
                b64.encode("glpat-share-secret"),
                b64.encode("oauth2:glpat-share-secret")
            );
            std::fs::write(&hook, script).unwrap();
            std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let shared = share(&host, "main", request("app", "origin"), CancellationToken::new(), |_| {}).await.unwrap();
        #[cfg(unix)]
        {
            let result = std::fs::read_to_string(project.join(".git/hook-config")).unwrap();
            assert_eq!(result.trim(), "clean", "the pre-push hook saw a credential");
        }
        assert_eq!(shared.web_url, format!("{}/team/app", s.url));
        let body = &s.requests_to("POST", "/api/v4/projects")[0].body;
        assert!(body.contains(r#""namespace_id":7"#) && body.contains(r#""visibility":"private""#), "{body}");
        assert_eq!(git(&server_repo, &["rev-parse", "main"]), git(&project, &["rev-parse", "HEAD"]));
        assert_eq!(git(&project, &["config", "branch.main.remote"]), "origin");
        let config = std::fs::read_to_string(project.join(".git/config")).unwrap();
        assert!(!config.contains("glpat-share-secret") && !config.contains("extraHeader"), "{config}");

        // A remote of that name already there: refused before the server is asked.
        let err = share(&host, "main", request("app", "origin"), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("already has a remote named origin"), "{}", err.message);
        assert_eq!(s.requests_to("POST", "/api/v4/projects").len(), 1);

        // A name the server already has: its message, and no remote added.
        s.on("POST", "/api/v4/projects", 400, r#"{"message":{"name":["has already been taken"]}}"#);
        let err = share(&host, "main", request("app", "gitlab"), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("has already been taken"), "{}", err.message);
        assert!(!git(&project, &["remote"]).contains("gitlab"));
    }

    /// A server that asks for `auth` on Git's smart HTTP (through `git http-backend` on the bare
    /// repositories under `root`) and on a minimal LFS API, and creates projects as `created`.
    #[cfg(unix)]
    async fn git_server(
        listener: tokio::net::TcpListener,
        root: PathBuf,
        created: String,
        auth: String,
        uploaded: std::sync::Arc<parking_lot::Mutex<Vec<String>>>,
    ) {
        use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
        let server = format!("http://{}", listener.local_addr().unwrap());
        while let Ok((stream, _)) = listener.accept().await {
            let (root, created, auth, uploaded, server) =
                (root.clone(), created.clone(), auth.clone(), uploaded.clone(), server.clone());
            tokio::spawn(async move {
                let mut stream = tokio::io::BufReader::new(stream);
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push(line.trim_end().to_owned());
                }
                let mut start = head[0].split(' ');
                let (method, target) = (start.next().unwrap().to_owned(), start.next().unwrap().to_owned());
                let headers: std::collections::HashMap<String, String> = head[1..]
                    .iter()
                    .filter_map(|l| l.split_once(": "))
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
                    .collect();
                if headers.get("expect").is_some_and(|v| v == "100-continue") {
                    stream.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await.unwrap();
                }
                let mut body = Vec::new();
                if let Some(length) = headers.get("content-length").and_then(|n| n.parse().ok()) {
                    body.resize(length, 0);
                    stream.read_exact(&mut body).await.unwrap();
                } else if headers.get("transfer-encoding").is_some_and(|v| v == "chunked") {
                    loop {
                        let mut size = String::new();
                        stream.read_line(&mut size).await.unwrap();
                        let size = usize::from_str_radix(size.trim(), 16).unwrap();
                        let mut chunk = vec![0; size + 2];
                        stream.read_exact(&mut chunk).await.unwrap();
                        if size == 0 {
                            break;
                        }
                        body.extend_from_slice(&chunk[..size]);
                    }
                }
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let json = |status, value: serde_json::Value| {
                    (
                        status,
                        vec![("Content-Type".to_owned(), "application/vnd.git-lfs+json".to_owned())],
                        value.to_string().into_bytes(),
                    )
                };
                let (status, response_headers, response) = if path == "/api/v4/projects" {
                    (201, vec![("Content-Type".to_owned(), "application/json".to_owned())], created.into_bytes())
                } else if headers.get("authorization") != Some(&auth) {
                    (401, vec![("WWW-Authenticate".to_owned(), "Basic realm=\"GitLab\"".to_owned())], Vec::new())
                } else if path.ends_with("/info/lfs/locks/verify") {
                    json(200, serde_json::json!({ "ours": [], "theirs": [] }))
                } else if path.ends_with("/info/lfs/objects/batch") {
                    let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let objects: Vec<_> = request["objects"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|o| {
                            let href = format!("{server}/upload/{}", o["oid"].as_str().unwrap());
                            let upload = serde_json::json!({ "href": href, "header": { "Authorization": auth } });
                            serde_json::json!({ "oid": o["oid"], "size": o["size"], "actions": { "upload": upload } })
                        })
                        .collect();
                    json(200, serde_json::json!({ "transfer": "basic", "objects": objects }))
                } else if let Some(oid) = path.strip_prefix("/upload/") {
                    uploaded.lock().push(oid.to_owned());
                    (200, Vec::new(), Vec::new())
                } else {
                    let mut cgi = tokio::process::Command::new("git");
                    cgi.arg("http-backend")
                        .env("GIT_PROJECT_ROOT", &root)
                        .env("GIT_HTTP_EXPORT_ALL", "1")
                        .env("REMOTE_USER", "oauth2")
                        .env("REQUEST_METHOD", &method)
                        .env("PATH_INFO", path)
                        .env("QUERY_STRING", query)
                        .env("CONTENT_TYPE", headers.get("content-type").map_or("", String::as_str))
                        .env("CONTENT_LENGTH", body.len().to_string())
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null());
                    if let Some(encoding) = headers.get("content-encoding") {
                        cgi.env("HTTP_CONTENT_ENCODING", encoding);
                    }
                    let mut child = cgi.spawn().unwrap();
                    let mut stdin = child.stdin.take().unwrap();
                    tokio::spawn(async move { stdin.write_all(&body).await });
                    let out = child.wait_with_output().await.unwrap().stdout;
                    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                    let mut status = 200;
                    let mut cgi_headers = Vec::new();
                    for line in String::from_utf8_lossy(&out[..split]).lines() {
                        let (key, value) = line.split_once(": ").unwrap();
                        if key.eq_ignore_ascii_case("Status") {
                            status = value.split(' ').next().unwrap().parse().unwrap();
                        } else {
                            cgi_headers.push((key.to_owned(), value.to_owned()));
                        }
                    }
                    (status, cgi_headers, out[split + 4..].to_vec())
                };
                let mut reply =
                    format!("HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n", response.len());
                for (key, value) in response_headers {
                    reply.push_str(&format!("{key}: {value}\r\n"));
                }
                reply.push_str("\r\n");
                let stream = stream.get_mut();
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
        }
    }

    /// Share's push runs the project's pre-push hook, which cannot authenticate as the account,
    /// and the branch's LFS objects reach the server all the same.
    #[cfg(unix)]
    #[tokio::test]
    async fn share_uploads_lfs_objects_and_no_pre_push_hook_authenticates_as_the_account() {
        use base64::Engine as _;
        use std::os::unix::fs::PermissionsExt as _;
        let runs = |program: &str, arg: &str| {
            std::process::Command::new(program).arg(arg).output().is_ok_and(|out| out.status.success())
        };
        if !runs("git-lfs", "version") || !runs("python3", "--version") {
            eprintln!("git-lfs or python3 is not installed; skipping");
            return;
        }
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let root = base.join("server");
        let server_repo = root.join("team/app.git");
        git(&base, &["init", "-q", "--bare", server_repo.to_str().unwrap()]);
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["lfs", "install", "--local"]);
        git(&project, &["lfs", "track", "*.bin"]);
        std::fs::write(project.join("model.bin"), "weights\n").unwrap();
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "first"]);
        let oid = git(&project, &["lfs", "ls-files", "-l"]).split(' ').next().unwrap().to_owned();
        // Git LFS's hook, then a check whether the hook can reach the repository as the account.
        let hook = project.join(".git/hooks/pre-push");
        let mut script = std::fs::read_to_string(&hook).unwrap();
        script.push_str(
            "if git ls-remote \"$2\" >/dev/null 2>&1; then echo authenticated; else echo refused; fi > .git/hook-result\n",
        );
        std::fs::write(&hook, script).unwrap();
        host.trust.inherit(&project).unwrap();
        host.open_project("main", &project).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let created = format!(
            r#"{{"id":9,"name":"app","path_with_namespace":"team/app","web_url":"{0}/team/app","http_url_to_repo":"{0}/team/app.git","default_branch":"main"}}"#,
            server
        );
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("oauth2:glpat-share-secret"));
        let uploaded = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        tokio::spawn(git_server(listener, root, created, auth, uploaded.clone()));
        host.gitlab
            .save(token_account("a", &server, None), &Credential::Token { token: "glpat-share-secret".into() })
            .unwrap();

        // The app's askpass helper, as a script the askpass server accepts in its place.
        let python = std::process::Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).output();
        let python = PathBuf::from(String::from_utf8(python.unwrap().stdout).unwrap().trim());
        let helper = base.join("askpass");
        std::fs::write(
            &helper,
            format!(
                r#"#!{python}
import json, os, socket, sys
port = int(os.environ["{port}"])
ticket = os.environ.get("{scope}")
prompt = sys.argv[1]
if sys.platform.startswith("linux") and ticket:
    s = socket.socket(socket.AF_UNIX)
    s.connect("\0openidea-git-%d" % port)
    s.sendall((json.dumps([ticket, prompt]) + "\n").encode())
else:
    s = socket.create_connection(("127.0.0.1", port))
    request = {{"scope": ticket, "token": os.environ.get("{token}", ""), "prompt": prompt}}
    s.sendall((json.dumps(request) + "\n").encode())
answer = json.loads(s.makefile().readline() or "{{}}").get("answer")
if answer is None:
    sys.exit(1)
print(answer)
"#,
                python = python.display(),
                port = ide_ssh::askpass::PORT_ENV,
                scope = ide_core::process::ASKPASS_SCOPE_ENV,
                token = ide_ssh::askpass::TOKEN_ENV,
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let askpass = ide_ssh::askpass::AskpassServer::start(
            python,
            std::sync::Arc::new(|prompt| panic!("asked the user: {}", prompt.prompt)),
        )
        .unwrap();
        struct Installed;
        impl Drop for Installed {
            fn drop(&mut self) {
                ide_vcs::set_askpass_env(Vec::new());
            }
        }
        let mut env = askpass.env();
        env.retain(|(key, _)| [ide_ssh::askpass::PORT_ENV, ide_ssh::askpass::TOKEN_ENV].contains(&key.as_str()));
        env.push(("GIT_ASKPASS".into(), helper.display().to_string()));
        ide_vcs::set_askpass_env(env);
        let _installed = Installed;

        let request = ShareRequest {
            account: "a".into(),
            namespace_id: Some(7),
            name: "app".into(),
            visibility: "private".into(),
            description: String::new(),
            remote: "origin".into(),
        };
        share(&host, "main", request, CancellationToken::new(), |_| {}).await.unwrap();
        assert_eq!(git(&server_repo, &["rev-parse", "main"]), git(&project, &["rev-parse", "HEAD"]));
        assert_eq!(*uploaded.lock(), [oid]);
        let hook = std::fs::read_to_string(project.join(".git/hook-result")).unwrap();
        assert_eq!(hook.trim(), "refused", "the pre-push hook authenticated as the account");
    }

    #[tokio::test]
    async fn share_refuses_a_subfolder_and_a_taken_name_leaves_no_commit_or_remote() {
        // The repositories of an opened folder are found in the background: share decides by them.
        async fn repository_found(host: &Host) {
            for _ in 0..200 {
                if host.project("main").unwrap().repos().primary().is_some() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            panic!("no repository found");
        }
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let mono = base.join("mono");
        let sub = mono.join("examples/demo");
        std::fs::create_dir_all(&sub).unwrap();
        git(&mono, &["init", "-q", "-b", "main"]);
        std::fs::write(sub.join("a.txt"), "a\n").unwrap();
        git(&mono, &["add", "-A"]);
        git(&mono, &["commit", "-qm", "first"]);
        let plain = base.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        host.trust.inherit(&sub).unwrap();
        host.trust.inherit(&plain).unwrap();
        let s = MockServer::start().await;
        s.on("POST", "/api/v4/projects", 400, r#"{"message":{"name":["has already been taken"]}}"#);
        let account = Account {
            id: "a".into(),
            server: s.url.clone(),
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec!["api".into()],
            ca_pem: None,
            oauth_app_id: None,
        };
        host.gitlab.save(account, &Credential::Token { token: "t".into() }).unwrap();
        let request = ShareRequest {
            account: "a".into(),
            name: "demo".into(),
            visibility: "public".into(),
            remote: "origin".into(),
            ..Default::default()
        };

        host.open_project("main", &sub).unwrap();
        repository_found(&host).await;
        let err = share(&host, "main", request.clone(), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("inside the repository"), "{}", err.message);
        assert!(s.requests_to("POST", "/api/v4/projects").is_empty());

        git(&plain, &["init", "-q", "-b", "main"]);
        git(&plain, &["config", "user.name", "T"]);
        git(&plain, &["config", "user.email", "t@example.com"]);
        host.open_project("main", &plain).unwrap();
        repository_found(&host).await;
        let err = share(&host, "main", request.clone(), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("folder is empty"), "{}", err.message);
        assert!(s.requests_to("POST", "/api/v4/projects").is_empty());
        std::fs::write(plain.join("a.txt"), "a\n").unwrap();
        let err = share(&host, "main", request.clone(), CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("has already been taken"), "{}", err.message);
        let head = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&plain).output().unwrap();
        assert!(!head.status.success());
        let remotes = std::process::Command::new("git").arg("remote").current_dir(&plain).output().unwrap();
        assert!(remotes.stdout.is_empty());

        let parent = base.join("parent");
        std::fs::create_dir_all(parent.join("child")).unwrap();
        git(&parent.join("child"), &["init", "-q", "-b", "main"]);
        host.trust.inherit(&parent).unwrap();
        host.open_project("main", &parent).unwrap();
        repository_found(&host).await;
        let err = share(&host, "main", request, CancellationToken::new(), |_| {}).await.unwrap_err();
        assert!(err.message.contains("contains the repository"), "{}", err.message);
    }

    /// Asked by the open's background scan right after it has looked for the Git repositories.
    struct ScanDone(std::sync::Arc<tokio::sync::Notify>);

    impl ide_vcs::BackendProvider for ScanDone {
        fn discover(&self, _: &Path) -> IdeResult<Option<std::sync::Arc<dyn ide_vcs::Backend>>> {
            self.0.notify_one();
            Ok(None)
        }
    }

    #[tokio::test]
    async fn share_refuses_a_folder_inside_a_repository_made_after_the_open() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let scanned = std::sync::Arc::new(tokio::sync::Notify::new());
        let host = Host::new(crate::HostConfig::for_test(&base))
            .with_vcs_provider(std::sync::Arc::new(ScanDone(scanned.clone())));
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(cwd).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let parent = base.join("parent");
        let sub = parent.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "a\n").unwrap();
        host.trust.inherit(&sub).unwrap();
        host.open_project("main", &sub).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(60), scanned.notified()).await.expect("the open's scan");
        // Above the project, where no watcher looks.
        git(&parent, &["init", "-q", "-b", "main"]);
        git(&parent, &["config", "user.name", "T"]);
        git(&parent, &["config", "user.email", "t@example.com"]);

        let s = MockServer::start().await;
        let created = format!(
            r#"{{"id":9,"name":"demo","path_with_namespace":"alice/demo","web_url":"{0}/alice/demo","http_url_to_repo":"{0}/alice/demo.git","default_branch":"main"}}"#,
            s.url
        );
        s.on("POST", "/api/v4/projects", 201, &created);
        let account = Account {
            id: "a".into(),
            server: s.url.clone(),
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec!["api".into()],
            ca_pem: None,
            oauth_app_id: None,
        };
        host.gitlab.save(account, &Credential::Token { token: "t".into() }).unwrap();
        let request = ShareRequest {
            account: "a".into(),
            name: "demo".into(),
            visibility: "private".into(),
            remote: "origin".into(),
            ..Default::default()
        };
        let shared =
            share(&host, "main", request, CancellationToken::new(), |_| {}).await.map(|p| p.path_with_namespace);
        let created = s.requests_to("POST", "/api/v4/projects").len();
        let initialized = sub.join(".git").exists();
        assert!(
            matches!(&shared, Err(e) if e.message.contains("inside the repository")),
            "{shared:?}, projects created: {created}, the folder made a repository: {initialized}"
        );
        assert_eq!((created, initialized), (0, false));
    }

    #[test]
    fn an_unreadable_accounts_file_is_not_overwritten() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let file = dir.path().join("gitlab-accounts.json");
        std::fs::write(&file, r#"{"accounts":[{"id":"a","auth":"bogus"}]}"#).unwrap();
        assert!(gl.set_default("a").is_err());
        assert!(std::fs::read_to_string(&file).unwrap().contains("bogus"));
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(gl.set_default("a").is_err());
        assert!(file.is_dir());
    }

    #[test]
    fn the_link_names_the_remote_that_serves_the_project() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let gl = GitLab::new(dir.path());
        let account = Account {
            id: "a".into(),
            server: "https://gitlab.example".into(),
            username: "u".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec![],
            ca_pem: None,
            oauth_app_id: None,
        };
        gl.save(account, &Credential::Token { token: "t".into() }).unwrap();
        let remotes =
            [remote("origin", "git@github.com:me/app.git"), remote("upstream", "https://gitlab.example/team/app.git")];
        let link = link_for(&gl, dir.path(), dir.path(), &remotes).unwrap();
        assert_eq!(link.http_url.as_deref(), Some("https://gitlab.example/team/app.git"));
        assert_eq!((link.project.as_str(), link.remote_name.as_str()), ("team/app", "upstream"));
    }

    #[test]
    fn merge_request_refspecs() {
        assert_eq!(
            merge_request_refspec("origin", 4, "feature/x", false).unwrap(),
            ("+refs/heads/feature/x:refs/remotes/origin/feature/x".into(), "origin/feature/x".into())
        );
        assert_eq!(
            merge_request_refspec("up", 4, "main", true).unwrap(),
            ("+refs/merge-requests/4/head:refs/remotes/up/merge-requests/4".into(), "up/merge-requests/4".into())
        );
        for bad in ["", "-x", "a:b", "a..b", "a b"] {
            assert!(merge_request_refspec("origin", 1, bad, false).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_merge_request_head_is_fetched_into_a_remote_tracking_branch() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let origin = base.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("a.txt"), "a\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "first"]);
        git(&origin, &["checkout", "-qb", "feature"]);
        std::fs::write(origin.join("a.txt"), "b\n").unwrap();
        git(&origin, &["commit", "-qam", "feature"]);
        let feature = git(&origin, &["rev-parse", "HEAD"]);
        git(&origin, &["update-ref", "refs/merge-requests/4/head", &feature]);
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["remote", "add", "upstream", &format!("file://{}", origin.display())]);
        host.trust.inherit(&project).unwrap();
        host.open_project("main", &project).unwrap();
        let repo = host.project("main").unwrap().repos().primary().cloned().unwrap();

        for (from_fork, want) in [(false, "upstream/feature"), (true, "upstream/merge-requests/4")] {
            let (refspec, tracking) = merge_request_refspec("upstream", 4, "feature", from_fork).unwrap();
            let r = repo.clone();
            crate::ops::blocking(move || {
                r.fetch_refspecs_with_env("upstream", &[refspec], &[], &CancellationToken::new(), &|_| {})
            })
            .await
            .unwrap();
            assert_eq!(tracking, want);
            assert_eq!(git(&project, &["rev-parse", &tracking]), feature);
        }
    }

    #[tokio::test]
    async fn a_suggestion_is_applied_on_the_reviewed_commit_only() {
        use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let host = Host::new(crate::HostConfig::for_test(&base));
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let project = base.join("app");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/a.rs"), "one\ntwo\nthree\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "first"]);
        git(&project, &["remote", "add", "origin", "https://gitlab.example/team/app.git"]);
        host.trust.inherit(&project).unwrap();
        host.open_project("main", &project).unwrap();
        let account = Account {
            id: "a".into(),
            server: "https://gitlab.example".into(),
            username: "alice".into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec!["api".into()],
            ca_pem: None,
            oauth_app_id: None,
        };
        host.gitlab.save(account, &Credential::Token { token: "t".into() }).unwrap();
        let suggestion = || ide_gitlab::Suggestion { above: 0, below: 0, lines: vec!["TWO".into()] };
        let head = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&project)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let apply = |sha: &str, path: &str| {
            apply_suggestion(&host, "main", sha.into(), sha.into(), path.into(), 2, suggestion())
        };

        let err = apply(&head, "../outside.rs").await.unwrap_err();
        assert!(err.message.contains("not a path inside"), "{}", err.message);
        let err = apply(&"0".repeat(40), "src/a.rs").await.unwrap_err();
        assert!(err.message.contains("Check out the merge request first"), "{}", err.message);

        let outside = base.join("outside.txt");
        std::fs::write(&outside, "x\ny\nz\n").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, project.join("link.txt")).unwrap();
            git(&project, &["add", "link.txt"]);
            git(&project, &["commit", "-qm", "link"]);
            let linked = String::from_utf8(
                std::process::Command::new("git")
                    .args(["rev-parse", "HEAD"])
                    .current_dir(&project)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_owned();
            let err = apply(&linked, "link.txt").await.unwrap_err();
            assert!(err.message.contains("not a path inside"), "{}", err.message);
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "x\ny\nz\n");
            git(&project, &["reset", "-q", "--hard", &head]);
        }

        std::fs::write(project.join("src/a.rs"), "one\nnew\ntwo\nthree\n").unwrap();
        let err = apply(&head, "src/a.rs").await.unwrap_err();
        assert!(err.message.contains("changed since the review"), "{}", err.message);
        std::fs::write(project.join("src/a.rs"), "one\ntwo\nthree\n").unwrap();
        apply(&head, "src/a.rs").await.unwrap();
        assert_eq!(std::fs::read_to_string(project.join("src/a.rs")).unwrap(), "one\nTWO\nthree\n");

        git(&project, &["checkout", "-q", "--", "src/a.rs"]);
        std::fs::write(project.join("src/a.rs"), "zero\none\ntwo\nthree\n").unwrap();
        git(&project, &["commit", "-qam", "v2"]);
        let v2 = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&project)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let moved = apply_suggestion(&host, "main", v2.clone(), head.clone(), "src/a.rs".into(), 2, suggestion())
            .await
            .unwrap_err();
        assert!(moved.message.contains("changed since the review"), "{}", moved.message);
        let missing =
            apply_suggestion(&host, "main", v2, "1".repeat(40), "src/a.rs".into(), 2, suggestion()).await.unwrap_err();
        assert!(missing.message.contains("not available locally"), "{}", missing.message);
    }
}
