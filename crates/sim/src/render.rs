//! Drawing frames in a terminal with ANSI 24-bit colour.
//!
//! Each pixel is two terminal cells wide (terminal cells are roughly twice
//! as tall as they are wide, so this keeps pixels square), painted with a
//! true-colour background. Every line ends with an attribute reset, so an
//! interrupted program never leaves the terminal in a coloured state.

use std::fmt::Write as _;

use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::output::Layout;
use retro_engine::{PANEL_HEIGHT, PANEL_WIDTH, PIXEL_COUNT};

/// Moves the cursor to the top-left corner.
pub(crate) const CURSOR_HOME: &str = "\x1b[H";
/// Clears the whole screen.
pub(crate) const CLEAR_SCREEN: &str = "\x1b[2J";
/// Clears from the cursor to the end of the line.
pub(crate) const CLEAR_LINE: &str = "\x1b[K";
/// Resets all colours and attributes.
pub(crate) const RESET: &str = "\x1b[0m";
/// What one pixel is drawn with (on top of its background colour).
const PIXEL_GLYPH: &str = "  ";
/// The colour of the frame drawn around the panel.
const BORDER_COLOR: [u8; 3] = [60, 60, 60];
/// Display gamma of a typical sRGB monitor, used to encode the linear LED
/// duty cycles of the output preview so they look on screen roughly as the
/// LEDs look in the room. Host-only, so floating point is fine here.
const MONITOR_GAMMA: f64 = 2.2;

/// An on-screen colour.
pub(crate) type Rgb = [u8; 3];

/// Maps a design colour to the screen: the white LED is shown by adding its
/// value to all three colour channels, saturating.
pub(crate) const fn design_to_screen(px: Rgbw) -> Rgb {
    [
        px.r.saturating_add(px.w),
        px.g.saturating_add(px.w),
        px.b.saturating_add(px.w),
    ]
}

/// Maps a post-pipeline LED value (a linear PWM duty) to the screen: the
/// white LED is added as in [`design_to_screen`], then each channel is
/// encoded for the monitor's gamma.
pub(crate) fn led_to_screen(px: Rgbw) -> Rgb {
    design_to_screen(px).map(encode_linear)
}

/// Encodes a linear intensity for a [`MONITOR_GAMMA`] display.
fn encode_linear(value: u8) -> u8 {
    let linear = f64::from(value) / f64::from(u8::MAX);
    (linear.powf(MONITOR_GAMMA.recip()) * f64::from(u8::MAX)).round() as u8
}

/// Rebuilds a logical frame from pipeline output in chain order, so the
/// preview is drawn on the same grid as the logical frame.
pub(crate) fn unchain(chain: &[Rgbw; PIXEL_COUNT], layout: Layout) -> Frame {
    let mut frame = Frame::new();
    for y in 0..PANEL_HEIGHT {
        for x in 0..PANEL_WIDTH {
            if let Some(&px) = chain.get(layout.chain_index(x, y)) {
                frame.set(x, y, px);
            }
        }
    }
    frame
}

fn push_background(out: &mut String, [r, g, b]: Rgb) {
    // Writing to a String cannot fail.
    let _ = write!(out, "\x1b[48;2;{r};{g};{b}m");
}

fn push_border_row(out: &mut String) {
    push_background(out, BORDER_COLOR);
    for _ in 0..PANEL_WIDTH + 2 {
        out.push_str(PIXEL_GLYPH);
    }
    out.push_str(RESET);
    out.push_str(CLEAR_LINE);
    out.push('\n');
}

/// Appends the panel image to `out`: one line per panel row, framed by a
/// grey border, with `to_screen` mapping each pixel to a screen colour.
pub(crate) fn push_frame(out: &mut String, frame: &Frame, to_screen: impl Fn(Rgbw) -> Rgb) {
    push_border_row(out);
    for row in frame.rows() {
        push_background(out, BORDER_COLOR);
        out.push_str(PIXEL_GLYPH);
        for &px in row {
            push_background(out, to_screen(px));
            out.push_str(PIXEL_GLYPH);
        }
        push_background(out, BORDER_COLOR);
        out.push_str(PIXEL_GLYPH);
        out.push_str(RESET);
        out.push_str(CLEAR_LINE);
        out.push('\n');
    }
    push_border_row(out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_engine::output::Corner;

    #[test]
    fn white_channel_is_added_with_saturation() {
        assert_eq!(design_to_screen(Rgbw::new(10, 20, 30, 5)), [15, 25, 35]);
        assert_eq!(design_to_screen(Rgbw::new(250, 0, 0, 10)), [255, 10, 10]);
        assert_eq!(design_to_screen(Rgbw::BLACK), [0, 0, 0]);
    }

    #[test]
    fn led_encoding_keeps_endpoints_and_brightens_midtones() {
        assert_eq!(led_to_screen(Rgbw::BLACK), [0, 0, 0]);
        assert_eq!(led_to_screen(Rgbw::white(255)), [255, 255, 255]);
        let mid = led_to_screen(Rgbw::rgb(64, 0, 0));
        assert!(mid[0] > 64, "{mid:?}");
    }

    #[test]
    fn unchain_inverts_the_layout() {
        let layout = Layout {
            first_pixel: Corner::BottomRight,
            serpentine: true,
        };
        let mut chain = [Rgbw::BLACK; PIXEL_COUNT];
        for (i, px) in chain.iter_mut().enumerate() {
            *px = Rgbw::white(i as u8);
        }
        let frame = unchain(&chain, layout);
        for y in 0..PANEL_HEIGHT {
            for x in 0..PANEL_WIDTH {
                let expected = Rgbw::white(layout.chain_index(x, y) as u8);
                assert_eq!(frame.get(x, y), Some(expected));
            }
        }
    }

    #[test]
    fn frame_has_one_line_per_row_plus_border_and_resets_each_line() {
        let mut frame = Frame::new();
        frame.set(0, 0, Rgbw::rgb(1, 2, 3));
        let mut out = String::new();
        push_frame(&mut out, &frame, design_to_screen);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), PANEL_HEIGHT + 2);
        assert!(lines.iter().all(|l| l.contains(RESET)));
        assert!(lines[1].contains("\x1b[48;2;1;2;3m"));
    }
}
