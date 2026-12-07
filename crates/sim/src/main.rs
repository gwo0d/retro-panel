//! Host-side terminal simulator for the retro panel.
//!
//! Runs the same `retro-games` code the firmware runs, either in real time
//! with the panel drawn in the terminal (Enter acts as the mode button), or
//! headless as a soak test that plays many games in simulated time and
//! reports outcome and timing statistics. Run with `--help` for options.

mod cli;
mod realtime;
mod recorder;
mod render;
mod soak;

use std::process::ExitCode;

use cli::{Command, Options, Run, Seed};

/// Exit code for an invalid command line (the BSD `EX_USAGE` convention).
const EXIT_USAGE: u8 = 64;

fn main() -> ExitCode {
    let options = match cli::parse(std::env::args().skip(1)) {
        Ok(Command::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(Command::Run(options)) => options,
        Err(err) => {
            eprintln!("error: {err}\n\n{}", cli::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };
    run(options)
}

fn run(options: Options) -> ExitCode {
    let seed = options.seed.unwrap_or_else(Seed::from_os);
    match options.run {
        Run::RealTime {
            speed,
            output_preview,
        } => match realtime::run(options.mode, seed, speed, output_preview) {
            Ok(()) => {
                // Repeat the seed outside the redrawn area so it survives.
                println!("seed: {seed}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: terminal I/O failed: {err}");
                ExitCode::FAILURE
            }
        },
        Run::Headless(limits) => {
            eprintln!(
                "headless soak: mode {}, seed {seed}, {} per game",
                cli::mode_slug(options.mode),
                match limits.games {
                    Some(n) => format!("{n} games or {} sim minutes", limits.sim_minutes),
                    None => format!("{} sim minutes", limits.sim_minutes),
                }
            );
            let reports = soak::soak(options.mode, seed, limits);
            print!("{}", soak::format_table(&reports));
            let panicked = reports
                .iter()
                .filter(|r| r.stop == soak::StopReason::Panicked)
                .count();
            if panicked == 0 {
                ExitCode::SUCCESS
            } else {
                eprintln!("{panicked} game(s) panicked; replay with --seed {seed}");
                ExitCode::FAILURE
            }
        }
    }
}
