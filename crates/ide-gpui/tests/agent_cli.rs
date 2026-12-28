//! Agent Settings › Agents installs, updates and removes a built-in agent's CLI with npm, on its own because the
//! scripted npm has to be on this process's `PATH` before the first lookup.
#![cfg(unix)]

mod common;
#[allow(dead_code)]
#[path = "common/agent.rs"]
mod rig;

use gpui_kit::TestAppContext;
use ide_agent::AgentProvider;
use ide_gpui::agent::agents::{Update, provider_status, uses_managed_cli};
use rig::{AgentRig, agent_rig, click};

/// `npm view` prints the version in `latest`; `npm install` lays that version out under the prefix it is given.
const NPM: &str = r#"#!/bin/sh
set -eu
here=$(dirname "$0")
case "$1" in
  prefix) echo "$here/global";;
  view) cat "$here/latest";;
  install)
    prefix=$4
    package=$prefix/lib/node_modules/@augmentcode/auggie
    mkdir -p "$package" "$prefix/bin"
    printf '{"name":"@augmentcode/auggie","version":%s,"bin":{"auggie":"cli.js"}}' "$(cat "$here/latest")" > "$package/package.json"
    printf '#!/bin/sh\necho 1.0.0\n' > "$package/cli.js"
    chmod +x "$package/cli.js"
    ln -sf ../lib/node_modules/@augmentcode/auggie/cli.js "$prefix/bin/auggie"
    echo "$@" >> "$here/installs";;
esac
"#;

fn auggie(a: &AgentRig) -> AgentProvider {
    a.read(|p, _| p.providers.iter().find(|q| q.id == "auggie").cloned().unwrap())
}

#[gpui_kit::test]
fn a_missing_cli_is_installed_updated_and_removed(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    for (name, script) in [("npm", NPM), ("node", "#!/bin/sh\n")] {
        std::fs::write(bin.path().join(name), script).unwrap();
        common::make_executable(&bin.path().join(name));
    }
    std::fs::write(bin.path().join("latest"), "\"1.0.0\"").unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(bin.path().to_path_buf()).chain(std::env::split_paths(&path));
    // The only test of this binary: nothing else reads the environment yet.
    unsafe { std::env::set_var("PATH", std::env::join_paths(dirs).unwrap()) };

    let mut a = agent_rig(cx, &[], false);
    click(a.cx(), "agent-settings");
    a.wait("the agents page", |p| p.agents.is_some() && p.providers.iter().any(|q| q.id == "auggie"));
    let command = auggie(&a).cli_install_command.expect("auggie is not installed on this computer");
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("auggie");
    rig::refresh(a.cx());

    // Install CLI runs the command the card shows, and the agent can then start.
    click(a.cx(), "agent-agents-cli-install-auggie");
    a.wait("the installed CLI", |p| p.providers.iter().any(|q| q.id == "auggie" && q.installed));
    let installs = || std::fs::read_to_string(bin.path().join("installs")).unwrap_or_default();
    assert_eq!(installs().lines().count(), 1);
    assert!(command.ends_with("'@augmentcode/auggie@latest'") || command.ends_with("@augmentcode/auggie@latest"));
    assert!(uses_managed_cli(&auggie(&a)));
    assert_eq!(provider_status(&auggie(&a)), "Installed by KaryoForge");
    assert!(!rig::shown(a.cx(), "agent-agents-cli-install-auggie"));

    // Executable offers the installs found with their versions; picking one stages its path.
    click(a.cx(), "agent-agents-configure-auggie");
    a.wait("the installs", |p| {
        p.agents.as_ref().and_then(|g| g.details.as_ref()).is_some_and(|d| d.executables.is_some())
    });
    let install = a.read(|p, _| {
        let details = p.agents.as_ref().unwrap().details.as_ref().unwrap();
        details.executables.clone().unwrap().installs.remove(0)
    });
    assert!(install.managed && install.auto && install.path.ends_with("auggie"), "{install:?}");
    assert_eq!(install.version.as_deref(), Some("1.0.0"));
    click(a.cx(), "agent-agents-details-installs");
    a.cx().simulate_keystrokes("down enter");
    let staged =
        a.read(|p, cx| p.agents.as_ref().unwrap().details.as_ref().unwrap().command.read(cx).value().to_string());
    assert_eq!(staged, install.path);
    click(a.cx(), "agent-agents-details-cancel");
    rig::refresh(a.cx());

    // A newer release is offered, then installed over the same copy.
    std::fs::write(bin.path().join("latest"), "\"1.1.0\"").unwrap();
    click(a.cx(), "agent-agents-check-update-auggie");
    a.wait("the update check", |p| {
        matches!(p.agents.as_ref().unwrap().updates.get("auggie"), Some(Update::Done(_) | Update::Failed(_)))
    });
    click(a.cx(), "agent-agents-update-auggie");
    a.wait("the update", |p| {
        matches!(
            p.agents.as_ref().unwrap().updates.get("auggie"),
            Some(Update::Done(ide_agent::AgentCliUpdateResult::Updated { current })) if current == "1.1.0"
        )
    });
    assert_eq!(installs().lines().count(), 2);

    // Removing the copy goes back to PATH, where there is none.
    click(a.cx(), "agent-agents-cli-remove-auggie");
    a.wait("the removal", |p| p.providers.iter().any(|q| q.id == "auggie" && !q.installed));
    assert!(rig::shown(a.cx(), "agent-agents-cli-install-auggie"));
}
