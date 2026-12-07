//! Boot-time entropy collection: seeds the game PRNG from hardware noise.
//!
//! Runs once on core 0 before core 1 starts, with interrupts still quiet,
//! using blocking peripheral access. Each round reads every still-healthy
//! source once (see [`fw_logic::entropy::Source`] for the sources and their
//! entropy claims); the [`Collector`] health-checks and absorbs the
//! readings and decides when to stop. Uncredited context (the flash chip's
//! unique ID, the reset cause, the boot timestamp, and the cycle count of
//! every round) is mixed in as well: it makes boards and boots differ even
//! if every noise source were dead, but is never counted as entropy.
//!
//! Collection always terminates (bounded by [`fw_logic::entropy::MAX_ROUNDS`])
//! and always yields a seed; a failing source only degrades the result,
//! which is reported through the returned [`Report`].

use cortex_m::peripheral::SYST;
use cortex_m::peripheral::syst::SystClkSource;
use embassy_rp::adc::{self, Adc, Channel};
use embassy_rp::clocks::RoscRng;
use embassy_rp::gpio::Pull;
use embassy_time::Instant;
use fw_logic::entropy::{Collector, Report, SYST_RELOAD, Source, cycles_between};

use crate::board::{BoardFlash, EntropyResources};

/// Bytes in the flash chip's unique ID.
const FLASH_UID_LEN: usize = 8;

/// Free-running cycle counter used to time each sampling round.
///
/// The round time is mixed in as uncredited context only: the ADC and CPU
/// clocks share the 12 MHz crystal, so it varies little (see
/// [`fw_logic::entropy::Source`]).
struct CycleCounter {
    syst: Option<SYST>,
}

impl CycleCounter {
    /// Starts `SysTick` as a free-running down-counter, if nothing else has
    /// claimed it. Without it the round timing is simply left out.
    fn start() -> Self {
        let syst = cortex_m::Peripherals::take().map(|p| {
            let mut syst = p.SYST;
            syst.set_clock_source(SystClkSource::Core);
            syst.set_reload(SYST_RELOAD);
            syst.clear_current();
            syst.enable_counter();
            syst
        });
        Self { syst }
    }

    /// The current count, if the counter is running.
    fn now() -> u32 {
        SYST::get_current()
    }

    fn is_running(&self) -> bool {
        self.syst.is_some()
    }

    /// Stops `SysTick` again so it is left as it was found.
    fn stop(self) {
        if let Some(mut syst) = self.syst {
            syst.disable_counter();
        }
    }
}

/// Collects entropy and returns the PRNG seed plus a report.
///
/// `context` words are absorbed without credit (reset cause and so on).
pub(crate) fn gather(
    res: EntropyResources,
    flash: &mut BoardFlash,
    context: &[u32],
) -> ([u32; 4], Report) {
    let mut collector = Collector::new();

    absorb_board_identity(&mut collector, flash);
    for &word in context {
        collector.absorb_context(word);
    }
    let boot_ticks = Instant::now().as_ticks();
    collector.absorb_context(boot_ticks as u32);
    collector.absorb_context((boot_ticks >> 32) as u32);

    let mut adc = Adc::new_blocking(res.adc, adc::Config::default());
    // Floating inputs: no pulls, so the reading is pure pickup and noise.
    let mut inputs = [
        (Source::AdcGp26, Channel::new_pin(res.noise_a0, Pull::None)),
        (Source::AdcGp28, Channel::new_pin(res.noise_a2, Pull::None)),
        (Source::AdcGp29, Channel::new_pin(res.noise_a3, Pull::None)),
        (
            Source::TempSensor,
            Channel::new_temp_sensor(res.temp_sensor),
        ),
    ];

    let counter = CycleCounter::start();
    let mut round_start = CycleCounter::now();
    while collector.wants_more() {
        for (source, channel) in &mut inputs {
            if collector.is_active(*source) {
                // A failed conversion simply contributes nothing this round.
                if let Ok(raw) = adc.blocking_read(channel) {
                    offer(&mut collector, *source, u32::from(raw));
                }
            }
        }
        if collector.is_active(Source::RingOscillator) {
            offer(
                &mut collector,
                Source::RingOscillator,
                u32::from(RoscRng::next_u8()),
            );
        }
        let round_end = CycleCounter::now();
        if counter.is_running() {
            collector.absorb_context(cycles_between(round_start, round_end));
        }
        round_start = round_end;
        collector.end_round();
    }
    counter.stop();

    collector.finish()
}

/// Offers a sample, logging the moment a source fails its health test.
///
/// The sample that trips either test is the value it found too often (the
/// repeated reading, or the window's reference value), so it is logged too:
/// 0 or 4095 from an ADC input means the pin had drifted to a rail.
fn offer(collector: &mut Collector, source: Source, sample: u32) {
    if let Err(failure) = collector.offer(source, sample) {
        log::warn!(
            "entropy: {} failed its health test ({failure:?}) on reading {sample}; dropping it",
            source.name()
        );
    }
}

/// Mixes in the flash chip's 64-bit unique ID: different on every board,
/// but public, so it earns no entropy credit.
fn absorb_board_identity(collector: &mut Collector, flash: &mut BoardFlash) {
    let mut uid = [0u8; FLASH_UID_LEN];
    match flash.blocking_unique_id(&mut uid) {
        Ok(()) => {
            for chunk in uid.chunks_exact(4) {
                let mut word = [0u8; 4];
                word.copy_from_slice(chunk);
                collector.absorb_context(u32::from_le_bytes(word));
            }
        }
        Err(e) => log::warn!("entropy: could not read the flash unique ID: {e:?}"),
    }
}
