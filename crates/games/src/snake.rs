//! Snake, played by an AI on the 8 × 5 landscape field.
//!
//! The game is split the same way as every game on the panel:
//!
//! * `rules`: the board, legal moves, eating, scoring and the end
//!   conditions (wall, self, full field, starvation cap).
//! * `ai`: the player, which follows a randomly chosen Hamiltonian cycle
//!   (`cycle`) and takes provably safe shortcuts towards the food.
//! * `grid`: cell addressing and bit-set helpers shared by both.
//! * `render`: drawing.
//!
//! [`Snake::tick`](Game::tick) asks the player for a direction and feeds it
//! to the rules like a controller input.

mod ai;
mod cycle;
mod grid;
mod render;
mod rules;

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::game::{Game, Outcome, Status};
use retro_engine::rng::Rng;

use self::ai::Player;
use self::grid::CELL_COUNT;
use self::rules::{Board, START_LENGTH};

/// Tick interval at the start of a game, in milliseconds.
const START_TICK_MS: u32 = 200;
/// Tick interval once the snake fills the field, in milliseconds. The
/// interval shrinks linearly with length, so the long cycle-following
/// endgame moves a little faster.
const END_TICK_MS: u32 = 150;
/// Seed for [`Snake::default`], which must be a playable game before the
/// first [`Game::reset`].
const DEFAULT_SEED: [u32; 4] = [0x5EED_5A4E, 0, 0, 0];

/// A self-playing game of Snake.
#[derive(Clone, Debug)]
pub struct Snake {
    board: Board,
    player: Player,
    outcome: Option<Outcome>,
}

impl Default for Snake {
    fn default() -> Self {
        Self::new(&mut Rng::from_seed(DEFAULT_SEED))
    }
}

impl Snake {
    /// Starts a new game.
    fn new(rng: &mut Rng) -> Self {
        let board = Board::new(rng);
        let player = Player::new(&board, rng);
        Self {
            board,
            player,
            outcome: None,
        }
    }
}

impl Game for Snake {
    fn name(&self) -> &'static str {
        "Snake"
    }

    fn orientation(&self) -> Orientation {
        Orientation::Landscape
    }

    fn reset(&mut self, rng: &mut Rng) {
        *self = Self::new(rng);
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        if let Some(outcome) = self.outcome {
            return Status::Over(outcome);
        }
        let decision = self.player.decide(&self.board, rng);
        self.outcome = self.board.step(decision.direction, rng).outcome();
        self.outcome.map_or(Status::Running, Status::Over)
    }

    fn tick_interval_ms(&self) -> u32 {
        let grown = self.board.len().saturating_sub(START_LENGTH) as u32;
        let range = (CELL_COUNT - START_LENGTH) as u32;
        let speed_up = (START_TICK_MS - END_TICK_MS) * grown.min(range) / range;
        START_TICK_MS - speed_up
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        render::draw(&self.board, self.outcome, canvas, now_ms);
    }

    fn score(&self) -> u32 {
        u32::from(self.board.foods_eaten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snake::ai::Plan;
    use crate::snake::grid::Cell;
    use crate::snake::rules::STARVATION_TICKS;
    use retro_engine::canvas::Frame;
    use std::println;
    use std::vec::Vec;

    /// Hard upper bound on the length of any game: every food is reached
    /// within the starvation cap, and at most `CELL_COUNT - START_LENGTH`
    /// foods can be eaten.
    const MAX_GAME_TICKS: u32 = (CELL_COUNT - START_LENGTH + 1) as u32 * STARVATION_TICKS as u32;

    struct GameRecord {
        outcome: Outcome,
        ticks: u32,
        millis: u64,
        max_hunger: u16,
        replans: u32,
    }

    /// Plays one full game, checking the AI's guarantees on every tick.
    fn play(seed: u32) -> GameRecord {
        let mut rng = Rng::from_seed([seed, 0xA11CE, 17, 4]);
        let mut game = Snake::default();
        game.reset(&mut rng);
        let mut ticks = 0;
        let mut millis = 0;
        let mut max_hunger = 0;
        let mut replans = 0;
        loop {
            assert!(ticks < MAX_GAME_TICKS, "seed {seed}: game didn't terminate");
            assert!(game.player.invariant_holds(&game.board), "seed {seed}");
            let decision = game.player.clone().decide(&game.board, &mut rng.clone());
            assert_ne!(decision.plan, Plan::Survive, "seed {seed}");
            replans += u32::from(decision.replanned);
            assert!(
                game.board.check(decision.direction).is_safe(),
                "seed {seed}"
            );
            millis += u64::from(game.tick_interval_ms());
            let status = game.tick(&mut rng);
            ticks += 1;
            max_hunger = max_hunger.max(game.board.ticks_since_food());
            if let Status::Over(outcome) = status {
                return GameRecord {
                    outcome,
                    ticks,
                    millis,
                    max_hunger,
                    replans,
                };
            }
        }
    }

    #[test]
    fn ai_wins_every_game_over_many_seeds() {
        const GAMES: u32 = 200;
        let records: Vec<GameRecord> = (0..GAMES).map(play).collect();
        let count = |o: Outcome| records.iter().filter(|r| r.outcome == o).count();
        let (won, lost, ended) = (
            count(Outcome::Won),
            count(Outcome::Lost),
            count(Outcome::Ended),
        );
        let total_ticks: u64 = records.iter().map(|r| u64::from(r.ticks)).sum();
        let min_ticks = records.iter().map(|r| r.ticks).min().unwrap_or(0);
        let max_ticks = records.iter().map(|r| r.ticks).max().unwrap_or(0);
        let total_ms: u64 = records.iter().map(|r| r.millis).sum();
        let min_ms = records.iter().map(|r| r.millis).min().unwrap_or(0);
        let max_ms = records.iter().map(|r| r.millis).max().unwrap_or(0);
        let max_hunger = records.iter().map(|r| r.max_hunger).max().unwrap_or(0);
        let replans: u32 = records.iter().map(|r| r.replans).sum();
        println!(
            "snake AI over {GAMES} games: won {won}, lost {lost}, ended {ended}; \
             ticks mean {} min {min_ticks} max {max_ticks}; \
             duration mean {} s min {} s max {} s; longest hunger {max_hunger} ticks; {replans} re-plans",
            total_ticks / u64::from(GAMES),
            total_ms / u64::from(GAMES) / 1000,
            min_ms / 1000,
            max_ms / 1000,
        );
        assert_eq!(lost, 0, "the cycle invariant should make losing impossible");
        assert_eq!(
            ended, 0,
            "food is always reached long before the starvation cap"
        );
        assert_eq!(won, GAMES as usize);
        assert!(usize::from(max_hunger) < CELL_COUNT);
        assert!(replans > 0, "re-planning never triggered");
        // Roughly 30 s to 4 min per game on the display.
        assert!(min_ms >= 30_000 && max_ms <= 240_000, "{min_ms}..{max_ms}");
    }

    #[test]
    fn same_seed_same_game() {
        let run = |seed: u32| {
            let mut rng = Rng::from_seed([seed, 1, 2, 3]);
            let mut game = Snake::new(&mut rng);
            let mut heads = Vec::new();
            while game.tick(&mut rng) == Status::Running {
                heads.push(game.board.head());
            }
            (heads, game.outcome, game.score())
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7).0, run(8).0);
    }

    #[test]
    fn default_is_playable_and_games_differ_after_reset() {
        let mut game = Snake::default();
        assert_eq!(game.board.len(), START_LENGTH);
        assert!(game.player.invariant_holds(&game.board));
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        assert_eq!(game.tick(&mut rng), Status::Running);
        game.reset(&mut rng);
        assert_eq!(game.score(), 0);
        assert_eq!(game.outcome, None);
        assert_eq!(game.name(), "Snake");
        assert_eq!(game.orientation(), Orientation::Landscape);
    }

    #[test]
    fn finished_games_stay_finished() {
        let mut rng = Rng::from_seed([11, 0, 0, 0]);
        let mut game = Snake::new(&mut rng);
        let outcome = loop {
            if let Status::Over(o) = game.tick(&mut rng) {
                break o;
            }
        };
        let board = game.board.clone();
        for _ in 0..10 {
            assert_eq!(game.tick(&mut rng), Status::Over(outcome));
        }
        assert_eq!(game.board, board);
        assert_eq!(game.score(), u32::from(board.foods_eaten()));
    }

    #[test]
    fn tick_interval_speeds_up_within_bounds() {
        let mut rng = Rng::from_seed([5, 5, 5, 5]);
        let mut game = Snake::new(&mut rng);
        assert_eq!(game.tick_interval_ms(), START_TICK_MS);
        let mut last = START_TICK_MS;
        while game.tick(&mut rng) == Status::Running {
            let interval = game.tick_interval_ms();
            assert!((END_TICK_MS..=START_TICK_MS).contains(&interval));
            assert!(interval <= last);
            last = interval;
        }
        assert_eq!(game.tick_interval_ms(), END_TICK_MS);
    }

    /// Counts lit pixels and checks the frame's overall brightness.
    fn lit_pixels(frame: &Frame) -> usize {
        frame
            .rows()
            .iter()
            .flatten()
            .filter(|px| !px.is_black())
            .count()
    }

    #[test]
    fn render_draws_exactly_the_snake_and_food() {
        let mut rng = Rng::from_seed([21, 0, 0, 0]);
        let mut game = Snake::new(&mut rng);
        let mut frame = Frame::new();
        let mut now = 0u64;
        loop {
            for _ in 0..3 {
                frame.clear();
                game.render(&mut Canvas::new(&mut frame, game.orientation()), now);
                now += 37;
                let board = &game.board;
                assert_eq!(
                    lit_pixels(&frame),
                    board.len() + usize::from(board.food().is_some())
                );
                let head = board.head();
                assert!(!frame.get(head.x(), head.y()).unwrap().is_black());
                // Moderate overall brightness: average channel sum per pixel
                // well under one full channel.
                let total: u32 = frame
                    .rows()
                    .iter()
                    .flatten()
                    .map(|p| u32::from(p.r) + u32::from(p.g) + u32::from(p.b) + u32::from(p.w))
                    .sum();
                assert!(total / CELL_COUNT as u32 <= 200, "{total}");
            }
            if game.tick(&mut rng) != Status::Running {
                break;
            }
        }
        // The final (full-field) position animates without panicking, even
        // with a clock near the end of its range.
        for now in [0, 1_000, u64::MAX] {
            frame.clear();
            game.render(&mut Canvas::new(&mut frame, game.orientation()), now);
            assert_eq!(lit_pixels(&frame), CELL_COUNT);
        }
    }

    #[test]
    fn render_marks_a_crash() {
        let body = [
            Cell::at(7, 2).unwrap(),
            Cell::at(6, 2).unwrap(),
            Cell::at(5, 2).unwrap(),
        ];
        let mut game = Snake {
            board: Board::from_parts(&body, Some(Cell::at(0, 0).unwrap())).unwrap(),
            ..Snake::default()
        };
        let mut rng = Rng::from_seed([1, 1, 1, 1]);
        // Force a wall hit through the rules directly.
        game.outcome = game
            .board
            .step(retro_engine::geometry::Direction::Right, &mut rng)
            .outcome();
        assert_eq!(game.outcome, Some(Outcome::Lost));
        let mut frame = Frame::new();
        game.render(&mut Canvas::new(&mut frame, game.orientation()), 0);
        let head = frame.get(7, 2).unwrap();
        assert!(head.r > head.g && head.r > head.b);
    }
}
