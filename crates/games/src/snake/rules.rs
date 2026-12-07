//! The rules of Snake: board state, move checking and move application.
//!
//! The rules know nothing about who is playing. A player inspects the
//! [`Board`] and submits a [`Direction`] to [`Board::step`], exactly like a
//! controller input; the board moves the snake, grows it, places new food and
//! reports what happened as an [`Event`].
//!
//! * Moving off the field or into the body loses. Moving into the cell the
//!   tail is leaving is allowed, as in the arcade game.
//! * Reversing straight into the neck counts as biting the body.
//! * Eating grows the snake by one and drops new food on a uniformly random
//!   empty cell.
//! * Filling every cell wins.
//! * Going [`STARVATION_TICKS`] moves without eating ends the game, a safety
//!   net so that a stalled player can never run forever.

use retro_engine::game::Outcome;
use retro_engine::geometry::Direction;
use retro_engine::rng::Rng;

use crate::snake::grid::{CELL_COUNT, Cell, CellSet, HEIGHT, WIDTH};

/// Length of the snake at the start of a game.
pub(crate) const START_LENGTH: usize = 3;

/// Moves allowed without eating before the game ends as stalled.
///
/// Generous: a player that simply walks a Hamiltonian cycle reaches any food
/// within `CELL_COUNT - 1` moves, so this only fires if a player is stuck.
pub(crate) const STARVATION_TICKS: u16 = 4 * CELL_COUNT as u16;

/// Row the snake starts on: the middle of the field.
const START_ROW: usize = HEIGHT / 2;

/// What a move in a given direction would do, without doing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MoveCheck {
    /// The head moves into an empty cell (or the cell the tail is leaving).
    Clear(Cell),
    /// The head moves onto the food.
    Eat(Cell),
    /// The move leaves the field.
    Wall,
    /// The move runs into the snake's own body.
    Body(Cell),
}

impl MoveCheck {
    /// Returns `true` if the move doesn't end the game by collision.
    #[cfg(test)]
    pub(crate) const fn is_safe(self) -> bool {
        matches!(self, Self::Clear(_) | Self::Eat(_))
    }

    /// The cell the head would enter, if it stays on the field.
    pub(crate) const fn target(self) -> Option<Cell> {
        match self {
            Self::Clear(cell) | Self::Eat(cell) | Self::Body(cell) => Some(cell),
            Self::Wall => None,
        }
    }
}

/// The result of applying one move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Event {
    /// The snake moved without eating.
    Moved,
    /// The snake ate and grew; new food has been placed.
    Ate,
    /// The snake ate the last food and now fills the field.
    Filled,
    /// The snake hit the edge of the field. The board is unchanged.
    HitWall,
    /// The snake bit itself. The board is unchanged.
    HitSelf,
    /// The snake moved, but has now gone [`STARVATION_TICKS`] moves without
    /// eating.
    Starved,
}

impl Event {
    /// How the game ended, if this event ends it.
    pub(crate) const fn outcome(self) -> Option<Outcome> {
        match self {
            Self::Moved | Self::Ate => None,
            Self::Filled => Some(Outcome::Won),
            Self::HitWall | Self::HitSelf => Some(Outcome::Lost),
            Self::Starved => Some(Outcome::Ended),
        }
    }
}

/// The complete state of a game of Snake.
///
/// The body is a ring buffer of cells: `ring[tail_slot]` is the tail and the
/// following `len - 1` slots (wrapping) run up to the head. Moving writes one
/// new head slot and advances the tail slot, so a move is O(1) whatever the
/// length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Board {
    ring: [Cell; CELL_COUNT],
    tail_slot: usize,
    len: usize,
    occupied: CellSet,
    heading: Direction,
    food: Option<Cell>,
    ticks_since_food: u16,
    foods_eaten: u16,
}

/// Advances a ring-buffer slot by `by`, wrapping at [`CELL_COUNT`]. Both
/// inputs are below `CELL_COUNT`, so one conditional subtraction suffices
/// (and avoids a software division on the Cortex-M0+).
const fn ring_add(slot: usize, by: usize) -> usize {
    let sum = slot + by;
    if sum >= CELL_COUNT {
        sum - CELL_COUNT
    } else {
        sum
    }
}

impl Board {
    /// Starts a new game: a snake of [`START_LENGTH`] lying horizontally
    /// across the centre, facing left or right at random, plus one food.
    pub(crate) fn new(rng: &mut Rng) -> Self {
        let heading = if rng.chance(1, 2) {
            Direction::Right
        } else {
            Direction::Left
        };
        // The head sits just past the centre line in the direction of travel,
        // so both starts are mirror images of each other.
        let centre = WIDTH / 2;
        let mut body = [Cell::default(); START_LENGTH];
        for (offset, slot) in body.iter_mut().enumerate() {
            let x = match heading {
                Direction::Left => centre - 1 + offset,
                _ => centre - offset,
            };
            // In range by construction: START_LENGTH < WIDTH / 2.
            *slot = Cell::at(x, START_ROW).unwrap_or_default();
        }
        let mut board = Self::from_body(&body).unwrap_or_else(Self::fallback);
        board.place_food(rng);
        board
    }

    /// Builds a board from an explicit body, listed head first, and a food
    /// cell. Returns `None` unless the body has at least two cells, no
    /// repeats, consecutive cells are orthogonal neighbours, and the food
    /// (if any) is off the body.
    ///
    /// The heading is the direction from the second cell to the head.
    /// Test-only: games always start from [`Board::new`].
    #[cfg(test)]
    pub(crate) fn from_parts(body_head_first: &[Cell], food: Option<Cell>) -> Option<Self> {
        let mut board = Self::from_body(body_head_first)?;
        if let Some(f) = food
            && board.occupied.contains(f)
        {
            return None;
        }
        board.food = food;
        Some(board)
    }

    fn from_body(body_head_first: &[Cell]) -> Option<Self> {
        let len = body_head_first.len();
        if !(2..=CELL_COUNT).contains(&len) {
            return None;
        }
        let mut ring = [Cell::default(); CELL_COUNT];
        let mut occupied = CellSet::EMPTY;
        // The ring stores tail first, so fill it in reverse.
        for (slot, &cell) in ring.iter_mut().zip(body_head_first.iter().rev()) {
            if occupied.contains(cell) {
                return None;
            }
            occupied.insert(cell);
            *slot = cell;
        }
        for pair in body_head_first.windows(2) {
            if pair[0].manhattan(pair[1]) != 1 {
                return None;
            }
        }
        let heading = Direction::between(body_head_first[1].point(), body_head_first[0].point())?;
        Some(Self {
            ring,
            tail_slot: 0,
            len,
            occupied,
            heading,
            food: None,
            ticks_since_food: 0,
            foods_eaten: 0,
        })
    }

    /// A minimal valid board, used only if construction from constants
    /// somehow fails (which the tests rule out).
    fn fallback() -> Self {
        let mut ring = [Cell::default(); CELL_COUNT];
        let mut occupied = CellSet::EMPTY;
        for (slot, index) in ring.iter_mut().zip(0..2) {
            *slot = Cell::from_index(index).unwrap_or_default();
            occupied.insert(*slot);
        }
        Self {
            ring,
            tail_slot: 0,
            len: 2,
            occupied,
            heading: Direction::Right,
            food: None,
            ticks_since_food: 0,
            foods_eaten: 0,
        }
    }

    /// Length of the snake in cells.
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` once the snake covers every cell.
    pub(crate) const fn is_full(&self) -> bool {
        self.len >= CELL_COUNT
    }

    /// The head cell.
    pub(crate) const fn head(&self) -> Cell {
        self.ring[ring_add(self.tail_slot, self.len - 1)]
    }

    /// The tail cell.
    pub(crate) const fn tail(&self) -> Cell {
        self.ring[self.tail_slot]
    }

    /// The neck: the body cell right behind the head. A snake always has at
    /// least two cells, so this is well defined; for a two-cell snake it is
    /// also the tail.
    const fn neck(&self) -> Cell {
        self.ring[ring_add(self.tail_slot, self.len - 2)]
    }

    /// The direction of the last move (or the starting direction).
    pub(crate) const fn heading(&self) -> Direction {
        self.heading
    }

    /// The food cell, or `None` once the field is full.
    pub(crate) const fn food(&self) -> Option<Cell> {
        self.food
    }

    /// Every cell covered by the snake.
    pub(crate) const fn occupied(&self) -> CellSet {
        self.occupied
    }

    /// Food eaten so far this game.
    pub(crate) const fn foods_eaten(&self) -> u16 {
        self.foods_eaten
    }

    /// Moves made since the snake last ate (or since the start).
    pub(crate) const fn ticks_since_food(&self) -> u16 {
        self.ticks_since_food
    }

    /// The body from head to tail.
    pub(crate) fn body(&self) -> impl DoubleEndedIterator<Item = Cell> + ExactSizeIterator + '_ {
        (0..self.len)
            .rev()
            .map(move |offset| self.ring[ring_add(self.tail_slot, offset)])
    }

    /// What moving the head in `dir` would do.
    pub(crate) fn check(&self, dir: Direction) -> MoveCheck {
        let Some(target) = self.head().neighbour(dir) else {
            return MoveCheck::Wall;
        };
        if self.food == Some(target) {
            // Food is never placed on the body, so this is always safe.
            MoveCheck::Eat(target)
        } else if target == self.neck() || (self.occupied.contains(target) && target != self.tail())
        {
            // Reversing into the neck is a bite even when the neck is also
            // the tail (a two-cell snake): the head can't pass through it.
            MoveCheck::Body(target)
        } else {
            // Either empty, or the tail (never the neck here), which moves
            // away this same tick because the snake isn't eating.
            MoveCheck::Clear(target)
        }
    }

    /// Applies one move. A colliding move leaves the board unchanged.
    /// `rng` is used only to place new food after eating.
    pub(crate) fn step(&mut self, dir: Direction, rng: &mut Rng) -> Event {
        match self.check(dir) {
            MoveCheck::Wall => Event::HitWall,
            MoveCheck::Body(_) => Event::HitSelf,
            MoveCheck::Clear(target) => {
                let tail = self.tail();
                self.occupied.remove(tail);
                self.tail_slot = ring_add(self.tail_slot, 1);
                self.push_head(target, dir);
                self.ticks_since_food = self.ticks_since_food.saturating_add(1);
                if self.ticks_since_food >= STARVATION_TICKS {
                    Event::Starved
                } else {
                    Event::Moved
                }
            }
            MoveCheck::Eat(target) => {
                self.len += 1;
                self.push_head(target, dir);
                self.foods_eaten = self.foods_eaten.saturating_add(1);
                self.ticks_since_food = 0;
                self.place_food(rng);
                if self.is_full() {
                    Event::Filled
                } else {
                    Event::Ate
                }
            }
        }
    }

    /// Writes `target` into the head slot. The caller has already made room
    /// (by advancing the tail or growing `len`), so `len <= CELL_COUNT`.
    fn push_head(&mut self, target: Cell, dir: Direction) {
        let slot = ring_add(self.tail_slot, self.len - 1);
        self.ring[slot] = target;
        self.occupied.insert(target);
        self.heading = dir;
    }

    /// Places food on a uniformly random empty cell, or clears it if the
    /// field is full.
    fn place_food(&mut self, rng: &mut Rng) {
        let free = self.occupied.complement();
        let count = free.len();
        self.food = if count == 0 {
            None
        } else {
            let pick = rng.index(count);
            Cell::all().filter(|&c| free.contains(c)).nth(pick)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn cell(x: usize, y: usize) -> Cell {
        Cell::at(x, y).unwrap()
    }

    fn rng() -> Rng {
        Rng::from_seed([1, 2, 3, 4])
    }

    /// A horizontal snake with its head at `(x, y)`, extending `len` cells
    /// in the direction opposite to `heading` (Left or Right).
    fn straight(x: usize, y: usize, len: usize, heading: Direction) -> Vec<Cell> {
        (0..len)
            .map(|i| match heading {
                Direction::Right => cell(x - i, y),
                Direction::Left => cell(x + i, y),
                Direction::Down => cell(x, y - i),
                Direction::Up => cell(x, y + i),
            })
            .collect()
    }

    #[test]
    fn new_game_is_centred_and_valid() {
        for seed in 0..64 {
            let board = Board::new(&mut Rng::from_seed([seed, 0, 0, 0]));
            assert_eq!(board.len(), START_LENGTH);
            assert_eq!(board.head().y(), START_ROW);
            assert!((3..=4).contains(&board.head().x()), "{:?}", board.head());
            let food = board.food().unwrap();
            assert!(!board.occupied().contains(food));
            assert_eq!(board.occupied().len(), START_LENGTH);
            assert!(board.check(board.heading()).is_safe());
            // The neck is directly behind the head.
            assert_eq!(
                board.check(board.heading().opposite()),
                MoveCheck::Body(board.body().nth(1).unwrap())
            );
        }
    }

    #[test]
    fn both_start_directions_occur() {
        let mut seen = [false; 2];
        for seed in 0..32 {
            let board = Board::new(&mut Rng::from_seed([seed, 1, 2, 3]));
            seen[usize::from(board.heading() == Direction::Right)] = true;
        }
        assert_eq!(seen, [true, true]);
    }

    #[test]
    fn two_cell_snake_cannot_reverse_into_its_neck() {
        // The neck is also the tail here, but reversing is still a bite.
        let mut board = Board::from_parts(&[cell(2, 2), cell(1, 2)], None).unwrap();
        let before = board.clone();
        assert_eq!(board.check(Direction::Left), MoveCheck::Body(cell(1, 2)));
        assert_eq!(board.step(Direction::Left, &mut rng()), Event::HitSelf);
        assert_eq!(board, before);
        // The other directions are open.
        for dir in [Direction::Right, Direction::Up, Direction::Down] {
            assert!(board.check(dir).is_safe(), "{dir:?}");
        }
    }

    #[test]
    fn from_parts_validates() {
        let body = [cell(2, 2), cell(1, 2), cell(0, 2)];
        assert!(Board::from_parts(&body, Some(cell(5, 0))).is_some());
        assert!(
            Board::from_parts(&body, Some(cell(1, 2))).is_none(),
            "food on body"
        );
        assert!(Board::from_parts(&body[..1], None).is_none(), "too short");
        assert!(
            Board::from_parts(&[cell(2, 2), cell(0, 2)], None).is_none(),
            "gap"
        );
        assert!(
            Board::from_parts(
                &[cell(0, 0), cell(1, 0), cell(1, 1), cell(0, 1), cell(0, 0)],
                None
            )
            .is_none(),
            "repeat"
        );
        let board = Board::from_parts(&body, None).unwrap();
        assert_eq!(board.heading(), Direction::Right);
        assert_eq!(board.head(), cell(2, 2));
        assert_eq!(board.tail(), cell(0, 2));
        assert_eq!(board.body().collect::<Vec<_>>(), body);
    }

    #[test]
    fn moving_shifts_the_whole_body() {
        let mut board =
            Board::from_parts(&[cell(2, 2), cell(1, 2), cell(0, 2)], Some(cell(7, 0))).unwrap();
        assert_eq!(board.step(Direction::Down, &mut rng()), Event::Moved);
        assert_eq!(
            board.body().collect::<Vec<_>>(),
            [cell(2, 3), cell(2, 2), cell(1, 2)]
        );
        assert_eq!(board.heading(), Direction::Down);
        assert!(!board.occupied().contains(cell(0, 2)));
        assert_eq!(board.ticks_since_food(), 1);
        assert_eq!(board.food(), Some(cell(7, 0)));
    }

    #[test]
    fn walls_on_every_border_lose_and_leave_the_board_unchanged() {
        let cases = [
            (straight(3, 0, 3, Direction::Up), Direction::Up),
            (straight(3, HEIGHT - 1, 3, Direction::Down), Direction::Down),
            (straight(0, 2, 3, Direction::Left), Direction::Left),
            (
                straight(WIDTH - 1, 2, 3, Direction::Right),
                Direction::Right,
            ),
        ];
        for (body, dir) in cases {
            let mut board = Board::from_parts(&body, None).unwrap();
            let before = board.clone();
            assert_eq!(board.check(dir), MoveCheck::Wall);
            let event = board.step(dir, &mut rng());
            assert_eq!(event, Event::HitWall);
            assert_eq!(event.outcome(), Some(Outcome::Lost));
            assert_eq!(board, before);
        }
    }

    #[test]
    fn every_edge_cell_blocks_exactly_its_outward_moves() {
        for head in Cell::all() {
            for dir in Direction::ALL {
                // A two-cell snake whose neck is not in `dir`.
                let Some(neck) = Direction::ALL
                    .into_iter()
                    .filter(|&d| d != dir)
                    .find_map(|d| head.neighbour(d))
                else {
                    continue;
                };
                let board = Board::from_parts(&[head, neck], None).unwrap();
                let check = board.check(dir);
                if head.neighbour(dir).is_none() {
                    assert_eq!(check, MoveCheck::Wall, "{head:?} {dir:?}");
                } else {
                    assert!(check.is_safe(), "{head:?} {dir:?}");
                }
            }
        }
    }

    #[test]
    fn reversing_into_the_neck_is_a_bite() {
        let mut board = Board::from_parts(&[cell(2, 2), cell(1, 2), cell(0, 2)], None).unwrap();
        assert_eq!(board.check(Direction::Left), MoveCheck::Body(cell(1, 2)));
        assert_eq!(board.step(Direction::Left, &mut rng()), Event::HitSelf);
    }

    #[test]
    fn biting_the_body_loses() {
        // A hook: head at (1,1) moving down hits (1,2), which isn't the tail.
        let body = [cell(1, 1), cell(2, 1), cell(2, 2), cell(1, 2), cell(0, 2)];
        let mut board = Board::from_parts(&body, None).unwrap();
        let before = board.clone();
        assert_eq!(board.step(Direction::Down, &mut rng()), Event::HitSelf);
        assert_eq!(board, before);
    }

    #[test]
    fn chasing_the_tail_is_allowed() {
        // A 2x2 loop: the head moves into the cell the tail is vacating.
        let body = [cell(0, 1), cell(1, 1), cell(1, 0), cell(0, 0)];
        let mut board = Board::from_parts(&body, Some(cell(5, 4))).unwrap();
        assert_eq!(board.check(Direction::Up), MoveCheck::Clear(cell(0, 0)));
        assert_eq!(board.step(Direction::Up, &mut rng()), Event::Moved);
        assert_eq!(board.head(), cell(0, 0));
        assert_eq!(board.tail(), cell(1, 0));
        assert_eq!(board.occupied().len(), 4);
        // Going round again keeps working indefinitely.
        for dir in [
            Direction::Right,
            Direction::Down,
            Direction::Left,
            Direction::Up,
        ] {
            assert_eq!(board.step(dir, &mut rng()), Event::Moved);
        }
    }

    #[test]
    fn eating_grows_scores_and_respawns_food_off_the_body() {
        let mut r = rng();
        for _ in 0..50 {
            let mut board =
                Board::from_parts(&[cell(2, 2), cell(1, 2), cell(0, 2)], Some(cell(3, 2))).unwrap();
            assert_eq!(board.check(Direction::Right), MoveCheck::Eat(cell(3, 2)));
            assert_eq!(board.step(Direction::Right, &mut r), Event::Ate);
            assert_eq!(board.len(), 4);
            assert_eq!(board.tail(), cell(0, 2), "tail stays put while growing");
            assert_eq!(board.foods_eaten(), 1);
            assert_eq!(board.ticks_since_food(), 0);
            let food = board.food().unwrap();
            assert!(!board.occupied().contains(food));
        }
    }

    #[test]
    fn food_placement_is_uniform_over_empty_cells() {
        let body = [cell(2, 2), cell(1, 2), cell(0, 2)];
        let base = Board::from_parts(&body, None).unwrap();
        let mut r = Rng::from_seed([5, 6, 7, 8]);
        let mut hits = [0u32; CELL_COUNT];
        let draws = 37_000;
        for _ in 0..draws {
            let mut board = base.clone();
            board.place_food(&mut r);
            hits[board.food().unwrap().index()] += 1;
        }
        for c in Cell::all() {
            let h = hits[c.index()];
            if base.occupied().contains(c) {
                assert_eq!(h, 0);
            } else {
                // 1000 expected per cell; allow about 5 sigma.
                assert!((840..1160).contains(&h), "{c:?}: {h}");
            }
        }
    }

    #[test]
    fn filling_the_field_wins() {
        // Boustrophedon snake covering all but the last cell of the bottom row.
        let mut path = Vec::new();
        for y in 0..HEIGHT {
            for i in 0..WIDTH {
                let x = if y % 2 == 0 { i } else { WIDTH - 1 - i };
                path.push(cell(x, y));
            }
        }
        let last = path.pop().unwrap();
        path.reverse();
        let mut board = Board::from_parts(&path, Some(last)).unwrap();
        let dir = Direction::between(board.head().point(), last.point()).unwrap();
        let event = board.step(dir, &mut rng());
        assert_eq!(event, Event::Filled);
        assert_eq!(event.outcome(), Some(Outcome::Won));
        assert!(board.is_full());
        assert_eq!(board.food(), None);
    }

    #[test]
    fn starvation_ends_the_game() {
        let body = [cell(0, 1), cell(1, 1), cell(1, 0), cell(0, 0)];
        let mut board = Board::from_parts(&body, Some(cell(5, 4))).unwrap();
        let lap = [
            Direction::Up,
            Direction::Right,
            Direction::Down,
            Direction::Left,
        ];
        let mut r = rng();
        for tick in 1..=STARVATION_TICKS {
            let event = board.step(lap[usize::from(tick - 1) % lap.len()], &mut r);
            if tick < STARVATION_TICKS {
                assert_eq!(event, Event::Moved, "tick {tick}");
            } else {
                assert_eq!(event, Event::Starved);
                assert_eq!(event.outcome(), Some(Outcome::Ended));
            }
        }
    }
}
