//! Hardware-independent core of the retro panel.
//!
//! Everything in this crate is `no_std`, allocation-free and deterministic
//! given its inputs, so it runs identically on the RP2040 and in host tests
//! and the terminal simulator.
//!
//! * [`color`]: the [`Rgbw`](color::Rgbw) pixel type and colour helpers.
//! * [`canvas`]: the logical [`Frame`](canvas::Frame) and an
//!   orientation-aware [`Canvas`](canvas::Canvas) games draw into.
//! * [`geometry`]: small grid primitives shared by the games.
//! * [`fixed`]: Q8 fixed point for sub-cell positions and speeds.
//! * [`rng`]: the xoshiro128++ game PRNG.
//! * [`entropy`]: conditioning raw hardware noise into a PRNG seed.
//! * [`game`]: the [`Game`](game::Game) trait every simulation implements.
//! * [`session`]: runs one game: tick pacing, game-over animation, restart.
//! * [`output`]: frame → wire pipeline (gamma, brightness, current limit,
//!   physical pixel layout).
//! * [`board`]: the shipped panel's layout, power model and brightness
//!   levels, shared by the firmware and the simulator.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod board;
pub mod canvas;
pub mod color;
pub mod entropy;
pub mod fixed;
pub mod game;
pub mod geometry;
pub mod output;
pub mod rng;
pub mod session;

/// Width of the physical panel in pixels when viewed in landscape.
pub const PANEL_WIDTH: usize = 8;
/// Height of the physical panel in pixels when viewed in landscape.
pub const PANEL_HEIGHT: usize = 5;
/// Total number of pixels on the panel.
pub const PIXEL_COUNT: usize = PANEL_WIDTH * PANEL_HEIGHT;
