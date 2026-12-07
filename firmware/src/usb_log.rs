//! Optional logging over USB CDC-ACM serial (feature `usb-log`).
//!
//! With the feature on, the board enumerates as a USB serial port and every
//! `log` record from either core is written to it as
//! `[LEVEL core] message`. Open the port with any terminal, e.g.
//! `screen /dev/tty.usbmodem* 115200` (the baud rate is ignored).
//!
//! Records go into a fixed-size buffer guarded by a critical section; if
//! nobody is reading, the buffer fills and new records are dropped, so
//! logging never blocks either core. Without the feature no logger is
//! installed and every `log` macro is a cheap no-op.

use core::fmt::Write as _;

use embassy_rp::Peri;
use embassy_rp::multicore::{CoreId, current_core};
use embassy_rp::peripherals::USB;
use embassy_rp::usb::Driver;
use embassy_usb_logger::{DummyHandler, LoggerState, UsbLogger, Writer};
use log::{LevelFilter, Record};
use static_cell::StaticCell;

use crate::board::Irqs;

/// Bytes of log text buffered while the host is not reading.
const LOG_BUFFER_BYTES: usize = 2048;

/// Most detailed level emitted.
const LOG_LEVEL: LevelFilter = LevelFilter::Info;

static LOGGER: UsbLogger<LOG_BUFFER_BYTES, DummyHandler> = UsbLogger::with_custom_style(format);
static STATE: StaticCell<LoggerState<'static>> = StaticCell::new();

/// Formats one record, tagged with its level and the core that logged it.
fn format(record: &Record<'_>, writer: &mut Writer<'_, LOG_BUFFER_BYTES>) {
    let core = match current_core() {
        CoreId::Core0 => 0,
        CoreId::Core1 => 1,
    };
    // The writer never fails; a full buffer silently truncates.
    let _ = write!(
        writer,
        "[{:<5} {core}] {}\r\n",
        record.level(),
        record.args()
    );
}

/// Installs the USB logger as the `log` backend.
///
/// Must be called once, on core 0, before core 1 starts and before any
/// other code logs.
pub(crate) fn install() {
    // SAFETY: `set_logger_racy` and `set_max_level_racy` must not run
    // concurrently with each other or with any logging. This is called
    // exactly once, first thing in `main`, while only core 0 is running and
    // before the executor (and so any task or interrupt that logs) starts.
    // The safe `log::set_logger` is unavailable: thumbv6m has no atomic
    // compare-and-swap.
    #[allow(unsafe_code)]
    unsafe {
        if log::set_logger_racy(&LOGGER).is_ok() {
            log::set_max_level_racy(LOG_LEVEL);
        }
    }
}

/// Runs the USB device and drains the log buffer to the host forever.
#[embassy_executor::task]
pub(crate) async fn usb_log_task(usb: Peri<'static, USB>) -> ! {
    let driver = Driver::new(usb, Irqs);
    LOGGER.run(STATE.init(LoggerState::new()), driver).await
}
