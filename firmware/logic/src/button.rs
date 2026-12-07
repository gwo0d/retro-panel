//! What the mode button does, as a function of how long it is held.
//!
//! The firmware's input task debounces the pin and measures each press; this
//! module turns a press duration into an action. Durations are measured from
//! the debounced press to the debounced release.
//!
//! | Held for                                   | Effect                                  |
//! |--------------------------------------------|-----------------------------------------|
//! | `< SHORT_PRESS_MAX_MS`                      | next mode                               |
//! | `SHORT_PRESS_MAX_MS ..< LONG_PRESS_MIN_MS`  | nothing (dead zone between the two)     |
//! | `LONG_PRESS_MIN_MS ..< BOOTLOADER_WARNING_MS` | next brightness level                 |
//! | `BOOTLOADER_WARNING_MS ..< BOOTLOADER_HOLD_MS` | warning shown; releasing cancels     |
//! | `>= BOOTLOADER_HOLD_MS`                     | reboot into the USB bootloader          |
//!
//! The dead zone makes an ambiguous press do nothing rather than guess.
//! Releasing during the bootloader warning cancels it instead of changing
//! brightness, because a user who has held that long was clearly aiming for
//! the bootloader.

/// How long the pin must stay at a new level before the change counts.
/// Mechanical tactile switches settle within ~5–10 ms; 25 ms leaves margin
/// without making quick presses feel laggy.
pub const DEBOUNCE_MS: u64 = 25;

/// Presses shorter than this step to the next mode.
pub const SHORT_PRESS_MAX_MS: u64 = 600;

/// Presses at least this long (and shorter than
/// [`BOOTLOADER_WARNING_MS`]) cycle the brightness.
pub const LONG_PRESS_MIN_MS: u64 = 800;

/// Holding this long shows the bootloader warning on the panel.
pub const BOOTLOADER_WARNING_MS: u64 = 2_000;

/// Holding this long reboots into the USB bootloader.
pub const BOOTLOADER_HOLD_MS: u64 = 5_000;

/// What a completed press asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PressAction {
    /// Step to the next display mode.
    NextMode,
    /// Step to the next brightness level.
    CycleBrightness,
}

/// The action for a press that was released after `held_ms`, or `None` if
/// the press falls in the dead zone or cancelled the bootloader warning.
pub const fn classify_release(held_ms: u64) -> Option<PressAction> {
    if held_ms < SHORT_PRESS_MAX_MS {
        Some(PressAction::NextMode)
    } else if held_ms >= LONG_PRESS_MIN_MS && held_ms < BOOTLOADER_WARNING_MS {
        Some(PressAction::CycleBrightness)
    } else {
        None
    }
}

/// What a press that is *still held* after `held_ms` means right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoldState {
    /// Nothing to show yet.
    Pressed,
    /// Show the bootloader warning; `progress` runs 0 → 255 from
    /// [`BOOTLOADER_WARNING_MS`] to [`BOOTLOADER_HOLD_MS`].
    BootloaderWarning {
        /// How far through the warning period the hold is.
        progress: u8,
    },
    /// Held long enough: reboot into the USB bootloader.
    EnterBootloader,
}

/// The state of a press still held after `held_ms`.
pub const fn hold_state(held_ms: u64) -> HoldState {
    if held_ms >= BOOTLOADER_HOLD_MS {
        HoldState::EnterBootloader
    } else if held_ms >= BOOTLOADER_WARNING_MS {
        let into = held_ms - BOOTLOADER_WARNING_MS;
        let span = BOOTLOADER_HOLD_MS - BOOTLOADER_WARNING_MS;
        // `into < span`, so the quotient is below 255.
        HoldState::BootloaderWarning {
            progress: (into * 255 / span) as u8,
        }
    } else {
        HoldState::Pressed
    }
}

// The table above only makes sense if the thresholds are ordered.
const _: () = assert!(DEBOUNCE_MS < SHORT_PRESS_MAX_MS);
const _: () = assert!(SHORT_PRESS_MAX_MS <= LONG_PRESS_MIN_MS);
const _: () = assert!(LONG_PRESS_MIN_MS < BOOTLOADER_WARNING_MS);
const _: () = assert!(BOOTLOADER_WARNING_MS < BOOTLOADER_HOLD_MS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_press_is_next_mode() {
        assert_eq!(classify_release(0), Some(PressAction::NextMode));
        assert_eq!(classify_release(DEBOUNCE_MS), Some(PressAction::NextMode));
        assert_eq!(
            classify_release(SHORT_PRESS_MAX_MS - 1),
            Some(PressAction::NextMode)
        );
    }

    #[test]
    fn dead_zone_does_nothing() {
        for ms in SHORT_PRESS_MAX_MS..LONG_PRESS_MIN_MS {
            assert_eq!(classify_release(ms), None, "{ms}");
        }
    }

    #[test]
    fn long_press_cycles_brightness() {
        assert_eq!(
            classify_release(LONG_PRESS_MIN_MS),
            Some(PressAction::CycleBrightness)
        );
        assert_eq!(
            classify_release(BOOTLOADER_WARNING_MS - 1),
            Some(PressAction::CycleBrightness)
        );
    }

    #[test]
    fn releasing_during_warning_cancels() {
        assert_eq!(classify_release(BOOTLOADER_WARNING_MS), None);
        assert_eq!(classify_release(BOOTLOADER_HOLD_MS - 1), None);
        assert_eq!(classify_release(u64::MAX), None);
    }

    #[test]
    fn hold_progress_is_monotonic_and_ends_in_bootloader() {
        assert_eq!(hold_state(0), HoldState::Pressed);
        assert_eq!(hold_state(BOOTLOADER_WARNING_MS - 1), HoldState::Pressed);
        let mut last = 0;
        for ms in BOOTLOADER_WARNING_MS..BOOTLOADER_HOLD_MS {
            match hold_state(ms) {
                HoldState::BootloaderWarning { progress } => {
                    assert!(progress >= last);
                    last = progress;
                }
                other => panic!("{ms}: {other:?}"),
            }
        }
        assert!(last >= 254);
        assert_eq!(hold_state(BOOTLOADER_HOLD_MS), HoldState::EnterBootloader);
        assert_eq!(hold_state(u64::MAX), HoldState::EnterBootloader);
    }
}
