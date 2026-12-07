//! The mode button (core 0): debouncing, press timing and dispatch.
//!
//! The task sleeps on a GPIO edge interrupt while the button is idle, so it
//! costs nothing between presses. Every level change must then hold for
//! [`DEBOUNCE_MS`] before it counts (see [`Button::settled_pressed`]).
//! While the button is held, the task wakes every [`HOLD_POLL`] to update
//! the bootloader warning. What each press duration does is decided by
//! [`fw_logic::button`].
//!
//! Defensive measures:
//! * Presses are ignored until the button has been seen released once, so
//!   a shorted or stuck-low input cannot drive the board straight into the
//!   bootloader on every boot.
//! * Debouncing is bounded: a line that never stops bouncing is resolved
//!   after [`MAX_SETTLE_WINDOWS`] windows instead of stalling the task.
//! * Commands are sent with `try_send`; a full queue drops the press
//!   (logged) rather than blocking.

use embassy_rp::gpio::{Input, Pull};
use embassy_time::{Duration, Instant, with_timeout};
use fw_logic::button::{DEBOUNCE_MS, HoldState, PressAction, classify_release, hold_state};
use fw_logic::overlay::Overlay;

use crate::board::ButtonPin;
use crate::ipc::{OUTPUT_COMMANDS, OutputCommand, SIM_COMMANDS, SimCommand};

/// How often a held button is re-examined for the bootloader warning.
const HOLD_POLL: Duration = Duration::from_millis(50);

/// Upper bound on consecutive debounce windows spent waiting for the line
/// to settle (`MAX_SETTLE_WINDOWS × DEBOUNCE_MS` ≈ 0.8 s worst case).
const MAX_SETTLE_WINDOWS: u32 = 32;

/// Debounce window.
const DEBOUNCE: Duration = Duration::from_millis(DEBOUNCE_MS);

/// The button input. Pressed reads low (switch to GND, internal pull-up).
struct Button {
    pin: Input<'static>,
}

impl Button {
    fn new(pin: ButtonPin) -> Self {
        Self {
            pin: Input::new(pin, Pull::Up),
        }
    }

    /// The raw, un-debounced state.
    fn raw_pressed(&self) -> bool {
        self.pin.is_low()
    }

    /// Waits until the line has stayed at one level for a full debounce
    /// window and returns whether that level is "pressed". Bounded by
    /// [`MAX_SETTLE_WINDOWS`]; if the line never settles, the raw level at
    /// the end is used.
    async fn settled_pressed(&mut self) -> bool {
        for _ in 0..MAX_SETTLE_WINDOWS {
            if with_timeout(DEBOUNCE, self.pin.wait_for_any_edge())
                .await
                .is_err()
            {
                // No edge for a whole window: the level is stable.
                return self.raw_pressed();
            }
        }
        log::warn!("button: line did not settle; using its raw level");
        self.raw_pressed()
    }

    /// Waits for a debounced press.
    async fn wait_for_press(&mut self) {
        loop {
            self.pin.wait_for_low().await;
            if self.settled_pressed().await {
                return;
            }
        }
    }

    /// Waits for a debounced release.
    async fn wait_for_release(&mut self) {
        loop {
            self.pin.wait_for_high().await;
            if !self.settled_pressed().await {
                return;
            }
        }
    }
}

/// Handles the button forever.
#[embassy_executor::task]
pub(crate) async fn button_task(pin: ButtonPin) -> ! {
    let mut button = Button::new(pin);

    if button.raw_pressed() {
        log::warn!("button: held (or stuck) at boot; waiting for a release");
    }
    button.wait_for_release().await;

    loop {
        button.wait_for_press().await;
        let pressed_at = Instant::now();
        let held_ms = track_hold(&mut button, pressed_at).await;
        dispatch(classify_release(held_ms), held_ms);
    }
}

/// Follows a press until it is released, showing the bootloader warning
/// and entering the bootloader if it is held long enough. Returns the
/// press duration in milliseconds.
async fn track_hold(button: &mut Button, pressed_at: Instant) -> u64 {
    let mut warning_shown: Option<u8> = None;
    loop {
        // Ok: the line went high, so see whether it settles released.
        if with_timeout(HOLD_POLL, button.pin.wait_for_high())
            .await
            .is_ok()
            && !button.settled_pressed().await
        {
            break;
        }
        match hold_state(pressed_at.elapsed().as_millis()) {
            HoldState::Pressed => {}
            HoldState::BootloaderWarning { progress } => {
                if warning_shown != Some(progress) {
                    warning_shown = Some(progress);
                    send_output(OutputCommand::Hold(Some(Overlay::BootloaderWarning {
                        progress,
                    })));
                }
            }
            HoldState::EnterBootloader => {
                send_output(OutputCommand::EnterBootloader);
                // The panel task reboots the chip once the panel is dark.
                // If it can't (queue full, task wedged), reboot from here
                // after a moment; the panel may then stay lit in BOOTSEL.
                embassy_time::Timer::after_secs(1).await;
                crate::bootloader::reboot_to_usb_bootloader();
            }
        }
    }
    if warning_shown.is_some() {
        log::info!("button: bootloader cancelled");
        send_output(OutputCommand::Hold(None));
    }
    pressed_at.elapsed().as_millis()
}

/// Sends the command for a completed press.
fn dispatch(action: Option<PressAction>, held_ms: u64) {
    match action {
        Some(PressAction::NextMode) => {
            log::info!("button: {held_ms} ms press -> next mode");
            if SIM_COMMANDS.try_send(SimCommand::NextMode).is_err() {
                log::warn!("button: simulation queue full; press dropped");
            }
        }
        Some(PressAction::CycleBrightness) => {
            log::info!("button: {held_ms} ms press -> next brightness");
            send_output(OutputCommand::CycleBrightness);
        }
        None => log::debug!("button: {held_ms} ms press ignored"),
    }
}

fn send_output(command: OutputCommand) {
    if OUTPUT_COMMANDS.try_send(command).is_err() {
        log::warn!("button: output queue full; {command:?} dropped");
    }
}
