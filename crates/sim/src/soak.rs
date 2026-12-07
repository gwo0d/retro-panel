//! Headless soak testing: runs games in simulated time as fast as the host
//! allows and reports per-game statistics.
//!
//! Each game runs in its own [`Session`] wrapped around a [`Recorder`], so
//! outcomes can be observed, and inside [`catch_unwind`] so one panicking
//! game is reported instead of aborting the whole soak. Simulated time jumps
//! straight from one session deadline to the next, so there is exactly one
//! tick per [`Session::advance`] and the session's catch-up limit never
//! drops ticks. The frame is rendered at every deadline too, so rendering
//! code is soaked as well.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use retro_engine::canvas::Frame;
use retro_engine::game::Game;
use retro_engine::rng::Rng;
use retro_engine::session::Session;
use retro_games::catalog::GameKind;
use retro_games::director::Mode;

use crate::cli::{Seed, SoakLimits, game_slug};
use crate::recorder::{GameStats, Recorder};

/// Simulated milliseconds per minute.
const MS_PER_MINUTE: u64 = 60_000;

/// Why a game's soak stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    /// The requested number of games finished.
    Games,
    /// The simulated-time limit was reached.
    TimeLimit,
    /// The game (or its rendering) panicked.
    Panicked,
}

impl StopReason {
    const fn label(self) -> &'static str {
        match self {
            Self::Games => "games",
            Self::TimeLimit => "time",
            Self::Panicked => "PANIC",
        }
    }
}

/// The result of soaking one game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SoakReport {
    /// The game's command-line name.
    pub(crate) name: &'static str,
    /// Totals over its finished games.
    pub(crate) stats: GameStats,
    /// Ticks run, including those of an unfinished last game.
    pub(crate) ticks: u64,
    /// Wall-clock time of the slowest single tick.
    pub(crate) max_tick: Duration,
    /// Wall-clock time of the slowest single render.
    pub(crate) max_render: Duration,
    /// Simulated time covered, in milliseconds.
    pub(crate) sim_ms: u64,
    /// Why it stopped.
    pub(crate) stop: StopReason,
}

/// Progress that must survive a panic inside the soak loop.
#[derive(Default)]
struct Progress {
    now_ms: u64,
    max_render: Duration,
}

/// Soaks `game` (reported as `name`) with its own `rng` until `limits` are
/// met or it panics.
pub(crate) fn soak_game<G: Game>(
    name: &'static str,
    game: G,
    rng: Rng,
    limits: SoakLimits,
) -> SoakReport {
    let limit_ms = limits.sim_minutes.saturating_mul(MS_PER_MINUTE);
    let mut slot: Option<Session<Recorder<G>>> = None;
    let mut progress = Progress::default();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let session = slot.insert(Session::new(Recorder::new(game), rng, 0));
        let mut frame = Frame::new();
        loop {
            if limits.games.is_some_and(|n| session.games_played() >= n) {
                return StopReason::Games;
            }
            // Always move forward, even if a deadline were somehow stale.
            let next = session.next_deadline_ms().max(progress.now_ms + 1);
            if next > limit_ms {
                progress.now_ms = limit_ms;
                return StopReason::TimeLimit;
            }
            progress.now_ms = next;
            session.advance(next);
            let started = Instant::now();
            session.render(&mut frame, next);
            progress.max_render = progress.max_render.max(started.elapsed());
        }
    }));
    let stop = result.unwrap_or(StopReason::Panicked);

    // After a panic the game itself may be half-updated, but the recorder
    // only folds in a game once its tick has returned, so its figures are
    // consistent.
    let recorder = slot.as_ref().map(Session::game);
    SoakReport {
        name,
        stats: recorder.map(|r| *r.stats()).unwrap_or_default(),
        ticks: recorder.map_or(0, Recorder::total_ticks),
        max_tick: recorder.map_or(Duration::ZERO, Recorder::max_tick),
        max_render: progress.max_render,
        sim_ms: progress.now_ms,
        stop,
    }
}

/// Soaks the game selected by `mode`, or every game for
/// [`Mode::Showcase`], printing a progress line to stderr as each finishes.
///
/// Each game's generator is forked from the seed in [`GameKind::ALL`] order
/// whether or not the game is selected, so a single-game soak reproduces
/// that game's row of a showcase soak with the same seed.
pub(crate) fn soak(mode: Mode, seed: Seed, limits: SoakLimits) -> Vec<SoakReport> {
    let mut root = Rng::from_seed(seed.0);
    let mut reports = Vec::new();
    for kind in GameKind::ALL {
        let rng = root.fork();
        if mode != Mode::Showcase && mode != Mode::Game(kind) {
            continue;
        }
        eprint!("soaking {:<8} ", game_slug(kind));
        let started = Instant::now();
        let report = soak_game(game_slug(kind), kind.instantiate(), rng, limits);
        eprintln!(
            "{} games in {:.2} s wall",
            report.stats.played,
            started.elapsed().as_secs_f64()
        );
        reports.push(report);
    }
    reports
}

/// Simulated milliseconds as seconds with one decimal place.
#[allow(clippy::cast_precision_loss)] // For display; exact below 2^53 ms.
fn seconds(ms: u64) -> String {
    format!("{:.1}", ms as f64 / 1_000.0)
}

/// A wall-clock duration in microseconds with one decimal place.
fn micros(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1e6)
}

/// Formats the statistics table.
pub(crate) fn format_table(reports: &[SoakReport]) -> String {
    const HEADER: [&str; 15] = [
        "game",
        "played",
        "won",
        "lost",
        "ended",
        "dur mean",
        "dur min",
        "dur max",
        "score mean",
        "score max",
        "ticks",
        "max tick",
        "max render",
        "sim time",
        "stop",
    ];
    const UNITS: [&str; 15] = [
        "", "", "", "", "", "s", "s", "s", "", "", "", "us", "us", "s", "",
    ];
    let none = || "-".to_owned();
    let rows: Vec<[String; 15]> = reports
        .iter()
        .map(|r| {
            let s = &r.stats;
            [
                r.name.to_owned(),
                s.played.to_string(),
                s.won.to_string(),
                s.lost.to_string(),
                s.ended.to_string(),
                s.mean_duration_ms().map_or_else(none, seconds),
                s.min_duration_ms().map_or_else(none, seconds),
                if s.played > 0 {
                    seconds(s.max_duration_ms)
                } else {
                    none()
                },
                s.mean_score().map_or_else(none, |m| format!("{m:.1}")),
                if s.played > 0 {
                    s.max_score.to_string()
                } else {
                    none()
                },
                r.ticks.to_string(),
                micros(r.max_tick),
                micros(r.max_render),
                seconds(r.sim_ms),
                r.stop.label().to_owned(),
            ]
        })
        .collect();

    let mut widths = [0usize; 15];
    for (i, w) in widths.iter_mut().enumerate() {
        *w = rows
            .iter()
            .map(|row| row[i].len())
            .chain([HEADER[i].len(), UNITS[i].len()])
            .max()
            .unwrap_or(0);
    }
    let mut out = String::new();
    let mut push_row = |cells: &[&str]| {
        let line: Vec<String> = cells
            .iter()
            .zip(widths)
            .enumerate()
            .map(|(i, (cell, w))| {
                // The game name is left-aligned, the figures right-aligned.
                if i == 0 {
                    format!("{cell:<w$}")
                } else {
                    format!("{cell:>w$}")
                }
            })
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    };
    push_row(&HEADER);
    push_row(&UNITS);
    for row in &rows {
        let cells: Vec<&str> = row.iter().map(String::as_str).collect();
        push_row(&cells);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: SoakLimits = SoakLimits {
        games: None,
        sim_minutes: 1,
    };

    #[test]
    fn time_limit_stops_the_soak() {
        // Whatever the game, a one-minute soak must stop at one minute.
        let report = soak_game(
            "snake",
            GameKind::Snake.instantiate(),
            Rng::from_seed([1; 4]),
            SHORT,
        );
        assert_eq!(report.sim_ms, MS_PER_MINUTE);
        assert!(report.ticks > 0);
        assert_ne!(report.stop, StopReason::Panicked);
    }

    #[test]
    fn soak_is_deterministic_apart_from_wall_clock_timings() {
        let strip = |mut r: SoakReport| {
            r.max_tick = Duration::ZERO;
            r.max_render = Duration::ZERO;
            r
        };
        let seed = Seed([3, 1, 4, 1]);
        let a: Vec<_> = soak(Mode::Showcase, seed, SHORT)
            .into_iter()
            .map(strip)
            .collect();
        let b: Vec<_> = soak(Mode::Showcase, seed, SHORT)
            .into_iter()
            .map(strip)
            .collect();
        assert_eq!(a.len(), GameKind::ALL.len());
        assert_eq!(a, b);
    }

    #[test]
    fn single_game_soak_matches_its_showcase_row() {
        let seed = Seed([2, 7, 1, 8]);
        let all = soak(Mode::Showcase, seed, SHORT);
        for kind in GameKind::ALL {
            let one = soak(Mode::Game(kind), seed, SHORT);
            let row = all
                .iter()
                .find(|r| r.name == game_slug(kind))
                .map(|r| (r.stats, r.ticks));
            assert_eq!(one.len(), 1);
            assert_eq!(Some((one[0].stats, one[0].ticks)), row);
        }
    }

    #[test]
    fn table_has_header_units_and_a_row_per_report() {
        let reports = soak(Mode::Game(GameKind::Rally), Seed([0; 4]), SHORT);
        let table = format_table(&reports);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("game"));
        assert!(lines[2].starts_with("rally"));
    }

    /// Panics on its third tick.
    #[derive(Clone, Debug, Default)]
    struct Faulty {
        ticks: u32,
    }

    impl Game for Faulty {
        fn name(&self) -> &'static str {
            "faulty"
        }
        fn orientation(&self) -> retro_engine::canvas::Orientation {
            retro_engine::canvas::Orientation::Landscape
        }
        fn reset(&mut self, _rng: &mut Rng) {
            self.ticks = 0;
        }
        fn tick(&mut self, _rng: &mut Rng) -> retro_engine::game::Status {
            self.ticks += 1;
            assert!(self.ticks < 3, "deliberate test panic");
            retro_engine::game::Status::Running
        }
        fn tick_interval_ms(&self) -> u32 {
            10
        }
        fn render(&self, _canvas: &mut retro_engine::canvas::Canvas<'_>, _now_ms: u64) {}
    }

    #[test]
    fn a_panicking_game_is_caught_and_reported() {
        let report = soak_game("faulty", Faulty::default(), Rng::from_seed([1; 4]), SHORT);
        assert_eq!(report.stop, StopReason::Panicked);
        // Two ticks completed before the panic.
        assert_eq!(report.ticks, 2);
        assert_eq!(report.sim_ms, 30);
        assert!(format_table(&[report]).contains("PANIC"));
    }
}
