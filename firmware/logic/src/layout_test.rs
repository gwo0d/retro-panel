//! A test pattern for checking the panel's chain order and wire colour
//! order on real hardware (the `layout-test` firmware feature).
//!
//! Nothing published documents where the shield's first pixel is, whether
//! its rows zig-zag, or its exact byte order. This pattern was used to
//! confirm the firmware's [`Layout`] and colour order on the hardware, and
//! remains for checking a replacement panel. It alternates two phases:
//!
//! 1. **Chain walk** ([`WALK_STEP_MS`] per pixel): lights strip index
//!    0, 1, 2, … 39 in turn, *bypassing* the layout guess (each index is
//!    placed where `layout` says it is, so after the layout mapping it lands
//!    on exactly that physical LED). The current pixel is bright; earlier
//!    ones stay dimly lit so the path builds up. The colour changes every
//!    [`PANEL_WIDTH`] indices: red, green, blue, white, yellow
//!    ([`CHAIN_ROW_COLORS`]). What to look for:
//!    * where index 0 lights up is the first pixel's corner;
//!    * if each colour fills one physical row left-to-right (or
//!      right-to-left) the rows are progressive; if direction alternates,
//!      they are serpentine.
//! 2. **Corners** ([`CORNER_PHASE_MS`]): drawn in *logical* coordinates, so
//!    it shows whether the layout is right: top-left red, top-right green,
//!    bottom-left blue, bottom-right white (white LED only), plus a dim
//!    gradient along the top row brightening left to right.
//!    * Corners in the wrong places: fix `Layout` in the firmware's board
//!      module.
//!    * Red and green swapped, or white showing as a colour: fix the wire
//!      colour order there.

use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::output::Layout;
use retro_engine::{PANEL_HEIGHT, PANEL_WIDTH, PIXEL_COUNT};

/// Time each chain index is the "current" pixel.
pub const WALK_STEP_MS: u64 = 250;
/// Length of the chain-walk phase.
pub const WALK_PHASE_MS: u64 = WALK_STEP_MS * PIXEL_COUNT as u64;
/// Length of the corners phase.
pub const CORNER_PHASE_MS: u64 = 5_000;
/// One full cycle of both phases.
pub const CYCLE_MS: u64 = WALK_PHASE_MS + CORNER_PHASE_MS;

/// Colour of each group of [`PANEL_WIDTH`] chain indices.
pub const CHAIN_ROW_COLORS: [Rgbw; PANEL_HEIGHT] = [
    Rgbw::rgb(255, 0, 0),
    Rgbw::rgb(0, 255, 0),
    Rgbw::rgb(0, 0, 255),
    Rgbw::white(255),
    Rgbw::rgb(255, 255, 0),
];
/// Scale applied to already-walked pixels.
pub const TRAIL_SCALE: u8 = 40;

/// Corner markers: top-left, top-right, bottom-left, bottom-right.
pub const CORNER_COLORS: [Rgbw; 4] = [
    Rgbw::rgb(255, 0, 0),
    Rgbw::rgb(0, 255, 0),
    Rgbw::rgb(0, 0, 255),
    Rgbw::white(255),
];
/// Peak of the direction gradient along the top row.
pub const GRADIENT_PEAK: u8 = 120;

/// Draws the test pattern for time `now_ms` into `frame`.
pub fn render(frame: &mut Frame, layout: Layout, now_ms: u64) {
    frame.clear();
    let t = now_ms % CYCLE_MS;
    if t < WALK_PHASE_MS {
        // t < WALK_PHASE_MS, so the quotient is below PIXEL_COUNT.
        render_walk(frame, layout, (t / WALK_STEP_MS) as usize);
    } else {
        render_corners(frame);
    }
}

/// The colour of chain index `index` in the walk.
pub fn chain_color(index: usize) -> Rgbw {
    CHAIN_ROW_COLORS
        .get(index / PANEL_WIDTH)
        .copied()
        .unwrap_or(Rgbw::BLACK)
}

/// Landscape `(x, y)` of chain index `index` under `layout`, or `None` if
/// the index is off the end of the chain.
pub fn position_of(layout: Layout, index: usize) -> Option<(usize, usize)> {
    (0..PANEL_HEIGHT)
        .flat_map(|y| (0..PANEL_WIDTH).map(move |x| (x, y)))
        .find(|&(x, y)| layout.chain_index(x, y) == index)
}

fn render_walk(frame: &mut Frame, layout: Layout, current: usize) {
    for index in 0..=current.min(PIXEL_COUNT - 1) {
        if let Some((x, y)) = position_of(layout, index) {
            let color = chain_color(index);
            let color = if index == current {
                color
            } else {
                color.scale(TRAIL_SCALE)
            };
            frame.set(x, y, color);
        }
    }
}

fn render_corners(frame: &mut Frame) {
    let right = PANEL_WIDTH - 1;
    let bottom = PANEL_HEIGHT - 1;
    // Gradient first, so the corner markers overwrite its ends.
    for x in 0..PANEL_WIDTH {
        let level = (x * usize::from(GRADIENT_PEAK) / right) as u8;
        frame.set(x, 0, Rgbw::white(level));
    }
    let corners = [(0, 0), (right, 0), (0, bottom), (right, bottom)];
    for ((x, y), color) in corners.into_iter().zip(CORNER_COLORS) {
        frame.set(x, y, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_engine::output::Corner;

    const LAYOUTS: [Layout; 3] = [
        retro_engine::board::PANEL_LAYOUT,
        Layout {
            first_pixel: Corner::BottomRight,
            serpentine: true,
        },
        Layout {
            first_pixel: Corner::TopRight,
            serpentine: false,
        },
    ];

    /// Maps a frame into chain order the way the output pipeline does.
    fn to_chain(frame: &Frame, layout: Layout) -> [Rgbw; PIXEL_COUNT] {
        let mut out = [Rgbw::BLACK; PIXEL_COUNT];
        for (y, row) in frame.rows().iter().enumerate() {
            for (x, &px) in row.iter().enumerate() {
                out[layout.chain_index(x, y)] = px;
            }
        }
        out
    }

    #[test]
    fn walk_lights_exactly_the_current_chain_index_brightly() {
        for layout in LAYOUTS {
            for current in 0..PIXEL_COUNT {
                let mut f = Frame::new();
                render(&mut f, layout, current as u64 * WALK_STEP_MS + 1);
                let chain = to_chain(&f, layout);
                for (i, &px) in chain.iter().enumerate() {
                    let expected = match i.cmp(&current) {
                        core::cmp::Ordering::Less => chain_color(i).scale(TRAIL_SCALE),
                        core::cmp::Ordering::Equal => chain_color(i),
                        core::cmp::Ordering::Greater => Rgbw::BLACK,
                    };
                    assert_eq!(px, expected, "{layout:?} current={current} i={i}");
                }
            }
        }
    }

    #[test]
    fn position_of_inverts_chain_index() {
        for layout in LAYOUTS {
            for i in 0..PIXEL_COUNT {
                let (x, y) = position_of(layout, i).unwrap();
                assert_eq!(layout.chain_index(x, y), i);
            }
            assert_eq!(position_of(layout, PIXEL_COUNT), None);
        }
    }

    #[test]
    fn corners_phase_marks_logical_corners() {
        let mut f = Frame::new();
        render(&mut f, retro_engine::board::PANEL_LAYOUT, WALK_PHASE_MS);
        assert_eq!(f.get(0, 0), Some(CORNER_COLORS[0]));
        assert_eq!(f.get(PANEL_WIDTH - 1, 0), Some(CORNER_COLORS[1]));
        assert_eq!(f.get(0, PANEL_HEIGHT - 1), Some(CORNER_COLORS[2]));
        assert_eq!(
            f.get(PANEL_WIDTH - 1, PANEL_HEIGHT - 1),
            Some(CORNER_COLORS[3])
        );
        // Gradient brightens left to right between the corners.
        let levels: std::vec::Vec<u8> = (1..PANEL_WIDTH - 1)
            .map(|x| f.get(x, 0).unwrap().w)
            .collect();
        assert!(levels.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn pattern_repeats() {
        let mut a = Frame::new();
        let mut b = Frame::new();
        render(&mut a, retro_engine::board::PANEL_LAYOUT, 1_234);
        render(
            &mut b,
            retro_engine::board::PANEL_LAYOUT,
            1_234 + CYCLE_MS * 7,
        );
        assert_eq!(a, b);
    }
}
