//! The Bricks player: an AI that watches the field and steers the paddle.
//!
//! # How it plays
//!
//! The player looks only at what is on screen: the ball (position and the
//! direction it is visibly moving), the bricks and the paddle. Whenever the
//! ball changes direction it waits a short *reaction delay*, then plans:
//!
//! 1. For every paddle position it simulates the ball forward with the real
//!    physics ([`step_ball`]), bouncing off walls and the visible bricks,
//!    until the ball either meets the paddle or passes it. Positions the
//!    paddle cannot reach in time (it moves one cell per tick) are dropped.
//! 2. Each position that catches the ball strikes it with a different part
//!    of the paddle and so sends it back at a different angle. The player
//!    simulates each outgoing flight until the ball comes back down and
//!    scores it by the bricks it would break (clearing the level is worth a
//!    bonus).
//! 3. If no return breaks a brick on its next flight (typically the last
//!    few bricks in a corner), it looks one flight further: for each return
//!    it simulates the ball coming back down and every catch the paddle
//!    could still reach, and scores the return by the best brick-breaking
//!    shot that catch sets up (discounted, so a hit now beats a hit later).
//!    It also remembers its last few brick-less shots and avoids repeating
//!    them: the ball's positions and velocities lie on a coarse lattice, so
//!    a purely greedy choice tends to cycle. (Where no shot can escape a
//!    cycle, the rules' dry-spell speed-up changes the lattice; see
//!    `rules`.)
//! 4. It moves towards the best position, breaking ties with a small random
//!    jitter so equal choices vary between games.
//!
//! While serving it does the same for the launch: it picks where to carry
//! the ball before the serve timer fires.
//!
//! # Imperfection
//!
//! A flawless player would never lose a ball, which is dull to watch. Each
//! game draws a [`Personality`]: a maximum reaction delay, how often the
//! player misjudges the landing spot by one cell, and how often it hesitates
//! for a tick. These produce occasional lost balls and a mix of wins and
//! losses while the play still looks purposeful.
//!
//! # Cost
//!
//! A plan runs at most `(PADDLE_MAX_X + 1) * 2 * MAX_SIM_TICKS` ball steps
//! (512 with the current constants). The two-flight lookahead, used only
//! when no return breaks a brick, adds up to `(PADDLE_MAX_X + 1)²` more
//! flight pairs, about 2 500 steps in all. Each step is a handful of integer
//! operations, and plans only happen when the ball changes direction.

use retro_engine::fixed::to_cell;
use retro_engine::rng::Rng;

use super::rules::{Ball, BrickMap, Field, Move, PADDLE_MAX_X, PADDLE_ROW, Phase, step_ball};

/// Longest flight the player simulates, in ticks. A full trip from the
/// paddle to the ceiling and back takes about 32 ticks at the slowest speed,
/// so this comfortably covers every real flight.
const MAX_SIM_TICKS: u32 = 64;
/// Value of one brick broken by a planned return.
const BRICK_VALUE: i32 = 16;
/// Extra value for a return that clears the level.
const CLEAR_BONUS: i32 = 64;
/// Value lost per cell of paddle travel, so the player does not dash across
/// the field for an equally good shot.
const TRAVEL_COST: i32 = 1;
/// Value lost per cell by which a brick-less flight misses the nearest
/// brick.
const MISS_DISTANCE_COST: i32 = 2;
/// Cap on the miss distance that is scored, so the penalty stays small.
const MAX_MISS_DISTANCE: u32 = 6;
/// Random tie-break added to each candidate, `0..TIE_BREAK_JITTER`. Kept
/// below [`BRICK_VALUE`] so it never outweighs a real brick.
const TIE_BREAK_JITTER: u32 = 6;
/// A brick-breaking shot set up for the flight after next is worth its
/// value divided by this, so a hit now always beats a hit later.
const LOOKAHEAD_DISCOUNT: i32 = 2;
/// Value lost by a brick-less return that repeats a recent shot. Larger
/// than the spread of near-miss scores' jitter, below [`BRICK_VALUE`].
const REPEAT_PENALTY: i32 = 8;
/// How many recent brick-less shots the player remembers.
const SHOT_MEMORY: usize = 8;
/// Number of paddle positions.
const CANDIDATES: usize = PADDLE_MAX_X as usize + 1;

/// Range (inclusive) of a personality's maximum reaction delay, in ticks.
const REACTION_MAX_TICKS: (u32, u32) = (1, 3);
/// Range (inclusive) of "one in N" chances that a plan misjudges the
/// landing spot by one cell.
const BLUNDER_ONE_IN: (u32, u32) = (9, 16);
/// Range (inclusive) of "one in N" chances that the player hesitates for a
/// tick while it still needs to move.
const HESITATE_ONE_IN: (u32, u32) = (6, 12);

/// Per-game quirks that make each game look different.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Personality {
    /// Longest delay, in ticks, between the ball changing direction and the
    /// player re-planning.
    reaction_max: u32,
    /// A plan is off by one cell with probability `1 / blunder_one_in`.
    blunder_one_in: u32,
    /// The paddle idles for a tick with probability `1 / hesitate_one_in`.
    hesitate_one_in: u32,
}

impl Default for Personality {
    fn default() -> Self {
        Self {
            reaction_max: REACTION_MAX_TICKS.0,
            blunder_one_in: BLUNDER_ONE_IN.1,
            hesitate_one_in: HESITATE_ONE_IN.1,
        }
    }
}

impl Personality {
    /// Draws a random personality.
    fn random(rng: &mut Rng) -> Self {
        Self {
            reaction_max: rng.range_inclusive(REACTION_MAX_TICKS.0, REACTION_MAX_TICKS.1),
            blunder_one_in: rng.range_inclusive(BLUNDER_ONE_IN.0, BLUNDER_ONE_IN.1),
            hesitate_one_in: rng.range_inclusive(HESITATE_ONE_IN.0, HESITATE_ONE_IN.1),
        }
    }
}

/// The AI player's memory between ticks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Player {
    personality: Personality,
    /// Paddle position the player is heading for, if it has a plan.
    target: Option<i32>,
    /// The ball velocity the current plan was made for.
    seen_velocity: (i32, i32),
    /// The ball changed direction and the player has not re-planned yet.
    needs_plan: bool,
    /// Ticks left before the player reacts to the last direction change.
    reaction_left: u32,
    /// The current serve has been planned.
    serve_planned: bool,
    /// Recent returns that broke nothing, to avoid repeating them.
    shots: ShotMemory,
    /// The bricks when the player last looked, to notice hits.
    bricks_seen: BrickMap,
}

/// A return as it leaves the paddle: sub-pixel `x` and horizontal velocity.
/// The paddle row and vertical speed are fixed, so these two pin down the
/// whole outgoing flight.
type Shot = (i32, i32);

/// A small ring buffer of recent [`Shot`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ShotMemory {
    shots: [Option<Shot>; SHOT_MEMORY],
    next: usize,
}

impl ShotMemory {
    /// The shot a ball just leaving the paddle is making.
    const fn of(ball: Ball) -> Shot {
        (ball.x, ball.vx)
    }

    fn remember(&mut self, shot: Shot) {
        self.shots[self.next] = Some(shot);
        self.next = (self.next + 1) % SHOT_MEMORY;
    }

    fn contains(&self, shot: Shot) -> bool {
        self.shots.contains(&Some(shot))
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

impl Player {
    /// A player with a freshly drawn personality.
    pub(crate) fn new(rng: &mut Rng) -> Self {
        Self {
            personality: Personality::random(rng),
            ..Self::default()
        }
    }

    /// Chooses this tick's move. The result is always legal for `field`.
    pub(crate) fn decide(&mut self, field: &Field, rng: &mut Rng) -> Move {
        match field.phase() {
            Phase::Serving { ticks_left } => {
                self.shots.clear();
                self.bricks_seen = field.bricks();
                if !self.serve_planned {
                    self.serve_planned = true;
                    self.target = Some(plan_serve(field, u32::from(ticks_left), rng));
                }
                // The launch is a direction change the player saw coming.
                self.seen_velocity = (0, 0);
                self.needs_plan = true;
                self.reaction_left = 0;
            }
            Phase::Playing => {
                self.serve_planned = false;
                self.watch_ball(field, rng);
            }
            Phase::LevelClear { .. } | Phase::Over(_) => {
                self.serve_planned = false;
                self.target = None;
                return Move::Stay;
            }
        }
        self.steer(field, rng)
    }

    /// Notices direction changes and re-plans after the reaction delay.
    fn watch_ball(&mut self, field: &Field, rng: &mut Rng) {
        let ball = field.ball();
        if field.bricks() != self.bricks_seen {
            // A brick broke: progress, so old shots are fair game again.
            self.bricks_seen = field.bricks();
            self.shots.clear();
        }
        let velocity = (ball.vx, ball.vy);
        if velocity != self.seen_velocity {
            let launched = self.seen_velocity == (0, 0);
            // Falling, now rising, just above the paddle: a paddle return.
            // (A brick hit from above happens far higher up the field.)
            if self.seen_velocity.1 > 0 && ball.vy < 0 && ball.cell().1 == PADDLE_ROW - 1 {
                self.shots.remember(ShotMemory::of(ball));
            }
            self.seen_velocity = velocity;
            self.needs_plan = true;
            self.reaction_left = if launched {
                0
            } else {
                rng.below(self.personality.reaction_max + 1)
            };
        }
        if !self.needs_plan {
            return;
        }
        if self.reaction_left > 0 {
            self.reaction_left -= 1;
            return;
        }
        self.needs_plan = false;
        if let Some(target) = plan_return(field, &self.shots, rng) {
            self.target = Some(self.maybe_misjudge(target, rng));
        }
    }

    /// Occasionally shifts a plan by one cell: the player misread the
    /// bounce.
    fn maybe_misjudge(&self, target: i32, rng: &mut Rng) -> i32 {
        if !rng.chance(1, self.personality.blunder_one_in) {
            return target;
        }
        let shifted = if rng.chance(1, 2) {
            target - 1
        } else {
            target + 1
        };
        if (0..=PADDLE_MAX_X).contains(&shifted) {
            shifted
        } else {
            // At a wall the only misjudgement left is the other way.
            target * 2 - shifted
        }
    }

    /// One step towards the target, with the occasional hesitation.
    fn steer(&self, field: &Field, rng: &mut Rng) -> Move {
        let paddle = field.paddle_x();
        let Some(target) = self.target else {
            return Move::Stay;
        };
        let mv = Move::towards(paddle, target.clamp(0, PADDLE_MAX_X));
        if mv != Move::Stay && rng.chance(1, self.personality.hesitate_one_in) {
            return Move::Stay;
        }
        if field.is_legal(mv) { mv } else { Move::Stay }
    }
}

/// How the ball would arrive at a paddle held at one position.
enum Approach {
    /// The paddle returns the ball `ticks` steps from now; `ball` and
    /// `bricks` are the state just after the rebound.
    Caught {
        ticks: u32,
        ball: Ball,
        bricks: BrickMap,
    },
    /// The ball passes the paddle at sub-pixel `x`.
    Missed { x: i32 },
    /// The ball clears the last brick before it comes back down.
    Clears,
    /// The ball did not come down within the simulation horizon.
    Unknown,
}

/// Simulates the ball in flight against a paddle fixed at `paddle`.
fn approach(mut ball: Ball, mut bricks: BrickMap, paddle: i32, speed: i32) -> Approach {
    for tick in 1..=MAX_SIM_TICKS {
        let report = step_ball(&mut ball, &mut bricks, Some(paddle), speed);
        if bricks.is_empty() {
            return Approach::Clears;
        }
        if report.paddle_hit {
            return Approach::Caught {
                ticks: tick,
                ball,
                bricks,
            };
        }
        if ball.at_paddle_row() {
            return Approach::Missed { x: ball.x };
        }
    }
    Approach::Unknown
}

/// Scores a ball just leaving the paddle by the bricks it breaks before it
/// comes back down. A flight that breaks nothing scores below zero by how
/// close it passes to a brick, so with few bricks left the player still
/// prefers near misses (which tend to set up a hit next time) over shots
/// into empty space.
fn outbound_value(mut ball: Ball, mut bricks: BrickMap, speed: i32) -> i32 {
    let mut value = 0;
    let mut closest = u32::MAX;
    for _ in 0..MAX_SIM_TICKS {
        let report = step_ball(&mut ball, &mut bricks, None, speed);
        value += report.broken_count() as i32 * BRICK_VALUE;
        if bricks.is_empty() {
            return value + CLEAR_BONUS;
        }
        if ball.at_paddle_row() {
            break;
        }
        if value == 0 {
            let (x, y) = ball.cell();
            closest = closest.min(bricks.nearest_distance(x, y).unwrap_or(0));
        }
    }
    if value > 0 {
        value
    } else {
        -(closest.min(MAX_MISS_DISTANCE) as i32) * MISS_DISTANCE_COST
    }
}

/// A paddle position that can reach the ball in time, and the return it
/// makes.
#[derive(Clone, Copy)]
struct Catch {
    /// Cells the paddle must travel.
    travel: u32,
    /// The ball just after the rebound.
    ball: Ball,
    /// The bricks at the rebound.
    bricks: BrickMap,
    /// [`outbound_value`] of the return.
    value: i32,
}

/// Picks the paddle position for returning the ball in flight, or `None`
/// if there is nothing useful to do (the level is about to clear, or the
/// flight runs past the simulation horizon). `shots` holds recent
/// brick-less returns, which are avoided.
fn plan_return(field: &Field, shots: &ShotMemory, rng: &mut Rng) -> Option<i32> {
    let paddle = field.paddle_x();
    let speed = field.speed();
    let mut catches = [None; CANDIDATES];
    let mut landing_x = None;
    for (slot, candidate) in catches.iter_mut().zip(0..) {
        match approach(field.ball(), field.bricks(), candidate, speed) {
            Approach::Caught {
                ticks,
                ball,
                bricks,
            } => {
                let travel = paddle.abs_diff(candidate);
                if travel <= ticks {
                    *slot = Some(Catch {
                        travel,
                        ball,
                        bricks,
                        value: outbound_value(ball, bricks, speed),
                    });
                }
            }
            Approach::Missed { x } => landing_x = Some(x),
            Approach::Clears => return None,
            Approach::Unknown => {}
        }
    }

    let any_hit = catches.iter().flatten().any(|c| c.value > 0);
    let mut best: Option<(i32, i32)> = None;
    for (catch, candidate) in catches.into_iter().zip(0..) {
        let Some(catch) = catch else { continue };
        let value = if any_hit {
            catch.value
        } else {
            no_hit_value(&catch, candidate, speed, shots)
        };
        let value = value - catch.travel as i32 * TRAVEL_COST + rng.below(TIE_BREAK_JITTER) as i32;
        if best.is_none_or(|(best_value, _)| value > best_value) {
            best = Some((value, candidate));
        }
    }
    match (best, landing_x) {
        (Some((_, candidate)), _) => Some(candidate),
        // Out of reach: make a dash for it anyway, as a person would.
        (None, Some(x)) => Some(nearest_cover(paddle, to_cell(x))),
        (None, None) => None,
    }
}

/// Scores a return that breaks nothing on its own flight: by the best hit it
/// sets up for the flight after (discounted), else by how near it passes a
/// brick, less a penalty if it repeats a recent brick-less shot. A shot that
/// sets up a hit is not penalised for repeating: it leads somewhere, so it
/// can't be part of an orbit.
fn no_hit_value(catch: &Catch, paddle: i32, speed: i32, shots: &ShotMemory) -> i32 {
    let later = second_flight_value(catch.ball, catch.bricks, speed, paddle);
    if later > 0 {
        return later / LOOKAHEAD_DISCOUNT;
    }
    if shots.contains(ShotMemory::of(catch.ball)) {
        catch.value - REPEAT_PENALTY
    } else {
        catch.value
    }
}

/// The best [`outbound_value`], less travel, of any return the paddle can
/// make when `ball` (just leaving a paddle at `paddle`) comes back down, or
/// `i32::MIN` if it cannot be caught.
fn second_flight_value(ball: Ball, bricks: BrickMap, speed: i32, paddle: i32) -> i32 {
    let mut best = i32::MIN;
    for candidate in 0..=PADDLE_MAX_X {
        let value = match approach(ball, bricks, candidate, speed) {
            Approach::Caught {
                ticks,
                ball,
                bricks,
            } => {
                let travel = paddle.abs_diff(candidate);
                if travel > ticks {
                    continue;
                }
                outbound_value(ball, bricks, speed) - travel as i32 * TRAVEL_COST
            }
            Approach::Clears => CLEAR_BONUS,
            Approach::Missed { .. } | Approach::Unknown => continue,
        };
        best = best.max(value);
    }
    best
}

/// The paddle position nearest `paddle` whose two cells cover column `col`.
fn nearest_cover(paddle: i32, col: i32) -> i32 {
    let left = col - 1;
    let target = if paddle <= left { left } else { col };
    target.clamp(0, PADDLE_MAX_X)
}

/// Picks where to carry the ball before the serve launches, given the
/// ticks left before launch.
fn plan_serve(field: &Field, ticks_left: u32, rng: &mut Rng) -> i32 {
    let paddle = field.paddle_x();
    let speed = field.speed();
    let mut best = (i32::MIN, paddle);
    for candidate in 0..=PADDLE_MAX_X {
        let travel = paddle.abs_diff(candidate);
        if travel > ticks_left {
            continue;
        }
        let value = outbound_value(field.served_ball(candidate), field.bricks(), speed)
            - travel as i32 * TRAVEL_COST
            + rng.below(TIE_BREAK_JITTER) as i32;
        if value > best.0 {
            best = (value, candidate);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bricks::rules::{BRICK_ROWS, MAX_TICKS, ONE, PADDLE_TOP, START_LIVES};
    use retro_engine::game::{Outcome, Status};

    /// Never blunders, never hesitates, always reacts at once.
    fn flawless() -> Player {
        Player {
            personality: Personality {
                reaction_max: 0,
                blunder_one_in: u32::MAX,
                hesitate_one_in: u32::MAX,
            },
            ..Player::default()
        }
    }

    fn falling_ball_field(x: i32, bricks: BrickMap, paddle: i32) -> Field {
        let mut f = Field::default();
        f.set_bricks(bricks);
        f.set_ball(Ball {
            x,
            y: 4 * ONE,
            vx: 0,
            vy: 100,
        });
        f.set_paddle(paddle);
        f
    }

    #[test]
    fn catches_a_falling_ball() {
        let mut rng = Rng::from_seed([1; 4]);
        for col in 0..5 {
            let mut f = falling_ball_field(col * ONE + 100, BrickMap::from_rows([1, 0, 0, 0]), 0);
            let mut p = flawless();
            let lives = f.lives();
            for _ in 0..12 {
                let mv = p.decide(&f, &mut rng);
                f.apply(mv, &mut rng);
            }
            assert_eq!(f.lives(), lives, "dropped a ball falling in column {col}");
            assert!(f.ball().vy < 0);
        }
    }

    #[test]
    fn aims_return_at_the_last_brick() {
        // Ball dropping straight down in column 2; one brick in the top-left
        // corner. Of the two paddle positions that catch it, the one hitting
        // with the right-hand cell sends the ball left towards the brick.
        let mut rng = Rng::from_seed([2; 4]);
        let f = falling_ball_field(2 * ONE + 128, BrickMap::from_rows([0, 0, 0, 0b00001]), 1);
        let target = plan_return(&f, &ShotMemory::default(), &mut rng).expect("ball is catchable");
        let Approach::Caught { ball, bricks, .. } =
            approach(f.ball(), f.bricks(), target, f.speed())
        else {
            panic!("plan must catch the ball");
        };
        assert!(
            outbound_value(ball, bricks, f.speed()) > 0,
            "target {target}"
        );
    }

    #[test]
    fn serve_plan_aims_at_bricks_when_possible() {
        let mut rng = Rng::from_seed([3; 4]);
        let mut f = Field::new(&mut rng);
        f.set_bricks(BrickMap::from_rows([0, 0, 0, 0b10000]));
        let target = plan_serve(&f, 14, &mut rng);
        let any_hits =
            (0..=PADDLE_MAX_X).any(|p| outbound_value(f.served_ball(p), f.bricks(), f.speed()) > 0);
        if any_hits {
            assert!(outbound_value(f.served_ball(target), f.bricks(), f.speed()) > 0);
        }
    }

    #[test]
    fn nearest_cover_reaches_every_column() {
        for paddle in 0..=PADDLE_MAX_X {
            for col in 0..5 {
                let p = nearest_cover(paddle, col);
                assert!((0..=PADDLE_MAX_X).contains(&p));
                assert!(p == col || p + 1 == col, "paddle {paddle} col {col} -> {p}");
            }
        }
    }

    #[test]
    fn simulation_is_bounded_for_ball_not_coming_down() {
        // A ball moving purely sideways never reaches the paddle row.
        let ball = Ball {
            x: ONE,
            y: PADDLE_TOP - ONE,
            vx: 50,
            vy: 0,
        };
        assert!(matches!(
            approach(ball, BrickMap::from_rows([1, 0, 0, 0]), 0, 100),
            Approach::Unknown
        ));
    }

    /// Statistics over many complete games.
    #[derive(Debug, Default)]
    struct Stats {
        won: u32,
        lost: u32,
        ended: u32,
        total_ticks: u64,
        max_ticks: u32,
        min_ticks: u32,
        balls_lost: u32,
        levels_cleared: u32,
    }

    /// Plays `games` seeded games, each with the player `make_player`
    /// builds.
    fn play_games(games: u32, make_player: impl Fn(&mut Rng) -> Player) -> Stats {
        let mut stats = Stats {
            min_ticks: u32::MAX,
            ..Stats::default()
        };
        for seed in 0..games {
            let mut rng = Rng::from_seed([seed, 0xB1C, 0x5EED, seed.wrapping_mul(31)]);
            let mut field = Field::new(&mut rng);
            let mut player = make_player(&mut rng);
            let mut ticks = 0;
            let outcome = loop {
                let mv = player.decide(&field, &mut rng);
                assert!(field.is_legal(mv), "seed {seed}: illegal {mv:?}");
                ticks += 1;
                assert!(ticks <= MAX_TICKS, "seed {seed} did not terminate");
                if let Status::Over(outcome) = field.apply(mv, &mut rng) {
                    break outcome;
                }
            };
            match outcome {
                Outcome::Won => stats.won += 1,
                Outcome::Lost => stats.lost += 1,
                Outcome::Ended => stats.ended += 1,
            }
            stats.balls_lost += u32::from(START_LIVES - field.lives());
            stats.levels_cleared += field.level() as u32 + u32::from(outcome == Outcome::Won);
            stats.total_ticks += u64::from(ticks);
            stats.max_ticks = stats.max_ticks.max(ticks);
            stats.min_ticks = stats.min_ticks.min(ticks);
        }
        stats
    }

    #[test]
    fn plays_well_and_every_game_terminates() {
        const GAMES: u32 = 400;
        let s = play_games(GAMES, Player::new);
        std::println!(
            "bricks AI over {GAMES} games: {s:?}, mean ticks {}",
            s.total_ticks / u64::from(GAMES)
        );
        assert_eq!(s.won + s.lost + s.ended, GAMES);
        // A convincing player wins a fair share but not every game.
        assert!(s.won >= GAMES / 5, "too few wins: {s:?}");
        assert!(s.lost >= GAMES / 10, "too few losses: {s:?}");
        assert!(s.ended <= GAMES / 100, "too many stalled games: {s:?}");
        assert!(s.max_ticks <= MAX_TICKS);
    }

    /// A player that never errs must still finish the board: the lookahead,
    /// the shot memory and the rules' dry-spell speed-up, not random
    /// mistakes, break endgame orbits around the last bricks.
    #[test]
    fn flawless_player_never_stalls_on_the_last_bricks() {
        const GAMES: u32 = 300;
        let s = play_games(GAMES, |_| flawless());
        std::println!(
            "flawless bricks AI over {GAMES} games: {s:?}, mean ticks {}",
            s.total_ticks / u64::from(GAMES)
        );
        assert_eq!(s.ended, 0, "stalled games: {s:?}");
        assert_eq!(s.won, GAMES, "{s:?}");
    }

    #[test]
    fn shot_memory_remembers_the_most_recent_shots() {
        let mut m = ShotMemory::default();
        for i in 0..=SHOT_MEMORY as i32 {
            m.remember((i, 1));
        }
        assert!(!m.contains((0, 1)), "oldest shot should be forgotten");
        assert!((1..=SHOT_MEMORY as i32).all(|i| m.contains((i, 1))));
        m.clear();
        assert!(!m.contains((1, 1)));
    }

    #[test]
    fn repeating_a_dead_end_shot_is_penalised() {
        // Search single-brick fields for a catch whose return breaks nothing
        // and sets up no hit for the flight after: exactly the shots that
        // can form an orbit. Remembering such a shot must cost it
        // REPEAT_PENALTY; nothing else about its value changes.
        let mut checked = 0;
        for (x_cell, y_cell) in (0..5).flat_map(|x| (0..BRICK_ROWS).map(move |y| (x, y))) {
            let mut rows = [0u8; BRICK_ROWS];
            rows[y_cell] = 1 << x_cell;
            let bricks = BrickMap::from_rows(rows);
            for x in (0..5 * ONE).step_by(37) {
                let f = falling_ball_field(x, bricks, 0);
                let speed = f.speed();
                for paddle in 0..=PADDLE_MAX_X {
                    let Approach::Caught { ball, bricks, .. } =
                        approach(f.ball(), f.bricks(), paddle, speed)
                    else {
                        continue;
                    };
                    let value = outbound_value(ball, bricks, speed);
                    if value > 0 || second_flight_value(ball, bricks, speed, paddle) > 0 {
                        continue;
                    }
                    let catch = Catch {
                        travel: 0,
                        ball,
                        bricks,
                        value,
                    };
                    let mut memory = ShotMemory::default();
                    let fresh = no_hit_value(&catch, paddle, speed, &memory);
                    memory.remember(ShotMemory::of(ball));
                    let repeated = no_hit_value(&catch, paddle, speed, &memory);
                    assert_eq!(repeated, fresh - REPEAT_PENALTY);
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no dead-end shot found to test");
    }

    #[test]
    fn a_shot_that_sets_up_a_hit_is_not_penalised_for_repeating() {
        let f = falling_ball_field(2 * ONE + 128, BrickMap::from_rows([0b00001, 0, 0, 0]), 1);
        let speed = f.speed();
        for paddle in 0..=PADDLE_MAX_X {
            let Approach::Caught { ball, bricks, .. } =
                approach(f.ball(), f.bricks(), paddle, speed)
            else {
                continue;
            };
            if second_flight_value(ball, bricks, speed, paddle) <= 0 {
                continue;
            }
            let catch = Catch {
                travel: 0,
                ball,
                bricks,
                value: outbound_value(ball, bricks, speed),
            };
            let mut memory = ShotMemory::default();
            let fresh = no_hit_value(&catch, paddle, speed, &memory);
            memory.remember(ShotMemory::of(ball));
            assert_eq!(no_hit_value(&catch, paddle, speed, &memory), fresh);
        }
    }
}
