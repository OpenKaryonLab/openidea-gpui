//! Accounts: a server, a user and how they signed in. The list holds no secret; the token of
//! each account is a [`Credential`] the host keeps in the credential store under the account id.

use crate::remote::{GitLabRemote, parse_remote};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthMethod {
    /// A personal (or project / group) access token.
    Token,
    OAuth,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// Stable id, the key of the credential.
    pub id: String,
    /// Base URL ([`crate::normalize_server`]).
    pub server: String,
    pub username: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub auth: AuthMethod,
    /// Scopes of the token as the server reported them when the account was added.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Explicit trust roots approved for this account, copied at sign-in.
    /// Old `insecure` fields are ignored so legacy accounts use normal verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
    /// OAuth application id the token was issued for (needed to refresh it).
    #[serde(default)]
    pub oauth_app_id: Option<String>,
}

impl Account {
    /// `user@gitlab.example.com` for lists and menus.
    pub fn label(&self) -> String {
        format!("{}@{}", self.username, host_of(&self.server))
    }

    pub fn host(&self) -> String {
        host_of(&self.server)
    }
}

pub(crate) fn host_of(server: &str) -> String {
    url::Url::parse(server).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default()
}

/// The secret part of an account, stored as JSON in the credential store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Credential {
    Token {
        token: String,
    },
    OAuth {
        access_token: String,
        refresh_token: Option<String>,
        /// Unix seconds; none: does not expire.
        expires_at: Option<i64>,
    },
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token { .. } => f.write_str("Token(…)"),
            Self::OAuth { expires_at, .. } => write!(f, "OAuth(…, expires_at: {expires_at:?})"),
        }
    }
}

impl Credential {
    /// An OAuth token that expires within a minute of `now` and can be refreshed.
    pub fn needs_refresh(&self, now: i64) -> bool {
        matches!(self, Self::OAuth { refresh_token: Some(_), expires_at: Some(at), .. } if *at <= now + 60)
    }
}

/// `gitlab-accounts.json`: the accounts, the default one, and per-project choices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountList {
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// Used when several accounts match a remote's server.
    #[serde(default)]
    pub default_account: Option<String>,
}

impl AccountList {
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }
}

/// The account for a project with `remotes` (`(name, url)`, `origin` preferred): the
/// project's own choice (`project_account`, if it still exists and its server serves a
/// remote), else an account whose server serves a remote (the earlier remote first, the default account breaking ties).
pub fn pick_account<'a>(
    list: &'a AccountList,
    remotes: &[(String, String)],
    project_account: Option<&str>,
) -> Option<(&'a Account, GitLabRemote)> {
    let mut ordered: Vec<&(String, String)> = remotes.iter().collect();
    ordered.sort_by_key(|(name, _)| name != "origin");
    let parsed: Vec<GitLabRemote> = ordered.iter().filter_map(|(_, url)| parse_remote(url)).collect();
    let serves = |account: &Account| -> Option<GitLabRemote> {
        parsed.iter().find_map(|remote| remote.relative_to(&account.server))
    };
    if let Some(chosen) = project_account.and_then(|id| list.get(id))
        && let Some(remote) = serves(chosen)
    {
        return Some((chosen, remote));
    }
    let mut candidates: Vec<&Account> = list.accounts.iter().collect();
    candidates.sort_by_key(|a| list.default_account.as_deref() != Some(a.id.as_str()));
    parsed.iter().find_map(|remote| candidates.iter().find_map(|a| remote.relative_to(&a.server).map(|r| (*a, r))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, server: &str) -> Account {
        Account {
            id: id.into(),
            server: server.into(),
            username: id.into(),
            name: String::new(),
            avatar_url: None,
            auth: AuthMethod::Token,
            scopes: vec![],
            ca_pem: None,
            oauth_app_id: None,
        }
    }

    #[test]
    fn legacy_accounts_resume_verifying_the_server() {
        let a: Account = serde_json::from_value(serde_json::json!({
            "id": "a", "server": "https://git.example", "username": "u", "auth": "token", "insecure": true
        }))
        .unwrap();
        assert!(a.ca_pem.is_none());
        assert!(serde_json::to_value(a).unwrap().get("insecure").is_none());
    }

    fn remotes(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(n, u)| (n.to_string(), u.to_string())).collect()
    }

    #[test]
    fn a_self_hosted_origin_picks_the_account_of_its_server() {
        let list = AccountList {
            accounts: vec![account("com", "https://gitlab.com"), account("corp", "https://git.corp.example/gitlab")],
            default_account: Some("com".into()),
        };
        let (a, remote) =
            pick_account(&list, &remotes(&[("origin", "git@git.corp.example:team/app.git")]), None).unwrap();
        assert_eq!(a.id, "corp");
        assert_eq!(remote.path, "team/app");
        let (a, remote) =
            pick_account(&list, &remotes(&[("origin", "https://git.corp.example/gitlab/team/sub/app.git")]), None)
                .unwrap();
        assert_eq!((a.id.as_str(), remote.path.as_str()), ("corp", "team/sub/app"));
        assert!(pick_account(&list, &remotes(&[("origin", "git@github.com:me/x.git")]), None).is_none());
    }

    #[test]
    fn origin_wins_then_the_default_then_the_project_choice_overrides() {
        let list = AccountList {
            accounts: vec![account("a", "https://gitlab.com"), account("b", "https://gitlab.com")],
            default_account: Some("b".into()),
        };
        let rs = remotes(&[("upstream", "https://gitlab.com/up/x.git"), ("origin", "git@gitlab.com:me/x.git")]);
        let (a, remote) = pick_account(&list, &rs, None).unwrap();
        assert_eq!((a.id.as_str(), remote.path.as_str()), ("b", "me/x"));
        assert_eq!(pick_account(&list, &rs, Some("a")).unwrap().0.id, "a");
        assert_eq!(pick_account(&list, &rs, Some("gone")).unwrap().0.id, "b");
    }

    #[test]
    fn the_remote_order_beats_the_default_account() {
        let list = AccountList {
            accounts: vec![account("com", "https://gitlab.com"), account("corp", "https://git.corp.example")],
            default_account: Some("com".into()),
        };
        let rs = remotes(&[("origin", "git@git.corp.example:team/x.git"), ("mirror", "git@gitlab.com:me/x.git")]);
        assert_eq!(pick_account(&list, &rs, None).unwrap().0.id, "corp");
    }

    #[test]
    fn credentials_hide_their_secret_and_know_when_to_refresh() {
        let c = Credential::OAuth {
            access_token: "secret".into(),
            refresh_token: Some("r".into()),
            expires_at: Some(1000),
        };
        assert!(!format!("{c:?}").contains("secret"));
        assert!(c.needs_refresh(950));
        assert!(!c.needs_refresh(900));
        assert!(!Credential::Token { token: "t".into() }.needs_refresh(i64::MAX - 100));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Credential>(&json).unwrap(), c);
    }
}
