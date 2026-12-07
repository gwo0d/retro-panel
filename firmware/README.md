# Retro panel firmware (RP2040)

Embassy-based Rust firmware for a Pimoroni Tiny2040 (2 MB) driving an
Adafruit NeoPixel Shield (40 RGBW, 8 × 5). Games and their AI players come
from `../crates/games`; this package is the hardware layer.

This is its own cargo workspace (the root workspace excludes `firmware/`).
`.cargo/config.toml` makes `thumbv6m-none-eabi` the default target.

## Build and flash

```sh
cd firmware
cargo build --release                 # target/thumbv6m-none-eabi/release/retro-panel-firmware
cargo run --release                   # build, then load and start it with picotool
```

`cargo run` calls `scripts/picotool-load.sh`, which runs
`picotool load -u -v -x -t elf <elf>`. picotool is taken from `$PICOTOOL`,
then `PATH`, then `~/.pico-sdk/picotool/*/picotool`. The board must be in
BOOTSEL mode: hold BOOT while plugging in or pressing RESET, or hold the
mode button for 5 s while the firmware is running.

Features (all off by default):

| Feature       | Effect                                                                 |
|---------------|------------------------------------------------------------------------|
| `layout-test` | Replaces the games with the chain-order / colour-order test pattern.    |
| `usb-log`     | Logs over USB serial (`screen /dev/tty.usbmodem* 115200`).              |

```sh
cargo run --release --features layout-test
cargo run --release --features usb-log
```

## Checks

```sh
cargo clippy --release --all-targets  # also with --features layout-test / usb-log
cargo test-logic                      # host unit tests for logic/ (alias)
cargo clippy-logic                    # clippy for logic/ on the host (alias)
cargo fmt                             # not `--all`: that also reformats ../crates
```

## Verifying the panel layout and colour order

The shield's chain order and byte order are undocumented. The values in
`../crates/engine/src/board.rs` (`PANEL_LAYOUT`, shared with the simulator)
and `src/board.rs` (`WireOrder`: GRBW, progressive rows from the top-left)
have been **confirmed on the hardware** with this test. To check a
replacement panel, flash the `layout-test` build and watch:

1. **Chain walk** (10 s): strip index 0, 1, … 39 light one at a time
   (earlier ones stay dim). Colour changes every 8 indices: red, green,
   blue, white, yellow. Where index 0 appears is the first pixel's corner;
   if consecutive colours run in alternating directions the rows are
   serpentine.
2. **Corners** (5 s): top-left red, top-right green, bottom-left blue,
   bottom-right white, with a dim white gradient along the top row
   brightening to the right (panel in landscape, as normally viewed).

Fix `PANEL_LAYOUT` in `../crates/engine/src/board.rs` if the corners are in
the wrong places, and `WireOrder` in `src/board.rs` if red and green are
swapped or white shows as a colour. A short press
restarts the pattern; a long press changes brightness.

## Button

| Hold          | Effect                                                            |
|---------------|-------------------------------------------------------------------|
| < 0.6 s       | next mode                                                         |
| 0.8 s – 2 s   | next brightness level (shown as dots for 0.8 s)                   |
| 2 s – 5 s     | red bar fills the panel; release to cancel                        |
| ≥ 5 s         | reboot into the USB bootloader (BOOTSEL)                          |

Wiring assumption: a momentary switch from GP27 to GND (internal pull-up).

## Status LED (on-board RGB)

| Pattern                         | Meaning                                                   |
|---------------------------------|-----------------------------------------------------------|
| dim green pulse every 3 s       | healthy                                                   |
| dim amber pulse                 | an entropy source failed its health test, or the pool did not fill |
| 1 red blink every 2 s (first minute) | previous run was reset by the watchdog (hang)       |
| 2 red blinks every 2 s (first minute) | previous run panicked or hard-faulted              |

## Layout

* `src/main.rs`: boot sequence and the threading model (read this first).
* `src/board.rs`: every pin and hardware constant.
* `src/sim.rs`: core 1, the game director.
* `src/panel.rs`, `src/input.rs`, `src/status.rs`, `src/watchdog.rs`: core 0 tasks.
* `src/entropy.rs`, `src/reset.rs`, `src/panic.rs`, `src/bootloader.rs`, `src/usb_log.rs`.
* `logic/`: hardware-independent policy with host unit tests.
