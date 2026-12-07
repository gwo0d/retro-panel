//! The mode cycle: which game is running, and the transitions between them.
//!
//! The button steps through [`Mode`]s. Each change briefly shows a mode card
//! (a row of dots giving the mode's position in the cycle), then cross-fades
//! into the new game. In [`Mode::Showcase`] the director rotates through the
//! games on its own. It switches only between games: once a game that ended
//! after [`SHOWCASE_MIN_MS`] has finished its end-of-game hold and fade, so
//! no game is cut off mid-play and every outcome is shown. A game still
//! running at [`SHOWCASE_MAX_MS`] is switched anyway, but never in the middle
//! of its end animation.

use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::rng::Rng;
use retro_engine::session::Session;
use retro_engine::{PANEL_HEIGHT, PANEL_WIDTH};

use crate::catalog::{AnyGame, GameKind};

/// How long the mode card is shown after a mode change.
pub const CARD_MS: u64 = 700;
/// How long the cross-fade from the mode card into the game lasts.
pub const FADE_IN_MS: u64 = 400;
/// In showcase mode, the minimum time on one game before switching at the
/// next game over.
pub const SHOWCASE_MIN_MS: u64 = 2 * 60 * 1000;
/// In showcase mode, the time after which the game is switched even if it
/// hasn't ended.
pub const SHOWCASE_MAX_MS: u64 = 6 * 60 * 1000;

/// Mode card: the row holding the cycle-position dots.
const CARD_ROW: usize = PANEL_HEIGHT / 2;
/// Mode card: dots for the modes other than the current one.
const CARD_DIM_DOT: Rgbw = Rgbw::white(12);
/// Mode card: the current mode's dot when that mode is Showcase.
const CARD_SHOWCASE_DOT: Rgbw = Rgbw::white(255);
/// Mode card: hue step between neighbouring pixels of the Showcase rainbow
/// borders.
const SHOWCASE_BORDER_HUE_STEP: usize = 32;
/// Mode card: brightness of the Showcase rainbow borders.
const SHOWCASE_BORDER_LEVEL: u8 = 90;

/// A selectable display mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Rotate through every game automatically.
    Showcase,
    /// Play one game continuously.
    Game(GameKind),
}

impl Mode {
    /// Every mode, in button-cycle order.
    pub const ALL: [Self; 1 + GameKind::ALL.len()] = {
        let mut all = [Self::Showcase; 1 + GameKind::ALL.len()];
        let mut i = 0;
        while i < GameKind::ALL.len() {
            all[i + 1] = Self::Game(GameKind::ALL[i]);
            i += 1;
        }
        all
    };

    /// This mode's position in [`Mode::ALL`].
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&m| m == self).unwrap_or(0)
    }

    /// The mode after this one, wrapping around.
    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }
}

/// Owns the running session and the mode state machine.
#[derive(Clone, Debug)]
pub struct Director {
    mode: Mode,
    session: Session<AnyGame>,
    rng: Rng,
    /// When the current mode was entered (mode card start).
    mode_since_ms: u64,
    /// When the current game was started (for showcase rotation).
    game_since_ms: u64,
}

impl Director {
    /// Starts in showcase mode at `now_ms`.
    pub fn new(mut rng: Rng, now_ms: u64) -> Self {
        let kind = *rng.pick(&GameKind::ALL).unwrap_or(&GameKind::Snake);
        let start_ms = now_ms + CARD_MS;
        let session = Session::new(kind.instantiate(), rng.fork(), start_ms);
        Self {
            mode: Mode::Showcase,
            session,
            rng,
            mode_since_ms: now_ms,
            game_since_ms: start_ms,
        }
    }

    /// The current mode.
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// The game currently running.
    pub fn game_kind(&self) -> GameKind {
        self.session.game().kind()
    }

    /// The running session (for diagnostics and the simulator).
    pub const fn session(&self) -> &Session<AnyGame> {
        &self.session
    }

    /// Steps to the next mode (the button was pressed).
    pub fn next_mode(&mut self, now_ms: u64) {
        self.set_mode(self.mode.next(), now_ms);
    }

    /// Switches to `mode`, restarting its game.
    pub fn set_mode(&mut self, mode: Mode, now_ms: u64) {
        self.mode = mode;
        self.mode_since_ms = now_ms;
        let kind = match mode {
            Mode::Game(kind) => kind,
            Mode::Showcase => self.random_other_game(),
        };
        self.start_game(kind, now_ms + CARD_MS);
    }

    fn random_other_game(&mut self) -> GameKind {
        let current = self.game_kind();
        let mut choices = [GameKind::Snake; GameKind::ALL.len() - 1];
        let mut n = 0;
        for k in GameKind::ALL {
            if k != current {
                choices[n] = k;
                n += 1;
            }
        }
        *self.rng.pick(&choices[..n]).unwrap_or(&current)
    }

    fn start_game(&mut self, kind: GameKind, start_ms: u64) {
        self.session = Session::new(kind.instantiate(), self.rng.fork(), start_ms);
        self.game_since_ms = start_ms;
    }

    fn showing_card(&self, now_ms: u64) -> bool {
        now_ms < self.mode_since_ms + CARD_MS
    }

    /// Runs whatever is due at `now_ms`.
    pub fn advance(&mut self, now_ms: u64) {
        if self.showing_card(now_ms) {
            return;
        }
        let was_playing = self.session.is_playing();
        self.session.advance(now_ms);

        if self.mode == Mode::Showcase {
            let on_game_ms = now_ms.saturating_sub(self.game_since_ms);
            // The session has just finished a game's end animation and reset
            // it: the one moment that falls between two games.
            let between_games = !was_playing && self.session.is_playing();
            let min_reached = between_games && on_game_ms >= SHOWCASE_MIN_MS;
            let cap_reached = on_game_ms >= SHOWCASE_MAX_MS && self.session.is_playing();
            if min_reached || cap_reached {
                // Same mode, new game: show the card again so the switch reads
                // as deliberate. This happens inside the same `advance` as the
                // reset, so the freshly reset game is never drawn.
                self.set_mode(Mode::Showcase, now_ms);
            }
        }
    }

    /// The next time [`advance`](Self::advance) has work to do. Animation
    /// needs more frequent renders than this.
    pub fn next_deadline_ms(&self, now_ms: u64) -> u64 {
        if self.showing_card(now_ms) {
            self.mode_since_ms + CARD_MS
        } else {
            self.session.next_deadline_ms()
        }
    }

    /// Renders the current state into `frame`.
    pub fn render(&self, frame: &mut Frame, now_ms: u64) {
        let card_end = self.mode_since_ms + CARD_MS;
        if now_ms < card_end {
            self.render_card(frame);
            return;
        }
        self.session.render(frame, now_ms);
        let since = now_ms - card_end;
        if since < FADE_IN_MS {
            let mut card = Frame::new();
            self.render_card(&mut card);
            let t = (since * 255 / FADE_IN_MS) as u8;
            card.blend_towards(frame, t);
            *frame = card;
        }
    }

    /// The mode card: one dot per position in the cycle on the middle row,
    /// with the current mode's dot lit brightly. Showcase uses a rainbow.
    fn render_card(&self, frame: &mut Frame) {
        frame.clear();
        let count = Mode::ALL.len();
        let current = self.mode.index();
        frame.dot_row(CARD_ROW, count, |i| {
            if i != current {
                CARD_DIM_DOT
            } else if self.mode == Mode::Showcase {
                CARD_SHOWCASE_DOT
            } else {
                Rgbw::hue((i * 255 / count) as u8)
            }
        });
        if self.mode == Mode::Showcase {
            for x in 0..PANEL_WIDTH {
                let hue = (x * SHOWCASE_BORDER_HUE_STEP % 256) as u8;
                let color = Rgbw::hue(hue).scale(SHOWCASE_BORDER_LEVEL);
                frame.set(x, 0, color);
                frame.set(x, PANEL_HEIGHT - 1, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_cycle_visits_every_mode_once() {
        let mut m = Mode::Showcase;
        let mut seen = std::vec::Vec::new();
        for _ in 0..Mode::ALL.len() {
            seen.push(m);
            m = m.next();
        }
        assert_eq!(m, Mode::Showcase);
        assert_eq!(seen.as_slice(), &Mode::ALL);
    }

    #[test]
    fn selecting_a_game_runs_it() {
        let mut d = Director::new(Rng::from_seed([1, 2, 3, 4]), 0);
        d.next_mode(10);
        assert_eq!(d.mode(), Mode::Game(GameKind::ALL[0]));
        assert_eq!(d.game_kind(), GameKind::ALL[0]);
    }

    #[test]
    fn showcase_eventually_switches_game() {
        let mut d = Director::new(Rng::from_seed([5, 6, 7, 8]), 0);
        let first = d.game_kind();
        let mut now = 0;
        while now <= SHOWCASE_MAX_MS + CARD_MS {
            now += 50;
            d.advance(now);
        }
        assert_ne!(d.game_kind(), first);
    }

    /// Runs a showcase for `minutes` of simulated time and returns, for
    /// every automatic switch, `(time, on_game_ms, was_between_games)`.
    fn showcase_switches(seed: u32, minutes: u64) -> std::vec::Vec<(u64, u64, bool)> {
        const STEP_MS: u64 = 20;
        let mut d = Director::new(Rng::from_seed([seed, 1, 2, 3]), 0);
        let mut switches = std::vec::Vec::new();
        let mut now = 0;
        while now < minutes * 60 * 1000 {
            now += STEP_MS;
            let before = d.mode_since_ms;
            let was_playing = d.session.is_playing();
            let on_game_ms = now.saturating_sub(d.game_since_ms);
            d.advance(now);
            if d.mode_since_ms != before {
                let between_games = !was_playing;
                switches.push((now, on_game_ms, between_games));
            }
        }
        switches
    }

    #[test]
    fn showcase_switches_only_between_games_or_at_the_cap() {
        for seed in 0..6 {
            let switches = showcase_switches(seed, 30);
            assert!(!switches.is_empty(), "seed {seed}: never switched");
            for &(now, on_game_ms, between_games) in &switches {
                assert!(
                    on_game_ms >= SHOWCASE_MIN_MS,
                    "seed {seed}: early switch at {now}"
                );
                assert!(
                    between_games || on_game_ms >= SHOWCASE_MAX_MS,
                    "seed {seed}: switched mid-game at {now} after {on_game_ms} ms"
                );
            }
        }
    }

    #[test]
    fn first_game_gets_its_full_minimum() {
        let switches = showcase_switches(0, 10);
        let (first, _, _) = switches[0];
        assert!(
            first >= CARD_MS + SHOWCASE_MIN_MS,
            "first switch at {first}"
        );
    }

    #[test]
    fn the_end_animation_is_shown_before_a_switch() {
        // Drive a showcase until a game ends after the minimum; for the whole
        // hold and fade that follows, the same game must still be shown.
        let mut d = Director::new(Rng::from_seed([4, 4, 4, 4]), 0);
        let mut now = 0;
        let mut ended_at = None;
        while now < SHOWCASE_MAX_MS {
            now += 20;
            let before = d.session().games_played();
            d.advance(now);
            if d.session().games_played() > before
                && now.saturating_sub(d.game_since_ms) >= SHOWCASE_MIN_MS
            {
                ended_at = Some(now);
                break;
            }
        }
        let ended_at = ended_at.expect("a game should end between the minimum and the cap");
        let kind = d.game_kind();
        let since = d.mode_since_ms;
        while now < ended_at + retro_engine::session::HOLD_MS + retro_engine::session::FADE_MS - 20
        {
            now += 20;
            d.advance(now);
            assert_eq!(
                (d.game_kind(), d.mode_since_ms),
                (kind, since),
                "switched during the end animation"
            );
        }
        now += 40;
        d.advance(now);
        assert_ne!(d.mode_since_ms, since, "should switch once the fade ends");
    }

    #[test]
    fn card_dots_sit_on_the_middle_row() {
        let d = Director::new(Rng::from_seed([1, 1, 1, 1]), 0);
        let mut f = Frame::new();
        d.render(&mut f, 0);
        let lit_middle = f.rows()[CARD_ROW]
            .iter()
            .filter(|px| !px.is_black())
            .count();
        assert_eq!(lit_middle, Mode::ALL.len());
    }

    #[test]
    fn render_never_panics_through_a_mode_change() {
        let mut d = Director::new(Rng::from_seed([9, 9, 9, 9]), 0);
        let mut f = Frame::new();
        for step in 0..400u64 {
            let now = step * 20;
            if step % 97 == 0 {
                d.next_mode(now);
            }
            d.advance(now);
            d.render(&mut f, now);
        }
    }
}
