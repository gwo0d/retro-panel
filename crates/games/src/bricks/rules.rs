//! The rules of Bricks: the playfield, ball physics, scoring, lives, levels
//! and end detection.
//!
//! Nothing here chooses moves. A [`Field`] accepts one [`Move`] per tick,
//! exactly like a controller input, and reports the resulting
//! [`Status`]. The AI in [`super::ai`] reuses [`step_ball`] to predict the
//! ball, so the prediction and the real game share one physics model.
//!
//! # Coordinates and fixed point
//!
//! The field is the portrait canvas ([`ORIENTATION`], 5 × 8 on the current
//! panel): `x` grows to the right, `y` grows downwards, the paddle lives on
//! the bottom row. Its size comes from the engine, and compile-time checks
//! below reject a panel the brick layouts or bit sets cannot fit. The ball position and
//! velocity are Q8 fixed point ([`retro_engine::fixed`]): units of `1 / ONE`
//! pixel, so the ball can travel at shallow angles with integer arithmetic
//! only (the RP2040 has no FPU). A ball at sub-pixel `(x, y)` is drawn in cell
//! `(to_cell(x), to_cell(y))`.
//!
//! Every velocity component is kept below one pixel per tick, so the ball
//! crosses at most one cell boundary per axis per tick and can never tunnel
//! through a brick or the paddle.
//!
//! # Speed-up on a dry spell
//!
//! The paddle produces only a handful of rebound angles, so the ball's
//! reachable positions lie on a coarse lattice. With one or two bricks left
//! the ball can settle into an orbit that never reaches them, however well
//! the paddle plays. As in arcade brick breakers, the ball therefore speeds
//! up a step after [`DRY_RETURNS_PER_BOOST`] paddle returns in a row break
//! nothing (at most [`MAX_BOOSTS`] steps per level). A new speed is a new
//! lattice, which breaks the orbit; it also makes a long endgame tenser.

use retro_engine::canvas::Orientation;
use retro_engine::game::{Outcome, Status};
use retro_engine::geometry::Point;
use retro_engine::rng::Rng;

/// The canvas orientation the field is laid out on.
pub(crate) const ORIENTATION: Orientation = Orientation::Portrait;
/// Field width in cells (the canvas width).
pub(crate) const WIDTH: i32 = ORIENTATION.width() as i32;
/// Field height in cells (the canvas height).
pub(crate) const HEIGHT: i32 = ORIENTATION.height() as i32;
/// The row the paddle occupies.
pub(crate) const PADDLE_ROW: i32 = HEIGHT - 1;
/// Paddle width in cells.
pub(crate) const PADDLE_WIDTH: i32 = 2;
/// Largest legal paddle position (its left cell).
pub(crate) const PADDLE_MAX_X: i32 = WIDTH - PADDLE_WIDTH;

pub(crate) use retro_engine::fixed::ONE;
use retro_engine::fixed::{HALF, to_cell};
/// Largest sub-pixel `x` inside the field.
const X_MAX: i32 = WIDTH * ONE - 1;
/// Sub-pixel `y` of the top edge of the paddle row.
pub(crate) const PADDLE_TOP: i32 = PADDLE_ROW * ONE;
/// Sub-pixel `y` at which the ball has fallen off the field.
const FLOOR: i32 = HEIGHT * ONE;
/// Width of the paddle's contact surface in sub-pixel units.
const PADDLE_SPAN: i32 = PADDLE_WIDTH * ONE;

/// Lives at the start of a game.
pub(crate) const START_LIVES: u8 = 3;
/// Number of levels; clearing the last one wins the game.
pub(crate) const LEVEL_COUNT: usize = 3;
/// Rows from the top that may hold bricks.
pub(crate) const BRICK_ROWS: usize = 4;

/// Brick layouts, one bitmask per row (bit `x` set = brick in column `x`).
const LEVELS: [[u8; BRICK_ROWS]; LEVEL_COUNT] = [
    [0b11111, 0b11111, 0b11111, 0b00000],
    [0b11111, 0b10101, 0b11111, 0b01110],
    [0b01110, 0b11111, 0b11011, 0b11111],
];

/// Vertical ball speed for each level, in sub-pixels per tick. Every level
/// is a little faster than the last. All values must stay below [`ONE`] /
/// the steepest slope so no component ever reaches one cell per tick.
const LEVEL_SPEEDS: [i32; LEVEL_COUNT] = [112, 128, 144];

/// Paddle returns in a row that break nothing before the ball speeds up.
pub(crate) const DRY_RETURNS_PER_BOOST: u8 = 6;
/// Vertical speed added by each speed-up, in sub-pixels per tick. A
/// multiple of [`SLOPE_DENOMINATOR`], so every rebound angle stays exact.
const BOOST_STEP: i32 = 4;
/// Most speed-ups per level.
pub(crate) const MAX_BOOSTS: u8 = 16;

// Compile-time checks on the field size. Level layouts store one `u8` per
// row, `BrickMap` packs every brick cell into a `u32`, the paddle must have
// room to move, and at least two empty rows must separate the bricks from
// the paddle so the ball has space to turn round.
const _: () = assert!(WIDTH <= u8::BITS as i32, "level rows are u8 masks");
const _: () = assert!(
    BRICK_ROWS as i32 * WIDTH <= u32::BITS as i32,
    "BrickMap is a u32"
);
const _: () = assert!(WIDTH > PADDLE_WIDTH, "the paddle must be able to move");
const _: () = assert!(
    HEIGHT >= BRICK_ROWS as i32 + 3,
    "bricks, a gap and the paddle row must fit"
);

/// Number of distinct rebound angles the paddle produces.
pub(crate) const ANGLE_COUNT: usize = 6;
/// Horizontal-to-vertical speed ratio of each rebound angle, in units of
/// `1 / SLOPE_DENOMINATOR`, from the paddle's left edge to its right edge.
/// There is deliberately no vertical (zero) slope: a straight-up ball looks
/// dull and can bounce forever in one column.
const ANGLE_SLOPES: [i32; ANGLE_COUNT] = [-4, -2, -1, 1, 2, 4];
/// Denominator of [`ANGLE_SLOPES`].
const SLOPE_DENOMINATOR: i32 = 4;

// No velocity component may reach one cell per tick (see the module docs).
const _: () = {
    let mut level = 0;
    while level < LEVEL_COUNT {
        let mut angle = 0;
        while angle < ANGLE_COUNT {
            assert!(launch_vx(angle, LEVEL_SPEEDS[level]).abs() < ONE);
            assert!(launch_vx(angle, boosted_speed(LEVEL_SPEEDS[level], MAX_BOOSTS)).abs() < ONE);
            angle += 1;
        }
        assert!(boosted_speed(LEVEL_SPEEDS[level], MAX_BOOSTS) < ONE);
        level += 1;
    }
};

/// Points per brick, by row (higher rows are harder to reach).
const ROW_POINTS: [u32; BRICK_ROWS] = [4, 3, 2, 1];

/// Ticks the ball rests on the paddle before each serve.
pub(crate) const SERVE_TICKS: u16 = 14;
/// Ticks of celebration between levels.
pub(crate) const LEVEL_CLEAR_TICKS: u16 = 12;
/// Closest the served ball may sit to either end of the paddle, in
/// sub-pixels, so a serve never launches from the very edge.
const SERVE_EDGE_MARGIN: i32 = ONE / 8;

/// Hard cap on the length of one game. At the 70 ms tick this is a little
/// over four minutes; a game that reaches it (the AI keeps returning the
/// ball without hitting the last bricks) ends with [`Outcome::Ended`].
pub(crate) const MAX_TICKS: u32 = 3_600;

/// How many recently destroyed bricks can flash at once.
pub(crate) const FLASH_SLOTS: usize = 4;
/// How long a destroyed brick flashes, in ticks.
pub(crate) const FLASH_TICKS: u8 = 4;

/// One controller input: where the paddle moves this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Move {
    /// One cell towards column 0.
    Left,
    /// Keep still.
    #[default]
    Stay,
    /// One cell towards the right wall.
    Right,
}

impl Move {
    /// Change in paddle position caused by this move.
    const fn delta(self) -> i32 {
        match self {
            Self::Left => -1,
            Self::Stay => 0,
            Self::Right => 1,
        }
    }

    /// The single step that brings a paddle at `from` closer to `to`.
    pub(crate) const fn towards(from: i32, to: i32) -> Self {
        if to < from {
            Self::Left
        } else if to > from {
            Self::Right
        } else {
            Self::Stay
        }
    }
}

/// The set of bricks still standing, one bit per cell of the brick rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct BrickMap(u32);

impl BrickMap {
    /// Builds a map from per-row bitmasks (bit `x` = column `x`). Bits beyond
    /// the field width are ignored.
    pub(crate) const fn from_rows(rows: [u8; BRICK_ROWS]) -> Self {
        let row_mask = (1u32 << WIDTH) - 1;
        let mut bits = 0;
        let mut y = 0;
        while y < BRICK_ROWS {
            bits |= (rows[y] as u32 & row_mask) << (y as i32 * WIDTH);
            y += 1;
        }
        Self(bits)
    }

    /// The bit for cell `(x, y)`, or `None` if no brick can be there.
    const fn bit(x: i32, y: i32) -> Option<u32> {
        if x >= 0 && x < WIDTH && y >= 0 && y < BRICK_ROWS as i32 {
            Some(1 << (y * WIDTH + x))
        } else {
            None
        }
    }

    /// Returns `true` if a brick stands at `(x, y)`. Any cell outside the
    /// brick rows is empty.
    pub(crate) const fn contains(self, x: i32, y: i32) -> bool {
        match Self::bit(x, y) {
            Some(bit) => self.0 & bit != 0,
            None => false,
        }
    }

    /// Removes the brick at `(x, y)`, returning whether there was one.
    pub(crate) const fn remove(&mut self, x: i32, y: i32) -> bool {
        match Self::bit(x, y) {
            Some(bit) if self.0 & bit != 0 => {
                self.0 &= !bit;
                true
            }
            _ => false,
        }
    }

    /// Number of bricks standing.
    #[cfg(test)]
    pub(crate) const fn count(self) -> u32 {
        self.0.count_ones()
    }

    /// Manhattan distance in cells from `(x, y)` to the nearest brick, or
    /// `None` if no bricks are left. Visits each standing brick once.
    pub(crate) fn nearest_distance(self, x: i32, y: i32) -> Option<u32> {
        let mut bits = self.0;
        let mut nearest = None;
        while bits != 0 {
            let index = bits.trailing_zeros() as i32;
            bits &= bits - 1;
            let distance = (index % WIDTH).abs_diff(x) + (index / WIDTH).abs_diff(y);
            nearest = Some(nearest.map_or(distance, |n: u32| n.min(distance)));
        }
        nearest
    }

    /// Returns `true` once every brick is gone.
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The ball, in sub-pixel units (see the module docs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Ball {
    /// Horizontal position, `0..=X_MAX` while in play.
    pub(crate) x: i32,
    /// Vertical position; `>= FLOOR` means the ball is lost.
    pub(crate) y: i32,
    /// Horizontal velocity per tick.
    pub(crate) vx: i32,
    /// Vertical velocity per tick (positive = falling).
    pub(crate) vy: i32,
}

impl Ball {
    /// The cell the ball is drawn in.
    pub(crate) const fn cell(self) -> (i32, i32) {
        (to_cell(self.x), to_cell(self.y))
    }

    /// Returns `true` once the ball has reached the paddle row.
    pub(crate) const fn at_paddle_row(self) -> bool {
        self.y >= PADDLE_TOP
    }
}

/// What happened to the ball during one [`step_ball`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StepReport {
    /// Bricks destroyed this step: at most one per axis.
    pub(crate) broken: [Option<Point>; 2],
    /// The ball rebounded off the paddle.
    pub(crate) paddle_hit: bool,
    /// The ball fell off the bottom of the field.
    pub(crate) lost: bool,
}

impl StepReport {
    /// Number of bricks destroyed this step.
    pub(crate) fn broken_count(&self) -> u32 {
        self.broken.iter().flatten().count() as u32
    }
}

/// The rebound angle (index into the slope table) for a ball at sub-pixel
/// `x` meeting a paddle whose left cell is `paddle_x`, or `None` if the ball
/// misses the paddle.
pub(crate) const fn contact_angle(x: i32, paddle_x: i32) -> Option<usize> {
    let offset = x - paddle_x * ONE;
    if offset >= 0 && offset < PADDLE_SPAN {
        // `offset * ANGLE_COUNT / PADDLE_SPAN` splits the paddle into equal
        // bands; PADDLE_SPAN is a power of two, so this is a shift.
        Some((offset * ANGLE_COUNT as i32 / PADDLE_SPAN) as usize)
    } else {
        None
    }
}

/// Horizontal velocity for rebound angle `angle` at vertical speed `speed`.
pub(crate) const fn launch_vx(angle: usize, speed: i32) -> i32 {
    let slope = if angle < ANGLE_COUNT {
        ANGLE_SLOPES[angle]
    } else {
        ANGLE_SLOPES[ANGLE_COUNT - 1]
    };
    speed * slope / SLOPE_DENOMINATOR
}

/// `speed` after `boosts` dry-spell speed-ups.
const fn boosted_speed(speed: i32, boosts: u8) -> i32 {
    speed + boosts as i32 * BOOST_STEP
}

/// Vertical ball speed on `level` (0-based); levels past the table reuse
/// the fastest speed.
pub(crate) const fn level_speed(level: usize) -> i32 {
    if level < LEVEL_COUNT {
        LEVEL_SPEEDS[level]
    } else {
        LEVEL_SPEEDS[LEVEL_COUNT - 1]
    }
}

/// Advances `ball` by one tick: walls, ceiling, bricks (destroying them) and,
/// if `paddle` is `Some(left cell)`, the paddle.
///
/// Motion is resolved one axis at a time, horizontal first: the ball moves
/// along `x`, and if that carries it into a brick the brick breaks and the
/// horizontal motion is undone and reversed; then the same for `y`, tested
/// from the new column so diagonal corner hits are caught. A ball crossing
/// into the paddle row above the paddle rebounds at an angle set by where it
/// struck (see [`contact_angle`]) with vertical speed `speed`.
pub(crate) fn step_ball(
    ball: &mut Ball,
    bricks: &mut BrickMap,
    paddle: Option<i32>,
    speed: i32,
) -> StepReport {
    let mut report = StepReport::default();
    let (col, row) = ball.cell();

    // Horizontal: side walls reflect, a brick in the next column breaks.
    let mut x = ball.x + ball.vx;
    if x < 0 {
        x = -x;
        ball.vx = -ball.vx;
    } else if x > X_MAX {
        x = 2 * X_MAX - x;
        ball.vx = -ball.vx;
    }
    let new_col = to_cell(x);
    if new_col != col && bricks.remove(new_col, row) {
        report.broken[0] = Some(cell_point(new_col, row));
        ball.vx = -ball.vx;
        x = ball.x;
    }
    ball.x = x;
    let col = to_cell(x);

    // Vertical: the ceiling reflects, a brick in the next row breaks, the
    // paddle rebounds.
    let mut y = ball.y + ball.vy;
    if y < 0 {
        y = -y;
        ball.vy = -ball.vy;
    }
    let new_row = to_cell(y);
    if new_row != row && bricks.remove(col, new_row) {
        report.broken[1] = Some(cell_point(col, new_row));
        ball.vy = -ball.vy;
        y = ball.y;
    } else if ball.vy > 0
        && row < PADDLE_ROW
        && new_row >= PADDLE_ROW
        && let Some(angle) = paddle.and_then(|p| contact_angle(ball.x, p))
    {
        ball.vx = launch_vx(angle, speed);
        ball.vy = -speed;
        y = ball.y;
        report.paddle_hit = true;
    }
    ball.y = y;
    report.lost = ball.y >= FLOOR;
    report
}

/// Converts a cell known to lie on the field to a [`Point`].
const fn cell_point(x: i32, y: i32) -> Point {
    Point::new(x as i16, y as i16)
}

/// The stage of play.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Phase {
    /// The ball rests on the paddle and launches when the count runs out.
    Serving {
        /// Ticks until launch, including the launch tick.
        ticks_left: u16,
    },
    /// The ball is in flight.
    Playing,
    /// A level was cleared; the next one loads when the count runs out.
    LevelClear {
        /// Ticks until the next level starts.
        ticks_left: u16,
    },
    /// The game is finished.
    Over(Outcome),
}

/// A brick destroyed recently, for the flash effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Flash {
    /// The brick's cell.
    pub(crate) cell: Point,
    /// Remaining flash ticks; zero means the slot is free.
    pub(crate) ticks_left: u8,
}

/// The complete game state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    level: usize,
    lives: u8,
    score: u32,
    ticks: u32,
    paddle_x: i32,
    ball: Ball,
    bricks: BrickMap,
    phase: Phase,
    /// Where on the paddle the ball rests while serving, in sub-pixels from
    /// the paddle's left edge.
    serve_offset: i32,
    flashes: [Flash; FLASH_SLOTS],
    /// Paddle returns in a row that have broken nothing.
    dry_returns: u8,
    /// Speed-ups so far on this level.
    boosts: u8,
}

impl Default for Field {
    /// A fresh first level waiting to serve from the paddle's centre. Real
    /// games start from [`Field::new`], which randomises the serve.
    fn default() -> Self {
        Self::with_serve_offset(PADDLE_SPAN / 2)
    }
}

impl Field {
    /// Starts a new game.
    pub(crate) fn new(rng: &mut Rng) -> Self {
        let mut field = Self::default();
        field.begin_serve(rng);
        field
    }

    /// A first-level field serving from `serve_offset`.
    fn with_serve_offset(serve_offset: i32) -> Self {
        let mut field = Self {
            level: 0,
            lives: START_LIVES,
            score: 0,
            ticks: 0,
            paddle_x: PADDLE_MAX_X / 2,
            ball: Ball::default(),
            bricks: BrickMap::from_rows(LEVELS[0]),
            phase: Phase::Serving {
                ticks_left: SERVE_TICKS,
            },
            serve_offset,
            flashes: [Flash::default(); FLASH_SLOTS],
            dry_returns: 0,
            boosts: 0,
        };
        field.ball = field.resting_ball(field.paddle_x);
        field
    }

    /// Current level, 0-based.
    #[cfg(test)]
    pub(crate) const fn level(&self) -> usize {
        self.level
    }

    /// Lives remaining, including the ball in play.
    pub(crate) const fn lives(&self) -> u8 {
        self.lives
    }

    /// Points scored so far.
    pub(crate) const fn score(&self) -> u32 {
        self.score
    }

    /// The paddle's left cell.
    pub(crate) const fn paddle_x(&self) -> i32 {
        self.paddle_x
    }

    /// The ball.
    pub(crate) const fn ball(&self) -> Ball {
        self.ball
    }

    /// The bricks still standing.
    pub(crate) const fn bricks(&self) -> BrickMap {
        self.bricks
    }

    /// The stage of play.
    pub(crate) const fn phase(&self) -> Phase {
        self.phase
    }

    /// Vertical ball speed now: the level's speed plus any dry-spell
    /// speed-ups.
    pub(crate) const fn speed(&self) -> i32 {
        boosted_speed(level_speed(self.level), self.boosts)
    }

    /// Recently destroyed bricks.
    pub(crate) const fn flashes(&self) -> &[Flash; FLASH_SLOTS] {
        &self.flashes
    }

    /// Returns `true` if `mv` keeps the paddle on the field.
    pub(crate) const fn is_legal(&self, mv: Move) -> bool {
        let x = self.paddle_x + mv.delta();
        x >= 0 && x <= PADDLE_MAX_X
    }

    /// The ball resting on a paddle at `paddle_x`, as during a serve.
    pub(crate) const fn resting_ball(&self, paddle_x: i32) -> Ball {
        Ball {
            x: paddle_x * ONE + self.serve_offset,
            y: PADDLE_TOP - HALF,
            vx: 0,
            vy: 0,
        }
    }

    /// The ball as it would leave a paddle at `paddle_x` at the end of the
    /// serve.
    pub(crate) const fn served_ball(&self, paddle_x: i32) -> Ball {
        let mut ball = self.resting_ball(paddle_x);
        let speed = self.speed();
        if let Some(angle) = contact_angle(ball.x, paddle_x) {
            ball.vx = launch_vx(angle, speed);
        }
        ball.vy = -speed;
        ball
    }

    /// Applies one tick of play with the controller input `mv`. An illegal
    /// move (into a wall) is treated as [`Move::Stay`].
    pub(crate) fn apply(&mut self, mv: Move, rng: &mut Rng) -> Status {
        if let Phase::Over(outcome) = self.phase {
            return Status::Over(outcome);
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks >= MAX_TICKS {
            return self.finish(Outcome::Ended);
        }
        self.age_flashes();
        if self.is_legal(mv) {
            self.paddle_x += mv.delta();
        }

        match self.phase {
            Phase::Serving { ticks_left } => {
                if ticks_left <= 1 {
                    self.ball = self.served_ball(self.paddle_x);
                    self.phase = Phase::Playing;
                } else {
                    self.ball = self.resting_ball(self.paddle_x);
                    self.phase = Phase::Serving {
                        ticks_left: ticks_left - 1,
                    };
                }
            }
            Phase::Playing => return self.play_ball(rng),
            Phase::LevelClear { ticks_left } => {
                if ticks_left <= 1 {
                    self.level += 1;
                    self.boosts = 0;
                    self.dry_returns = 0;
                    self.bricks = BrickMap::from_rows(LEVELS[self.level % LEVEL_COUNT]);
                    self.begin_serve(rng);
                } else {
                    self.phase = Phase::LevelClear {
                        ticks_left: ticks_left - 1,
                    };
                }
            }
            Phase::Over(_) => {}
        }
        Status::Running
    }

    /// Moves the ball in flight and handles everything it touches.
    fn play_ball(&mut self, rng: &mut Rng) -> Status {
        let speed = self.speed();
        let report = step_ball(&mut self.ball, &mut self.bricks, Some(self.paddle_x), speed);
        for cell in report.broken.into_iter().flatten() {
            self.score = self.score.saturating_add(row_points(cell.y));
            self.start_flash(cell);
            self.dry_returns = 0;
        }
        if report.paddle_hit {
            self.count_dry_return();
        }
        if self.bricks.is_empty() {
            if self.level + 1 >= LEVEL_COUNT {
                return self.finish(Outcome::Won);
            }
            self.phase = Phase::LevelClear {
                ticks_left: LEVEL_CLEAR_TICKS,
            };
        } else if report.lost {
            self.lives = self.lives.saturating_sub(1);
            if self.lives == 0 {
                return self.finish(Outcome::Lost);
            }
            self.begin_serve(rng);
        }
        Status::Running
    }

    /// Counts a paddle return; after [`DRY_RETURNS_PER_BOOST`] in a row
    /// without a brick, speeds the ball up a step (see the module docs). The
    /// ball has just left the paddle, so its velocity is rescaled to the new
    /// speed straight away, keeping its angle.
    fn count_dry_return(&mut self) {
        self.dry_returns = self.dry_returns.saturating_add(1);
        if self.dry_returns < DRY_RETURNS_PER_BOOST || self.boosts >= MAX_BOOSTS {
            return;
        }
        let old = self.speed();
        self.boosts += 1;
        self.dry_returns = 0;
        let new = self.speed();
        // vx = old × slope / SLOPE_DENOMINATOR, so this is exact.
        self.ball.vx = self.ball.vx * new / old;
        self.ball.vy = -new;
    }

    /// Puts the ball on the paddle at a random spot and starts the serve
    /// countdown.
    fn begin_serve(&mut self, rng: &mut Rng) {
        self.serve_offset = rng.range(SERVE_EDGE_MARGIN, PADDLE_SPAN - SERVE_EDGE_MARGIN);
        self.ball = self.resting_ball(self.paddle_x);
        self.phase = Phase::Serving {
            ticks_left: SERVE_TICKS,
        };
    }

    fn finish(&mut self, outcome: Outcome) -> Status {
        self.phase = Phase::Over(outcome);
        Status::Over(outcome)
    }

    fn age_flashes(&mut self) {
        for flash in &mut self.flashes {
            flash.ticks_left = flash.ticks_left.saturating_sub(1);
        }
    }

    /// Records a destroyed brick in the free (or oldest) flash slot.
    fn start_flash(&mut self, cell: Point) {
        if let Some(slot) = self.flashes.iter_mut().min_by_key(|f| f.ticks_left) {
            *slot = Flash {
                cell,
                ticks_left: FLASH_TICKS,
            };
        }
    }
}

/// Points for a brick in row `y`.
fn row_points(y: i16) -> u32 {
    usize::try_from(y)
        .ok()
        .and_then(|row| ROW_POINTS.get(row))
        .copied()
        .unwrap_or(1)
}

/// Test-only constructors and setters, so tests can build exact positions.
#[cfg(test)]
impl Field {
    pub(crate) fn set_bricks(&mut self, bricks: BrickMap) {
        self.bricks = bricks;
    }

    pub(crate) fn set_ball(&mut self, ball: Ball) {
        self.ball = ball;
        self.phase = Phase::Playing;
    }

    pub(crate) fn set_paddle(&mut self, x: i32) {
        self.paddle_x = x;
    }

    pub(crate) fn set_level(&mut self, level: usize) {
        self.level = level;
    }

    pub(crate) fn set_lives(&mut self, lives: u8) {
        self.lives = lives;
    }

    pub(crate) fn set_ticks(&mut self, ticks: u32) {
        self.ticks = ticks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ball(x: i32, y: i32, vx: i32, vy: i32) -> Ball {
        Ball { x, y, vx, vy }
    }

    fn playing(bricks: BrickMap, b: Ball, paddle: i32) -> Field {
        let mut f = Field::default();
        f.set_bricks(bricks);
        f.set_ball(b);
        f.set_paddle(paddle);
        f
    }

    #[test]
    fn brick_map_basics_and_bounds() {
        let mut m = BrickMap::from_rows([0b10001, 0, 0, 0b11111]);
        assert_eq!(m.count(), 7);
        assert!(m.contains(0, 0) && m.contains(4, 0) && !m.contains(2, 0));
        assert!(m.contains(4, 3));
        for (x, y) in [(-1, 0), (5, 0), (0, -1), (0, 4), (0, 7), (i32::MAX, 0)] {
            assert!(!m.contains(x, y));
            assert!(!m.remove(x, y));
        }
        assert!(m.remove(0, 0));
        assert!(!m.remove(0, 0));
        assert_eq!(m.count(), 6);
        // Bits beyond the field width are ignored.
        assert_eq!(BrickMap::from_rows([0xFF, 0, 0, 0]).count(), 5);
        assert!(BrickMap::default().is_empty());
        assert_eq!(BrickMap::default().nearest_distance(0, 0), None);
        let m = BrickMap::from_rows([0, 0b00100, 0, 0b00001]);
        assert_eq!(m.nearest_distance(2, 1), Some(0));
        assert_eq!(m.nearest_distance(4, 6), Some(7));
        assert_eq!(m.nearest_distance(0, 7), Some(4));
    }

    #[test]
    fn levels_are_valid() {
        for (i, rows) in LEVELS.iter().enumerate() {
            let m = BrickMap::from_rows(*rows);
            assert!(m.count() > 0, "level {i} is empty");
            assert!(rows.iter().all(|r| u32::from(*r) < (1 << WIDTH)));
        }
        // Velocity components must stay under one cell per tick.
        for level in 0..LEVEL_COUNT {
            let s = level_speed(level);
            for a in 0..ANGLE_COUNT {
                assert!(launch_vx(a, s).abs() < ONE && s < ONE);
            }
        }
    }

    #[test]
    fn reflects_off_left_wall() {
        let mut b = ball(20, 4 * ONE + 128, -50, 0);
        let r = step_ball(&mut b, &mut BrickMap::default(), None, 100);
        assert_eq!((b.x, b.vx), (30, 50));
        assert_eq!(r, StepReport::default());
    }

    #[test]
    fn reflects_off_right_wall() {
        let mut b = ball(X_MAX - 10, 4 * ONE, 40, 10);
        step_ball(&mut b, &mut BrickMap::default(), None, 100);
        assert_eq!((b.x, b.vx), (X_MAX - 30, -40));
        assert_eq!(b.cell().0, WIDTH - 1);
    }

    #[test]
    fn reflects_off_ceiling() {
        let mut b = ball(2 * ONE, 30, 0, -100);
        step_ball(&mut b, &mut BrickMap::default(), None, 100);
        assert_eq!((b.y, b.vy), (70, 100));
    }

    #[test]
    fn exact_corner_reflects_both_axes() {
        let mut b = ball(5, 5, -10, -10);
        step_ball(&mut b, &mut BrickMap::default(), None, 100);
        assert_eq!(b, ball(5, 5, 10, 10));
    }

    #[test]
    fn breaks_brick_from_below() {
        let mut m = BrickMap::from_rows([0, 0, 0b00100, 0]);
        let start = ball(2 * ONE + 128, 3 * ONE + 20, 0, -100);
        let mut b = start;
        let r = step_ball(&mut b, &mut m, None, 100);
        assert_eq!(r.broken, [None, Some(Point::new(2, 2))]);
        assert!(m.is_empty());
        assert_eq!((b.y, b.vy), (start.y, 100));
    }

    #[test]
    fn breaks_brick_from_the_side() {
        let mut m = BrickMap::from_rows([0, 0b00010, 0, 0]);
        let mut b = ball(2 * ONE + 10, ONE + 128, -50, 30);
        let r = step_ball(&mut b, &mut m, None, 100);
        assert_eq!(r.broken, [Some(Point::new(1, 1)), None]);
        assert_eq!((b.x, b.vx), (2 * ONE + 10, 50));
        assert_eq!(b.y, ONE + 158);
    }

    #[test]
    fn breaks_brick_diagonally() {
        // Moving up-left across a corner into a brick at (1, 1).
        let mut m = BrickMap::from_rows([0, 0b00010, 0, 0]);
        let mut b = ball(2 * ONE + 10, 2 * ONE + 10, -50, -50);
        let r = step_ball(&mut b, &mut m, None, 100);
        assert_eq!(r.broken, [None, Some(Point::new(1, 1))]);
        assert_eq!((b.x, b.vy), (2 * ONE - 40, 50));
    }

    #[test]
    fn breaks_bricks_on_both_axes() {
        // Ball in (2, 2); bricks to its left (1, 2) and above it (2, 1).
        let mut m = BrickMap::from_rows([0, 0b00100, 0b00010, 0]);
        let mut b = ball(2 * ONE + 10, 2 * ONE + 10, -50, -50);
        let r = step_ball(&mut b, &mut m, None, 100);
        assert_eq!(r.broken_count(), 2);
        assert!(m.is_empty());
        assert_eq!(b, ball(2 * ONE + 10, 2 * ONE + 10, 50, 50));
    }

    #[test]
    fn paddle_angle_depends_on_contact_offset() {
        let speed = 120;
        let mut previous = i32::MIN;
        for offset in 0..PADDLE_SPAN {
            let mut b = ball(ONE + offset, PADDLE_TOP - 10, 0, 50);
            let r = step_ball(&mut b, &mut BrickMap::default(), Some(1), speed);
            assert!(r.paddle_hit, "offset {offset}");
            assert_eq!(b.vy, -speed);
            assert_ne!(b.vx, 0);
            assert!(b.vx >= previous, "angles must sweep left to right");
            previous = b.vx;
            assert_eq!(b.y, PADDLE_TOP - 10);
        }
        assert_eq!(contact_angle(ONE, 1), Some(0));
        assert_eq!(contact_angle(3 * ONE - 1, 1), Some(ANGLE_COUNT - 1));
        assert_eq!(contact_angle(ONE - 1, 1), None);
        assert_eq!(contact_angle(3 * ONE, 1), None);
    }

    #[test]
    fn ball_beside_paddle_falls_through_and_is_lost() {
        let mut b = ball(4 * ONE + 128, PADDLE_TOP - 10, 0, 100);
        let mut m = BrickMap::default();
        let r = step_ball(&mut b, &mut m, Some(0), 100);
        assert!(!r.paddle_hit && !r.lost);
        assert_eq!(b.cell(), (4, PADDLE_ROW));
        let r = step_ball(&mut b, &mut m, Some(0), 100);
        assert!(!r.lost);
        let r = step_ball(&mut b, &mut m, Some(0), 100);
        assert!(r.lost);
    }

    #[test]
    fn rising_ball_ignores_paddle() {
        let mut b = ball(ONE, PADDLE_TOP + 10, 0, -100);
        let r = step_ball(&mut b, &mut BrickMap::default(), Some(0), 100);
        assert!(!r.paddle_hit);
        assert_eq!(b.vy, -100);
    }

    #[test]
    fn ball_never_leaves_field_horizontally() {
        let mut rng = Rng::from_seed([3, 1, 4, 1]);
        for _ in 0..500 {
            let mut b = ball(
                rng.range(0, X_MAX + 1),
                rng.range(BRICK_ROWS as i32 * ONE, PADDLE_TOP),
                rng.range(-200, 201),
                rng.range(-200, 201),
            );
            let mut m = BrickMap::from_rows(LEVELS[2]);
            for _ in 0..200 {
                let r = step_ball(&mut b, &mut m, Some(rng.range(0, PADDLE_MAX_X + 1)), 140);
                assert!((0..=X_MAX).contains(&b.x) && b.y >= 0, "{b:?}");
                let (cx, cy) = b.cell();
                assert!(!m.contains(cx, cy), "ball inside a brick: {b:?}");
                if r.lost {
                    break;
                }
            }
        }
    }

    #[test]
    fn legal_moves_at_both_edges() {
        let mut f = Field::default();
        f.set_paddle(0);
        assert!(!f.is_legal(Move::Left));
        assert!(f.is_legal(Move::Stay) && f.is_legal(Move::Right));
        f.set_paddle(PADDLE_MAX_X);
        assert!(!f.is_legal(Move::Right));
        assert!(f.is_legal(Move::Left));
        // Illegal moves are ignored.
        let mut rng = Rng::from_seed([1; 4]);
        f.apply(Move::Right, &mut rng);
        assert_eq!(f.paddle_x(), PADDLE_MAX_X);
    }

    #[test]
    fn serve_follows_paddle_then_launches_upwards() {
        let mut rng = Rng::from_seed([5; 4]);
        let mut f = Field::new(&mut rng);
        for _ in 1..SERVE_TICKS {
            f.apply(Move::Left, &mut rng);
            assert_eq!(f.ball(), f.resting_ball(f.paddle_x()));
            assert!(matches!(f.phase(), Phase::Serving { .. }));
        }
        f.apply(Move::Stay, &mut rng);
        assert_eq!(f.phase(), Phase::Playing);
        assert_eq!(f.ball(), f.served_ball(0));
        assert!(f.ball().vy < 0 && f.ball().vx != 0);
    }

    #[test]
    fn scoring_and_flash() {
        let mut rng = Rng::from_seed([2; 4]);
        let mut f = playing(
            BrickMap::from_rows([0b00001, 0, 0b00100, 0]),
            ball(2 * ONE + 128, 3 * ONE + 20, 0, -100),
            0,
        );
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Running);
        assert_eq!(f.score(), ROW_POINTS[2]);
        assert!(
            f.flashes()
                .iter()
                .any(|fl| fl.cell == Point::new(2, 2) && fl.ticks_left == FLASH_TICKS)
        );
        for _ in 0..FLASH_TICKS {
            f.apply(Move::Stay, &mut rng);
        }
        assert!(f.flashes().iter().all(|fl| fl.ticks_left == 0));
    }

    #[test]
    fn losing_a_life_reserves_and_last_life_loses() {
        let mut rng = Rng::from_seed([4; 4]);
        let mut f = playing(
            BrickMap::from_rows(LEVELS[0]),
            ball(4 * ONE, FLOOR - 1, 0, 100),
            0,
        );
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Running);
        assert_eq!(f.lives(), START_LIVES - 1);
        assert!(matches!(f.phase(), Phase::Serving { .. }));

        f.set_lives(1);
        f.set_ball(ball(4 * ONE, FLOOR - 1, 0, 100));
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Over(Outcome::Lost));
        assert_eq!(f.lives(), 0);
        // Further ticks keep reporting the outcome without changing anything.
        let frozen = f.clone();
        assert_eq!(f.apply(Move::Left, &mut rng), Status::Over(Outcome::Lost));
        assert_eq!(f, frozen);
    }

    #[test]
    fn a_dry_spell_speeds_the_ball_up_keeping_its_angle() {
        let mut f = Field::default();
        let base = f.speed();
        let vx = launch_vx(1, base);
        f.set_ball(Ball {
            x: 2 * ONE,
            y: PADDLE_TOP - ONE,
            vx,
            vy: -base,
        });
        for _ in 1..DRY_RETURNS_PER_BOOST {
            f.count_dry_return();
        }
        assert_eq!(f.speed(), base, "not yet");
        f.count_dry_return();
        let boosted = f.speed();
        assert!(boosted > base);
        assert_eq!(f.ball().vy, -boosted);
        assert_eq!(
            f.ball().vx,
            launch_vx(1, boosted),
            "angle must be kept exactly"
        );
    }

    #[test]
    fn speed_ups_are_capped_per_level() {
        let mut f = Field::default();
        f.set_ball(Ball {
            x: 2 * ONE,
            y: PADDLE_TOP - ONE,
            vx: launch_vx(0, f.speed()),
            vy: -f.speed(),
        });
        for _ in 0..u32::from(DRY_RETURNS_PER_BOOST) * u32::from(MAX_BOOSTS) * 2 {
            f.count_dry_return();
        }
        assert_eq!(f.speed(), boosted_speed(level_speed(0), MAX_BOOSTS));
        assert!(f.ball().vx.abs() < ONE && f.ball().vy.abs() < ONE);
    }

    #[test]
    fn clearing_a_level_advances_and_speeds_up() {
        let mut rng = Rng::from_seed([6; 4]);
        let mut f = playing(
            BrickMap::from_rows([0, 0, 0b00100, 0]),
            ball(2 * ONE + 128, 3 * ONE + 20, 0, -100),
            0,
        );
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Running);
        assert!(matches!(f.phase(), Phase::LevelClear { .. }));
        for _ in 0..LEVEL_CLEAR_TICKS {
            assert_eq!(f.apply(Move::Stay, &mut rng), Status::Running);
        }
        assert_eq!(f.level(), 1);
        assert!(matches!(f.phase(), Phase::Serving { .. }));
        assert_eq!(f.bricks(), BrickMap::from_rows(LEVELS[1]));
        assert!(f.speed() > level_speed(0));
        assert_eq!(f.lives(), START_LIVES);
    }

    #[test]
    fn clearing_the_last_level_wins() {
        let mut rng = Rng::from_seed([7; 4]);
        let mut f = playing(
            BrickMap::from_rows([0, 0, 0b00100, 0]),
            ball(2 * ONE + 128, 3 * ONE + 20, 0, -100),
            0,
        );
        f.set_level(LEVEL_COUNT - 1);
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Over(Outcome::Won));
    }

    #[test]
    fn tick_cap_ends_the_game() {
        let mut rng = Rng::from_seed([8; 4]);
        let mut f = Field::new(&mut rng);
        f.set_ticks(MAX_TICKS - 2);
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Running);
        assert_eq!(f.apply(Move::Stay, &mut rng), Status::Over(Outcome::Ended));
    }

    #[test]
    fn move_towards() {
        assert_eq!(Move::towards(2, 0), Move::Left);
        assert_eq!(Move::towards(2, 2), Move::Stay);
        assert_eq!(Move::towards(0, 3), Move::Right);
    }
}
