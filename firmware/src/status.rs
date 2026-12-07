//! The on-board RGB status LED (core 0).
//!
//! The pattern itself is [`fw_logic::status`]; this task only drives the
//! PWM. The LED's cathodes are on the pins (active-low), so the PWM outputs
//! are inverted: a compare value of `duty` keeps the pin low, and the LED
//! lit, for `duty / 255` of each period.

use embassy_rp::pwm::{self, Pwm};
use embassy_time::{Duration, Instant, Ticker};
use fw_logic::status::{Health, Rgb8, status_color};

use crate::board::{STATUS_PWM_COUNTS_PER_STEP, STATUS_PWM_TOP, StatusLedResources};
use crate::ipc::FLASH_PROTECTION;

/// How often the LED colour is recomputed (50 Hz: smooth to the eye).
const UPDATE_PERIOD: Duration = Duration::from_millis(20);

/// The two PWM slices that drive the LED.
struct StatusLed {
    red_green: Pwm<'static>,
    blue: Pwm<'static>,
    red_green_config: pwm::Config,
    blue_config: pwm::Config,
}

impl StatusLed {
    fn new(res: StatusLedResources) -> Self {
        let mut config = pwm::Config::default();
        config.top = STATUS_PWM_TOP;
        // Active-low LED: invert so that a larger compare means brighter.
        config.invert_a = true;
        config.invert_b = true;
        config.compare_a = 0;
        config.compare_b = 0;
        let red_green = Pwm::new_output_ab(res.pwm_red_green, res.red, res.green, config.clone());
        let blue = Pwm::new_output_a(res.pwm_blue, res.blue, config.clone());
        Self {
            red_green,
            blue,
            red_green_config: config.clone(),
            blue_config: config,
        }
    }

    fn set(&mut self, color: Rgb8) {
        self.red_green_config.compare_a = duty_to_compare(color.r);
        self.red_green_config.compare_b = duty_to_compare(color.g);
        self.blue_config.compare_a = duty_to_compare(color.b);
        self.red_green.set_config(&self.red_green_config);
        self.blue.set_config(&self.blue_config);
    }
}

/// Maps an 8-bit duty to a PWM compare value (255 → always on).
const fn duty_to_compare(duty: u8) -> u16 {
    // 255 × COUNTS_PER_STEP == TOP + 1, checked in `board`.
    duty as u16 * STATUS_PWM_COUNTS_PER_STEP
}

/// Drives the status LED forever according to `health`, with the firmware
/// image's protection kept up to date from [`FLASH_PROTECTION`].
#[embassy_executor::task]
pub(crate) async fn status_led_task(res: StatusLedResources, mut health: Health) -> ! {
    let mut led = StatusLed::new(res);
    let mut ticker = Ticker::every(UPDATE_PERIOD);
    loop {
        health.flash = FLASH_PROTECTION.get();
        led.set(status_color(health, Instant::now().as_millis()));
        ticker.next().await;
    }
}
