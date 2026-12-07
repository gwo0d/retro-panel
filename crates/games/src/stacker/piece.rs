//! The seven one-sided tetrominoes, their rotation states and the 7-bag
//! randomizer.
//!
//! Shapes follow the common convention of defining each piece inside a small
//! square box (4 × 4 for the I piece, 2 × 2 for the O, 3 × 3 for the rest)
//! and rotating the box about its centre. Rotation tables are computed at
//! compile time, so no rotation arithmetic happens per tick.

use retro_engine::rng::Rng;

use crate::stacker::board::WIDTH;

/// Number of cells in every piece.
pub(crate) const CELLS: usize = 4;
/// Number of rotation states of every piece.
pub(crate) const ROTATIONS: u8 = 4;

/// Cell offsets of one piece in one rotation, relative to the piece origin.
pub(crate) type Shape = [(i8, i8); CELLS];

/// One of the seven piece types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum PieceKind {
    /// Four in a row.
    #[default]
    I,
    /// 2 × 2 square.
    O,
    /// T shape.
    T,
    /// S skew.
    S,
    /// Z skew.
    Z,
    /// J hook.
    J,
    /// L hook.
    L,
}

/// Number of piece types.
pub(crate) const KIND_COUNT: usize = 7;

impl PieceKind {
    /// Every piece type, in a fixed order.
    pub(crate) const ALL: [Self; KIND_COUNT] = [
        Self::I,
        Self::O,
        Self::T,
        Self::S,
        Self::Z,
        Self::J,
        Self::L,
    ];

    /// Side of the square box the piece rotates in.
    const fn box_size(self) -> i8 {
        match self {
            Self::I => 4,
            Self::O => 2,
            _ => 3,
        }
    }

    /// Cell offsets in the spawn rotation, as `(x, y)` inside the box.
    const fn spawn_shape(self) -> Shape {
        match self {
            Self::I => [(0, 1), (1, 1), (2, 1), (3, 1)],
            Self::O => [(0, 0), (1, 0), (0, 1), (1, 1)],
            Self::T => [(1, 0), (0, 1), (1, 1), (2, 1)],
            Self::S => [(1, 0), (2, 0), (0, 1), (1, 1)],
            Self::Z => [(0, 0), (1, 0), (1, 1), (2, 1)],
            Self::J => [(0, 0), (0, 1), (1, 1), (2, 1)],
            Self::L => [(2, 0), (0, 1), (1, 1), (2, 1)],
        }
    }

    /// Number of rotation states that produce visibly different shapes.
    /// The AI only needs to consider these as targets: any other state is a
    /// translated copy of one of them.
    pub(crate) const fn distinct_rotations(self) -> u8 {
        match self {
            Self::O => 1,
            Self::I | Self::S | Self::Z => 2,
            Self::T | Self::J | Self::L => 4,
        }
    }

    /// The piece's cells in `rotation` (taken modulo 4) as one bitmask per
    /// box row, bit `n` = box column `n`. Used for fast collision tests.
    pub(crate) const fn row_masks(self, rotation: u8) -> RowMasks {
        ROW_MASKS[self as usize][(rotation % ROTATIONS) as usize]
    }

    /// Cell offsets for `rotation` (taken modulo 4).
    pub(crate) const fn shape(self, rotation: u8) -> Shape {
        SHAPES[self as usize][(rotation % ROTATIONS) as usize]
    }
}

/// `SHAPES[kind][rotation]`, built once at compile time.
const SHAPES: [[Shape; ROTATIONS as usize]; KIND_COUNT] = {
    let mut table = [[[(0, 0); CELLS]; ROTATIONS as usize]; KIND_COUNT];
    let mut k = 0;
    while k < KIND_COUNT {
        let kind = PieceKind::ALL[k];
        let n = kind.box_size();
        let mut shape = kind.spawn_shape();
        let mut r = 0;
        while r < ROTATIONS as usize {
            table[k][r] = shape;
            // Rotate a quarter turn clockwise inside the n × n box
            // (y grows downwards): (x, y) -> (n - 1 - y, x).
            let mut c = 0;
            while c < CELLS {
                let (x, y) = shape[c];
                shape[c] = (n - 1 - y, x);
                c += 1;
            }
            r += 1;
        }
        k += 1;
    }
    table
};

/// Rows in the largest rotation box.
pub(crate) const BOX_ROWS: usize = 4;

/// A piece's cells as one bitmask per box row, top to bottom.
pub(crate) type RowMasks = [u8; BOX_ROWS];

/// `ROW_MASKS[kind][rotation]`, derived from [`SHAPES`] at compile time.
const ROW_MASKS: [[RowMasks; ROTATIONS as usize]; KIND_COUNT] = {
    let mut table = [[[0; BOX_ROWS]; ROTATIONS as usize]; KIND_COUNT];
    let mut k = 0;
    while k < KIND_COUNT {
        let mut r = 0;
        while r < ROTATIONS as usize {
            let mut c = 0;
            while c < CELLS {
                let (x, y) = SHAPES[k][r][c];
                table[k][r][y as usize] |= 1 << x;
                c += 1;
            }
            r += 1;
        }
        k += 1;
    }
    table
};

/// A piece at a position and rotation on the board.
///
/// `(x, y)` is the top-left corner of the piece's rotation box. `y` may be
/// negative while the piece is partly above the visible board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Piece {
    /// Piece type.
    pub(crate) kind: PieceKind,
    /// Rotation state, always in `0..ROTATIONS`.
    pub(crate) rotation: u8,
    /// Column of the rotation box's left edge.
    pub(crate) x: i8,
    /// Row of the rotation box's top edge.
    pub(crate) y: i8,
}

impl Piece {
    /// `kind` in its spawn rotation, horizontally centred, entering from
    /// above: its lowest cells are on the board's top row and any taller
    /// part is still above the edge. Spawning this high gives the 8-row
    /// well one extra row of headroom, and pieces visibly slide in.
    pub(crate) const fn spawn(kind: PieceKind) -> Self {
        let shape = kind.shape(0);
        let mut bottom = i8::MIN;
        let mut c = 0;
        while c < CELLS {
            if shape[c].1 > bottom {
                bottom = shape[c].1;
            }
            c += 1;
        }
        Self {
            kind,
            rotation: 0,
            x: (WIDTH as i8 - kind.box_size()) / 2,
            y: -bottom,
        }
    }

    /// Absolute board coordinates of the piece's cells.
    pub(crate) fn cells(self) -> [(i8, i8); CELLS] {
        self.kind
            .shape(self.rotation)
            .map(|(dx, dy)| (self.x + dx, self.y + dy))
    }

    /// The piece moved by `(dx, dy)`.
    #[must_use]
    pub(crate) const fn shifted(self, dx: i8, dy: i8) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// The piece turned a quarter clockwise (`clockwise == true`) or
    /// anticlockwise, about its box centre, without any collision check.
    #[must_use]
    pub(crate) const fn rotated(self, clockwise: bool) -> Self {
        let step = if clockwise { 1 } else { ROTATIONS - 1 };
        Self {
            rotation: (self.rotation + step) % ROTATIONS,
            ..self
        }
    }
}

/// The 7-bag randomizer: every run of seven pieces contains each type
/// exactly once, in random order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bag {
    pieces: [PieceKind; KIND_COUNT],
    /// Index of the next piece to hand out; `KIND_COUNT` means empty.
    cursor: usize,
}

impl Default for Bag {
    fn default() -> Self {
        Self {
            pieces: PieceKind::ALL,
            cursor: KIND_COUNT,
        }
    }
}

impl Bag {
    /// Takes the next piece, refilling and reshuffling when empty.
    pub(crate) fn draw(&mut self, rng: &mut Rng) -> PieceKind {
        if self.cursor >= KIND_COUNT {
            self.pieces = PieceKind::ALL;
            rng.shuffle(&mut self.pieces);
            self.cursor = 0;
        }
        let kind = self.pieces.get(self.cursor).copied().unwrap_or_default();
        self.cursor += 1;
        kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalised(shape: Shape) -> [(i8, i8); CELLS] {
        let min_x = shape.iter().map(|c| c.0).min().unwrap();
        let min_y = shape.iter().map(|c| c.1).min().unwrap();
        let mut cells = shape.map(|(x, y)| (x - min_x, y - min_y));
        cells.sort_unstable();
        cells
    }

    #[test]
    fn four_rotations_return_to_start() {
        for kind in PieceKind::ALL {
            let p = Piece::spawn(kind);
            let mut q = p;
            for _ in 0..ROTATIONS {
                q = q.rotated(true);
            }
            assert_eq!(p, q);
            assert_eq!(p.rotated(true).rotated(false), p);
        }
    }

    #[test]
    fn distinct_rotation_counts_are_correct() {
        for kind in PieceKind::ALL {
            let mut distinct: std::vec::Vec<[(i8, i8); CELLS]> = std::vec::Vec::new();
            for r in 0..ROTATIONS {
                let n = normalised(kind.shape(r));
                if !distinct.contains(&n) {
                    distinct.push(n);
                }
            }
            assert_eq!(
                distinct.len(),
                kind.distinct_rotations() as usize,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn spawn_enters_on_the_top_row_inside_the_walls() {
        for kind in PieceKind::ALL {
            let cells = Piece::spawn(kind).cells();
            assert_eq!(cells.iter().map(|c| c.1).max(), Some(0), "{kind:?}");
            assert!(cells.iter().all(|&(x, _)| (0..WIDTH as i8).contains(&x)));
        }
    }

    #[test]
    fn row_masks_match_shapes() {
        for kind in PieceKind::ALL {
            for r in 0..ROTATIONS {
                let masks = kind.row_masks(r);
                assert_eq!(
                    masks.iter().map(|m| m.count_ones()).sum::<u32>(),
                    CELLS as u32
                );
                for (x, y) in kind.shape(r) {
                    assert_ne!(masks[y as usize] & (1 << x), 0);
                }
            }
        }
    }

    #[test]
    fn bag_deals_each_kind_once_per_seven() {
        let mut rng = Rng::from_seed([3, 1, 4, 1]);
        let mut bag = Bag::default();
        for _ in 0..20 {
            let mut seen = [false; KIND_COUNT];
            for _ in 0..KIND_COUNT {
                let k = bag.draw(&mut rng) as usize;
                assert!(!seen[k]);
                seen[k] = true;
            }
        }
    }
}
