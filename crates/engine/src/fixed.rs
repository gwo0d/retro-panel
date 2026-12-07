//! Q8 fixed point: signed integers with 8 bits of fraction, so that
//! [`ONE`] (256) is one panel cell.
//!
//! Games whose objects move by fractions of a cell per tick (a ball at a
//! shallow angle, say) keep positions and velocities in this format and use
//! integer arithmetic only, which is exact, deterministic and cheap on the
//! Cortex-M0+ (no FPU). Positions are measured from the top-left corner of
//! cell `(0, 0)`: cell `c` spans `c * ONE..(c + 1) * ONE`, and its centre is
//! at [`cell_centre(c)`](cell_centre).
//!
//! Always go through [`SHIFT`], [`ONE`], [`to_cell`] and friends rather than
//! writing literal `8`s or `256`s, so the precision is defined in one place.

/// Bits of fraction.
pub const SHIFT: u32 = 8;
/// One cell.
pub const ONE: i32 = 1 << SHIFT;
/// Half a cell: the offset from a cell's edge to its centre.
pub const HALF: i32 = ONE / 2;

/// The cell containing coordinate `q`. Rounds towards negative infinity, so
/// coordinates just left of (or above) cell 0 map to cell −1.
#[inline]
#[must_use]
pub const fn to_cell(q: i32) -> i32 {
    q >> SHIFT
}

/// The coordinate of the centre of `cell`.
#[inline]
#[must_use]
pub const fn cell_centre(cell: i32) -> i32 {
    cell * ONE + HALF
}

/// The product of two Q8 values, in Q8 (rounded towards negative infinity).
/// Also scales a plain integer by a Q8 factor: `mul(n, f)` is `n × f / ONE`.
#[inline]
#[must_use]
pub const fn mul(a: i32, b: i32) -> i32 {
    (a * b) >> SHIFT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_agree() {
        assert_eq!(ONE, 256);
        assert_eq!(HALF * 2, ONE);
    }

    #[test]
    fn to_cell_floors() {
        assert_eq!(to_cell(0), 0);
        assert_eq!(to_cell(ONE - 1), 0);
        assert_eq!(to_cell(ONE), 1);
        assert_eq!(to_cell(-1), -1);
        assert_eq!(to_cell(-ONE), -1);
        assert_eq!(to_cell(-ONE - 1), -2);
    }

    #[test]
    fn cell_centre_round_trips() {
        for cell in -3..10 {
            assert_eq!(to_cell(cell_centre(cell)), cell);
            assert_eq!(cell_centre(cell) - cell * ONE, HALF);
        }
    }

    #[test]
    fn mul_scales() {
        assert_eq!(mul(ONE, ONE), ONE);
        assert_eq!(mul(HALF, HALF), ONE / 4);
        assert_eq!(mul(50, 96), 18); // 4800 / 256, floored
        assert_eq!(mul(-ONE, HALF), -HALF);
        assert_eq!(mul(-1, 1), -1);
    }
}
