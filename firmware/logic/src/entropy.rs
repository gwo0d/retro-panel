//! The boot-time entropy sources and the plan for sampling them.
//!
//! The firmware reads each hardware [`Source`] once per *round* and offers
//! the raw reading to a [`Collector`]. The collector runs that source's
//! [`HealthMonitor`] and absorbs every healthy sample into the
//! [`EntropyPool`]. A source that fails is dropped for the rest of the boot
//! (its failure latches).
//!
//! # Start-up testing
//!
//! SP 800-90B §4.3 says a source's output must not be relied on until it has
//! passed start-up health testing. Each source's credit is therefore held
//! back until it has delivered one full adaptive-proportion window
//! ([`APT_WINDOW`] samples) without failing, and then committed all at once.
//! A source that fails first loses its held credit; its samples stay mixed
//! in, which can't weaken the pool, but earn nothing. Every source is
//! sampled for at least [`MIN_ROUNDS`] rounds, one complete window, so both
//! health tests have actually run before collection may stop.
//!
//! Sampling stops once the pool holds [`EntropyPool::TARGET_BITS`] of
//! credited entropy *and* at least [`MIN_ROUNDS`] rounds have run, or after
//! [`MAX_ROUNDS`] rounds whatever happened, so a broken board still boots
//! (with a [`Report`] saying it is degraded) instead of hanging.

use retro_engine::entropy::{APT_WINDOW, EntropyPool, HealthFailure, HealthMonitor};

/// Rounds always sampled, even if the pool fills sooner: one complete
/// adaptive-proportion window per source (see the module docs). A round
/// costs roughly 10 to 20 µs (four ADC conversions plus a ROSC byte), so
/// this adds about 10 ms to boot.
pub const MIN_ROUNDS: u32 = APT_WINDOW as u32;

/// Hard cap on rounds. Bounds the boot-time cost to well under 100 ms even
/// if every source has failed.
pub const MAX_ROUNDS: u32 = 4_096;

const _: () = assert!(MIN_ROUNDS >= APT_WINDOW as u32 && MIN_ROUNDS <= MAX_ROUNDS);

/// `SysTick` reload value: the counter's full 24-bit range.
pub const SYST_RELOAD: u32 = 0x00FF_FFFF;

/// Cycles elapsed between two readings of the 24-bit `SysTick`
/// down-counter, correct across one wrap.
pub const fn cycles_between(earlier: u32, later: u32) -> u32 {
    earlier.wrapping_sub(later) & SYST_RELOAD
}

/// One credited hardware noise source.
///
/// Round timing (the cycle count of each sampling round) is deliberately
/// *not* a source. The ADC clock (USB PLL) and the CPU clock (system PLL) are
/// both locked to the same 12 MHz crystal, so the time a conversion takes is
/// close to deterministic; the firmware mixes it in only as uncredited
/// context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Raw 12-bit ADC reading of the floating GP26 input.
    AdcGp26,
    /// Raw 12-bit ADC reading of the floating GP28 input.
    AdcGp28,
    /// Raw 12-bit ADC reading of the floating GP29 input.
    AdcGp29,
    /// Raw 12-bit reading of the on-die temperature sensor.
    TempSensor,
    /// Eight successive ring-oscillator `RANDOMBIT` reads packed into a byte.
    /// The ROSC is free-running and independent of the crystal.
    RingOscillator,
}

impl Source {
    /// Every source, in sampling order. `slot()` must equal the position
    /// here; a compile-time check below enforces it.
    pub const ALL: [Self; 5] = [
        Self::AdcGp26,
        Self::AdcGp28,
        Self::AdcGp29,
        Self::TempSensor,
        Self::RingOscillator,
    ];

    /// Number of sources.
    pub const COUNT: usize = Self::ALL.len();

    /// The min-entropy credited per accepted sample, in millibits.
    ///
    /// These are deliberately conservative: a floating ADC input typically
    /// shows several bits of noise, the temperature sensor's LSB about one,
    /// and the ROSC random bit is close to one bit per *read* (eight per
    /// byte). The health tests are calibrated against these claims, so a
    /// lower claim also means more tolerant tests.
    pub const fn claimed_millibits(self) -> u32 {
        match self {
            Self::AdcGp26 | Self::AdcGp28 | Self::AdcGp29 => 500,
            Self::TempSensor => 250,
            Self::RingOscillator => 1_000,
        }
    }

    /// A short name for logs.
    pub const fn name(self) -> &'static str {
        match self {
            Self::AdcGp26 => "ADC GP26",
            Self::AdcGp28 => "ADC GP28",
            Self::AdcGp29 => "ADC GP29",
            Self::TempSensor => "temperature sensor",
            Self::RingOscillator => "ROSC random bit",
        }
    }

    /// This source's slot in per-source arrays. An exhaustive match, so a
    /// new variant can't compile without a slot.
    const fn slot(self) -> usize {
        match self {
            Self::AdcGp26 => 0,
            Self::AdcGp28 => 1,
            Self::AdcGp29 => 2,
            Self::TempSensor => 3,
            Self::RingOscillator => 4,
        }
    }
}

// `ALL`, `COUNT` and `slot()` agree, so every slot indexes in range and no
// source can reach the pool without its own health monitor.
const _: () = {
    let mut i = 0;
    while i < Source::COUNT {
        assert!(Source::ALL[i].slot() == i);
        i += 1;
    }
};

/// Health monitors plus the pool they feed.
#[derive(Clone, Debug)]
pub struct Collector {
    pool: EntropyPool,
    monitors: [HealthMonitor; Source::COUNT],
    accepted: [u32; Source::COUNT],
    /// Credit held back per source until it completes its start-up window.
    pending_millibits: [u32; Source::COUNT],
    rounds: u32,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector {
    /// An empty pool with a fresh monitor for every source.
    pub fn new() -> Self {
        Self {
            pool: EntropyPool::new(),
            monitors: Source::ALL.map(|s| HealthMonitor::new(s.claimed_millibits())),
            accepted: [0; Source::COUNT],
            pending_millibits: [0; Source::COUNT],
            rounds: 0,
        }
    }

    /// `true` while `source` has not failed its health tests.
    pub fn is_active(&self, source: Source) -> bool {
        self.monitors[source.slot()].failure().is_none()
    }

    /// Offers one raw reading from `source`. A reading that passes the
    /// source's health tests is absorbed; its credit is held until the
    /// source completes its start-up window, then committed.
    ///
    /// # Errors
    ///
    /// Returns the health failure if this or an earlier sample from the
    /// source failed; the sample is then discarded and any held credit for
    /// the source is dropped.
    pub fn offer(&mut self, source: Source, sample: u32) -> Result<(), HealthFailure> {
        let slot = source.slot();
        if let Err(failure) = self.monitors[slot].check(sample) {
            self.pending_millibits[slot] = 0;
            return Err(failure);
        }
        self.pool.absorb_uncredited(sample);
        let accepted = self.accepted[slot].saturating_add(1);
        self.accepted[slot] = accepted;
        let claim = source.claimed_millibits();
        if accepted < u32::from(APT_WINDOW) {
            self.pending_millibits[slot] = self.pending_millibits[slot].saturating_add(claim);
        } else {
            // Start-up window passed: commit what was held, then credit as
            // samples arrive.
            let held = core::mem::take(&mut self.pending_millibits[slot]);
            self.pool.credit(held.saturating_add(claim));
        }
        Ok(())
    }

    /// Mixes in context that carries no entropy credit (board ID, reset
    /// reason, timestamps, round timing). Never weakens the pool.
    pub fn absorb_context(&mut self, word: u32) {
        self.pool.absorb_uncredited(word);
    }

    /// Marks the end of one sampling round.
    pub fn end_round(&mut self) {
        self.rounds = self.rounds.saturating_add(1);
    }

    /// Rounds completed so far.
    pub const fn rounds(&self) -> u32 {
        self.rounds
    }

    /// `true` while another round should be sampled.
    pub fn wants_more(&self) -> bool {
        if self.rounds >= MAX_ROUNDS {
            return false;
        }
        if self.rounds < MIN_ROUNDS {
            return true;
        }
        !self.pool.is_full() && Source::ALL.iter().any(|&s| self.is_active(s))
    }

    /// A summary of the collection so far. Held credit is not counted.
    pub fn report(&self) -> Report {
        Report {
            credited_bits: self.pool.credited_bits(),
            samples: self.pool.samples(),
            rounds: self.rounds,
            full: self.pool.is_full(),
            failures: Source::ALL.map(|s| self.monitors[s.slot()].failure()),
            accepted: self.accepted,
        }
    }

    /// Finalises the pool into a 128-bit seed, with the final report.
    pub fn finish(self) -> ([u32; 4], Report) {
        let report = self.report();
        (self.pool.finish(), report)
    }
}

/// What the entropy collection achieved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// Credited min-entropy, in whole bits.
    pub credited_bits: u32,
    /// Samples absorbed, including uncredited context.
    pub samples: u32,
    /// Sampling rounds run.
    pub rounds: u32,
    /// `true` if the pool reached [`EntropyPool::TARGET_BITS`].
    pub full: bool,
    /// Each source's latched health failure, in [`Source::ALL`] order.
    pub failures: [Option<HealthFailure>; Source::COUNT],
    /// Samples accepted from each source, in [`Source::ALL`] order.
    pub accepted: [u32; Source::COUNT],
}

impl Report {
    /// Every source that failed, with its failure.
    pub fn failed_sources(&self) -> impl Iterator<Item = (Source, HealthFailure)> + '_ {
        Source::ALL
            .iter()
            .zip(&self.failures)
            .filter_map(|(&s, f)| f.map(|f| (s, f)))
    }

    /// `true` if any source failed or the pool did not fill. The seed is
    /// still usable, but the user should know (amber status LED).
    pub fn degraded(&self) -> bool {
        !self.full || self.failures.iter().any(Option::is_some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_engine::rng::Rng;

    /// Runs a full collection where `sample(source, round)` supplies readings.
    fn collect(mut sample: impl FnMut(Source, u32) -> u32) -> ([u32; 4], Report) {
        let mut c = Collector::new();
        c.absorb_context(0xDEAD_BEEF);
        while c.wants_more() {
            for s in Source::ALL {
                if c.is_active(s) {
                    let _ = c.offer(s, sample(s, c.rounds()));
                }
            }
            c.end_round();
        }
        c.finish()
    }

    #[test]
    fn healthy_sources_fill_the_pool_promptly() {
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        let (_, report) = collect(|_, _| rng.below(4096));
        assert!(report.full);
        assert!(!report.degraded());
        assert_eq!(report.failed_sources().count(), 0);
        assert!(report.rounds >= MIN_ROUNDS && report.rounds < MAX_ROUNDS);
        assert!(report.credited_bits >= EntropyPool::TARGET_BITS);
    }

    #[test]
    fn a_stuck_source_is_dropped_but_boot_continues() {
        let mut rng = Rng::from_seed([5, 6, 7, 8]);
        let (_, report) = collect(|s, _| {
            if s == Source::AdcGp28 {
                4095 // shorted to 3V3
            } else {
                rng.below(4096)
            }
        });
        let failed: std::vec::Vec<_> = report.failed_sources().collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, Source::AdcGp28);
        assert!(report.degraded());
        // The other sources still filled the pool.
        assert!(report.full);
    }

    #[test]
    fn all_sources_dead_terminates_at_min_rounds() {
        let (_, report) = collect(|_, _| 0);
        assert!(!report.full);
        assert!(report.degraded());
        assert_eq!(report.failed_sources().count(), Source::COUNT);
        assert_eq!(report.rounds, MIN_ROUNDS);
    }

    #[test]
    fn rounds_are_capped() {
        let mut c = Collector::new();
        let mut n = 0;
        while c.wants_more() {
            // Offer nothing: the pool never fills, sources never fail.
            c.end_round();
            n += 1;
        }
        assert_eq!(n, MAX_ROUNDS);
    }

    #[test]
    fn seed_depends_on_the_samples() {
        let run = |salt: u32| {
            let mut rng = Rng::from_seed([salt, 0, 0, 1]);
            collect(|_, _| rng.below(4096)).0
        };
        assert_ne!(run(1), run(2));
        assert_eq!(run(3), run(3));
    }

    #[test]
    fn a_stuck_source_earns_no_credit() {
        // Healthy sources only: the expected credit after MIN_ROUNDS.
        let mut rng = Rng::from_seed([2, 4, 6, 8]);
        let (_, healthy) = collect(|_, _| rng.below(4096));
        let mut rng = Rng::from_seed([2, 4, 6, 8]);
        let (_, stuck) = collect(|s, _| {
            if s == Source::RingOscillator {
                0x55
            } else {
                rng.below(4096)
            }
        });
        let ring_bits = MIN_ROUNDS * Source::RingOscillator.claimed_millibits() / 1000;
        // Exactly the ROSC's share is missing: none of its pre-failure
        // samples were credited.
        assert_eq!(stuck.credited_bits, healthy.credited_bits - ring_bits);
    }

    #[test]
    fn all_sources_dead_earn_no_credit() {
        let (_, report) = collect(|_, _| 7);
        assert_eq!(report.credited_bits, 0);
    }

    #[test]
    fn credit_is_held_until_the_start_up_window_completes() {
        let mut rng = Rng::from_seed([1, 1, 2, 3]);
        let mut c = Collector::new();
        for _ in 1..APT_WINDOW {
            c.offer(Source::RingOscillator, rng.below(256))
                .expect("healthy");
        }
        assert_eq!(c.report().credited_bits, 0);
        c.offer(Source::RingOscillator, rng.below(256))
            .expect("healthy");
        let expected = u32::from(APT_WINDOW) * Source::RingOscillator.claimed_millibits() / 1000;
        assert_eq!(c.report().credited_bits, expected);
    }

    #[test]
    fn a_heavily_biased_adc_input_fails_during_start_up() {
        // A floating input leaking to the rail: five readings in six are the
        // same code. Runs never reach the repetition cutoff (41 at ½ bit),
        // but 427 of 512 readings exceed the proportion cutoff (410), so the
        // start-up window catches it. Before start-up testing covered a full
        // window this source was credited as healthy.
        let mut rng = Rng::from_seed([9, 8, 7, 6]);
        let (_, report) = collect(|s, round| match s {
            Source::AdcGp26 if round % 6 == 5 => 4094,
            Source::AdcGp26 => 4095,
            _ => rng.below(4096),
        });
        let failed: std::vec::Vec<_> = report.failed_sources().collect();
        assert_eq!(
            failed,
            [(Source::AdcGp26, HealthFailure::AdaptiveProportion)]
        );
    }

    #[test]
    fn cycle_counter_wraps() {
        assert_eq!(cycles_between(100, 40), 60);
        assert_eq!(cycles_between(5, 0x00FF_FFFE), 7);
        assert_eq!(cycles_between(1234, 1234), 0);
    }

    #[test]
    fn claims_are_nonzero() {
        assert!(Source::ALL.iter().all(|s| s.claimed_millibits() > 0));
        for (i, s) in Source::ALL.iter().enumerate() {
            assert_eq!(s.slot(), i);
        }
    }
}
