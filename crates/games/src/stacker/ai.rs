//! The Stacker player: a placement search with one piece of lookahead,
//! driven through the controller one input per tick.
//!
//! # Deciding
//!
//! When a new piece appears the player spends one tick "thinking" (the piece
//! hangs at the spawn point, as a person's reaction time would leave it).
//! It enumerates every final placement it can reach with the controller
//! from where the piece is now: each target rotation × target column,
//! reached by rotating first and then shifting, then dropping straight down;
//! plus *tucks*, where the piece is soft-dropped onto the stack and slid one
//! column sideways under an overhang. For each placement it also tries every
//! placement of the previewed next piece and keeps the best, scoring the
//! result with Pierre Dellacherie's linear heuristic, using the feature set
//! and weights published by Islam El-Ashi (2011):
//!
//! | feature | meaning |
//! |---|---|
//! | landing height | how high the piece settles |
//! | eroded cells | lines cleared × the piece's own cells in them |
//! | row transitions | filled/empty changes along each row, walls filled |
//! | column transitions | filled/empty changes down each column, floor filled |
//! | holes | empty cells with a filled cell somewhere above |
//! | cumulative wells | for each well, 1 + 2 + … + depth |
//!
//! Everything is integer arithmetic on an 8-byte bitboard (the RP2040 has
//! no FPU). The work per search is bounded by the fixed loops: at most 4
//! rotations × 7 columns × (1 + 2 tucks) placements per piece, squared for
//! the lookahead; modelling gravity only prunes that set. In host test
//! games the worst single search made a few hundred board evaluations and a
//! few thousand bitmask collision tests, an estimated 2–3 ms on a 125 MHz
//! Cortex-M0+. It runs once per piece (and again only if a plan becomes
//! unreachable), never on every tick.
//!
//! A small random bonus is added to each candidate so that near-equal
//! choices vary from game to game.
//!
//! # Playing
//!
//! The plan (target rotation, target column, optional tuck and drop style)
//! is stored and executed one input per tick: rotate until the rotation
//! matches, shift until the column matches, then soft-drop row by row (or,
//! on some pieces, hard-drop); a tuck soft-drops onto the stack, slides,
//! then drops. Before every input the player re-checks that the plan is
//! still reachable from where gravity has carried the piece; if not, it
//! searches again from the current position. Because of that check, every
//! rotate or shift it emits is legal at the moment it is applied.
//!
//! # Gravity
//!
//! The rules run gravity after every rotate, shift or idle input and lock a
//! piece the moment gravity finds it resting, with no lock delay. At high
//! levels a piece falls a row every three ticks, so a plan that needs several
//! sideways moves across the top of the stack can be cut short. The player
//! therefore runs the same gravity clock (visible to a player as the falling
//! rhythm, see [`View`]) while it simulates its inputs, and treats a target
//! as reachable only if the piece gets there before gravity locks it. The
//! thinking tick counts too: it is an idle input, so gravity runs during it.
//!
//! The player sees only a [`View`]: the stack, the falling piece and the
//! preview. It never sees the bag.

use retro_engine::rng::Rng;

use crate::stacker::board::{FULL_ROW, HEIGHT, Occupancy, WIDTH};
use crate::stacker::piece::{Piece, ROTATIONS};
use crate::stacker::rules::{Action, View, gravity_step, try_rotate, try_shift};

// Feature weights, ×100 so the search stays in integers. They start from
// El-Ashi's published values (tuned for a 10 × 20 well) and were
// re-tuned by coordinate descent for this 5 × 8 well, maximising lines
// cleared over 300 seeded games and validated on 1 000 others: the short
// well rewards keeping the surface smooth (row transitions) and holes free
// a little more, and landing height and column transitions a little less.

/// Weight per unit of landing height: the sum of the piece's four cell
/// heights above the floor (El-Ashi: −4.50 per row, i.e. −113 here).
const W_LANDING_HEIGHT: i32 = -81;
/// Weight per eroded cell (El-Ashi: +3.42).
const W_ERODED_CELLS: i32 = 342;
/// Weight per row transition (El-Ashi: −3.22).
const W_ROW_TRANSITIONS: i32 = -386;
/// Weight per column transition (El-Ashi: −9.35).
const W_COLUMN_TRANSITIONS: i32 = -748;
/// Weight per hole (El-Ashi: −7.90).
const W_HOLES: i32 = -948;
/// Weight per unit of cumulative well depth (El-Ashi: −3.39).
const W_WELLS: i32 = -339;
/// Score of a placement that ends the game. Far below any survivable
/// score, but still finite so the player picks *something* when every
/// option is fatal.
const DEATH: i32 = -10_000_000;
/// Upper bound (inclusive) of the random bonus added to each first-piece
/// candidate. About a quarter of one row transition: enough to break ties
/// and near-ties, too little to override a real difference.
const TIE_BREAK_NOISE: u32 = 100;
/// Chance (numerator, denominator) that a piece is hard-dropped once
/// aligned instead of soft-dropped row by row.
const HARD_DROP_CHANCE: (u32, u32) = (1, 4);
/// Leftmost rotation-box column worth trying: every piece has a cell at
/// box column 2 or less, so further left can never fit.
const MIN_TARGET_X: i8 = -2;
/// Rightmost rotation-box column worth trying.
const MAX_TARGET_X: i8 = WIDTH as i8 - 1;

/// A chosen placement and how to finish it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    /// Target rotation state.
    rotation: u8,
    /// Target rotation-box column.
    x: i8,
    /// Optional tuck: once the piece rests on the stack, shift it this many
    /// columns (−1, 0 or +1) to slide it under an overhang.
    slide: i8,
    /// Hard-drop once aligned (otherwise soft-drop).
    hard_drop: bool,
}

/// The rules' gravity clock, as the player models it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gravity {
    /// Ticks between gravity steps.
    interval: u32,
    /// Ticks since the piece last moved down.
    timer: u32,
}

impl Gravity {
    /// The clock as it stands in `view`.
    const fn of(view: &View) -> Self {
        Self {
            interval: view.gravity_interval,
            timer: view.gravity_timer,
        }
    }

    /// The clock of a freshly spawned piece.
    const fn fresh(interval: u32) -> Self {
        Self { interval, timer: 0 }
    }

    /// The gravity half of a tick whose input was a rotate, a shift or
    /// nothing, exactly as the rules apply it. Returns where the piece is
    /// afterwards, or `None` if gravity locked it.
    fn tick(&mut self, occupancy: Occupancy, piece: Piece) -> Option<Piece> {
        gravity_step(occupancy, piece, &mut self.timer, self.interval)
    }
}

/// The AI player. Holds only its own plan; the game state comes in through
/// a [`View`] each tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Player {
    /// Serial number of the piece the plan belongs to.
    serial: Option<u32>,
    plan: Option<Plan>,
    /// The plan's tuck has been made; only the drop remains.
    slid: bool,
    /// Where the current plan should lock the piece, as predicted when the
    /// plan was made. Tests compare it with where the piece really locks.
    #[cfg(test)]
    expected: Option<Piece>,
}

impl Player {
    /// Chooses this tick's controller input.
    pub(crate) fn decide(&mut self, view: &View, rng: &mut Rng) -> Action {
        if self.serial != Some(view.serial) {
            // New piece: think for one tick, as a person would. That tick is
            // an idle input, so plan from where gravity will have left the
            // piece when the first real input lands.
            self.serial = Some(view.serial);
            self.slid = false;
            let mut gravity = Gravity::of(view);
            self.plan = None;
            if let Some(piece) = gravity.tick(view.occupancy, view.piece) {
                let thought = View {
                    piece,
                    gravity_timer: gravity.timer,
                    ..*view
                };
                let plan = search(&thought, rng);
                self.plan = Some(plan);
                #[cfg(test)]
                self.note_expected_lock(&thought, plan);
            }
            return Action::Idle;
        }
        let plan = match self.plan {
            Some(plan)
                if self.slid
                    || reach(view.occupancy, view.piece, plan, Gravity::of(view)).is_some() =>
            {
                plan
            }
            // No plan (gravity locked the piece while thinking), or the
            // target is out of reach from here: plan again.
            _ => {
                let plan = search(view, rng);
                self.plan = Some(plan);
                self.slid = false;
                #[cfg(test)]
                self.note_expected_lock(view, plan);
                plan
            }
        };
        self.next_input(view.occupancy, view.piece, plan)
    }

    /// Records where `plan`, chosen from `view`, should lock the piece.
    #[cfg(test)]
    fn note_expected_lock(&mut self, view: &View, plan: Plan) {
        self.expected = reach(view.occupancy, view.piece, plan, Gravity::of(view));
    }

    /// Where the current plan should lock the piece (see `expected`).
    #[cfg(test)]
    pub(crate) const fn expected_lock(&self) -> Option<Piece> {
        self.expected
    }

    /// The input that moves `piece` one step along `plan`: rotate, shift,
    /// then (for a tuck) soft-drop onto the stack and slide, then drop.
    fn next_input(&mut self, occupancy: Occupancy, piece: Piece, plan: Plan) -> Action {
        if !self.slid {
            if piece.rotation != plan.rotation {
                return if rotate_clockwise(piece.rotation, plan.rotation) {
                    Action::RotateCw
                } else {
                    Action::RotateCcw
                };
            }
            if piece.x != plan.x {
                return if piece.x < plan.x {
                    Action::Right
                } else {
                    Action::Left
                };
            }
            if plan.slide != 0 {
                if occupancy.fits(piece.shifted(0, 1)) {
                    return Action::SoftDrop;
                }
                // Resting on the stack: the gravity timer was reset when the
                // piece arrived here, so this input lands before the lock.
                self.slid = true;
                return if plan.slide < 0 {
                    Action::Left
                } else {
                    Action::Right
                };
            }
        }
        if plan.hard_drop {
            Action::HardDrop
        } else {
            Action::SoftDrop
        }
    }
}

/// Whether to turn clockwise to get from `from` to `to` (the shorter way;
/// clockwise for a half turn).
const fn rotate_clockwise(from: u8, to: u8) -> bool {
    (to + ROTATIONS - from) % ROTATIONS != ROTATIONS - 1
}

/// Simulates the rotate-then-shift inputs [`Player::next_input`] would give,
/// with gravity running after each one as the rules apply it, and returns
/// the aligned piece (before dropping). `None` if some input on the way
/// would be blocked, or if gravity would lock the piece before it is aligned.
fn align(
    occupancy: Occupancy,
    mut piece: Piece,
    plan: Plan,
    mut gravity: Gravity,
) -> Option<Piece> {
    // At most a half turn, then at most the span of target columns. The
    // bounds make the loops finite whatever the inputs.
    for _ in 0..ROTATIONS / 2 {
        if piece.rotation == plan.rotation {
            break;
        }
        let clockwise = rotate_clockwise(piece.rotation, plan.rotation);
        piece = try_rotate(occupancy, piece, clockwise)?;
        piece = gravity.tick(occupancy, piece)?;
    }
    if piece.rotation != plan.rotation {
        return None;
    }
    for _ in 0..=(MAX_TARGET_X - MIN_TARGET_X) {
        if piece.x == plan.x {
            return Some(piece);
        }
        let dx = if piece.x < plan.x { 1 } else { -1 };
        piece = try_shift(occupancy, piece, dx)?;
        piece = gravity.tick(occupancy, piece)?;
    }
    (piece.x == plan.x).then_some(piece)
}

/// Where `plan` settles `piece`, or `None` if it can't be carried out from
/// here with the gravity clock at `gravity`.
///
/// After alignment only drop and slide inputs remain. A successful soft
/// drop replaces that tick's gravity step, and the player slides only once
/// the piece rests on the stack (the shift is applied before that tick's
/// gravity), so neither can be cut short by a lock.
fn reach(occupancy: Occupancy, piece: Piece, plan: Plan, gravity: Gravity) -> Option<Piece> {
    let rest = occupancy.landing(align(occupancy, piece, plan, gravity)?);
    if plan.slide == 0 {
        return Some(rest);
    }
    let slid = try_shift(occupancy, rest, plan.slide)?;
    Some(occupancy.landing(slid))
}

/// Whether `piece` could have dropped straight down into place from row
/// `from_y`: then a tuck to it adds nothing new.
fn open_from_above(occupancy: Occupancy, piece: Piece, from_y: i8) -> bool {
    let mut p = piece;
    // Bounded by the board height plus the rows above it.
    for _ in 0..HEIGHT + 4 {
        if p.y <= from_y {
            return true;
        }
        p = p.shifted(0, -1);
        if !occupancy.fits(p) {
            return false;
        }
    }
    true
}

/// Finds the best reachable placement for the falling piece, looking one
/// piece ahead.
fn search(view: &View, rng: &mut Rng) -> Plan {
    let spawn_next = Piece::spawn(view.next);
    let mut best: Option<(i32, Plan)> = None;
    for_each_placement(
        view.occupancy,
        view.piece,
        Gravity::of(view),
        |plan, landed| {
            let score = match settle(view.occupancy, landed) {
                Some((local, after)) if after.fits(spawn_next) => {
                    local.saturating_add(best_followup(after, spawn_next, view.gravity_interval))
                }
                _ => DEATH,
            };
            let score = score.saturating_add(rng.below(TIE_BREAK_NOISE + 1) as i32);
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, plan));
            }
        },
    );
    let hard_drop = rng.chance(HARD_DROP_CHANCE.0, HARD_DROP_CHANCE.1);
    // Dropping where the piece is always counts as reachable, so `best` is
    // only `None` for a piece that already overlaps the stack; dropping in
    // place is then as good as anything.
    let fallback = Plan {
        rotation: view.piece.rotation,
        x: view.piece.x,
        slide: 0,
        hard_drop,
    };
    best.map_or(fallback, |(_, plan)| Plan { hard_drop, ..plan })
}

/// The best score over every placement of the freshly spawned `piece` on
/// `occupancy`, or [`DEATH`] if every placement ends the game. Gravity is
/// modelled at `interval` (the current level's; a line clear on the way may
/// make the real one a tick faster), including the thinking tick.
fn best_followup(occupancy: Occupancy, piece: Piece, interval: u32) -> i32 {
    let mut gravity = Gravity::fresh(interval);
    let Some(piece) = gravity.tick(occupancy, piece) else {
        return DEATH;
    };
    let mut best = DEATH;
    for_each_placement(occupancy, piece, gravity, |_, landed| {
        if let Some((local, after)) = settle(occupancy, landed) {
            best = best.max(local.saturating_add(evaluate(after)));
        }
    });
    best
}

/// Calls `visit(plan, landed_piece)` for every distinct placement reachable
/// from `piece` before gravity locks it: each rotation and column dropped
/// straight down, plus tucks one column sideways under an overhang. Plans
/// passed here always have `hard_drop == false`.
fn for_each_placement(
    occupancy: Occupancy,
    piece: Piece,
    gravity: Gravity,
    mut visit: impl FnMut(Plan, Piece),
) {
    for rotation in 0..piece.kind.distinct_rotations() {
        for x in MIN_TARGET_X..=MAX_TARGET_X {
            let plan = Plan {
                rotation,
                x,
                slide: 0,
                hard_drop: false,
            };
            let Some(aligned) = align(occupancy, piece, plan, gravity) else {
                continue;
            };
            let rest = occupancy.landing(aligned);
            visit(plan, rest);
            for slide in [-1, 1] {
                if let Some(tucked) = try_shift(occupancy, rest, slide)
                    && !open_from_above(occupancy, tucked, aligned.y)
                {
                    visit(Plan { slide, ..plan }, occupancy.landing(tucked));
                }
            }
        }
    }
}

/// Locks `landed` into `occupancy` and clears full rows. Returns the
/// placement's own score (landing height and eroded cells) and the
/// resulting grid, or `None` if the piece would stick out of the top.
fn settle(occupancy: Occupancy, landed: Piece) -> Option<(i32, Occupancy)> {
    let cells = landed.cells();
    if cells.iter().any(|&(_, y)| y < 0) {
        return None;
    }
    let filled = occupancy.with_piece(landed);
    let full = filled.full_rows();
    let own_cells_cleared = cells.iter().filter(|&&(_, y)| full & (1 << y) != 0).count();
    let eroded = full.count_ones() as i32 * own_cells_cleared as i32;
    let landing_height: i32 = cells
        .iter()
        .map(|&(_, y)| HEIGHT as i32 - i32::from(y))
        .sum();
    let local = W_LANDING_HEIGHT * landing_height + W_ERODED_CELLS * eroded;
    Some((local, filled.without_rows(full)))
}

/// Board features, measured on a settled grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Features {
    row_transitions: u32,
    column_transitions: u32,
    holes: u32,
    wells: u32,
}

impl Features {
    fn measure(occupancy: Occupancy) -> Self {
        let rows = occupancy.rows();
        let mut f = Self::default();
        // Cells with something filled above them (for holes).
        let mut covered = 0u8;
        // Well depth per column, valid where `prev_wells` has the bit set.
        let mut well_depth = [0u32; WIDTH];
        let mut prev_wells = 0u8;
        // Column transitions are not counted between the sky and the top
        // row (El-Ashi's convention), so the top row starts as its own
        // "row above".
        let mut above = rows[0];
        for &row in rows {
            // Row transitions with both walls counted as filled: put a 1 on
            // each side of the row and count bit changes between neighbours.
            let walled = (u16::from(row) << 1) | 1 | (1 << (WIDTH + 1));
            f.row_transitions += ((walled ^ (walled >> 1)) & ((1 << (WIDTH + 1)) - 1)).count_ones();
            f.column_transitions += (row ^ above).count_ones();
            f.holes += (!row & covered & FULL_ROW).count_ones();
            covered |= row;
            // A well cell is empty with both neighbours filled (or walls).
            let left_filled = (row << 1) | 1;
            let right_filled = (row >> 1) | (1 << (WIDTH - 1));
            let wells = !row & left_filled & right_filled & FULL_ROW;
            // Visit only the (rare) well cells; a cell continues the well
            // above it if that cell was a well cell too.
            let mut pending = wells;
            while pending != 0 {
                let x = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                if let Some(depth) = well_depth.get_mut(x) {
                    *depth = if prev_wells & (1 << x) != 0 {
                        *depth + 1
                    } else {
                        1
                    };
                    f.wells += *depth;
                }
            }
            prev_wells = wells;
            above = row;
        }
        // The floor counts as filled.
        f.column_transitions += (!above & FULL_ROW).count_ones();
        f
    }
}

/// Heuristic value of a settled grid (higher is better).
fn evaluate(occupancy: Occupancy) -> i32 {
    let f = Features::measure(occupancy);
    W_ROW_TRANSITIONS * f.row_transitions as i32
        + W_COLUMN_TRANSITIONS * f.column_transitions as i32
        + W_HOLES * f.holes as i32
        + W_WELLS * f.wells as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacker::piece::PieceKind;

    fn occ(rows: [u8; HEIGHT]) -> Occupancy {
        Occupancy::from_rows(rows)
    }

    #[test]
    fn empty_board_features() {
        let f = Features::measure(Occupancy::default());
        // Each empty row has two transitions (wall-empty, empty-wall).
        assert_eq!(f.row_transitions, 2 * HEIGHT as u32);
        // Each column meets the floor once.
        assert_eq!(f.column_transitions, WIDTH as u32);
        assert_eq!(f.holes, 0);
        assert_eq!(f.wells, 0);
    }

    #[test]
    fn holes_and_wells_are_counted() {
        let mut rows = [0; HEIGHT];
        rows[5] = 0b00010; // Covers (1, 6) and (1, 7).
        rows[6] = 0b11100;
        rows[7] = 0b11101;
        let f = Features::measure(occ(rows));
        // (1, 6) and (1, 7) are covered by (1, 5); (0, 6) is not covered.
        assert_eq!(f.holes, 2);
        // Column 0 is a well (wall on the left, column 1 filled) at row 5:
        // depth 1. Row 6, column 0: right neighbour empty, so not a well.
        // Row 7, column 1: filled both sides: depth 1.
        assert_eq!(f.wells, 2);
    }

    #[test]
    fn rotation_direction_is_the_short_way() {
        assert!(rotate_clockwise(0, 1));
        assert!(!rotate_clockwise(0, 3));
        assert!(rotate_clockwise(1, 3));
        assert!(!rotate_clockwise(2, 1));
    }

    #[test]
    fn route_reaches_every_column_on_an_empty_board() {
        let o = Piece::spawn(PieceKind::O);
        let mut count = 0;
        for_each_placement(Occupancy::default(), o, Gravity::fresh(10), |_, landed| {
            assert!(Occupancy::default().fits(landed));
            count += 1;
        });
        assert_eq!(count, WIDTH - 1);
        let mut count = 0;
        for_each_placement(
            Occupancy::default(),
            Piece::spawn(PieceKind::T),
            Gravity::fresh(10),
            |_, _| {
                count += 1;
            },
        );
        // Flat T: 3 columns in each of two orientations; upright: 4 each.
        assert_eq!(count, 3 + 4 + 3 + 4);
    }

    #[test]
    fn takes_the_obvious_line_clear() {
        // Bottom row missing only column 4; a vertical I there clears it.
        let mut rows = [0; HEIGHT];
        rows[HEIGHT - 1] = 0b01111;
        rows[HEIGHT - 2] = 0b01111;
        rows[HEIGHT - 3] = 0b01111;
        rows[HEIGHT - 4] = 0b01111;
        let view = View {
            occupancy: occ(rows),
            piece: Piece::spawn(PieceKind::I),
            next: PieceKind::O,
            serial: 1,
            gravity_interval: 10,
            gravity_timer: 0,
        };
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        let plan = search(&view, &mut rng);
        let landed =
            reach(view.occupancy, view.piece, plan, Gravity::of(&view)).expect("reachable");
        assert!(landed.cells().iter().all(|&(x, _)| x == WIDTH as i8 - 1));
    }

    #[test]
    fn plan_is_executed_one_legal_input_at_a_time() {
        let view = View {
            occupancy: Occupancy::default(),
            piece: Piece::spawn(PieceKind::L),
            next: PieceKind::S,
            serial: 7,
            gravity_interval: 10,
            gravity_timer: 0,
        };
        let mut rng = Rng::from_seed([5, 6, 7, 8]);
        let mut player = Player::default();
        assert_eq!(player.decide(&view, &mut rng), Action::Idle);
        let mut v = view;
        for _ in 0..10 {
            let action = player.decide(&v, &mut rng);
            let moved = match action {
                Action::RotateCw => try_rotate(v.occupancy, v.piece, true),
                Action::RotateCcw => try_rotate(v.occupancy, v.piece, false),
                Action::Left => try_shift(v.occupancy, v.piece, -1),
                Action::Right => try_shift(v.occupancy, v.piece, 1),
                Action::SoftDrop | Action::HardDrop => return,
                Action::Idle => panic!("idle after thinking"),
            };
            v.piece = moved.expect("player chose a blocked input");
        }
        panic!("player never dropped");
    }

    #[test]
    fn fast_gravity_rules_out_targets_the_piece_cannot_reach_in_time() {
        // A column-1 stub starting just below the spawn rows: a piece moving
        // left over it is fine while gravity is slow, but with gravity due
        // on the first input it drops onto the stub and locks there.
        let mut rows = [0; HEIGHT];
        for row in &mut rows[1..] {
            *row = 0b00010;
        }
        let o = occ(rows);
        let piece = Piece::spawn(PieceKind::O);
        let count = |gravity| {
            let mut n = 0;
            for_each_placement(o, piece, gravity, |_, _| n += 1);
            n
        };
        let slow = count(Gravity::fresh(100));
        let fast = count(Gravity {
            interval: 3,
            timer: 2,
        });
        assert!(
            fast < slow,
            "fast gravity should cut off targets: {fast} vs {slow}"
        );
    }

    #[test]
    fn gravity_model_matches_the_rules() {
        let o = Occupancy::default();
        let mut gravity = Gravity {
            interval: 3,
            timer: 1,
        };
        let mut timer = 1;
        let mut piece = Piece::spawn(PieceKind::T);
        for _ in 0..10 {
            let modelled = gravity.tick(o, piece);
            let real = gravity_step(o, piece, &mut timer, 3);
            assert_eq!(modelled, real);
            assert_eq!(gravity.timer, timer);
            match real {
                Some(p) => piece = p,
                None => break,
            }
        }
    }

    #[test]
    fn avoids_creating_a_hole_when_it_can() {
        // Flat floor with a one-wide notch at column 0: an L lying with its
        // foot down fills it cleanly (and so does an upright L clearing the
        // row); most other placements leave a hole.
        let mut rows = [0; HEIGHT];
        rows[HEIGHT - 1] = 0b11110;
        let o = occ(rows);
        let view = View {
            occupancy: o,
            piece: Piece::spawn(PieceKind::L),
            next: PieceKind::O,
            serial: 1,
            gravity_interval: 10,
            gravity_timer: 0,
        };
        let mut rng = Rng::from_seed([9, 9, 9, 9]);
        let plan = search(&view, &mut rng);
        let landed = reach(o, view.piece, plan, Gravity::of(&view)).expect("reachable");
        let (_, after) = settle(o, landed).expect("on board");
        assert_eq!(Features::measure(after).holes, 0);
    }
}
