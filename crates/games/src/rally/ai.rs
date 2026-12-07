//! The Rally player: an AI that watches the court and works one paddle's
//! controller.
//!
//! It plays the way a person does. While the ball comes towards it, it
//! "reads" the ball's path: it predicts where the ball will cross its
//! contact line (unfolding the wall bounces, see
//! [`Ball::crossing_y`]) and moves there one pixel per tick. Its
//! imperfections are what make points happen:
//!
//! * **Reaction delay.** It only takes its first read after the ball has
//!   travelled some distance towards it.
//! * **Misjudgement.** Every read is off by a random error that grows with
//!   the ball's speed, its steepness (more wall bounces) and its distance.
//!   Reads are refreshed as the ball approaches, so the estimate improves,
//!   but the player *commits* to a position once the ball is close and
//!   stops correcting.
//! * **Hesitation.** Now and then it simply doesn't move on a tick.
//! * **Ambition.** Sometimes it tries to take the ball on a paddle edge for
//!   a steep return, choosing the edge whose return lands farther from the
//!   opponent's paddle. That is riskier: it leaves no margin for error.
//!
//! Each player has its own [`Personality`] drawn per match, so matches differ.
//! The player sees only the court (ball, paddles, score); it never looks at
//! the random generator's future output.

use retro_engine::fixed::{self, HALF, ONE, to_cell};
use retro_engine::rng::Rng;

use crate::rally::rules::{
    Ball, COURT_HEIGHT, Court, MAX_SPEED, PADDLE_MAX_TOP, PaddleMove, Phase, Side, returned_ball,
};

/// Horizontal distance (Q8) between the two contact lines.
const CONTACT_SPAN: i32 = Side::Right.contact_x() - Side::Left.contact_x();
/// Vertical centre of the court (Q8).
const COURT_MID_Y: i32 = COURT_HEIGHT * ONE / 2;
/// Denominator for the per-mille chances in [`Personality`].
const PER_MILLE: u32 = 1_000;

// Ranges (inclusive) that [`Personality::random`] draws each trait from,
// tuned for good matches. Distances are Q8; chances are per mille.

/// Range of [`Personality::reaction`].
const REACTION_RANGE: (i32, i32) = (64, 319);
/// Range of [`Personality::reread`].
const REREAD_RANGE: (i32, i32) = (192, 319);
/// Range of [`Personality::commit`].
const COMMIT_RANGE: (i32, i32) = (256, 479);
/// Range of [`Personality::error_base`].
const ERROR_BASE_RANGE: (i32, i32) = (160, 279);
/// Range of [`Personality::error_per_speed`].
const ERROR_PER_SPEED_RANGE: (i32, i32) = (800, 1_199);
/// Range of [`Personality::error_per_steepness`].
const ERROR_PER_STEEPNESS_RANGE: (i32, i32) = (200, 399);
/// Range of [`Personality::ambition`].
const AMBITION_RANGE: (u32, u32) = (0, 399);
/// Range of [`Personality::hesitation`].
const HESITATION_RANGE: (u32, u32) = (20, 99);
/// Range of [`Personality::recentre`].
const RECENTRE_RANGE: (u32, u32) = (200, 599);

/// One player's style. All distances are Q8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Personality {
    /// How far the ball travels towards the player before its first read.
    pub(crate) reaction: i32,
    /// How far the ball travels between successive reads.
    pub(crate) reread: i32,
    /// Once the ball is this close, the player stops re-reading.
    pub(crate) commit: i32,
    /// Misjudgement (Q8) that is present even for a slow, flat ball.
    pub(crate) error_base: i32,
    /// Extra misjudgement per unit of horizontal speed (Q8 multiplier).
    pub(crate) error_per_speed: i32,
    /// Extra misjudgement per unit of vertical speed (Q8 multiplier).
    pub(crate) error_per_steepness: i32,
    /// Chance per mille, per incoming ball, of going for an edge hit.
    pub(crate) ambition: u32,
    /// Chance per mille, per tick, of not moving although it wants to.
    pub(crate) hesitation: u32,
    /// Chance per mille, per tick, of drifting back to the middle while
    /// the ball is going away.
    pub(crate) recentre: u32,
}

impl Default for Personality {
    /// A middle-of-the-road player.
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Personality {
    /// A middle-of-the-road player: see [`Default`].
    const DEFAULT: Self = Self {
        reaction: 160,
        reread: 256,
        commit: 360,
        error_base: 220,
        error_per_speed: 1_000,
        error_per_steepness: 300,
        ambition: 250,
        hesitation: 60,
        recentre: 400,
    };

    /// A random personality, each trait drawn uniformly from its tuned range
    /// (`REACTION_RANGE` and friends).
    pub(crate) fn random(rng: &mut Rng) -> Self {
        Self {
            reaction: rng.range_inclusive(REACTION_RANGE.0, REACTION_RANGE.1),
            reread: rng.range_inclusive(REREAD_RANGE.0, REREAD_RANGE.1),
            commit: rng.range_inclusive(COMMIT_RANGE.0, COMMIT_RANGE.1),
            error_base: rng.range_inclusive(ERROR_BASE_RANGE.0, ERROR_BASE_RANGE.1),
            error_per_speed: rng.range_inclusive(ERROR_PER_SPEED_RANGE.0, ERROR_PER_SPEED_RANGE.1),
            error_per_steepness: rng
                .range_inclusive(ERROR_PER_STEEPNESS_RANGE.0, ERROR_PER_STEEPNESS_RANGE.1),
            ambition: rng.range_inclusive(AMBITION_RANGE.0, AMBITION_RANGE.1),
            hesitation: rng.range_inclusive(HESITATION_RANGE.0, HESITATION_RANGE.1),
            recentre: rng.range_inclusive(RECENTRE_RANGE.0, RECENTRE_RANGE.1),
        }
    }

    /// Returns `true` if every trait lies within its tuned range.
    const fn is_in_tuned_ranges(&self) -> bool {
        const fn within(v: i32, (lo, hi): (i32, i32)) -> bool {
            lo <= v && v <= hi
        }
        const fn within_u(v: u32, (lo, hi): (u32, u32)) -> bool {
            lo <= v && v <= hi
        }
        within(self.reaction, REACTION_RANGE)
            && within(self.reread, REREAD_RANGE)
            && within(self.commit, COMMIT_RANGE)
            && within(self.error_base, ERROR_BASE_RANGE)
            && within(self.error_per_speed, ERROR_PER_SPEED_RANGE)
            && within(self.error_per_steepness, ERROR_PER_STEEPNESS_RANGE)
            && within_u(self.ambition, AMBITION_RANGE)
            && within_u(self.hesitation, HESITATION_RANGE)
            && within_u(self.recentre, RECENTRE_RANGE)
    }
}

const _: () = assert!(
    Personality::DEFAULT.is_in_tuned_ranges(),
    "the default personality must be one `Personality::random` can draw"
);

/// Where on the paddle the player wants the ball.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Aim {
    /// As close to the middle as possible: safe, flattish return.
    Centre,
    /// On the upper cell: the ball goes back upwards, steep near the edge.
    Upper,
    /// On the lower cell: the ball goes back downwards.
    Lower,
}

/// The player's read of the incoming ball.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Read {
    /// Ball x when the ball started coming towards the player.
    approach_from: i32,
    /// Ball x at the last read, if there has been one.
    last_read_at: Option<i32>,
    aim: Aim,
}

/// An AI player for one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Player {
    side: Side,
    personality: Personality,
    /// The paddle top row the player is heading for.
    target_top: i32,
    /// Set while the ball is coming towards the player.
    read: Option<Read>,
}

impl Player {
    /// A player for `side` with the given style.
    pub(crate) const fn new(side: Side, personality: Personality) -> Self {
        Self {
            side,
            personality,
            target_top: crate::rally::rules::PADDLE_HOME_TOP,
            read: None,
        }
    }

    /// The paddle top row the player is currently heading for.
    #[cfg(test)]
    pub(crate) const fn target_top(&self) -> i32 {
        self.target_top
    }

    /// Looks at the court and chooses this tick's input. The result is
    /// always legal for the current paddle position.
    pub(crate) fn decide(&mut self, court: &Court, rng: &mut Rng) -> PaddleMove {
        let ball = court.ball();
        let incoming = court.phase() == Phase::Playing && ball.distance_to(self.side).is_some();
        if incoming {
            self.track(court, rng);
        } else {
            self.read = None;
            if rng.chance(self.personality.recentre, PER_MILLE) {
                // Wait level with the ball, but never pinned to a wall.
                self.target_top = to_cell(ball.y() - ONE).clamp(1, PADDLE_MAX_TOP - 1);
            }
        }

        let top = court.paddle(self.side).top();
        let wanted = match self.target_top.cmp(&top) {
            core::cmp::Ordering::Less => PaddleMove::Up,
            core::cmp::Ordering::Greater => PaddleMove::Down,
            core::cmp::Ordering::Equal => PaddleMove::Stay,
        };
        if wanted == PaddleMove::Stay
            || !court.is_legal(self.side, wanted)
            || rng.chance(self.personality.hesitation, PER_MILLE)
        {
            PaddleMove::Stay
        } else {
            wanted
        }
    }

    /// Updates the read of an incoming ball, re-reading when due.
    fn track(&mut self, court: &Court, rng: &mut Rng) {
        let ball = court.ball();
        let Some(distance) = ball.distance_to(self.side) else {
            return;
        };
        let p = self.personality;
        let read = *self.read.get_or_insert(Read {
            approach_from: ball.x(),
            last_read_at: None,
            aim: Aim::Centre,
        });
        let due = match read.last_read_at {
            None => (ball.x() - read.approach_from).abs() >= p.reaction,
            Some(at) => (ball.x() - at).abs() >= p.reread && distance >= p.commit,
        };
        if !due {
            return;
        }
        let Some(true_y) = ball.crossing_y(self.side) else {
            return;
        };
        let aim = match read.last_read_at {
            None => self.choose_aim(court, true_y, rng),
            Some(_) => read.aim,
        };
        let guess = true_y + self.misjudgement(ball, distance, rng);
        self.target_top = target_top_for(guess, aim);
        self.read = Some(Read {
            last_read_at: Some(ball.x()),
            aim,
            ..read
        });
    }

    /// A random error (Q8) for reading `ball` from `distance` away.
    fn misjudgement(&self, ball: Ball, distance: i32, rng: &mut Rng) -> i32 {
        let p = self.personality;
        let at_full_range = p.error_base
            + ((ball.speed() * p.error_per_speed + ball.vy().abs() * p.error_per_steepness)
                >> fixed::SHIFT);
        // The error shrinks as the ball gets closer, to half at the line.
        let amplitude = at_full_range * (distance + CONTACT_SPAN) / (2 * CONTACT_SPAN);
        let half = amplitude / 2;
        if half <= 0 {
            return 0;
        }
        // Sum of two uniform draws: a triangular distribution, so small
        // errors are common and big ones rare, as with a human eye.
        rng.range(-half, half + 1) + rng.range(-half, half + 1)
    }

    /// Decides how to take the incoming ball. Ambition is reined in when the
    /// ball is fast: there is less time to line an edge up.
    fn choose_aim(&self, court: &Court, crossing_y: i32, rng: &mut Rng) -> Aim {
        let ball = court.ball();
        let ambition = self.personality.ambition * (2 * MAX_SPEED - ball.speed()) as u32
            / (2 * MAX_SPEED) as u32;
        if !rng.chance(ambition, PER_MILLE) {
            return Aim::Centre;
        }
        // Send it where the opponent isn't: compare where each edge's
        // return would arrive with where the opponent's paddle is now.
        let opponent = court.paddle(self.side.opponent()).centre_y();
        let miss_by = |aim: Aim| {
            let top = target_top_for(crossing_y, aim);
            let paddle_centre = top * ONE + ONE;
            let back = returned_ball(
                self.side,
                crossing_y,
                crossing_y - paddle_centre,
                0,
                ball.speed(),
            );
            back.crossing_y(self.side.opponent())
                .map_or(0, |y| (y - opponent).abs())
        };
        let (up, down) = (miss_by(Aim::Upper), miss_by(Aim::Lower));
        // On a tie, lean away from the half the ball is already in.
        if up > down || (up == down && crossing_y >= COURT_MID_Y) {
            Aim::Upper
        } else {
            Aim::Lower
        }
    }
}

/// The paddle top row that puts a ball arriving at `y` (Q8) on the part of
/// the paddle `aim` asks for, clamped onto the court. The clamp never loses
/// the ball: the result always covers `y`'s row.
fn target_top_for(y: i32, aim: Aim) -> i32 {
    let row = to_cell(y);
    let top = match aim {
        // Nearest top whose centre (top * ONE + ONE) is closest to y.
        Aim::Centre => to_cell(y - ONE + HALF),
        Aim::Upper => row,
        Aim::Lower => row - 1,
    };
    top.clamp(0, PADDLE_MAX_TOP)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rally::rules::{BALL_Y_MAX, BALL_Y_MIN, Paddle, SERVE_SPEED};
    use retro_engine::fixed::cell_centre;

    #[test]
    fn random_personalities_stay_in_and_span_the_tuned_ranges() {
        assert!(Personality::default().is_in_tuned_ranges());
        let mut rng = Rng::from_seed([4, 4, 4, 4]);
        let (mut lowest, mut highest) = (i32::MAX, i32::MIN);
        for _ in 0..5_000 {
            let p = Personality::random(&mut rng);
            assert!(p.is_in_tuned_ranges(), "{p:?}");
            lowest = lowest.min(p.reread);
            highest = highest.max(p.reread);
        }
        assert_eq!((lowest, highest), REREAD_RANGE);
    }

    #[test]
    fn target_always_covers_the_row() {
        for y in BALL_Y_MIN..=BALL_Y_MAX {
            for aim in [Aim::Centre, Aim::Upper, Aim::Lower] {
                let top = target_top_for(y, aim);
                assert!((0..=PADDLE_MAX_TOP).contains(&top));
                assert!(Paddle::at(top).covers_y(y), "y={y} aim={aim:?}");
            }
        }
    }

    #[test]
    fn edge_aims_pick_the_requested_cell() {
        let y = cell_centre(2);
        assert_eq!(target_top_for(y, Aim::Upper), 2);
        assert_eq!(target_top_for(y, Aim::Lower), 1);
    }

    #[test]
    fn a_perfect_reader_tracks_the_exact_crossing() {
        let perfect = Personality {
            reaction: 0,
            error_base: 0,
            error_per_speed: 0,
            error_per_steepness: 0,
            ambition: 0,
            hesitation: 0,
            ..Personality::default()
        };
        let mut rng = Rng::from_seed([3, 3, 3, 3]);
        let ball = Ball::new(1024, 300, -SERVE_SPEED, 70);
        let court = Court::in_play(ball, [0, 1]);
        let mut player = Player::new(Side::Left, perfect);
        assert_eq!(player.decide(&court, &mut rng), PaddleMove::Down);
        let y = ball.crossing_y(Side::Left).unwrap();
        assert!(Paddle::at(player.target_top()).covers_y(y));
    }

    #[test]
    fn decisions_are_always_legal() {
        let mut rng = Rng::from_seed([9, 9, 9, 9]);
        for top in 0..=PADDLE_MAX_TOP {
            for y in [BALL_Y_MIN, 600, BALL_Y_MAX] {
                for vx in [-100, 100] {
                    let court = Court::in_play(Ball::new(1024, y, vx, 50), [top, top]);
                    for side in Side::BOTH {
                        let mut p = Player::new(side, Personality::random(&mut rng));
                        for _ in 0..20 {
                            let mv = p.decide(&court, &mut rng);
                            assert!(court.is_legal(side, mv));
                        }
                    }
                }
            }
        }
    }
}
