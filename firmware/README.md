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

`cargo run` calls `scripts/picotool-load.sh`. It seals the ELF into
`<elf>.uf2` (see below) and runs `picotool load -u -v -x -t uf2 <elf>.uf2`.
picotool is taken from `$PICOTOOL`, then `PATH`, then
`~/.pico-sdk/picotool/*/picotool`. The sealed UF2 can also be copied onto
the BOOTSEL drive by hand; `cargo seal <elf> <out.uf2>` makes one without
flashing. The board must be in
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

## Self-healing firmware image

The RP2040 has no ECC, so the firmware keeps three copies of itself and
repairs whichever one disagrees with the other two. The policy is in
`logic/src/redundancy.rs` (with host tests that cut the power mid-write);
`src/redundancy.rs` runs it on the real flash.

| Flash range             | Contents                                         |
|-------------------------|--------------------------------------------------|
| `0x10000000` (slot A)   | the live image; seal in its last sector (`0x1007F000`) |
| `0x10080000` (slot B)   | backup, written by the firmware                  |
| `0x10100000` (slot C)   | backup, written by the firmware                  |
| `0x10180000`–end        | unused                                           |

* **Sealing.** The ELF carries an "unsealed" placeholder in slot A's seal
  sector. The `seal/` host tool replaces it with the image length and CRC-32
  and writes a UF2. The seal tells the firmware which sectors to protect,
  that A is intact, and whether the backups hold the same build.
* **At boot**, before anything else: if a backup's seal matches A's, every
  protected sector is compared across the three slots and the odd one out
  is rewritten from the other two; then A's CRC is checked. If A holds a
  new, intact build, it is copied into B and C first (about 2 s, once per
  new build). An unsealed image is left alone and runs unprotected.
* **While running**, one sector per second is checked the same way, so a
  full pass over a 64 KiB image takes about 17 s. A repair pauses both cores
  for roughly 60 ms.
* **Power cuts** cannot make things worse: a sector is only erased when the
  other two copies agree, and each backup's seal is written last. The one
  window that stays open is a cut while a sector of A that the boot path
  needs is being rewritten, since A is the only copy the boot ROM can run.

The image must stay under 508 KiB (slot size minus the seal sector); the
linker enforces it.

## Checks

```sh
cargo clippy --release --all-targets  # also with --features layout-test / usb-log
cargo test-logic                      # host unit tests for logic/ and seal/ (alias)
cargo clippy-logic                    # clippy for logic/ and seal/ on the host (alias)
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
| dim cyan pulse                  | a corrupted flash sector was repaired since boot (logged with `usb-log`) |
| dim blue pulse                  | the image was flashed unsealed: no redundancy             |
| dim magenta pulse               | redundancy is broken: a sector could not be repaired, the image fails its CRC, or the boot check refused to write |
| 1 red blink every 2 s (first minute) | previous run was reset by the watchdog (hang)       |
| 2 red blinks every 2 s (first minute) | previous run panicked or hard-faulted              |

Cyan, blue and magenta take precedence over amber.

## Layout

* `src/main.rs`: boot sequence and the threading model (read this first).
* `src/board.rs`: every pin and hardware constant.
* `src/sim.rs`: core 1, the game director.
* `src/panel.rs`, `src/input.rs`, `src/status.rs`, `src/watchdog.rs`: core 0 tasks.
* `src/redundancy.rs`: boot check and scrub task for the triple-redundant image.
* `src/entropy.rs`, `src/reset.rs`, `src/panic.rs`, `src/bootloader.rs`, `src/usb_log.rs`.
* `logic/`: hardware-independent policy with host unit tests.
* `seal/`: host tool that seals an ELF into a UF2.
