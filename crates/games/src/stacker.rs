//! Stacker: the falling-block stacking puzzle, played by an AI.
//!
//! The well is the whole portrait canvas, 5 columns × 8 rows. The seven
//! one-sided tetrominoes arrive from a 7-bag and slide in from above the top
//! edge; a dim ghost marks where the falling piece would land, and the next
//! piece is previewed by a softly pulsing pixel in the top-right corner, in
//! that piece's colour. Full rows flash white before they collapse. Gravity
//! speeds up every 12 lines; the game is won at 150 lines and lost when a
//! piece cannot enter or locks sticking out of the top.
//!
//! The code is split into private submodules:
//!
//! * `piece`: shapes, rotation tables, the 7-bag;
//! * `board`: the settled cells and bitboard collision;
//! * `rules`: state, controller actions, gravity, scoring, game over;
//! * `ai`: the player, which only sees what is on screen.

mod ai;
mod board;
mod piece;
mod rules;

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::color::Rgbw;
use retro_engine::game::{Game, Status};
use retro_engine::rng::Rng;

use crate::stacker::ai::Player;
use crate::stacker::board::{HEIGHT, WIDTH};
use crate::stacker::piece::{Piece, PieceKind};
use crate::stacker::rules::{Action, Phase, Rules};

/// Milliseconds per tick: one controller input per tick.
const TICK_MS: u32 = 90;

/// Brightness of settled cells relative to the falling piece (of 255), so
/// the piece under control stands out.
const STACK_LEVEL: u8 = 150;
/// Brightness of the landing-position ghost (of 255).
const GHOST_LEVEL: u8 = 26;
/// Dimmest and brightest level of the next-piece indicator (of 255).
const PREVIEW_LEVELS: (u8, u8) = (30, 110);
/// Period of the next-piece indicator's pulse.
const PREVIEW_PULSE_MS: u64 = 1_600;
/// White-LED level of clearing rows on their bright and dim flash ticks.
const FLASH_LEVELS: (u8, u8) = (170, 50);
/// Canvas cell used for the next-piece indicator (top-right corner).
const PREVIEW_CELL: (i8, i8) = (WIDTH as i8 - 1, 0);

/// The design colour of each piece type: saturated, distinct hues at
/// moderate brightness.
const fn piece_color(kind: PieceKind) -> Rgbw {
    match kind {
        PieceKind::I => Rgbw::rgb(0, 150, 170),
        PieceKind::O => Rgbw::rgb(180, 140, 0),
        PieceKind::T => Rgbw::rgb(130, 0, 180),
        PieceKind::S => Rgbw::rgb(0, 180, 20),
        PieceKind::Z => Rgbw::rgb(200, 0, 10),
        PieceKind::J => Rgbw::rgb(0, 40, 210),
        PieceKind::L => Rgbw::rgb(210, 70, 0),
    }
}

/// The Stacker game: rules plus the AI that plays them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stacker {
    rules: Rules,
    player: Player,
}

impl Stacker {
    /// Lines cleared in the current game.
    #[cfg(test)]
    const fn lines(&self) -> u32 {
        self.rules.lines()
    }

    /// Ticks played in the current game.
    #[cfg(test)]
    const fn ticks(&self) -> u32 {
        self.rules.ticks()
    }

    fn draw_cell(canvas: &mut Canvas<'_>, x: i8, y: i8, color: Rgbw) {
        canvas.set(i32::from(x), i32::from(y), color);
    }

    fn draw_piece(canvas: &mut Canvas<'_>, piece: Piece, color: Rgbw) {
        for (x, y) in piece.cells() {
            Self::draw_cell(canvas, x, y, color);
        }
    }

    /// Pulse level for the next-piece indicator: a triangle wave between
    /// the two [`PREVIEW_LEVELS`].
    fn preview_level(now_ms: u64) -> u8 {
        let (lo, hi) = PREVIEW_LEVELS;
        let half = PREVIEW_PULSE_MS / 2;
        let t = now_ms % PREVIEW_PULSE_MS;
        let ramp = if t < half { t } else { PREVIEW_PULSE_MS - t };
        lo + (u64::from(hi - lo) * ramp / half) as u8
    }
}

impl Game for Stacker {
    fn name(&self) -> &'static str {
        "Stacker"
    }

    fn orientation(&self) -> Orientation {
        board::ORIENTATION
    }

    fn reset(&mut self, rng: &mut Rng) {
        self.rules = Rules::new(rng);
        self.player = Player::default();
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        let action = self
            .rules
            .view()
            .map_or(Action::Idle, |view| self.player.decide(&view, rng));
        self.rules.step(action, rng)
    }

    fn tick_interval_ms(&self) -> u32 {
        TICK_MS
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        let board = self.rules.board();
        for y in 0..HEIGHT as i8 {
            for x in 0..WIDTH as i8 {
                if let Some(kind) = board.get(x, y) {
                    Self::draw_cell(canvas, x, y, piece_color(kind).scale(STACK_LEVEL));
                }
            }
        }

        match self.rules.phase() {
            Phase::Falling(piece) => {
                let occupancy = board.occupancy();
                let (px, py) = PREVIEW_CELL;
                let preview_free =
                    occupancy.is_free(px, py) && !piece.cells().contains(&PREVIEW_CELL);
                if preview_free {
                    let level = Self::preview_level(now_ms);
                    let color = piece_color(self.rules.next()).scale(level);
                    Self::draw_cell(canvas, px, py, color);
                }
                let ghost = occupancy.landing(piece);
                if ghost != piece {
                    Self::draw_piece(canvas, ghost, piece_color(piece.kind).scale(GHOST_LEVEL));
                }
                Self::draw_piece(canvas, piece, piece_color(piece.kind));
            }
            Phase::Clearing { rows, ticks_left } => {
                // Alternate bright and dim on successive ticks.
                let (bright, dim) = FLASH_LEVELS;
                let flash = Rgbw::white(if ticks_left % 2 == 0 { bright } else { dim });
                for y in (0..HEIGHT as i8).filter(|&y| rows & (1 << y) != 0) {
                    for x in 0..WIDTH as i8 {
                        Self::draw_cell(canvas, x, y, flash);
                    }
                }
            }
            Phase::Over(_) => {}
        }
    }

    fn score(&self) -> u32 {
        self.rules.score()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacker::rules::{MAX_TICKS, WIN_LINES, try_rotate, try_shift};
    use retro_engine::canvas::Frame;
    use retro_engine::game::Outcome;

    /// Result of one complete game.
    struct Played {
        outcome: Outcome,
        ticks: u32,
        lines: u32,
    }

    /// Plays a whole game from `seed`, checking every input the player
    /// makes is legal and rendering every tick.
    fn play(seed: u32) -> Played {
        let mut rng = Rng::from_seed([seed, seed ^ 0xA5A5, 17, 42]);
        let mut game = Stacker::default();
        game.reset(&mut rng);
        let mut frame = Frame::new();
        for _ in 0..MAX_TICKS {
            if let Some(view) = game.rules.view() {
                let action = game.player.decide(&view, &mut rng);
                let legal = match action {
                    Action::RotateCw => try_rotate(view.occupancy, view.piece, true).is_some(),
                    Action::RotateCcw => try_rotate(view.occupancy, view.piece, false).is_some(),
                    Action::Left => try_shift(view.occupancy, view.piece, -1).is_some(),
                    Action::Right => try_shift(view.occupancy, view.piece, 1).is_some(),
                    Action::Idle | Action::SoftDrop | Action::HardDrop => true,
                };
                assert!(legal, "seed {seed}: illegal {action:?} at {view:?}");
                let expected = game.player.expected_lock();
                let status = game.rules.step(action, &mut rng);
                if let Some(locked) = game.rules.take_last_lock() {
                    // Every piece locks exactly where the player planned it:
                    // gravity never cuts a plan short.
                    assert_eq!(Some(locked), expected, "seed {seed}: piece locked off-plan");
                }
                frame.clear();
                game.render(&mut Canvas::new(&mut frame, Orientation::Portrait), 0);
                if let Status::Over(outcome) = status {
                    return Played {
                        outcome,
                        ticks: game.ticks(),
                        lines: game.lines(),
                    };
                }
            } else if let Status::Over(outcome) = game.tick(&mut rng) {
                return Played {
                    outcome,
                    ticks: game.ticks(),
                    lines: game.lines(),
                };
            }
        }
        panic!("seed {seed}: game did not end within {MAX_TICKS} ticks");
    }

    #[test]
    fn ai_plays_well_and_every_game_ends() {
        const GAMES: u32 = 200;
        let (mut won, mut lost, mut ended) = (0, 0, 0);
        let (mut total_ticks, mut max_ticks, mut min_ticks) = (0u64, 0, u32::MAX);
        let (mut total_lines, mut min_lines) = (0u64, u32::MAX);
        // Games shorter than half a minute at the real tick rate.
        let short_ticks = 30_000 / TICK_MS;
        let mut short = 0;
        for seed in 0..GAMES {
            let p = play(seed);
            match p.outcome {
                Outcome::Won => won += 1,
                Outcome::Lost => lost += 1,
                Outcome::Ended => ended += 1,
            }
            total_ticks += u64::from(p.ticks);
            max_ticks = max_ticks.max(p.ticks);
            min_ticks = min_ticks.min(p.ticks);
            total_lines += u64::from(p.lines);
            min_lines = min_lines.min(p.lines);
            if p.ticks < short_ticks {
                short += 1;
            }
        }
        let mean_ticks = total_ticks / u64::from(GAMES);
        let mean_lines = total_lines / u64::from(GAMES);
        std::println!(
            "stacker over {GAMES} games: won {won}, lost {lost}, ended {ended}; \
             ticks mean {mean_ticks} min {min_ticks} max {max_ticks} \
             (~{} s mean at {TICK_MS} ms); lines mean {mean_lines} min {min_lines}; \
             {short} games under 30 s",
            mean_ticks * u64::from(TICK_MS) / 1000
        );
        assert_eq!(ended, 0, "no game should need the safety cap");
        assert!(
            mean_lines >= u64::from(WIN_LINES) / 3,
            "mean lines {mean_lines}"
        );
        assert!(
            won > 0 && lost > 0,
            "outcomes should vary: won {won}, lost {lost}"
        );
        assert!(short * 10 < GAMES, "too many short games: {short}");
    }

    #[test]
    fn same_seed_same_game() {
        let run = || {
            let mut rng = Rng::from_seed([1, 2, 3, 4]);
            let mut game = Stacker::default();
            game.reset(&mut rng);
            let mut history = std::vec::Vec::new();
            for _ in 0..2_000 {
                let status = game.tick(&mut rng);
                history.push((game.score(), game.lines(), game.rules.phase()));
                if status != Status::Running {
                    break;
                }
            }
            (game, history)
        };
        let (a, ha) = run();
        let (b, hb) = run();
        assert_eq!(ha, hb);
        assert_eq!(a, b);
    }

    #[test]
    fn different_seeds_differ() {
        let first_moves = |seed: u32| {
            let mut rng = Rng::from_seed([seed, 0, 0, 1]);
            let mut game = Stacker::default();
            game.reset(&mut rng);
            for _ in 0..300 {
                game.tick(&mut rng);
            }
            game.rules
        };
        assert_ne!(first_moves(1), first_moves(2));
    }

    #[test]
    fn default_game_can_tick_without_reset() {
        let mut rng = Rng::from_seed([5, 5, 5, 5]);
        let mut game = Stacker::default();
        for _ in 0..50 {
            game.tick(&mut rng);
        }
    }

    fn lit(frame: &Frame) -> usize {
        frame
            .rows()
            .iter()
            .flatten()
            .filter(|p| !p.is_black())
            .count()
    }

    #[test]
    fn render_shows_stack_piece_ghost_and_preview() {
        let mut rng = Rng::from_seed([8, 8, 8, 8]);
        let mut game = Stacker::default();
        game.reset(&mut rng);
        let Phase::Falling(piece) = game.rules.phase() else {
            panic!("a fresh game has a falling piece");
        };
        let on_board = |p: Piece| p.cells().iter().filter(|c| c.1 >= 0).count();
        let mut frame = Frame::new();
        game.render(&mut Canvas::new(&mut frame, Orientation::Portrait), 0);
        // Fresh game: the visible part of the entering piece, its four-cell
        // ghost on the floor, and the preview pixel (a spawning piece never
        // covers the top-right corner).
        assert_eq!(lit(&frame), on_board(piece) + 4 + 1);
        // Nothing is anywhere near full brightness.
        for px in frame.rows().iter().flatten() {
            assert!(px.r.max(px.g).max(px.b).max(px.w) <= 210);
        }
        // The preview pulses with time but the board does not.
        let mut later = Frame::new();
        game.render(
            &mut Canvas::new(&mut later, Orientation::Portrait),
            PREVIEW_PULSE_MS / 2,
        );
        assert_eq!(lit(&later), lit(&frame));
        assert_ne!(frame, later);
    }

    #[test]
    fn render_flashes_clearing_rows_white() {
        let mut rng = Rng::from_seed([2, 7, 1, 8]);
        let mut game = Stacker::default();
        game.reset(&mut rng);
        for _ in 0..MAX_TICKS {
            if let Phase::Clearing { rows, .. } = game.rules.phase() {
                let mut frame = Frame::new();
                let mut canvas = Canvas::new(&mut frame, Orientation::Portrait);
                game.render(&mut canvas, 0);
                let y = rows.trailing_zeros() as i32;
                for x in 0..WIDTH as i32 {
                    let px = canvas.get(x, y).expect("in bounds");
                    assert!(px.w > 0 && px.r == 0 && px.g == 0 && px.b == 0);
                }
                return;
            }
            assert_eq!(game.tick(&mut rng), Status::Running);
        }
        panic!("no line was ever cleared");
    }

    #[test]
    fn module_doc_matches_the_rules() {
        // The module documentation quotes these numbers.
        assert_eq!(rules::LINES_PER_LEVEL, 12);
        assert_eq!(WIN_LINES, 150);
        assert_eq!((WIDTH, HEIGHT), (5, 8));
    }

    #[test]
    fn preview_level_stays_in_range() {
        for t in (0..2 * PREVIEW_PULSE_MS).step_by(7) {
            let level = Stacker::preview_level(t);
            assert!((PREVIEW_LEVELS.0..=PREVIEW_LEVELS.1).contains(&level));
        }
    }
}
