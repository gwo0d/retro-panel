//! Everything shared between tasks and between the two cores.
//!
//! All cross-core state is either an `embassy-sync` primitive over
//! [`CriticalSectionRawMutex`] or a single-writer atomic. With embassy-rp's
//! `critical-section-impl` feature a critical section disables interrupts
//! on the calling core *and* takes hardware spinlock 31, so these
//! primitives exclude both cores, not just interrupts. Nothing else is
//! shared.
//!
//! | Item               | Writer               | Reader                 |
//! |--------------------|----------------------|------------------------|
//! | [`FRAMES`]         | core 1 simulation    | core 0 LED output      |
//! | [`SIM_COMMANDS`]   | core 0 button        | core 1 simulation      |
//! | [`OUTPUT_COMMANDS`]| core 0 button        | core 0 LED output      |
//! | [`SIM_PROGRESS`]   | core 1 simulation    | core 0 supervisor      |
//! | [`OUTPUT_PROGRESS`]| core 0 LED output    | core 0 supervisor      |

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use fw_logic::overlay::Overlay;
use retro_engine::canvas::Frame;

/// Depth of the command queues. Commands come from human button presses,
/// so a handful is plenty; if a queue is full the press is dropped (and
/// logged) rather than blocking the button task.
pub(crate) const COMMAND_QUEUE_DEPTH: usize = 4;

/// The most recent frame rendered by core 1. A [`Signal`] holds one value
/// and overwrites it, so the LED task always gets the newest frame and a
/// slow reader never builds a backlog.
pub(crate) static FRAMES: Signal<CriticalSectionRawMutex, Frame> = Signal::new();

/// Requests for the simulation on core 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SimCommand {
    /// Step to the next display mode.
    NextMode,
}

/// Commands for the simulation on core 1.
pub(crate) static SIM_COMMANDS: Channel<CriticalSectionRawMutex, SimCommand, COMMAND_QUEUE_DEPTH> =
    Channel::new();

/// Requests for the LED output task on core 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputCommand {
    /// Step to the next brightness level and briefly show it.
    CycleBrightness,
    /// Show `overlay` instead of the simulation until replaced; `None`
    /// returns to the simulation.
    Hold(Option<Overlay>),
    /// Show the bootloader notice, blank the panel, and reboot into the
    /// USB bootloader. Never returns control to the simulation.
    EnterBootloader,
}

/// Commands for the LED output task.
pub(crate) static OUTPUT_COMMANDS: Channel<
    CriticalSectionRawMutex,
    OutputCommand,
    COMMAND_QUEUE_DEPTH,
> = Channel::new();

/// Bumped by core 1 every time round its simulation loop.
pub(crate) static SIM_PROGRESS: AtomicU32 = AtomicU32::new(0);

/// Bumped by the LED output task every time round its loop.
pub(crate) static OUTPUT_PROGRESS: AtomicU32 = AtomicU32::new(0);

/// Advances a progress counter.
///
/// `thumbv6m` has no atomic read-modify-write instructions, so this is a
/// plain load and store. That is only correct because every counter has
/// exactly one writer (see the table in the module docs); readers only
/// need to see that the value changed.
pub(crate) fn bump(counter: &AtomicU32) {
    let next = counter.load(Ordering::Relaxed).wrapping_add(1);
    counter.store(next, Ordering::Relaxed);
}

/// Reads a progress counter.
pub(crate) fn progress(counter: &AtomicU32) -> u32 {
    counter.load(Ordering::Relaxed)
}
