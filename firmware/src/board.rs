//! Every pin assignment and hardware constant of the board, in one place.
//!
//! The hardware is a Pimoroni Tiny2040 (RP2040, 2 MB W25Q16 flash) wired by
//! hand to an Adafruit `NeoPixel` Shield with 40 SK6812 RGBW pixels. If a
//! hardware fact turns out to be wrong, the fix is a single change here (or,
//! for the chain layout and power model, in `retro_engine::board`). The
//! wire colour order and chain layout were confirmed on the hardware with
//! the `layout-test` build.
//!
//! | Function               | Pin             | Notes                                       |
//! |------------------------|-----------------|---------------------------------------------|
//! | `NeoPixel` data         | GP7             | PIO0 SM0 + DMA, 800 kHz, 32 bits per pixel  |
//! | Mode button            | GP27            | to GND, internal pull-up, active-low        |
//! | Status LED red/green/blue | GP18/GP19/GP20 | on-board RGB LED, active-low, PWM          |
//! | Entropy (floating ADC) | GP26, GP28, GP29 | must stay unconnected                      |

use embassy_rp::flash::{Blocking, Flash};
use embassy_rp::peripherals::{
    ADC, ADC_TEMP_SENSOR, CORE1, DMA_CH0, FLASH, PIN_7, PIN_18, PIN_19, PIN_20, PIN_26, PIN_27,
    PIN_28, PIN_29, PIO0, PWM_SLICE1, PWM_SLICE2, USB, WATCHDOG,
};
use embassy_rp::pio_programs::ws2812::Grbw;
use embassy_rp::{Peri, bind_interrupts, dma, pio};

bind_interrupts!(
    /// Interrupt handlers for the peripherals the firmware uses. All of them
    /// are enabled from, and therefore serviced on, core 0.
    pub(crate) struct Irqs {
        PIO0_IRQ_0 => pio::InterruptHandler<PIO0>;
        DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>;
        #[cfg(feature = "usb-log")]
        USBCTRL_IRQ => embassy_rp::usb::InterruptHandler<USB>;
    }
);

/// The mode button pin (GP27); see [`Board::button`].
pub(crate) type ButtonPin = Peri<'static, PIN_27>;

/// Size of the Tiny2040 (2 MB variant)'s flash, for the flash driver. Must
/// match `memory.x`.
pub(crate) const FLASH_SIZE_BYTES: usize = 2 * 1024 * 1024;

/// The blocking flash driver type: reads the flash chip's unique ID for
/// entropy, then keeps the redundant firmware image healthy.
pub(crate) type BoardFlash = Flash<'static, FLASH, Blocking, FLASH_SIZE_BYTES>;

/// Byte order the pixels expect on the wire: green, red, blue, white (the
/// SK6812 RGBW convention). **Confirmed on the hardware** with the
/// `layout-test` build (2026-12-06).
///
/// **Bit timing:** embassy-rp's WS2812 PIO program emits WS2812 timing
/// (1.25 µs bits; T0H 250 ns, T1H 875 ns), not the SK6812 datasheet's
/// (T0H 0.3 µs, T1H 0.6 µs, ±0.15 µs). T1H is 125 ns over the SK6812
/// window. That is common practice and the panel reads it correctly, but if
/// pixels glitch, suspect this next to the marginal 3.3 V data level. The
/// timing is fixed inside embassy-rp, so changing it needs a custom PIO
/// driver.
pub(crate) type WireOrder = Grbw;

// The chain layout, power model and brightness levels are shared with the
// simulator, so they live in the engine's board profile: correct them
// there, not here.
pub(crate) use retro_engine::board::{
    BRIGHTNESS_LEVELS, DEFAULT_BRIGHTNESS_INDEX, PANEL_LAYOUT, POWER_MODEL,
};

/// The status LED's PWM counter wraps after `STATUS_PWM_TOP + 1` counts of
/// the 125 MHz system clock (≈ 1.9 kHz, far above visible flicker).
pub(crate) const STATUS_PWM_TOP: u16 = 0xFEFF;

/// PWM counts per unit of 8-bit duty: duty 255 gives a compare value of
/// `STATUS_PWM_TOP + 1`, i.e. always on.
pub(crate) const STATUS_PWM_COUNTS_PER_STEP: u16 = (STATUS_PWM_TOP / 255) + 1;

const _: () = assert!(STATUS_PWM_COUNTS_PER_STEP as u32 * 255 == STATUS_PWM_TOP as u32 + 1);

/// Everything the LED output task needs.
pub(crate) struct PanelResources {
    /// PIO block that generates the `NeoPixel` waveform.
    pub(crate) pio: Peri<'static, PIO0>,
    /// DMA channel that feeds the PIO state machine.
    pub(crate) dma: Peri<'static, DMA_CH0>,
    /// `NeoPixel` data out (GP7). Arduino D6 on the shield; the shield is
    /// hand-wired, so nothing assumes Arduino numbering.
    pub(crate) data: Peri<'static, PIN_7>,
}

/// The on-board RGB status LED (active-low: the pins sink the LED current).
pub(crate) struct StatusLedResources {
    /// PWM slice driving the red (A) and green (B) channels.
    pub(crate) pwm_red_green: Peri<'static, PWM_SLICE1>,
    /// PWM slice driving the blue (A) channel.
    pub(crate) pwm_blue: Peri<'static, PWM_SLICE2>,
    /// Red cathode (GP18).
    pub(crate) red: Peri<'static, PIN_18>,
    /// Green cathode (GP19).
    pub(crate) green: Peri<'static, PIN_19>,
    /// Blue cathode (GP20).
    pub(crate) blue: Peri<'static, PIN_20>,
}

/// Everything the boot-time entropy collection reads.
pub(crate) struct EntropyResources {
    /// The ADC.
    pub(crate) adc: Peri<'static, ADC>,
    /// The on-die temperature sensor's ADC channel.
    pub(crate) temp_sensor: Peri<'static, ADC_TEMP_SENSOR>,
    /// Floating ADC input A0 (GP26). Must stay unconnected.
    pub(crate) noise_a0: Peri<'static, PIN_26>,
    /// Floating ADC input A2 (GP28). Must stay unconnected.
    pub(crate) noise_a2: Peri<'static, PIN_28>,
    /// Floating ADC input A3 (GP29). Must stay unconnected.
    pub(crate) noise_a3: Peri<'static, PIN_29>,
}

/// The board's peripherals, split by function and named for what they do.
///
/// [`Board::new`] is the only place that knows which RP2040 pin or block
/// serves which purpose; everything else receives these named handles.
pub(crate) struct Board {
    /// The `NeoPixel` panel.
    pub(crate) panel: PanelResources,
    /// Mode button (GP27). **Assumed wiring:** a momentary switch between
    /// GP27 and GND, read with the RP2040's internal pull-up, so pressed
    /// reads low. GP27 is also ADC1, which is why it is not an entropy
    /// source.
    pub(crate) button: ButtonPin,
    /// The on-board status LED.
    pub(crate) status_led: StatusLedResources,
    /// Boot-time entropy sources.
    pub(crate) entropy: EntropyResources,
    /// The QSPI flash: the redundant firmware image, and the chip's unique
    /// ID (uncredited entropy context).
    pub(crate) flash: Peri<'static, FLASH>,
    /// The hardware watchdog.
    pub(crate) watchdog: Peri<'static, WATCHDOG>,
    /// The second CPU core.
    pub(crate) core1: Peri<'static, CORE1>,
    /// The USB controller (used only by the `usb-log` feature).
    #[cfg_attr(not(feature = "usb-log"), allow(dead_code))]
    pub(crate) usb: Peri<'static, USB>,
}

impl Board {
    /// Splits the HAL's peripherals into named board resources.
    pub(crate) fn new(p: embassy_rp::Peripherals) -> Self {
        Self {
            panel: PanelResources {
                pio: p.PIO0,
                dma: p.DMA_CH0,
                data: p.PIN_7,
            },
            button: p.PIN_27,
            status_led: StatusLedResources {
                pwm_red_green: p.PWM_SLICE1,
                pwm_blue: p.PWM_SLICE2,
                red: p.PIN_18,
                green: p.PIN_19,
                blue: p.PIN_20,
            },
            entropy: EntropyResources {
                adc: p.ADC,
                temp_sensor: p.ADC_TEMP_SENSOR,
                noise_a0: p.PIN_26,
                noise_a2: p.PIN_28,
                noise_a3: p.PIN_29,
            },
            flash: p.FLASH,
            watchdog: p.WATCHDOG,
            core1: p.CORE1,
            usb: p.USB,
        }
    }
}
