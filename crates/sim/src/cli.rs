//! Command-line parsing.
//!
//! Hand-rolled over `std::env::args` so the simulator has no dependencies
//! beyond the workspace crates. Parsing is a pure function of the argument
//! list, which keeps it unit-testable.

use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

use retro_games::catalog::GameKind;
use retro_games::director::Mode;

/// Usage text printed for `--help` and after argument errors.
pub(crate) const USAGE: &str = "\
retro-sim: terminal simulator for the retro panel

USAGE:
    retro-sim [OPTIONS]

OPTIONS:
    --mode <MODE>         showcase | snake | stacker | rally | bricks | racer
                          (default: showcase)
    --seed <SEED>         a u64, or four u32 words separated by commas
                          (decimal or 0x-prefixed hex). Default: fresh
                          entropy from the OS, so runs differ. The seed in
                          use is always printed so a run can be replayed.
    --speed <FACTOR>      simulated-time multiplier for real-time mode,
                          e.g. 0.5 or 4 (default: 1)
    --output-preview      real-time mode: show the frame after the LED output
                          pipeline (brightness, gamma, current limit) and the
                          estimated supply current
    --headless            soak test: run simulated time as fast as possible
                          without rendering and print per-game statistics
    --games <N>           headless: stop each game's soak after N games
    --sim-minutes <M>     headless: stop each game's soak after M simulated
                          minutes (default: 60, or 1440 as a safety cap when
                          --games is given)
    -h, --help            print this help

REAL-TIME CONTROLS:
    Enter                 the panel button: next mode
    q then Enter          quit
";

/// Simulated-minute budget per game when neither `--games` nor
/// `--sim-minutes` is given.
pub(crate) const DEFAULT_SIM_MINUTES: u64 = 60;
/// Simulated-minute cap per game when only `--games` is given, so a game
/// that never ends (or a placeholder) can't hang the soak.
pub(crate) const GAMES_SAFETY_CAP_MINUTES: u64 = 24 * 60;
/// Largest accepted `--speed`. Beyond this the real-time loop would spend
/// whole frames catching up, and headless mode is the better tool.
pub(crate) const MAX_SPEED: f64 = 1_000.0;
/// Largest accepted `--sim-minutes` (one simulated year), which keeps the
/// millisecond arithmetic far from overflow.
pub(crate) const MAX_SIM_MINUTES: u64 = 366 * 24 * 60;

/// A 128-bit PRNG seed, as accepted by
/// [`Rng::from_seed`](retro_engine::rng::Rng::from_seed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seed(pub(crate) [u32; 4]);

impl Seed {
    /// A seed drawn from the OS: std's `RandomState` is keyed from the OS
    /// random source, and the wall clock is mixed in for good measure.
    pub(crate) fn from_os() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let a = RandomState::new().hash_one((nanos, std::process::id()));
        let b = RandomState::new().hash_one((a, nanos));
        Self([a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32])
    }

    /// Parses a single u64 (split into the low two words) or four
    /// comma-separated u32 words.
    fn parse(text: &str) -> Result<Self, CliError> {
        let invalid = || CliError::InvalidValue {
            option: "--seed",
            value: text.to_owned(),
            expected: "a u64 or four comma-separated u32 words",
        };
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        match parts.as_slice() {
            [single] => {
                let v = parse_u64(single).ok_or_else(invalid)?;
                Ok(Self([v as u32, (v >> 32) as u32, 0, 0]))
            }
            [a, b, c, d] => {
                let mut words = [0u32; 4];
                for (word, part) in words.iter_mut().zip([a, b, c, d]) {
                    *word = parse_u64(part)
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or_else(invalid)?;
                }
                Ok(Self(words))
            }
            _ => Err(invalid()),
        }
    }
}

/// Prints in the four-word form `--seed` accepts, so it can be pasted back.
impl fmt::Display for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = self.0;
        write!(
            f,
            "{:#010x},{:#010x},{:#010x},{:#010x}",
            words[0], words[1], words[2], words[3]
        )
    }
}

/// Parses decimal or `0x`-prefixed hexadecimal.
fn parse_u64(text: &str) -> Option<u64> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// When a headless soak of one game stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SoakLimits {
    /// Stop after this many finished games, if set.
    pub(crate) games: Option<u32>,
    /// Stop once simulated time reaches this many minutes.
    pub(crate) sim_minutes: u64,
}

/// What the simulator should do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Run {
    /// Render to the terminal against the wall clock.
    RealTime {
        /// Simulated-time multiplier.
        speed: f64,
        /// Show the post-pipeline LED values instead of the logical frame.
        output_preview: bool,
    },
    /// Soak test without rendering.
    Headless(SoakLimits),
}

/// Fully parsed options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Options {
    /// The starting mode (real time) or the game(s) to soak (headless).
    pub(crate) mode: Mode,
    /// The seed, or `None` to draw one from the OS.
    pub(crate) seed: Option<Seed>,
    /// Real-time or headless, with their mode-specific settings.
    pub(crate) run: Run,
}

/// The outcome of parsing the command line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    /// `--help` was given.
    Help,
    /// Run the simulator.
    Run(Options),
}

/// Why the command line was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CliError {
    /// An argument that isn't a known option.
    UnknownArgument(String),
    /// An option that needs a value came last.
    MissingValue(&'static str),
    /// An option's value didn't parse or is out of range.
    InvalidValue {
        /// The option.
        option: &'static str,
        /// The rejected value.
        value: String,
        /// A description of what is accepted.
        expected: &'static str,
    },
    /// The same option was given twice.
    Duplicate(&'static str),
    /// An option that only applies to the other run mode.
    Conflict {
        /// The option that doesn't apply.
        option: &'static str,
        /// The mode it requires.
        requires: &'static str,
    },
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownArgument(arg) => write!(f, "unknown argument '{arg}'"),
            Self::MissingValue(option) => write!(f, "{option} needs a value"),
            Self::InvalidValue {
                option,
                value,
                expected,
            } => write!(f, "invalid {option} '{value}': expected {expected}"),
            Self::Duplicate(option) => write!(f, "{option} given more than once"),
            Self::Conflict { option, requires } => {
                write!(f, "{option} only applies {requires}")
            }
        }
    }
}

impl std::error::Error for CliError {}

/// The command-line name of a game, as accepted by `--mode`.
pub(crate) const fn game_slug(kind: GameKind) -> &'static str {
    // Exhaustive on purpose: a new game must be given a name here.
    match kind {
        GameKind::Snake => "snake",
        GameKind::Stacker => "stacker",
        GameKind::Rally => "rally",
        GameKind::Bricks => "bricks",
        GameKind::Racer => "racer",
    }
}

/// The command-line name of a mode.
pub(crate) const fn mode_slug(mode: Mode) -> &'static str {
    match mode {
        Mode::Showcase => "showcase",
        Mode::Game(kind) => game_slug(kind),
    }
}

/// The `--mode` names, for error messages. A test checks it (and the
/// usage text) against [`Mode::ALL`], so a new game can't be left out.
const MODE_LIST: &str = "showcase, snake, stacker, rally, bricks or racer";

fn parse_mode(text: &str) -> Result<Mode, CliError> {
    Mode::ALL
        .into_iter()
        .find(|&m| mode_slug(m).eq_ignore_ascii_case(text))
        .ok_or_else(|| CliError::InvalidValue {
            option: "--mode",
            value: text.to_owned(),
            expected: MODE_LIST,
        })
}

fn parse_speed(text: &str) -> Result<f64, CliError> {
    text.parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s > 0.0 && *s <= MAX_SPEED)
        .ok_or_else(|| CliError::InvalidValue {
            option: "--speed",
            value: text.to_owned(),
            expected: "a number greater than 0 and at most 1000",
        })
}

fn parse_games(text: &str) -> Result<u32, CliError> {
    text.parse::<u32>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| CliError::InvalidValue {
            option: "--games",
            value: text.to_owned(),
            expected: "a whole number of at least 1",
        })
}

fn parse_sim_minutes(text: &str) -> Result<u64, CliError> {
    text.parse::<u64>()
        .ok()
        .filter(|&m| (1..=MAX_SIM_MINUTES).contains(&m))
        .ok_or_else(|| CliError::InvalidValue {
            option: "--sim-minutes",
            value: text.to_owned(),
            expected: "a whole number of minutes from 1 to 527040",
        })
}

/// Stores `value` in `slot`, rejecting a second occurrence of `option`.
fn set_once<T>(slot: &mut Option<T>, option: &'static str, value: T) -> Result<(), CliError> {
    if slot.is_some() {
        return Err(CliError::Duplicate(option));
    }
    *slot = Some(value);
    Ok(())
}

/// Parses the arguments that follow the program name.
pub(crate) fn parse<I, S>(args: I) -> Result<Command, CliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut mode = None;
    let mut seed = None;
    let mut speed_factor = None;
    let mut games = None;
    let mut sim_minutes = None;
    let mut headless = false;
    let mut output_preview = false;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let arg = arg.as_ref();
        // Accept both `--opt value` and `--opt=value`.
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg, None),
        };
        let mut value = |option: &'static str| -> Result<String, CliError> {
            match &inline {
                Some(v) => Ok(v.clone()),
                None => args
                    .next()
                    .map(|v| v.as_ref().to_owned())
                    .ok_or(CliError::MissingValue(option)),
            }
        };
        match name {
            "-h" | "--help" => return Ok(Command::Help),
            "--mode" => set_once(&mut mode, "--mode", parse_mode(&value("--mode")?)?)?,
            "--seed" => set_once(&mut seed, "--seed", Seed::parse(&value("--seed")?)?)?,
            "--speed" => set_once(
                &mut speed_factor,
                "--speed",
                parse_speed(&value("--speed")?)?,
            )?,
            "--games" => set_once(&mut games, "--games", parse_games(&value("--games")?)?)?,
            "--sim-minutes" => set_once(
                &mut sim_minutes,
                "--sim-minutes",
                parse_sim_minutes(&value("--sim-minutes")?)?,
            )?,
            "--headless" if inline.is_none() => headless = true,
            "--output-preview" if inline.is_none() => output_preview = true,
            _ => return Err(CliError::UnknownArgument(arg.to_owned())),
        }
    }

    let run = if headless {
        if speed_factor.is_some() {
            return Err(CliError::Conflict {
                option: "--speed",
                requires: "in real-time mode (headless runs as fast as possible)",
            });
        }
        if output_preview {
            return Err(CliError::Conflict {
                option: "--output-preview",
                requires: "in real-time mode",
            });
        }
        let sim_minutes = sim_minutes.unwrap_or(if games.is_some() {
            GAMES_SAFETY_CAP_MINUTES
        } else {
            DEFAULT_SIM_MINUTES
        });
        Run::Headless(SoakLimits { games, sim_minutes })
    } else {
        if games.is_some() {
            return Err(CliError::Conflict {
                option: "--games",
                requires: "with --headless",
            });
        }
        if sim_minutes.is_some() {
            return Err(CliError::Conflict {
                option: "--sim-minutes",
                requires: "with --headless",
            });
        }
        Run::RealTime {
            speed: speed_factor.unwrap_or(1.0),
            output_preview,
        }
    };

    Ok(Command::Run(Options {
        mode: mode.unwrap_or(Mode::Showcase),
        seed,
        run,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Options {
        match parse(args) {
            Ok(Command::Run(options)) => options,
            other => panic!("expected options, got {other:?}"),
        }
    }

    fn err(args: &[&str]) -> CliError {
        parse(args).expect_err("expected an error")
    }

    #[test]
    fn defaults_are_real_time_showcase() {
        let o = run(&[]);
        assert_eq!(o.mode, Mode::Showcase);
        assert_eq!(o.seed, None);
        assert_eq!(
            o.run,
            Run::RealTime {
                speed: 1.0,
                output_preview: false
            }
        );
    }

    #[test]
    fn help_and_errors_name_every_mode() {
        for m in Mode::ALL {
            let slug = mode_slug(m);
            assert!(MODE_LIST.contains(slug), "MODE_LIST is missing {slug}");
            let usage_line = USAGE
                .lines()
                .find(|l| l.trim_start().starts_with("--mode"))
                .expect("usage documents --mode");
            assert!(usage_line.contains(slug), "USAGE is missing {slug}");
        }
    }

    #[test]
    fn every_mode_round_trips_through_its_slug() {
        for m in Mode::ALL {
            assert_eq!(run(&["--mode", mode_slug(m)]).mode, m);
        }
        assert_eq!(run(&["--mode=SNAKE"]).mode, Mode::Game(GameKind::Snake));
        assert!(matches!(
            err(&["--mode", "chess"]),
            CliError::InvalidValue {
                option: "--mode",
                ..
            }
        ));
    }

    #[test]
    fn seeds_parse_in_both_forms() {
        assert_eq!(
            run(&["--seed", "0x0000000200000001"]).seed,
            Some(Seed([1, 2, 0, 0]))
        );
        assert_eq!(
            run(&["--seed", "1,0x2, 3 ,4"]).seed,
            Some(Seed([1, 2, 3, 4]))
        );
        assert_eq!(
            run(&["--seed", "18446744073709551615"]).seed,
            Some(Seed([u32::MAX, u32::MAX, 0, 0]))
        );
        for bad in ["", "1,2,3", "1,2,3,4,5", "1,2,3,4294967296", "-1", "0xzz"] {
            assert!(
                matches!(err(&["--seed", bad]), CliError::InvalidValue { .. }),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn seed_display_parses_back() {
        let seed = Seed([0xDEAD_BEEF, 0, 7, u32::MAX]);
        assert_eq!(Seed::parse(&seed.to_string()), Ok(seed));
    }

    #[test]
    fn os_seeds_differ() {
        assert_ne!(Seed::from_os(), Seed::from_os());
    }

    #[test]
    fn speed_is_validated() {
        assert_eq!(
            run(&["--speed", "2.5", "--output-preview"]).run,
            Run::RealTime {
                speed: 2.5,
                output_preview: true
            }
        );
        for bad in ["0", "-1", "nan", "inf", "1001", "fast"] {
            assert!(
                matches!(err(&["--speed", bad]), CliError::InvalidValue { .. }),
                "{bad}"
            );
        }
    }

    #[test]
    fn headless_limits_and_defaults() {
        assert_eq!(
            run(&["--headless"]).run,
            Run::Headless(SoakLimits {
                games: None,
                sim_minutes: DEFAULT_SIM_MINUTES
            })
        );
        assert_eq!(
            run(&["--headless", "--games", "3"]).run,
            Run::Headless(SoakLimits {
                games: Some(3),
                sim_minutes: GAMES_SAFETY_CAP_MINUTES
            })
        );
        assert_eq!(
            run(&[
                "--games=3",
                "--sim-minutes=5",
                "--headless",
                "--mode",
                "rally"
            ]),
            Options {
                mode: Mode::Game(GameKind::Rally),
                seed: None,
                run: Run::Headless(SoakLimits {
                    games: Some(3),
                    sim_minutes: 5
                }),
            }
        );
        assert!(matches!(
            err(&["--headless", "--games", "0"]),
            CliError::InvalidValue { .. }
        ));
        assert!(matches!(
            err(&["--headless", "--sim-minutes", "0"]),
            CliError::InvalidValue { .. }
        ));
    }

    #[test]
    fn options_for_the_other_mode_are_rejected() {
        assert!(matches!(err(&["--games", "3"]), CliError::Conflict { .. }));
        assert!(matches!(
            err(&["--sim-minutes", "3"]),
            CliError::Conflict { .. }
        ));
        assert!(matches!(
            err(&["--headless", "--speed", "2"]),
            CliError::Conflict { .. }
        ));
        assert!(matches!(
            err(&["--headless", "--output-preview"]),
            CliError::Conflict { .. }
        ));
    }

    #[test]
    fn malformed_command_lines_are_rejected() {
        assert_eq!(err(&["--mode"]), CliError::MissingValue("--mode"));
        assert_eq!(
            err(&["--seed", "1", "--seed", "2"]),
            CliError::Duplicate("--seed")
        );
        assert_eq!(
            err(&["--bogus"]),
            CliError::UnknownArgument("--bogus".into())
        );
        assert_eq!(
            err(&["--headless=yes"]),
            CliError::UnknownArgument("--headless=yes".into())
        );
        assert_eq!(err(&["snake"]), CliError::UnknownArgument("snake".into()));
    }

    #[test]
    fn help_wins() {
        assert_eq!(parse(["--mode", "snake", "-h"]), Ok(Command::Help));
        assert_eq!(parse(["--help", "--bogus"]), Ok(Command::Help));
    }
}
