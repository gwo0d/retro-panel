//! The Snake player: a Hamiltonian-cycle follower that takes safe shortcuts.
//!
//! # Strategy
//!
//! At the start of each game the player picks a random
//! [`HamiltonianCycle`] (see [`Player::new`]) and from then on reasons about cells by their
//! position along it. Measure every cell's cycle position *relative to the
//! tail* (the tail is 0, the cell after it 1, and so on). The player keeps
//! one invariant:
//!
//! > Walking the body from tail to head, relative positions strictly
//! > increase.
//!
//! While it holds, every body cell sits at or before the head in that order,
//! so the head's cycle successor is either empty or the tail, which is about
//! to move. Following the cycle can therefore never crash, whatever the
//! snake's length.
//!
//! A *shortcut* is a move to a neighbour further ahead on the cycle than the
//! successor. It keeps the invariant as long as it doesn't jump past the
//! tail, i.e. its forward cycle distance from the head is at most the
//! head-to-tail distance (equality is moving into the tail's cell, which is
//! legal because food is never on the body, so the tail moves away). The
//! player also never jumps past the food, so each move brings the food at
//! least one step closer along the cycle and every food is reached within
//! `CELL_COUNT - 1` moves.
//!
//! Among the moves that pass both tests the player prefers the one with the
//! shortest real path to the food through currently free cells, like a
//! human steering for it. Between moves with equally short paths it weighs
//! cycle progress, a preference for going straight, and random jitter
//! scaled by a per-game "temperament", so games differ. Because every allowed
//! move still makes cycle progress, this choice can never cost safety or
//! the per-food bound. When the snake is short almost every move is allowed,
//! so it heads straight for the food; as it grows the allowed shortcuts
//! shrink and it settles into the cycle, which is what lets it fill the
//! field.
//!
//! A fixed cycle sometimes forbids the obvious move (the food lies just
//! past a cell the cycle reaches late). The player then *re-plans*: it tries a few fresh random cycles on which the
//! body is also ordered and switches to one that allows a more direct move.
//! Safety only depends on the invariant holding for whichever cycle is
//! current, so switching costs nothing in safety. A switch must also leave
//! the food closer along the new cycle than it was along the old one, so
//! the per-food bound survives. Long bodies rarely fit a fresh cycle, so
//! re-planning fades out naturally as the snake grows.
//!
//! The player sees only what is on screen: the board and the food.
//!
//! If the invariant is ever found broken (impossible from a normal start,
//! but the test-only `Board::from_parts` can build arbitrary positions) the
//! player falls back to a survival heuristic: the safe move with the most
//! reachable space.

use retro_engine::geometry::Direction;
use retro_engine::rng::Rng;

use crate::snake::cycle::HamiltonianCycle;
use crate::snake::grid::{CELL_COUNT, Cell, CellSet};
use crate::snake::rules::{Board, MoveCheck};

/// Cost of each step on the shortest free path from the new head to the
/// food. Exceeds the largest possible sum of the other terms, so it always
/// decides first.
const PATH_STEP_COST: u32 = 64;
/// Cost of each cycle step a move leaves between the head and the food.
const CYCLE_STEP_COST: u32 = 1;
/// Cost of changing direction, so the snake prefers smooth runs.
const TURN_COST: u32 = 3;
/// Largest per-game temperament: the maximum random jitter added to a
/// move's cost.
const MAX_TEMPERAMENT: u32 = 12;
/// Random cycles the player considers at the start of a game.
const CYCLE_CANDIDATES: usize = 12;
/// Fresh cycles tried per re-planning attempt. This bounds the worst-case
/// work per tick: each candidate costs one cycle generation (about 1.3 µs
/// on a desktop host; budget a few hundred microseconds on the RP2040).
const REPLAN_CANDIDATES: usize = 8;
/// Path length charged when the food can't be reached from a move's target
/// through free cells: worse than any real path.
const UNREACHABLE_STEPS: u32 = CELL_COUNT as u32;

// The path term must dominate: the other terms together stay below one step.
const _: () =
    assert!((CELL_COUNT as u32) * CYCLE_STEP_COST + TURN_COST + MAX_TEMPERAMENT < PATH_STEP_COST);

/// Why the player chose a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Plan {
    /// The next cell along the cycle.
    Follow,
    /// A safe jump ahead along the cycle towards the food.
    Shortcut,
    /// The cycle invariant didn't hold; the most spacious safe move.
    Survive,
}

/// A move and the reason for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Decision {
    /// The direction to steer.
    pub(crate) direction: Direction,
    /// Which part of the strategy produced it.
    pub(crate) plan: Plan,
    /// `true` if the player switched to a new cycle to make this move.
    pub(crate) replanned: bool,
}

/// The AI player for one game.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Player {
    cycle: HamiltonianCycle,
    temperament: u32,
}

impl Player {
    /// Prepares a player for the game on `board`: picks a cycle and a
    /// random temperament.
    ///
    /// The player draws [`CYCLE_CANDIDATES`] random cycles, orients each so
    /// the starting body satisfies the invariant, and keeps the one on which
    /// the body is most tightly packed (head closest to the tail along the
    /// cycle), breaking ties by the cycle distance to the food. A tight
    /// start leaves no free cells stranded behind the head, so the snake can
    /// go straight for its first meals.
    ///
    /// Any body of length 3 or less satisfies the invariant in at least one
    /// of the two directions of travel (for three cells: the middle cell
    /// must come before the head, and reversing the cycle swaps that order),
    /// so a fresh game always starts in cycle mode.
    pub(crate) fn new(board: &Board, rng: &mut Rng) -> Self {
        let mut best: Option<(usize, HamiltonianCycle)> = None;
        for _ in 0..CYCLE_CANDIDATES {
            let Some(cycle) = oriented(HamiltonianCycle::random(rng), board) else {
                continue;
            };
            let spread = cycle.distance(board.tail(), board.head());
            let to_food = board.food().map_or(0, |f| cycle.distance(board.head(), f));
            let score = spread * CELL_COUNT + to_food;
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score < *best_score)
            {
                best = Some((score, cycle));
            }
        }
        Self {
            // Only a hand-built board can make every candidate fail; the
            // player then starts in survival mode.
            cycle: best.map(|(_, cycle)| cycle).unwrap_or_default(),
            temperament: rng.below(MAX_TEMPERAMENT + 1),
        }
    }

    /// The cycle this player is following.
    #[cfg(test)]
    pub(crate) const fn cycle(&self) -> &HamiltonianCycle {
        &self.cycle
    }

    /// Returns `true` if the body is ordered along the cycle, which
    /// guarantees the player can never crash.
    pub(crate) fn invariant_holds(&self, board: &Board) -> bool {
        is_ordered(&self.cycle, board)
    }

    /// Chooses the next move. `rng` supplies tie-break jitter and, when
    /// re-planning, fresh candidate cycles; it never affects the board.
    ///
    /// Re-planning: if the current cycle forbids every move along a
    /// shortest path to the food, the player tries up to
    /// [`REPLAN_CANDIDATES`] fresh cycles that the body is also ordered on,
    /// and switches to the first that allows a strictly more direct move
    /// while still leaving the food fewer cycle steps away than it is now.
    /// The new cycle satisfies the invariant before and after the move, so
    /// safety is unaffected, and the cycle distance to the food still drops
    /// on every move, so the per-food bound holds too.
    pub(crate) fn decide(&mut self, board: &Board, rng: &mut Rng) -> Decision {
        if !self.invariant_holds(board) {
            return survive(board);
        }
        let moves = MoveOptions::new(board);
        let Some(mut best) = self.cycle_move(&self.cycle, board, &moves, rng) else {
            return survive(board);
        };
        if best.path > moves.shortest_path {
            // Food distance along the current cycle before moving. Every move
            // must leave the food strictly closer than this, on whichever
            // cycle is current afterwards, so a food is still reached within
            // CELL_COUNT - 1 moves even across switches.
            let food_distance = board
                .food()
                .map_or(0, |f| self.cycle.distance(board.head(), f) as u32);
            for _ in 0..REPLAN_CANDIDATES {
                let Some(cycle) = oriented(HamiltonianCycle::random(rng), board) else {
                    continue;
                };
                let Some(mut candidate) = self.cycle_move(&cycle, board, &moves, rng) else {
                    continue;
                };
                if candidate.path < best.path && candidate.left_to_food < food_distance {
                    candidate.decision.replanned = true;
                    self.cycle = cycle;
                    best = candidate;
                    if best.path == moves.shortest_path {
                        break;
                    }
                }
            }
        }
        best.decision
    }

    /// The best move that keeps the invariant on `cycle`, or `None` if
    /// there is none (impossible while the invariant holds, as the cycle
    /// successor always qualifies).
    fn cycle_move(
        &self,
        cycle: &HamiltonianCycle,
        board: &Board,
        moves: &MoveOptions,
        rng: &mut Rng,
    ) -> Option<Scored> {
        let head = board.head();
        let to_tail = cycle.distance(head, board.tail());
        // With no food on the field (only once it is full) just follow.
        let to_food = board.food().map_or(1, |f| cycle.distance(head, f));
        let reach = to_tail.min(to_food);

        let mut best: Option<Scored> = None;
        for option in moves.safe() {
            let ahead = cycle.distance(head, option.target);
            if ahead == 0 || ahead > reach {
                continue;
            }
            let left_to_food = (to_food - ahead) as u32;
            let turning = if option.direction == board.heading() {
                0
            } else {
                TURN_COST
            };
            let jitter = rng.below(self.temperament + 1);
            let cost =
                option.path * PATH_STEP_COST + left_to_food * CYCLE_STEP_COST + turning + jitter;
            if best.is_none_or(|b| cost < b.cost) {
                let plan = if ahead == 1 {
                    Plan::Follow
                } else {
                    Plan::Shortcut
                };
                best = Some(Scored {
                    cost,
                    path: option.path,
                    left_to_food,
                    decision: Decision {
                        direction: option.direction,
                        plan,
                        replanned: false,
                    },
                });
            }
        }
        best
    }
}

/// A candidate move with its ranking.
#[derive(Clone, Copy)]
struct Scored {
    cost: u32,
    path: u32,
    /// Cycle steps from the move's target to the food.
    left_to_food: u32,
    decision: Decision,
}

/// One safe move and the facts about it that don't depend on the cycle.
#[derive(Clone, Copy)]
struct MoveOption {
    direction: Direction,
    target: Cell,
    /// Shortest free path from `target` to the food.
    path: u32,
}

/// The safe moves from the current position, computed once per decision so
/// that evaluating several cycles costs no extra path searches.
struct MoveOptions {
    options: [Option<MoveOption>; 4],
    /// The shortest food path over all safe moves.
    shortest_path: u32,
}

impl MoveOptions {
    fn new(board: &Board) -> Self {
        let mut options = [None; 4];
        let mut shortest_path = UNREACHABLE_STEPS;
        for (slot, direction) in options.iter_mut().zip(Direction::ALL) {
            let check = board.check(direction);
            let (MoveCheck::Clear(target) | MoveCheck::Eat(target)) = check else {
                continue;
            };
            let path = board.food().map_or(0, |food| {
                path_length(target, food, free_after(board, check)).unwrap_or(UNREACHABLE_STEPS)
            });
            shortest_path = shortest_path.min(path);
            *slot = Some(MoveOption {
                direction,
                target,
                path,
            });
        }
        Self {
            options,
            shortest_path,
        }
    }

    fn safe(&self) -> impl Iterator<Item = MoveOption> + '_ {
        self.options.iter().flatten().copied()
    }
}

/// `cycle` or its reverse, whichever the body is ordered on, or `None` if
/// neither is.
fn oriented(cycle: HamiltonianCycle, board: &Board) -> Option<HamiltonianCycle> {
    if is_ordered(&cycle, board) {
        return Some(cycle);
    }
    let reversed = cycle.reversed();
    is_ordered(&reversed, board).then_some(reversed)
}

/// Returns `true` if, walking from head to tail, cycle positions relative
/// to the tail strictly decrease.
///
/// A two-cell snake whose tail is the head's cycle successor is excluded
/// too: its tail is also its neck, and the rules forbid reversing into the
/// neck, so it could not follow the cycle. (For longer snakes the tail is
/// never the neck, so moving onto it is always legal.)
fn is_ordered(cycle: &HamiltonianCycle, board: &Board) -> bool {
    let tail = board.tail();
    let mut previous = CELL_COUNT;
    for cell in board.body() {
        let position = cycle.distance(tail, cell);
        if position >= previous {
            return false;
        }
        previous = position;
    }
    board.len() > 2 || cycle.successor(board.head()) != tail
}

/// The cells free once the head has made the move `check` describes,
/// approximately: the head's new cell is counted as free (paths start
/// there) and the tail's cell is freed unless the move eats. The body is
/// treated as static after that, which is exact for the next move and
/// conservative beyond it.
fn free_after(board: &Board, check: MoveCheck) -> CellSet {
    let mut free = board.occupied().complement();
    if matches!(check, MoveCheck::Clear(_)) {
        free.insert(board.tail());
    }
    if let Some(target) = check.target() {
        free.insert(target);
    }
    free
}

/// Length of the shortest path from `from` to `to` through `free` cells, or
/// `None` if there is none. `from` counts as free.
fn path_length(from: Cell, to: Cell, free: CellSet) -> Option<u32> {
    let mut reached = CellSet::single(from);
    // Each round adds at least one cell or stops, so CELL_COUNT rounds
    // always suffice.
    for steps in 0..CELL_COUNT as u32 {
        if reached.contains(to) {
            return Some(steps);
        }
        let next = reached.dilate().intersection(free);
        if next == reached {
            return None;
        }
        reached = next;
    }
    None
}

/// The safe move leading to the most reachable free space, or straight on
/// if every move collides.
fn survive(board: &Board) -> Decision {
    let mut best: Option<(usize, Direction)> = None;
    for direction in Direction::ALL {
        let check = board.check(direction);
        let (MoveCheck::Clear(target) | MoveCheck::Eat(target)) = check else {
            continue;
        };
        let space = CellSet::flood(target, free_after(board, check)).len();
        if best.is_none_or(|(best_space, _)| space > best_space) {
            best = Some((space, direction));
        }
    }
    Decision {
        direction: best.map_or(board.heading(), |(_, d)| d),
        plan: Plan::Survive,
        replanned: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snake::rules::{Event, START_LENGTH};

    fn cell(x: usize, y: usize) -> Cell {
        Cell::at(x, y).unwrap()
    }

    #[test]
    fn fresh_games_always_start_ordered() {
        for seed in 0..500 {
            let mut rng = Rng::from_seed([seed, 9, 9, 9]);
            let board = Board::new(&mut rng);
            let player = Player::new(&board, &mut rng);
            assert!(player.invariant_holds(&board), "seed {seed}");
            assert!(player.cycle().is_valid());
            assert!(player.temperament <= MAX_TEMPERAMENT);
            assert_eq!(board.len(), START_LENGTH);
        }
    }

    #[test]
    fn eats_adjacent_food_whenever_the_cycle_allows() {
        let food = cell(4, 2);
        let board = Board::from_parts(&[cell(3, 2), cell(2, 2), cell(1, 2)], Some(food)).unwrap();
        let mut rng = Rng::from_seed([1, 1, 1, 1]);
        let mut checked = 0;
        for _ in 0..200 {
            let mut player = Player::new(&board, &mut rng);
            let cycle = player.cycle().clone();
            // Only when the food isn't behind the tail in cycle order.
            if cycle.distance(board.head(), food) <= cycle.distance(board.head(), board.tail()) {
                let decision = player.decide(&board, &mut rng);
                assert_eq!(decision.direction, Direction::Right, "{decision:?}");
                checked += 1;
            }
        }
        assert!(checked > 50, "{checked}");
    }

    #[test]
    fn short_snakes_usually_close_in_on_food() {
        let food = cell(6, 2);
        let board = Board::from_parts(&[cell(3, 2), cell(2, 2), cell(1, 2)], Some(food)).unwrap();
        let mut rng = Rng::from_seed([2, 2, 2, 2]);
        let trials = 200;
        let closer = (0..trials)
            .filter(|_| {
                let mut player = Player::new(&board, &mut rng);
                let decision = player.decide(&board, &mut rng);
                let target = board.head().neighbour(decision.direction).unwrap();
                target.manhattan(food) < board.head().manhattan(food)
            })
            .count();
        // Some cycles put the food behind the tail, forcing a detour; most
        // don't.
        assert!(closer * 20 >= trials * 17, "{closer}/{trials}");
    }

    #[test]
    fn survival_mode_avoids_dead_ends() {
        // Head at (1,0) with the body curling round below it: left leads into
        // the one-cell pocket at (0,0), right leads into open space.
        let body = [cell(1, 0), cell(1, 1), cell(0, 1), cell(0, 2)];
        let board = Board::from_parts(&body, None).unwrap();
        let decision = survive(&board);
        assert_eq!(decision.plan, Plan::Survive);
        assert_eq!(decision.direction, Direction::Right);
    }

    #[test]
    fn survival_mode_with_no_way_out_goes_straight() {
        // Head in the top-left corner, boxed in by its own body.
        let body = [cell(0, 0), cell(1, 0), cell(1, 1), cell(0, 1), cell(0, 2)];
        let board = Board::from_parts(&body, None).unwrap();
        let decision = survive(&board);
        assert_eq!(decision.direction, board.heading());
        assert!(!board.check(decision.direction).is_safe());
    }

    #[test]
    fn two_cell_snake_never_plans_to_reverse() {
        let board = Board::from_parts(&[cell(2, 2), cell(1, 2)], Some(cell(6, 0))).unwrap();
        let mut rng = Rng::from_seed([3, 1, 4, 1]);
        let mut wrapped = 0;
        for _ in 0..500 {
            let cycle = HamiltonianCycle::random(&mut rng);
            // A cycle running head -> tail would need a reversal to follow;
            // it must count as unordered, and its reverse as ordered.
            for cycle in [cycle.reversed(), cycle] {
                if cycle.successor(board.head()) == board.tail() {
                    wrapped += 1;
                    assert!(!is_ordered(&cycle, &board));
                    assert!(is_ordered(&cycle.reversed(), &board));
                }
            }
        }
        assert!(wrapped > 0, "no cycle used the head-tail edge");
        for _ in 0..200 {
            let mut player = Player::new(&board, &mut rng);
            assert!(player.invariant_holds(&board));
            let decision = player.decide(&board, &mut rng);
            assert_ne!(decision.plan, Plan::Survive);
            assert_ne!(decision.direction, board.heading().opposite());
            assert!(board.check(decision.direction).is_safe());
        }
    }

    #[test]
    fn never_leaves_cycle_mode_and_never_crashes() {
        for seed in 0..100 {
            let mut rng = Rng::from_seed([seed, 42, 0, 1]);
            let mut board = Board::new(&mut rng);
            let mut player = Player::new(&board, &mut rng);
            for _ in 0..5_000 {
                assert!(player.invariant_holds(&board), "seed {seed}");
                let decision = player.decide(&board, &mut rng);
                assert_ne!(decision.plan, Plan::Survive, "seed {seed}");
                assert!(board.check(decision.direction).is_safe(), "seed {seed}");
                // Measured on the cycle the move was planned on, which is
                // the player's cycle after deciding.
                assert!(player.invariant_holds(&board), "seed {seed}");
                let before = board
                    .food()
                    .map(|f| player.cycle().distance(board.head(), f));
                let event = board.step(decision.direction, &mut rng);
                if event == Event::Moved {
                    // Every non-eating move brings the food closer along the cycle.
                    let after = board
                        .food()
                        .map(|f| player.cycle().distance(board.head(), f));
                    assert!(after < before, "seed {seed}");
                }
                if event.outcome().is_some() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn path_length_goes_around_walls() {
        let a = Cell::at(0, 0).unwrap();
        let b = Cell::at(2, 0).unwrap();
        let mut free = CellSet::FULL;
        assert_eq!(path_length(a, b, free), Some(2));
        assert_eq!(path_length(a, a, free), Some(0));
        // Wall at (1,0) and (1,1): detour via row 2.
        free.remove(Cell::at(1, 0).unwrap());
        free.remove(Cell::at(1, 1).unwrap());
        assert_eq!(path_length(a, b, free), Some(6));
        // Seal it completely.
        for y in 2..crate::snake::grid::HEIGHT {
            free.remove(Cell::at(1, y).unwrap());
        }
        assert_eq!(path_length(a, b, free), None);
    }
}
