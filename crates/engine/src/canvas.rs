//! The logical frame buffer and the orientation-aware canvas games draw on.
//!
//! A [`Frame`] is always stored in *landscape* panel coordinates: 8 columns ×
//! 5 rows, `(0, 0)` at the top-left as the panel is normally viewed. It says
//! nothing about how the LEDs are chained; that mapping lives in
//! [`crate::output::Layout`].
//!
//! Some games (Stacker, Bricks) need a tall field, so they draw in
//! [`Orientation::Portrait`]: a 5 × 8 canvas meant to be viewed with the
//! panel turned 90° clockwise, so the panel's left edge becomes the top.

use crate::color::Rgbw;
use crate::{PANEL_HEIGHT, PANEL_WIDTH};

/// One complete image in landscape panel coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    rows: [[Rgbw; PANEL_WIDTH]; PANEL_HEIGHT],
}

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

impl Frame {
    /// An all-black frame.
    pub const fn new() -> Self {
        Self {
            rows: [[Rgbw::BLACK; PANEL_WIDTH]; PANEL_HEIGHT],
        }
    }

    /// Sets every pixel to black.
    pub fn clear(&mut self) {
        self.fill(Rgbw::BLACK);
    }

    /// Sets every pixel to `color`.
    pub fn fill(&mut self, color: Rgbw) {
        for row in &mut self.rows {
            row.fill(color);
        }
    }

    /// The pixel at landscape `(x, y)`, or `None` if out of range.
    pub fn get(&self, x: usize, y: usize) -> Option<Rgbw> {
        self.rows.get(y).and_then(|row| row.get(x)).copied()
    }

    /// Sets the pixel at landscape `(x, y)`; out-of-range writes are ignored.
    pub fn set(&mut self, x: usize, y: usize, color: Rgbw) {
        if let Some(px) = self.rows.get_mut(y).and_then(|row| row.get_mut(x)) {
            *px = color;
        }
    }

    /// The rows of the frame, top to bottom.
    pub const fn rows(&self) -> &[[Rgbw; PANEL_WIDTH]; PANEL_HEIGHT] {
        &self.rows
    }

    /// Applies `f` to every pixel in place.
    pub fn map_in_place(&mut self, mut f: impl FnMut(Rgbw) -> Rgbw) {
        for px in self.rows.iter_mut().flatten() {
            *px = f(*px);
        }
    }

    /// Draws `count` dots centred on landscape row `row`, coloured by
    /// `color_at(i)` for dot `i` (0 = leftmost). `count` is capped at
    /// [`PANEL_WIDTH`]; nothing else on the frame is touched. Used for the
    /// mode card and the brightness indicator, so every "row of dots"
    /// display lines up the same way.
    pub fn dot_row(&mut self, row: usize, count: usize, color_at: impl Fn(usize) -> Rgbw) {
        let count = count.min(PANEL_WIDTH);
        let offset = (PANEL_WIDTH - count) / 2;
        for i in 0..count {
            self.set(offset + i, row, color_at(i));
        }
    }

    /// Cross-fades from `self` towards `other` by `t / 255`.
    pub fn blend_towards(&mut self, other: &Self, t: u8) {
        for (a, b) in self
            .rows
            .iter_mut()
            .flatten()
            .zip(other.rows.iter().flatten())
        {
            *a = a.lerp(*b, t);
        }
    }
}

/// How a game's canvas is laid onto the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// 8 wide × 5 tall: the panel's natural orientation.
    Landscape,
    /// 5 wide × 8 tall: the panel turned 90° clockwise.
    Portrait,
}

impl Orientation {
    /// Canvas width in this orientation.
    pub const fn width(self) -> usize {
        match self {
            Self::Landscape => PANEL_WIDTH,
            Self::Portrait => PANEL_HEIGHT,
        }
    }

    /// Canvas height in this orientation.
    pub const fn height(self) -> usize {
        match self {
            Self::Landscape => PANEL_HEIGHT,
            Self::Portrait => PANEL_WIDTH,
        }
    }

    /// Maps canvas `(x, y)` to landscape frame `(x, y)`. The caller has
    /// already range-checked the input against this orientation.
    const fn to_frame(self, x: usize, y: usize) -> (usize, usize) {
        match self {
            Self::Landscape => (x, y),
            // Turning the panel clockwise puts its left edge (frame x == 0)
            // at the top and its top edge (frame y == 0) on the right.
            Self::Portrait => (y, PANEL_HEIGHT - 1 - x),
        }
    }
}

/// A drawing surface over a [`Frame`] in a given [`Orientation`].
///
/// Coordinates are signed and every write is bounds-checked, so games can
/// draw partly off-canvas shapes without special cases.
pub struct Canvas<'a> {
    frame: &'a mut Frame,
    orientation: Orientation,
}

impl<'a> Canvas<'a> {
    /// Wraps `frame` for drawing in `orientation`.
    pub fn new(frame: &'a mut Frame, orientation: Orientation) -> Self {
        Self { frame, orientation }
    }

    /// The canvas orientation.
    pub const fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// Canvas width in pixels.
    pub const fn width(&self) -> usize {
        self.orientation.width()
    }

    /// Canvas height in pixels.
    pub const fn height(&self) -> usize {
        self.orientation.height()
    }

    fn checked(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let x = usize::try_from(x).ok()?;
        let y = usize::try_from(y).ok()?;
        (x < self.width() && y < self.height()).then(|| self.orientation.to_frame(x, y))
    }

    /// Sets a pixel; out-of-range coordinates are ignored.
    pub fn set(&mut self, x: i32, y: i32, color: Rgbw) {
        if let Some((fx, fy)) = self.checked(x, y) {
            self.frame.set(fx, fy, color);
        }
    }

    /// Reads a pixel, or `None` if out of range.
    pub fn get(&self, x: i32, y: i32) -> Option<Rgbw> {
        self.checked(x, y)
            .and_then(|(fx, fy)| self.frame.get(fx, fy))
    }

    /// Fills the whole canvas with `color`.
    pub fn fill(&mut self, color: Rgbw) {
        self.frame.fill(color);
    }

    /// Clears the whole canvas to black.
    pub fn clear(&mut self) {
        self.frame.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_row_is_centred_and_capped() {
        let mut f = Frame::new();
        f.dot_row(1, 4, |i| Rgbw::white(10 + i as u8));
        let lit: std::vec::Vec<usize> = (0..PANEL_WIDTH)
            .filter(|&x| f.get(x, 1) != Some(Rgbw::BLACK))
            .collect();
        assert_eq!(lit, [2, 3, 4, 5]);
        assert_eq!(f.get(2, 1), Some(Rgbw::white(10)));
        assert_eq!(f.get(5, 1), Some(Rgbw::white(13)));
        assert!((0..PANEL_WIDTH).all(|x| f.get(x, 0) == Some(Rgbw::BLACK)));

        let mut f = Frame::new();
        f.dot_row(0, 200, |_| Rgbw::white(1));
        assert!((0..PANEL_WIDTH).all(|x| f.get(x, 0) == Some(Rgbw::white(1))));
    }

    #[test]
    fn landscape_is_identity() {
        let mut f = Frame::new();
        Canvas::new(&mut f, Orientation::Landscape).set(7, 4, Rgbw::white(1));
        assert_eq!(f.get(7, 4), Some(Rgbw::white(1)));
    }

    #[test]
    fn portrait_rotates_clockwise() {
        let mut f = Frame::new();
        let mut c = Canvas::new(&mut f, Orientation::Portrait);
        assert_eq!((c.width(), c.height()), (5, 8));
        c.set(0, 0, Rgbw::white(1)); // portrait top-left
        c.set(4, 7, Rgbw::white(2)); // portrait bottom-right
        c.set(4, 0, Rgbw::white(3)); // portrait top-right
        // Portrait top-left is the panel's bottom-left.
        assert_eq!(f.get(0, 4), Some(Rgbw::white(1)));
        assert_eq!(f.get(7, 0), Some(Rgbw::white(2)));
        assert_eq!(f.get(0, 0), Some(Rgbw::white(3)));
    }

    #[test]
    fn every_portrait_cell_maps_to_a_distinct_pixel() {
        let mut f = Frame::new();
        let mut c = Canvas::new(&mut f, Orientation::Portrait);
        let mut n = 0u8;
        for y in 0..8 {
            for x in 0..5 {
                n += 1;
                c.set(x, y, Rgbw::white(n));
            }
        }
        let mut seen = [false; 41];
        for row in f.rows() {
            for px in row {
                assert!(!seen[px.w as usize]);
                seen[px.w as usize] = true;
            }
        }
        assert!(seen[1..].iter().all(|&s| s));
    }

    #[test]
    fn out_of_range_is_ignored() {
        let mut f = Frame::new();
        let mut c = Canvas::new(&mut f, Orientation::Portrait);
        c.set(-1, 0, Rgbw::white(9));
        c.set(5, 0, Rgbw::white(9));
        c.set(0, 8, Rgbw::white(9));
        assert_eq!(c.get(5, 0), None);
        assert_eq!(f, Frame::new());
    }
}
