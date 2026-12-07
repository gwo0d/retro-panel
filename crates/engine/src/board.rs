//! The board profile: the facts about the shipped panel hardware that more
//! than one crate needs.
//!
//! The firmware drives the panel with these values and the simulator's
//! `--output-preview` reproduces the same pipeline from them, so this
//! module is **the one place to correct them**. Pin assignments and the
//! wire byte order stay in `firmware/src/board.rs`, because only the
//! firmware uses them.
//!
//! The hardware is an Adafruit `NeoPixel` Shield (40 SK6812 RGBW pixels,
//! 8 × 5) powered over USB from a Pimoroni Tiny2040.

use crate::output::{Corner, Layout, PowerModel};

/// How the shield's LED chain runs across the panel: progressive rows from
/// the top-left. No published source documents this; it was **confirmed on
/// the hardware** with the firmware's `layout-test` build (2026-12-06).
pub const PANEL_LAYOUT: Layout = Layout {
    first_pixel: Corner::TopLeft,
    serpentine: false,
};

/// Current model and budget for the panel, sized for USB power.
pub const POWER_MODEL: PowerModel = PowerModel::SK6812_RGBW_USB;

/// User brightness levels the button cycles through (255 = full). These
/// scale design colours *before* gamma, so they are perceptually spaced:
/// after γ = 2.6, full white at each level is roughly 1 %, 8 %, 30 % and
/// 100 % PWM duty (and the current limiter caps the brightest).
pub const BRIGHTNESS_LEVELS: [u8; 4] = [40, 96, 160, 255];

/// Index into [`BRIGHTNESS_LEVELS`] used at power-on.
pub const DEFAULT_BRIGHTNESS_INDEX: usize = 1;

/// The brightness the panel starts at.
pub const DEFAULT_BRIGHTNESS: u8 = BRIGHTNESS_LEVELS[DEFAULT_BRIGHTNESS_INDEX];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_levels_ascend_and_end_at_full() {
        assert!(BRIGHTNESS_LEVELS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(BRIGHTNESS_LEVELS.last(), Some(&255));
        assert!(
            BRIGHTNESS_LEVELS[0] > 0,
            "the dimmest level must not be off"
        );
    }
}
