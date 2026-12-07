//! The Snake playfield: cell addressing and compact cell sets.
//!
//! The field is the panel in landscape, 8 × 5 = 40 cells. A [`Cell`] is a
//! checked index into it, so code holding a `Cell` can index per-cell arrays
//! of length [`CELL_COUNT`] without bounds failures. A [`CellSet`] packs one
//! bit per cell into a `u64`, which makes occupancy tests and flood fills a
//! handful of word operations on the Cortex-M0+.

use retro_engine::geometry::{Direction, Point};
use retro_engine::{PANEL_HEIGHT, PANEL_WIDTH};

/// Playfield width in cells.
pub(crate) const WIDTH: usize = PANEL_WIDTH;
/// Playfield height in cells.
pub(crate) const HEIGHT: usize = PANEL_HEIGHT;
/// Number of cells on the playfield.
pub(crate) const CELL_COUNT: usize = WIDTH * HEIGHT;

// `CellSet` stores one bit per cell in a u64, and `Cell` stores its index in
// a u8.
const _: () = assert!(CELL_COUNT <= u64::BITS as usize);
const _: () = assert!(CELL_COUNT <= u8::MAX as usize);

/// One cell of the playfield, stored as its row-major index.
///
/// Invariant: the index is always below [`CELL_COUNT`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Cell(u8);

impl Cell {
    /// The cell with row-major index `index`, or `None` if out of range.
    pub(crate) const fn from_index(index: usize) -> Option<Self> {
        if index < CELL_COUNT {
            Some(Self(index as u8))
        } else {
            None
        }
    }

    /// The cell at column `x`, row `y`, or `None` if off the field.
    pub(crate) const fn at(x: usize, y: usize) -> Option<Self> {
        if x < WIDTH && y < HEIGHT {
            Self::from_index(y * WIDTH + x)
        } else {
            None
        }
    }

    /// The cell at `point`, or `None` if off the field.
    pub(crate) fn from_point(point: Point) -> Option<Self> {
        let x = usize::try_from(point.x).ok()?;
        let y = usize::try_from(point.y).ok()?;
        Self::at(x, y)
    }

    /// Row-major index, always below [`CELL_COUNT`].
    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }

    /// Column, `0..WIDTH`.
    pub(crate) const fn x(self) -> usize {
        self.index() % WIDTH
    }

    /// Row, `0..HEIGHT`.
    pub(crate) const fn y(self) -> usize {
        self.index() / WIDTH
    }

    /// The cell as a geometry point.
    pub(crate) const fn point(self) -> Point {
        Point::new(self.x() as i16, self.y() as i16)
    }

    /// The neighbouring cell in `dir`, or `None` at the edge of the field.
    pub(crate) fn neighbour(self, dir: Direction) -> Option<Self> {
        Self::from_point(self.point().step(dir))
    }

    /// Manhattan distance to `other`.
    pub(crate) const fn manhattan(self, other: Self) -> u16 {
        self.point().manhattan(other.point())
    }

    /// Every cell, in row-major order.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        (0..CELL_COUNT as u8).map(Self)
    }
}

/// A set of cells, one bit per cell index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct CellSet(u64);

/// Bit mask of every cell on the field.
const FULL_MASK: u64 = if CELL_COUNT == u64::BITS as usize {
    u64::MAX
} else {
    (1 << CELL_COUNT) - 1
};

/// Bit mask of the cells in column `column`.
const fn column_mask(column: usize) -> u64 {
    let mut mask = 0;
    let mut y = 0;
    while y < HEIGHT {
        mask |= 1 << (y * WIDTH + column);
        y += 1;
    }
    mask
}

/// Cells whose left neighbour exists (every column but the first).
const HAS_LEFT: u64 = FULL_MASK & !column_mask(0);
/// Cells whose right neighbour exists (every column but the last).
const HAS_RIGHT: u64 = FULL_MASK & !column_mask(WIDTH - 1);

impl CellSet {
    /// The empty set.
    pub(crate) const EMPTY: Self = Self(0);
    /// Every cell on the field.
    #[cfg(test)]
    pub(crate) const FULL: Self = Self(FULL_MASK);

    /// The set holding only `cell`.
    pub(crate) const fn single(cell: Cell) -> Self {
        Self(1 << cell.0)
    }

    /// Returns `true` if `cell` is in the set.
    pub(crate) const fn contains(self, cell: Cell) -> bool {
        self.0 & (1 << cell.0) != 0
    }

    /// Adds `cell` to the set.
    pub(crate) const fn insert(&mut self, cell: Cell) {
        self.0 |= 1 << cell.0;
    }

    /// Removes `cell` from the set.
    pub(crate) const fn remove(&mut self, cell: Cell) {
        self.0 &= !(1 << cell.0);
    }

    /// Number of cells in the set.
    pub(crate) const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    /// Returns `true` if the set is empty.
    #[cfg(test)]
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The cells not in this set.
    #[must_use]
    pub(crate) const fn complement(self) -> Self {
        Self(!self.0 & FULL_MASK)
    }

    /// The cells in both sets.
    #[must_use]
    pub(crate) const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// This set plus every cell orthogonally adjacent to a member.
    #[must_use]
    pub(crate) const fn dilate(self) -> Self {
        let s = self.0;
        // Moving a cell right is +1 in the row-major index; mask by the
        // source column so that row ends don't wrap onto the next row.
        let right = (s & HAS_RIGHT) << 1;
        let left = (s & HAS_LEFT) >> 1;
        let down = s << WIDTH;
        let up = s >> WIDTH;
        Self((s | right | left | down | up) & FULL_MASK)
    }

    /// The cells of `within` reachable from `start` by orthogonal steps that
    /// stay inside `within`. `start` itself is included only if it is in
    /// `within`.
    pub(crate) const fn flood(start: Cell, within: Self) -> Self {
        let mut reached = Self::single(start).intersection(within);
        // Each pass grows the region by at least one cell or stops, so
        // CELL_COUNT passes always suffice.
        let mut pass = 0;
        while pass < CELL_COUNT {
            let next = reached.dilate().intersection(within);
            if next.0 == reached.0 {
                break;
            }
            reached = next;
            pass += 1;
        }
        reached
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_round_trip() {
        for cell in Cell::all() {
            assert_eq!(Cell::at(cell.x(), cell.y()), Some(cell));
            assert_eq!(Cell::from_point(cell.point()), Some(cell));
        }
        assert_eq!(Cell::all().count(), CELL_COUNT);
        assert_eq!(Cell::at(WIDTH, 0), None);
        assert_eq!(Cell::at(0, HEIGHT), None);
        assert_eq!(Cell::from_index(CELL_COUNT), None);
        assert_eq!(Cell::from_point(Point::new(-1, 0)), None);
    }

    #[test]
    fn neighbours_stop_at_every_border() {
        for cell in Cell::all() {
            for dir in Direction::ALL {
                let expected = Cell::from_point(cell.point().step(dir));
                assert_eq!(cell.neighbour(dir), expected);
            }
        }
        let top_left = Cell::at(0, 0).unwrap();
        assert_eq!(top_left.neighbour(Direction::Up), None);
        assert_eq!(top_left.neighbour(Direction::Left), None);
        let bottom_right = Cell::at(WIDTH - 1, HEIGHT - 1).unwrap();
        assert_eq!(bottom_right.neighbour(Direction::Down), None);
        assert_eq!(bottom_right.neighbour(Direction::Right), None);
    }

    #[test]
    fn dilate_matches_neighbour_definition() {
        for cell in Cell::all() {
            let mut single = CellSet::EMPTY;
            single.insert(cell);
            let mut expected = single;
            for dir in Direction::ALL {
                if let Some(n) = cell.neighbour(dir) {
                    expected.insert(n);
                }
            }
            assert_eq!(single.dilate(), expected, "{cell:?}");
        }
    }

    #[test]
    fn set_operations() {
        let a = Cell::at(1, 1).unwrap();
        let mut set = CellSet::EMPTY;
        assert!(set.is_empty());
        set.insert(a);
        assert!(set.contains(a) && set.len() == 1);
        assert_eq!(set.complement().len(), CELL_COUNT - 1);
        set.remove(a);
        assert!(set.is_empty());
        assert_eq!(CellSet::FULL.len(), CELL_COUNT);
    }

    #[test]
    fn flood_respects_walls() {
        // A wall down column 3 splits the field into 3 + 4 columns.
        let mut open = CellSet::FULL;
        for y in 0..HEIGHT {
            open.remove(Cell::at(3, y).unwrap());
        }
        let left = CellSet::flood(Cell::at(0, 0).unwrap(), open);
        assert_eq!(left.len(), 3 * HEIGHT);
        let right = CellSet::flood(Cell::at(7, 4).unwrap(), open);
        assert_eq!(right.len(), 4 * HEIGHT);
        // A start outside the region reaches nothing.
        assert!(CellSet::flood(Cell::at(3, 0).unwrap(), open).is_empty());
    }
}
