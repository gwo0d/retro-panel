//! Small grid primitives shared by the games.

/// A cell on a game grid. Signed so that "one step off the edge" is
/// representable and can be range-checked instead of wrapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Point {
    /// Column, increasing to the right.
    pub x: i16,
    /// Row, increasing downwards.
    pub y: i16,
}

impl Point {
    /// Creates a point.
    pub const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }

    /// The neighbouring cell in `dir`.
    #[must_use]
    pub const fn step(self, dir: Direction) -> Self {
        let (dx, dy) = dir.delta();
        Self::new(self.x + dx, self.y + dy)
    }

    /// Manhattan (taxicab) distance between two points.
    pub const fn manhattan(self, other: Self) -> u16 {
        self.x.abs_diff(other.x) + self.y.abs_diff(other.y)
    }

    /// Returns `true` if the point lies within a `width` × `height` grid
    /// anchored at the origin.
    pub const fn in_bounds(self, width: usize, height: usize) -> bool {
        self.x >= 0 && self.y >= 0 && (self.x as usize) < width && (self.y as usize) < height
    }
}

/// One of the four orthogonal directions on the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Towards row 0.
    Up,
    /// Towards higher rows.
    Down,
    /// Towards column 0.
    Left,
    /// Towards higher columns.
    Right,
}

impl Direction {
    /// All four directions, in a fixed order.
    pub const ALL: [Self; 4] = [Self::Up, Self::Right, Self::Down, Self::Left];

    /// The `(dx, dy)` unit step for this direction.
    pub const fn delta(self) -> (i16, i16) {
        match self {
            Self::Up => (0, -1),
            Self::Down => (0, 1),
            Self::Left => (-1, 0),
            Self::Right => (1, 0),
        }
    }

    /// The direction pointing the other way.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// The direction from `from` to an orthogonally adjacent `to`, or
    /// `None` if the two cells are not neighbours.
    pub fn between(from: Point, to: Point) -> Option<Self> {
        Self::ALL.into_iter().find(|&d| from.step(d) == to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_and_opposite_round_trip() {
        let p = Point::new(3, 2);
        for d in Direction::ALL {
            assert_eq!(p.step(d).step(d.opposite()), p);
            assert_eq!(Direction::between(p, p.step(d)), Some(d));
        }
        assert_eq!(Direction::between(p, Point::new(5, 5)), None);
    }

    #[test]
    fn bounds() {
        assert!(Point::new(0, 0).in_bounds(8, 5));
        assert!(Point::new(7, 4).in_bounds(8, 5));
        assert!(!Point::new(8, 4).in_bounds(8, 5));
        assert!(!Point::new(-1, 0).in_bounds(8, 5));
    }
}
