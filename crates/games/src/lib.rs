//! The self-playing games and the mode director that switches between them.
//!
//! Each game module contains its rules and an AI player that chooses moves
//! from the live game state. [`catalog`] wraps them in one enum so a single
//! [`Session`](retro_engine::session::Session) can run any of them without
//! allocation or dynamic dispatch. [`director`] owns the mode cycle the
//! button steps through.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod bricks;
pub mod catalog;
pub mod director;
pub mod racer;
pub mod rally;
pub mod snake;
pub mod stacker;
