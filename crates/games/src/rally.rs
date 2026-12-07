//! Rally: a two-paddle tennis match, AI against AI, on the landscape panel.
//!
//! Two paddles, two pixels tall, guard the left and right columns. The ball
//! moves with sub-pixel precision, bounces off the top and bottom walls, and
//! comes off a paddle at an angle that depends on where it hit (edges send it
//! steeply). Every return makes it a little faster. A miss gives the opponent
//! the point; the first to five ends the match as [`Outcome::Ended`] (both
//! players are AIs, so from the panel's point of view nobody "won").
//!
//! The code is split into private submodules:
//!
//! * `rules`: the court, ball physics and scoring.
//! * `ai`: the player that decides each paddle's input from the court.
//!
//! [`Outcome::Ended`]: retro_engine::game::Outcome::Ended

mod ai;
mod rules;

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::color::Rgbw;
use retro_engine::fixed::to_cell;
use retro_engine::game::{Game, Status};
use retro_engine::rng::Rng;

use crate::rally::ai::{Personality, Player};
use crate::rally::rules::{COURT_HEIGHT, Court, PADDLE_HEIGHT, Phase, SCORED_TICKS, Side};

/// Milliseconds per tick (20 Hz).
const TICK_MS: u32 = 50;

/// Left paddle colour: azure.
const LEFT_COLOUR: Rgbw = Rgbw::rgb(0, 120, 255);
/// Right paddle colour: amber.
const RIGHT_COLOUR: Rgbw = Rgbw::rgb(255, 90, 0);
/// The ball: the white LED alone, for a clean point of light.
const BALL_COLOUR: Rgbw = Rgbw::white(190);
/// White added to a paddle in the ticks after it returns the ball.
const GLOW_COLOUR: Rgbw = Rgbw::white(90);
/// Peak brightness (of 255) of the background flash after a point.
const FLASH_LEVEL: u8 = 70;
/// Brightness (of 255) of the score pips.
const SCORE_LEVEL: u8 = 90;
/// Brightness range (of 255) the winner's score pulses through at the end.
const WIN_PULSE_MIN: u8 = 60;
/// See [`WIN_PULSE_MIN`].
const WIN_PULSE_MAX: u8 = 200;
/// Period of the winner's pulse.
const WIN_PULSE_PERIOD_MS: u64 = 600;
/// Blink period of the ball while waiting to be served.
const SERVE_BLINK_PERIOD_MS: u64 = 400;
/// Part of each blink period in which the waiting ball is lit.
const SERVE_BLINK_ON_MS: u64 = 260;

/// A self-playing Rally match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rally {
    court: Court,
    players: [Player; 2],
}

impl Default for Rally {
    /// A match ready to serve, with two default-personality players. Call
    /// [`Game::reset`] for a randomised match.
    fn default() -> Self {
        Self {
            court: Court::default(),
            players: [
                Player::new(Side::Left, Personality::default()),
                Player::new(Side::Right, Personality::default()),
            ],
        }
    }
}

impl Rally {
    /// The match state.
    #[cfg(test)]
    const fn court(&self) -> &Court {
        &self.court
    }
}

impl Game for Rally {
    fn name(&self) -> &'static str {
        "Rally"
    }

    fn orientation(&self) -> Orientation {
        rules::ORIENTATION
    }

    fn reset(&mut self, rng: &mut Rng) {
        let left = Personality::random(rng);
        let right = Personality::random(rng);
        self.players = [
            Player::new(Side::Left, left),
            Player::new(Side::Right, right),
        ];
        self.court = Court::new_match(rng);
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        let [left, right] = &mut self.players;
        let moves = [
            left.decide(&self.court, rng),
            right.decide(&self.court, rng),
        ];
        self.court.step(moves, rng)
    }

    fn tick_interval_ms(&self) -> u32 {
        TICK_MS
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        let court = &self.court;
        match court.phase() {
            Phase::Scored { scorer, ticks_left } => {
                let level =
                    u32::from(FLASH_LEVEL) * u32::from(ticks_left) / u32::from(SCORED_TICKS);
                canvas.fill(colour(scorer).scale(level as u8));
            }
            Phase::Serving { .. } => draw_scores(canvas, court, None),
            Phase::Finished => {
                let pulse = triangle(now_ms, WIN_PULSE_PERIOD_MS, WIN_PULSE_MIN, WIN_PULSE_MAX);
                draw_scores(canvas, court, court.winner().map(|w| (w, pulse)));
            }
            Phase::Playing => {}
        }

        for side in Side::BOTH {
            let paddle = court.paddle(side);
            let mut c = colour(side);
            if court.glow(side) > 0 {
                c = c.saturating_add(GLOW_COLOUR);
            }
            for row in paddle.top()..paddle.top() + PADDLE_HEIGHT {
                canvas.set(side.paddle_column(), row, c);
            }
        }

        match court.phase() {
            Phase::Playing => draw_ball(canvas, court.ball().x(), court.ball().y()),
            Phase::Serving { .. } if now_ms % SERVE_BLINK_PERIOD_MS < SERVE_BLINK_ON_MS => {
                draw_ball(canvas, court.ball().x(), court.ball().y());
            }
            _ => {}
        }
    }

    fn score(&self) -> u32 {
        Side::BOTH
            .iter()
            .map(|&s| u32::from(self.court.score(s)))
            .sum()
    }
}

/// The colour of `side`'s paddle and score.
const fn colour(side: Side) -> Rgbw {
    match side {
        Side::Left => LEFT_COLOUR,
        Side::Right => RIGHT_COLOUR,
    }
}

/// Draws each side's points as a column of pips, filling upwards from the
/// bottom just inside its paddle (five rows, five points). `highlight`
/// brightens one side's pips to the given level.
fn draw_scores(canvas: &mut Canvas<'_>, court: &Court, highlight: Option<(Side, u8)>) {
    for side in Side::BOTH {
        let column = side.paddle_column() - side.heading();
        let level = match highlight {
            Some((s, level)) if s == side => level,
            _ => SCORE_LEVEL,
        };
        let c = colour(side).scale(level);
        for i in 0..i32::from(court.score(side)).min(COURT_HEIGHT) {
            canvas.set(column, COURT_HEIGHT - 1 - i, c);
        }
    }
}

/// Draws the ball at Q8 centre `(x, y)` as one solid pixel: the cell that
/// contains its centre, as in Bricks. The physics keeps its sub-pixel
/// position; only the drawing snaps to the grid. Off-court positions draw
/// nothing.
fn draw_ball(canvas: &mut Canvas<'_>, x: i32, y: i32) {
    canvas.set(to_cell(x), to_cell(y), BALL_COLOUR);
}

/// A triangle wave between `lo` and `hi` with the given period.
fn triangle(now_ms: u64, period_ms: u64, lo: u8, hi: u8) -> u8 {
    let half = (period_ms / 2).max(1);
    let phase = now_ms % (2 * half);
    let rising = if phase < half {
        phase
    } else {
        2 * half - phase
    };
    let span = u64::from(hi.saturating_sub(lo));
    lo.saturating_add((span * rising / half) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rally::rules::{COURT_WIDTH, MAX_MATCH_TICKS, POINTS_TO_WIN};
    use retro_engine::canvas::Frame;
    use retro_engine::fixed::{self, ONE};
    use retro_engine::game::Outcome;

    /// Summary of one complete match.
    struct Played {
        game: Rally,
        ticks: u32,
        /// Returns in each rally, summed over all points.
        returns: u32,
    }

    /// Plays a whole match from `seed`.
    fn play(seed: u32) -> Played {
        let mut rng = Rng::from_seed([seed, seed ^ 0xA5A5, 7, 11]);
        let mut game = Rally::default();
        game.reset(&mut rng);
        let mut ticks = 0;
        let mut returns = 0;
        loop {
            ticks += 1;
            let was_playing = game.court().phase() == Phase::Playing;
            let status = game.tick(&mut rng);
            if was_playing && game.court().phase() != Phase::Playing {
                returns += u32::from(game.court().rally());
            }
            match status {
                Status::Running => assert!(ticks <= MAX_MATCH_TICKS, "seed {seed} ran on"),
                Status::Over(outcome) => {
                    assert_eq!(outcome, Outcome::Ended);
                    return Played {
                        game,
                        ticks,
                        returns,
                    };
                }
            }
        }
    }

    #[test]
    fn matches_are_competitive_and_terminate() {
        const GAMES: u32 = 200;
        let mut total_ticks = 0u64;
        let (mut min_ticks, mut max_ticks) = (u32::MAX, 0);
        let mut wins = [0u32; 2];
        let mut capped = 0;
        let (mut points, mut returns) = (0u32, 0u32);
        let mut longest = 0;
        let mut margins = [0u32; POINTS_TO_WIN as usize + 1];
        for seed in 0..GAMES {
            let played = play(seed);
            total_ticks += u64::from(played.ticks);
            min_ticks = min_ticks.min(played.ticks);
            max_ticks = max_ticks.max(played.ticks);
            let court = played.game.court();
            points += played.game.score();
            returns += played.returns;
            longest = longest.max(court.longest_rally());
            match court.winner() {
                Some(w) => {
                    wins[w.index()] += 1;
                    let loser = court.score(w.opponent());
                    margins[usize::from(POINTS_TO_WIN - loser)] += 1;
                }
                None => capped += 1,
            }
        }
        let mean_ticks = total_ticks / u64::from(GAMES);
        let to_s = |t: u32| f64::from(t) * f64::from(TICK_MS) / 1000.0;
        std::println!(
            "rally stats over {GAMES} matches: left wins {} right wins {} capped {capped}; \
             ticks mean {mean_ticks} min {min_ticks} max {max_ticks} \
             (mean {:.1} s, min {:.1} s, max {:.1} s at {TICK_MS} ms/tick); \
             points/match {:.2}; returns/point {:.2}; longest rally {longest}; \
             win margins 1..=5: {:?}",
            wins[0],
            wins[1],
            to_s(mean_ticks as u32),
            to_s(min_ticks),
            to_s(max_ticks),
            f64::from(points) / f64::from(GAMES),
            f64::from(returns) / f64::from(points.max(1)),
            &margins[1..],
        );
        assert_eq!(wins[0] + wins[1] + capped, GAMES);
        // Matches end on points, not on the safety cap.
        assert!(capped <= GAMES / 100, "{capped} matches hit the cap");
        // Neither side is favoured.
        assert!(wins[0] > GAMES / 4 && wins[1] > GAMES / 4, "{wins:?}");
        // Roughly 1–3 minutes on average; never absurdly short.
        let mean_s = mean_ticks * u64::from(TICK_MS) / 1000;
        assert!((60..=180).contains(&mean_s), "mean {mean_s} s");
        assert!(u64::from(min_ticks) * u64::from(TICK_MS) >= 20_000);
        // Several returns per point on average, and some long rallies.
        assert!(
            returns >= 4 * points,
            "{returns} returns for {points} points"
        );
        assert!(longest >= 15, "longest rally {longest}");
    }

    #[test]
    fn same_seed_same_match() {
        let (a, b) = (play(42), play(42));
        assert_eq!(a.ticks, b.ticks);
        assert_eq!(a.game, b.game);
        assert_ne!(play(43).game, a.game);
    }

    #[test]
    fn render_stays_in_bounds_and_never_panics() {
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        let mut game = Rally::default();
        // Before reset too.
        let mut frame = Frame::new();
        game.render(&mut Canvas::new(&mut frame, game.orientation()), 0);
        game.reset(&mut rng);
        let mut ticks = 0u64;
        let mut lit_ball_frames = 0;
        loop {
            let mut frame = Frame::new();
            game.render(
                &mut Canvas::new(&mut frame, Orientation::Landscape),
                ticks * 50,
            );
            // Paddles always visible at both edge columns.
            for side in Side::BOTH {
                let lit = (0..COURT_HEIGHT)
                    .filter(|&r| {
                        !frame
                            .get(side.paddle_column() as usize, r as usize)
                            .unwrap()
                            .is_black()
                    })
                    .count();
                assert!(lit >= PADDLE_HEIGHT as usize);
            }
            if game.court().phase() == Phase::Playing {
                let white: u32 = frame.rows().iter().flatten().map(|p| u32::from(p.w)).sum();
                assert!(white > 0, "ball must be visible while in play");
                lit_ball_frames += 1;
            }
            // Brightness stays moderate: no channel near full on most pixels.
            let bright = frame
                .rows()
                .iter()
                .flatten()
                .filter(|p| p.r.max(p.g).max(p.b).max(p.w) > 250);
            assert!(bright.count() <= 4);
            ticks += 1;
            if game.tick(&mut rng) != Status::Running {
                break;
            }
        }
        assert!(lit_ball_frames > 100);
        let mut frame = Frame::new();
        for t in (0..2_000).step_by(37) {
            game.render(&mut Canvas::new(&mut frame, Orientation::Landscape), t);
        }
    }

    #[test]
    fn ball_rendering_is_one_pixel_and_clipped() {
        /// The lit pixels of `frame`, as `(x, y, colour)`.
        fn lit(frame: &Frame) -> std::vec::Vec<(usize, usize, Rgbw)> {
            (0..COURT_HEIGHT as usize)
                .flat_map(|y| (0..COURT_WIDTH as usize).map(move |x| (x, y)))
                .filter_map(|(x, y)| frame.get(x, y).map(|p| (x, y, p)))
                .filter(|&(_, _, p)| !p.is_black())
                .collect()
        }
        // Anywhere within a cell, including its edges, lights exactly that
        // cell at full ball colour.
        for (x, y) in [
            (fixed::cell_centre(3), fixed::cell_centre(2)),
            (3 * ONE, 2 * ONE),
            (4 * ONE - 1, 3 * ONE - 1),
            (3 * ONE + 37, 2 * ONE + 200),
        ] {
            let mut frame = Frame::new();
            draw_ball(&mut Canvas::new(&mut frame, Orientation::Landscape), x, y);
            assert_eq!(lit(&frame), [(3, 2, BALL_COLOUR)], "at ({x}, {y})");
        }
        // Every cell of the court is reachable.
        for row in 0..COURT_HEIGHT {
            for col in 0..COURT_WIDTH {
                let mut frame = Frame::new();
                let mut canvas = Canvas::new(&mut frame, Orientation::Landscape);
                draw_ball(
                    &mut canvas,
                    fixed::cell_centre(col),
                    fixed::cell_centre(row),
                );
                let expected = (col as usize, row as usize, BALL_COLOUR);
                assert_eq!(lit(&frame), [expected]);
            }
        }
        // Off the court: no panic and nothing drawn.
        let mut frame = Frame::new();
        let mut canvas = Canvas::new(&mut frame, Orientation::Landscape);
        for (x, y) in [
            (-ONE, -ONE),
            (-10, 0),
            (COURT_WIDTH * ONE, 0),
            (9 * ONE, 6 * ONE),
            (i32::MIN / 4, i32::MAX / 4),
            (i32::MIN, i32::MAX),
        ] {
            draw_ball(&mut canvas, x, y);
        }
        assert!(lit(&frame).is_empty());
    }

    #[test]
    fn default_game_ticks_without_reset() {
        let mut rng = Rng::from_seed([0; 4]);
        let mut game = Rally::default();
        for _ in 0..100 {
            assert_eq!(game.tick(&mut rng), Status::Running);
        }
    }

    #[test]
    fn triangle_wave_spans_its_range() {
        assert_eq!(triangle(0, 600, 10, 200), 10);
        assert_eq!(triangle(300, 600, 10, 200), 200);
        assert_eq!(triangle(600, 600, 10, 200), 10);
        assert_eq!(triangle(5, 0, 10, 200), 200);
    }
}
