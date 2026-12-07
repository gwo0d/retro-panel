//! Real-time mode: the [`Director`] against the wall clock, drawn in the
//! terminal.
//!
//! The terminal stays in its normal (cooked) mode, so input arrives a line
//! at a time: a reader thread turns each line into an [`Input`] and sends it
//! over a channel. The main loop waits on that channel with a timeout equal
//! to the time left until the next frame, so a button press is handled
//! immediately and frames are still paced evenly.
//!
//! # Terminal clean-up
//!
//! Standard Rust cannot install a Ctrl-C handler without `unsafe` (which the
//! workspace forbids) or an extra dependency. The renderer is therefore
//! built so that being killed at any moment is harmless: it never hides the
//! cursor, never switches to the alternate screen, and resets colours at
//! the end of every line it draws. The normal quit path additionally resets
//! attributes and moves below the panel.

use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use retro_engine::PIXEL_COUNT;
use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::game::Game;
use retro_engine::output::{Layout, OutputPipeline, PowerModel};
use retro_engine::rng::Rng;
use retro_games::director::{Director, Mode};

use crate::cli::{Seed, mode_slug};
use crate::render::{
    CLEAR_LINE, CLEAR_SCREEN, CURSOR_HOME, RESET, design_to_screen, led_to_screen, push_frame,
    unchain,
};

/// Time between redraws (about 30 frames per second).
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// Upper bound on director deadlines processed per frame. At high
/// `--speed` a frame covers many ticks; stepping deadline by deadline keeps
/// the simulation faithful (the session's own catch-up deliberately drops
/// ticks), and this cap keeps one frame's work bounded regardless.
const MAX_STEPS_PER_FRAME: u32 = 10_000;
/// Clears from the cursor to the end of the screen.
const CLEAR_TO_END: &str = "\x1b[J";
/// The pixel layout the output preview assumes (the board profile's, as
/// the firmware uses).
const PREVIEW_LAYOUT: Layout = retro_engine::board::PANEL_LAYOUT;
/// The power model the output preview assumes (the board profile's).
const PREVIEW_POWER: PowerModel = retro_engine::board::POWER_MODEL;

/// A user action read from stdin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    /// The panel button.
    Button,
    /// Leave the simulator.
    Quit,
}

impl Input {
    /// `q` or `quit` (any case) quits; any other line presses the button.
    fn from_line(line: &str) -> Self {
        let line = line.trim();
        if line.eq_ignore_ascii_case("q") || line.eq_ignore_ascii_case("quit") {
            Self::Quit
        } else {
            Self::Button
        }
    }
}

/// Starts the stdin reader thread. The thread ends when stdin closes,
/// which disconnects the channel; it is never joined, since a blocking read
/// can't be interrupted and process exit ends it anyway.
fn spawn_input_reader() -> Receiver<Input> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Input::from_line(&line)).is_err() {
                break;
            }
        }
    });
    rx
}

/// Simulated time: wall-clock time since start, scaled by the speed.
struct SimClock {
    start: Instant,
    speed: f64,
}

impl SimClock {
    fn now_ms(&self) -> u64 {
        // Host-only, so floating point is fine. The float-to-int cast
        // saturates, so even absurd uptimes can't wrap.
        (self.start.elapsed().as_secs_f64() * 1_000.0 * self.speed) as u64
    }
}

/// The director plus the simulated time it has been advanced to.
struct Simulation {
    director: Director,
    sim_ms: u64,
}

impl Simulation {
    /// Advances to `target_ms`, visiting every deadline on the way (up to
    /// [`MAX_STEPS_PER_FRAME`]).
    fn advance_to(&mut self, target_ms: u64) {
        for _ in 0..MAX_STEPS_PER_FRAME {
            let deadline = self.director.next_deadline_ms(self.sim_ms);
            if deadline > target_ms || deadline <= self.sim_ms {
                break;
            }
            self.director.advance(deadline);
            self.sim_ms = deadline;
        }
        if target_ms > self.sim_ms {
            self.director.advance(target_ms);
            self.sim_ms = target_ms;
        }
    }
}

/// Formats simulated milliseconds as `h:mm:ss.t`.
fn format_sim_time(ms: u64) -> String {
    let tenths = ms / 100 % 10;
    let secs = ms / 1_000;
    format!(
        "{}:{:02}:{:02}.{tenths}",
        secs / 3_600,
        secs / 60 % 60,
        secs % 60
    )
}

/// Everything the screen shows besides the panel.
struct Header<'a> {
    director: &'a Director,
    sim_ms: u64,
    speed: f64,
    seed: Seed,
}

impl Header<'_> {
    fn push(&self, out: &mut String) {
        let session = self.director.session();
        let game = session.game();
        let mode = match self.director.mode() {
            Mode::Showcase => "showcase (auto-rotating)",
            mode @ Mode::Game(_) => mode_slug(mode),
        };
        // Writing to a String cannot fail.
        let _ = writeln!(
            out,
            "mode: {mode}   game: {}   score: {}   games played: {}{CLEAR_LINE}",
            game.name(),
            game.score(),
            session.games_played(),
        );
        let _ = writeln!(
            out,
            "sim time: {}   speed: x{}   seed: {}{CLEAR_LINE}",
            format_sim_time(self.sim_ms),
            self.speed,
            self.seed,
        );
    }
}

/// Waits up to `timeout` for user input. When stdin has closed (e.g. it was
/// redirected from `/dev/null`) `input` is cleared and this just sleeps: the
/// simulator keeps running, and only Ctrl-C can stop it.
fn wait_for_input(input: &mut Option<Receiver<Input>>, timeout: Duration) -> Option<Input> {
    let Some(rx) = input else {
        thread::sleep(timeout);
        return None;
    };
    match rx.recv_timeout(timeout) {
        Ok(event) => Some(event),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
            *input = None;
            None
        }
    }
}

/// Runs until the user quits.
pub(crate) fn run(
    mode: Mode,
    seed: Seed,
    speed_factor: f64,
    output_preview: bool,
) -> io::Result<()> {
    let mut input = Some(spawn_input_reader());
    let clock = SimClock {
        start: Instant::now(),
        speed: speed_factor,
    };
    let mut sim = Simulation {
        director: Director::new(Rng::from_seed(seed.0), 0),
        sim_ms: 0,
    };
    if mode != Mode::Showcase {
        sim.director.set_mode(mode, 0);
    }
    // Start at the firmware's power-on brightness, so the estimated current
    // shown is what the device would really draw.
    let mut pipeline = OutputPipeline::new(PREVIEW_LAYOUT, PREVIEW_POWER);
    pipeline.set_brightness(retro_engine::board::DEFAULT_BRIGHTNESS);

    let mut stdout = io::stdout().lock();
    stdout.write_all(CLEAR_SCREEN.as_bytes())?;

    let mut frame = Frame::new();
    let mut screen = String::new();
    let mut next_frame = Instant::now();
    loop {
        let timeout = next_frame.saturating_duration_since(Instant::now());
        let event = wait_for_input(&mut input, timeout);
        match event {
            Some(Input::Quit) => break,
            Some(Input::Button) => {
                let now = clock.now_ms();
                sim.advance_to(now);
                sim.director.next_mode(sim.sim_ms);
                continue;
            }
            None => {}
        }
        if Instant::now() < next_frame {
            continue;
        }
        // Schedule from the previous deadline to keep an even cadence, but
        // don't try to make up frames after a stall.
        next_frame = (next_frame + FRAME_INTERVAL).max(Instant::now());

        sim.advance_to(clock.now_ms());
        sim.director.render(&mut frame, sim.sim_ms);

        screen.clear();
        screen.push_str(CURSOR_HOME);
        Header {
            director: &sim.director,
            sim_ms: sim.sim_ms,
            speed: speed_factor,
            seed,
        }
        .push(&mut screen);
        if output_preview {
            let mut chain = [Rgbw::BLACK; PIXEL_COUNT];
            let stats = pipeline.render(&frame, &mut chain);
            let _ = writeln!(
                screen,
                "output preview: ~{} mA of {} mA budget{}{CLEAR_LINE}",
                stats.estimated_ma,
                PREVIEW_POWER.budget_ma,
                if stats.limited {
                    "   (current-limited)"
                } else {
                    ""
                },
            );
            push_frame(&mut screen, &unchain(&chain, PREVIEW_LAYOUT), led_to_screen);
        } else {
            push_frame(&mut screen, &frame, design_to_screen);
        }
        screen.push_str("Enter: next mode    q + Enter: quit");
        screen.push_str(CLEAR_LINE);
        screen.push('\n');
        screen.push_str(CLEAR_TO_END);
        stdout.write_all(screen.as_bytes())?;
        stdout.flush()?;
    }

    stdout.write_all(RESET.as_bytes())?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_games::catalog::GameKind;

    #[test]
    fn input_lines_map_to_actions() {
        assert_eq!(Input::from_line(""), Input::Button);
        assert_eq!(Input::from_line("x"), Input::Button);
        assert_eq!(Input::from_line(" q "), Input::Quit);
        assert_eq!(Input::from_line("QUIT"), Input::Quit);
    }

    #[test]
    fn sim_time_format() {
        assert_eq!(format_sim_time(0), "0:00:00.0");
        assert_eq!(format_sim_time(3_723_456), "1:02:03.4");
    }

    #[test]
    fn advance_to_reaches_the_target_and_tracks_the_director() {
        let mut sim = Simulation {
            director: Director::new(Rng::from_seed([1, 2, 3, 4]), 0),
            sim_ms: 0,
        };
        sim.director.set_mode(Mode::Game(GameKind::Snake), 0);
        sim.advance_to(60_000);
        assert_eq!(sim.sim_ms, 60_000);
        assert_eq!(sim.director.game_kind(), GameKind::Snake);
        // Going backwards is a no-op.
        sim.advance_to(10);
        assert_eq!(sim.sim_ms, 60_000);
    }
}
