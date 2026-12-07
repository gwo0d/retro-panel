//! Deciding whether the system is healthy enough to feed the watchdog.
//!
//! Each core publishes a progress counter that it bumps every time round
//! its main loop. The supervisor samples both counters periodically and
//! only feeds the hardware watchdog if *each* has changed within
//! [`STALL_LIMIT_MS`]. A core that hangs, deadlocks, panics or spends too
//! long in one computation stops its counter, the supervisor stops feeding,
//! and the watchdog resets the whole chip.

/// A counter that has not changed for this long marks its core as stalled.
///
/// The slowest healthy loops are the LED output task (it re-sends the last
/// frame at least every ~100 ms) and the simulation loop (it renders at
/// ~60 Hz), so a second is a wide margin that still catches a hang quickly.
pub const STALL_LIMIT_MS: u64 = 1_000;

/// Tracks when one progress counter last changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Liveness {
    last_value: u32,
    last_change_ms: u64,
}

impl Liveness {
    /// Starts tracking `value` as of `now_ms`. The counter gets a full
    /// [`STALL_LIMIT_MS`] grace period from here.
    pub const fn new(value: u32, now_ms: u64) -> Self {
        Self {
            last_value: value,
            last_change_ms: now_ms,
        }
    }

    /// Records a new sample and reports whether the counter is alive.
    ///
    /// Any change counts as progress (the counters wrap). A clock that
    /// appears to run backwards is treated as no time having passed.
    pub fn observe(&mut self, value: u32, now_ms: u64) -> bool {
        if value != self.last_value {
            self.last_value = value;
            self.last_change_ms = now_ms;
        }
        now_ms.saturating_sub(self.last_change_ms) < STALL_LIMIT_MS
    }
}

/// The supervisor's decision for one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Both cores are making progress: feed the watchdog.
    Healthy,
    /// At least one core has stalled: let the watchdog bite.
    Stalled {
        /// Core 0 (I/O) has stalled.
        io_core: bool,
        /// Core 1 (simulation) has stalled.
        sim_core: bool,
    },
}

impl Verdict {
    /// `true` if the watchdog should be fed.
    pub const fn should_feed(self) -> bool {
        matches!(self, Self::Healthy)
    }
}

/// Watches the progress counters of both cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Supervisor {
    io_core: Liveness,
    sim_core: Liveness,
}

impl Supervisor {
    /// Starts supervising from the given counter values at `now_ms`.
    pub const fn new(io_count: u32, sim_count: u32, now_ms: u64) -> Self {
        Self {
            io_core: Liveness::new(io_count, now_ms),
            sim_core: Liveness::new(sim_count, now_ms),
        }
    }

    /// Samples both counters and decides whether to feed the watchdog.
    pub fn check(&mut self, io_count: u32, sim_count: u32, now_ms: u64) -> Verdict {
        let io_alive = self.io_core.observe(io_count, now_ms);
        let sim_alive = self.sim_core.observe(sim_count, now_ms);
        if io_alive && sim_alive {
            Verdict::Healthy
        } else {
            Verdict::Stalled {
                io_core: !io_alive,
                sim_core: !sim_alive,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progressing_counters_are_healthy() {
        let mut s = Supervisor::new(0, 0, 0);
        for step in 1..100u32 {
            let now = u64::from(step) * 250;
            assert_eq!(s.check(step, step * 3, now), Verdict::Healthy);
        }
    }

    #[test]
    fn grace_period_after_start() {
        let mut s = Supervisor::new(5, 5, 1_000);
        assert!(s.check(5, 5, 1_000 + STALL_LIMIT_MS - 1).should_feed());
        assert!(!s.check(5, 5, 1_000 + STALL_LIMIT_MS).should_feed());
    }

    #[test]
    fn a_stalled_sim_core_is_detected() {
        let mut s = Supervisor::new(0, 0, 0);
        let mut verdict = Verdict::Healthy;
        for step in 1..=20u32 {
            verdict = s.check(step, 7, u64::from(step) * 100);
        }
        assert_eq!(
            verdict,
            Verdict::Stalled {
                io_core: false,
                sim_core: true
            }
        );
    }

    #[test]
    fn a_stalled_io_core_is_detected() {
        let mut s = Supervisor::new(0, 0, 0);
        let v = s.check(0, 1, STALL_LIMIT_MS * 2);
        assert_eq!(
            v,
            Verdict::Stalled {
                io_core: true,
                sim_core: false
            }
        );
    }

    #[test]
    fn wrapping_counter_still_counts_as_progress() {
        let mut l = Liveness::new(u32::MAX, 0);
        assert!(l.observe(0, STALL_LIMIT_MS * 5));
    }

    #[test]
    fn recovers_once_progress_resumes() {
        let mut l = Liveness::new(0, 0);
        assert!(!l.observe(0, STALL_LIMIT_MS));
        assert!(l.observe(1, STALL_LIMIT_MS + 1));
    }

    #[test]
    fn clock_going_backwards_is_not_a_stall() {
        let mut l = Liveness::new(0, 10_000);
        assert!(l.observe(0, 0));
    }
}
