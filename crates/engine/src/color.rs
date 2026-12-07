//! The RGBW pixel type and colour arithmetic.
//!
//! Colours here are *design* values: what a game wants a pixel to look like
//! at full brightness. Gamma correction, global brightness and the current
//! limit are applied later by [`crate::output`], so games never need to
//! think about power.

/// One RGBW pixel. Each channel is an 8-bit intensity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgbw {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Dedicated white LED channel.
    pub w: u8,
}

impl Rgbw {
    /// All channels off.
    pub const BLACK: Self = Self::new(0, 0, 0, 0);

    /// Creates a colour from all four channels.
    pub const fn new(r: u8, g: u8, b: u8, w: u8) -> Self {
        Self { r, g, b, w }
    }

    /// Creates a colour using only the RGB LED.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::new(r, g, b, 0)
    }

    /// Creates a colour using only the white LED.
    pub const fn white(w: u8) -> Self {
        Self::new(0, 0, 0, w)
    }

    /// Returns `true` if every channel is zero.
    pub const fn is_black(self) -> bool {
        self.r == 0 && self.g == 0 && self.b == 0 && self.w == 0
    }

    /// Scales every channel by `factor / 255`, rounding to nearest.
    #[must_use]
    pub const fn scale(self, factor: u8) -> Self {
        Self::new(
            scale_channel(self.r, factor),
            scale_channel(self.g, factor),
            scale_channel(self.b, factor),
            scale_channel(self.w, factor),
        )
    }

    /// Linearly interpolates from `self` (at `t == 0`) to `other`
    /// (at `t == 255`).
    #[must_use]
    pub const fn lerp(self, other: Self, t: u8) -> Self {
        Self::new(
            lerp_channel(self.r, other.r, t),
            lerp_channel(self.g, other.g, t),
            lerp_channel(self.b, other.b, t),
            lerp_channel(self.w, other.w, t),
        )
    }

    /// Adds two colours channel by channel, saturating at 255.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self::new(
            self.r.saturating_add(other.r),
            self.g.saturating_add(other.g),
            self.b.saturating_add(other.b),
            self.w.saturating_add(other.w),
        )
    }

    /// A fully saturated colour on the RGB hue wheel. `hue` runs through
    /// red → green → blue → red as it goes 0 → 255.
    pub const fn hue(hue: u8) -> Self {
        // Three 85-step segments; within each, one channel ramps up while the
        // previous ramps down. 85 * 3 = 255, so the scale factor is exact.
        let segment = hue / 85;
        let step = (hue % 85) * 3;
        match segment {
            0 => Self::rgb(255 - step, step, 0),
            1 => Self::rgb(0, 255 - step, step),
            2 => Self::rgb(step, 0, 255 - step),
            // hue == 255 closes the wheel back at pure red.
            _ => Self::rgb(255, 0, 0),
        }
    }
}

/// `value * factor / 255`, rounded to nearest, exact at both ends.
const fn scale_channel(value: u8, factor: u8) -> u8 {
    div255_round(value as u32 * factor as u32)
}

/// `from + (to - from) * t / 255`, rounded to nearest.
const fn lerp_channel(from: u8, to: u8, t: u8) -> u8 {
    let inv = 255 - t;
    div255_round(from as u32 * inv as u32 + to as u32 * t as u32)
}

/// `round(n / 255)` for `n <= 255 * 255`, without a hardware divide (the
/// Cortex-M0+ has none).
///
/// With `x = n + 128`, `(x + (x >> 8)) >> 8 == round(n / 255)` across the
/// whole range; the tests below check every `n` exhaustively. (The naive
/// `(n + 127) / 255` is also exact but needs a real division.)
const fn div255_round(n: u32) -> u8 {
    let x = n + 128;
    ((x + (x >> 8)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_is_rounded_division_by_255() {
        for v in 0..=255u32 {
            for f in 0..=255u32 {
                let expected = ((v * f) as f64 / 255.0).round() as u32;
                let got = u32::from(scale_channel(v as u8, f as u8));
                assert_eq!(got, expected, "v={v} f={f}");
            }
        }
    }

    #[test]
    fn div255_round_is_exact_over_its_whole_range() {
        for n in 0..=255 * 255u32 {
            // 255 is odd, so n / 255 never lands exactly on .5.
            let expected = (n + 127) / 255;
            assert_eq!(u32::from(div255_round(n)), expected, "n={n}");
        }
    }

    #[test]
    fn lerp_hits_endpoints() {
        let a = Rgbw::new(10, 200, 0, 255);
        let b = Rgbw::new(250, 0, 128, 1);
        assert_eq!(a.lerp(b, 0), a);
        assert_eq!(a.lerp(b, 255), b);
    }

    #[test]
    fn hue_wheel_is_continuous() {
        let mut prev = Rgbw::hue(255);
        for h in 0..=255u8 {
            let c = Rgbw::hue(h);
            let delta = |a: u8, b: u8| a.abs_diff(b);
            assert!(delta(c.r, prev.r) <= 6 && delta(c.g, prev.g) <= 6 && delta(c.b, prev.b) <= 6);
            prev = c;
        }
    }
}
