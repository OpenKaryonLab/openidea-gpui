//! A git credential helper scoped to `https://github.com` that answers with one GitHub CLI
//! account's token (`gh auth token --user`), so a clone, fetch or push runs as the account chosen
//! in the IDE whatever helper the user's git config names. The token is read by the helper when
//! git asks for it: it is never on a command line, in a repository's config or in the
//! environment of the processes git starts.

use std::path::Path;

const URL: &str = "https://github.com";

/// Whether `login` can be a GitHub login (and so cannot inject shell or `gh` flags).
pub fn is_github_login(login: &str) -> bool {
    let bytes = login.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 39
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Environment for git that makes `https://github.com` authenticate as `login` through `gh`:
/// `GIT_CONFIG_*` entries (after any the IDE's own environment already has) that reset the
/// helpers configured for that URL and install one asking `gh` for the account's token. Other
/// hosts keep the user's helpers. Empty when `login` is not a GitHub login.
pub fn github_credential_env(gh: &Path, login: &str) -> Vec<(String, String)> {
    if !is_github_login(login) {
        return Vec::new();
    }
    let gh = sh_quote(&gh.to_string_lossy());
    let helper = format!(
        "!f() {{ test \"$1\" = get || exit 0; unset GH_TOKEN GITHUB_TOKEN; \
         t=$({gh} auth token --hostname github.com --user {login}) && test -n \"$t\" || {{ echo quit=1; exit 0; }}; \
         printf 'username=%s\\npassword=%s\\n' {login} \"$t\"; }}; f"
    );
    github_helper_env(helper)
}

/// A pinned login is unavailable. Prevent Git from silently using another
/// account via a global credential helper or askpass.
pub fn github_unavailable_env() -> Vec<(String, String)> {
    github_helper_env("!f() { test \"$1\" = get || exit 0; echo quit=1; }; f".into())
}

fn github_helper_env(helper: String) -> Vec<(String, String)> {
    let first = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    let key = format!("credential.{URL}.helper");
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), (first + 2).to_string())];
    // An empty helper clears the list collected so far: the user's own helper does not answer
    // first (as another account) and is not asked to store this account's token.
    for (i, value) in [(first, String::new()), (first + 1, helper)] {
        env.push((format!("GIT_CONFIG_KEY_{i}"), key.clone()));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), value));
    }
    env
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::{Command, Stdio};

    /// A fake `gh` that knows two accounts, and a global helper that answers as alice.
    fn setup(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let gh = dir.join("fake gh's");
        std::fs::write(
            &gh,
            "#!/bin/sh\n[ -n \"$GH_TOKEN\" ] && { echo \"$GH_TOKEN\"; exit 0; }\n\
             case \"$*\" in\n\
             'auth token --hostname github.com --user bob') echo gho_bob ;;\n\
             'auth token --hostname github.com --user alice') echo gho_alice ;;\n\
             *) exit 1 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = dir.join("gitconfig");
        let stored = dir.join("stored");
        std::fs::write(
            &config,
            format!(
                "[credential]\n\thelper = \"!f() {{ if [ \\\"$1\\\" = get ]; then echo username=alice; echo password=gho_alice; else cat >> '{}'; fi; }}; f\"\n",
                stored.display()
            ),
        )
        .unwrap();
        (gh, config)
    }

    /// `git credential fill` for `host`, as git asks a helper during a clone or push.
    fn fill(dir: &Path, config: &Path, env: &[(String, String)], host: &str) -> String {
        let mut child = Command::new("git")
            .args(["credential", "fill"])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_TOKEN", "gho_ambient")
            .env_remove("GIT_CONFIG_COUNT")
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(format!("protocol=https\nhost={host}\n\n").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn github_asks_gh_for_the_chosen_account_and_other_hosts_keep_their_helper() {
        let dir = tempfile::tempdir().unwrap();
        let (gh, config) = setup(dir.path());
        let env = github_credential_env(&gh, "bob");

        let github = fill(dir.path(), &config, &env, "github.com");
        assert!(github.contains("username=bob\n"), "{github}");
        assert!(github.contains("password=gho_bob\n"), "{github}");

        let other = fill(dir.path(), &config, &env, "gitlab.example.com");
        assert!(other.contains("password=gho_alice\n"), "{other}");

        let without = fill(dir.path(), &config, &[], "github.com");
        assert!(without.contains("password=gho_alice\n"), "{without}");
        assert!(env.iter().all(|(_, v)| !v.contains("gho_")), "the token is not in the environment: {env:?}");
    }

    #[test]
    fn an_unavailable_login_refuses_fallback_only_on_github() {
        let dir = tempfile::tempdir().unwrap();
        let (gh, config) = setup(dir.path());
        for env in [github_credential_env(&gh, "missing"), github_unavailable_env()] {
            // Even if a UI helper could supply a different account, stop here.
            let mut env = env;
            let askpass = dir.path().join("askpass");
            std::fs::write(&askpass, "#!/bin/sh\necho other\n").unwrap();
            std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o755)).unwrap();
            env.push(("GIT_ASKPASS".into(), askpass.to_string_lossy().into_owned()));
            assert!(fill(dir.path(), &config, &env, "github.com").is_empty());
            assert!(fill(dir.path(), &config, &env, "gitlab.example.com").contains("password=gho_alice"));
        }
    }

    #[test]
    fn git_commands_of_a_project_authenticate_as_its_chosen_account() {
        let dir = tempfile::tempdir().unwrap();
        let (gh, config) = setup(dir.path());
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        crate::init(&root).unwrap();
        // The repository's own helper answers as alice, like a global one would.
        let helper = std::fs::read_to_string(&config).unwrap();
        let local = root.join(".git/config");
        let mut text = std::fs::read_to_string(&local).unwrap();
        text.push_str(&helper);
        std::fs::write(&local, text).unwrap();
        let ask = b"protocol=https\nhost=github.com\n\n";

        let git = github_credential_env(&gh, "bob").into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        ide_core::project_env::set_github_account(&root, Some("gho_bob".into()), git);
        let after = crate::cli::run(&root, &["credential", "fill"], Some(ask));
        ide_core::project_env::remove_all(&root);
        let after = String::from_utf8_lossy(&after.unwrap().stdout).into_owned();
        assert!(after.contains("username=bob\npassword=gho_bob\n"), "{after}");
    }

    #[test]
    fn a_login_that_is_not_a_github_login_adds_nothing() {
        for login in ["", "--hostname", "bob; rm -rf /", "$(id)", "bob'"] {
            assert!(github_credential_env(Path::new("/usr/bin/gh"), login).is_empty(), "{login}");
        }
    }
}
