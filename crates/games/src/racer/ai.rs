//! The racer's AI player.
//!
//! Every tick the player looks at the road exactly as it is on screen (the
//! visible traffic, its own lane and the scroll rhythm) and searches the
//! space-time grid of `(lane, tick)` states up to the point where traffic it
//! cannot see yet would reach the player row. It never sees the generator
//! that spawns traffic.
//!
//! The search is a backwards dynamic programme over that grid. Each state is
//! scored lexicographically by a [`Plan`]: first how many ticks the best
//! continuation survives, then a *comfort* total that rewards lanes with
//! open neighbours (escape options), central lanes and the player's
//! favourite lane, and charges a little for every lane change so the car
//! drives smoothly instead of jittering. The player re-plans from scratch
//! every tick, so it reacts to new traffic as it appears.
//!
//! Because it can only see eight rows, a dense pattern arriving at high
//! speed can still box it in: races end in a natural mix of wins and
//! crashes.

use retro_engine::rng::Rng;

use crate::racer::rules::{LANES, MAX_SCROLL_PERIOD, PLAYER_ROW, Race, START_LANE, Steer};

/// The most rows ahead of the player a player can take into account: every
/// visible row above the player row.
pub(crate) const MAX_LOOKAHEAD_ROWS: u8 = PLAYER_ROW as u8;

/// The fewest rows ahead a player personality pays attention to.
pub(crate) const MIN_LOOKAHEAD_ROWS: u8 = 5;

/// Upper bound on the planning horizon in ticks: the next scroll is at most
/// one period away and each further visible row takes one more period.
pub(crate) const MAX_HORIZON_TICKS: usize =
    MAX_SCROLL_PERIOD as usize * (MAX_LOOKAHEAD_ROWS as usize + 1);

/// Comfort per open lane (including its own) in the 3-lane neighbourhood of
/// a state: more open neighbours means more ways out of trouble.
const OPEN_NEIGHBOUR_WEIGHT: i32 = 3;
/// Comfort per lane of distance from the road edge, so the player drifts
/// back towards the middle when nothing else matters.
const CENTRE_WEIGHT: i32 = 1;
/// Comfort for being in the player's favourite lane.
const FAVOURITE_LANE_BONUS: i32 = 1;
/// Range (inclusive) of a personality's cost per lane change.
const STEER_COST_RANGE: (u8, u8) = (1, 3);
/// Range (inclusive) of a personality's indifference: root moves whose
/// comfort is within this of the best are treated as equally good and one
/// is picked at random.
const SLACK_RANGE: (u8, u8) = (0, 2);
/// Bit mask with one bit set per lane.
const ALL_LANES: u8 = (1 << LANES) - 1;

/// A planned continuation's score. Orders by survival first, then comfort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Plan {
    /// Ticks the continuation stays clear of traffic.
    pub(crate) survives: u16,
    /// Accumulated comfort along the continuation.
    pub(crate) comfort: i32,
}

/// One player's personality and planner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Player {
    /// Rows ahead of the player the player plans through.
    lookahead_rows: u8,
    /// The lane the player likes to cruise in.
    favourite_lane: u8,
    /// Comfort charged per lane change.
    steer_cost: i32,
    /// Comfort difference under which two root moves count as a tie.
    slack: i32,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            lookahead_rows: MAX_LOOKAHEAD_ROWS,
            favourite_lane: START_LANE,
            steer_cost: i32::from(STEER_COST_RANGE.0),
            slack: 0,
        }
    }
}

impl Player {
    /// Draws a random personality, so every race is driven a little
    /// differently.
    pub(crate) fn new(rng: &mut Rng) -> Self {
        Self {
            lookahead_rows: rng.range_inclusive(MIN_LOOKAHEAD_ROWS, MAX_LOOKAHEAD_ROWS),
            // Any lane but the edges.
            favourite_lane: rng.range_inclusive(1, LANES as u8 - 2),
            steer_cost: i32::from(rng.range_inclusive(STEER_COST_RANGE.0, STEER_COST_RANGE.1)),
            slack: i32::from(rng.range_inclusive(SLACK_RANGE.0, SLACK_RANGE.1)),
        }
    }

    /// Chooses this tick's input from what is visible in `race`. `rng` is
    /// used only to break ties between equally good moves. The result is
    /// always legal.
    pub(crate) fn decide(&self, race: &Race, rng: &mut Rng) -> Steer {
        let field = SafeField::observe(race, self.lookahead_rows);
        let next = self.plan_values(&field);

        let lane = race.lane();
        let plans = Steer::ALL.map(|steer| self.successor(&field, &next, 0, lane, steer));
        let Some(best) = plans.iter().flatten().max().copied() else {
            return Steer::Straight;
        };
        // Every legal move whose plan survives as long as the best and is
        // within this player's slack of its comfort is an acceptable choice.
        let mut ties = [Steer::Straight; Steer::ALL.len()];
        let mut tie_count = 0;
        for (steer, plan) in Steer::ALL.into_iter().zip(plans) {
            if let Some(plan) = plan
                && plan.survives == best.survives
                && best.comfort - plan.comfort <= self.slack
                && let Some(slot) = ties.get_mut(tie_count)
            {
                *slot = steer;
                tie_count += 1;
            }
        }
        rng.pick(&ties[..tie_count])
            .copied()
            .unwrap_or(Steer::Straight)
    }

    /// The plan for taking `steer` from `lane` after tick `tick`, given the
    /// best plans `next` for each lane after tick `tick + 1`. `None` if the
    /// move would leave the road; a move into traffic survives `tick` ticks.
    fn successor(
        &self,
        field: &SafeField,
        next: &[Plan; LANES],
        tick: usize,
        lane: u8,
        steer: Steer,
    ) -> Option<Plan> {
        let target = steer.apply(lane)?;
        let plan = match next.get(target as usize) {
            Some(after) if field.is_safe(tick + 1, target) => Plan {
                survives: after.survives,
                comfort: after.comfort - self.move_cost(steer),
            },
            _ => Plan {
                survives: tick as u16,
                comfort: 0,
            },
        };
        Some(plan)
    }

    /// The best [`Plan`] for each lane at tick 1, computed backwards from
    /// the horizon. Entries for lanes unsafe at tick 1 are meaningless.
    fn plan_values(&self, field: &SafeField) -> [Plan; LANES] {
        let horizon = field.horizon;
        let mut values: [Plan; LANES] = core::array::from_fn(|lane| Plan {
            survives: horizon as u16,
            comfort: self.comfort(field, horizon, lane as u8),
        });
        for tick in (1..horizon).rev() {
            let mut earlier = [Plan::default(); LANES];
            for (lane, slot) in earlier.iter_mut().enumerate() {
                let lane = lane as u8;
                if !field.is_safe(tick, lane) {
                    continue;
                }
                let mut best = Steer::ALL
                    .into_iter()
                    .filter_map(|steer| self.successor(field, &values, tick, lane, steer))
                    .max()
                    .unwrap_or_default();
                best.comfort += self.comfort(field, tick, lane);
                *slot = best;
            }
            values = earlier;
        }
        values
    }

    /// How pleasant it is to be in `lane` at `tick`.
    fn comfort(&self, field: &SafeField, tick: usize, lane: u8) -> i32 {
        let neighbourhood = (0b111u16 << lane >> 1) as u8 & ALL_LANES;
        let open = (field.mask(tick) & neighbourhood).count_ones() as i32;
        let edge_distance = lane.min(LANES as u8 - 1 - lane);
        let favourite = if lane == self.favourite_lane {
            FAVOURITE_LANE_BONUS
        } else {
            0
        };
        open * OPEN_NEIGHBOUR_WEIGHT + i32::from(edge_distance) * CENTRE_WEIGHT + favourite
    }

    const fn move_cost(&self, steer: Steer) -> i32 {
        match steer {
            Steer::Straight => 0,
            Steer::Left | Steer::Right => self.steer_cost,
        }
    }
}

// A favourite lane is drawn from `1..=LANES - 2`, so it needs a lane on each
// side.
const _: () = assert!(LANES >= 3, "the favourite lane needs a lane on each side");

/// Which lanes of the player row are safe at each future tick, as far as
/// the visible road shows.
#[derive(Clone, Debug)]
struct SafeField {
    /// `safe[k]`: lanes the car may occupy after tick `k` (bit per lane).
    safe: [u8; MAX_HORIZON_TICKS + 1],
    /// The last tick whose safety is known, at least 1.
    horizon: usize,
}

impl SafeField {
    /// Projects the visible traffic forward. The rules check for a crash
    /// once per tick, after steering and any scroll, so a lane is safe after
    /// tick `k` if the player row is clear there once tick `k`'s scroll (if
    /// any) has happened.
    ///
    /// The player assumes the current scroll speed holds; when the race
    /// speeds up it simply re-plans on the next tick.
    fn observe(race: &Race, lookahead_rows: u8) -> Self {
        let lookahead = lookahead_rows.clamp(1, MAX_LOOKAHEAD_ROWS);
        let period = race.scroll_period().max(1);
        let mut countdown = race.ticks_until_scroll().clamp(1, period);
        let mut scrolls: u8 = 0;
        let player_row_after = |scrolls: u8| race.row_mask(PLAYER_ROW - scrolls as usize);

        let mut safe = [0; MAX_HORIZON_TICKS + 1];
        safe[0] = ALL_LANES;
        let mut horizon = 0;
        for (tick, slot) in safe.iter_mut().enumerate().skip(1) {
            countdown -= 1;
            if countdown == 0 {
                if scrolls == lookahead {
                    // The next row to arrive is one the player isn't
                    // watching: the plan stops here.
                    break;
                }
                scrolls += 1;
                countdown = period;
            }
            *slot = ALL_LANES & !player_row_after(scrolls);
            horizon = tick;
        }
        Self {
            safe,
            horizon: horizon.max(1),
        }
    }

    fn mask(&self, tick: usize) -> u8 {
        self.safe.get(tick).copied().unwrap_or(0)
    }

    fn is_safe(&self, tick: usize, lane: u8) -> bool {
        self.mask(tick) & (1 << lane) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::racer::rules::{Car, ROWS, RaceState, Row};

    const CAR: Option<Car> = Some(Car { paint: 1 });

    fn road_with(cars: &[(usize, usize)]) -> [Row; ROWS] {
        let mut road = [[None; LANES]; ROWS];
        for &(lane, row) in cars {
            road[row][lane] = CAR;
        }
        road
    }

    fn rng() -> Rng {
        Rng::from_seed([5, 6, 7, 8])
    }

    #[test]
    fn decisions_are_always_legal() {
        let mut r = rng();
        for lane in 0..LANES as u8 {
            for countdown in 1..=MAX_SCROLL_PERIOD {
                let race =
                    Race::from_parts(road_with(&[(lane as usize, 6), (0, 3)]), lane, countdown);
                for _ in 0..20 {
                    let player = Player::new(&mut r);
                    assert!(race.is_legal(player.decide(&race, &mut r)));
                }
            }
        }
    }

    #[test]
    fn dodges_a_car_about_to_arrive() {
        let mut r = rng();
        let race = Race::from_parts(road_with(&[(2, PLAYER_ROW - 1)]), 2, 1);
        for _ in 0..50 {
            let steer = Player::new(&mut r).decide(&race, &mut r);
            assert_ne!(steer, Steer::Straight);
        }
    }

    #[test]
    fn never_steers_into_an_adjacent_car() {
        let mut r = rng();
        let race = Race::from_parts(road_with(&[(1, PLAYER_ROW), (3, PLAYER_ROW)]), 2, 3);
        for _ in 0..50 {
            assert_eq!(Player::new(&mut r).decide(&race, &mut r), Steer::Straight);
        }
    }

    #[test]
    fn heads_for_the_only_gap_in_a_wall() {
        // Lanes 1..=4 blocked two rows up; the only gap is lane 0, two
        // lanes away, with plenty of time to get there.
        let wall = [(1, 5), (2, 5), (3, 5), (4, 5)];
        let mut r = rng();
        let mut race = Race::from_parts(road_with(&wall), 2, 5);
        let player = Player::default();
        while race.distance() < 3 {
            let steer = player.decide(&race, &mut r);
            assert_eq!(race.step(steer, &mut r), Ok(RaceState::Racing));
        }
    }

    #[test]
    fn safe_field_respects_the_lookahead() {
        let race = Race::from_parts(road_with(&[]), 2, 2);
        let field = SafeField::observe(&race, 3);
        // Scrolls happen at ticks 2, 2+p, 2+2p; the 4th (at 2+3p) is unseen.
        let period = race.scroll_period() as usize;
        assert_eq!(field.horizon, 2 + 3 * period - 1);
        assert!(field.horizon <= MAX_HORIZON_TICKS);
        let full = SafeField::observe(&race, MAX_LOOKAHEAD_ROWS);
        assert!(full.horizon <= MAX_HORIZON_TICKS);
    }

    #[test]
    fn safe_field_follows_the_scrolls() {
        let race = Race::from_parts(road_with(&[(0, PLAYER_ROW), (4, PLAYER_ROW - 1)]), 2, 2);
        let field = SafeField::observe(&race, MAX_LOOKAHEAD_ROWS);
        // Tick 1: no scroll yet.
        assert!(!field.is_safe(1, 0));
        assert!(field.is_safe(1, 4));
        // Tick 2 scrolls: lane 0's car leaves and lane 4's arrives.
        assert!(field.is_safe(2, 0));
        assert!(!field.is_safe(2, 4));
        assert!(field.is_safe(2, 2));
    }

    #[test]
    fn plans_prefer_survival_over_comfort() {
        let long = Plan {
            survives: 10,
            comfort: -100,
        };
        let short = Plan {
            survives: 9,
            comfort: 1_000,
        };
        assert!(long > short);
    }

    #[test]
    fn personalities_stay_in_range() {
        let mut r = rng();
        for _ in 0..500 {
            let d = Player::new(&mut r);
            assert!((MIN_LOOKAHEAD_ROWS..=MAX_LOOKAHEAD_ROWS).contains(&d.lookahead_rows));
            assert!((1..LANES as u8 - 1).contains(&d.favourite_lane));
            assert!((1..=3).contains(&d.steer_cost));
            assert!((0..=2).contains(&d.slack));
        }
    }
}
