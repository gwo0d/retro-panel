//! Frame pacing for the simulation core.
//!
//! Core 1 renders at a fixed cadence for animation, and sleeps between
//! frames until whichever comes first: the next frame slot, the
//! simulation's next deadline, or a cap that keeps its heartbeat alive.

/// Schedules frames at a fixed interval without bursts.
///
/// Slots follow on from the previous slot, so the cadence doesn't drift
/// with loop overhead, but never fall into the past: after a stall the
/// missed frames are dropped, not rendered in a burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePacer {
    next_ms: u64,
    interval_ms: u64,
}

impl FramePacer {
    /// A pacer whose first frame is due at `now_ms`.
    ///
    /// # Panics
    ///
    /// Panics if `interval_ms` is zero.
    pub const fn new(now_ms: u64, interval_ms: u64) -> Self {
        assert!(interval_ms > 0, "frame interval must be positive");
        Self {
            next_ms: now_ms,
            interval_ms,
        }
    }

    /// Returns `true` if a frame is due at `now_ms`, and if so schedules the
    /// next one.
    pub fn due(&mut self, now_ms: u64) -> bool {
        if now_ms < self.next_ms {
            return false;
        }
        self.next_ms = self
            .next_ms
            .saturating_add(self.interval_ms)
            .max(now_ms.saturating_add(1));
        true
    }

    /// When the next frame is due.
    pub const fn next_ms(&self) -> u64 {
        self.next_ms
    }

    /// When to wake next: the earliest of the next frame, `deadline_ms`
    /// (the simulation's own next event) and `now_ms + max_sleep_ms`.
    pub fn wake_ms(&self, now_ms: u64, deadline_ms: u64, max_sleep_ms: u64) -> u64 {
        deadline_ms
            .min(self.next_ms)
            .min(now_ms.saturating_add(max_sleep_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_ticks_give_one_frame_per_slot() {
        let mut p = FramePacer::new(0, 16);
        let frames = (0..160).filter(|&t| p.due(t)).count();
        assert_eq!(frames, 10);
    }

    #[test]
    fn a_stall_drops_frames_instead_of_bursting() {
        let mut p = FramePacer::new(0, 16);
        assert!(p.due(0));
        assert!(p.due(1_000), "one frame after the stall");
        assert!(p.next_ms() > 1_000);
        assert!(!p.due(1_000), "no burst");
    }

    #[test]
    fn next_slot_is_never_in_the_past() {
        let mut p = FramePacer::new(0, 16);
        for now in [0, 5, 40, 41, 1_000, 1_016, 9_999] {
            p.due(now);
            assert!(p.next_ms() > now || !p.due(now));
        }
    }

    #[test]
    fn saturates_near_the_end_of_time() {
        let mut p = FramePacer::new(u64::MAX - 3, 16);
        assert!(p.due(u64::MAX - 1));
        assert_eq!(p.next_ms(), u64::MAX);
        assert_eq!(p.wake_ms(u64::MAX - 1, u64::MAX, 100), u64::MAX);
    }

    #[test]
    fn wake_is_capped() {
        let p = FramePacer::new(1_000, 16);
        assert_eq!(p.wake_ms(0, u64::MAX, 100), 100);
        assert_eq!(p.wake_ms(990, 995, 100), 995);
        assert_eq!(p.wake_ms(990, 2_000, 100), 1_000);
    }
}
