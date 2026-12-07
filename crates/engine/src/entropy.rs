//! Conditioning raw hardware noise into a PRNG seed.
//!
//! The firmware feeds the [`EntropyPool`] noisy samples from independent
//! sources (ADC least-significant bits from unconnected inputs, the on-die
//! temperature sensor, the ring oscillator's random bit). Each
//! source is wrapped in a [`HealthMonitor`] that runs the two continuous
//! health tests from NIST SP 800-90B §4.4, so a stuck or shorted source is
//! detected and its samples are rejected instead of silently trusted.
//!
//! Accepted samples are absorbed into a 128-bit state with the `HalfSipHash`
//! ARX round function. The pool tracks a deliberately conservative estimate
//! of the min-entropy it has absorbed; the caller decides how much is enough.

/// Why a [`HealthMonitor`] rejected a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HealthFailure {
    /// The same value repeated too many times in a row (SP 800-90B §4.4.1).
    RepetitionCount,
    /// One value dominated a window of samples (SP 800-90B §4.4.2).
    AdaptiveProportion,
}

/// Window length for the adaptive proportion test, in samples.
///
/// The test only completes a judgement once per window, so a caller that
/// relies on it (start-up testing, SP 800-90B §4.3) must feed each monitor
/// at least this many samples before trusting the source.
pub const APT_WINDOW: u16 = 512;

/// Continuous health tests for one noise source.
///
/// Built with the source's *claimed* min-entropy per sample: the lower the
/// claim, the more repetition the tests tolerate. A failure latches: once a
/// source has failed, every later sample is rejected too.
#[derive(Clone, Debug)]
pub struct HealthMonitor {
    rct_cutoff: u16,
    apt_cutoff: u16,
    last: Option<u32>,
    run: u16,
    apt_ref: u32,
    apt_count: u16,
    apt_seen: u16,
    failure: Option<HealthFailure>,
}

impl HealthMonitor {
    /// Creates a monitor for a source claiming `millibits` of min-entropy
    /// per sample (1000 = one bit).
    ///
    /// Cutoffs use a false-positive rate of α = 2⁻²⁰, as SP 800-90B
    /// recommends. The repetition cutoff is `1 + ⌈20 / H⌉`; the proportion
    /// cutoff comes from the standard's table (see `apt_cutoff`).
    ///
    /// # Panics
    ///
    /// Panics if `millibits` is zero.
    pub fn new(millibits: u32) -> Self {
        assert!(millibits > 0, "a noise source must claim some entropy");
        let rct_cutoff = (1 + (20_000u32).div_ceil(millibits)).min(u32::from(u16::MAX)) as u16;
        Self {
            rct_cutoff,
            apt_cutoff: apt_cutoff(millibits),
            last: None,
            run: 0,
            apt_ref: 0,
            apt_count: 0,
            apt_seen: 0,
            failure: None,
        }
    }

    /// The latched failure, if the source has ever failed.
    pub const fn failure(&self) -> Option<HealthFailure> {
        self.failure
    }

    /// Runs both tests on `sample`.
    ///
    /// # Errors
    ///
    /// Returns the failure if this or any earlier sample failed.
    pub fn check(&mut self, sample: u32) -> Result<(), HealthFailure> {
        if let Some(f) = self.failure {
            return Err(f);
        }

        // Repetition count test.
        if self.last == Some(sample) {
            self.run += 1;
            if self.run >= self.rct_cutoff {
                return self.fail(HealthFailure::RepetitionCount);
            }
        } else {
            self.last = Some(sample);
            self.run = 1;
        }

        // Adaptive proportion test.
        if self.apt_seen == 0 {
            self.apt_ref = sample;
            self.apt_count = 1;
        } else if sample == self.apt_ref {
            self.apt_count += 1;
            if self.apt_count >= self.apt_cutoff {
                return self.fail(HealthFailure::AdaptiveProportion);
            }
        }
        self.apt_seen += 1;
        if self.apt_seen == APT_WINDOW {
            self.apt_seen = 0;
        }
        Ok(())
    }

    fn fail(&mut self, f: HealthFailure) -> Result<(), HealthFailure> {
        self.failure = Some(f);
        Err(f)
    }
}

/// Adaptive proportion cutoff for a window of [`APT_WINDOW`] samples.
///
/// Values are the α = 2⁻²⁰ cutoffs for a 512-sample window,
/// `1 + CRITBINOM(512, 2^-H, 1 - 2^-20)` (SP 800-90B §4.4.2; the rows for
/// H ≥ ½ match the standard's Table 2). A claim between table rows uses the
/// row below it (the more tolerant cutoff). Claims under ⅛ bit per sample
/// disable the test: their cutoff would exceed the window.
fn apt_cutoff(millibits: u32) -> u16 {
    const TABLE: [(u32, u16); 7] = [
        (8_000, 13),
        (4_000, 62),
        (2_000, 177),
        (1_000, 311),
        (500, 410),
        (250, 468),
        (125, 497),
    ];
    TABLE
        .iter()
        .find(|&&(h, _)| millibits >= h)
        .map_or(APT_WINDOW + 1, |&(_, cutoff)| cutoff)
}

/// Accumulates health-checked samples into a 128-bit seed.
#[derive(Clone, Debug)]
pub struct EntropyPool {
    v: [u32; 4],
    samples: u32,
    credited_millibits: u32,
}

impl Default for EntropyPool {
    fn default() -> Self {
        Self::new()
    }
}

impl EntropyPool {
    /// Bits of credited min-entropy after which the pool is considered full.
    /// Twice the 128-bit output, so the estimate's conservatism has margin.
    pub const TARGET_BITS: u32 = 256;

    /// Creates an empty pool. The initial state is the `HalfSipHash` constant
    /// with a zero key; secrecy comes only from the absorbed samples.
    pub const fn new() -> Self {
        Self {
            v: [0, 0, 0x6c79_6765, 0x7465_6462],
            samples: 0,
            credited_millibits: 0,
        }
    }

    /// Mixes in a sample whose source passed its health check, crediting
    /// `millibits` of min-entropy.
    pub fn absorb(&mut self, sample: u32, millibits: u32) {
        self.v[3] ^= sample;
        self.round();
        self.round();
        self.v[0] ^= sample;
        self.samples = self.samples.wrapping_add(1);
        self.credited_millibits = self.credited_millibits.saturating_add(millibits);
    }

    /// Adds `millibits` of credit for samples already mixed in with
    /// [`absorb_uncredited`](Self::absorb_uncredited).
    ///
    /// This lets a caller hold a source's credit back until the source has
    /// passed its start-up health tests (SP 800-90B §4.3), and drop it if
    /// the source fails first.
    pub const fn credit(&mut self, millibits: u32) {
        self.credited_millibits = self.credited_millibits.saturating_add(millibits);
    }

    /// Mixes in context data that carries **no** entropy credit (a unique
    /// board ID, a boot counter, a timestamp). This can't weaken the pool and
    /// may help if the noise sources turn out weaker than claimed.
    pub fn absorb_uncredited(&mut self, data: u32) {
        self.absorb(data, 0);
    }

    /// Credited min-entropy so far, in whole bits.
    pub const fn credited_bits(&self) -> u32 {
        self.credited_millibits / 1000
    }

    /// Number of samples absorbed.
    pub const fn samples(&self) -> u32 {
        self.samples
    }

    /// Returns `true` once [`TARGET_BITS`](Self::TARGET_BITS) are credited.
    pub const fn is_full(&self) -> bool {
        self.credited_bits() >= Self::TARGET_BITS
    }

    /// Finalises the pool into a 128-bit seed. The finalisation absorbs the
    /// sample count and runs extra rounds between output words, as
    /// `HalfSipHash`'s 64-bit finaliser does.
    pub fn finish(mut self) -> [u32; 4] {
        let count = self.samples;
        self.absorb_uncredited(count);
        let mut out = [0u32; 4];
        self.v[2] ^= 0xEE;
        for (i, word) in out.iter_mut().enumerate() {
            for _ in 0..4 {
                self.round();
            }
            *word = self.v[1] ^ self.v[3];
            self.v[1] ^= 0xDD ^ (i as u32);
        }
        out
    }

    /// One `HalfSipHash` ARX round.
    fn round(&mut self) {
        let v = &mut self.v;
        v[0] = v[0].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(5) ^ v[0];
        v[0] = v[0].rotate_left(16);
        v[2] = v[2].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(8) ^ v[2];
        v[0] = v[0].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(7) ^ v[0];
        v[2] = v[2].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(13) ^ v[2];
        v[2] = v[2].rotate_left(16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn stuck_source_fails_repetition_test() {
        let mut m = HealthMonitor::new(1_000);
        let mut result = Ok(());
        for _ in 0..30 {
            result = result.and(m.check(42));
        }
        assert_eq!(result, Err(HealthFailure::RepetitionCount));
        // Latches.
        assert_eq!(m.check(7), Err(HealthFailure::RepetitionCount));
    }

    #[test]
    fn healthy_source_passes() {
        let mut rng = Rng::from_seed([3, 1, 4, 1]);
        let mut m = HealthMonitor::new(2_000);
        for _ in 0..100_000 {
            // Two-bit samples have exactly 2 bits of entropy.
            assert_eq!(m.check(rng.below(4)), Ok(()));
        }
    }

    #[test]
    fn biased_source_fails_proportion_test() {
        // Claims 4 bits but is really a coin with a 90% bias: the repetition
        // test may or may not trip first, but one of them must.
        let mut rng = Rng::from_seed([2, 7, 1, 8]);
        let mut m = HealthMonitor::new(4_000);
        let failed = (0..10_000).any(|_| {
            let sample = if rng.chance(9, 10) { 0 } else { rng.below(16) };
            m.check(sample).is_err()
        });
        assert!(failed);
    }

    #[test]
    fn apt_cutoff_uses_the_tolerant_row() {
        assert_eq!(apt_cutoff(1_000), 311);
        assert_eq!(apt_cutoff(1_500), 311);
        assert_eq!(apt_cutoff(100_000), 13);
        assert_eq!(apt_cutoff(250), 468);
        assert_eq!(apt_cutoff(400), 468);
        assert_eq!(apt_cutoff(125), 497);
        assert_eq!(apt_cutoff(100), APT_WINDOW + 1);
        assert!(apt_cutoff(125) <= APT_WINDOW);
    }

    #[test]
    fn pool_is_sensitive_to_every_sample() {
        let fill = |tweak: u32| {
            let mut p = EntropyPool::new();
            for i in 0..100 {
                p.absorb(if i == 50 { tweak } else { i }, 3_000);
            }
            p.finish()
        };
        let a = fill(0);
        let b = fill(1);
        let differing = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x ^ y).count_ones())
            .sum::<u32>();
        // A one-bit input change should flip roughly half of 128 output bits.
        assert!((40..=88).contains(&differing), "{differing}");
        assert_eq!(fill(0), a, "pool must be deterministic");
    }

    #[test]
    fn low_claim_biased_source_fails_proportion_test_within_one_window() {
        // Claims ¼ bit, but one code takes 15 of every 16 samples (≈ 0.09
        // bits of min-entropy). Runs never get near the repetition cutoff,
        // so the proportion test must catch it within a single window.
        let mut m = HealthMonitor::new(250);
        let failed = (0..APT_WINDOW).find_map(|i| {
            let sample = if i % 16 == 15 { 701 } else { 700 };
            m.check(sample).err()
        });
        assert_eq!(failed, Some(HealthFailure::AdaptiveProportion));
    }

    #[test]
    fn deferred_credit_adds_up() {
        let mut p = EntropyPool::new();
        for i in 0..10 {
            p.absorb_uncredited(i);
        }
        assert_eq!(p.credited_bits(), 0);
        p.credit(5_000);
        p.credit(u32::MAX);
        assert_eq!(p.credited_bits(), u32::MAX / 1000);
        assert_eq!(p.samples(), 10);
    }

    #[test]
    fn deferred_credit_counts_like_immediate_credit() {
        let mut now = EntropyPool::new();
        let mut later = EntropyPool::new();
        for i in 0..10 {
            now.absorb(i, 2_000);
            later.absorb_uncredited(i);
        }
        later.credit(20_000);
        assert_eq!(now.credited_bits(), later.credited_bits());
        assert_eq!(
            now.finish(),
            later.finish(),
            "credit must not change the mixing"
        );
    }

    #[test]
    fn credit_accounting() {
        let mut p = EntropyPool::new();
        p.absorb_uncredited(123);
        assert_eq!(p.credited_bits(), 0);
        for i in 0..512 {
            p.absorb(i, 500);
        }
        assert_eq!(p.credited_bits(), 256);
        assert!(p.is_full());
    }
}
