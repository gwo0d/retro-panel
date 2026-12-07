//! Retro panel firmware for the Pimoroni Tiny2040 (RP2040) driving an
//! Adafruit `NeoPixel` Shield (40 RGBW pixels, 8 × 5).
//!
//! The panel shows retro games played live by on-device AI players
//! (`retro-games`); the mode button steps through them.
//!
//! # Threading model
//!
//! Both RP2040 cores run their own embassy thread-mode executor. They share
//! nothing except the synchronised items in [`ipc`].
//!
//! **Core 1: simulation.** One task, [`sim::simulation_task`]: owns the
//! game director (all game rules and AI search), applies commands from
//! core 0, advances the games at their tick deadlines, renders at ~60 Hz
//! and publishes each frame to core 0 through a latest-value
//! [`Signal`](embassy_sync::signal::Signal). It never touches a
//! peripheral, so a slow AI decision can never delay LED output or input.
//!
//! **Core 0: I/O.** Five tasks (six with `usb-log`):
//! * [`panel::panel_task`]: takes the newest frame, runs the output
//!   pipeline (brightness, gamma, current limit, layout) and streams it to
//!   the LEDs with PIO0 + DMA; owns brightness and overlays.
//! * [`input::button_task`]: debounced button, press classification.
//! * [`watchdog::supervisor_task`]: feeds the hardware watchdog only while
//!   both cores make progress.
//! * [`status::status_led_task`]: the on-board RGB LED.
//! * [`redundancy::scrub_task`]: checks one sector of the triple-redundant
//!   firmware image per second and repairs it from the other copies.
//! * `usb_log::usb_log_task` (feature `usb-log`): USB serial logging.
//!
//! All interrupts (PIO, DMA, timer alarm, USB) are enabled from core 0 and
//! so are serviced there; core 1's timers are woken through the shared
//! time driver.
//!
//! **Cross-core synchronisation** uses `embassy-sync` over
//! `CriticalSectionRawMutex`. embassy-rp's `critical-section-impl` takes a
//! hardware spinlock as well as masking interrupts, so it excludes the
//! other core. Progress counters are single-writer `AtomicU32`s
//! (load/store only: `thumbv6m` has no atomic read-modify-write).
//!
//! # Boot sequence
//!
//! 1. Initialise the HAL; read and clear the previous reset cause.
//! 2. Check and heal the firmware image ([`redundancy::boot_check`]):
//!    vote on every protected sector and repair the odd copy out, or copy
//!    a newly flashed build into the backups. This comes first so that the
//!    least code possible runs before damage is repaired.
//! 3. Collect entropy (core 0, blocking, bounded) and seed the PRNG.
//! 4. Start core 1 with the seeded PRNG.
//! 5. Run the core 0 tasks; the supervisor arms the watchdog.
//!
//! # Faults
//!
//! See [`panic`](mod@crate::panic): any panic or hard fault ends in a watchdog reset, and the
//! next boot reports it on the status LED.

#![no_std]
#![no_main]

mod board;
mod bootloader;
mod entropy;
mod input;
mod ipc;
mod panel;
mod panic;
mod redundancy;
mod reset;
mod sim;
mod status;
#[cfg(feature = "usb-log")]
mod usb_log;
mod watchdog;

use embassy_executor::{Executor, SpawnError, SpawnToken, Spawner};
use embassy_rp::multicore::{Stack, spawn_core1};
use embassy_rp::watchdog::Watchdog;
use fw_logic::status::Health;
use retro_engine::rng::Rng;
use static_cell::{ConstStaticCell, StaticCell};

use crate::board::{Board, BoardFlash};

/// Core 1's stack. Game state lives in the simulation task's static
/// storage, not here; the stack only holds call frames, including the AI
/// players' search. 64 KiB is generous for that and leaves most of the
/// 256 KiB of RAM for core 0's stack (the rest of RAM) and statics.
/// `spawn_core1` installs an MPU guard below it, so an overflow stops the
/// core instead of silently corrupting memory, and the watchdog resets the
/// chip (see [`panic`](mod@crate::panic) for how that is reported).
const CORE1_STACK_BYTES: usize = 64 * 1024;

static CORE1_STACK: ConstStaticCell<Stack<CORE1_STACK_BYTES>> = ConstStaticCell::new(Stack::new());
static CORE0_EXECUTOR: StaticCell<Executor> = StaticCell::new();
static CORE1_EXECUTOR: StaticCell<Executor> = StaticCell::new();

#[cortex_m_rt::entry]
fn main() -> ! {
    // `spawn_core1` guards core 1's stack; core 0's guard is opt-in. Its
    // stack grows down towards the end of `.bss` (cortex-m-rt's
    // `_stack_end`), where the shared statics live, so without the guard an
    // overflow would corrupt them silently.
    let core0_guard = embassy_rp::install_core0_stack_guard();

    #[cfg(feature = "usb-log")]
    usb_log::install();
    if core0_guard.is_err() {
        log::warn!("boot: core 0 stack guard not installed (MPU already configured)");
    }

    let board = Board::new(embassy_rp::init(embassy_rp::config::Config::default()));

    let mut watchdog = Watchdog::new(board.watchdog);
    let reset_cause = reset::take_reset_cause(&mut watchdog);
    match reset_cause.abnormal() {
        Some(kind) => log::error!("boot: previous run ended abnormally ({kind:?})"),
        None => log::info!("boot: reset cause {reset_cause:?}"),
    }

    let mut flash = BoardFlash::new_blocking(board.flash);
    let scrub_seal = redundancy::boot_check(&mut flash);

    let (seed, report) = entropy::gather(board.entropy, &mut flash, &[reset_cause.code()]);
    for (source, failure) in report.failed_sources() {
        log::warn!("entropy: {} unusable ({failure:?})", source.name());
    }
    log::info!(
        "entropy: {} bits credited from {} samples in {} rounds{}",
        report.credited_bits,
        report.samples,
        report.rounds,
        if report.degraded() { " (DEGRADED)" } else { "" }
    );
    let health = Health {
        entropy_degraded: report.degraded(),
        reset: reset_cause.abnormal(),
        flash: ipc::FLASH_PROTECTION.get(),
    };
    let rng = Rng::from_seed(seed);

    spawn_core1(board.core1, CORE1_STACK.take(), move || {
        CORE1_EXECUTOR
            .init(Executor::new())
            .run(|spawner| spawn(spawner, sim::simulation_task(rng)))
    });

    CORE0_EXECUTOR.init(Executor::new()).run(|spawner| {
        spawn(spawner, panel::panel_task(board.panel));
        spawn(spawner, input::button_task(board.button));
        spawn(spawner, status::status_led_task(board.status_led, health));
        spawn(spawner, watchdog::supervisor_task(watchdog));
        if let Some(seal) = scrub_seal {
            spawn(spawner, redundancy::scrub_task(flash, seal));
        }
        #[cfg(feature = "usb-log")]
        spawn(spawner, usb_log::usb_log_task(board.usb));
    })
}

/// Spawns a task.
///
/// Every task here is spawned exactly once and has a pool of one, so the
/// error is unreachable; if a future edit broke that, failing loudly at
/// boot (panic → watchdog reset, see [`panic`](mod@crate::panic)) beats running without a
/// task.
fn spawn<S>(spawner: Spawner, token: Result<SpawnToken<S>, SpawnError>) {
    match token {
        Ok(token) => spawner.spawn(token),
        Err(e) => panic!("task pool exhausted: {e:?}"),
    }
}
