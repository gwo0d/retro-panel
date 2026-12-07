//! Drawing the Bricks field onto the portrait canvas.
//!
//! Colours are design values at moderate brightness; the output pipeline
//! applies gamma, global brightness and the current limit. `now_ms` drives
//! purely cosmetic animation (the serve pulse and the lives blink).

use retro_engine::canvas::Canvas;
use retro_engine::color::Rgbw;

use super::rules::{
    BRICK_ROWS, FLASH_TICKS, Field, HEIGHT, LEVEL_CLEAR_TICKS, PADDLE_ROW, PADDLE_WIDTH, Phase,
    WIDTH,
};

/// Brick colour for each row, top to bottom.
const ROW_COLOURS: [Rgbw; BRICK_ROWS] = [
    Rgbw::rgb(190, 10, 40), // red
    Rgbw::rgb(190, 80, 0),  // orange
    Rgbw::rgb(150, 150, 0), // yellow
    Rgbw::rgb(20, 160, 50), // green
];
/// The paddle: azure with a little white so it reads as solid.
const PADDLE: Rgbw = Rgbw::new(0, 90, 200, 24);
/// The ball in flight: the white LED alone.
const BALL: Rgbw = Rgbw::white(190);
/// The ball resting on the paddle pulses between these.
const BALL_RESTING_DIM: Rgbw = Rgbw::white(60);
/// Peak of the white flash on a destroyed brick.
const FLASH: Rgbw = Rgbw::new(40, 40, 40, 200);
/// Remaining-lives markers shown during the serve.
const LIFE: Rgbw = Rgbw::rgb(200, 0, 110);
/// The sweep that rises up the field between levels.
const SWEEP: Rgbw = Rgbw::new(0, 40, 60, 120);

/// Row on which the remaining lives are shown during a serve.
const LIVES_ROW: i32 = 5;
/// The lives blink with a period of `2 << LIVES_BLINK_SHIFT` ms.
const LIVES_BLINK_SHIFT: u32 = 8;
/// The resting ball pulses with a period of `256 << SERVE_PULSE_SHIFT` ms.
const SERVE_PULSE_SHIFT: u32 = 2;

/// Draws `field` onto an already cleared portrait canvas.
pub(crate) fn draw(field: &Field, canvas: &mut Canvas<'_>, now_ms: u64) {
    draw_bricks(field, canvas);
    draw_flashes(field, canvas);

    let paddle = field.paddle_x();
    for dx in 0..PADDLE_WIDTH {
        canvas.set(paddle + dx, PADDLE_ROW, PADDLE);
    }

    match field.phase() {
        Phase::Serving { .. } => {
            draw_lives(field, canvas, now_ms);
            draw_ball(field, canvas, resting_ball_colour(now_ms));
        }
        Phase::Playing | Phase::Over(_) => draw_ball(field, canvas, BALL),
        Phase::LevelClear { ticks_left } => {
            // A band rising from the paddle row to the ceiling as the count
            // runs down from LEVEL_CLEAR_TICKS to 1: the first frame lights
            // row HEIGHT - 1 and the last lights row 0.
            let row = (i32::from(ticks_left) - 1) * HEIGHT / i32::from(LEVEL_CLEAR_TICKS);
            for x in 0..WIDTH {
                canvas.set(x, row, SWEEP);
            }
        }
    }
}

fn draw_bricks(field: &Field, canvas: &mut Canvas<'_>) {
    let bricks = field.bricks();
    for (y, colour) in (0..).zip(ROW_COLOURS) {
        for x in 0..WIDTH {
            if bricks.contains(x, y) {
                canvas.set(x, y, colour);
            }
        }
    }
}

/// Destroyed bricks fade from a white flash to black.
fn draw_flashes(field: &Field, canvas: &mut Canvas<'_>) {
    for flash in field.flashes().iter().filter(|f| f.ticks_left > 0) {
        let level = u32::from(flash.ticks_left.min(FLASH_TICKS)) * 255 / u32::from(FLASH_TICKS);
        let colour = Rgbw::BLACK.lerp(FLASH, level as u8);
        canvas.set(i32::from(flash.cell.x), i32::from(flash.cell.y), colour);
    }
}

fn draw_ball(field: &Field, canvas: &mut Canvas<'_>, colour: Rgbw) {
    let (x, y) = field.ball().cell();
    canvas.set(x, y, colour);
}

/// Lives as a centred row of dots, blinking.
fn draw_lives(field: &Field, canvas: &mut Canvas<'_>, now_ms: u64) {
    if (now_ms >> LIVES_BLINK_SHIFT) & 1 == 1 {
        return;
    }
    let lives = i32::from(field.lives()).min(WIDTH);
    let start = (WIDTH - lives) / 2;
    for x in start..start + lives {
        canvas.set(x, LIVES_ROW, LIFE);
    }
}

/// A triangle-wave pulse for the ball waiting to be served.
fn resting_ball_colour(now_ms: u64) -> Rgbw {
    let phase = (now_ms >> SERVE_PULSE_SHIFT) as u8;
    let tri = if phase < 128 {
        phase * 2
    } else {
        (255 - phase) * 2
    };
    BALL_RESTING_DIM.lerp(BALL, tri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bricks::rules::{Ball, BrickMap, Move, ONE, ORIENTATION};
    use retro_engine::canvas::Frame;
    use retro_engine::rng::Rng;

    /// The level-clear sweep lights a full on-screen row on every frame,
    /// starting at the paddle row and finishing at the ceiling.
    #[test]
    fn level_clear_sweep_is_on_screen_every_frame() {
        let mut rng = Rng::from_seed([8; 4]);
        let mut field = Field::default();
        field.set_bricks(BrickMap::from_rows([0, 0, 0b00100, 0]));
        field.set_ball(Ball {
            x: 2 * ONE + 128,
            y: 3 * ONE + 20,
            vx: 0,
            vy: -100,
        });
        field.apply(Move::Stay, &mut rng);
        let mut rows = std::vec::Vec::new();
        while let Phase::LevelClear { .. } = field.phase() {
            let mut frame = Frame::new();
            draw(&field, &mut Canvas::new(&mut frame, ORIENTATION), 0);
            let canvas = Canvas::new(&mut frame, ORIENTATION);
            let swept: std::vec::Vec<i32> = (0..HEIGHT)
                .filter(|&y| (0..WIDTH).all(|x| canvas.get(x, y) == Some(SWEEP)))
                .collect();
            assert_eq!(swept.len(), 1, "frame {}: rows {swept:?}", rows.len());
            rows.push(swept[0]);
            field.apply(Move::Stay, &mut rng);
        }
        assert_eq!(rows.len(), usize::from(LEVEL_CLEAR_TICKS));
        assert_eq!(rows.first(), Some(&PADDLE_ROW));
        assert_eq!(rows.last(), Some(&0));
        assert!(rows.windows(2).all(|w| w[1] <= w[0]), "{rows:?}");
    }
}
