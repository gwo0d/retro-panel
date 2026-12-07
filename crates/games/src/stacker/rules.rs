//! The rules of Stacker: game state, controller actions, gravity, locking,
//! line clears, scoring and the end conditions.
//!
//! Nothing here decides *what* to do; [`Rules::step`] applies whatever
//! [`Action`] the player chose, exactly like a controller input.

use retro_engine::game::{Outcome, Status};
use retro_engine::rng::Rng;

use crate::stacker::board::{Board, Occupancy};
use crate::stacker::piece::{Bag, Piece, PieceKind};

/// Ticks the cleared rows flash before they collapse.
pub(crate) const CLEAR_FLASH_TICKS: u8 = 4;
/// Lines needed to go up one level.
pub(crate) const LINES_PER_LEVEL: u32 = 12;
/// Ticks per gravity row at level 0.
pub(crate) const START_GRAVITY_TICKS: u32 = 10;
/// Ticks per gravity row at the highest speed. There is no lock delay: a
/// gravity step that finds the piece resting locks it at once, so at this
/// speed a piece gets only a couple of inputs per row. Must be at least 2 so
/// that the tick on which a new piece appears (the AI spends it thinking)
/// never also moves it.
pub(crate) const MIN_GRAVITY_TICKS: u32 = 3;
const _: () = assert!(MIN_GRAVITY_TICKS >= 2 && START_GRAVITY_TICKS >= MIN_GRAVITY_TICKS);
/// Clearing this many lines wins the game.
pub(crate) const WIN_LINES: u32 = 150;
/// Safety cap: a game still running after this many ticks ends with
/// [`Outcome::Ended`]. Gravity guarantees progress, so in practice games
/// finish long before this.
pub(crate) const MAX_TICKS: u32 = 20_000;
/// Base points for clearing 0, 1, 2, 3 or 4 lines with one piece,
/// multiplied by `level + 1` (the classic table).
const LINE_POINTS: [u32; 5] = [0, 40, 100, 300, 1_200];
/// Points per row of soft drop.
const SOFT_DROP_POINTS: u32 = 1;
/// Points per row of hard drop.
const HARD_DROP_POINTS: u32 = 2;
/// Horizontal offsets tried, in order, when a rotation collides: in place,
/// then one cell left, then one cell right.
const KICKS: [i8; 3] = [0, -1, 1];

/// One controller input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Action {
    /// No input this tick.
    Idle,
    /// Rotate a quarter turn clockwise.
    RotateCw,
    /// Rotate a quarter turn anticlockwise.
    RotateCcw,
    /// Move one column left.
    Left,
    /// Move one column right.
    Right,
    /// Move one row down now; locks if the piece is resting.
    SoftDrop,
    /// Drop straight to the landing position and lock.
    HardDrop,
}

/// What the game is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// A piece is under control.
    Falling(Piece),
    /// Full rows (bitmask, bit `y` = row `y`) are flashing before they
    /// collapse; `ticks_left` counts down to the collapse.
    Clearing {
        /// Rows being cleared.
        rows: u8,
        /// Ticks until the rows collapse and the next piece spawns.
        ticks_left: u8,
    },
    /// The game has finished.
    Over(Outcome),
}

/// What the player is allowed to see: the settled stack, the falling piece,
/// the preview of the next piece and the speed (the gravity interval and how
/// far the current gravity period has run, as a person watching the piece's
/// rhythm would judge it). The rest of the bag is deliberately absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct View {
    /// The settled cells.
    pub(crate) occupancy: Occupancy,
    /// The piece under control.
    pub(crate) piece: Piece,
    /// The previewed next piece.
    pub(crate) next: PieceKind,
    /// Increments with every new piece, so a player can tell pieces apart.
    pub(crate) serial: u32,
    /// Ticks between gravity steps at the current level.
    pub(crate) gravity_interval: u32,
    /// Ticks since the piece last moved down (see [`gravity_step`]).
    pub(crate) gravity_timer: u32,
}

/// Rotates `piece` against `occupancy`, applying wall kicks. Returns the
/// rotated piece, or `None` if every kick position collides.
pub(crate) fn try_rotate(occupancy: Occupancy, piece: Piece, clockwise: bool) -> Option<Piece> {
    let turned = piece.rotated(clockwise);
    KICKS
        .iter()
        .map(|&dx| turned.shifted(dx, 0))
        .find(|&p| occupancy.fits(p))
}

/// Moves `piece` one column (`dx` = ±1) if the destination is free.
pub(crate) fn try_shift(occupancy: Occupancy, piece: Piece, dx: i8) -> Option<Piece> {
    let moved = piece.shifted(dx, 0);
    occupancy.fits(moved).then_some(moved)
}

/// The gravity half of a tick whose input was a rotate, a shift or nothing
/// (a drop input replaces it). Advances `timer`; once it reaches `interval`
/// the timer restarts and `piece` moves down a row. Returns where the piece
/// is now, or `None` if gravity was due but the piece is resting on
/// something: it then locks where it is, with no lock delay.
///
/// [`Rules`] and the AI share this function, so the AI's predictions of
/// where gravity carries a piece are exact.
pub(crate) fn gravity_step(
    occupancy: Occupancy,
    piece: Piece,
    timer: &mut u32,
    interval: u32,
) -> Option<Piece> {
    *timer = timer.saturating_add(1);
    if *timer < interval {
        return Some(piece);
    }
    *timer = 0;
    let lower = piece.shifted(0, 1);
    occupancy.fits(lower).then_some(lower)
}

/// The complete game state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rules {
    board: Board,
    phase: Phase,
    next: PieceKind,
    bag: Bag,
    score: u32,
    lines: u32,
    /// Ticks since the piece last moved down.
    gravity_timer: u32,
    serial: u32,
    ticks: u32,
    /// The last piece locked, for tests that check the AI's predictions.
    #[cfg(test)]
    last_lock: Option<Piece>,
}

impl Default for Rules {
    /// A fixed, playable starting position. [`Rules::new`] is the normal
    /// way to start a game.
    fn default() -> Self {
        Self {
            board: Board::default(),
            phase: Phase::Falling(Piece::spawn(PieceKind::I)),
            next: PieceKind::T,
            bag: Bag::default(),
            score: 0,
            lines: 0,
            gravity_timer: 0,
            serial: 0,
            ticks: 0,
            #[cfg(test)]
            last_lock: None,
        }
    }
}

impl Rules {
    /// A new game with the first two pieces drawn from a fresh bag.
    pub(crate) fn new(rng: &mut Rng) -> Self {
        let mut bag = Bag::default();
        let first = bag.draw(rng);
        let next = bag.draw(rng);
        Self {
            phase: Phase::Falling(Piece::spawn(first)),
            next,
            bag,
            ..Self::default()
        }
    }

    /// The settled cells.
    pub(crate) const fn board(&self) -> &Board {
        &self.board
    }

    /// The current phase.
    pub(crate) const fn phase(&self) -> Phase {
        self.phase
    }

    /// The previewed next piece.
    pub(crate) const fn next(&self) -> PieceKind {
        self.next
    }

    /// Points scored so far.
    pub(crate) const fn score(&self) -> u32 {
        self.score
    }

    /// Lines cleared so far.
    #[cfg(test)]
    pub(crate) const fn lines(&self) -> u32 {
        self.lines
    }

    /// Ticks played so far.
    #[cfg(test)]
    pub(crate) const fn ticks(&self) -> u32 {
        self.ticks
    }

    /// Current level: one per [`LINES_PER_LEVEL`] lines.
    pub(crate) const fn level(&self) -> u32 {
        self.lines / LINES_PER_LEVEL
    }

    /// Ticks between gravity steps at the current level.
    pub(crate) const fn gravity_interval(&self) -> u32 {
        let ticks = START_GRAVITY_TICKS.saturating_sub(self.level());
        if ticks < MIN_GRAVITY_TICKS {
            MIN_GRAVITY_TICKS
        } else {
            ticks
        }
    }

    /// What a player may see, or `None` when no piece is under control.
    pub(crate) fn view(&self) -> Option<View> {
        match self.phase {
            Phase::Falling(piece) => Some(View {
                occupancy: self.board.occupancy(),
                piece,
                next: self.next,
                serial: self.serial,
                gravity_interval: self.gravity_interval(),
                gravity_timer: self.gravity_timer,
            }),
            Phase::Clearing { .. } | Phase::Over(_) => None,
        }
    }

    /// The game's status.
    pub(crate) const fn status(&self) -> Status {
        match self.phase {
            Phase::Over(outcome) => Status::Over(outcome),
            Phase::Falling(_) | Phase::Clearing { .. } => Status::Running,
        }
    }

    /// Advances one tick: applies `action` (ignored unless a piece is under
    /// control), then gravity, locking, clearing and spawning as due.
    /// `rng` is only used to refill the bag.
    pub(crate) fn step(&mut self, action: Action, rng: &mut Rng) -> Status {
        if let Phase::Over(outcome) = self.phase {
            return Status::Over(outcome);
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks >= MAX_TICKS {
            self.phase = Phase::Over(Outcome::Ended);
            return self.status();
        }
        match self.phase {
            Phase::Falling(piece) => self.control(piece, action, rng),
            Phase::Clearing { rows, ticks_left } => {
                if ticks_left > 1 {
                    self.phase = Phase::Clearing {
                        rows,
                        ticks_left: ticks_left - 1,
                    };
                } else {
                    self.board.clear_rows(rows);
                    if self.lines >= WIN_LINES {
                        self.phase = Phase::Over(Outcome::Won);
                    } else {
                        self.spawn(rng);
                    }
                }
            }
            Phase::Over(_) => {}
        }
        self.status()
    }

    /// Applies `action` and gravity to the falling `piece`.
    fn control(&mut self, mut piece: Piece, action: Action, rng: &mut Rng) {
        let occupancy = self.board.occupancy();
        match action {
            Action::Idle => {}
            Action::RotateCw | Action::RotateCcw => {
                let clockwise = action == Action::RotateCw;
                if let Some(turned) = try_rotate(occupancy, piece, clockwise) {
                    piece = turned;
                }
            }
            Action::Left | Action::Right => {
                let dx = if action == Action::Left { -1 } else { 1 };
                if let Some(moved) = try_shift(occupancy, piece, dx) {
                    piece = moved;
                }
            }
            Action::SoftDrop => {
                let lower = piece.shifted(0, 1);
                if occupancy.fits(lower) {
                    // A soft drop replaces this tick's gravity step.
                    self.score = self.score.saturating_add(SOFT_DROP_POINTS);
                    self.gravity_timer = 0;
                    self.phase = Phase::Falling(lower);
                } else {
                    self.lock(piece, rng);
                }
                return;
            }
            Action::HardDrop => {
                let landed = occupancy.landing(piece);
                let rows = landed.y.abs_diff(piece.y) as u32;
                self.score = self.score.saturating_add(rows * HARD_DROP_POINTS);
                self.lock(landed, rng);
                return;
            }
        }

        let interval = self.gravity_interval();
        match gravity_step(occupancy, piece, &mut self.gravity_timer, interval) {
            Some(piece) => self.phase = Phase::Falling(piece),
            None => self.lock(piece, rng),
        }
    }

    /// Settles `piece`, then starts a line clear or spawns the next piece.
    fn lock(&mut self, piece: Piece, rng: &mut Rng) {
        #[cfg(test)]
        {
            self.last_lock = Some(piece);
        }
        if !self.board.lock(piece) {
            self.phase = Phase::Over(Outcome::Lost);
            return;
        }
        let full = self.board.occupancy().full_rows();
        if full == 0 {
            self.spawn(rng);
            return;
        }
        let cleared = full.count_ones();
        let base = LINE_POINTS.get(cleared as usize).copied().unwrap_or(0);
        self.score = self.score.saturating_add(base * (self.level() + 1));
        self.lines = self.lines.saturating_add(cleared);
        self.phase = Phase::Clearing {
            rows: full,
            ticks_left: CLEAR_FLASH_TICKS,
        };
    }

    /// Brings the previewed piece into play and draws a new preview. The
    /// game is lost if the new piece has no room.
    fn spawn(&mut self, rng: &mut Rng) {
        let piece = Piece::spawn(self.next);
        self.next = self.bag.draw(rng);
        self.serial = self.serial.wrapping_add(1);
        self.gravity_timer = 0;
        self.phase = if self.board.occupancy().fits(piece) {
            Phase::Falling(piece)
        } else {
            Phase::Over(Outcome::Lost)
        };
    }

    /// Test helper: takes the last piece locked (since the last call).
    #[cfg(test)]
    pub(crate) const fn take_last_lock(&mut self) -> Option<Piece> {
        self.last_lock.take()
    }

    /// Test helper: a game in an arbitrary position.
    #[cfg(test)]
    pub(crate) fn with_position(board: Board, piece: Piece, next: PieceKind, lines: u32) -> Self {
        Self {
            board,
            phase: Phase::Falling(piece),
            next,
            lines,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacker::board::{FULL_ROW, HEIGHT, WIDTH};

    fn rng() -> Rng {
        Rng::from_seed([11, 22, 33, 44])
    }

    fn falling(rules: &Rules) -> Piece {
        match rules.phase() {
            Phase::Falling(p) => p,
            other => panic!("expected a falling piece, got {other:?}"),
        }
    }

    /// A board whose bottom `rows` rows are full except for column `gap`.
    fn board_with_gap(rows: usize, gap: i8) -> Board {
        let mut masks = [0; HEIGHT];
        for mask in &mut masks[HEIGHT - rows..] {
            *mask = FULL_ROW & !(1 << gap);
        }
        Board::from_occupancy(Occupancy::from_rows(masks), PieceKind::J)
    }

    /// A board with the same `mask` in every row from `top` down.
    fn board_with_columns(mask: u8, top: usize) -> Board {
        let mut masks = [0; HEIGHT];
        for m in &mut masks[top..] {
            *m = mask;
        }
        Board::from_occupancy(Occupancy::from_rows(masks), PieceKind::L)
    }

    #[test]
    fn shifting_stops_at_both_walls() {
        let mut r = rng();
        let mut rules = Rules::with_position(
            Board::default(),
            Piece::spawn(PieceKind::O),
            PieceKind::T,
            0,
        );
        for _ in 0..WIDTH {
            rules.step(Action::Left, &mut r);
        }
        assert_eq!(falling(&rules).cells().iter().map(|c| c.0).min(), Some(0));
        for _ in 0..WIDTH {
            rules.step(Action::Right, &mut r);
        }
        assert_eq!(
            falling(&rules).cells().iter().map(|c| c.0).max(),
            Some(WIDTH as i8 - 1)
        );
    }

    #[test]
    fn rotation_kicks_off_the_wall() {
        let occ = Occupancy::default();
        // Vertical I against the right wall (box column 2 = board column 4).
        let vertical = Piece {
            kind: PieceKind::I,
            rotation: 1,
            x: 2,
            y: 2,
        };
        assert!(occ.fits(vertical));
        // Turning back to horizontal at x = 2 overhangs the right wall by
        // one cell, so the rotation kicks one column left.
        assert_eq!(try_rotate(occ, vertical, false).map(|p| p.x), Some(1));
        // Between two filled columns no kick can make room.
        let walled = Occupancy::from_rows([0b01010; HEIGHT]);
        let in_slot = Piece { x: 0, ..vertical };
        assert!(walled.fits(in_slot));
        assert_eq!(try_rotate(walled, in_slot, true), None);
        assert_eq!(try_rotate(walled, in_slot, false), None);
        // A T against the left wall pointing right needs a kick to turn.
        let t = Piece {
            kind: PieceKind::T,
            rotation: 1,
            x: -1,
            y: 3,
        };
        assert!(occ.fits(t));
        let turned = try_rotate(occ, t, true).expect("kick right");
        assert_eq!(turned.x, 0);
        assert!(occ.fits(turned));
    }

    #[test]
    fn gravity_moves_the_piece_down_on_schedule() {
        let mut r = rng();
        let mut rules = Rules::with_position(
            Board::default(),
            Piece::spawn(PieceKind::T),
            PieceKind::O,
            0,
        );
        let y0 = falling(&rules).y;
        for _ in 0..START_GRAVITY_TICKS - 1 {
            rules.step(Action::Idle, &mut r);
        }
        assert_eq!(falling(&rules).y, y0);
        rules.step(Action::Idle, &mut r);
        assert_eq!(falling(&rules).y, y0 + 1);
    }

    #[test]
    fn gravity_speeds_up_and_saturates() {
        let mut rules = Rules::default();
        assert_eq!(rules.gravity_interval(), START_GRAVITY_TICKS);
        rules.lines = LINES_PER_LEVEL;
        assert_eq!(rules.gravity_interval(), START_GRAVITY_TICKS - 1);
        rules.lines = LINES_PER_LEVEL * 1_000;
        assert_eq!(rules.gravity_interval(), MIN_GRAVITY_TICKS);
    }

    #[test]
    fn hard_drop_locks_and_spawns_the_preview() {
        let mut r = rng();
        let mut rules = Rules::with_position(
            Board::default(),
            Piece::spawn(PieceKind::O),
            PieceKind::S,
            0,
        );
        rules.step(Action::HardDrop, &mut r);
        assert_eq!(falling(&rules).kind, PieceKind::S);
        assert_eq!(rules.board().get(1, HEIGHT as i8 - 1), Some(PieceKind::O));
        assert_eq!(rules.board().get(2, HEIGHT as i8 - 2), Some(PieceKind::O));
        // The O enters with its lower half on row 0 and falls seven rows.
        assert_eq!(rules.score(), 7 * HARD_DROP_POINTS);
    }

    #[test]
    fn soft_drop_on_the_floor_locks() {
        let mut r = rng();
        let mut rules = Rules::with_position(
            Board::default(),
            Piece::spawn(PieceKind::O),
            PieceKind::S,
            0,
        );
        let mut steps = 0;
        while falling(&rules).kind == PieceKind::O {
            rules.step(Action::SoftDrop, &mut r);
            steps += 1;
            assert!(steps <= HEIGHT + 1, "soft drop never locked");
        }
        // Seven moves down, then one more to lock.
        assert_eq!(steps, HEIGHT);
        assert_eq!(rules.score(), 7 * SOFT_DROP_POINTS);
    }

    #[test]
    fn clearing_scores_flashes_then_collapses() {
        let mut r = rng();
        // Bottom four rows full except column 4: a vertical I there scores
        // four lines at once.
        let board = board_with_gap(4, 4);
        let vertical_i = Piece {
            kind: PieceKind::I,
            rotation: 1,
            x: 2,
            y: 0,
        };
        let mut rules = Rules::with_position(board, vertical_i, PieceKind::T, 0);
        rules.step(Action::HardDrop, &mut r);
        assert_eq!(rules.lines(), 4);
        assert_eq!(rules.score(), LINE_POINTS[4] + 4 * HARD_DROP_POINTS);
        assert_eq!(
            rules.phase(),
            Phase::Clearing {
                rows: 0b1111_0000,
                ticks_left: CLEAR_FLASH_TICKS
            }
        );
        for _ in 0..CLEAR_FLASH_TICKS {
            assert!(!matches!(rules.phase(), Phase::Falling(_)));
            rules.step(Action::Idle, &mut r);
        }
        assert_eq!(falling(&rules).kind, PieceKind::T);
        assert_eq!(rules.board().occupancy(), Occupancy::default());
    }

    #[test]
    fn line_points_scale_with_level() {
        let mut r = rng();
        let board = board_with_gap(1, 0);
        let vertical_i = Piece {
            kind: PieceKind::I,
            rotation: 1,
            x: -2,
            y: 0,
        };
        let mut rules = Rules::with_position(board, vertical_i, PieceKind::T, 2 * LINES_PER_LEVEL);
        let before = rules.score();
        rules.step(Action::HardDrop, &mut r);
        // Level 2 at the time of the clear: single line is worth 40 * 3.
        // The I lands with its bottom cell in the gap at row 7 (fall 4).
        assert_eq!(
            rules.score() - before,
            LINE_POINTS[1] * 3 + 4 * HARD_DROP_POINTS
        );
    }

    #[test]
    fn locking_above_the_top_loses() {
        let mut r = rng();
        // Column 4 filled from row 1 down; a vertical I in column 4 with
        // its bottom cell in row 0 cannot fall and sticks out of the top.
        let board = board_with_columns(0b10110, 1);
        let vertical_i = Piece {
            kind: PieceKind::I,
            rotation: 1,
            x: 2,
            y: -3,
        };
        let mut rules = Rules::with_position(board, vertical_i, PieceKind::T, 0);
        assert_eq!(
            rules.step(Action::HardDrop, &mut r),
            Status::Over(Outcome::Lost)
        );
        // Once over, further steps keep reporting the outcome.
        assert_eq!(
            rules.step(Action::Left, &mut r),
            Status::Over(Outcome::Lost)
        );
    }

    #[test]
    fn spawn_collision_loses() {
        let mut r = rng();
        // Column 2 filled top to bottom: the next T (which spawns over
        // columns 1-3) has no room, while the current O drops on the left.
        let board = board_with_columns(0b00100, 0);
        let o_left = Piece {
            kind: PieceKind::O,
            rotation: 0,
            x: 0,
            y: 0,
        };
        let mut rules = Rules::with_position(board, o_left, PieceKind::T, 0);
        assert_eq!(
            rules.step(Action::HardDrop, &mut r),
            Status::Over(Outcome::Lost)
        );
        assert_eq!(rules.board().get(0, HEIGHT as i8 - 1), Some(PieceKind::O));
    }

    #[test]
    fn reaching_the_line_target_wins() {
        let mut r = rng();
        let board = board_with_gap(1, 0);
        let vertical_i = Piece {
            kind: PieceKind::I,
            rotation: 1,
            x: -2,
            y: 0,
        };
        let mut rules = Rules::with_position(board, vertical_i, PieceKind::T, WIN_LINES - 1);
        rules.step(Action::HardDrop, &mut r);
        let mut status = Status::Running;
        for _ in 0..CLEAR_FLASH_TICKS {
            status = rules.step(Action::Idle, &mut r);
        }
        assert_eq!(status, Status::Over(Outcome::Won));
    }

    #[test]
    fn tick_cap_ends_the_game() {
        let mut r = rng();
        let mut rules = Rules::new(&mut r);
        rules.ticks = MAX_TICKS - 1;
        assert_eq!(
            rules.step(Action::Idle, &mut r),
            Status::Over(Outcome::Ended)
        );
    }

    #[test]
    fn view_hides_the_bag() {
        let mut r = rng();
        let rules = Rules::new(&mut r);
        let view = rules.view().expect("a piece is falling");
        assert_eq!(view.next, rules.next());
        assert_eq!(view.piece, falling(&rules));
        assert_eq!(view.gravity_interval, rules.gravity_interval());
        assert_eq!(view.gravity_timer, 0);
    }

    #[test]
    fn gravity_locks_a_resting_piece_without_delay() {
        let occ = Occupancy::default();
        let o = Piece::spawn(PieceKind::O);
        let mut timer = 0;
        assert_eq!(gravity_step(occ, o, &mut timer, 2), Some(o));
        assert_eq!(timer, 1);
        assert_eq!(gravity_step(occ, o, &mut timer, 2), Some(o.shifted(0, 1)));
        assert_eq!(timer, 0);
        let resting = occ.landing(o);
        timer = 1;
        assert_eq!(gravity_step(occ, resting, &mut timer, 2), None);
        assert_eq!(timer, 0);
        // Through the rules: a resting piece locks on the gravity tick.
        let mut r = rng();
        let mut rules = Rules::with_position(Board::default(), resting, PieceKind::T, 0);
        for _ in 0..START_GRAVITY_TICKS - 1 {
            rules.step(Action::Idle, &mut r);
            assert_eq!(falling(&rules), resting);
        }
        rules.step(Action::Idle, &mut r);
        assert_eq!(rules.take_last_lock(), Some(resting));
        assert_eq!(falling(&rules).kind, PieceKind::T);
    }
}
