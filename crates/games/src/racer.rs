//! Racer: a lane-dodging driving game played by an AI player.
//!
//! The panel is held in portrait: five lanes, eight rows. The player's car
//! drives along the bottom row while oncoming traffic scrolls down from the
//! top, faster and denser as the race goes on. Reaching the finish line
//! wins; touching a car loses.
//!
//! The code is split into private submodules:
//!
//! * `rules`: the road, traffic, scrolling and end conditions.
//! * `ai`: the player, which plans a path through the visible traffic
//!   every tick.
//! * `render`: colours and drawing.
//!
//! [`Racer::tick`](Game::tick) asks the player for a steer and applies it
//! under the rules, like a controller input.

mod ai;
mod render;
mod rules;

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::game::{Game, Outcome, Status};
use retro_engine::rng::Rng;

use crate::racer::ai::Player;
use crate::racer::rules::{Race, RaceState, Steer};

/// Milliseconds per tick. The player can change lane once per tick, and the
/// road scrolls every few ticks (fewer as the race speeds up), so a full
/// race lasts a little under two minutes.
const TICK_MS: u32 = 50;

/// The racer game: one race driven by one AI player.
#[derive(Clone, Debug, Default)]
pub struct Racer {
    race: Race,
    player: Player,
}

/// Maps the race's state onto the engine's game status.
const fn status_of(state: RaceState) -> Status {
    match state {
        RaceState::Racing => Status::Running,
        RaceState::Crashed { .. } => Status::Over(Outcome::Lost),
        RaceState::Finished => Status::Over(Outcome::Won),
        RaceState::Abandoned => Status::Over(Outcome::Ended),
    }
}

impl Game for Racer {
    fn name(&self) -> &'static str {
        "Racer"
    }

    fn orientation(&self) -> Orientation {
        rules::ORIENTATION
    }

    fn reset(&mut self, rng: &mut Rng) {
        self.race = Race::new();
        self.player = Player::new(rng);
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        if self.race.state() != RaceState::Racing {
            return status_of(self.race.state());
        }
        let steer = self.player.decide(&self.race, rng);
        // The player only returns legal inputs; should that ever fail,
        // holding the lane is always legal, so the race still advances.
        let state = self
            .race
            .step(steer, rng)
            .or_else(|_| self.race.step(Steer::Straight, rng))
            .unwrap_or(RaceState::Abandoned);
        status_of(state)
    }

    fn tick_interval_ms(&self) -> u32 {
        TICK_MS
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        render::draw(&self.race, canvas, now_ms);
    }

    fn score(&self) -> u32 {
        u32::from(self.race.distance())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::racer::render::{CRASH_EMBER, CRASH_HOT, PLAYER_COLOR};
    use crate::racer::rules::{FINISH_DISTANCE, LANES, MAX_RACE_TICKS, PLAYER_ROW, ROWS};
    use retro_engine::canvas::Frame;
    use retro_engine::color::Rgbw;
    use std::println;
    use std::vec::Vec;

    fn seeded(seed: u32) -> (Racer, Rng) {
        let mut rng = Rng::from_seed([seed, seed ^ 0xDEAD_BEEF, 17, seed.rotate_left(13)]);
        let mut game = Racer::default();
        game.reset(&mut rng);
        (game, rng)
    }

    /// Plays one game to the end exactly as [`Racer::tick`] does, but
    /// asserting that every decision is legal rather than falling back.
    fn play(seed: u32) -> (Outcome, u32, Racer) {
        let (mut game, mut rng) = seeded(seed);
        for _ in 0..=MAX_RACE_TICKS {
            let steer = game.player.decide(&game.race, &mut rng);
            let state = game.race.step(steer, &mut rng);
            assert!(state.is_ok(), "seed {seed}: illegal {steer:?}");
            if let Status::Over(outcome) = status_of(game.race.state()) {
                return (outcome, game.race.ticks(), game);
            }
        }
        panic!("seed {seed}: game did not end within {MAX_RACE_TICKS} ticks");
    }

    /// Plays one game to the end through the [`Game`] interface.
    fn play_through_tick(seed: u32) -> (Outcome, Racer) {
        let (mut game, mut rng) = seeded(seed);
        for _ in 0..=MAX_RACE_TICKS {
            if let Status::Over(outcome) = game.tick(&mut rng) {
                return (outcome, game);
            }
        }
        panic!("seed {seed}: game did not end within {MAX_RACE_TICKS} ticks");
    }

    #[test]
    fn plays_well_over_many_seeds_and_always_terminates() {
        const GAMES: u32 = 200;
        let mut wins = 0;
        let mut losses = 0;
        let mut ended = 0;
        let mut lengths = Vec::new();
        let mut distances = Vec::new();
        for seed in 0..GAMES {
            let (outcome, ticks, game) = play(seed);
            match outcome {
                Outcome::Won => wins += 1,
                Outcome::Lost => losses += 1,
                Outcome::Ended => ended += 1,
            }
            lengths.push(ticks);
            distances.push(game.score());
        }
        lengths.sort_unstable();
        let mean = lengths.iter().sum::<u32>() / GAMES;
        let max = *lengths.last().unwrap();
        let min = lengths[0];
        let median = lengths[lengths.len() / 2];
        let mean_distance = distances.iter().sum::<u32>() / GAMES;
        println!(
            "racer: {GAMES} games, won {wins}, lost {losses}, ended {ended}; ticks min {min} \
             median {median} mean {mean} max {max} ({TICK_MS} ms/tick); mean distance {mean_distance}"
        );
        assert_eq!(ended, 0, "the schedule always finishes before the cap");
        assert!(wins >= GAMES / 5, "the player should finish often: {wins}");
        assert!(
            losses >= GAMES / 10,
            "high speed should catch it out: {losses}"
        );
        // Games are neither trivially short nor endless.
        assert!(median * TICK_MS >= 30_000, "median {median} ticks");
        assert!(max * TICK_MS <= 240_000, "max {max} ticks");
    }

    #[test]
    fn same_seed_same_game() {
        for seed in [3, 42] {
            let (a_outcome, a) = play_through_tick(seed);
            let (b_outcome, b) = play_through_tick(seed);
            assert_eq!(a_outcome, b_outcome);
            assert_eq!(a.race, b.race);
            assert_eq!(a.player, b.player);
            // The checked replay in `play` takes the same path as `tick`.
            let (c_outcome, _, c) = play(seed);
            assert_eq!((c_outcome, &c.race), (a_outcome, &a.race));
        }
    }

    #[test]
    fn different_seeds_differ() {
        let outcomes: Vec<_> = (100..110).map(|s| play(s).1).collect();
        assert!(outcomes.windows(2).any(|w| w[0] != w[1]));
    }

    #[test]
    fn ticking_after_game_over_is_stable() {
        let (_, _, mut game) = play(7);
        let before = game.race.clone();
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        let status = game.tick(&mut rng);
        assert!(matches!(status, Status::Over(_)));
        assert_eq!(game.race, before);
    }

    #[test]
    fn default_game_is_valid_before_reset() {
        let mut game = Racer::default();
        let mut rng = Rng::from_seed([9, 9, 9, 9]);
        assert_eq!(game.tick(&mut rng), Status::Running);
        assert_eq!(game.orientation(), Orientation::Portrait);
        assert!(game.tick_interval_ms() >= 1);
    }

    fn render(game: &Racer, now_ms: u64) -> Frame {
        let mut frame = Frame::new();
        let mut canvas = Canvas::new(&mut frame, game.orientation());
        game.render(&mut canvas, now_ms);
        frame
    }

    fn portrait_pixel(frame: &mut Frame, x: i32, y: i32) -> Option<Rgbw> {
        Canvas::new(frame, Orientation::Portrait).get(x, y)
    }

    #[test]
    fn renders_every_state_without_panicking_and_moderately() {
        for seed in 0..20 {
            let (mut game, mut rng) = seeded(seed);
            let mut now = 0;
            loop {
                let mut frame = render(&game, now);
                // The player is always visible while racing.
                if game.race.state() == RaceState::Racing {
                    let lane = i32::from(game.race.lane());
                    assert_eq!(
                        portrait_pixel(&mut frame, lane, PLAYER_ROW as i32),
                        Some(PLAYER_COLOR)
                    );
                }
                // Moderate overall: well under a quarter of full scale on average.
                let total: u32 = frame
                    .rows()
                    .iter()
                    .flatten()
                    .map(|p| u32::from(p.r) + u32::from(p.g) + u32::from(p.b) + u32::from(p.w))
                    .sum();
                assert!(total < (LANES * ROWS) as u32 * 255, "too bright: {total}");
                now += u64::from(TICK_MS);
                if game.tick(&mut rng) != Status::Running {
                    break;
                }
            }
            // Animate the end screen for a while.
            for t in 0..30 {
                let _ = render(&game, now + t * 37);
            }
        }
    }

    #[test]
    fn crash_flashes() {
        let lost = (0..200).map(play).find(|(o, _, _)| *o == Outcome::Lost);
        let (_, _, game) = lost.expect("some game is lost");
        let RaceState::Crashed { lane } = game.race.state() else {
            panic!("lost without crashing");
        };
        let mut hot = render(&game, 0);
        let mut ember = render(&game, render::CRASH_FLASH_MS);
        let (x, y) = (i32::from(lane), PLAYER_ROW as i32);
        assert_eq!(portrait_pixel(&mut hot, x, y), Some(CRASH_HOT));
        assert_eq!(portrait_pixel(&mut ember, x, y), Some(CRASH_EMBER));
    }

    #[test]
    fn finish_line_is_drawn_on_a_win() {
        let won = (0..200).map(play).find(|(o, _, _)| *o == Outcome::Won);
        let (_, _, game) = won.expect("some game is won");
        assert_eq!(game.score(), u32::from(FINISH_DISTANCE));
        let mut frame = render(&game, 0);
        let lit = (0..LANES as i32)
            .filter(|&x| {
                portrait_pixel(&mut frame, x, PLAYER_ROW as i32) == Some(render::FINISH_COLOR)
            })
            .count();
        assert!(lit >= 2, "finish line under the car");
    }
}
