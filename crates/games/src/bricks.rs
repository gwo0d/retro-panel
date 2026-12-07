//! Bricks: a brick breaker played by an on-device AI.
//!
//! The field is the portrait canvas (5 × 8 on the current panel). Rows of coloured bricks fill the
//! top, a two-cell paddle runs along the bottom row, and a ball with
//! sub-pixel position and velocity bounces between them. Where the ball
//! strikes the paddle sets its rebound angle. Losing the ball costs one of
//! three lives; clearing every brick moves on to the next, slightly faster
//! level; clearing the last level wins.
//!
//! The module is split along the [`Game`] contract:
//!
//! * `rules`: the state, the physics, scoring, lives, levels and end
//!   detection. It accepts one paddle move per tick.
//! * `ai`: the player. It predicts the ball by simulating it forward and
//!   chooses which part of the paddle to strike with so the return aims at
//!   the remaining bricks, with human-like delays and misjudgements.
//! * `render`: drawing.
//!
//! [`Bricks::tick`](Game::tick) asks the player for a move and then applies
//! it under the rules, like a controller input.

mod ai;
mod render;
mod rules;

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::game::{Game, Status};
use retro_engine::rng::Rng;

use self::ai::Player;
use self::rules::Field;

/// Milliseconds between ticks. The ball's speed is set per level in
/// sub-pixels per tick, so the tick rate stays fixed.
const TICK_INTERVAL_MS: u32 = 70;

/// The Bricks game: the field plus the AI playing it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bricks {
    field: Field,
    player: Player,
}

impl Game for Bricks {
    fn name(&self) -> &'static str {
        "Bricks"
    }

    fn orientation(&self) -> Orientation {
        rules::ORIENTATION
    }

    fn reset(&mut self, rng: &mut Rng) {
        self.field = Field::new(rng);
        self.player = Player::new(rng);
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        let mv = self.player.decide(&self.field, rng);
        self.field.apply(mv, rng)
    }

    fn tick_interval_ms(&self) -> u32 {
        TICK_INTERVAL_MS
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        render::draw(&self.field, canvas, now_ms);
    }

    fn score(&self) -> u32 {
        self.field.score()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_engine::canvas::Frame;
    use retro_engine::color::Rgbw;
    use retro_engine::game::Outcome;

    fn new_game(seed: u32) -> (Bricks, Rng) {
        let mut rng = Rng::from_seed([seed, 17, 29, 43]);
        let mut game = Bricks::default();
        game.reset(&mut rng);
        (game, rng)
    }

    /// Plays to the end, calling `each` with the game after every tick.
    fn play_out(seed: u32, mut each: impl FnMut(&Bricks, u64)) -> Outcome {
        let (mut game, mut rng) = new_game(seed);
        let mut now = 0u64;
        for _ in 0..=rules::MAX_TICKS {
            now += u64::from(game.tick_interval_ms());
            let status = game.tick(&mut rng);
            each(&game, now);
            if let Status::Over(outcome) = status {
                return outcome;
            }
        }
        panic!("seed {seed}: game did not end");
    }

    #[test]
    fn metadata() {
        let game = Bricks::default();
        assert_eq!(game.name(), "Bricks");
        assert_eq!(game.orientation(), Orientation::Portrait);
        assert!(game.tick_interval_ms() >= 1);
        assert_eq!(game.score(), 0);
    }

    #[test]
    fn same_seed_same_game() {
        let (mut a, mut rng_a) = new_game(99);
        let (mut b, mut rng_b) = new_game(99);
        for _ in 0..rules::MAX_TICKS {
            let sa = a.tick(&mut rng_a);
            let sb = b.tick(&mut rng_b);
            assert_eq!(sa, sb);
            assert_eq!(a, b);
            if sa != Status::Running {
                break;
            }
        }
        let (c, _) = new_game(100);
        let (d, _) = new_game(99);
        assert_ne!(c.player, d.player, "different seeds should differ");
    }

    #[test]
    fn default_game_can_render_and_tick() {
        let mut game = Bricks::default();
        let mut frame = Frame::new();
        game.render(&mut Canvas::new(&mut frame, Orientation::Portrait), 0);
        assert_ne!(frame, Frame::new());
        let mut rng = Rng::from_seed([0; 4]);
        assert_eq!(game.tick(&mut rng), Status::Running);
    }

    #[test]
    fn renders_every_state_within_bounds_and_brightness() {
        for seed in 0..10 {
            play_out(seed, |game, now| {
                for t in [now, now + 128, now + 300] {
                    let mut frame = Frame::new();
                    let mut canvas = Canvas::new(&mut frame, game.orientation());
                    game.render(&mut canvas, t);
                    let lit: usize = frame
                        .rows()
                        .iter()
                        .flatten()
                        .filter(|px| !px.is_black())
                        .count();
                    assert!(lit > 0, "seed {seed}: blank frame");
                    for px in frame.rows().iter().flatten() {
                        let total = u32::from(px.r) + u32::from(px.g) + u32::from(px.b);
                        assert!(total + u32::from(px.w) <= 400, "too bright: {px:?}");
                    }
                }
            });
        }
    }

    #[test]
    fn ball_and_paddle_are_drawn() {
        let (game, _) = new_game(5);
        let mut frame = Frame::new();
        let mut canvas = Canvas::new(&mut frame, Orientation::Portrait);
        game.render(&mut canvas, 0);
        let (bx, by) = game.field.ball().cell();
        assert!(canvas.get(bx, by).is_some_and(|c| c.w > 0));
        let p = game.field.paddle_x();
        assert!(
            canvas
                .get(p, rules::PADDLE_ROW)
                .is_some_and(|c| c != Rgbw::BLACK)
        );
        assert!(
            canvas
                .get(p + 1, rules::PADDLE_ROW)
                .is_some_and(|c| c != Rgbw::BLACK)
        );
    }

    #[test]
    fn score_rises_during_play() {
        let mut best = 0;
        play_out(3, |game, _| best = best.max(game.score()));
        assert!(best > 0);
    }
}
