//! The simulation (core 1): games, their AI players, and rendering.
//!
//! One task owns the [`Director`](retro_games::director::Director) (or, with the `layout-test` feature, the
//! test pattern instead). Each time round its loop it:
//!
//! 1. bumps [`SIM_PROGRESS`] for the watchdog supervisor;
//! 2. applies any queued [`SimCommand`]s;
//! 3. calls [`Director::advance`](retro_games::director::Director::advance), which runs whatever game ticks (AI
//!    decisions included) are due;
//! 4. if a frame is due, renders one and publishes it to core 0;
//! 5. sleeps until the next tick deadline or frame, whichever is first, or
//!    until a command arrives.
//!
//! All game state lives in this task's future, which embassy stores in a
//! static, so its size shows up in `.bss` rather than on core 1's stack.

use embassy_futures::select::{Either, select};
use embassy_time::{Instant, Timer};
use fw_logic::pacer::FramePacer;
use retro_engine::canvas::Frame;
use retro_engine::rng::Rng;

use crate::ipc::{self, FRAMES, SIM_COMMANDS, SIM_PROGRESS, SimCommand};

/// Interval between rendered frames: 16 ms ≈ 62 Hz, smooth animation
/// without rendering more than the panel can show.
pub(crate) const FRAME_INTERVAL_MS: u64 = 16;

/// Longest the loop sleeps even if nothing is due, so the progress
/// counter keeps moving for the supervisor.
const MAX_SLEEP_MS: u64 = 100;

/// Milliseconds since boot, the clock every simulation API takes.
fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// What core 1 runs: the game director, or the layout test pattern.
trait Simulation {
    /// Handles a command from core 0.
    fn command(&mut self, command: SimCommand, now_ms: u64);
    /// Runs whatever work is due at `now_ms`.
    fn advance(&mut self, now_ms: u64);
    /// The next time [`advance`](Self::advance) has work to do.
    fn next_deadline_ms(&self, now_ms: u64) -> u64;
    /// Draws the current state.
    fn render(&self, frame: &mut Frame, now_ms: u64);
}

#[cfg(not(feature = "layout-test"))]
mod director {
    use retro_engine::canvas::Frame;
    use retro_games::director::Director;

    use super::{SimCommand, Simulation};

    impl Simulation for Director {
        fn command(&mut self, command: SimCommand, now_ms: u64) {
            match command {
                SimCommand::NextMode => {
                    self.next_mode(now_ms);
                    log::info!("mode: {:?}", self.mode());
                }
            }
        }

        fn advance(&mut self, now_ms: u64) {
            Director::advance(self, now_ms);
        }

        fn next_deadline_ms(&self, now_ms: u64) -> u64 {
            Director::next_deadline_ms(self, now_ms)
        }

        fn render(&self, frame: &mut Frame, now_ms: u64) {
            Director::render(self, frame, now_ms);
        }
    }
}

#[cfg(feature = "layout-test")]
mod layout_test {
    use fw_logic::layout_test;
    use retro_engine::canvas::Frame;

    use super::{SimCommand, Simulation};
    use crate::board::PANEL_LAYOUT;

    /// The chain-order test pattern in place of the games.
    pub(super) struct LayoutTest {
        /// Pattern time zero; the button restarts the pattern.
        pub(super) epoch_ms: u64,
    }

    impl Simulation for LayoutTest {
        fn command(&mut self, command: SimCommand, now_ms: u64) {
            match command {
                SimCommand::NextMode => {
                    self.epoch_ms = now_ms;
                    log::info!("layout test: restarted");
                }
            }
        }

        fn advance(&mut self, _now_ms: u64) {}

        fn next_deadline_ms(&self, now_ms: u64) -> u64 {
            // Purely time-driven: nothing to advance between frames.
            now_ms.saturating_add(super::MAX_SLEEP_MS)
        }

        fn render(&self, frame: &mut Frame, now_ms: u64) {
            layout_test::render(frame, PANEL_LAYOUT, now_ms.saturating_sub(self.epoch_ms));
        }
    }
}

/// Builds the simulation core 1 runs.
#[cfg(not(feature = "layout-test"))]
fn new_simulation(rng: Rng, now_ms: u64) -> impl Simulation {
    let director = retro_games::director::Director::new(rng, now_ms);
    log::info!("simulation: starting in {:?}", director.mode());
    director
}

/// Builds the simulation core 1 runs.
#[cfg(feature = "layout-test")]
fn new_simulation(_rng: Rng, now_ms: u64) -> impl Simulation {
    log::info!("simulation: layout test pattern (feature `layout-test`)");
    layout_test::LayoutTest { epoch_ms: now_ms }
}

/// The core 1 main loop.
#[embassy_executor::task]
pub(crate) async fn simulation_task(rng: Rng) -> ! {
    let mut sim = new_simulation(rng, now_ms());
    let mut frame = Frame::new();
    let mut pacer = FramePacer::new(now_ms(), FRAME_INTERVAL_MS);

    loop {
        ipc::bump(&SIM_PROGRESS);
        let now = now_ms();

        while let Ok(command) = SIM_COMMANDS.try_receive() {
            sim.command(command, now);
        }

        sim.advance(now);

        // A slow tick drops frames rather than rendering a burst.
        if pacer.due(now) {
            sim.render(&mut frame, now);
            FRAMES.signal(frame.clone());
        }

        let wake_ms = pacer.wake_ms(now, sim.next_deadline_ms(now), MAX_SLEEP_MS);
        let wake = Timer::at(Instant::from_millis(wake_ms));
        if let Either::Second(command) = select(wake, SIM_COMMANDS.receive()).await {
            sim.command(command, now_ms());
        }
    }
}
