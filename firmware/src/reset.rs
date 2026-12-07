//! Why the chip last reset, and the bookkeeping that makes that knowable.
//!
//! The RP2040 watchdog's `REASON` register says whether the last reset came
//! from the watchdog timer, but the boot ROM and `picotool` also reboot
//! through the watchdog timer. Like the Pico SDK, the firmware therefore
//! writes a marker to scratch register 4 when it arms the watchdog: a timer
//! reset with the marker present was *our* watchdog biting. The panic
//! handler additionally leaves [`PANIC_MARKER`] in scratch register 0, so a
//! panic can be told apart from a hang.
//!
//! The watchdog scratch registers survive a watchdog reset but not a
//! power cycle. Scratch 4–7 are also used by the boot ROM for its own
//! reboot protocol; the marker value cannot collide with the ROM's.

use embassy_rp::pac;
use embassy_rp::watchdog::{ResetReason, Watchdog};
use fw_logic::status::AbnormalReset;

/// Scratch register holding [`PANIC_MARKER`] after a panic.
const PANIC_SCRATCH: usize = 0;
/// Value the panic handler leaves in [`PANIC_SCRATCH`] (ASCII "PANC").
pub(crate) const PANIC_MARKER: u32 = 0x5041_4E43;

/// Scratch register holding [`ARMED_MARKER`] while our watchdog is armed.
const ARMED_SCRATCH: usize = 4;
/// "Our watchdog is armed" marker; the Pico SDK's
/// `WATCHDOG_NON_REBOOT_MAGIC`, so the two runtimes agree.
pub(crate) const ARMED_MARKER: u32 = 0x6ab7_3121;

/// PSM `WDSEL` mask: reset everything except the ring and crystal
/// oscillators (bits 0 and 1) when the watchdog fires, as the SDK and
/// embassy-rp do.
const WATCHDOG_RESET_SELECT: u32 = 0x0001_ffff & !0b11;

/// How the previous run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResetCause {
    /// Power-on, brown-out or the RUN pin: a normal start.
    PowerOn,
    /// A deliberate reboot through the watchdog (boot ROM, `picotool`, or a
    /// forced watchdog trigger).
    Reboot,
    /// Our watchdog bit: a core hung, or a panic handler ran.
    Abnormal(AbnormalReset),
}

impl ResetCause {
    /// A small code for mixing into the entropy pool and for logs.
    pub(crate) const fn code(self) -> u32 {
        match self {
            Self::PowerOn => 0,
            Self::Reboot => 1,
            Self::Abnormal(AbnormalReset::Hang) => 2,
            Self::Abnormal(AbnormalReset::Panic) => 3,
        }
    }

    /// The abnormal reset to announce on the status LED, if any.
    pub(crate) const fn abnormal(self) -> Option<AbnormalReset> {
        match self {
            Self::Abnormal(kind) => Some(kind),
            Self::PowerOn | Self::Reboot => None,
        }
    }
}

/// Reads the reset cause and clears the markers, so the next reset is
/// judged on its own.
pub(crate) fn take_reset_cause(watchdog: &mut Watchdog) -> ResetCause {
    let armed = watchdog.get_scratch(ARMED_SCRATCH) == ARMED_MARKER;
    let panicked = watchdog.get_scratch(PANIC_SCRATCH) == PANIC_MARKER;
    watchdog.set_scratch(ARMED_SCRATCH, 0);
    watchdog.set_scratch(PANIC_SCRATCH, 0);
    match watchdog.reset_reason() {
        None => ResetCause::PowerOn,
        Some(ResetReason::TimedOut) if armed => ResetCause::Abnormal(if panicked {
            AbnormalReset::Panic
        } else {
            AbnormalReset::Hang
        }),
        Some(ResetReason::TimedOut | ResetReason::Forced) => ResetCause::Reboot,
    }
}

/// Returns `true` if a fault handler on either core has recorded a panic
/// since boot. The supervisor checks this before every feed, so it never
/// overrides the short timeout the panic handler armed.
pub(crate) fn panic_pending(watchdog: &mut Watchdog) -> bool {
    watchdog.get_scratch(PANIC_SCRATCH) == PANIC_MARKER
}

/// Records that our watchdog is about to be armed.
pub(crate) fn mark_armed(watchdog: &mut Watchdog) {
    watchdog.set_scratch(ARMED_SCRATCH, ARMED_MARKER);
}

/// Panic-path: records the panic and makes sure the watchdog will reset
/// the chip within `timeout_us`, whether or not it was already running.
///
/// Uses raw register access because the panic handler cannot own the
/// `Watchdog` driver. Every write here is idempotent, so it is harmless if
/// the other core is feeding the watchdog at the same moment. The
/// supervisor stops feeding once it sees the panic marker (see
/// [`panic_pending`]), so the worst case, a feed landing in the instant
/// before the marker is written, delays the reset to one normal timeout.
pub(crate) fn arm_for_panic(timeout_us: u32) {
    let wd = pac::WATCHDOG;
    wd.scratch0().write_value(PANIC_MARKER);
    wd.scratch4().write_value(ARMED_MARKER);
    pac::PSM
        .wdsel()
        .write_value(pac::psm::regs::Wdsel(WATCHDOG_RESET_SELECT));
    // RP2040-E1: the counter decrements twice per tick, so load 2x.
    wd.load()
        .write_value(pac::watchdog::regs::Load(timeout_us.saturating_mul(2)));
    wd.ctrl().modify(|w| w.set_enable(true));
}

// The panic path and the driver must agree on where the markers live.
const _: () = assert!(PANIC_SCRATCH == 0 && ARMED_SCRATCH == 4);
