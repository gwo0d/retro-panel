//! Hardware-independent policy for the retro panel firmware.
//!
//! The firmware crate (`retro-panel-firmware`) only builds for
//! `thumbv6m-none-eabi`, so anything worth unit-testing lives here instead:
//! pure functions and small state machines with no access to registers,
//! clocks or peripherals. The firmware feeds them raw readings and
//! timestamps and acts on what they return.
//!
//! * [`button`]: press-duration thresholds and their actions.
//! * [`brightness`]: stepping through the user brightness levels.
//! * [`supervisor`]: deciding whether both cores are alive enough to feed
//!   the hardware watchdog.
//! * [`entropy`]: the boot-time entropy sources, their health monitors and
//!   the sampling plan.
//! * [`status`]: the on-board status LED's colour over time.
//! * [`overlay`]: panel images shown by core 0 over the game output (the
//!   bootloader warning, the brightness indicator) and which one is up.
//! * [`pacer`]: core 1's frame cadence and wake-up time.
//! * [`layout_test`]: the chain-order / colour-order test pattern.
//! * [`redundancy`]: the triple-redundant firmware image: seal, majority
//!   vote, repair, provisioning and scrubbing.
//!
//! Run the tests on the host with `cargo test-logic` from `firmware/`.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod brightness;
pub mod button;
pub mod entropy;
pub mod layout_test;
pub mod overlay;
pub mod pacer;
pub mod redundancy;
pub mod status;
pub mod supervisor;
