use gpui_kit::{AsyncApp, Context, Task, WeakEntity};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A trailing-edge timer. Dropping an executor task does not remove a timer
/// already submitted to the platform. Keep one sleeper and extend its deadline.
#[derive(Default)]
pub(crate) struct Debounce {
    deadline: Option<Rc<Cell<Option<Instant>>>>,
    task: Option<Task<()>>,
}

impl Debounce {
    /// Extending a deadline keeps the original callback. Read the current state at delivery.
    pub fn schedule<T: 'static>(
        &mut self,
        delay: Duration,
        cx: &Context<T>,
        deliver: impl FnOnce(WeakEntity<T>, &mut AsyncApp) + 'static,
    ) {
        let next = cx.background_executor().now() + delay;
        if let Some(deadline) = &self.deadline
            && deadline.get().is_some_and(|old| next >= old)
        {
            deadline.set(Some(next));
            return;
        }
        let executor = cx.background_executor().clone();
        let deadline = Rc::new(Cell::new(Some(next)));
        self.deadline = Some(deadline.clone());
        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some(end) = deadline.get() {
                let left = end.saturating_duration_since(executor.now());
                if left.is_zero() {
                    deadline.set(None);
                    deliver(this, cx);
                    return;
                }
                executor.timer(left).await;
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext};

    #[derive(Default)]
    struct Probe {
        timer: Debounce,
        value: usize,
        received: Vec<usize>,
    }

    impl Probe {
        fn bump(&mut self, cx: &mut Context<Self>) {
            self.value += 1;
            self.timer.schedule(Duration::from_millis(300), cx, |this, cx| {
                this.update(cx, |p, _| p.received.push(p.value)).unwrap();
            });
        }
    }

    #[gpui_kit::test]
    fn one_sleeper_delivers_the_latest_change_after_the_full_quiet_period(cx: &mut TestAppContext) {
        let probe = cx.new(|_| Probe::default());
        let tick = |cx: &mut TestAppContext, ms| {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        probe.update(cx, Probe::bump);
        let first = probe.read_with(cx, |p, _| p.timer.deadline.clone().unwrap());
        for _ in 1..80 {
            tick(cx, 50);
            probe.update(cx, Probe::bump);
            probe.read_with(cx, |p, _| assert!(Rc::ptr_eq(&first, p.timer.deadline.as_ref().unwrap())));
        }
        tick(cx, 299);
        probe.read_with(cx, |p, _| assert!(p.received.is_empty()));
        tick(cx, 1);
        probe.read_with(cx, |p, _| assert_eq!(p.received, [80]));
        probe.update(cx, Probe::bump);
        tick(cx, 300);
        probe.read_with(cx, |p, _| assert_eq!(p.received, [80, 81]));
        probe.update(cx, Probe::bump);
        tick(cx, 100);
        probe.update(cx, |p, _| p.timer = Debounce::default());
        tick(cx, 500);
        probe.read_with(cx, |p, _| assert_eq!(p.received, [80, 81]));
    }
}
