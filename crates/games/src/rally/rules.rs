//! The rules of Rally: court geometry, ball physics, paddle movement,
//! scoring and the end of the match.
//!
//! Nothing here makes decisions for the players. [`Court::step`] takes one
//! [`PaddleMove`] per side, exactly like two controllers, and applies it.
//! The only randomness the rules use is the serve (where the ball starts and
//! at what angle), drawn at the moment of serving.
//!
//! # Coordinates
//!
//! Positions and velocities are signed Q8 fixed point
//! ([`retro_engine::fixed`], [`ONE`] = one pixel), so the ball can travel at
//! shallow angles and fractional speeds with integer arithmetic only. A ball
//! coordinate is the position of the ball's *centre*: a ball centred on pixel
//! `(c, r)` sits at `(cell_centre(c), cell_centre(r))`, and the pixel it
//! occupies is `(to_cell(x), to_cell(y))`.

use retro_engine::canvas::Orientation;
use retro_engine::fixed::{self, HALF, ONE, cell_centre, to_cell};
use retro_engine::game::{Outcome, Status};
use retro_engine::rng::Rng;

/// The canvas orientation the court is laid out on.
pub(crate) const ORIENTATION: Orientation = Orientation::Landscape;
/// Court width in pixels (the canvas width).
pub(crate) const COURT_WIDTH: i32 = ORIENTATION.width() as i32;
/// Court height in pixels (the canvas height).
pub(crate) const COURT_HEIGHT: i32 = ORIENTATION.height() as i32;
/// Paddle height in pixels.
pub(crate) const PADDLE_HEIGHT: i32 = 2;
/// Highest legal paddle top row: the paddle then touches the bottom wall.
pub(crate) const PADDLE_MAX_TOP: i32 = COURT_HEIGHT - PADDLE_HEIGHT;
/// Paddle top row at the start of a match: as central as a 2-pixel paddle
/// can be on a 5-pixel court.
pub(crate) const PADDLE_HOME_TOP: i32 = 1;

/// Topmost ball-centre coordinate: the centre of row 0. The ball reflects
/// off the top wall here.
pub(crate) const BALL_Y_MIN: i32 = cell_centre(0);
/// Bottommost ball-centre coordinate: the centre of the last row.
pub(crate) const BALL_Y_MAX: i32 = cell_centre(COURT_HEIGHT - 1);
/// Vertical travel between the two walls.
const BALL_Y_SPAN: i32 = BALL_Y_MAX - BALL_Y_MIN;

/// Points needed to win the match.
pub(crate) const POINTS_TO_WIN: u8 = 5;

/// Horizontal ball speed at the serve, in Q8 pixels per tick.
pub(crate) const SERVE_SPEED: i32 = 50;
/// Horizontal speed added by every successful return.
pub(crate) const RETURN_SPEEDUP: i32 = 5;
/// Upper bound on horizontal speed. It stays below one pixel per tick so the
/// ball can never skip over a paddle column between ticks.
pub(crate) const MAX_SPEED: i32 = 124;
const _: () = assert!(
    MAX_SPEED < ONE,
    "the ball must not skip a column in one tick"
);
/// Largest serve slope (|vy / vx|, Q8) either way: serves are gentle.
const SERVE_MAX_SLOPE: i32 = 96;

/// Linear part of the return slope (Q8 slope per Q8 offset): a centre hit
/// returns nearly flat.
const RETURN_SLOPE_LINEAR: i32 = 96;
/// Quadratic part of the return slope: makes the outer half of each paddle
/// cell markedly steeper than the inner half.
const RETURN_SLOPE_QUADRATIC: i32 = 256;
/// Slope added (Q8) when the paddle is moving at the moment of contact, in
/// its direction of motion ("spin").
const SPIN_SLOPE: i32 = 48;
/// Hard limit on |vy / vx| (Q8), keeping the ball from bouncing between the
/// walls almost vertically.
pub(crate) const MAX_SLOPE: i32 = 384;

/// Ticks the score is shown before the ball is served.
pub(crate) const SERVE_TICKS: u8 = 24;
/// Ticks of the score flash after a point.
pub(crate) const SCORED_TICKS: u8 = 10;
/// Ticks a paddle glows after returning the ball (cosmetic).
pub(crate) const GLOW_TICKS: u8 = 3;
/// Hard cap on match length in ticks (5 minutes at the game's tick rate).
/// Should two players ever rally for ever, the match ends as
/// [`Outcome::Ended`] here anyway.
pub(crate) const MAX_MATCH_TICKS: u32 = 6_000;

/// One of the two players.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Side {
    /// The paddle at column 0.
    Left,
    /// The paddle at the last column.
    Right,
}

impl Side {
    /// Both sides, left first. Indexes of per-side arrays follow this order.
    pub(crate) const BOTH: [Self; 2] = [Self::Left, Self::Right];

    /// Index of this side into per-side arrays.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }

    /// The other player.
    #[must_use]
    pub(crate) const fn opponent(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// The column this side's paddle occupies.
    pub(crate) const fn paddle_column(self) -> i32 {
        match self {
            Self::Left => 0,
            Self::Right => COURT_WIDTH - 1,
        }
    }

    /// The x coordinate (Q8) at which the ball touches this side's paddle:
    /// the centre of the column next to it.
    pub(crate) const fn contact_x(self) -> i32 {
        match self {
            Self::Left => cell_centre(self.paddle_column() + 1),
            Self::Right => cell_centre(self.paddle_column() - 1),
        }
    }

    /// The sign of a horizontal velocity heading towards this side.
    pub(crate) const fn heading(self) -> i32 {
        match self {
            Self::Left => -1,
            Self::Right => 1,
        }
    }
}

/// One controller input: move the paddle one pixel, or hold still.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum PaddleMove {
    /// One row towards the top wall.
    Up,
    /// One row towards the bottom wall.
    Down,
    /// Stay put.
    #[default]
    Stay,
}

impl PaddleMove {
    /// The row change this move requests.
    pub(crate) const fn delta(self) -> i32 {
        match self {
            Self::Up => -1,
            Self::Down => 1,
            Self::Stay => 0,
        }
    }
}

/// A paddle, identified by its top row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Paddle {
    top: i32,
}

impl Default for Paddle {
    fn default() -> Self {
        Self::at(PADDLE_HOME_TOP)
    }
}

impl Paddle {
    /// A paddle with its top at `top`, clamped onto the court.
    pub(crate) const fn at(top: i32) -> Self {
        Self {
            top: clamp(top, 0, PADDLE_MAX_TOP),
        }
    }

    /// The paddle's top row.
    pub(crate) const fn top(self) -> i32 {
        self.top
    }

    /// Returns `true` if the paddle occupies `row`.
    pub(crate) const fn covers_row(self, row: i32) -> bool {
        row >= self.top && row < self.top + PADDLE_HEIGHT
    }

    /// Returns `true` if a ball centred at `y` (Q8) is level with the paddle.
    pub(crate) const fn covers_y(self, y: i32) -> bool {
        self.covers_row(to_cell(y))
    }

    /// The paddle's vertical centre (Q8): the boundary between its two cells.
    pub(crate) const fn centre_y(self) -> i32 {
        self.top * ONE + PADDLE_HEIGHT * HALF
    }

    /// Returns `true` if `mv` keeps the paddle on the court.
    pub(crate) const fn allows(self, mv: PaddleMove) -> bool {
        let top = self.top + mv.delta();
        top >= 0 && top <= PADDLE_MAX_TOP
    }
}

/// The ball: Q8 centre position and Q8-per-tick velocity.
///
/// Invariants kept by the rules: `y` lies in `BALL_Y_MIN..=BALL_Y_MAX`,
/// `vx` is non-zero with `|vx| <= MAX_SPEED`, and `|vy| <= |vx| * MAX_SLOPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Ball {
    x: i32,
    y: i32,
    vx: i32,
    vy: i32,
}

impl Default for Ball {
    fn default() -> Self {
        Self::new(
            COURT_WIDTH * HALF,
            i32::midpoint(BALL_Y_MIN, BALL_Y_MAX),
            -SERVE_SPEED,
            0,
        )
    }
}

impl Ball {
    /// A ball at `(x, y)` moving by `(vx, vy)` per tick, all Q8. Inputs are
    /// forced into the invariants: `y` is folded between the walls, `vx` is
    /// clamped to `1..=MAX_SPEED` in magnitude (zero becomes leftward) and the
    /// slope is limited to [`MAX_SLOPE`].
    pub(crate) const fn new(x: i32, y: i32, vx: i32, vy: i32) -> Self {
        let speed = clamp(vx.saturating_abs(), 1, MAX_SPEED);
        let vx = if vx > 0 { speed } else { -speed };
        let max_vy = fixed::mul(speed, MAX_SLOPE);
        let (y, flipped) = fold_y(y);
        let vy = clamp(vy, -max_vy, max_vy);
        Self {
            x,
            y,
            vx,
            vy: if flipped { -vy } else { vy },
        }
    }

    /// Centre x (Q8).
    pub(crate) const fn x(self) -> i32 {
        self.x
    }

    /// Centre y (Q8).
    pub(crate) const fn y(self) -> i32 {
        self.y
    }

    /// Horizontal velocity (Q8 per tick).
    #[cfg(test)]
    pub(crate) const fn vx(self) -> i32 {
        self.vx
    }

    /// Vertical velocity (Q8 per tick).
    pub(crate) const fn vy(self) -> i32 {
        self.vy
    }

    /// Horizontal speed (Q8 per tick).
    pub(crate) const fn speed(self) -> i32 {
        self.vx.abs()
    }

    /// Returns `true` if the ball is travelling towards `side`.
    pub(crate) const fn heading_to(self, side: Side) -> bool {
        self.vx.signum() == side.heading()
    }

    /// Horizontal distance (Q8) still to travel before the ball reaches
    /// `side`'s contact line, or `None` if it is moving away from that side
    /// or has already passed the line.
    pub(crate) const fn distance_to(self, side: Side) -> Option<i32> {
        if !self.heading_to(side) {
            return None;
        }
        let d = (side.contact_x() - self.x) * side.heading();
        if d >= 0 { Some(d) } else { None }
    }

    /// Where (y, Q8) the ball will cross `side`'s contact line if nothing
    /// touches it first, or `None` if it isn't heading for that line.
    ///
    /// The straight-line path is "unfolded" through the walls and folded
    /// back ([`fold_y`]), which gives exactly the same answer as stepping the
    /// ball tick by tick and reflecting at every wall, in constant time.
    pub(crate) const fn crossing_y(self, side: Side) -> Option<i32> {
        match self.distance_to(side) {
            Some(d) => {
                // `vy * d` and `vy * |vx|` share a sign, so this truncating
                // division agrees exactly with per-tick stepping.
                let rise = self.vy * d / self.speed();
                Some(fold_y(self.y + rise).0)
            }
            None => None,
        }
    }

    /// Advances one tick of free flight, reflecting off the walls.
    #[must_use]
    const fn advanced(self) -> Self {
        let (y, flipped) = fold_y(self.y + self.vy);
        Self {
            x: self.x + self.vx,
            y,
            vx: self.vx,
            vy: if flipped { -self.vy } else { self.vy },
        }
    }

    /// Returns `true` once the ball's centre has left the court sideways.
    const fn out_of_court(self) -> Option<Side> {
        if self.x < 0 {
            Some(Side::Left)
        } else if self.x >= COURT_WIDTH * ONE {
            Some(Side::Right)
        } else {
            None
        }
    }
}

/// Reflects an unbounded y coordinate (Q8) into the court, as if the ball
/// had bounced off the top and bottom walls as often as needed. Also
/// returns whether the number of bounces was odd, i.e. whether the vertical
/// velocity ends up reversed.
pub(crate) const fn fold_y(y: i32) -> (i32, bool) {
    // Reflection between two walls is periodic with period 2 * span. Within
    // one period the first half runs downwards, the second half upwards.
    let m = y.saturating_sub(BALL_Y_MIN).rem_euclid(2 * BALL_Y_SPAN);
    if m <= BALL_Y_SPAN {
        (BALL_Y_MIN + m, false)
    } else {
        (BALL_Y_MIN + 2 * BALL_Y_SPAN - m, true)
    }
}

/// The slope (|vy / vx|, Q8, signed) of a return that met the paddle
/// `offset` (Q8) below the paddle's centre, with the paddle moving `motion`
/// rows (−1, 0 or 1) on the contact tick.
///
/// A ball meeting the middle of the paddle goes back almost flat; one meeting
/// the outer edge of either cell leaves steeply towards that side.
pub(crate) const fn return_slope(offset: i32, motion: i32) -> i32 {
    let offset = clamp(offset, -ONE, ONE);
    // Q8 offsets times Q8 coefficients: `shaped` is Q16.
    let shaped =
        offset * RETURN_SLOPE_LINEAR + fixed::mul(offset, offset.abs()) * RETURN_SLOPE_QUADRATIC;
    clamp(
        (shaped >> fixed::SHIFT) + motion * SPIN_SLOPE,
        -MAX_SLOPE,
        MAX_SLOPE,
    )
}

/// Horizontal speed after one more return.
pub(crate) const fn return_speed(speed: i32) -> i32 {
    clamp(speed + RETURN_SPEEDUP, 1, MAX_SPEED)
}

/// The ball as it leaves a paddle on `side`: on the contact line at
/// `contact_y`, heading back across the court.
pub(crate) const fn returned_ball(
    side: Side,
    contact_y: i32,
    offset: i32,
    motion: i32,
    speed: i32,
) -> Ball {
    let speed = return_speed(speed);
    let vy = fixed::mul(return_slope(offset, motion), speed);
    Ball::new(side.contact_x(), contact_y, -side.heading() * speed, vy)
}

/// What the match is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Phase {
    /// The ball waits at the serve spot while the score is shown.
    Serving {
        /// Ticks until the serve.
        ticks_left: u8,
    },
    /// The ball is in play.
    Playing,
    /// A point was just won; the court flashes in the scorer's colour.
    Scored {
        /// Who won the point.
        scorer: Side,
        /// Ticks of flash remaining.
        ticks_left: u8,
    },
    /// The match is over.
    Finished,
}

/// The complete state of a match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Court {
    ball: Ball,
    paddles: [Paddle; 2],
    scores: [u8; 2],
    phase: Phase,
    /// Returns in the current rally.
    rally: u16,
    /// Longest rally of the match.
    longest_rally: u16,
    /// Per-paddle hit glow countdown (cosmetic).
    glow: [u8; 2],
    ticks: u32,
}

impl Default for Court {
    /// A court ready to serve to the left with no randomness drawn; used
    /// before the first [`Court::new_match`].
    fn default() -> Self {
        Self {
            ball: Ball::default(),
            paddles: [Paddle::default(); 2],
            scores: [0; 2],
            phase: Phase::Serving {
                ticks_left: SERVE_TICKS,
            },
            rally: 0,
            longest_rally: 0,
            glow: [0; 2],
            ticks: 0,
        }
    }
}

impl Court {
    /// A fresh 0–0 match, serving towards a random side.
    pub(crate) fn new_match(rng: &mut Rng) -> Self {
        let mut court = Self::default();
        let receiver = if rng.chance(1, 2) {
            Side::Left
        } else {
            Side::Right
        };
        court.serve(receiver, rng);
        court
    }

    /// A court in play with the given ball and paddles (for tests and
    /// analysis tools).
    #[cfg(test)]
    pub(crate) fn in_play(ball: Ball, paddle_tops: [i32; 2]) -> Self {
        Self {
            ball,
            paddles: [Paddle::at(paddle_tops[0]), Paddle::at(paddle_tops[1])],
            phase: Phase::Playing,
            ..Self::default()
        }
    }

    /// The ball.
    pub(crate) const fn ball(&self) -> Ball {
        self.ball
    }

    /// `side`'s paddle.
    pub(crate) const fn paddle(&self, side: Side) -> Paddle {
        self.paddles[side.index()]
    }

    /// `side`'s points.
    pub(crate) const fn score(&self, side: Side) -> u8 {
        self.scores[side.index()]
    }

    /// The current phase.
    pub(crate) const fn phase(&self) -> Phase {
        self.phase
    }

    /// Returns in the current (or just-finished) rally.
    #[cfg(test)]
    pub(crate) const fn rally(&self) -> u16 {
        self.rally
    }

    /// The longest rally so far this match.
    #[cfg(test)]
    pub(crate) const fn longest_rally(&self) -> u16 {
        self.longest_rally
    }

    /// Remaining glow ticks for `side`'s paddle after a return (cosmetic).
    pub(crate) const fn glow(&self, side: Side) -> u8 {
        self.glow[side.index()]
    }

    /// The side that has won, once the match is finished.
    pub(crate) const fn winner(&self) -> Option<Side> {
        if self.scores[0] >= POINTS_TO_WIN {
            Some(Side::Left)
        } else if self.scores[1] >= POINTS_TO_WIN {
            Some(Side::Right)
        } else {
            None
        }
    }

    /// Returns `true` if `side` may make `mv` now.
    pub(crate) const fn is_legal(&self, side: Side, mv: PaddleMove) -> bool {
        self.paddle(side).allows(mv)
    }

    /// Advances the match by one tick with one input per side
    /// (indexed by [`Side::index`]). An illegal move (into a wall) is treated
    /// as [`PaddleMove::Stay`].
    pub(crate) fn step(&mut self, moves: [PaddleMove; 2], rng: &mut Rng) -> Status {
        if self.phase == Phase::Finished {
            return Status::Over(Outcome::Ended);
        }
        self.ticks = self.ticks.saturating_add(1);
        for g in &mut self.glow {
            *g = g.saturating_sub(1);
        }
        let motion = self.move_paddles(moves);

        match self.phase {
            Phase::Serving { ticks_left } => {
                self.phase = match ticks_left.checked_sub(1) {
                    Some(t) if t > 0 => Phase::Serving { ticks_left: t },
                    _ => Phase::Playing,
                };
            }
            Phase::Playing => {
                if let Some(scorer) = self.fly(motion) {
                    let s = &mut self.scores[scorer.index()];
                    *s = s.saturating_add(1);
                    self.phase = Phase::Scored {
                        scorer,
                        ticks_left: SCORED_TICKS,
                    };
                }
            }
            Phase::Scored { scorer, ticks_left } => match ticks_left.checked_sub(1) {
                Some(t) if t > 0 => {
                    self.phase = Phase::Scored {
                        scorer,
                        ticks_left: t,
                    };
                }
                _ if self.winner().is_some() => self.phase = Phase::Finished,
                // The player who lost the point receives the next serve.
                _ => self.serve(scorer.opponent(), rng),
            },
            Phase::Finished => {}
        }

        if self.ticks >= MAX_MATCH_TICKS {
            self.phase = Phase::Finished;
        }
        if self.phase == Phase::Finished {
            Status::Over(Outcome::Ended)
        } else {
            Status::Running
        }
    }

    /// Applies both inputs and returns the row change each paddle made.
    fn move_paddles(&mut self, moves: [PaddleMove; 2]) -> [i32; 2] {
        let mut motion = [0; 2];
        for ((paddle, mv), m) in self.paddles.iter_mut().zip(moves).zip(&mut motion) {
            if paddle.allows(mv) {
                *m = mv.delta();
                *paddle = Paddle::at(paddle.top + *m);
            }
        }
        motion
    }

    /// Places the ball for a serve towards `receiver` and starts the pause.
    fn serve(&mut self, receiver: Side, rng: &mut Rng) {
        // Start one pixel short of the centre line on the server's side so
        // the receiver gets the longer look at it.
        let centre_column = match receiver {
            Side::Left => COURT_WIDTH / 2,
            Side::Right => COURT_WIDTH / 2 - 1,
        };
        let x = cell_centre(centre_column);
        let y = rng.range(BALL_Y_MIN + ONE, BALL_Y_MAX - ONE + 1);
        let slope = rng.range(-SERVE_MAX_SLOPE, SERVE_MAX_SLOPE + 1);
        let vy = fixed::mul(slope, SERVE_SPEED);
        self.ball = Ball::new(x, y, receiver.heading() * SERVE_SPEED, vy);
        self.rally = 0;
        self.phase = Phase::Serving {
            ticks_left: SERVE_TICKS,
        };
    }

    /// One tick of ball flight. Returns the scorer if the ball left the court.
    fn fly(&mut self, motion: [i32; 2]) -> Option<Side> {
        for side in Side::BOTH {
            let Some(d) = self.ball.distance_to(side) else {
                continue;
            };
            if d > self.ball.speed() {
                continue; // Doesn't reach the contact line this tick.
            }
            let paddle = self.paddle(side);
            let Some(y) = self.ball.crossing_y(side) else {
                continue;
            };
            if paddle.covers_y(y) {
                let offset = y - paddle.centre_y();
                self.ball = returned_ball(side, y, offset, motion[side.index()], self.ball.speed());
                self.rally = self.rally.saturating_add(1);
                self.longest_rally = self.longest_rally.max(self.rally);
                self.glow[side.index()] = GLOW_TICKS;
                return None;
            }
        }
        self.ball = self.ball.advanced();
        self.ball.out_of_court().map(Side::opponent)
    }
}

/// `const` integer clamp (`Ord::clamp` isn't `const`).
const fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng() -> Rng {
        Rng::from_seed([1, 2, 3, 4])
    }

    const STAY: [PaddleMove; 2] = [PaddleMove::Stay; 2];

    #[test]
    fn fold_reflects_off_both_walls() {
        assert_eq!(fold_y(BALL_Y_MIN), (BALL_Y_MIN, false));
        assert_eq!(fold_y(BALL_Y_MAX), (BALL_Y_MAX, false));
        assert_eq!(fold_y(BALL_Y_MIN - 10), (BALL_Y_MIN + 10, true));
        assert_eq!(fold_y(BALL_Y_MAX + 10), (BALL_Y_MAX - 10, true));
        // Two bounces: back to the original direction.
        assert_eq!(
            fold_y(BALL_Y_MAX + BALL_Y_SPAN + 5),
            (BALL_Y_MIN + 5, false)
        );
        for y in -5_000..5_000 {
            let (f, _) = fold_y(y);
            assert!((BALL_Y_MIN..=BALL_Y_MAX).contains(&f));
        }
    }

    #[test]
    fn paddle_is_clamped_at_both_walls() {
        let mut court = Court::in_play(Ball::new(1024, 640, 60, 0), [0, PADDLE_MAX_TOP]);
        assert!(!court.is_legal(Side::Left, PaddleMove::Up));
        assert!(!court.is_legal(Side::Right, PaddleMove::Down));
        court.step([PaddleMove::Up, PaddleMove::Down], &mut rng());
        assert_eq!(court.paddle(Side::Left).top(), 0);
        assert_eq!(court.paddle(Side::Right).top(), PADDLE_MAX_TOP);
        court.step([PaddleMove::Down, PaddleMove::Up], &mut rng());
        assert_eq!(court.paddle(Side::Left).top(), 1);
        assert_eq!(court.paddle(Side::Right).top(), PADDLE_MAX_TOP - 1);
        assert_eq!(Paddle::at(-3).top(), 0);
        assert_eq!(Paddle::at(99).top(), PADDLE_MAX_TOP);
    }

    #[test]
    fn ball_bounces_off_top_and_bottom() {
        let mut court = Court::in_play(Ball::new(1024, BALL_Y_MIN + 10, 20, -30), [1, 1]);
        court.step(STAY, &mut rng());
        assert_eq!(court.ball().y(), BALL_Y_MIN + 20);
        assert_eq!(court.ball().vy(), 30);

        let mut court = Court::in_play(Ball::new(1024, BALL_Y_MAX - 10, 20, 30), [1, 1]);
        court.step(STAY, &mut rng());
        assert_eq!(court.ball().y(), BALL_Y_MAX - 20);
        assert_eq!(court.ball().vy(), -30);
    }

    #[test]
    fn every_paddle_position_hits_exactly_its_rows_on_both_sides() {
        for side in Side::BOTH {
            for top in 0..=PADDLE_MAX_TOP {
                for row in 0..COURT_HEIGHT {
                    let x = side.contact_x() - side.heading() * 10;
                    let ball = Ball::new(x, cell_centre(row), side.heading() * 40, 0);
                    let mut tops = [PADDLE_HOME_TOP; 2];
                    tops[side.index()] = top;
                    let mut court = Court::in_play(ball, tops);
                    court.step(STAY, &mut rng());
                    let returned = !court.ball().heading_to(side);
                    let covered = (top..top + PADDLE_HEIGHT).contains(&row);
                    assert_eq!(returned, covered, "{side:?} top={top} row={row}");
                    if returned {
                        assert_eq!(court.ball().x(), side.contact_x());
                        assert_eq!(court.rally(), 1);
                        assert_eq!(court.glow(side), GLOW_TICKS);
                    }
                }
            }
        }
    }

    #[test]
    fn edges_return_steeper_than_the_centre() {
        let centre = return_slope(0, 0);
        let inner = return_slope(-HALF, 0);
        let edge = return_slope(-ONE, 0);
        assert_eq!(centre, 0);
        assert!(inner < 0 && edge < inner, "{edge} {inner}");
        assert!(edge.abs() >= 3 * inner.abs());
        assert_eq!(return_slope(ONE, 0), -return_slope(-ONE, 0));
        // Spin adds in the direction of paddle motion, within the limit.
        assert_eq!(return_slope(0, 1), SPIN_SLOPE);
        assert!(return_slope(ONE, 1) <= MAX_SLOPE);
        assert!(return_slope(-4 * ONE, -1) >= -MAX_SLOPE);
    }

    #[test]
    fn top_edge_hit_goes_up_and_bottom_edge_goes_down() {
        for (row, up) in [(1, true), (2, false)] {
            let ball = Ball::new(Side::Left.contact_x() + 10, cell_centre(row), -40, 0);
            let mut court = Court::in_play(ball, [1, 1]);
            court.step(STAY, &mut rng());
            assert_eq!(court.ball().vy() < 0, up, "row {row}");
            assert!(court.ball().vx() > 0);
        }
    }

    #[test]
    fn speed_rises_per_return_and_is_capped() {
        assert_eq!(return_speed(SERVE_SPEED), SERVE_SPEED + RETURN_SPEEDUP);
        assert_eq!(return_speed(MAX_SPEED), MAX_SPEED);
        let ball = Ball::new(Side::Right.contact_x() - 5, cell_centre(2), MAX_SPEED, 0);
        let mut court = Court::in_play(ball, [2, 2]);
        court.step(STAY, &mut rng());
        assert_eq!(court.ball().vx(), -MAX_SPEED);
    }

    #[test]
    fn a_miss_scores_for_the_opponent() {
        for side in Side::BOTH {
            let ball = Ball::new(side.contact_x(), cell_centre(4), side.heading() * 100, 0);
            let mut court = Court::in_play(ball, [0, 0]);
            let mut ticks = 0;
            while court.phase() == Phase::Playing {
                court.step(STAY, &mut rng());
                ticks += 1;
                assert!(ticks < 20);
            }
            assert_eq!(court.score(side.opponent()), 1);
            assert_eq!(court.score(side), 0);
            assert!(
                matches!(court.phase(), Phase::Scored { scorer, .. } if scorer == side.opponent())
            );
        }
    }

    #[test]
    fn after_a_point_the_loser_receives_the_serve() {
        let mut r = rng();
        let ball = Ball::new(Side::Left.contact_x(), cell_centre(4), -120, 0);
        let mut court = Court::in_play(ball, [0, 0]);
        while !matches!(court.phase(), Phase::Serving { .. }) {
            assert_eq!(court.step(STAY, &mut r), Status::Running);
        }
        assert!(court.ball().heading_to(Side::Left));
        assert_eq!(court.ball().speed(), SERVE_SPEED);
        assert_eq!(court.rally(), 0);
        let x = court.ball().x();
        for _ in 0..SERVE_TICKS {
            court.step(STAY, &mut r);
        }
        assert_eq!(court.phase(), Phase::Playing);
        assert_eq!(court.ball().x(), x, "the ball waits during the serve pause");
    }

    #[test]
    fn match_finishes_at_five_and_stays_finished() {
        let mut r = rng();
        let mut court = Court::new_match(&mut r);
        let mut status = Status::Running;
        // Nobody moves: paddles at rows 1-2 miss some serves, so points come.
        for _ in 0..MAX_MATCH_TICKS {
            status = court.step(STAY, &mut r);
            if status != Status::Running {
                break;
            }
        }
        assert_eq!(status, Status::Over(Outcome::Ended));
        assert_eq!(court.phase(), Phase::Finished);
        assert_eq!(court.step(STAY, &mut r), Status::Over(Outcome::Ended));
        if let Some(w) = court.winner() {
            assert_eq!(court.score(w), POINTS_TO_WIN);
            assert!(court.score(w.opponent()) < POINTS_TO_WIN);
        }
    }

    #[test]
    fn tick_cap_ends_an_endless_match() {
        let mut r = rng();
        let mut court = Court::in_play(Ball::new(1024, 3 * ONE, 60, 0), [2, 2]);
        // Flat ball through the middle of two parked paddles: endless rally.
        let mut ticks = 0;
        while court.step(STAY, &mut r) == Status::Running {
            ticks += 1;
        }
        assert_eq!(ticks + 1, MAX_MATCH_TICKS);
        assert_eq!(court.winner(), None);
        assert!(court.longest_rally() > 50);
    }

    #[test]
    fn crossing_prediction_matches_stepping_exactly() {
        let mut r = Rng::from_seed([5, 6, 7, 8]);
        for _ in 0..2_000 {
            let side = if r.chance(1, 2) {
                Side::Left
            } else {
                Side::Right
            };
            let speed = r.range(1, MAX_SPEED + 1);
            let max_vy = fixed::mul(speed, MAX_SLOPE);
            let vy = r.range_inclusive(-max_vy, max_vy);
            let x = r.range(Side::Left.contact_x() + 1, Side::Right.contact_x());
            let y = r.range(BALL_Y_MIN, BALL_Y_MAX + 1);
            let mut ball = Ball::new(x, y, side.heading() * speed, vy);
            let predicted = ball.crossing_y(side).unwrap();
            let mut steps = 0;
            while ball.distance_to(side).is_some_and(|d| d > ball.speed()) {
                ball = ball.advanced();
                steps += 1;
                assert!(steps < 4_000);
            }
            assert_eq!(ball.crossing_y(side), Some(predicted));
        }
    }

    #[test]
    fn ball_constructor_enforces_invariants() {
        let b = Ball::new(0, -10_000, 0, 10_000);
        assert!(b.vx() != 0);
        assert!((BALL_Y_MIN..=BALL_Y_MAX).contains(&b.y()));
        assert!(b.vy().abs() <= fixed::mul(b.speed(), MAX_SLOPE));
        assert_eq!(Ball::new(0, 0, 10_000, 0).speed(), MAX_SPEED);
        let extreme = Ball::new(i32::MIN, i32::MIN, i32::MIN, i32::MIN);
        assert_eq!(extreme.speed(), MAX_SPEED);
        assert!((BALL_Y_MIN..=BALL_Y_MAX).contains(&extreme.y()));
    }

    #[test]
    fn serve_stays_on_court_and_heads_to_receiver() {
        let mut r = rng();
        for _ in 0..500 {
            let court = Court::new_match(&mut r);
            let b = court.ball();
            assert!((BALL_Y_MIN + ONE..=BALL_Y_MAX - ONE).contains(&b.y()));
            assert!(b.x() > Side::Left.contact_x() && b.x() < Side::Right.contact_x());
            assert_eq!(b.speed(), SERVE_SPEED);
        }
    }
}
