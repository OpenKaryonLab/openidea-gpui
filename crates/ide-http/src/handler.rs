//! Response handlers live only as long as the trusted project session.
use crate::{
    CancellationToken, Environments, HttpExchange, HttpResponse, IdeError, IdeResult, RunInput, exec, parse, send,
};
use parking_lot::Mutex;
use serde::Deserialize;
use std::{collections::BTreeMap, ffi::OsString, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Globals = BTreeMap<String, String>;

#[derive(Default)]
pub struct Session {
    values: Mutex<(u64, Globals)>,
    scripts: tokio::sync::Mutex<()>,
}

impl Session {
    pub fn clear(&self) {
        let mut state = self.values.lock();
        state.0 += 1;
        state.1.clear();
    }

    pub async fn run(&self, input: RunInput<'_>, trusted: bool, cancel: &CancellationToken) -> IdeResult<HttpExchange> {
        let mut parsed = parse::parse(input.text);
        let raw = parsed.requests.get(input.index as usize).ok_or_else(|| IdeError::not_found("No such request"))?;
        if raw.handler.is_some() && !trusted {
            return Err(IdeError::invalid("Response handlers require a trusted project"));
        }
        let script = raw.handler.as_deref().map(|s| load(s, input.root, input.file)).transpose()?;
        // Serialize read-modify-write handlers. Clearing the session invalidates outstanding writes.
        let _guard = if script.is_some() {
            Some(tokio::select! {
                () = cancel.cancelled() => return Err(IdeError::cancelled()),
                guard = self.scripts.lock() => guard,
            })
        } else {
            None
        };
        let (epoch, globals) = if trusted { self.values.lock().clone() } else { Default::default() };
        parsed.variables.extend(globals.clone());
        let envs = Environments::load(input.file, input.root)?;
        let request = exec::prepare(raw, &parsed.variables, &envs, input.env, input.file.and_then(Path::parent))?;
        let mut result = send(request, input.file, cancel).await?;
        if script.is_some() || !globals.is_empty() {
            result.handler = Some(vec![])
        }
        if let (Some(script), Some(response)) = (script, result.response.as_ref()) {
            let execution = tokio::select! {
                ()=cancel.cancelled()=>return Err(IdeError::cancelled()),
                result=tokio::time::timeout(Duration::from_secs(4),execute(&script,response,&globals))=>
                    result.unwrap_or(Err("Handler timed out")),
            };
            result.handler = Some(match execution {
                Ok(output) => {
                    if let Some(next) = output.values {
                        let mut state = self.values.lock();
                        if state.0 == epoch {
                            state.1 = next;
                        }
                    }
                    output.lines
                }
                Err(e) => vec![format!("Error · {e}")],
            });
        }
        Ok(result)
    }
}

const LIMIT: usize = 65536;
fn load(handler: &str, root: Option<&Path>, file: Option<&Path>) -> IdeResult<String> {
    let bad = || IdeError::invalid("Response handler must be a regular file inside this project");
    let script = if let Some(text) = handler.trim().strip_prefix("{%") {
        text.strip_suffix("%}").ok_or_else(|| IdeError::invalid("Unclosed response handler"))?.to_owned()
    } else {
        let root = root.ok_or_else(bad)?.canonicalize().map_err(|_| bad())?;
        let path =
            file.and_then(Path::parent).unwrap_or(&root).join(handler.trim()).canonicalize().map_err(|_| bad())?;
        if !path.starts_with(root) || !path.is_file() {
            return Err(bad());
        }
        let mut script = String::new();
        let mut data = std::io::Read::take(std::fs::File::open(path)?, LIMIT as u64 + 1);
        std::io::Read::read_to_string(&mut data, &mut script)?;
        script
    };
    if script.len() > LIMIT {
        return Err(IdeError::invalid("Response handler exceeds 64 KiB"));
    }
    Ok(script)
}

#[derive(Deserialize)]
struct Output {
    lines: Vec<String>,
    values: Option<Globals>,
}

/// What `node` and the shims of version managers (asdf, mise, Volta) need. Nothing else of the IDE's
/// environment reaches a handler.
const NODE_ENV: [&str; 22] = [
    "PATH",
    "HOME",
    "USERPROFILE",
    "SystemRoot",
    "PATHEXT",
    "TMPDIR",
    "TEMP",
    "TMP",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "ASDF_DIR",
    "ASDF_DATA_DIR",
    "ASDF_CONFIG_FILE",
    "ASDF_NODEJS_VERSION",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_NODE_VERSION",
    "VOLTA_HOME",
];

fn node_env(vars: impl Iterator<Item = (OsString, OsString)>) -> impl Iterator<Item = (OsString, OsString)> {
    vars.filter(|(key, _)| key.to_str().is_some_and(|key| NODE_ENV.iter().any(|name| name.eq_ignore_ascii_case(key))))
}

async fn execute(script: &str, response: &HttpResponse, globals: &Globals) -> Result<Output, &'static str> {
    let path = ide_core::process::host_var_os("PATH").unwrap_or_default();
    let node = ide_core::process::find_executable("node", &path)
        .filter(|path| path.is_absolute())
        .ok_or("Install Node.js to run response handlers")?;
    run(&node, ide_core::process::spawnable_host_vars(), script, response, globals).await
}

async fn run(
    node: &Path,
    vars: impl Iterator<Item = (OsString, OsString)>,
    script: &str,
    response: &HttpResponse,
    globals: &Globals,
) -> Result<Output, &'static str> {
    let failed = "Response handler failed or exceeded the resource limit";
    if response.body.as_ref().is_some_and(|s| s.len() > 2 * 1024 * 1024) {
        return Err("Handler response exceeds 2 MiB");
    }
    let input =
        serde_json::to_vec(&serde_json::json!({"script":script,"data":{"response":response,"globals":globals}}))
            .map_err(|_| failed)?;
    let mut command = tokio::process::Command::new(node);
    // No console window on Windows; the environment it adds is cleared next.
    ide_core::process::prepare(command.as_std_mut());
    let mut child = command
        .args(["--max-old-space-size=48", "--disable-proto=throw", "-e", include_str!("handler.js")])
        .env_clear()
        .envs(node_env(vars))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Install Node.js to run response handlers")?;
    child.stdin.take().ok_or(failed)?.write_all(&input).await.map_err(|_| failed)?;
    let mut output = Vec::new();
    child.stdout.take().ok_or(failed)?.take(262145).read_to_end(&mut output).await.map_err(|_| failed)?;
    if output.len() > 262144 || !child.wait().await.map_err(|_| failed)?.success() {
        return Err(failed);
    }
    serde_json::from_slice(&output).map_err(|_| failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_handlers_reject_escapes_and_missing_delimiters() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(tmp.path().join("outside.js"), "secret").unwrap();
        std::fs::write(root.join("ok.js"), "client.log(1)").unwrap();
        assert!(load("../outside.js", Some(&root), None).is_err());
        assert!(load("{% x", Some(&root), None).is_err());
        assert_eq!(load("ok.js", Some(&root), None).unwrap(), "client.log(1)");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_version_manager_shim_gets_its_variables_and_nothing_else() {
        use std::os::unix::fs::PermissionsExt;
        let path = ide_core::process::host_var_os("PATH").unwrap_or_default();
        let Some(real) = ide_core::process::find_executable("node", &path) else { return };
        let tmp = tempfile::tempdir().unwrap();
        let shim = tmp.path().join("node");
        let check = r#"[ -n "$HOME" ] && [ -n "$VOLTA_HOME" ] && [ -z "$API_TOKEN" ] || exit 3"#;
        std::fs::write(&shim, format!("#!/bin/sh\n{check}\nexec '{}' \"$@\"\n", real.display())).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let vars = [("PATH", "/usr/bin:/bin"), ("HOME", "/home/u"), ("VOLTA_HOME", "/v"), ("API_TOKEN", "secret")]
            .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let response = HttpResponse {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: vec![],
            content_type: None,
            redirects: vec![],
            body: None,
            size: 0.,
            truncated: false,
            ttfb_ms: 0.,
            total_ms: 0.,
        };
        let out = run(&shim, vars.into_iter(), "client.log('ran')", &response, &Globals::new()).await.unwrap();
        assert_eq!(out.lines, ["ran"]);
    }

    #[tokio::test]
    async fn session_runs_trusted_handlers_and_never_persists_globals() {
        if std::process::Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let response = tokio::spawn(async move {
            for i in 0..3 {
                let (mut stream, _) = server.accept().await.unwrap();
                let mut req = [0; 2048];
                let n = stream.read(&mut req).await.unwrap();
                if i == 1 {
                    assert!(String::from_utf8_lossy(&req[..n]).contains("/quoted123"))
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{\"id\":\"quoted123\"}").await.unwrap();
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("handler.js"),
            "client.log(client.global.get('sid')); client.global.clear('sid');",
        )
        .unwrap();
        let text = format!(
            "GET http://{address}/\n> {{%\nclient.global.set('sid',response.body.id);\nclient.test('bad',()=>client.assert(false,'oops'));\n%}}\n###\nGET http://{address}/{{{{sid}}}}\n###\nGET http://{address}/clear\n> handler.js"
        );
        let input = |index| RunInput { text: &text, index, root: Some(tmp.path()), file: None, env: None };
        let cancel = CancellationToken::new();
        let session = Session::default();
        assert!(session.run(input(0), false, &cancel).await.is_err());
        let first = session.run(input(0), true, &cancel).await.unwrap();
        assert!(first.handler.as_ref().unwrap()[0].contains("oops"));
        let second = session.run(input(1), true, &cancel).await.unwrap();
        let third = session.run(input(2), true, &cancel).await.unwrap();
        assert_eq!(third.handler.unwrap(), ["quoted123"]);
        response.await.unwrap();
        let history = crate::History::new(tmp.path().join("history"));
        history.add(&first).unwrap();
        history.add(&second).unwrap();
        assert!(history.list().is_empty());
        assert!(Session::default().run(input(1), true, &cancel).await.is_err());
        assert!(session.run(input(1), true, &cancel).await.is_err());
        session.values.lock().1.insert("sid".into(), "ephemeral".into());
        session.clear();
        assert!(session.run(input(1), true, &cancel).await.is_err());
        let timeout = execute("while(true){}", first.response.as_ref().unwrap(), &Globals::new()).await.unwrap();
        assert!(timeout.lines[0].contains("timed out"));
    }
}
