//! Production fault handling: never hang, always end in a watchdog reset.
//!
//! There is no debug probe in this product, so a panic or hard fault does
//! not halt for a debugger. Instead the handler:
//!
//! 1. arms the watchdog for a short timeout (even if a fault happened
//!    during boot, before the supervisor had armed it) and leaves the
//!    panic marker in a watchdog scratch register (see [`crate::reset`]);
//! 2. logs the message, best effort (only reaches the host with the
//!    `usb-log` feature, and only if core 0 is still running);
//! 3. disables interrupts on the faulting core and parks it.
//!
//! The supervisor on core 0 checks the panic marker before every feed and
//! stops feeding once it is set, so the chip resets within
//! [`FAULT_RESET_DELAY_US`]. In the worst case, a feed lands in the instant
//! before the marker is written and the reset comes one normal watchdog
//! timeout (2 s) later. The next boot reports the panic on the status LED
//! (two red blinks).
//!
//! # Stack overflow
//!
//! Both cores have an MPU guard region below their stack. On the
//! Cortex-M0+ an overflow into it cannot reach the `HardFault` handler: entering the
//! handler pushes the exception frame onto the same overflowed stack, so the
//! core *locks up* instead. The panic marker is then never written. The
//! locked-up core stops making progress, the supervisor stops feeding, and
//! the next boot reports the reset as a hang (one red blink), not a panic.
//! A single stack frame larger than the 32-byte guard could also skip it.

use core::panic::PanicInfo;

use cortex_m_rt::{ExceptionFrame, exception};

use crate::reset;

/// Watchdog timeout armed by the fault handlers. Long enough for a log
/// line to reach a USB host if the other core is still running.
const FAULT_RESET_DELAY_US: u32 = 500_000;

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    // Arm first: if logging itself faults, the reset still happens.
    reset::arm_for_panic(FAULT_RESET_DELAY_US);
    log::error!("panic: {info}");
    park()
}

// SAFETY: required by `cortex-m-rt` for this signature (the handler runs
// with a possibly corrupted stack and must not return). It only writes
// watchdog registers and parks the core.
#[allow(unsafe_code)]
#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    reset::arm_for_panic(FAULT_RESET_DELAY_US);
    park()
}

/// Stops the calling core for good.
fn park() -> ! {
    cortex_m::interrupt::disable();
    loop {
        cortex_m::asm::wfi();
    }
}
