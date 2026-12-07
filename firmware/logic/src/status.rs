//! The on-board status LED's colour as a function of system health and time.
//!
//! The LED is meant to be glanced at, not watched, so every pattern is dim
//! and slow:
//!
//! * **Healthy:** a soft green pulse every [`HEARTBEAT_PERIOD_MS`].
//! * **Entropy degraded** (a noise source failed its health test, or the
//!   pool did not fill): the same pulse in amber.
//! * **Firmware image** (see [`crate::redundancy`]), which overrides the
//!   two above: cyan once a corrupted sector has been repaired since boot,
//!   blue if the image was flashed unsealed and has no redundancy, magenta
//!   if redundancy is broken (a sector could not be repaired, or the image
//!   fails its CRC).
//! * **After an abnormal reset:** for the first [`RESET_NOTICE_MS`] after
//!   boot, red blinks every [`RESET_BLINK_PERIOD_MS`] instead: one blink if
//!   the watchdog caught a hang, two if a panic handler ran. The heartbeat
//!   (green or amber) resumes afterwards.
//!
//! Colours are linear PWM duties (0 = off, 255 = fully on); the firmware
//! takes care of the LED being active-low.

/// Period of the heartbeat pulse.
pub const HEARTBEAT_PERIOD_MS: u64 = 3_000;
/// Length of the rise-and-fall within each heartbeat period.
pub const HEARTBEAT_PULSE_MS: u64 = 800;
/// Peak duty of the heartbeat pulse. Low on purpose: the LED faces the
/// viewer and should not compete with the panel.
pub const HEARTBEAT_PEAK: u8 = 40;

/// How long after boot an abnormal reset is announced.
pub const RESET_NOTICE_MS: u64 = 60_000;
/// Period of the reset-notice blink group.
pub const RESET_BLINK_PERIOD_MS: u64 = 2_000;
/// Length of one red blink, and of the gap between blinks in a group.
pub const RESET_BLINK_MS: u64 = 120;
/// Duty of the red reset-notice blink.
pub const RESET_BLINK_LEVEL: u8 = 96;

/// A colour as three linear PWM duties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb8 {
    /// Red duty.
    pub r: u8,
    /// Green duty.
    pub g: u8,
    /// Blue duty.
    pub b: u8,
}

impl Rgb8 {
    /// LED off.
    pub const OFF: Self = Self { r: 0, g: 0, b: 0 };
}

/// Why the previous run ended, when it ended abnormally.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AbnormalReset {
    /// The watchdog expired because a core stopped making progress.
    Hang,
    /// A panic handler ran and then let the watchdog reset the chip.
    Panic,
}

impl AbnormalReset {
    /// Number of red blinks per group for this reset kind.
    pub const fn blinks(self) -> u64 {
        match self {
            Self::Hang => 1,
            Self::Panic => 2,
        }
    }
}

use crate::redundancy::Protection;

/// Everything the status pattern depends on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Health {
    /// Boot-time entropy collection was degraded.
    pub entropy_degraded: bool,
    /// The previous run ended abnormally.
    pub reset: Option<AbnormalReset>,
    /// How well the firmware image is protected right now.
    pub flash: Protection,
}

/// The status LED colour at `uptime_ms` after boot.
pub fn status_color(health: Health, uptime_ms: u64) -> Rgb8 {
    if let Some(reset) = health.reset
        && uptime_ms < RESET_NOTICE_MS
    {
        return reset_blink(reset, uptime_ms);
    }
    let level = heartbeat_level(uptime_ms);
    let (r, g, b) = match health.flash {
        Protection::Faulty => (level, 0, level),
        Protection::Unprotected => (0, 0, level),
        Protection::Healed => (0, level, level),
        // Amber: full red with about a third as much green.
        Protection::Protected if health.entropy_degraded => (level, level / 3, 0),
        Protection::Protected => (0, level, 0),
    };
    Rgb8 { r, g, b }
}

/// Groups of red blinks: `on, off, on, off, …` then dark until the period ends.
fn reset_blink(reset: AbnormalReset, uptime_ms: u64) -> Rgb8 {
    let t = uptime_ms % RESET_BLINK_PERIOD_MS;
    let slot = t / RESET_BLINK_MS;
    // Even slots are blinks, odd slots the gaps between them.
    let lit = slot.is_multiple_of(2) && slot / 2 < reset.blinks();
    if lit {
        Rgb8 {
            r: RESET_BLINK_LEVEL,
            g: 0,
            b: 0,
        }
    } else {
        Rgb8::OFF
    }
}

/// Heartbeat brightness: a smooth (quadratic-eased triangle) pulse at the
/// start of each period, dark for the rest.
fn heartbeat_level(uptime_ms: u64) -> u8 {
    let t = uptime_ms % HEARTBEAT_PERIOD_MS;
    if t >= HEARTBEAT_PULSE_MS {
        return 0;
    }
    let half = HEARTBEAT_PULSE_MS / 2;
    let tri = if t < half { t } else { HEARTBEAT_PULSE_MS - t };
    // tri ≤ half, so the result is ≤ HEARTBEAT_PEAK.
    (u64::from(HEARTBEAT_PEAK) * tri * tri / (half * half)) as u8
}

const _: () = assert!(HEARTBEAT_PULSE_MS <= HEARTBEAT_PERIOD_MS);
const _: () = assert!(RESET_BLINK_MS * 4 <= RESET_BLINK_PERIOD_MS);

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_samples(health: Health, from: u64, to: u64) -> usize {
        (from..to)
            .filter(|&t| status_color(health, t) != Rgb8::OFF)
            .count()
    }

    #[test]
    fn healthy_is_dim_green_only() {
        let h = Health::default();
        for t in 0..HEARTBEAT_PERIOD_MS * 2 {
            let c = status_color(h, t);
            assert_eq!((c.r, c.b), (0, 0));
            assert!(c.g <= HEARTBEAT_PEAK);
        }
        assert_eq!(status_color(h, HEARTBEAT_PULSE_MS / 2).g, HEARTBEAT_PEAK);
        assert_eq!(status_color(h, HEARTBEAT_PULSE_MS + 1), Rgb8::OFF);
    }

    #[test]
    fn degraded_entropy_is_amber() {
        let h = Health {
            entropy_degraded: true,
            ..Health::default()
        };
        let c = status_color(h, HEARTBEAT_PULSE_MS / 2);
        assert!(c.r > c.g && c.g > 0 && c.b == 0);
    }

    #[test]
    fn flash_protection_colours_override_entropy() {
        let peak = |flash| {
            let h = Health {
                entropy_degraded: true,
                reset: None,
                flash,
            };
            status_color(h, HEARTBEAT_PULSE_MS / 2)
        };
        let p = HEARTBEAT_PEAK;
        assert_eq!(peak(Protection::Healed), Rgb8 { r: 0, g: p, b: p });
        assert_eq!(peak(Protection::Unprotected), Rgb8 { r: 0, g: 0, b: p });
        assert_eq!(peak(Protection::Faulty), Rgb8 { r: p, g: 0, b: p });
    }

    #[test]
    fn panic_blinks_twice_hang_once() {
        let blinks = |reset| {
            let h = Health {
                reset: Some(reset),
                ..Health::default()
            };
            // Count rising edges over one period.
            let mut edges = 0;
            let mut was_on = false;
            for t in 0..RESET_BLINK_PERIOD_MS {
                let c = status_color(h, t);
                assert_eq!((c.g, c.b), (0, 0));
                let on = c.r > 0;
                if on && !was_on {
                    edges += 1;
                }
                was_on = on;
            }
            edges
        };
        assert_eq!(blinks(AbnormalReset::Hang), 1);
        assert_eq!(blinks(AbnormalReset::Panic), 2);
    }

    #[test]
    fn reset_notice_expires_into_heartbeat() {
        let h = Health {
            reset: Some(AbnormalReset::Hang),
            ..Health::default()
        };
        let after = RESET_NOTICE_MS + HEARTBEAT_PERIOD_MS * 10;
        assert_eq!(status_color(h, after + HEARTBEAT_PULSE_MS / 2).r, 0);
        assert!(lit_samples(h, after, after + HEARTBEAT_PERIOD_MS) > 0);
    }

    #[test]
    fn pattern_is_mostly_dark() {
        let lit = lit_samples(Health::default(), 0, HEARTBEAT_PERIOD_MS);
        assert!(lit * 2 < HEARTBEAT_PERIOD_MS as usize);
    }
}
