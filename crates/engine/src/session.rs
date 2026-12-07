//! Runs one [`Game`] against a clock: paces ticks, plays an end-of-game
//! animation, and restarts.
//!
//! The session is driven entirely by the `now_ms` values passed in, so it is
//! deterministic and identical on the device, in tests and in the simulator.

use crate::canvas::{Canvas, Frame};
use crate::color::Rgbw;
use crate::game::{Game, Outcome, Status};
use crate::rng::Rng;

/// How long the final position stays on screen before the end animation.
pub const HOLD_MS: u64 = 1_200;
/// How long the end-of-game fade lasts.
pub const FADE_MS: u64 = 800;
/// Period of the outcome-colour pulse during the hold (twice a second).
const HOLD_PULSE_PERIOD_MS: u64 = 500;
/// Strongest outcome tint during the hold pulse (out of 255).
const HOLD_TINT_MAX: u64 = 120;
/// Outcome tint applied throughout the fade (out of 255).
const FADE_TINT: u8 = 120;
/// Tint for a game the AI won.
const WIN_TINT: Rgbw = Rgbw::rgb(0, 255, 40);
/// Tint for a game the AI lost.
const LOSS_TINT: Rgbw = Rgbw::rgb(255, 0, 0);
/// Tint for a game that simply ended (no winner).
const END_TINT: Rgbw = Rgbw::white(255);
/// Upper bound on ticks executed by one [`Session::advance`] call. Protects
/// against a stalled caller (or a debugger pause) triggering a burst of
/// catch-up work; missed ticks beyond this are dropped, not queued.
pub const MAX_CATCH_UP_TICKS: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Playing,
    /// Final position frozen, tinted by outcome.
    Holding {
        outcome: Outcome,
        since_ms: u64,
    },
    /// Fading to black before the restart.
    Fading {
        outcome: Outcome,
        since_ms: u64,
    },
}

/// A game plus the state needed to run it continuously.
#[derive(Clone, Debug)]
pub struct Session<G> {
    game: G,
    rng: Rng,
    phase: Phase,
    next_tick_ms: u64,
    games_played: u32,
}

impl<G: Game> Session<G> {
    /// Creates a session and starts the first game at `now_ms`.
    pub fn new(mut game: G, mut rng: Rng, now_ms: u64) -> Self {
        game.reset(&mut rng);
        let next_tick_ms = now_ms + u64::from(game.tick_interval_ms().max(1));
        Self {
            game,
            rng,
            phase: Phase::Playing,
            next_tick_ms,
            games_played: 0,
        }
    }

    /// The running game.
    pub const fn game(&self) -> &G {
        &self.game
    }

    /// Number of games finished so far.
    pub const fn games_played(&self) -> u32 {
        self.games_played
    }

    /// `true` while a game is in play; `false` during the end-of-game hold
    /// and fade. The session returns to playing (with a freshly reset game)
    /// in the same [`advance`](Self::advance) call that ends the fade.
    pub const fn is_playing(&self) -> bool {
        matches!(self.phase, Phase::Playing)
    }

    /// Runs any ticks and phase changes due at `now_ms`.
    pub fn advance(&mut self, now_ms: u64) {
        match self.phase {
            Phase::Playing => self.advance_playing(now_ms),
            Phase::Holding { outcome, since_ms } => {
                if now_ms.saturating_sub(since_ms) >= HOLD_MS {
                    self.phase = Phase::Fading {
                        outcome,
                        since_ms: now_ms,
                    };
                }
            }
            Phase::Fading { since_ms, .. } => {
                if now_ms.saturating_sub(since_ms) >= FADE_MS {
                    self.game.reset(&mut self.rng);
                    self.phase = Phase::Playing;
                    self.next_tick_ms = now_ms + u64::from(self.game.tick_interval_ms().max(1));
                }
            }
        }
    }

    fn advance_playing(&mut self, now_ms: u64) {
        let mut ticks = 0;
        while now_ms >= self.next_tick_ms {
            if ticks == MAX_CATCH_UP_TICKS {
                // Drop the backlog rather than fast-forwarding.
                self.next_tick_ms = now_ms + u64::from(self.game.tick_interval_ms().max(1));
                return;
            }
            ticks += 1;
            match self.game.tick(&mut self.rng) {
                Status::Running => {
                    self.next_tick_ms += u64::from(self.game.tick_interval_ms().max(1));
                }
                Status::Over(outcome) => {
                    self.games_played = self.games_played.wrapping_add(1);
                    self.phase = Phase::Holding {
                        outcome,
                        since_ms: now_ms,
                    };
                    return;
                }
            }
        }
    }

    /// The time at which [`advance`](Self::advance) next has work to do.
    /// Callers that also animate should render more often than this.
    pub const fn next_deadline_ms(&self) -> u64 {
        match self.phase {
            Phase::Playing => self.next_tick_ms,
            Phase::Holding { since_ms, .. } => since_ms + HOLD_MS,
            Phase::Fading { since_ms, .. } => since_ms + FADE_MS,
        }
    }

    /// Renders the current state into `frame`.
    pub fn render(&self, frame: &mut Frame, now_ms: u64) {
        frame.clear();
        let mut canvas = Canvas::new(frame, self.game.orientation());
        self.game.render(&mut canvas, now_ms);
        match self.phase {
            Phase::Playing => {}
            Phase::Holding { outcome, since_ms } => {
                // Pulse the final position towards the outcome colour: a
                // triangle wave from 0 up to HOLD_TINT_MAX and back.
                let half = HOLD_PULSE_PERIOD_MS / 2;
                let t = now_ms.saturating_sub(since_ms) % HOLD_PULSE_PERIOD_MS;
                let tri = t.min(HOLD_PULSE_PERIOD_MS - t);
                let amount = (tri * HOLD_TINT_MAX / half) as u8;
                let tint = outcome_tint(outcome);
                frame.map_in_place(|px| {
                    if px.is_black() {
                        px
                    } else {
                        px.lerp(tint, amount)
                    }
                });
            }
            Phase::Fading { outcome, since_ms } => {
                let elapsed = now_ms.saturating_sub(since_ms).min(FADE_MS);
                let remaining = 255 - (elapsed * 255 / FADE_MS) as u8;
                let tint = outcome_tint(outcome);
                frame.map_in_place(|px| {
                    if px.is_black() {
                        px
                    } else {
                        px.lerp(tint, FADE_TINT).scale(remaining)
                    }
                });
            }
        }
    }
}

const fn outcome_tint(outcome: Outcome) -> Rgbw {
    match outcome {
        Outcome::Won => WIN_TINT,
        Outcome::Lost => LOSS_TINT,
        Outcome::Ended => END_TINT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Orientation;

    /// Lights one pixel per tick and ends after `limit` ticks.
    struct Counter {
        ticks: u32,
        limit: u32,
        resets: u32,
    }

    impl Game for Counter {
        fn name(&self) -> &'static str {
            "counter"
        }
        fn orientation(&self) -> Orientation {
            Orientation::Landscape
        }
        fn reset(&mut self, _rng: &mut Rng) {
            self.ticks = 0;
            self.resets += 1;
        }
        fn tick(&mut self, _rng: &mut Rng) -> Status {
            self.ticks += 1;
            if self.ticks >= self.limit {
                Status::Over(Outcome::Lost)
            } else {
                Status::Running
            }
        }
        fn tick_interval_ms(&self) -> u32 {
            100
        }
        fn render(&self, canvas: &mut Canvas<'_>, _now_ms: u64) {
            canvas.set(0, 0, Rgbw::white(200));
        }
    }

    fn session(limit: u32) -> Session<Counter> {
        Session::new(
            Counter {
                ticks: 0,
                limit,
                resets: 0,
            },
            Rng::from_seed([1, 2, 3, 4]),
            0,
        )
    }

    #[test]
    fn ticks_follow_the_interval() {
        let mut s = session(100);
        s.advance(99);
        assert_eq!(s.game().ticks, 0);
        s.advance(100);
        assert_eq!(s.game().ticks, 1);
        s.advance(350);
        assert_eq!(s.game().ticks, 3);
        assert_eq!(s.next_deadline_ms(), 400);
    }

    #[test]
    fn catch_up_is_bounded() {
        let mut s = session(1_000);
        s.advance(1_000_000);
        assert_eq!(s.game().ticks, MAX_CATCH_UP_TICKS);
        assert!(s.next_deadline_ms() > 1_000_000);
    }

    #[test]
    fn is_playing_is_false_only_through_the_end_animation() {
        let mut s = session(2);
        assert!(s.is_playing());
        s.advance(100);
        assert!(s.is_playing());
        s.advance(200);
        assert!(!s.is_playing(), "holding");
        s.advance(200 + HOLD_MS);
        assert!(!s.is_playing(), "fading");
        s.advance(200 + HOLD_MS + FADE_MS - 1);
        assert!(!s.is_playing(), "still fading");
        s.advance(200 + HOLD_MS + FADE_MS);
        assert!(s.is_playing());
        assert_eq!(s.game().ticks, 0);
    }

    #[test]
    fn hold_pulse_peaks_mid_period() {
        let mut s = session(1);
        s.advance(100);
        let mut f = Frame::new();
        s.render(&mut f, 100);
        assert_eq!(f.get(0, 0), Some(Rgbw::white(200)), "pulse starts untinted");
        s.render(&mut f, 100 + HOLD_PULSE_PERIOD_MS / 2);
        assert_eq!(
            f.get(0, 0),
            Some(Rgbw::white(200).lerp(LOSS_TINT, HOLD_TINT_MAX as u8))
        );
        s.render(&mut f, 100 + HOLD_PULSE_PERIOD_MS);
        assert_eq!(f.get(0, 0), Some(Rgbw::white(200)), "back after a period");
    }

    #[test]
    fn game_over_holds_fades_and_restarts() {
        let mut s = session(2);
        s.advance(200);
        assert_eq!(s.games_played(), 1);
        assert_eq!(s.game().resets, 1);
        s.advance(200 + HOLD_MS);
        s.advance(200 + HOLD_MS + FADE_MS);
        assert_eq!(s.game().resets, 2);
        assert_eq!(s.game().ticks, 0);

        let mut f = Frame::new();
        s.render(&mut f, 200 + HOLD_MS + FADE_MS);
        assert_eq!(f.get(0, 0), Some(Rgbw::white(200)));
    }

    #[test]
    fn fade_reaches_black() {
        let mut s = session(1);
        s.advance(100);
        s.advance(100 + HOLD_MS);
        let mut f = Frame::new();
        s.render(&mut f, 100 + HOLD_MS + FADE_MS);
        assert_eq!(f, Frame::new());
    }
}
