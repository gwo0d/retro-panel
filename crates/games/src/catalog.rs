//! Static dispatch over every game.

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::game::{Game, Status};
use retro_engine::rng::Rng;

use crate::bricks::Bricks;
use crate::racer::Racer;
use crate::rally::Rally;
use crate::snake::Snake;
use crate::stacker::Stacker;

/// Identifies a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameKind {
    /// Snake: eat food, grow, don't bite yourself.
    Snake,
    /// Falling-block stacking puzzle.
    Stacker,
    /// Two-paddle tennis rally, AI against AI.
    Rally,
    /// Brick breaker.
    Bricks,
    /// Lane-dodging racer.
    Racer,
}

impl GameKind {
    /// Every game, in button-cycle order.
    pub const ALL: [Self; 5] = [
        Self::Snake,
        Self::Stacker,
        Self::Rally,
        Self::Bricks,
        Self::Racer,
    ];

    /// The game after this one, wrapping around.
    #[must_use]
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&k| k == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// A fresh, not-yet-reset instance of this game.
    pub fn instantiate(self) -> AnyGame {
        match self {
            Self::Snake => AnyGame::Snake(Snake::default()),
            Self::Stacker => AnyGame::Stacker(Stacker::default()),
            Self::Rally => AnyGame::Rally(Rally::default()),
            Self::Bricks => AnyGame::Bricks(Bricks::default()),
            Self::Racer => AnyGame::Racer(Racer::default()),
        }
    }
}

/// Any one of the games.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // Exactly one lives at a time, statically.
pub enum AnyGame {
    /// See [`Snake`].
    Snake(Snake),
    /// See [`Stacker`].
    Stacker(Stacker),
    /// See [`Rally`].
    Rally(Rally),
    /// See [`Bricks`].
    Bricks(Bricks),
    /// See [`Racer`].
    Racer(Racer),
}

impl AnyGame {
    /// Which game this is.
    pub const fn kind(&self) -> GameKind {
        match self {
            Self::Snake(_) => GameKind::Snake,
            Self::Stacker(_) => GameKind::Stacker,
            Self::Rally(_) => GameKind::Rally,
            Self::Bricks(_) => GameKind::Bricks,
            Self::Racer(_) => GameKind::Racer,
        }
    }
}

macro_rules! dispatch {
    ($self:expr, $g:ident => $body:expr) => {
        match $self {
            AnyGame::Snake($g) => $body,
            AnyGame::Stacker($g) => $body,
            AnyGame::Rally($g) => $body,
            AnyGame::Bricks($g) => $body,
            AnyGame::Racer($g) => $body,
        }
    };
}

impl Game for AnyGame {
    fn name(&self) -> &'static str {
        dispatch!(self, g => g.name())
    }
    fn orientation(&self) -> Orientation {
        dispatch!(self, g => g.orientation())
    }
    fn reset(&mut self, rng: &mut Rng) {
        dispatch!(self, g => g.reset(rng));
    }
    fn tick(&mut self, rng: &mut Rng) -> Status {
        dispatch!(self, g => g.tick(rng))
    }
    fn tick_interval_ms(&self) -> u32 {
        dispatch!(self, g => g.tick_interval_ms())
    }
    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        dispatch!(self, g => g.render(canvas, now_ms));
    }
    fn score(&self) -> u32 {
        dispatch!(self, g => g.score())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_cycles_through_every_game() {
        let mut k = GameKind::ALL[0];
        for expected in GameKind::ALL
            .iter()
            .cycle()
            .skip(1)
            .take(GameKind::ALL.len())
        {
            k = k.next();
            assert_eq!(k, *expected);
        }
    }

    #[test]
    fn instantiate_matches_kind() {
        for k in GameKind::ALL {
            assert_eq!(k.instantiate().kind(), k);
        }
    }
}
