//! The game PRNG: xoshiro128++.
//!
//! xoshiro128++ (Blackman & Vigna) uses only 32-bit add, xor, shift and
//! rotate, which suits the Cortex-M0+ (no 64-bit multiplier, no barrel
//! shifter penalties). It passes `BigCrush` and has a period of 2^128 − 1,
//! far beyond anything a light display will consume.
//!
//! It is **not** cryptographic and must not be used for secrets. Here it
//! drives piece sequences, food placement and AI tie-breaks; the quality of
//! the *seed* comes from [`crate::entropy`].

/// A seeded xoshiro128++ generator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng {
    s: [u32; 4],
}

impl Rng {
    /// Creates a generator from a 128-bit seed.
    ///
    /// The seed is expanded through `SplitMix32` so that similar or low-entropy
    /// seeds still give well-mixed, non-zero states (the all-zero state is
    /// the one fixed point xoshiro must never enter).
    pub fn from_seed(seed: [u32; 4]) -> Self {
        let mut mix =
            seed[0] ^ seed[1].rotate_left(8) ^ seed[2].rotate_left(16) ^ seed[3].rotate_left(24);
        let mut s = [0u32; 4];
        for (i, word) in s.iter_mut().enumerate() {
            *word = seed[i] ^ splitmix32(&mut mix);
        }
        if s == [0; 4] {
            s[0] = 0x9E37_79B9;
        }
        Self { s }
    }

    /// Creates a generator directly from a raw state, skipping seed
    /// expansion. Only for reproducing published test vectors.
    #[cfg(test)]
    const fn from_state(s: [u32; 4]) -> Self {
        Self { s }
    }

    /// Returns the next 32 random bits.
    pub fn next_u32(&mut self) -> u32 {
        let s = &mut self.s;
        let result = s[0].wrapping_add(s[3]).rotate_left(7).wrapping_add(s[0]);
        let t = s[1] << 9;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(11);
        result
    }

    /// Returns a uniformly distributed value in `0..bound`, without modulo
    /// bias (Lemire's multiply-and-reject method).
    ///
    /// # Panics
    ///
    /// Panics if `bound == 0`.
    pub fn below(&mut self, bound: u32) -> u32 {
        assert!(bound > 0, "Rng::below called with an empty range");
        let mut m = u64::from(self.next_u32()) * u64::from(bound);
        if (m as u32) < bound {
            let threshold = bound.wrapping_neg() % bound;
            while (m as u32) < threshold {
                m = u64::from(self.next_u32()) * u64::from(bound);
            }
        }
        (m >> 32) as u32
    }

    /// Returns a uniformly distributed index in `0..len`.
    ///
    /// # Panics
    ///
    /// Panics if `len == 0` or `len > u32::MAX`.
    pub fn index(&mut self, len: usize) -> usize {
        let bound = u32::try_from(len).expect("Rng::index range exceeds u32");
        self.below(bound) as usize
    }

    /// Returns a uniformly distributed value in `lo..hi`.
    ///
    /// # Panics
    ///
    /// Panics if `lo >= hi`.
    pub fn range(&mut self, lo: i32, hi: i32) -> i32 {
        assert!(lo < hi, "Rng::range called with an empty range");
        let span = hi.abs_diff(lo);
        lo.wrapping_add(self.below(span) as i32)
    }

    /// Returns a uniformly distributed value in `lo..=hi`.
    ///
    /// Works for any [`UniformInt`] (`u8`, `u16`, `u32`, `i8`, `i16`,
    /// `i32`), so tuning ranges can be written as inclusive `(lo, hi)`
    /// constants in their natural type. The full range of the type is
    /// allowed.
    ///
    /// # Panics
    ///
    /// Panics if `lo > hi`.
    pub fn range_inclusive<T: UniformInt>(&mut self, lo: T, hi: T) -> T {
        assert!(lo <= hi, "Rng::range_inclusive called with lo > hi");
        let span = T::span(lo, hi);
        let offset = match span.checked_add(1) {
            Some(count) => self.below(count),
            None => self.next_u32(),
        };
        T::offset(lo, offset)
    }

    /// Returns `true` with probability `numerator / denominator`.
    ///
    /// # Panics
    ///
    /// Panics if `denominator == 0`.
    pub fn chance(&mut self, numerator: u32, denominator: u32) -> bool {
        self.below(denominator) < numerator
    }

    /// Picks a uniformly random element, or `None` for an empty slice.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        (!items.is_empty()).then(|| &items[self.index(items.len())])
    }

    /// Shuffles `items` uniformly in place (Fisher–Yates).
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.index(i + 1);
            items.swap(i, j);
        }
    }

    /// Derives an independent generator, e.g. one per game, so that one
    /// consumer's draw count can't perturb another's sequence.
    #[must_use]
    pub fn fork(&mut self) -> Self {
        Self::from_seed([
            self.next_u32(),
            self.next_u32(),
            self.next_u32(),
            self.next_u32(),
        ])
    }
}

/// Integer types [`Rng::range_inclusive`] can draw: those no wider than
/// 32 bits, so every span fits the generator's 32-bit output.
///
/// This trait is sealed; it cannot be implemented outside this crate.
pub trait UniformInt: Copy + Ord + sealed::Sealed {
    /// `hi - lo` as an unsigned distance. Requires `lo <= hi`.
    #[doc(hidden)]
    fn span(lo: Self, hi: Self) -> u32;
    /// `lo + by`, where `by <= span(lo, hi)` for some valid `hi`.
    #[doc(hidden)]
    fn offset(lo: Self, by: u32) -> Self;
}

mod sealed {
    pub trait Sealed {}
}

macro_rules! uniform_int {
    ($($t:ty),*) => {$(
        impl sealed::Sealed for $t {}
        impl UniformInt for $t {
            #[inline]
            fn span(lo: Self, hi: Self) -> u32 {
                u32::from(hi.abs_diff(lo))
            }
            #[inline]
            fn offset(lo: Self, by: u32) -> Self {
                // `by` fits the type's unsigned width, and two's-complement
                // wrapping addition of the truncated value is exact.
                lo.wrapping_add(by as Self)
            }
        }
    )*};
}
uniform_int!(u8, u16, u32, i8, i16, i32);

/// One step of `SplitMix32` (the 32-bit variant with the murmur3 finaliser).
const fn splitmix32(state: &mut u32) -> u32 {
    *state = state.wrapping_add(0x9E37_79B9);
    let mut z = *state;
    z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
    z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
    z ^ (z >> 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reference_vector() {
        // Reference outputs of xoshiro128++ from state {1, 2, 3, 4}, computed
        // with the authors' C implementation.
        let mut rng = Rng::from_state([1, 2, 3, 4]);
        let expected = [
            641,
            1_573_767,
            3_222_811_527,
            3_517_856_514,
            836_907_274,
            4_247_214_768,
        ];
        for e in expected {
            assert_eq!(rng.next_u32(), e);
        }
    }

    #[test]
    fn zero_seed_is_safe() {
        let mut rng = Rng::from_seed([0; 4]);
        assert_ne!(rng.s, [0; 4]);
        assert_ne!(rng.next_u32(), rng.next_u32());
    }

    #[test]
    fn below_stays_in_range_and_covers_it() {
        let mut rng = Rng::from_seed([7, 7, 7, 7]);
        let mut hits = [0u32; 7];
        for _ in 0..70_000 {
            hits[rng.below(7) as usize] += 1;
        }
        // Each bucket expects 10 000; 5 sigma is ~±420.
        assert!(
            hits.iter().all(|&h| (9_500..10_500).contains(&h)),
            "{hits:?}"
        );
    }

    #[test]
    fn range_handles_negative_bounds() {
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        for _ in 0..1000 {
            let v = rng.range(-3, 2);
            assert!((-3..2).contains(&v));
        }
    }

    #[test]
    fn range_inclusive_hits_both_bounds() {
        let mut rng = Rng::from_seed([3, 1, 4, 1]);
        let mut seen = [false; 5];
        for _ in 0..1_000 {
            let v = rng.range_inclusive(-2_i32, 2);
            assert!((-2..=2).contains(&v));
            seen[(v + 2) as usize] = true;
        }
        assert_eq!(seen, [true; 5]);
        let mut seen = [false; 3];
        for _ in 0..1_000 {
            let v = rng.range_inclusive(253_u8, 255);
            seen[usize::from(v - 253)] = true;
        }
        assert_eq!(seen, [true; 3]);
    }

    #[test]
    fn range_inclusive_single_value() {
        let mut rng = Rng::from_seed([2, 7, 1, 8]);
        let before = rng.clone();
        assert_eq!(rng.range_inclusive(42_u32, 42), 42);
        assert_eq!(rng.range_inclusive(i32::MIN, i32::MIN), i32::MIN);
        // A single-value range still consumes randomness consistently.
        assert_ne!(rng, before);
    }

    #[test]
    fn range_inclusive_full_range_does_not_overflow() {
        let mut rng = Rng::from_seed([5, 5, 5, 5]);
        let mut reference = rng.clone();
        for _ in 0..100 {
            assert_eq!(rng.range_inclusive(0, u32::MAX), reference.next_u32());
        }
        let (mut negative, mut positive) = (false, false);
        let mut extremes = [false; 2];
        for _ in 0..10_000 {
            let v = rng.range_inclusive(i32::MIN, i32::MAX);
            negative |= v < 0;
            positive |= v > 0;
            let small = rng.range_inclusive(i8::MIN, i8::MAX);
            extremes[0] |= small == i8::MIN;
            extremes[1] |= small == i8::MAX;
        }
        assert!(negative && positive);
        assert_eq!(extremes, [true; 2]);
    }

    #[test]
    #[should_panic(expected = "lo > hi")]
    fn range_inclusive_rejects_inverted_bounds() {
        Rng::from_seed([1, 2, 3, 4]).range_inclusive(3_u32, 2);
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut rng = Rng::from_seed([9, 8, 7, 6]);
        let mut items = [0, 1, 2, 3, 4, 5, 6];
        rng.shuffle(&mut items);
        let mut sorted = items;
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn forks_diverge() {
        let mut parent = Rng::from_seed([1, 1, 1, 1]);
        let mut a = parent.fork();
        let mut b = parent.fork();
        assert_ne!(a.next_u32(), b.next_u32());
    }
}
