//! Explicit scheduler operations. Opening history never connects or submits anything.
use super::*;
use crate::backend::Backend;
use gpui_kit::component::{
    Disableable as _,
    input::{Input, InputState},
};
use ide_core::{IdeError, IdeResult, remote_settings::SshConfiguration};
use ide_ssh::shell::quote;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    host: String,
    profile: String,
    dir: String,
    tag: String,
    job: u64,
}

fn profile(server: &SshConfiguration) -> String {
    blake3::hash(&serde_json::to_vec(server).unwrap_or_default()).to_hex().to_string()
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

struct Submission {
    directory: String,
    command: String,
    name: String,
    partition: String,
    time: String,
    cores: String,
    memory: String,
}

impl Submission {
    fn build(&self, server: &SshConfiguration) -> IdeResult<(Receipt, String)> {
        let dir = self.directory.trim();
        let name = self.name.trim();
        if !dir.starts_with('/') || dir.contains('%') || dir.chars().any(char::is_control) || dir.len() > 2048 {
            return Err(IdeError::invalid("Enter an absolute remote working directory without %"));
        }
        if !label(name) || name.len() > 32 || (!self.partition.is_empty() && !label(&self.partition)) {
            return Err(IdeError::invalid(
                "Use a short job and partition name with letters, digits, dot, dash or underscore",
            ));
        }
        let cores = self
            .cores
            .parse::<u16>()
            .ok()
            .filter(|n| *n != 0)
            .ok_or_else(|| IdeError::invalid("Enter a positive CPU count"))?;
        if self.time.is_empty()
            || self.time.len() > 20
            || !self.time.bytes().all(|c| c.is_ascii_digit() || matches!(c, b':' | b'-'))
            || (!self.memory.is_empty() && !label(&self.memory))
        {
            return Err(IdeError::invalid("Check the time and memory limits"));
        }
        if self.command.trim().is_empty() || self.command.len() > 8192 || self.command.chars().any(char::is_control) {
            return Err(IdeError::invalid("Enter a single command and its arguments"));
        }
        let words = ide_run::import::split_args(&self.command);
        if words.first().is_none_or(|s| s.is_empty() || s.starts_with('-')) {
            return Err(IdeError::invalid("Missing program"));
        }
        let cmd = words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let tag = format!("{name}-{stamp:x}");
        let mut args = vec![
            "sbatch".into(),
            "--parsable".into(),
            format!("--job-name={tag}"),
            format!("--chdir={}", quote(dir)),
            format!("--time={}", self.time),
            format!("--cpus-per-task={cores}"),
            format!("--output={tag}-%j.out"),
            format!("--error={tag}-%j.err"),
        ];
        if !self.partition.is_empty() {
            args.push(format!("--partition={}", self.partition));
        }
        if !self.memory.is_empty() {
            args.push(format!("--mem={}", self.memory));
        }
        args.push(format!("--wrap={}", quote(&cmd)));
        Ok((
            Receipt { host: server.id.clone(), profile: profile(server), dir: dir.into(), tag, job: 0 },
            args.join(" "),
        ))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Submit,
    Status,
    Cancel,
    Logs,
}

impl Receipt {
    fn check(&self, server: &SshConfiguration) -> IdeResult<()> {
        if self.host != server.id
            || self.profile != profile(server)
            || self.job == 0
            || !label(&self.tag)
            || !self.dir.starts_with('/')
            || self.dir.chars().any(char::is_control)
        {
            return Err(IdeError::invalid("Job receipt or SSH profile changed"));
        }
        Ok(())
    }

    fn request(&self, op: Operation) -> String {
        let id = self.job;
        match op {
            Operation::Status => format!(
                "info=$(squeue --noheader --jobs={id} --format='%i %j %T %M %R') && test -n \"$info\" && printf '%s\\n' \"$info\" || sacct -n -X -j {id} -o JobID,JobName,State,Elapsed"
            ),
            Operation::Cancel => format!(
                "me=$(id -un) && test \"$(squeue -h -j {id} -o '%i|%u|%j')\" = \"{id}|$me|{}\" && scancel --name={} --user=\"$me\" {id}",
                self.tag, self.tag
            ),
            Operation::Logs => {
                let file = quote(&format!("{}/{}-{id}", self.dir, self.tag));
                format!(
                    "for ext in out err; do printf '\\n%s\\n' \"$ext\"; tail -c 2097152 -- {file}.$ext | tail -n 200; done"
                )
            }
            Operation::Submit => unreachable!(),
        }
    }

    fn save(&self, folder: &Path) -> IdeResult<()> {
        use std::io::Write;
        std::fs::create_dir_all(folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&mut temp, self).map_err(|e| IdeError::internal(e.to_string()))?;
        temp.flush()?;
        temp.persist_noclobber(folder.join(format!("{}-{}.json", self.tag, self.job)))
            .map_err(|e| IdeError::internal(e.to_string()))?;
        Ok(())
    }
}

fn history(folder: &Path) -> Vec<Receipt> {
    let Ok(files) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut list = files
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()) && f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect::<Vec<_>>();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.into_iter()
        .take(128)
        .filter_map(|(_, path)| {
            if path.metadata().ok()?.len() > 32768 {
                return None;
            }
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        })
        .collect()
}

struct Panel {
    backend: Backend,
    root: PathBuf,
    folder: PathBuf,
    servers: Vec<SshConfiguration>,
    selected: Option<usize>,
    fields: Vec<(&'static str, Entity<InputState>)>,
    jobs: Vec<Receipt>,
    job: Option<usize>,
    busy: bool,
    output: String,
}
impl Panel {
    fn request(&self, op: Operation, cx: &App) -> IdeResult<(Receipt, String)> {
        if op == Operation::Submit {
            let Some(server) = self.selected.and_then(|i| self.servers.get(i)) else {
                return Err(IdeError::invalid("Select a saved SSH host"));
            };
            let text = |i: usize| self.fields[i].1.read(cx).value().trim().to_owned();
            return Submission {
                directory: text(0),
                command: text(1),
                name: text(2),
                partition: text(3),
                time: text(4),
                cores: text(5),
                memory: text(6),
            }
            .build(server);
        }
        let job = self.job.and_then(|i| self.jobs.get(i)).ok_or_else(|| IdeError::invalid("Select a saved job"))?;
        job.check(&self.backend.host.ssh.config(&job.host)?)?;
        Ok((job.clone(), job.request(op)))
    }

    fn perform(&mut self, op: Operation, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (receipt, command) = match self.request(op, cx) {
            Ok(v) => v,
            Err(e) => {
                self.output = e.message;
                cx.notify();
                return;
            }
        };
        if !matches!(op, Operation::Submit | Operation::Cancel) {
            return self.send(op, receipt, command, cx);
        }
        let Some(ws) = Workspace::of_window(window, cx) else {
            return;
        };
        let answer = cx.weak_entity();
        let host = self.backend.host.ssh.config(&receipt.host).map(|s| s.label()).unwrap_or_default();
        let submit = op == Operation::Submit;
        let action = if submit { "Submit job" } else { "Cancel job" };
        let prompt = Prompt {
            title: action.into(),
            body: format!("{} on {}\n{}\n{}", action, host, receipt.dir, command),
            input: None,
            choices: vec![
                Choice::cancel(),
                Choice::new(action, move |_, _, cx| {
                    answer.update(cx, |this, cx| this.send(op, receipt, command, cx)).ok();
                }),
            ],
        };
        let overlay = ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn send(&mut self, op: Operation, mut receipt: Receipt, command: String, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.output = "Waiting for Slurm…".into();
        let root = self.root.clone();
        let folder = self.folder.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let id = receipt.host.clone();
            let check = || -> IdeResult<()> {
                if host.project_root(&w)? != root || profile(&host.ssh.config(&id)?) != receipt.profile {
                    return Err(IdeError::invalid("Project or SSH configuration changed"));
                }
                Ok(())
            };
            let remote = async {
                check()?;
                let session = host.ssh.session(&id).await?;
                check()?;
                session.exec(&command, None).await?.into_stdout("Slurm")
            };
            let output = tokio::time::timeout(Duration::from_secs(30), remote).await;
            host.ssh.release(&id);
            let output =
                output.map_err(|_| IdeError::unavailable("Timed out. Check the scheduler before retrying."))??;
            if op == Operation::Submit {
                receipt.job =
                    output
                        .trim()
                        .split(';')
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .filter(|n| *n != 0)
                        .ok_or_else(|| IdeError::invalid("No job number returned. Check Slurm before retrying."))?;
                let mut summary = format!("Submitted job {}", receipt.job);
                if let Err(e) = receipt.save(&folder) {
                    summary.push_str(&format!(". Cannot save receipt: {}", e.message));
                }
                Ok((Some(receipt), summary))
            } else if op == Operation::Cancel {
                Ok((None, "Cancellation requested. Refresh to confirm the final state.".into()))
            } else {
                Ok((None, output))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok((job, output)) => {
                        this.output = output;
                        if let Some(job) = job {
                            this.jobs.insert(0, job);
                            this.jobs.truncate(128);
                            this.job = Some(0);
                        }
                    }
                    Err(e) => this.output = e.message,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut hosts = div().flex().flex_wrap().gap_1();
        for (i, s) in self.servers.iter().enumerate() {
            hosts = hosts.child(Button::new(("slurm-host", i)).small().label(s.label()).disabled(self.busy).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.selected = Some(i);
                    cx.notify();
                }),
            ));
        }
        let selected =
            self.selected.map(|i| self.servers[i].label()).unwrap_or_else(|| "Select a host in SSH settings".into());
        let fields = self.fields.iter().map(|(label, input)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(150.)).child(*label))
                .child(div().flex_1().min_w_0().child(Input::new(input).small().disabled(self.busy)))
        });
        let mut actions = div().flex().gap_2();
        for (id, text, op) in [
            ("slurm-submit", "Submit…", Operation::Submit),
            ("slurm-status", "Refresh", Operation::Status),
            ("slurm-log", "Log tails", Operation::Logs),
            ("slurm-cancel", "Cancel job…", Operation::Cancel),
        ] {
            actions = actions.child(
                Button::new(id)
                    .small()
                    .label(text)
                    .disabled(
                        self.busy || if op == Operation::Submit { self.selected.is_none() } else { self.job.is_none() },
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.perform(op, w, cx))),
            );
        }
        let jobs = self.jobs.iter().enumerate().map(|(i, j)| {
            let name = self
                .servers
                .iter()
                .find(|s| s.id == j.host)
                .map(|s| s.label())
                .unwrap_or_else(|| "Missing profile".into());
            div().child(
                Button::new(("slurm-job", i))
                    .small()
                    .label(format!("{}   {}   {}   {}", j.job, name, j.tag, j.dir))
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.job = Some(i);
                        this.output.clear();
                        cx.notify();
                    })),
            )
        });
        let job =
            self.job.map(|i| format!("Selected job {}", self.jobs[i].job)).unwrap_or_else(|| "No job selected".into());
        div()
            .id("slurm-panel")
            .debug_selector(|| "slurm-panel".into())
            .size_full()
            .overflow_y_scroll()
            .bg(p.island)
            .text_color(p.fg)
            .p_3()
            .child(format!("Slurm · {selected}"))
            .child(hosts)
            .children(fields)
            .child(job)
            .child(actions)
            .child(div().id("slurm-output").max_h(px(280.)).overflow_y_scroll().child(self.output.clone()))
            .child("Job history · latest 128 submissions")
            .children(jobs)
    }
}

impl Workspace {
    pub fn slurm_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project().filter(|p| p.trusted).map(|p| p.root.clone()) else {
            return;
        };
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to select a cluster", cx));
        }
        let backend = self.backend.clone();
        let key = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex().to_string();
        let folder = backend.project_store().join("slurm").join(&key);
        let servers = backend.host.ssh.configs();
        self.editors().update(cx, |area, cx| {
            area.open_extra(
                &format!("slurm-{key}"),
                "Slurm Jobs",
                "db-table",
                |cx| {
                    cx.new(|cx| {
                        let fields = [
                            ("Remote directory", ""),
                            ("Command and arguments", ""),
                            ("Name", "study"),
                            ("Partition", ""),
                            ("Time", "00:10:00"),
                            ("CPUs per task", "1"),
                            ("Memory", ""),
                        ]
                        .into_iter()
                        .map(|(label, value)| (label, cx.new(|cx| InputState::new(window, cx).default_value(value))))
                        .collect();
                        let path = folder.clone();
                        cx.spawn(async move |this, cx| {
                            let jobs = cx.background_spawn(async move { history(&path) }).await;
                            this.update(cx, |this: &mut Panel, cx| {
                                this.jobs = jobs;
                                this.busy = false;
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                        Panel {
                            backend,
                            root,
                            folder,
                            servers,
                            selected: None,
                            fields,
                            jobs: vec![],
                            job: None,
                            busy: true,
                            output: String::new(),
                        }
                    })
                    .into()
                },
                cx,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    fn submission() -> Submission {
        Submission {
            directory: "/data/study one".into(),
            command: "program 'two words'".into(),
            name: "test".into(),
            partition: String::new(),
            time: "01:00".into(),
            cores: "1".into(),
            memory: String::new(),
        }
    }
    #[test]
    fn history_pins_the_original_host_and_uses_a_scoped_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = SshConfiguration { host: "fixture".into(), id: "dev".into(), ..Default::default() };
        let (mut job, cmd) = submission().build(&server).unwrap();
        assert!(cmd.starts_with("sbatch --parsable "));
        assert!(cmd.contains("--chdir='/data/study one'"));
        job.job = 17;
        job.save(dir.path()).unwrap();
        assert!(job.save(dir.path()).is_err());
        let saved = history(dir.path()).pop().unwrap();
        saved.check(&server).unwrap();
        let cancel = saved.request(Operation::Cancel);
        assert!(cancel.contains("squeue") && cancel.contains("scancel --name=test-") && cancel.ends_with(" 17"));
        assert!(!saved.request(Operation::Status).contains("sbatch"));
        assert!(saved.request(Operation::Logs).contains("tail -c 2097152"));
        server.host = "other".into();
        assert!(saved.check(&server).is_err());
    }
    #[test]
    fn malformed_job_form_cannot_be_submitted() {
        let mut s = submission();
        s.cores = "0".into();
        assert!(s.build(&SshConfiguration::default()).is_err());
        s.cores = "4".into();
        s.directory = "../tmp".into();
        assert!(s.build(&SshConfiguration::default()).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn scheduler_fixture_checks_ownership_before_cancellation() {
        let mut receipt = submission().build(&SshConfiguration::default()).unwrap().0;
        receipt.job = 42;
        for (user, expected) in [("tester", true), ("other", false)] {
            let fixture = format!(
                "id() {{ echo tester; }}; squeue() {{ echo '42|{user}|{}'; }}; scancel() {{ echo done; }}; {}",
                receipt.tag,
                receipt.request(Operation::Cancel)
            );
            let out = std::process::Command::new("sh").args(["-c", &fixture]).output().unwrap();
            assert_eq!(out.status.success(), expected);
            assert_eq!(out.stdout == b"done\n", expected);
        }
    }
}
