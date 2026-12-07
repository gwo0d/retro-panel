//! The LED output task (core 0): frames in, light out.
//!
//! Takes the newest frame published by core 1, runs it through the engine's
//! [`OutputPipeline`] (brightness, gamma, current limit, chain layout),
//! packs it in the board's wire colour order and streams it to the panel
//! through PIO0 with DMA.
//!
//! The task also owns the user brightness and the overlays the button asks
//! for (brightness indicator, bootloader warning), and it carries out the
//! reboot into the USB bootloader, because it is the one task that can make
//! sure the panel is dark first.

use embassy_futures::select::{Either3, select3};
use embassy_rp::peripherals::PIO0;
use embassy_rp::pio::Pio;
use embassy_rp::pio_programs::ws2812::{PioWs2812Program, RgbwPioWs2812};
use embassy_time::{Duration, Instant, Timer};
use fw_logic::brightness::BrightnessSelector;
use fw_logic::overlay::{BRIGHTNESS_INDICATOR_MS, Overlay, Overlays};
use retro_engine::PIXEL_COUNT;
use retro_engine::canvas::Frame;
use retro_engine::color::Rgbw;
use retro_engine::output::OutputPipeline;
use smart_leds::{RGBW, White};

use crate::board::{
    BRIGHTNESS_LEVELS, DEFAULT_BRIGHTNESS_INDEX, Irqs, PANEL_LAYOUT, POWER_MODEL, PanelResources,
    WireOrder,
};
use crate::bootloader;
use crate::ipc::{self, FRAMES, OUTPUT_COMMANDS, OUTPUT_PROGRESS, OutputCommand};

/// PIO state machine index used for the panel.
const PANEL_SM: usize = 0;

/// The panel driver: PIO0 state machine 0, one 32-bit word per pixel.
type PanelDriver = RgbwPioWs2812<'static, PIO0, PANEL_SM, PIXEL_COUNT, WireOrder>;

/// If no new frame arrives for this long, the last image is sent again.
/// This keeps the task's progress counter moving for the supervisor while
/// core 1 is between frames, and repairs any pixel corrupted by noise on
/// the marginal 3.3 V data line.
const REFRESH_INTERVAL: Duration = Duration::from_millis(100);

/// How long the "entering bootloader" notice is shown before the panel is
/// blanked and the chip reboots.
const BOOTLOADER_NOTICE: Duration = Duration::from_millis(600);

/// Words the PIO TX FIFO holds when joined for transmit only.
const TX_FIFO_WORDS: u64 = 8;
/// Time to shift one 32-bit RGBW word out at 800 kHz.
const WORD_US: u64 = 40;
/// The SK6812's minimum low time that latches a frame (datasheet: 80 µs).
const SK6812_RESET_US: u64 = 80;
/// Time from `RgbwPioWs2812::write` returning until the panel has latched
/// the frame.
///
/// `write` returns as soon as DMA has pushed the last word into the PIO, so
/// up to a full TX FIFO plus the word in the output shift register is still
/// to be sent; then the line must stay low for the reset time. Starting the
/// next write earlier runs the two frames together (the extra words pass
/// off the end of the chain and the new frame is lost), and rebooting
/// earlier leaves the last pixels showing the old image.
const LATCH_GUARD: Duration =
    Duration::from_micros((TX_FIFO_WORDS + 1) * WORD_US + SK6812_RESET_US);

/// The panel hardware plus the pipeline state.
struct Panel {
    driver: PanelDriver,
    pipeline: OutputPipeline,
    chain: [Rgbw; PIXEL_COUNT],
    wire: [RGBW<u8>; PIXEL_COUNT],
    /// When the last frame will have been sent and latched.
    latched_at: Instant,
}

impl Panel {
    /// Processes `frame` and sends it to the LEDs, after the previous frame
    /// has latched.
    async fn show(&mut self, frame: &Frame) {
        let stats = self.pipeline.render(frame, &mut self.chain);
        if stats.limited {
            log::trace!("current limit: frame dimmed to ~{} mA", stats.estimated_ma);
        }
        for (wire, px) in self.wire.iter_mut().zip(self.chain) {
            *wire = to_wire(px);
        }
        self.flush().await;
        self.driver.write(&self.wire).await;
        self.latched_at = Instant::now() + LATCH_GUARD;
    }

    /// Waits until the last frame sent has fully latched.
    async fn flush(&self) {
        Timer::at(self.latched_at).await;
    }

    /// Turns every LED off and waits until they really are.
    async fn blank(&mut self) {
        self.show(&Frame::new()).await;
        self.flush().await;
    }
}

/// Converts an engine pixel to the driver's pixel type. Byte *order* on
/// the wire is the driver's `WireOrder`; this only renames the channels.
const fn to_wire(px: Rgbw) -> RGBW<u8> {
    RGBW {
        r: px.r,
        g: px.g,
        b: px.b,
        a: White(px.w),
    }
}

/// Runs the panel forever.
#[embassy_executor::task]
pub(crate) async fn panel_task(res: PanelResources) -> ! {
    let Pio {
        mut common, sm0, ..
    } = Pio::new(res.pio, Irqs);
    let program = PioWs2812Program::new(&mut common);
    let driver = PanelDriver::with_color_order(&mut common, sm0, res.dma, Irqs, res.data, &program);

    let mut brightness = BrightnessSelector::new(&BRIGHTNESS_LEVELS, DEFAULT_BRIGHTNESS_INDEX);
    let mut pipeline = OutputPipeline::new(PANEL_LAYOUT, POWER_MODEL);
    pipeline.set_brightness(brightness.level());
    let mut panel = Panel {
        driver,
        pipeline,
        chain: [Rgbw::BLACK; PIXEL_COUNT],
        wire: [to_wire(Rgbw::BLACK); PIXEL_COUNT],
        latched_at: Instant::now(),
    };
    // Clear whatever the LEDs latched before the reset.
    panel.blank().await;

    let mut latest = Frame::new();
    let mut shown = Frame::new();
    let mut overlays = Overlays::default();
    loop {
        ipc::bump(&OUTPUT_PROGRESS);

        match select3(
            FRAMES.wait(),
            OUTPUT_COMMANDS.receive(),
            Timer::after(REFRESH_INTERVAL),
        )
        .await
        {
            Either3::First(frame) => latest = frame,
            Either3::Second(command) => match command {
                OutputCommand::CycleBrightness => {
                    let level = brightness.advance();
                    panel.pipeline.set_brightness(level);
                    log::info!("brightness: level {} ({level}/255)", brightness.index());
                    let indicator = Overlay::Brightness {
                        index: brightness.index() as u8,
                        count: BRIGHTNESS_LEVELS.len() as u8,
                    };
                    let until = Instant::now().as_millis() + BRIGHTNESS_INDICATOR_MS;
                    overlays.show_until(indicator, until);
                }
                OutputCommand::Hold(overlay) => overlays.set_held(overlay),
                OutputCommand::EnterBootloader => enter_bootloader(&mut panel).await,
            },
            Either3::Third(()) => {}
        }

        match overlays.current(Instant::now().as_millis()) {
            Some(overlay) => overlay.render(&mut shown),
            None => shown.clone_from(&latest),
        }
        panel.show(&shown).await;
    }
}

/// Shows the bootloader notice, blanks the panel (so it does not stay lit,
/// drawing current, while in the bootloader) and reboots once the blank
/// frame has latched on every pixel.
async fn enter_bootloader(panel: &mut Panel) -> ! {
    log::warn!("button held: rebooting into the USB bootloader");
    let mut notice = Frame::new();
    Overlay::EnteringBootloader.render(&mut notice);
    panel.show(&notice).await;
    Timer::after(BOOTLOADER_NOTICE).await;
    panel.blank().await;
    bootloader::reboot_to_usb_bootloader()
}
