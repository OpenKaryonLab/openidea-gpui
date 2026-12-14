//! The pid announced by simctl belongs to one launch, even if a rerun reuses its tab.
use super::*;
use futures::channel::oneshot;
use ide_core::DebugSessionId;

pub(super) struct Watch {
    pub(super) started: Option<oneshot::Sender<RunId>>,
    pid: Option<oneshot::Sender<u32>>,
    lines: [String; 2],
}

impl Watch {
    pub(super) fn push(&mut self, chunk: &OutputChunk) {
        let (i, text) = match chunk {
            OutputChunk::Stdout { text } => (0, text),
            OutputChunk::Stderr { text } => (1, text),
            _ => return,
        };
        if self.pid.is_none() {
            return;
        }
        let buffer = &mut self.lines[i];
        for part in text.split_inclusive('\n') {
            // A long line of unrelated output cannot be an announcement. Keep an
            // overflow sentinel byte so a subsequent chunk cannot match its tail.
            if buffer.len() <= 512 {
                if part.len() + buffer.len() > 512 {
                    *buffer = " ".repeat(513);
                } else {
                    buffer.push_str(part);
                }
            }
            if part.ends_with('\n') {
                let line = buffer.trim_end_matches(['\r', '\n']);
                if let Some(pid) = announced_pid(line)
                    && let Some(tx) = self.pid.take()
                {
                    tx.send(pid).ok();
                    return;
                }
                buffer.clear();
            }
        }
    }
}

fn announced_pid(line: &str) -> Option<u32> {
    let (bundle, pid) = line.split_once(": ")?;
    if !bundle.contains('.')
        || !bundle.split('.').all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        || !pid.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    pid.parse::<i32>().ok().filter(|p| *p > 0).map(|p| p as u32)
}

pub(crate) struct Launch {
    pub(crate) id: oneshot::Receiver<RunId>,
    pub(crate) pid: oneshot::Receiver<u32>,
}

impl Run {
    pub(crate) fn start_xcode_debug(
        &mut self,
        mut config: RunConfig,
        cx: &mut Context<Self>,
    ) -> Result<Launch, String> {
        self.ios.apply(&mut config);
        if config.extras.params.get(ide_run::xcode::SIMULATOR_PARAM).is_some_and(|id| id.trim() == ide_run::xcode::MAC)
        {
            return Err("Select an iOS simulator to debug this scheme.".into());
        }
        // Debugger has already run these. Keep waitForDebugger off the tab and saved configuration.
        config.extras.before_launch.clear();
        let (started, id) = oneshot::channel();
        let (tx, pid) = oneshot::channel();
        let watch = Watch { started: Some(started), pid: Some(tx), lines: Default::default() };
        self.start_job(config, Job { watch: Some(OutputWatch::Xcode(watch)), ..Job::default() }, cx);
        Ok(Launch { id, pid })
    }

    pub(crate) fn link_xcode(&mut self, id: RunId, session: Option<DebugSessionId>) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id.get() == Some(id) && t.exit.is_none() && !t.stopping) else {
            return false;
        };
        tab.xcode_session = session;
        true
    }

    pub(crate) fn finish_xcode(&mut self, id: RunId, cx: &mut Context<Self>) {
        if self.link_xcode(id, None)
            && let Some(i) = self.tabs.iter().position(|t| t.id.get() == Some(id))
        {
            self.stop(i, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn simctl_pid_is_one_complete_bundle_announcement() {
        assert_eq!(announced_pid("com.example.My-App: 80422"), Some(80422));
        for line in ["Build: 38", "com.foo: 0", "com.foo: -1", "com.foo: 4294967296", "com..foo: 1", "com.foo: 1 more"]
        {
            assert_eq!(announced_pid(line), None);
        }
        let (tx, mut pid) = oneshot::channel();
        let mut watch = Watch { started: None, pid: Some(tx), lines: Default::default() };
        watch.push(&OutputChunk::Stdout { text: "x".repeat(8192) });
        watch.push(&OutputChunk::Stdout { text: "com.foo: 1\ncom.foo: 23".into() });
        watch.push(&OutputChunk::Stderr { text: "noise\n".into() });
        assert_eq!(pid.try_recv().unwrap(), None);
        watch.push(&OutputChunk::Stdout { text: "456\r\ncom.foo: 1\n".into() });
        assert_eq!(pid.try_recv().unwrap(), Some(23456));
    }
}
