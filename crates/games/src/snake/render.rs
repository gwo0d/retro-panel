//! Drawing a Snake board onto the panel.
//!
//! Design colours only: the output stage applies gamma, global brightness
//! and the current limit. Most pixels stay well below full scale; only the
//! head and the food peak run bright.

use retro_engine::canvas::Canvas;
use retro_engine::color::Rgbw;
use retro_engine::game::Outcome;

use crate::snake::grid::Cell;
use crate::snake::rules::Board;

/// The head: a bright yellow-green with a touch of white to make it pop.
const HEAD: Rgbw = Rgbw::new(70, 230, 20, 40);
/// The body segment right behind the head.
const BODY_NEAR: Rgbw = Rgbw::rgb(0, 150, 30);
/// The tail end: a dim teal, so the direction of travel reads at a glance.
const BODY_FAR: Rgbw = Rgbw::rgb(0, 30, 40);
/// The food at the peak of its pulse: a warm red.
const FOOD: Rgbw = Rgbw::new(230, 20, 10, 12);
/// Food brightness at the trough of its pulse, out of 255.
const FOOD_PULSE_MIN: u32 = 90;
/// Length of one food pulse, trough to trough, in milliseconds.
const FOOD_PULSE_PERIOD_MS: u32 = 1_000;
/// White added to the head on the tick the snake eats.
const EAT_FLASH_HEAD: Rgbw = Rgbw::white(140);
/// White added to every body segment on the tick the snake eats.
const EAT_FLASH_BODY: Rgbw = Rgbw::white(25);
/// The head after a crash.
const CRASHED_HEAD: Rgbw = Rgbw::rgb(255, 0, 0);
/// Hue step between neighbouring segments in the victory rainbow.
const VICTORY_HUE_STEP: usize = 6;
/// Milliseconds per hue step as the victory rainbow scrolls.
const VICTORY_MS_PER_HUE: u32 = 8;
/// Brightness of the victory rainbow, out of 255: the whole field is lit,
/// so keep it moderate.
const VICTORY_LEVEL: u8 = 150;

/// Draws `board` as it stands after a game that ended with `outcome` (or
/// is still running if `None`). `now_ms` drives cosmetic animation only.
pub(crate) fn draw(board: &Board, outcome: Option<Outcome>, canvas: &mut Canvas<'_>, now_ms: u64) {
    // Wrapping to 32 bits only matters for animation phase, once every 49
    // days, and keeps the arithmetic native on the Cortex-M0+.
    let now = now_ms as u32;

    if let Some(food) = board.food() {
        plot(canvas, food, FOOD.scale(pulse(now)));
    }

    let just_ate = board.foods_eaten() > 0 && board.ticks_since_food() == 0;
    let span = board.len().saturating_sub(1).max(1);
    for (i, cell) in board.body().enumerate() {
        let colour = match outcome {
            Some(Outcome::Won) => victory(i, now),
            _ if i == 0 => match outcome {
                Some(Outcome::Lost) => CRASHED_HEAD,
                _ if just_ate => HEAD.saturating_add(EAT_FLASH_HEAD),
                _ => HEAD,
            },
            _ => {
                let fade = BODY_NEAR.lerp(BODY_FAR, (i * 255 / span) as u8);
                if just_ate {
                    fade.saturating_add(EAT_FLASH_BODY)
                } else {
                    fade
                }
            }
        };
        plot(canvas, cell, colour);
    }
}

fn plot(canvas: &mut Canvas<'_>, cell: Cell, colour: Rgbw) {
    canvas.set(cell.x() as i32, cell.y() as i32, colour);
}

/// Food brightness: a triangle wave between `FOOD_PULSE_MIN` and 255.
fn pulse(now: u32) -> u8 {
    let half = FOOD_PULSE_PERIOD_MS / 2;
    let phase = now % FOOD_PULSE_PERIOD_MS;
    let rising = if phase < half {
        phase
    } else {
        FOOD_PULSE_PERIOD_MS - phase
    };
    (FOOD_PULSE_MIN + (255 - FOOD_PULSE_MIN) * rising / half) as u8
}

/// A rainbow that scrolls along the body from head to tail.
fn victory(segment: usize, now: u32) -> Rgbw {
    let hue = (segment * VICTORY_HUE_STEP) as u32 + now / VICTORY_MS_PER_HUE;
    Rgbw::hue(hue as u8).scale(VICTORY_LEVEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_spans_its_range() {
        assert_eq!(pulse(0), FOOD_PULSE_MIN as u8);
        assert_eq!(pulse(FOOD_PULSE_PERIOD_MS / 2), 255);
        let values: std::vec::Vec<u8> = (0..FOOD_PULSE_PERIOD_MS).map(pulse).collect();
        assert!(values.iter().all(|&v| u32::from(v) >= FOOD_PULSE_MIN));
        assert_eq!(pulse(u32::MAX), pulse(u32::MAX % FOOD_PULSE_PERIOD_MS));
    }
}
