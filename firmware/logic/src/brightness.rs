//! Stepping through the user brightness levels.

/// Cycles through a fixed, non-empty list of brightness levels.
///
/// The list itself is a board decision (see the firmware's `board` module);
/// this type only remembers which entry is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrightnessSelector {
    levels: &'static [u8],
    index: usize,
}

impl BrightnessSelector {
    /// Brightness used if `levels` is empty, so a misconfiguration still
    /// gives a visible but safe panel.
    pub const FALLBACK: u8 = 64;

    /// Starts at `levels[initial]` (clamped to the last level).
    pub const fn new(levels: &'static [u8], initial: usize) -> Self {
        let index = if levels.is_empty() {
            0
        } else if initial < levels.len() {
            initial
        } else {
            levels.len() - 1
        };
        Self { levels, index }
    }

    /// The selected brightness (255 = full).
    pub fn level(&self) -> u8 {
        self.levels
            .get(self.index)
            .copied()
            .unwrap_or(Self::FALLBACK)
    }

    /// The selected entry's position in the list.
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Selects the next level, wrapping to the first, and returns it.
    pub fn advance(&mut self) -> u8 {
        self.index = match self.levels.len() {
            0 => 0,
            n => (self.index + 1) % n,
        };
        self.level()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static LEVELS: [u8; 3] = [10, 100, 255];

    #[test]
    fn cycles_and_wraps() {
        let mut b = BrightnessSelector::new(&LEVELS, 1);
        assert_eq!(b.level(), 100);
        assert_eq!(b.advance(), 255);
        assert_eq!(b.advance(), 10);
        assert_eq!(b.index(), 0);
    }

    #[test]
    fn initial_is_clamped() {
        assert_eq!(BrightnessSelector::new(&LEVELS, 99).level(), 255);
    }

    #[test]
    fn empty_list_is_safe() {
        let mut b = BrightnessSelector::new(&[], 3);
        assert_eq!(b.level(), BrightnessSelector::FALLBACK);
        assert_eq!(b.advance(), BrightnessSelector::FALLBACK);
    }
}
