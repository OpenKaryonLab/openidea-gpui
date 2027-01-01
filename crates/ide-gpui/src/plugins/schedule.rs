use std::time::{Duration, Instant};

const INITIAL_MARKET_REFRESH: Duration = Duration::from_secs(60);

pub(super) struct Schedule {
    supervision: Duration,
    refresh: Duration,
    tick_due: Instant,
    market_due: Instant,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Due {
    pub(super) tick: bool,
    pub(super) market: bool,
}

impl Schedule {
    pub(super) fn new(now: Instant, supervision: Duration, refresh: Duration) -> Self {
        Self { supervision, refresh, tick_due: now + supervision, market_due: now + INITIAL_MARKET_REFRESH }
    }

    pub(super) fn wait(&self, now: Instant, loaded: bool, flush: Duration) -> Duration {
        if loaded {
            flush.min(self.tick_due.saturating_duration_since(now))
        } else {
            self.market_due.saturating_duration_since(now)
        }
    }

    pub(super) fn wake(&mut self, now: Instant, was_loaded: bool, loaded: bool) -> Due {
        // A newly installed plugin keeps the original supervision grace period.
        if !was_loaded {
            self.tick_due = now + self.supervision;
        }
        // With no plugin packages there are no update or revocation notices to deliver.
        // The Marketplace page still reads its listing when opened.
        if !loaded {
            self.tick_due = now + self.supervision;
            self.market_due = now + INITIAL_MARKET_REFRESH;
            return Due::default();
        }
        let due = Due { tick: now >= self.tick_due, market: now >= self.market_due };
        if due.tick {
            self.tick_due = now + self.supervision;
        }
        if due.market {
            self.market_due = now + self.refresh;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLUSH: Duration = Duration::from_millis(250);
    const SUPERVISION: Duration = Duration::from_secs(5);
    const REFRESH: Duration = Duration::from_secs(24 * 60 * 60);

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn empty_plugin_hosts_do_not_refresh_the_marketplace() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, SUPERVISION, REFRESH);
        assert_eq!(schedule.wait(start, false, FLUSH), Duration::from_secs(60));
        for second in [60, 120, 180, 600] {
            let now = at(start, second);
            assert_eq!(schedule.wake(now, false, false), Due::default());
            assert_eq!(schedule.wait(now, false, FLUSH), Duration::from_secs(60));
        }
    }

    #[test]
    fn installed_plugins_keep_the_initial_and_daily_refreshes() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, SUPERVISION, REFRESH);
        assert_eq!(schedule.wait(start, true, FLUSH), FLUSH);
        assert_eq!(schedule.wake(at(start, 5), true, true), Due { tick: true, market: false });
        assert_eq!(schedule.wake(at(start, 60), true, true), Due { tick: true, market: true });
        assert!(!schedule.wake(at(start, 61), true, true).market);
        assert!(!schedule.wake(at(start, 60) + REFRESH - Duration::from_secs(1), true, true).market);
        assert!(schedule.wake(at(start, 60) + REFRESH, true, true).market);
    }

    #[test]
    fn installing_the_first_plugin_keeps_the_next_initial_deadline() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, SUPERVISION, REFRESH);
        assert_eq!(schedule.wake(at(start, 60), false, false), Due::default());
        assert_eq!(schedule.wake(at(start, 80), false, true), Due { tick: false, market: false });
        assert!(!schedule.wake(at(start, 119), true, true).market);
        assert!(schedule.wake(at(start, 120), true, true).market);
    }

    #[test]
    fn removing_all_plugins_does_not_leave_a_daily_wait_after_reinstalling() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, SUPERVISION, REFRESH);
        assert!(schedule.wake(at(start, 60), true, true).market);
        assert_eq!(schedule.wake(at(start, 70), true, false), Due::default());
        assert_eq!(schedule.wait(at(start, 70), false, FLUSH), Duration::from_secs(60));
        assert_eq!(schedule.wake(at(start, 75), false, true), Due { tick: false, market: false });
        assert!(schedule.wake(at(start, 130), true, true).market);
    }

    #[test]
    fn a_plugin_installed_at_the_market_deadline_is_refreshed_immediately() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, SUPERVISION, REFRESH);
        // Installation may wake the loader after it computed its idle timeout.
        assert_eq!(schedule.wait(start, false, FLUSH), Duration::from_secs(60));
        assert_eq!(schedule.wake(at(start, 60), false, true), Due { tick: false, market: true });
        assert_eq!(schedule.wake(at(start, 64), true, true), Due::default());
        assert_eq!(schedule.wake(at(start, 65), true, true), Due { tick: true, market: false });
    }
}
