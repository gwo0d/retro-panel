//! A [`Game`] adapter that records every finished game.
//!
//! [`Session`](retro_engine::session::Session) shows the end animation and
//! then resets the game, so the outcome and final score are gone by the time
//! a caller looks. Wrapping the game in a [`Recorder`] captures them at the
//! moment [`Game::tick`] reports [`Status::Over`], along with the game's
//! simulated duration and the wall-clock cost of its most expensive tick.

use std::time::{Duration, Instant};

use retro_engine::canvas::{Canvas, Orientation};
use retro_engine::game::{Game, Outcome, Status};
use retro_engine::rng::Rng;

/// One finished game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GameRecord {
    /// How it ended.
    pub(crate) outcome: Outcome,
    /// The score reported on the final tick.
    pub(crate) score: u32,
    /// Simulated play time from the reset to the final tick, in
    /// milliseconds. This is the sum of the tick intervals the session
    /// waited, so it excludes the end-of-game animation.
    pub(crate) duration_ms: u64,
    /// Ticks played, including the final one.
    pub(crate) ticks: u64,
}

/// Aggregate statistics over many finished games.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GameStats {
    /// Games finished.
    pub(crate) played: u32,
    /// Games that ended in [`Outcome::Won`].
    pub(crate) won: u32,
    /// Games that ended in [`Outcome::Lost`].
    pub(crate) lost: u32,
    /// Games that ended in [`Outcome::Ended`].
    pub(crate) ended: u32,
    /// Sum of game durations, in simulated milliseconds.
    pub(crate) total_duration_ms: u64,
    /// Shortest game, in simulated milliseconds (`u64::MAX` before any).
    pub(crate) min_duration_ms: u64,
    /// Longest game, in simulated milliseconds.
    pub(crate) max_duration_ms: u64,
    /// Sum of final scores.
    pub(crate) total_score: u64,
    /// Highest final score.
    pub(crate) max_score: u32,
}

impl Default for GameStats {
    fn default() -> Self {
        Self {
            played: 0,
            won: 0,
            lost: 0,
            ended: 0,
            total_duration_ms: 0,
            min_duration_ms: u64::MAX,
            max_duration_ms: 0,
            total_score: 0,
            max_score: 0,
        }
    }
}

impl GameStats {
    /// Folds one finished game into the totals.
    pub(crate) fn add(&mut self, record: &GameRecord) {
        self.played = self.played.saturating_add(1);
        let counter = match record.outcome {
            Outcome::Won => &mut self.won,
            Outcome::Lost => &mut self.lost,
            Outcome::Ended => &mut self.ended,
        };
        *counter = counter.saturating_add(1);
        self.total_duration_ms = self.total_duration_ms.saturating_add(record.duration_ms);
        self.min_duration_ms = self.min_duration_ms.min(record.duration_ms);
        self.max_duration_ms = self.max_duration_ms.max(record.duration_ms);
        self.total_score = self.total_score.saturating_add(u64::from(record.score));
        self.max_score = self.max_score.max(record.score);
    }

    /// Mean game duration in simulated milliseconds, if any game finished.
    pub(crate) fn mean_duration_ms(&self) -> Option<u64> {
        (self.played > 0).then(|| self.total_duration_ms / u64::from(self.played))
    }

    /// Shortest game in simulated milliseconds, if any game finished.
    pub(crate) fn min_duration_ms(&self) -> Option<u64> {
        (self.played > 0).then_some(self.min_duration_ms)
    }

    /// Mean final score, if any game finished.
    #[allow(clippy::cast_precision_loss)] // For display; exact below 2^53.
    pub(crate) fn mean_score(&self) -> Option<f64> {
        (self.played > 0).then(|| self.total_score as f64 / f64::from(self.played))
    }
}

/// Wraps a game, delegating every [`Game`] method to it and recording each
/// game that finishes.
#[derive(Clone, Debug)]
pub(crate) struct Recorder<G> {
    inner: G,
    stats: GameStats,
    last: Option<GameRecord>,
    /// Simulated time of the game in progress, in milliseconds.
    elapsed_ms: u64,
    /// Ticks of the game in progress.
    ticks: u64,
    /// Total ticks across all games.
    total_ticks: u64,
    /// Wall-clock time of the slowest single tick so far.
    max_tick: Duration,
}

impl<G: Game> Recorder<G> {
    /// Wraps `inner`.
    pub(crate) fn new(inner: G) -> Self {
        Self {
            inner,
            stats: GameStats::default(),
            last: None,
            elapsed_ms: 0,
            ticks: 0,
            total_ticks: 0,
            max_tick: Duration::ZERO,
        }
    }

    /// The wrapped game.
    #[cfg(test)]
    pub(crate) const fn inner(&self) -> &G {
        &self.inner
    }

    /// Totals over every finished game.
    pub(crate) const fn stats(&self) -> &GameStats {
        &self.stats
    }

    /// The most recently finished game.
    #[cfg(test)]
    pub(crate) const fn last(&self) -> Option<&GameRecord> {
        self.last.as_ref()
    }

    /// Ticks run across all games, including the one in progress.
    pub(crate) const fn total_ticks(&self) -> u64 {
        self.total_ticks
    }

    /// Wall-clock time of the slowest single tick so far.
    pub(crate) const fn max_tick(&self) -> Duration {
        self.max_tick
    }

    /// The interval the session will wait, clamped as the session clamps it.
    fn interval_ms(&self) -> u64 {
        u64::from(self.inner.tick_interval_ms().max(1))
    }
}

impl<G: Game> Game for Recorder<G> {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn orientation(&self) -> Orientation {
        self.inner.orientation()
    }

    fn reset(&mut self, rng: &mut Rng) {
        self.inner.reset(rng);
        self.ticks = 0;
        // The session schedules the first tick one interval after the reset.
        self.elapsed_ms = self.interval_ms();
    }

    fn tick(&mut self, rng: &mut Rng) -> Status {
        let started = Instant::now();
        let status = self.inner.tick(rng);
        self.max_tick = self.max_tick.max(started.elapsed());
        self.ticks += 1;
        self.total_ticks += 1;
        match status {
            // The session waits one (post-tick) interval before the next tick.
            Status::Running => self.elapsed_ms = self.elapsed_ms.saturating_add(self.interval_ms()),
            Status::Over(outcome) => {
                let record = GameRecord {
                    outcome,
                    score: self.inner.score(),
                    duration_ms: self.elapsed_ms,
                    ticks: self.ticks,
                };
                self.stats.add(&record);
                self.last = Some(record);
            }
        }
        status
    }

    fn tick_interval_ms(&self) -> u32 {
        self.inner.tick_interval_ms()
    }

    fn render(&self, canvas: &mut Canvas<'_>, now_ms: u64) {
        self.inner.render(canvas, now_ms);
    }

    fn score(&self) -> u32 {
        self.inner.score()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retro_engine::canvas::Frame;
    use retro_engine::color::Rgbw;
    use retro_engine::session::{FADE_MS, HOLD_MS, Session};

    /// Ends after a fixed number of ticks with a scripted outcome per game,
    /// scoring one point per tick. Its interval grows each tick to check
    /// that durations follow the session's schedule.
    #[derive(Clone, Debug)]
    struct Fixed {
        length: u32,
        ticks: u32,
        outcomes: [Outcome; 3],
        games: usize,
    }

    impl Fixed {
        fn new(length: u32) -> Self {
            Self {
                length,
                ticks: 0,
                outcomes: [Outcome::Won, Outcome::Lost, Outcome::Ended],
                games: 0,
            }
        }
    }

    impl Game for Fixed {
        fn name(&self) -> &'static str {
            "fixed"
        }
        fn orientation(&self) -> Orientation {
            Orientation::Portrait
        }
        fn reset(&mut self, _rng: &mut Rng) {
            self.ticks = 0;
        }
        fn tick(&mut self, _rng: &mut Rng) -> Status {
            self.ticks += 1;
            if self.ticks >= self.length {
                let outcome = self.outcomes[self.games % self.outcomes.len()];
                self.games += 1;
                Status::Over(outcome)
            } else {
                Status::Running
            }
        }
        fn tick_interval_ms(&self) -> u32 {
            100 + self.ticks
        }
        fn render(&self, canvas: &mut Canvas<'_>, _now_ms: u64) {
            canvas.set(0, 0, Rgbw::white(9));
        }
        fn score(&self) -> u32 {
            self.ticks * 10
        }
    }

    /// Advances `session` deadline by deadline until `games` have finished,
    /// returning the simulated time of each game-over tick.
    fn run_games(session: &mut Session<Recorder<Fixed>>, games: u32) -> Vec<u64> {
        let mut now = 0;
        let mut over_at = Vec::new();
        while session.games_played() < games {
            now = session.next_deadline_ms().max(now + 1);
            let before = session.games_played();
            session.advance(now);
            if session.games_played() > before {
                over_at.push(now);
            }
        }
        over_at
    }

    #[test]
    fn delegates_everything() {
        let mut rec = Recorder::new(Fixed::new(3));
        let mut rng = Rng::from_seed([1, 2, 3, 4]);
        rec.reset(&mut rng);
        assert_eq!(rec.name(), "fixed");
        assert_eq!(rec.orientation(), Orientation::Portrait);
        assert_eq!(rec.tick(&mut rng), Status::Running);
        assert_eq!(rec.score(), 10);
        assert_eq!(rec.tick_interval_ms(), 101);
        let mut frame = Frame::new();
        rec.render(&mut Canvas::new(&mut frame, Orientation::Portrait), 0);
        assert_eq!(frame.get(0, 4), Some(Rgbw::white(9)));
        assert_eq!(rec.inner().ticks, 1);
        assert_eq!(rec.last(), None);
    }

    #[test]
    fn records_outcomes_scores_and_durations_through_a_session() {
        let mut session = Session::new(Recorder::new(Fixed::new(3)), Rng::from_seed([5; 4]), 0);
        let over_at = run_games(&mut session, 3);
        let rec = session.game();

        // The recorded duration must equal the session's own schedule: the
        // first game starts at 0, each later one when the fade finishes.
        let mut start = 0;
        let mut durations = Vec::new();
        for &end in &over_at {
            durations.push(end - start);
            start = end + HOLD_MS + FADE_MS;
        }
        // Intervals after reset, then after ticks 1 and 2: 100 + 101 + 102.
        assert!(durations.iter().all(|&d| d == 303), "{durations:?}");

        let stats = rec.stats();
        assert_eq!(stats.played, 3);
        assert_eq!((stats.won, stats.lost, stats.ended), (1, 1, 1));
        assert_eq!(stats.mean_duration_ms(), Some(303));
        assert_eq!(stats.min_duration_ms(), Some(303));
        assert_eq!(stats.max_duration_ms, 303);
        assert_eq!(stats.max_score, 30);
        assert_eq!(stats.mean_score(), Some(30.0));
        assert_eq!(
            rec.last(),
            Some(&GameRecord {
                outcome: Outcome::Ended,
                score: 30,
                duration_ms: 303,
                ticks: 3
            })
        );
        assert_eq!(rec.total_ticks(), 9);
    }

    #[test]
    fn stats_track_extremes() {
        let mut stats = GameStats::default();
        assert_eq!(stats.mean_duration_ms(), None);
        assert_eq!(stats.min_duration_ms(), None);
        assert_eq!(stats.mean_score(), None);
        for (duration_ms, score) in [(500, 4), (100, 9), (300, 2)] {
            stats.add(&GameRecord {
                outcome: Outcome::Lost,
                score,
                duration_ms,
                ticks: 1,
            });
        }
        assert_eq!(stats.played, 3);
        assert_eq!(stats.lost, 3);
        assert_eq!(stats.min_duration_ms(), Some(100));
        assert_eq!(stats.max_duration_ms, 500);
        assert_eq!(stats.mean_duration_ms(), Some(300));
        assert_eq!(stats.max_score, 9);
        assert_eq!(stats.mean_score(), Some(5.0));
    }
}
