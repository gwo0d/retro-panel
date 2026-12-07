//! Drawing the race onto the 5 × 8 portrait canvas.
//!
//! Layers, back to front: the road markings (dashed kerbs in the two edge
//! lanes, and the chequered finish line once it is in view), drawn dimly on
//! the white LED so they read as "road" rather than "object"; the oncoming
//! traffic in saturated colours; and the player's car, the only blue-white
//! element on screen. A crash replaces the player's car with a flashing
//! fireball. Every colour is a moderate design value: nothing on this
//! screen runs a channel at full scale except the brief crash flash.

use retro_engine::canvas::Canvas;
use retro_engine::color::Rgbw;

use crate::racer::rules::{FINISH_DISTANCE, LANES, PAINT_COUNT, PLAYER_ROW, ROWS, Race, RaceState};

/// The player's car: a cool blue lifted by the white LED, unlike any
/// traffic paint.
pub(crate) const PLAYER_COLOR: Rgbw = Rgbw::new(0, 150, 255, 45);

/// Traffic paints, indexed by [`Car::paint`](crate::racer::rules::Car).
/// Warm and saturated, with no blue so they never resemble the player.
pub(crate) const TRAFFIC_PAINTS: [Rgbw; PAINT_COUNT as usize] = [
    Rgbw::rgb(200, 0, 0),
    Rgbw::rgb(210, 80, 0),
    Rgbw::rgb(170, 140, 0),
    Rgbw::rgb(190, 0, 110),
    Rgbw::rgb(0, 170, 30),
];

/// Kerb dashes in the edge lanes: a faint warm-white glow.
pub(crate) const KERB_COLOR: Rgbw = Rgbw::white(14);
/// Length of one kerb dash and of the gap after it, in rows.
pub(crate) const KERB_DASH_ROWS: u16 = 2;
/// Light squares of the chequered finish line.
pub(crate) const FINISH_COLOR: Rgbw = Rgbw::white(70);

/// Crash fireball, bright phase: hot orange-white.
pub(crate) const CRASH_HOT: Rgbw = Rgbw::new(255, 150, 30, 110);
/// Crash fireball, dim phase: deep red.
pub(crate) const CRASH_EMBER: Rgbw = Rgbw::rgb(170, 20, 0);
/// Sparks thrown into the empty cells around a crash during the bright phase.
pub(crate) const CRASH_SPARK: Rgbw = Rgbw::rgb(90, 30, 0);
/// Length of one crash-flash phase.
pub(crate) const CRASH_FLASH_MS: u64 = 110;

/// Draws `race` onto `canvas` (already cleared). `now_ms` drives only the
/// crash flash.
pub(crate) fn draw(race: &Race, canvas: &mut Canvas<'_>, now_ms: u64) {
    draw_markings(race, canvas);
    draw_traffic(race, canvas);
    match race.state() {
        RaceState::Crashed { lane } => draw_crash(race, canvas, lane, now_ms),
        RaceState::Racing | RaceState::Finished | RaceState::Abandoned => {
            canvas.set(i32::from(race.lane()), PLAYER_ROW as i32, PLAYER_COLOR);
        }
    }
}

/// The course distance of screen row `row`: the player row is at the race
/// distance and each row above it is one further along. Markings are tied
/// to this so they scroll with the traffic.
fn course_position(race: &Race, row: usize) -> u16 {
    race.distance().saturating_add((PLAYER_ROW - row) as u16)
}

fn draw_markings(race: &Race, canvas: &mut Canvas<'_>) {
    for row in 0..ROWS {
        let position = course_position(race, row);
        if position == FINISH_DISTANCE {
            for lane in 0..LANES {
                if (lane + row) % 2 == 0 {
                    canvas.set(lane as i32, row as i32, FINISH_COLOR);
                }
            }
        } else if (position / KERB_DASH_ROWS).is_multiple_of(2) {
            canvas.set(0, row as i32, KERB_COLOR);
            canvas.set(LANES as i32 - 1, row as i32, KERB_COLOR);
        }
    }
}

fn draw_traffic(race: &Race, canvas: &mut Canvas<'_>) {
    for row in 0..ROWS {
        for lane in 0..LANES {
            if let Some(car) = race.car_at(lane, row) {
                let paint = TRAFFIC_PAINTS
                    .get(car.paint as usize)
                    .copied()
                    .unwrap_or(TRAFFIC_PAINTS[0]);
                canvas.set(lane as i32, row as i32, paint);
            }
        }
    }
}

fn draw_crash(race: &Race, canvas: &mut Canvas<'_>, lane: u8, now_ms: u64) {
    let hot = (now_ms / CRASH_FLASH_MS).is_multiple_of(2);
    let (x, y) = (i32::from(lane), PLAYER_ROW as i32);
    if hot {
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1)] {
            let (sx, sy) = (x + dx, y + dy);
            let occupied = usize::try_from(sx)
                .ok()
                .zip(usize::try_from(sy).ok())
                .is_some_and(|(l, r)| race.car_at(l, r).is_some());
            if !occupied {
                canvas.set(sx, sy, CRASH_SPARK);
            }
        }
    }
    canvas.set(x, y, if hot { CRASH_HOT } else { CRASH_EMBER });
}
