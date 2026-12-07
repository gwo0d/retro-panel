# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

This is Rust firmware for a light display. A Pimoroni Tiny2040 (RP2040, **2 MB flash**) drives an **Adafruit NeoPixel Shield – 40 RGBW** (Adafruit #2864, warm white; 40 SK6812 RGBW pixels, 8 wide × 5 tall in landscape). The shield is hand-wired to the Tiny2040: data on GP7, and a mode button on GP27 wired to GND with the internal pull-up. The panel shows retro-style games. Each game is **played by an on-device AI** that decides from the live game state on every tick.

## Requirements the user set (hold to these)

- **Real players, not scripts.** Each game splits into *rules* (state, legal moves) and a *player* (AI). `Game::tick` asks the player for one decision and then applies it under the rules, like controller input. Players see only what a human would see on screen (for example, Stacker sees the current and next piece, never the bag). Never use pre-recorded move lists.
- **Use both cores.** Core 1 runs the simulation and AI (the `Director`). Core 0 does I/O: LED output, button, watchdog supervisor and status LED.
- **Robust randomness.** At boot the PRNG seed comes from health-tested hardware noise, never from a constant.
- **Production quality.** `no_std`, no heap, no reachable panics, integer/fixed-point math in per-tick code (the Cortex-M0+ has no FPU), bounded work per tick, `clippy::pedantic` clean, and tests for everything that isn't hardware.
- **Don't use trademarked game names** (Tetris, Pong, Breakout, Arkanoid) in code or docs. The games are called Snake, Stacker, Rally, Bricks and Racer.

## Commands

The host workspace is at the repo root and holds `crates/engine`, `crates/games` and `crates/sim`:

```sh
cargo test --release                      # all host tests (release: the AI soak tests are slow in debug)
cargo test --release -p retro-games stacker   # one game's tests (filter by module path)
cargo test -p retro-engine rng::tests::matches_reference_vector   # a single test
cargo clippy --all-targets                # must be zero warnings
cargo fmt
cargo run -p retro-sim                    # real-time terminal simulator; Enter = button, q = quit
cargo run -p retro-sim -- --mode snake --speed 4 --output-preview
cargo run --release -p retro-sim -- --headless --seed 7 --sim-minutes 120   # AI soak: per-game win/loss/length table, slowest tick
```

The firmware in `firmware/` is a **separate cargo workspace**: the root excludes it, and its `.cargo/config.toml` defaults to `thumbv6m-none-eabi`. Run these from `firmware/`:

```sh
cargo build --release                     # also: --features layout-test | usb-log
cargo run --release                       # seal, then flash via scripts/picotool-load.sh (board must be in BOOTSEL)
cargo clippy --release --all-targets
cargo test-logic                          # host tests for firmware/logic and firmware/seal (alias in .cargo/config.toml)
cargo clippy-logic
cargo seal <elf> <out.uf2>                # seal a build into a UF2 without flashing
cargo fmt                                 # never `cargo fmt --all` here: it reformats ../crates too
```

To get the board into BOOTSEL, either hold BOOT while plugging it in, or hold the mode button for 5 s on running firmware. picotool comes from `~/.pico-sdk/picotool/2.3.1/picotool/picotool`, installed by the VS Code Pico extension and not on `PATH`. There is no debug probe, so there's no defmt/RTT. Logging is USB CDC serial behind the `usb-log` feature.

## Architecture

**`crates/engine` (`retro-engine`)** is the hardware-independent core. Everything here is deterministic given its inputs, so the device, the tests and the simulator behave identically.
- `canvas`: a `Frame` is always landscape 8×5. Games draw through a `Canvas` in `Orientation::Landscape` (8×5) or `Portrait` (5×8, the panel turned 90° clockwise). Stacker, Bricks and Racer are portrait.
- `game::Game`: the trait every game implements.
- `session::Session`: paces ticks against `now_ms`, caps catch-up, and plays the hold-and-fade animation on game over before resetting.
- `output::OutputPipeline`: frame → wire. Applies brightness (perceptual), then γ 2.6 (lit pixels never go to 0), then the current limiter (`PowerModel`, a 450 mA budget for USB power), then `Layout` (chain order). The wire byte order (GRBW) is the driver's job, set in `firmware/src/board.rs`.
- `rng::Rng`: xoshiro128++, which uses only 32-bit ops and suits the M0+.
- `entropy`: `HealthMonitor` (the SP 800-90B repetition-count and adaptive-proportion tests) and `EntropyPool` (HalfSipHash absorb with credit accounting).

**`crates/games` (`retro-games`)** holds one module per game, with `rules`/`ai`/`render` submodules.
- `catalog::AnyGame` does enum dispatch, so there's no `dyn` and no allocation.
- `director::Director` runs the button's mode cycle: Showcase, then each game in turn. Showcase rotates games at game-over boundaries. Each mode change shows a mode card, then cross-fades into the game.
- To add a game: write the module, add a `GameKind` variant, an `AnyGame` arm and a `dispatch!` arm in `catalog.rs`. Then add it to `crates/sim/src/cli.rs` mode names.

**`crates/sim` (`retro-sim`)** is the std terminal simulator. Its headless soak wraps each game in a `Recorder` to collect outcomes. Use it to tune AI difficulty and game length; the target is roughly 30 s to 4 min per game.

**`firmware/`** is embassy-rp 0.10. Read `src/main.rs` first: it documents the threading model.
- Core 1 (`sim.rs`) owns the `Director`. It takes `NextMode` commands from a `Channel`, renders at about 60 Hz, publishes frames through a latest-value `Signal`, and bumps a heartbeat atomic.
- Core 0 tasks:
  - `panel.rs`: runs the `OutputPipeline` and the PIO/DMA `RgbwPioWs2812`, and owns the overlays and brightness.
  - `input.rs`: button timing (short press = next mode, long press = brightness, 5 s hold = bootloader).
  - `watchdog.rs`: feeds the watchdog only while both cores make progress.
  - `status.rs`: drives the on-board RGB LED.
- Cross-core primitives use `CriticalSectionRawMutex`, which is spinlock-backed. thumbv6m has no atomic read-modify-write, so atomics use load/store only and have a single writer.
- `entropy.rs` samples the floating ADC pins GP26/28/29, the temperature sensor and the ROSC random bit. Each source has its own health monitor and earns credit only after passing a full 512-sample start-up window. Round timing, the flash unique ID and the reset cause go in as uncredited context (the ADC and CPU clocks share the crystal, so timing is not credited). A failed source degrades the status LED instead of blocking boot.
- `redundancy.rs`: the **triple-redundant firmware image**. Flash holds three 512 KiB slots (A live at `0x10000000`, backups B and C after it). Slot A's last sector holds a 16-byte seal (image length + CRC-32); the ELF links an "unsealed" placeholder there (`memory.x`), and the `firmware/seal` host tool replaces it when it writes the UF2, which the runner does on every `cargo run`. At boot, before entropy collection, `boot_check` copies a new build into B and C, or votes on every protected sector and rewrites the odd copy out. Then `scrub_task` checks one sector per second. The policy and its power-cut tests are in `logic/src/redundancy/`. Rule: never erase a sector unless the other two copies agree, and write each backup's seal last. An unsealed image is never touched.
- `panic.rs`, `reset.rs`: on a panic or HardFault the firmware arms the watchdog and parks, so the board resets. Watchdog scratch registers record why, and the status LED reports it on the next boot.
- `board.rs` holds every pin and hardware constant. `firmware/logic` is the hardware-free policy (button state machine, supervisor, entropy collection, overlays, frame pacing), unit-tested on the host.

## Hardware facts and assumptions

- **SK6812 timing:** 800 kHz; T0H 0.3 µs, T1H 0.6 µs, ±0.15 µs; reset ≥ 80 µs. The firmware's driver (embassy-rp's WS2812 PIO program) actually emits T0H 250 ns and T1H 875 ns, which is over the SK6812 window. It works on the confirmed hardware, but it's a suspect if pixels glitch (see `WireOrder` in `firmware/src/board.rs`).
- **Logic level:** V_IH is about 3.4 V at VDD = 5 V, so the RP2040's 3.3 V data is marginal. If the display glitches, add a 74AHCT125 level shifter or run the shield at about 4.5 V.
- **Confirmed on hardware** (with the `layout-test` build, 2026-12-06):
  - **Wire order:** GRBW (`WireOrder` in `firmware/src/board.rs`).
  - **Chain layout:** progressive rows starting top-left (`retro_engine::board::PANEL_LAYOUT`).

  Use the `layout-test` feature again if the panel is ever replaced; `firmware/README.md` explains how to read it.
- **Current per pixel:** not published. `PowerModel::SK6812_RGBW_USB` assumes 18 mA per colour channel and 20 mA for white.
- **GP27** is the button, so ADC1 isn't a noise source.
- **Flash writes** go through embassy-rp's driver. It pauses core 1 and runs the operation from RAM with core 0's interrupts off, so a sector rewrite freezes both cores for about 60 ms. It re-enters XIP using a RAM copy of slot A's `BOOT2`.
