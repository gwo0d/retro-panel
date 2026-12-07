//! Hamiltonian cycles of the playfield: closed tours that visit every cell
//! exactly once, moving only between orthogonal neighbours.
//!
//! The AI uses one as its fallback route, so a varied supply of them makes
//! games look different. [`HamiltonianCycle::random`] builds one in two
//! steps:
//!
//! 1. Tile the field with small rectangular rings. The field is cut into
//!    2-column strips (the width is even), and each strip into one or two
//!    stacked pieces at least 2 rows tall. The border of a 2 × k rectangle
//!    visits all of its cells, so each piece is already a cycle.
//! 2. Merge the rings until one remains. Wherever two parallel cycle edges
//!    face each other across a 2 × 2 window and belong to different cycles,
//!    swapping them for the window's other two sides joins the two cycles
//!    into one. Picking a random eligible window each time yields many
//!    different tours.
//!
//! The work is bounded: at most one merge per initial piece, each scanning a
//! fixed number of windows. If no merge is possible (never observed, but not
//! proven impossible) the generator falls back to a fixed comb-shaped cycle.

use retro_engine::rng::Rng;

use crate::snake::grid::{CELL_COUNT, Cell, HEIGHT, WIDTH};

// Both the strip tiling and the comb cycle rely on an even width.
const _: () = assert!(WIDTH.is_multiple_of(2) && WIDTH >= 2 && HEIGHT >= 2);

/// Width of each strip of the initial tiling.
const STRIP_WIDTH: usize = 2;
/// Number of strips in the initial tiling.
const STRIP_COUNT: usize = WIDTH / STRIP_WIDTH;

/// The ways one strip may be cut into stacked rings, as piece heights from
/// top to bottom. Each must sum to [`HEIGHT`], with every piece at least two
/// rows tall (a one-row "ring" is not a cycle).
const STRIP_SPLITS: [&[usize]; 3] = [&[HEIGHT], &[2, HEIGHT - 2], &[HEIGHT - 2, 2]];

/// Most pieces the tiling can produce.
const MAX_PIECES: usize = STRIP_COUNT * 2;

/// Number of 2 × 2 windows on the field, each of which offers two possible
/// merges (horizontal or vertical edge pair).
const MAX_MERGE_CANDIDATES: usize = (WIDTH - 1) * (HEIGHT - 1) * 2;

/// A directed Hamiltonian cycle with O(1) lookups in both directions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HamiltonianCycle {
    /// `order[r]` is the cell at position `r` along the cycle.
    order: [Cell; CELL_COUNT],
    /// `rank[c]` is the position of cell index `c` along the cycle.
    rank: [u8; CELL_COUNT],
}

impl Default for HamiltonianCycle {
    fn default() -> Self {
        Self::comb()
    }
}

impl HamiltonianCycle {
    /// A randomly generated cycle (see the module docs), in a random
    /// direction of travel.
    pub(crate) fn random(rng: &mut Rng) -> Self {
        let cycle = Links::random(rng)
            .and_then(|links| links.to_cycle())
            .unwrap_or_else(Self::comb);
        if rng.chance(1, 2) {
            cycle.reversed()
        } else {
            cycle
        }
    }

    /// A fixed comb-shaped cycle: right along the top row, down and up
    /// through the remaining columns from right to left, then back up the
    /// first column. Always valid because the width is even.
    pub(crate) fn comb() -> Self {
        let mut order = [Cell::default(); CELL_COUNT];
        let mut cells = order.iter_mut();
        // Every coordinate below is in range by construction, so `at` never
        // returns `None` here; the tests check the result is a valid tour.
        let mut push = |x: usize, y: usize| {
            if let (Some(slot), Some(cell)) = (cells.next(), Cell::at(x, y)) {
                *slot = cell;
            }
        };
        for x in 0..WIDTH {
            push(x, 0);
        }
        for (i, x) in (1..WIDTH).rev().enumerate() {
            for j in 1..HEIGHT {
                let y = if i % 2 == 0 { j } else { HEIGHT - j };
                push(x, y);
            }
        }
        for y in (1..HEIGHT).rev() {
            push(0, y);
        }
        Self::with_order(order)
    }

    /// Builds the rank table for `order`, without validation.
    fn with_order(order: [Cell; CELL_COUNT]) -> Self {
        let mut rank = [0; CELL_COUNT];
        for (position, cell) in order.iter().enumerate() {
            rank[cell.index()] = position as u8;
        }
        Self { order, rank }
    }

    /// Builds a cycle from `order` if it is a valid Hamiltonian cycle: a
    /// permutation of every cell in which each cell (including the last)
    /// is an orthogonal neighbour of the next.
    pub(crate) fn from_order(order: [Cell; CELL_COUNT]) -> Option<Self> {
        let cycle = Self::with_order(order);
        cycle.is_valid().then_some(cycle)
    }

    /// Returns `true` if this is a valid Hamiltonian cycle.
    pub(crate) fn is_valid(&self) -> bool {
        let is_permutation = Cell::all().all(|c| self.order[self.rank(c)] == c);
        is_permutation && Cell::all().all(|c| c.manhattan(self.successor(c)) == 1)
    }

    /// The same tour travelled in the opposite direction.
    #[must_use]
    pub(crate) fn reversed(&self) -> Self {
        let mut order = self.order;
        order.reverse();
        Self::with_order(order)
    }

    /// Position of `cell` along the cycle, `0..CELL_COUNT`.
    pub(crate) const fn rank(&self, cell: Cell) -> usize {
        self.rank[cell.index()] as usize
    }

    /// The cell after `cell` along the cycle.
    pub(crate) const fn successor(&self, cell: Cell) -> Cell {
        let next = self.rank(cell) + 1;
        self.order[if next == CELL_COUNT { 0 } else { next }]
    }

    /// Number of forward steps along the cycle from `from` to `to`, in
    /// `0..CELL_COUNT`.
    pub(crate) const fn distance(&self, from: Cell, to: Cell) -> usize {
        let a = self.rank(from);
        let b = self.rank(to);
        if b >= a { b - a } else { b + CELL_COUNT - a }
    }

    /// The cells in cycle order, starting from rank 0.
    #[cfg(test)]
    pub(crate) fn cells(&self) -> impl Iterator<Item = Cell> + '_ {
        self.order.iter().copied()
    }
}

/// An undirected 2-regular graph on the cells (a set of disjoint cycles
/// covering the field), plus a union-find recording which cycle each cell
/// is on.
struct Links {
    /// The two cycle neighbours of each cell.
    links: [[Cell; 2]; CELL_COUNT],
    /// Union-find parent of each cell index.
    parent: [u8; CELL_COUNT],
}

/// Remove edges `p-q` and `r-s`, add `p-r` and `q-s`. `p`,`q`,`r`,`s` are
/// the corners of a 2 × 2 window, with `p-q` parallel to `r-s`.
#[derive(Clone, Copy, Default)]
struct Merge {
    p: Cell,
    q: Cell,
    r: Cell,
    s: Cell,
}

impl Links {
    /// Tiles the field with random rings and merges them into one cycle.
    /// Returns `None` if the merging gets stuck.
    fn random(rng: &mut Rng) -> Option<Self> {
        let mut links = Self {
            links: [[Cell::default(); 2]; CELL_COUNT],
            parent: [0; CELL_COUNT],
        };
        for (index, parent) in links.parent.iter_mut().enumerate() {
            *parent = index as u8;
        }
        let mut pieces = 0;
        for strip in 0..STRIP_COUNT {
            let split = STRIP_SPLITS[rng.index(STRIP_SPLITS.len())];
            let mut top = 0;
            for &height in split {
                links.add_ring(strip * STRIP_WIDTH, top, height)?;
                top += height;
                pieces += 1;
            }
        }
        let mut candidates = [Merge::default(); MAX_MERGE_CANDIDATES];
        // Each merge joins two cycles, so this loop runs at most
        // MAX_PIECES - 1 times.
        for _ in 1..MAX_PIECES {
            if pieces <= 1 {
                break;
            }
            let count = links.merge_candidates(&mut candidates);
            let merge = *candidates.get(..count)?.get(rng.index(count.max(1)))?;
            links.apply(merge);
            pieces -= 1;
        }
        (pieces == 1).then_some(links)
    }

    /// Adds the border of the `STRIP_WIDTH` × `height` rectangle at
    /// (`left`, `top`) as one ring.
    fn add_ring(&mut self, left: usize, top: usize, height: usize) -> Option<()> {
        let mut ring = [Cell::default(); STRIP_WIDTH * HEIGHT];
        let len = STRIP_WIDTH * height;
        let ring = ring.get_mut(..len)?;
        // Down the left column, then up the right column.
        for i in 0..height {
            ring[i] = Cell::at(left, top + i)?;
            ring[len - 1 - i] = Cell::at(left + 1, top + i)?;
        }
        let root = ring[0].index() as u8;
        for (i, &cell) in ring.iter().enumerate() {
            let prev = ring[if i == 0 { len - 1 } else { i - 1 }];
            let next = ring[if i + 1 == len { 0 } else { i + 1 }];
            self.links[cell.index()] = [prev, next];
            self.parent[cell.index()] = root;
        }
        Some(())
    }

    fn find(&mut self, cell: Cell) -> u8 {
        let mut x = cell.index();
        // Path halving; the tree depth is below CELL_COUNT, so this is bounded.
        for _ in 0..CELL_COUNT {
            let parent = self.parent[x] as usize;
            if parent == x {
                break;
            }
            let grandparent = self.parent[parent];
            self.parent[x] = grandparent;
            x = grandparent as usize;
        }
        x as u8
    }

    fn has_link(&self, a: Cell, b: Cell) -> bool {
        self.links[a.index()].contains(&b)
    }

    /// Fills `out` with every merge currently possible and returns how many.
    fn merge_candidates(&mut self, out: &mut [Merge; MAX_MERGE_CANDIDATES]) -> usize {
        let mut count = 0;
        for y in 0..HEIGHT - 1 {
            for x in 0..WIDTH - 1 {
                let (Some(tl), Some(tr), Some(bl), Some(br)) = (
                    Cell::at(x, y),
                    Cell::at(x + 1, y),
                    Cell::at(x, y + 1),
                    Cell::at(x + 1, y + 1),
                ) else {
                    continue;
                };
                // Horizontal edges top and bottom, or vertical edges left
                // and right.
                let options = [
                    Merge {
                        p: tl,
                        q: tr,
                        r: bl,
                        s: br,
                    },
                    Merge {
                        p: tl,
                        q: bl,
                        r: tr,
                        s: br,
                    },
                ];
                for m in options {
                    if self.has_link(m.p, m.q)
                        && self.has_link(m.r, m.s)
                        && self.find(m.p) != self.find(m.r)
                        && let Some(slot) = out.get_mut(count)
                    {
                        *slot = m;
                        count += 1;
                    }
                }
            }
        }
        count
    }

    /// Replaces `old` with `new` in `cell`'s link pair.
    fn relink(&mut self, cell: Cell, old: Cell, new: Cell) {
        for link in &mut self.links[cell.index()] {
            if *link == old {
                *link = new;
                return;
            }
        }
    }

    fn apply(&mut self, m: Merge) {
        self.relink(m.p, m.q, m.r);
        self.relink(m.q, m.p, m.s);
        self.relink(m.r, m.s, m.p);
        self.relink(m.s, m.r, m.q);
        let a = self.find(m.p);
        let b = self.find(m.r);
        self.parent[a as usize] = b;
    }

    /// Walks the single remaining cycle into a directed tour.
    fn to_cycle(&self) -> Option<HamiltonianCycle> {
        let mut order = [Cell::default(); CELL_COUNT];
        let start = Cell::from_index(0)?;
        let mut prev = self.links[start.index()][1];
        let mut current = start;
        for slot in &mut order {
            *slot = current;
            let [a, b] = self.links[current.index()];
            let next = if a == prev { b } else { a };
            prev = current;
            current = next;
        }
        HamiltonianCycle::from_order(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::vec::Vec;

    #[test]
    fn strip_splits_cover_the_height() {
        for split in STRIP_SPLITS {
            assert_eq!(split.iter().sum::<usize>(), HEIGHT);
            assert!(split.iter().all(|&h| h >= 2));
            assert!(split.len() * STRIP_COUNT <= MAX_PIECES);
        }
    }

    #[test]
    fn comb_is_valid() {
        let comb = HamiltonianCycle::comb();
        assert!(comb.is_valid());
        assert!(comb.reversed().is_valid());
        assert_eq!(comb.cells().collect::<HashSet<_>>().len(), CELL_COUNT);
    }

    #[test]
    fn random_cycles_are_valid_and_varied() {
        let mut distinct = HashSet::new();
        let mut fallbacks = 0;
        for seed in 0..2_000u32 {
            let mut rng = Rng::from_seed([seed, 0xC1C1, 0, 7]);
            if Links::random(&mut rng.clone()).is_none() {
                fallbacks += 1;
            }
            let cycle = HamiltonianCycle::random(&mut rng);
            assert!(cycle.is_valid(), "seed {seed}");
            // Normalise the starting point so equal tours compare equal.
            let start = Cell::from_index(0).unwrap();
            let canonical: Vec<Cell> = (0..CELL_COUNT)
                .scan(start, |c, _| {
                    Some(core::mem::replace(c, cycle.successor(*c)))
                })
                .collect();
            distinct.insert(canonical);
        }
        assert_eq!(fallbacks, 0, "merging got stuck");
        assert!(
            distinct.len() > 200,
            "only {} distinct tours",
            distinct.len()
        );
    }

    #[test]
    fn distance_and_successor_agree() {
        let cycle = HamiltonianCycle::random(&mut Rng::from_seed([3, 1, 4, 1]));
        for a in Cell::all() {
            assert_eq!(cycle.distance(a, a), 0);
            assert_eq!(cycle.distance(a, cycle.successor(a)), 1);
            for b in Cell::all() {
                if a != b {
                    assert_eq!(cycle.distance(a, b) + cycle.distance(b, a), CELL_COUNT);
                }
            }
        }
    }

    #[test]
    fn from_order_rejects_invalid_tours() {
        let comb = HamiltonianCycle::comb();
        let mut order = comb.order;
        order.swap(5, 20);
        assert!(HamiltonianCycle::from_order(order).is_none());
        let mut repeated = comb.order;
        repeated[1] = repeated[0];
        assert!(HamiltonianCycle::from_order(repeated).is_none());
        assert_eq!(HamiltonianCycle::from_order(comb.order), Some(comb));
    }
}
