//! Panel images core 0 shows *instead of* the simulation's frame.
//!
//! These belong to the I/O core because they report on the button, which
//! core 0 owns, and must still work if the simulation core is busy.

use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::{PANEL_HEIGHT, PANEL_WIDTH};

/// Colour of the filled part of the bootloader warning bar.
pub const WARNING_FILL: Rgbw = Rgbw::rgb(255, 40, 0);
/// Colour of the not-yet-filled part of the bootloader warning bar.
pub const WARNING_EMPTY: Rgbw = Rgbw::rgb(40, 0, 0);
/// Colour of the whole panel at the moment the bootloader is entered.
pub const BOOTLOADER_COLOR: Rgbw = Rgbw::rgb(255, 0, 0);

/// Colour of a lit brightness-indicator dot.
pub const BRIGHTNESS_ON: Rgbw = Rgbw::white(255);
/// Colour of an unlit brightness-indicator dot.
pub const BRIGHTNESS_OFF: Rgbw = Rgbw::white(10);
/// How long the brightness indicator stays up after a change.
pub const BRIGHTNESS_INDICATOR_MS: u64 = 800;

/// Something core 0 is showing over the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Overlay {
    /// The button is being held towards the bootloader; `progress` runs
    /// 0 → 255.
    BootloaderWarning {
        /// How far through the warning the hold is.
        progress: u8,
    },
    /// The bootloader is about to be entered.
    EnteringBootloader,
    /// The brightness just changed to level `index` of `count`.
    Brightness {
        /// Selected level, from 0.
        index: u8,
        /// Number of levels.
        count: u8,
    },
}

impl Overlay {
    /// Draws the overlay into `frame`, replacing its contents.
    pub fn render(self, frame: &mut Frame) {
        match self {
            Self::BootloaderWarning { progress } => render_warning(frame, progress),
            Self::EnteringBootloader => frame.fill(BOOTLOADER_COLOR),
            Self::Brightness { index, count } => render_brightness(frame, index, count),
        }
    }
}

/// A bar that fills left to right across the whole panel as the hold
/// continues, so the user can see how long is left.
fn render_warning(frame: &mut Frame, progress: u8) {
    // Columns lit, rounded up so the first column appears immediately.
    let lit = (usize::from(progress) * PANEL_WIDTH)
        .div_ceil(usize::from(u8::MAX))
        .max(1);
    for y in 0..PANEL_HEIGHT {
        for x in 0..PANEL_WIDTH {
            let color = if x < lit { WARNING_FILL } else { WARNING_EMPTY };
            frame.set(x, y, color);
        }
    }
}

/// One dot per level on the middle row, lit up to and including `index`.
/// Uses the same centred dot row as the director's mode card.
fn render_brightness(frame: &mut Frame, index: u8, count: u8) {
    frame.clear();
    frame.dot_row(PANEL_HEIGHT / 2, usize::from(count), |i| {
        if i <= usize::from(index) {
            BRIGHTNESS_ON
        } else {
            BRIGHTNESS_OFF
        }
    });
}

/// Which overlay, if any, core 0 shows at a given moment.
///
/// A *held* overlay (the bootloader warning) stays up for as long as the
/// button says so and takes priority. A *timed* overlay (the brightness
/// indicator) stays up until its deadline, in milliseconds since boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overlays {
    held: Option<Overlay>,
    timed: Option<(Overlay, u64)>,
}

impl Overlays {
    /// Shows `overlay` until it is replaced or cleared (`None`).
    pub fn set_held(&mut self, overlay: Option<Overlay>) {
        self.held = overlay;
    }

    /// Shows `overlay` until `until_ms`, replacing any timed overlay.
    pub fn show_until(&mut self, overlay: Overlay, until_ms: u64) {
        self.timed = Some((overlay, until_ms));
    }

    /// The overlay to draw at `now_ms`. A timed overlay disappears exactly
    /// at its deadline (and is forgotten then).
    pub fn current(&mut self, now_ms: u64) -> Option<Overlay> {
        if let Some((_, until)) = self.timed
            && now_ms >= until
        {
            self.timed = None;
        }
        self.held.or(self.timed.map(|(overlay, _)| overlay))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_columns(frame: &Frame) -> usize {
        (0..PANEL_WIDTH)
            .filter(|&x| frame.get(x, 0) == Some(WARNING_FILL))
            .count()
    }

    #[test]
    fn warning_bar_grows_to_full_width() {
        let mut f = Frame::new();
        Overlay::BootloaderWarning { progress: 0 }.render(&mut f);
        assert_eq!(lit_columns(&f), 1);
        Overlay::BootloaderWarning { progress: 128 }.render(&mut f);
        assert_eq!(lit_columns(&f), PANEL_WIDTH / 2 + 1);
        Overlay::BootloaderWarning { progress: 255 }.render(&mut f);
        assert_eq!(lit_columns(&f), PANEL_WIDTH);
    }

    const BRIGHT: Overlay = Overlay::Brightness { index: 0, count: 4 };
    const WARN: Overlay = Overlay::BootloaderWarning { progress: 10 };

    #[test]
    fn timed_overlay_expires_exactly_at_its_deadline() {
        let mut o = Overlays::default();
        o.show_until(BRIGHT, 1_000);
        assert_eq!(o.current(999), Some(BRIGHT));
        assert_eq!(o.current(1_000), None);
        // Forgotten, not merely hidden.
        assert_eq!(o.current(0), None);
    }

    #[test]
    fn held_overlay_wins_and_the_timed_one_returns_if_still_due() {
        let mut o = Overlays::default();
        o.show_until(BRIGHT, 1_000);
        o.set_held(Some(WARN));
        assert_eq!(o.current(500), Some(WARN));
        o.set_held(None);
        assert_eq!(o.current(600), Some(BRIGHT));
        o.set_held(Some(WARN));
        assert_eq!(o.current(2_000), Some(WARN));
        o.set_held(None);
        assert_eq!(o.current(2_000), None);
    }

    #[test]
    fn entering_bootloader_is_solid() {
        let mut f = Frame::new();
        Overlay::EnteringBootloader.render(&mut f);
        assert!(f.rows().iter().flatten().all(|&px| px == BOOTLOADER_COLOR));
    }

    #[test]
    fn brightness_dots_match_level() {
        let mut f = Frame::new();
        f.fill(Rgbw::white(99));
        Overlay::Brightness { index: 1, count: 4 }.render(&mut f);
        let row = PANEL_HEIGHT / 2;
        let lit = (0..PANEL_WIDTH)
            .filter(|&x| f.get(x, row) == Some(BRIGHTNESS_ON))
            .count();
        let dim = (0..PANEL_WIDTH)
            .filter(|&x| f.get(x, row) == Some(BRIGHTNESS_OFF))
            .count();
        assert_eq!((lit, dim), (2, 2));
        assert_eq!(f.get(0, 0), Some(Rgbw::BLACK));
    }

    #[test]
    fn oversized_brightness_count_is_clamped() {
        let mut f = Frame::new();
        Overlay::Brightness {
            index: 200,
            count: 200,
        }
        .render(&mut f);
        let row = PANEL_HEIGHT / 2;
        assert!((0..PANEL_WIDTH).all(|x| f.get(x, row) == Some(BRIGHTNESS_ON)));
    }
}
