//! Turns a logical [`Frame`] into the pixel stream sent down the wire.
//!
//! The steps, in order:
//!
//! 1. **Brightness**: the user's global brightness, applied in perceptual
//!    (pre-gamma) space so each brightness step looks evenly spaced.
//! 2. **Gamma**: γ = 2.6 correction, so design values look linear to the eye.
//!    A non-zero input never maps to zero, so dim detail stays visible.
//! 3. **Current limit**: estimate the panel's supply current and, if it
//!    exceeds the budget, scale the whole frame down uniformly.
//! 4. **Layout**: reorder pixels from (x, y) into chain order.
//!
//! The wire *byte* order (GRBW) is the LED driver's job, not this module's.

use crate::canvas::Frame;
use crate::color::Rgbw;
use crate::{PANEL_HEIGHT, PANEL_WIDTH, PIXEL_COUNT};

/// Which corner of the panel (viewed in landscape) the first LED in the
/// chain sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Corner {
    /// Top-left.
    TopLeft,
    /// Top-right.
    TopRight,
    /// Bottom-left.
    BottomLeft,
    /// Bottom-right.
    BottomRight,
}

/// How the LED chain snakes across the panel. The chain runs along rows of
/// [`PANEL_WIDTH`] pixels. The shipped panel's layout is
/// [`board::PANEL_LAYOUT`](crate::board::PANEL_LAYOUT).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Layout {
    /// Corner holding chain index 0.
    pub first_pixel: Corner,
    /// `true` if alternate rows run in opposite directions (zig-zag);
    /// `false` if every row runs the same way (progressive).
    pub serpentine: bool,
}

impl Layout {
    /// The chain index of the pixel at landscape `(x, y)`.
    ///
    /// # Panics
    ///
    /// Panics (in debug builds) if `(x, y)` is off the panel.
    pub const fn chain_index(self, x: usize, y: usize) -> usize {
        debug_assert!(x < PANEL_WIDTH && y < PANEL_HEIGHT);
        let (from_left, from_top) = match self.first_pixel {
            Corner::TopLeft => (true, true),
            Corner::TopRight => (false, true),
            Corner::BottomLeft => (true, false),
            Corner::BottomRight => (false, false),
        };
        let row = if from_top { y } else { PANEL_HEIGHT - 1 - y };
        let reversed = !from_left ^ (self.serpentine && row % 2 == 1);
        let col = if reversed { PANEL_WIDTH - 1 - x } else { x };
        row * PANEL_WIDTH + col
    }
}

/// The current a USB 2.0 port must supply to a configured device, in
/// milliamps.
pub const USB2_ALLOWANCE_MA: u16 = 500;
/// Share of [`USB2_ALLOWANCE_MA`] kept back for the RP2040, its flash and
/// the on-board status LED, in milliamps.
pub const MCU_RESERVE_MA: u16 = 50;

/// A simple model of the panel's supply current.
///
/// The SK6812's constant-current drivers make each channel's current
/// roughly proportional to its PWM duty, so a frame's current is the
/// quiescent draw plus Σ(channel value / 255 × full-scale channel current).
///
/// The budget should exceed the quiescent draw of the whole panel
/// ([`PIXEL_COUNT`] × `idle_ua_per_pixel`); if it doesn't, no pixel can be
/// lit within it and [`OutputPipeline`] sends an all-black frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerModel {
    /// Full-scale current of each channel, in milliamps: `[r, g, b, w]`.
    pub channel_ma: [u16; 4],
    /// Quiescent current per pixel, in microamps.
    pub idle_ua_per_pixel: u16,
    /// The current the frame must stay under, in milliamps.
    pub budget_ma: u16,
}

impl PowerModel {
    /// Conservative figures for SK6812 RGBW pixels. The datasheet gives 1 mA
    /// quiescent; per-channel current isn't published for the RGBW part,
    /// so this assumes 18 mA per colour channel and 20 mA for white. The
    /// 450 mA budget ([`USB2_ALLOWANCE_MA`] − [`MCU_RESERVE_MA`]) leaves
    /// about 50 mA of a USB 2.0 port's allowance for the RP2040 and the
    /// rest of the board.
    pub const SK6812_RGBW_USB: Self = Self {
        channel_ma: [18, 18, 18, 20],
        idle_ua_per_pixel: 1_000,
        budget_ma: USB2_ALLOWANCE_MA - MCU_RESERVE_MA,
    };

    /// Quiescent current of the whole panel with every pixel off, in
    /// microamps.
    pub const fn idle_ua(&self) -> u32 {
        PIXEL_COUNT as u32 * self.idle_ua_per_pixel as u32
    }

    /// Estimated current in microamps for `pixels`.
    pub fn estimate_ua<'a>(&self, pixels: impl IntoIterator<Item = &'a Rgbw>) -> u32 {
        let mut ua = 0u32;
        let mut count = 0u32;
        for px in pixels {
            count += 1;
            let channels = [px.r, px.g, px.b, px.w];
            for (value, ma) in channels.into_iter().zip(self.channel_ma) {
                // value/255 × ma × 1000, kept in integers.
                ua += u32::from(value) * u32::from(ma) * 1000 / 255;
            }
        }
        ua + count * u32::from(self.idle_ua_per_pixel)
    }
}

/// Diagnostics from one pass through the pipeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputStats {
    /// Estimated current of the frame as sent, in milliamps.
    pub estimated_ma: u32,
    /// `true` if the current limiter had to dim this frame.
    pub limited: bool,
}

/// The complete frame → wire pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputPipeline {
    layout: Layout,
    power: PowerModel,
    brightness: u8,
}

impl OutputPipeline {
    /// Creates a pipeline at full user brightness.
    pub const fn new(layout: Layout, power: PowerModel) -> Self {
        Self {
            layout,
            power,
            brightness: 255,
        }
    }

    /// The user brightness (255 = full).
    pub const fn brightness(&self) -> u8 {
        self.brightness
    }

    /// Sets the user brightness (255 = full, 0 = off).
    pub fn set_brightness(&mut self, brightness: u8) {
        self.brightness = brightness;
    }

    /// Processes `frame` into chain order in `out`.
    pub fn render(&self, frame: &Frame, out: &mut [Rgbw; PIXEL_COUNT]) -> OutputStats {
        for (y, row) in frame.rows().iter().enumerate() {
            for (x, &px) in row.iter().enumerate() {
                let px = map_channels(px, |v| gamma(scale_visible(v, self.brightness)));
                out[self.layout.chain_index(x, y)] = px;
            }
        }

        let budget_ua = u32::from(self.power.budget_ma) * 1000;
        let idle_ua = self.power.idle_ua();
        let estimate_ua = self.power.estimate_ua(out.iter());
        if estimate_ua <= budget_ua {
            return OutputStats {
                estimated_ma: estimate_ua.div_ceil(1000),
                limited: false,
            };
        }

        // Only the LED (non-idle) part of the current scales with PWM duty.
        // Round the factor down so the result never exceeds the budget.
        let led_ua = estimate_ua.saturating_sub(idle_ua);
        let allowed_ua = budget_ua.saturating_sub(idle_ua);
        if led_ua == 0 || allowed_ua == 0 {
            // The panel's quiescent draw alone is over budget (a
            // misconfigured `PowerModel`): nothing can be lit within it.
            out.fill(Rgbw::BLACK);
            return OutputStats {
                estimated_ma: idle_ua.div_ceil(1000),
                limited: true,
            };
        }
        let factor = (u64::from(allowed_ua) * 255 / u64::from(led_ua)) as u8;
        for px in out.iter_mut() {
            *px = map_channels(*px, |v| scale_floor(v, factor));
        }
        let estimated_ma = self.power.estimate_ua(out.iter()).div_ceil(1000);
        OutputStats {
            estimated_ma,
            limited: true,
        }
    }
}

fn map_channels(px: Rgbw, f: impl Fn(u8) -> u8) -> Rgbw {
    Rgbw::new(f(px.r), f(px.g), f(px.b), f(px.w))
}

/// `value × factor / 255` rounded, but never turning a lit channel off
/// unless the factor itself is zero.
fn scale_visible(value: u8, factor: u8) -> u8 {
    if value == 0 || factor == 0 {
        return 0;
    }
    Rgbw::white(value).scale(factor).w.max(1)
}

/// `value × factor / 255` rounded down. Used by the current limiter, where
/// rounding up could breach the budget.
fn scale_floor(value: u8, factor: u8) -> u8 {
    (u16::from(value) * u16::from(factor) / 255) as u8
}

/// γ = 2.6 with a floor of 1 for any lit input.
fn gamma(value: u8) -> u8 {
    if value == 0 {
        0
    } else {
        GAMMA_2_6[value as usize].max(1)
    }
}

/// `round(255 × (i / 255)^2.6)`.
#[rustfmt::skip]
const GAMMA_2_6: [u8; 256] = [
      0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
      0,   0,   0,   0,   0,   0,   0,   0,   1,   1,   1,   1,   1,   1,   1,   1,
      1,   1,   1,   1,   2,   2,   2,   2,   2,   2,   2,   2,   3,   3,   3,   3,
      3,   3,   4,   4,   4,   4,   5,   5,   5,   5,   5,   6,   6,   6,   6,   7,
      7,   7,   8,   8,   8,   9,   9,   9,  10,  10,  10,  11,  11,  11,  12,  12,
     13,  13,  13,  14,  14,  15,  15,  16,  16,  17,  17,  18,  18,  19,  19,  20,
     20,  21,  21,  22,  22,  23,  24,  24,  25,  25,  26,  27,  27,  28,  29,  29,
     30,  31,  31,  32,  33,  34,  34,  35,  36,  37,  38,  38,  39,  40,  41,  42,
     42,  43,  44,  45,  46,  47,  48,  49,  50,  51,  52,  53,  54,  55,  56,  57,
     58,  59,  60,  61,  62,  63,  64,  65,  66,  68,  69,  70,  71,  72,  73,  75,
     76,  77,  78,  80,  81,  82,  84,  85,  86,  88,  89,  90,  92,  93,  94,  96,
     97,  99, 100, 102, 103, 105, 106, 108, 109, 111, 112, 114, 115, 117, 119, 120,
    122, 124, 125, 127, 129, 130, 132, 134, 136, 137, 139, 141, 143, 145, 146, 148,
    150, 152, 154, 156, 158, 160, 162, 164, 166, 168, 170, 172, 174, 176, 178, 180,
    182, 184, 186, 188, 191, 193, 195, 197, 199, 202, 204, 206, 209, 211, 213, 215,
    218, 220, 223, 225, 227, 230, 232, 235, 237, 240, 242, 245, 247, 250, 252, 255,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::PANEL_LAYOUT;

    const ALL_CORNERS: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];

    #[test]
    fn every_layout_is_a_bijection() {
        for first_pixel in ALL_CORNERS {
            for serpentine in [false, true] {
                let layout = Layout {
                    first_pixel,
                    serpentine,
                };
                let mut seen = [false; PIXEL_COUNT];
                for y in 0..PANEL_HEIGHT {
                    for x in 0..PANEL_WIDTH {
                        let i = layout.chain_index(x, y);
                        assert!(!seen[i], "{layout:?} maps two pixels to {i}");
                        seen[i] = true;
                    }
                }
            }
        }
    }

    #[test]
    fn layout_examples() {
        let prog = Layout {
            first_pixel: Corner::TopLeft,
            serpentine: false,
        };
        assert_eq!(prog.chain_index(0, 0), 0);
        assert_eq!(prog.chain_index(0, 1), 8);
        let zig = Layout {
            first_pixel: Corner::TopLeft,
            serpentine: true,
        };
        assert_eq!(zig.chain_index(7, 1), 8);
        let br = Layout {
            first_pixel: Corner::BottomRight,
            serpentine: false,
        };
        assert_eq!(br.chain_index(7, 4), 0);
        assert_eq!(br.chain_index(0, 0), PIXEL_COUNT - 1);
    }

    #[test]
    fn gamma_keeps_dim_pixels_lit() {
        assert_eq!(gamma(0), 0);
        assert!((1..=255).all(|v| gamma(v) >= 1));
        assert_eq!(gamma(255), 255);
        assert!(GAMMA_2_6.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn full_white_is_limited_to_budget() {
        let pipeline = OutputPipeline::new(PANEL_LAYOUT, PowerModel::SK6812_RGBW_USB);
        let mut frame = Frame::new();
        frame.fill(Rgbw::new(255, 255, 255, 255));
        let mut out = [Rgbw::BLACK; PIXEL_COUNT];
        let stats = pipeline.render(&frame, &mut out);
        assert!(stats.limited);
        assert!(stats.estimated_ma <= u32::from(PowerModel::SK6812_RGBW_USB.budget_ma));
        assert!(
            out.iter().all(|px| px.r > 0 && px.w > 0),
            "limiter blanked the frame"
        );
    }

    #[test]
    fn modest_frame_is_untouched() {
        let pipeline = OutputPipeline::new(PANEL_LAYOUT, PowerModel::SK6812_RGBW_USB);
        let mut frame = Frame::new();
        frame.set(3, 2, Rgbw::rgb(255, 0, 0));
        let mut out = [Rgbw::BLACK; PIXEL_COUNT];
        let stats = pipeline.render(&frame, &mut out);
        assert!(!stats.limited);
        assert_eq!(out[2 * PANEL_WIDTH + 3], Rgbw::rgb(255, 0, 0));
    }

    #[test]
    fn zero_brightness_is_dark() {
        let mut pipeline = OutputPipeline::new(PANEL_LAYOUT, PowerModel::SK6812_RGBW_USB);
        pipeline.set_brightness(0);
        let mut frame = Frame::new();
        frame.fill(Rgbw::new(255, 255, 255, 255));
        let mut out = [Rgbw::BLACK; PIXEL_COUNT];
        pipeline.render(&frame, &mut out);
        assert!(out.iter().all(|px| px.is_black()));
    }

    #[test]
    fn budget_below_idle_current_blanks_instead_of_panicking() {
        let power = PowerModel {
            budget_ma: 10,
            ..PowerModel::SK6812_RGBW_USB
        };
        assert!(u32::from(power.budget_ma) * 1000 < power.idle_ua());
        let pipeline = OutputPipeline::new(PANEL_LAYOUT, power);
        let mut out = [Rgbw::BLACK; PIXEL_COUNT];
        for lit in [false, true] {
            let mut frame = Frame::new();
            if lit {
                frame.fill(Rgbw::rgb(200, 100, 50));
            }
            out.fill(Rgbw::white(77));
            let stats = pipeline.render(&frame, &mut out);
            assert!(stats.limited, "lit={lit}");
            assert!(out.iter().all(|px| px.is_black()), "lit={lit}");
            assert_eq!(stats.estimated_ma, power.idle_ua().div_ceil(1000));
        }
    }

    #[test]
    fn usb_budget_leaves_the_mcu_reserve() {
        assert_eq!(
            PowerModel::SK6812_RGBW_USB.budget_ma + MCU_RESERVE_MA,
            USB2_ALLOWANCE_MA
        );
        assert!(
            u32::from(PowerModel::SK6812_RGBW_USB.budget_ma) * 1000
                > PowerModel::SK6812_RGBW_USB.idle_ua()
        );
    }
}
