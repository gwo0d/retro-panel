//! The interface every simulated game implements.
//!
//! A game is split into **rules** (the state and the legal moves) and a
//! **player** (an AI that looks at the state and chooses a move). [`Game::tick`]
//! asks the player for a decision and then applies it under the rules,
//! exactly as a human would play through a controller. Players only see
//! information a human player would (for example, Stacker shows the current
//! and next piece, never the rest of the bag), and they never replay
//! scripted move lists.

use crate::canvas::{Canvas, Orientation};
use crate::rng::Rng;

/// What happened during a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// The game continues.
    Running,
    /// The game has ended. The session will show an end animation and
    /// then call [`Game::reset`].
    Over(Outcome),
}

/// How a finished game ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// The player completed the game (for example, the snake filled the board).
    Won,
    /// The player lost.
    Lost,
    /// The game ended without a winner or a loser (for example, an AI-vs-AI
    /// match reached its point limit, or a step cap stopped a stalled game).
    Ended,
}

/// A self-playing game.
///
/// Implementations must be allocation-free, must never panic on any
/// reachable state, and must bound the work done by one [`tick`](Game::tick)
/// (worst case well under one tick interval on a 125 MHz Cortex-M0+).
pub trait Game {
    /// Human-readable name, for logs and the simulator.
    fn name(&self) -> &'static str;

    /// How the game's canvas is laid on the panel.
    fn orientation(&self) -> Orientation;

    /// Starts a fresh game. Called before the first tick and after every
    /// game over.
    fn reset(&mut self, rng: &mut Rng);

    /// Advances the simulation by one step: the AI chooses a move from the
    /// current state and the rules apply it.
    fn tick(&mut self, rng: &mut Rng) -> Status;

    /// How long to wait before the next tick, in milliseconds. May change as
    /// the game speeds up. Must be at least 1.
    fn tick_interval_ms(&self) -> u32;

    /// Draws the current state. `now_ms` is a monotonic clock for purely
    /// cosmetic animation (blinking, pulsing); game state must not depend on
    /// it. The canvas has already been cleared to black.
    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64);

    /// The current score, or a game-specific progress measure.
    fn score(&self) -> u32 {
        0
    }
}
