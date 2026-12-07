//! Rebooting into the RP2040's USB bootloader (BOOTSEL mode).

/// GPIO mask for the boot ROM's USB activity LED: none. The ROM drives the
/// activity pin active-high, but the Tiny2040's LED is active-low, so it
/// would be lit except during activity.
const ACTIVITY_LED_MASK: u32 = 0;

/// Interfaces to disable in the bootloader: none, so both the mass-storage
/// drive (drag-and-drop UF2) and PICOBOOT (`picotool`) are available.
const DISABLED_INTERFACES: u32 = 0;

/// Reboots into the USB bootloader. Does not return.
///
/// The boot ROM performs the reboot through the watchdog, so peripherals
/// come up clean. It overwrites watchdog scratch register 4 with its own
/// reboot magic, which clears our "armed" marker, so the next boot of this
/// firmware does not mistake the reboot for a crash (see `reset`).
pub(crate) fn reboot_to_usb_bootloader() -> ! {
    log::logger().flush();
    embassy_rp::rom_data::reset_to_usb_boot(ACTIVITY_LED_MASK, DISABLED_INTERFACES);
    // The ROM call never returns. If it somehow did, stop here: the
    // supervisor will see this core stall and the watchdog will reset.
    loop {
        cortex_m::asm::wfi();
    }
}
