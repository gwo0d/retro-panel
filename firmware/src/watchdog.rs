//! The watchdog supervisor (core 0).
//!
//! Arms the hardware watchdog and feeds it only while *both* cores are
//! making progress (decided by [`fw_logic::supervisor`]). If either core
//! hangs or deadlocks, feeding stops and the watchdog resets the whole chip
//! within about [`STALL_LIMIT_MS`] + [`WATCHDOG_TIMEOUT`]. A panic on either
//! core is noticed sooner: the supervisor stops feeding as soon as it sees
//! the panic marker, so the short timeout the panic handler armed stands
//! (see [`crate::panic`]).

use embassy_rp::watchdog::Watchdog;
use embassy_time::{Duration, Instant, Ticker};
use fw_logic::supervisor::{STALL_LIMIT_MS, Supervisor, Verdict};

use crate::ipc::{OUTPUT_PROGRESS, SIM_PROGRESS, progress};
use crate::reset;

/// Hardware watchdog timeout. Must stay under the RP2040's maximum of
/// about 8.3 s (24-bit counter, decremented twice per microsecond).
pub(crate) const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the supervisor checks progress (and, if healthy, feeds).
const CHECK_PERIOD: Duration = Duration::from_millis(250);

const _: () = assert!(WATCHDOG_TIMEOUT.as_micros() < 0x00FF_FFFF / 2);
const _: () = assert!(CHECK_PERIOD.as_millis() * 4 <= WATCHDOG_TIMEOUT.as_millis());

/// Supervises both cores forever.
#[embassy_executor::task]
pub(crate) async fn supervisor_task(mut watchdog: Watchdog) -> ! {
    reset::mark_armed(&mut watchdog);
    // A debug probe halting the cores should not trigger a reset.
    watchdog.pause_on_debug(true);
    watchdog.start(WATCHDOG_TIMEOUT);

    let mut supervisor = Supervisor::new(
        progress(&OUTPUT_PROGRESS),
        progress(&SIM_PROGRESS),
        Instant::now().as_millis(),
    );
    let mut ticker = Ticker::every(CHECK_PERIOD);
    loop {
        ticker.next().await;
        let verdict = supervisor.check(
            progress(&OUTPUT_PROGRESS),
            progress(&SIM_PROGRESS),
            Instant::now().as_millis(),
        );
        if reset::panic_pending(&mut watchdog) {
            // The panic handler armed a short timeout; feeding would
            // replace it with the normal one.
            log::error!("supervisor: a core panicked; letting the watchdog reset the chip");
            break;
        }
        match verdict {
            Verdict::Healthy => watchdog.feed(WATCHDOG_TIMEOUT),
            Verdict::Stalled { io_core, sim_core } => {
                log::error!(
                    "supervisor: no progress for {STALL_LIMIT_MS} ms \
                     (I/O core stalled: {io_core}, simulation core stalled: {sim_core}); \
                     letting the watchdog reset the chip"
                );
                break;
            }
        }
    }
    // A stall is latched: even if the stalled core recovers, a reset gives
    // a known-good state, so stop feeding for good and wait for it.
    loop {
        ticker.next().await;
    }
}
