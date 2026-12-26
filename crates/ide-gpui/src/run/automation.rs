//! An automatic rerun follows a single output tab across process replacements.
use super::*;
use std::time::Duration;

pub(super) struct Schedule {
    delay: Duration,
    generation: Cell<u64>,
    due: Cell<bool>,
    starting: Cell<bool>,
}

impl Schedule {
    fn new(delay: Duration) -> Self {
        Self { delay, generation: Cell::new(0), due: Cell::new(false), starting: Cell::new(false) }
    }

    fn saved(&self) -> u64 {
        self.due.set(false);
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }

    fn elapsed(&self, generation: u64) -> bool {
        if generation != self.generation.get() {
            return false;
        }
        self.due.set(true);
        true
    }

    /// Forgets a due run and the saves whose delay has not passed yet.
    pub(super) fn cancel(&self) {
        self.due.set(false);
        self.generation.set(self.generation.get().wrapping_add(1));
    }

    fn claim(&self, running: bool) -> bool {
        if running || self.starting.get() || !self.due.replace(false) {
            return false;
        }
        self.starting.set(true);
        true
    }
}

fn watches(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let flag = arg.split('=').next().unwrap_or(arg);
        matches!(flag, "--watch" | "--watchAll" | "--watch-files" | "--continuous" | "watch")
            && !arg.ends_with("=false")
    })
}

impl Run {
    pub(crate) fn can_auto_run(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| {
            (t.config.is_test || t.tests.is_some())
                && !crate::testtree::imported(&t.config)
                && !watches(&t.config.args)
                && !t.config.extras.params.values().any(|value| watches(&split_args(value)))
        })
    }

    pub(crate) fn auto_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_auto_run() {
            return;
        }
        let tab = &mut self.tabs[self.active];
        if tab.automatic.take().is_some() {
            cx.notify();
            return;
        }
        let serial = tab.serial;
        let run = cx.weak_entity();
        let prompt = Prompt {
            title: "Rerun Automatically".into(),
            body: crate::locale::message(
                "Rerun {name} after saving. Delay in milliseconds (100–60000)",
                "name",
                &tab.config.name,
            ),
            input: Some("1000".into()),
            choices: vec![
                Choice::new("Enable", move |value, _, cx| {
                    run.update(cx, |r, cx| {
                        let delay =
                            value.and_then(|s| s.trim().parse::<u64>().ok()).filter(|n| (100..=60000).contains(n));
                        let Some(ms) = delay else {
                            return r.tell("Enter a delay from 100 to 60000 milliseconds.".into(), cx);
                        };
                        if let Some(tab) = r.tabs.iter_mut().find(|t| t.serial == serial) {
                            tab.automatic = Some(Rc::new(Schedule::new(Duration::from_millis(ms))));
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// After a save: every automatic rerun but `launched`, those of the configuration the save's launch runs.
    pub(super) fn schedule_tests(&self, launched: &[Rc<Schedule>], cx: &mut Context<Self>) {
        let automatic = self.tabs.iter().filter_map(|tab| tab.automatic.clone());
        for state in automatic.filter(|s| !launched.iter().any(|l| Rc::ptr_eq(l, s))) {
            let generation = state.saved();
            let timer = cx.background_executor().timer(state.delay);
            cx.spawn(async move |this, cx| {
                timer.await;
                if state.elapsed(generation) {
                    this.update(cx, |r, cx| r.auto_run(&state, cx)).ok();
                }
            })
            .detach();
        }
    }

    pub(super) fn scheduled_tab(&self, state: &Rc<Schedule>) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.automatic.as_ref().is_some_and(|s| Rc::ptr_eq(s, state)))
    }

    pub(super) fn auto_run(&mut self, state: &Rc<Schedule>, cx: &mut Context<Self>) {
        let Some(index) = self.scheduled_tab(state) else { return };
        let tab = &self.tabs[index];
        if !state.claim(tab.exit.is_none()) {
            return;
        }
        let config = tab.config.clone();
        let held = state.clone();
        let job = Job {
            automatic: Some(state.clone()),
            cargo_rerun: tab.cargo_rerun.clone(),
            quiet: true,
            started: Some(Box::new(move |run, _, cx| {
                held.starting.set(false);
                if held.due.get() {
                    run.auto_run(&held, cx);
                }
            })),
            ..Job::default()
        };
        self.start_job(config, job, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn rapid_saves_coalesce_and_a_long_test_queues_only_one_more_run() {
        let a = Schedule::new(Duration::from_secs(1));
        let b = Schedule::new(Duration::from_secs(2));
        let saves = [a.saved(), a.saved(), a.saved()];
        assert!(!a.elapsed(saves[0]) && !a.elapsed(saves[1]));
        assert!(a.elapsed(saves[2]));
        assert!(a.claim(false));
        assert!(!b.claim(false));
        assert!(a.elapsed(a.saved()));
        assert!(!a.claim(false));
        a.starting.set(false);
        assert!(!a.claim(true));
        assert!(a.elapsed(a.saved()));
        assert!(a.claim(false));
        a.starting.set(false);
        assert!(!a.claim(false));
    }

    #[test]
    fn runners_that_watch_their_own_files_do_not_get_a_second_loop() {
        for flag in ["--watch", "--watchAll", "--continuous", "--watch=true", "watch"] {
            assert!(watches(&[flag.into()]));
        }
        assert!(!watches(&["--watch=false".into(), "watch_test".into()]));
    }
}
