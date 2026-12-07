# Retro panel

Firmware for a small light display: a Pimoroni Tiny2040 (RP2040, 2 MB) drives an
Adafruit NeoPixel Shield (40 SK6812 RGBW pixels, 8 × 5). The panel shows five
retro-style games, each **played live by an on-device AI** that decides from the
current game state every tick:

| Game    | Layout    | The AI player                                                          |
|---------|-----------|------------------------------------------------------------------------|
| Snake   | landscape | follows a random Hamiltonian cycle, taking provably safe shortcuts     |
| Stacker | portrait  | gravity-aware placement search with one-piece lookahead, played input by input |
| Rally   | landscape | two AIs predict the ball's bounces, with human-like delays and errors |
| Bricks  | portrait  | simulates the ball to choose where on the paddle to strike it          |
| Racer   | portrait  | plans a path through the visible traffic in space and time            |

The mode button steps through *Showcase* (rotates through the games by itself)
and each game. A longer press changes brightness; holding it for 5 s reboots into
the USB bootloader.

## Hardware

| Function      | Pin  | Notes                                                       |
|---------------|------|-------------------------------------------------------------|
| NeoPixel data | GP7  | GRBW, progressive rows from the top-left (confirmed)         |
| Mode button   | GP27 | momentary switch to GND, internal pull-up                   |
| Noise inputs  | GP26, GP28, GP29 | leave unconnected: they seed the random generator |

The RP2040 drives 3.3 V data into 5 V pixels, which is marginal. If the panel
glitches, add a 74AHCT125 level shifter. The firmware caps the panel's current
at about 450 mA so it is safe on USB power.

## Layout

| Path            | What                                                                     |
|-----------------|--------------------------------------------------------------------------|
| `crates/engine` | `no_std` core: canvas, colour, PRNG, entropy conditioning, output pipeline, sessions |
| `crates/games`  | the five games and their AI players, and the mode director                |
| `crates/sim`    | terminal simulator and headless AI soak test for the host                 |
| `firmware/`     | the RP2040 firmware (embassy), a separate cargo workspace                 |

Both cores are used: core 1 runs the games and AI; core 0 drives the LEDs (PIO +
DMA), the button, the watchdog supervisor and the status LED. The PRNG is seeded
at boot from health-tested hardware noise (floating ADC inputs, the temperature
sensor and the ring oscillator).

## Building

```sh
cargo test --release                       # host tests (engine, games, simulator)
cargo run -p retro-sim                     # watch the games in the terminal; Enter = button
cargo run --release -p retro-sim -- --headless --sim-minutes 120   # AI soak statistics

cd firmware
cargo run --release                        # build and flash (board in BOOTSEL mode)
cargo test-logic                           # host tests for the firmware's logic
```

See [`firmware/README.md`](firmware/README.md) for flashing, the button and
status-LED reference, and the `layout-test` and `usb-log` features.
