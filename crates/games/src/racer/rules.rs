//! The racer's rules: the road, the player's car, traffic, scrolling and
//! the end conditions.
//!
//! The road is a 5-lane × 8-row grid in portrait orientation. Row 0 is the
//! horizon (where traffic appears) and row [`PLAYER_ROW`] is where the
//! player's car drives. Oncoming cars never move sideways; the whole road
//! scrolls down one row every [`Race::scroll_period`] ticks, which makes
//! the player's car appear to drive forwards. The scroll period shortens and
//! the traffic thickens as the race goes on (see [`STAGES`]).
//!
//! One [`Race::step`] is one controller input: the player steers one lane
//! left, one lane right or holds the lane while the road scrolls, if it is
//! due. Steering and scrolling happen together, and the race is lost if the
//! player's cell holds a car once both are done. So the player can slip
//! into a lane in the same tick that the car in that lane scrolls away.
//! Without this, a staircase of cars in consecutive rows (say lanes 0 and 1,
//! then lanes 2 and 3) would wall off the road even at the slowest speed.

use retro_engine::canvas::Orientation;
use retro_engine::rng::Rng;

/// The canvas orientation the road is laid out on.
pub(crate) const ORIENTATION: Orientation = Orientation::Portrait;
/// Number of lanes (the canvas width).
pub(crate) const LANES: usize = ORIENTATION.width();
/// Number of visible road rows (the canvas height).
pub(crate) const ROWS: usize = ORIENTATION.height();
/// The row the player's car drives in.
pub(crate) const PLAYER_ROW: usize = ROWS - 1;
/// The lane the player's car starts in.
pub(crate) const START_LANE: u8 = (LANES / 2) as u8;
/// Number of distinct paint jobs oncoming cars are drawn with.
pub(crate) const PAINT_COUNT: u8 = 5;

/// One difficulty stage of the race.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stage {
    /// The stage lasts until the race distance (rows scrolled) reaches this.
    pub(crate) until_distance: u16,
    /// Ticks per one-row scroll; smaller is faster.
    pub(crate) scroll_period: u8,
    /// Percent chance that a freshly spawned row contains any traffic.
    pub(crate) traffic_percent: u8,
    /// The most cars a spawned row may hold. Always below [`LANES`] so a
    /// single row is never a wall, but nothing stops two consecutive rows
    /// from forming one at speed: solvability is *not* guaranteed.
    pub(crate) max_cars: u8,
}

/// The race's difficulty schedule, easiest first. Reaching the last stage's
/// `until_distance` wins the race.
///
/// The player steers at most one lane per tick, so at a scroll period of
/// `p` ticks it can cross at most `p` lanes while one row of traffic goes
/// by. The last stages leave it two lanes per row against dense traffic,
/// where an 8-row view is no longer always enough to see a way through.
pub(crate) const STAGES: [Stage; 6] = [
    Stage {
        until_distance: 60,
        scroll_period: 6,
        traffic_percent: 35,
        max_cars: 2,
    },
    Stage {
        until_distance: 140,
        scroll_period: 5,
        traffic_percent: 40,
        max_cars: 2,
    },
    Stage {
        until_distance: 240,
        scroll_period: 4,
        traffic_percent: 45,
        max_cars: 2,
    },
    Stage {
        until_distance: 360,
        scroll_period: 3,
        traffic_percent: 50,
        max_cars: 3,
    },
    Stage {
        until_distance: 470,
        scroll_period: 3,
        traffic_percent: 55,
        max_cars: 3,
    },
    Stage {
        until_distance: 560,
        scroll_period: 2,
        traffic_percent: 55,
        max_cars: 3,
    },
];

/// The distance (in rows) that wins the race.
pub(crate) const FINISH_DISTANCE: u16 = STAGES[STAGES.len() - 1].until_distance;

/// The longest scroll period in [`STAGES`]. Together with
/// [`FINISH_DISTANCE`] it bounds the length of a race in ticks.
pub(crate) const MAX_SCROLL_PERIOD: u8 = {
    let mut max = 0;
    let mut i = 0;
    while i < STAGES.len() {
        if STAGES[i].scroll_period > max {
            max = STAGES[i].scroll_period;
        }
        i += 1;
    }
    max
};

/// The most ticks a race can last: every row of the course scrolled at the
/// slowest speed. A race that has not ended by then is stopped as
/// [`RaceState::Abandoned`]; with the schedule above that cannot happen,
/// but the cap keeps termination independent of the schedule's details.
pub(crate) const MAX_RACE_TICKS: u32 = FINISH_DISTANCE as u32 * MAX_SCROLL_PERIOD as u32 + 1;

const _: () = {
    assert!(LANES <= u8::BITS as usize, "lane masks are u8");
    let mut i = 0;
    while i < STAGES.len() {
        assert!(STAGES[i].scroll_period >= 1);
        assert!(STAGES[i].max_cars >= 1 && (STAGES[i].max_cars as usize) < LANES);
        assert!(STAGES[i].traffic_percent <= 100);
        assert!(i == 0 || STAGES[i].until_distance > STAGES[i - 1].until_distance);
        i += 1;
    }
};

/// An oncoming car occupying one cell of the road.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Car {
    /// Which paint job it has, in `0..PAINT_COUNT`.
    pub(crate) paint: u8,
}

/// One row of the road, indexed by lane.
pub(crate) type Row = [Option<Car>; LANES];

/// A player input for one tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Steer {
    /// Move one lane towards lane 0.
    Left,
    /// Hold the current lane.
    Straight,
    /// Move one lane towards the last lane.
    Right,
}

impl Steer {
    /// Every input, in a fixed order.
    pub(crate) const ALL: [Self; 3] = [Self::Left, Self::Straight, Self::Right];

    /// The lane change this input makes.
    pub(crate) const fn delta(self) -> i8 {
        match self {
            Self::Left => -1,
            Self::Straight => 0,
            Self::Right => 1,
        }
    }

    /// The lane reached by applying this input in `lane`, or `None` if
    /// that would leave the road.
    pub(crate) fn apply(self, lane: u8) -> Option<u8> {
        let target = lane.checked_add_signed(self.delta())?;
        ((target as usize) < LANES).then_some(target)
    }
}

/// Where the race stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RaceState {
    /// Still driving.
    Racing,
    /// The player hit a car in `lane` on the player row.
    Crashed {
        /// The lane of the collision.
        lane: u8,
    },
    /// The player reached [`FINISH_DISTANCE`].
    Finished,
    /// The race hit [`MAX_RACE_TICKS`] without finishing.
    Abandoned,
}

/// The input was rejected because it would steer off the road. The race is
/// unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct OffRoad;

/// The complete state of one race.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Race {
    /// `road[0]` is the horizon, `road[PLAYER_ROW]` the player's row.
    road: [Row; ROWS],
    lane: u8,
    distance: u16,
    /// Ticks left until the next scroll, in `1..=scroll_period`.
    scroll_countdown: u8,
    ticks: u32,
    state: RaceState,
}

impl Default for Race {
    fn default() -> Self {
        Self::new()
    }
}

impl Race {
    /// A race on an empty road, waiting at the start line.
    pub(crate) const fn new() -> Self {
        Self {
            road: [[None; LANES]; ROWS],
            lane: START_LANE,
            distance: 0,
            scroll_countdown: STAGES[0].scroll_period,
            ticks: 0,
            state: RaceState::Racing,
        }
    }

    /// The player's current lane, in `0..LANES`.
    pub(crate) const fn lane(&self) -> u8 {
        self.lane
    }

    /// Rows scrolled so far.
    pub(crate) const fn distance(&self) -> u16 {
        self.distance
    }

    /// Ticks played so far.
    #[cfg(test)]
    pub(crate) const fn ticks(&self) -> u32 {
        self.ticks
    }

    /// Where the race stands.
    pub(crate) const fn state(&self) -> RaceState {
        self.state
    }

    /// The car at `(lane, row)`, if any; `None` off the road too.
    pub(crate) fn car_at(&self, lane: usize, row: usize) -> Option<Car> {
        self.road
            .get(row)
            .and_then(|r| r.get(lane))
            .copied()
            .flatten()
    }

    /// The occupied lanes of visible row `row` as a bit mask (bit `n` is
    /// lane `n`). Rows off the screen read as empty.
    pub(crate) fn row_mask(&self, row: usize) -> u8 {
        self.road.get(row).map_or(0, |r| {
            r.iter()
                .enumerate()
                .filter(|(_, cell)| cell.is_some())
                .fold(0, |mask, (lane, _)| mask | 1 << lane)
        })
    }

    /// The difficulty stage in force at the current distance.
    pub(crate) fn stage(&self) -> &'static Stage {
        STAGES
            .iter()
            .find(|s| self.distance < s.until_distance)
            .unwrap_or(&STAGES[STAGES.len() - 1])
    }

    /// Ticks per one-row scroll at the current stage.
    pub(crate) fn scroll_period(&self) -> u8 {
        self.stage().scroll_period
    }

    /// Ticks left until the road next scrolls (1 means "this coming tick").
    pub(crate) const fn ticks_until_scroll(&self) -> u8 {
        self.scroll_countdown
    }

    /// Rows still to drive before the finish line reaches the player.
    #[cfg(test)]
    pub(crate) const fn rows_to_finish(&self) -> u16 {
        FINISH_DISTANCE.saturating_sub(self.distance)
    }

    /// Returns `true` if `steer` keeps the car on the road.
    #[cfg(test)]
    pub(crate) fn is_legal(&self, steer: Steer) -> bool {
        steer.apply(self.lane).is_some()
    }

    /// Plays one tick: steers, scrolls the road if it is due, then checks
    /// the player's cell for a car. `rng` draws the traffic for the new
    /// horizon row. Once the race is over this does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`OffRoad`] without changing anything if `steer` would leave
    /// the road.
    pub(crate) fn step(&mut self, steer: Steer, rng: &mut Rng) -> Result<RaceState, OffRoad> {
        if self.state != RaceState::Racing {
            return Ok(self.state);
        }
        self.lane = steer.apply(self.lane).ok_or(OffRoad)?;
        self.ticks = self.ticks.saturating_add(1);
        self.scroll_countdown = self.scroll_countdown.saturating_sub(1);
        if self.scroll_countdown == 0 {
            self.scroll(rng);
        }

        if self.car_at(self.lane as usize, PLAYER_ROW).is_some() {
            self.state = RaceState::Crashed { lane: self.lane };
        } else if self.distance >= FINISH_DISTANCE {
            self.state = RaceState::Finished;
        } else if self.ticks >= MAX_RACE_TICKS {
            self.state = RaceState::Abandoned;
        }
        Ok(self.state)
    }

    /// Moves every row down one, dropping the player row and spawning a new
    /// horizon row.
    fn scroll(&mut self, rng: &mut Rng) {
        self.road.copy_within(0..PLAYER_ROW, 1);
        self.distance = self.distance.saturating_add(1);
        // The new horizon row lies `PLAYER_ROW` rows ahead of the player.
        let horizon_distance = self.distance.saturating_add(PLAYER_ROW as u16);
        self.road[0] = if horizon_distance < FINISH_DISTANCE {
            spawn_row(*self.stage(), rng)
        } else {
            // Past the finish line the road is clear.
            [None; LANES]
        };
        self.scroll_countdown = self.scroll_period();
    }

    /// A race with a hand-made road, for tests.
    #[cfg(test)]
    pub(crate) fn from_parts(road: [Row; ROWS], lane: u8, scroll_countdown: u8) -> Self {
        Self {
            road,
            lane,
            scroll_countdown,
            ..Self::new()
        }
    }

    /// Overrides the distance, for tests.
    #[cfg(test)]
    pub(crate) fn set_distance(&mut self, distance: u16) {
        self.distance = distance;
    }
}

/// Draws a new horizon row for `stage`.
///
/// Traffic is placed without looking at the player, so the spawner never
/// aims at the car; it only caps each row below a full wall.
fn spawn_row(stage: Stage, rng: &mut Rng) -> Row {
    let mut row = [None; LANES];
    if !rng.chance(u32::from(stage.traffic_percent), 100) {
        return row;
    }
    let max_cars = stage.max_cars.clamp(1, LANES as u8 - 1);
    let cars = 1 + rng.below(u32::from(max_cars)) as usize;
    let mut lanes: [usize; LANES] = core::array::from_fn(|i| i);
    rng.shuffle(&mut lanes);
    for &lane in lanes.iter().take(cars) {
        if let Some(cell) = row.get_mut(lane) {
            *cell = Some(Car {
                paint: rng.below(u32::from(PAINT_COUNT)) as u8,
            });
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: Option<Car> = Some(Car { paint: 0 });
    const EMPTY: Row = [None; LANES];

    fn rng() -> Rng {
        Rng::from_seed([11, 22, 33, 44])
    }

    fn road_with(cars: &[(usize, usize)]) -> [Row; ROWS] {
        let mut road = [EMPTY; ROWS];
        for &(lane, row) in cars {
            road[row][lane] = CAR;
        }
        road
    }

    #[test]
    fn new_race_is_clear_and_centred() {
        let race = Race::default();
        assert_eq!(race.lane(), START_LANE);
        assert_eq!(race.state(), RaceState::Racing);
        assert!((0..ROWS).all(|r| race.row_mask(r) == 0));
        assert_eq!(race.ticks_until_scroll(), STAGES[0].scroll_period);
    }

    #[test]
    fn steering_off_either_edge_is_rejected_without_change() {
        let mut r = rng();
        let mut race = Race::from_parts(road_with(&[]), 0, 3);
        let before = race.clone();
        assert!(!race.is_legal(Steer::Left));
        assert_eq!(race.step(Steer::Left, &mut r), Err(OffRoad));
        assert_eq!(race, before);

        let mut race = Race::from_parts(road_with(&[]), LANES as u8 - 1, 3);
        let before = race.clone();
        assert!(!race.is_legal(Steer::Right));
        assert_eq!(race.step(Steer::Right, &mut r), Err(OffRoad));
        assert_eq!(race, before);
    }

    #[test]
    fn every_lane_allows_the_expected_moves() {
        for lane in 0..LANES as u8 {
            let race = Race::from_parts(road_with(&[]), lane, 3);
            assert_eq!(race.is_legal(Steer::Left), lane > 0);
            assert!(race.is_legal(Steer::Straight));
            assert_eq!(race.is_legal(Steer::Right), (lane as usize) < LANES - 1);
        }
    }

    #[test]
    fn steering_into_a_car_crashes() {
        let mut race = Race::from_parts(road_with(&[(3, PLAYER_ROW)]), 2, 3);
        let state = race.step(Steer::Right, &mut rng());
        assert_eq!(state, Ok(RaceState::Crashed { lane: 3 }));
        assert_eq!(race.lane(), 3);
    }

    #[test]
    fn driving_beside_a_car_is_safe() {
        for lane in [0usize, 4] {
            let neighbour = if lane == 0 { 1 } else { 3 };
            let mut race = Race::from_parts(road_with(&[(neighbour, PLAYER_ROW)]), lane as u8, 3);
            assert_eq!(
                race.step(Steer::Straight, &mut rng()),
                Ok(RaceState::Racing)
            );
        }
    }

    #[test]
    fn a_car_scrolling_onto_the_player_crashes() {
        let mut race = Race::from_parts(road_with(&[(2, PLAYER_ROW - 1)]), 2, 1);
        assert_eq!(
            race.step(Steer::Straight, &mut rng()),
            Ok(RaceState::Crashed { lane: 2 })
        );
    }

    #[test]
    fn dodging_on_the_scroll_tick_escapes() {
        let mut race = Race::from_parts(road_with(&[(2, PLAYER_ROW - 1)]), 2, 1);
        assert_eq!(race.step(Steer::Left, &mut rng()), Ok(RaceState::Racing));
        assert!(race.car_at(2, PLAYER_ROW).is_some());
        assert_eq!(race.distance(), 1);
    }

    #[test]
    fn slipping_into_a_lane_as_its_car_scrolls_away_is_safe() {
        let mut race = Race::from_parts(road_with(&[(1, PLAYER_ROW), (2, PLAYER_ROW - 1)]), 2, 1);
        assert_eq!(race.step(Steer::Left, &mut rng()), Ok(RaceState::Racing));
        assert_eq!(race.lane(), 1);
    }

    #[test]
    fn steering_into_a_car_that_is_not_leaving_crashes() {
        // The car in lane 1 is followed by another in the row above.
        let road = road_with(&[(1, PLAYER_ROW), (1, PLAYER_ROW - 1)]);
        let mut race = Race::from_parts(road, 2, 1);
        assert_eq!(
            race.step(Steer::Left, &mut rng()),
            Ok(RaceState::Crashed { lane: 1 })
        );
    }

    #[test]
    fn scrolling_follows_the_countdown() {
        let mut r = rng();
        let mut race = Race::from_parts(road_with(&[(0, 0)]), 2, 3);
        race.step(Steer::Straight, &mut r).unwrap();
        race.step(Steer::Straight, &mut r).unwrap();
        assert_eq!(race.distance(), 0);
        assert!(race.car_at(0, 0).is_some());
        race.step(Steer::Straight, &mut r).unwrap();
        assert_eq!(race.distance(), 1);
        assert!(race.car_at(0, 1).is_some());
        assert_eq!(race.ticks_until_scroll(), race.scroll_period());
    }

    #[test]
    fn cars_leave_through_the_bottom() {
        let mut race = Race::from_parts(road_with(&[(0, PLAYER_ROW)]), 2, 1);
        race.step(Steer::Straight, &mut rng()).unwrap();
        assert!(race.car_at(0, PLAYER_ROW).is_none());
    }

    #[test]
    fn out_of_range_queries_are_empty() {
        let race = Race::from_parts(road_with(&[(4, 7)]), 2, 1);
        assert_eq!(race.car_at(LANES, 7), None);
        assert_eq!(race.car_at(0, ROWS), None);
        assert_eq!(race.row_mask(ROWS), 0);
        assert_eq!(race.row_mask(7), 0b1_0000);
    }

    #[test]
    fn spawned_rows_are_never_walls() {
        let mut r = rng();
        for stage in &STAGES {
            for _ in 0..2_000 {
                let row = spawn_row(*stage, &mut r);
                let cars = row.iter().filter(|c| c.is_some()).count();
                assert!(cars <= stage.max_cars as usize && cars < LANES);
                assert!(row.iter().flatten().all(|c| c.paint < PAINT_COUNT));
            }
        }
    }

    #[test]
    fn stages_follow_the_distance() {
        let mut race = Race::new();
        assert_eq!(race.stage(), &STAGES[0]);
        race.set_distance(STAGES[0].until_distance);
        assert_eq!(race.stage(), &STAGES[1]);
        race.set_distance(FINISH_DISTANCE + 10);
        assert_eq!(race.stage(), &STAGES[STAGES.len() - 1]);
    }

    #[test]
    fn reaching_the_finish_wins_and_the_road_beyond_is_clear() {
        let mut r = rng();
        let mut race = Race::from_parts(road_with(&[]), 2, 1);
        race.set_distance(FINISH_DISTANCE - PLAYER_ROW as u16 - 1);
        for _ in 0..PLAYER_ROW {
            race.step(Steer::Straight, &mut r).unwrap();
            assert_eq!(race.row_mask(0), 0, "no traffic past the finish");
            while race.ticks_until_scroll() > 1 {
                race.step(Steer::Straight, &mut r).unwrap();
            }
        }
        assert_eq!(race.state(), RaceState::Racing);
        assert_eq!(race.step(Steer::Straight, &mut r), Ok(RaceState::Finished));
        assert_eq!(race.rows_to_finish(), 0);
    }

    #[test]
    fn a_finished_race_ignores_input() {
        let mut race = Race::from_parts(road_with(&[(2, PLAYER_ROW - 1)]), 2, 1);
        race.step(Steer::Straight, &mut rng()).unwrap();
        let crashed = race.clone();
        assert_eq!(race.step(Steer::Left, &mut rng()), Ok(crashed.state()));
        assert_eq!(race, crashed);
    }

    #[test]
    fn the_tick_cap_bounds_a_race() {
        // Driving straight on a fixed seed may crash; the cap must still
        // hold for whatever the race does.
        let mut r = rng();
        let mut race = Race::new();
        let mut ticks = 0;
        while race.state() == RaceState::Racing {
            race.step(Steer::Straight, &mut r).unwrap();
            ticks += 1;
            assert!(ticks <= MAX_RACE_TICKS);
        }
    }
}
