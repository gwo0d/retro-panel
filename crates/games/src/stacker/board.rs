//! The playfield: which cells are filled, and by which piece type.
//!
//! Two views of the same grid are kept apart on purpose:
//!
//! * [`Occupancy`] is one bitmask per row. It is `Copy`, eight bytes, and is
//!   what collision checks and the AI's search work on, so that trying a
//!   placement never touches the colour grid.
//! * [`Board`] records the piece type of every settled cell, for rendering.
//!   It derives its [`Occupancy`] on demand, so the two cannot disagree.

use retro_engine::canvas::Orientation;

use crate::stacker::piece::{CELLS, Piece, PieceKind};

/// The canvas orientation the well is laid out on.
pub(crate) const ORIENTATION: Orientation = Orientation::Portrait;
/// Board width in cells (the canvas width).
pub(crate) const WIDTH: usize = ORIENTATION.width();
/// Board height in cells (the canvas height).
pub(crate) const HEIGHT: usize = ORIENTATION.height();

// Rows are `u8` masks and `FULL_ROW` is `(1 << WIDTH) - 1`, so the well must
// be narrower than eight columns. `Occupancy` stores one byte per row.
const _: () = assert!(WIDTH < u8::BITS as usize, "row masks are u8");
/// Bitmask of a completely filled row. Bit `x` is column `x`.
pub(crate) const FULL_ROW: u8 = (1 << WIDTH) - 1;

/// Filled cells as one bitmask per row, row 0 at the top.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Occupancy {
    rows: [u8; HEIGHT],
}

impl Occupancy {
    /// Builds an occupancy grid from raw row masks (bits above
    /// [`FULL_ROW`] are dropped).
    #[cfg(test)]
    pub(crate) fn from_rows(rows: [u8; HEIGHT]) -> Self {
        Self {
            rows: rows.map(|r| r & FULL_ROW),
        }
    }

    /// Row masks, top to bottom.
    pub(crate) const fn rows(&self) -> &[u8; HEIGHT] {
        &self.rows
    }

    /// Whether `(x, y)` is free for a piece cell. Cells beside or below the
    /// board are blocked; cells above the top are free, so pieces can rotate
    /// while partly off the top edge.
    pub(crate) fn is_free(self, x: i8, y: i8) -> bool {
        if x < 0 || x >= WIDTH as i8 || y >= HEIGHT as i8 {
            return false;
        }
        let Ok(row) = usize::try_from(y) else {
            return true; // Above the board.
        };
        self.rows.get(row).is_some_and(|r| r & (1 << x) == 0)
    }

    /// Whether `piece` overlaps nothing and stays inside the walls and floor.
    /// Agrees with [`is_free`](Self::is_free) on every cell; works a row at
    /// a time on bitmasks because it is the AI's innermost operation.
    pub(crate) fn fits(self, piece: Piece) -> bool {
        // Masks are placed with `GUARD` spare bits on the right so that a
        // negative `x` is still a left shift; anything outside the field
        // bits afterwards is in a wall.
        const GUARD: i32 = 8;
        const FIELD: u32 = (FULL_ROW as u32) << GUARD;
        let Ok(shift) = u32::try_from(i32::from(piece.x) + GUARD) else {
            return false; // Far beyond the left wall.
        };
        if shift > GUARD as u32 + WIDTH as u32 {
            return false; // Far beyond the right wall.
        }
        let masks = piece.kind.row_masks(piece.rotation);
        for (dy, &mask) in (0i8..).zip(&masks) {
            if mask == 0 {
                continue;
            }
            let placed = u32::from(mask) << shift;
            if placed & !FIELD != 0 {
                return false;
            }
            let y = piece.y.saturating_add(dy);
            if y >= HEIGHT as i8 {
                return false;
            }
            // Rows above the board are open sky.
            if let Ok(row) = usize::try_from(y)
                && self
                    .rows
                    .get(row)
                    .is_some_and(|&r| u32::from(r) << GUARD & placed != 0)
            {
                return false;
            }
        }
        true
    }

    /// Where `piece` comes to rest if dropped straight down. If `piece`
    /// does not fit to begin with, it is returned unchanged.
    pub(crate) fn landing(self, piece: Piece) -> Piece {
        let mut landed = piece;
        // A piece can fall at most the full board height plus the rows it
        // may start above the board; the bound keeps the loop finite even
        // for a malformed state.
        for _ in 0..HEIGHT + CELLS {
            let below = landed.shifted(0, 1);
            if !self.fits(below) {
                break;
            }
            landed = below;
        }
        landed
    }

    /// The grid with `piece`'s on-board cells filled in.
    #[must_use]
    pub(crate) fn with_piece(mut self, piece: Piece) -> Self {
        for (x, y) in piece.cells() {
            if let Some(row) = usize::try_from(y).ok().and_then(|y| self.rows.get_mut(y))
                && (0..WIDTH as i8).contains(&x)
            {
                *row |= 1 << x;
            }
        }
        self
    }

    /// Bitmask of full rows: bit `y` set if row `y` is complete.
    pub(crate) fn full_rows(self) -> u8 {
        self.rows
            .iter()
            .enumerate()
            .filter(|&(_, &r)| r == FULL_ROW)
            .fold(0, |mask, (y, _)| mask | (1 << y))
    }

    /// The grid with the rows in `mask` removed and everything above them
    /// moved down; empty rows enter at the top.
    #[must_use]
    pub(crate) fn without_rows(self, mask: u8) -> Self {
        let mut out = Self::default();
        let mut dest = HEIGHT;
        for y in (0..HEIGHT).rev() {
            if mask & (1 << y) == 0 {
                dest -= 1;
                out.rows[dest] = self.rows[y];
            }
        }
        out
    }
}

/// The settled cells, with the piece type that filled each one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Board {
    cells: [[Option<PieceKind>; WIDTH]; HEIGHT],
}

impl Board {
    /// The piece type that filled `(x, y)`, or `None` if it is empty or off
    /// the board.
    pub(crate) fn get(&self, x: i8, y: i8) -> Option<PieceKind> {
        let x = usize::try_from(x).ok()?;
        let y = usize::try_from(y).ok()?;
        self.cells.get(y)?.get(x).copied().flatten()
    }

    /// The occupancy bitmask of the board.
    pub(crate) fn occupancy(&self) -> Occupancy {
        let mut rows = [0u8; HEIGHT];
        for (mask, row) in rows.iter_mut().zip(&self.cells) {
            *mask = row
                .iter()
                .enumerate()
                .filter(|(_, c)| c.is_some())
                .fold(0, |m, (x, _)| m | (1 << x));
        }
        Occupancy { rows }
    }

    /// Settles `piece` into the board. Returns `false` if any of its cells
    /// lay above the top edge (those cells are lost: a "lock out").
    pub(crate) fn lock(&mut self, piece: Piece) -> bool {
        let mut all_on_board = true;
        for (x, y) in piece.cells() {
            let slot = usize::try_from(y)
                .ok()
                .zip(usize::try_from(x).ok())
                .and_then(|(y, x)| self.cells.get_mut(y)?.get_mut(x));
            match slot {
                Some(cell) => *cell = Some(piece.kind),
                None => all_on_board = false,
            }
        }
        all_on_board
    }

    /// Test helper: a board with the cells of `occupancy` filled by `kind`.
    #[cfg(test)]
    pub(crate) fn from_occupancy(occupancy: Occupancy, kind: PieceKind) -> Self {
        let mut board = Self::default();
        for (row, &mask) in board.cells.iter_mut().zip(occupancy.rows()) {
            for (x, cell) in row.iter_mut().enumerate() {
                if mask & (1 << x) != 0 {
                    *cell = Some(kind);
                }
            }
        }
        board
    }

    /// Removes the rows in `mask` (bit `y` = row `y`), dropping the rows
    /// above them.
    pub(crate) fn clear_rows(&mut self, mask: u8) {
        let mut out = [[None; WIDTH]; HEIGHT];
        let mut dest = HEIGHT;
        for y in (0..HEIGHT).rev() {
            if mask & (1 << y) == 0 {
                dest -= 1;
                out[dest] = self.cells[y];
            }
        }
        self.cells = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn piece(kind: PieceKind, rotation: u8, x: i8, y: i8) -> Piece {
        Piece {
            kind,
            rotation,
            x,
            y,
        }
    }

    #[test]
    fn walls_and_floor_block_but_the_sky_does_not() {
        let occ = Occupancy::default();
        assert!(!occ.is_free(-1, 3));
        assert!(!occ.is_free(WIDTH as i8, 3));
        assert!(!occ.is_free(2, HEIGHT as i8));
        assert!(occ.is_free(2, -3));
        assert!(occ.is_free(0, 0));
        assert!(occ.is_free(WIDTH as i8 - 1, HEIGHT as i8 - 1));
    }

    #[test]
    fn fits_respects_every_border() {
        let occ = Occupancy::default();
        // Horizontal I spans x..x+4 on its second box row.
        assert!(occ.fits(piece(PieceKind::I, 0, 0, 0)));
        assert!(occ.fits(piece(PieceKind::I, 0, 1, 0)));
        assert!(!occ.fits(piece(PieceKind::I, 0, 2, 0)));
        assert!(!occ.fits(piece(PieceKind::I, 0, -1, 0)));
        // Its filled row is box row 1, so y = 6 is the lowest legal.
        assert!(occ.fits(piece(PieceKind::I, 0, 0, 6)));
        assert!(!occ.fits(piece(PieceKind::I, 0, 0, 7)));
        // Vertical I may poke above the top.
        assert!(occ.fits(piece(PieceKind::I, 1, 0, -2)));
    }

    #[test]
    fn fits_agrees_with_is_free_everywhere() {
        let mut rows = [0; HEIGHT];
        rows[3] = 0b01001;
        rows[6] = 0b10110;
        rows[7] = 0b11101;
        let occ = Occupancy::from_rows(rows);
        for kind in PieceKind::ALL {
            for rotation in 0..4 {
                for x in -6..10 {
                    for y in -6..12 {
                        let p = piece(kind, rotation, x, y);
                        let cellwise = p.cells().iter().all(|&(cx, cy)| occ.is_free(cx, cy));
                        assert_eq!(occ.fits(p), cellwise, "{p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn landing_stops_on_the_stack() {
        let mut rows = [0; HEIGHT];
        rows[HEIGHT - 1] = 0b00100;
        let occ = Occupancy::from_rows(rows);
        let o = Piece::spawn(PieceKind::O); // Columns 1-2.
        let landed = occ.landing(o);
        assert_eq!(
            landed.cells().iter().map(|c| c.1).max(),
            Some(HEIGHT as i8 - 2)
        );
    }

    #[test]
    fn full_rows_clear_and_shift_down() {
        let mut rows = [0; HEIGHT];
        rows[5] = 0b00001;
        rows[6] = FULL_ROW;
        rows[7] = 0b10000;
        let occ = Occupancy::from_rows(rows);
        assert_eq!(occ.full_rows(), 1 << 6);
        let cleared = occ.without_rows(occ.full_rows());
        assert_eq!(cleared.rows()[7], 0b10000);
        assert_eq!(cleared.rows()[6], 0b00001);
        assert_eq!(cleared.rows()[5], 0);
    }

    #[test]
    fn board_and_occupancy_agree_through_lock_and_clear() {
        let mut board = Board::default();
        let mut occ = Occupancy::default();
        let pieces = [
            piece(PieceKind::I, 0, 0, 6), // Row 7, columns 0-3.
            piece(PieceKind::I, 1, 2, 4), // Column 4, rows 4-7.
        ];
        for p in pieces {
            assert!(occ.fits(p));
            assert!(board.lock(p));
            occ = occ.with_piece(p);
            assert_eq!(board.occupancy(), occ);
        }
        assert_eq!(occ.full_rows(), 1 << 7);
        board.clear_rows(occ.full_rows());
        let cleared = occ.without_rows(occ.full_rows());
        assert_eq!(board.occupancy(), cleared);
        assert_eq!(cleared.rows()[7], 0b10000);
        assert_eq!(cleared.rows()[4], 0);
        assert_eq!(board.get(4, 7), Some(PieceKind::I));
    }

    #[test]
    fn lock_above_the_top_reports_lock_out() {
        let mut board = Board::default();
        assert!(!board.lock(piece(PieceKind::I, 1, 0, -2)));
        assert_eq!(board.get(2, 0), Some(PieceKind::I));
        assert_eq!(board.get(2, -1), None);
        assert_eq!(board.get(-1, 0), None);
        assert_eq!(board.get(WIDTH as i8, 0), None);
    }
}
