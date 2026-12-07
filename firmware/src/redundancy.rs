//! The triple-redundant firmware image on the real flash (core 0).
//!
//! The policy (layout, seal, vote, repair, provisioning) is
//! [`fw_logic::redundancy`]; this module gives it access to the flash and
//! runs it twice:
//!
//! * [`boot_check`]: blocking, first thing at boot, before core 1 starts.
//!   Provisions the backups after a new build was flashed, or votes on
//!   and repairs every protected sector.
//! * [`scrub_task`]: one sector every [`SCRUB_INTERVAL`] for as long as the
//!   firmware runs, so damage is repaired while the system still works.
//!
//! # Reading and writing flash under a running program
//!
//! Reads go through the XIP *no-cache, no-allocate* alias, so a scrub sees
//! what the flash chip holds (not a cached copy) and does not evict the
//! code the cores are running.
//!
//! Erasing or programming takes the flash out of XIP mode, so nothing may
//! run from flash meanwhile. embassy-rp's driver handles that: it pauses
//! core 1, disables interrupts on core 0 and runs the operation from RAM.
//! A sector rewrite therefore freezes both cores for about 60 ms (up to
//! ~0.5 s worst case per the W25Q16 datasheet), well inside the
//! supervisor's 1 s stall limit. It happens only when something is
//! actually repaired.
//!
//! After an erase the driver re-enters XIP mode by calling a RAM copy of
//! the second-stage bootloader taken from slot A's sector 0. If *that* is
//! the damaged sector, re-entry may fail; the sector has been rewritten by
//! then, and the hang ends in a watchdog reset that boots from the repaired
//! bootloader. Only at boot (watchdog not yet armed) would it hang for
//! good, and then the boot ROM has just checked that bootloader's CRC.

use embassy_rp::flash::Error;
use embassy_time::{Duration, Ticker};
use fw_logic::redundancy::{
    BootOutcome, FLASH_SIZE, Plan, Protection, SEAL_ADDRESS, SECTOR_BYTES, SECTOR_SIZE, Scrubber,
    Seal, SectorOutcome, Slot, SlotFlash, boot_check as check, seal::UNSEALED,
};

use crate::board::BoardFlash;
use crate::ipc::FLASH_PROTECTION;

/// How often the runtime scrubber checks one sector. A 64 KiB image has
/// 17 protected sectors, so a full pass takes about 17 s. A check without a
/// repair reads 16 KiB of flash, about 2 ms of core 0's time.
pub(crate) const SCRUB_INTERVAL: Duration = Duration::from_secs(1);

/// The seal placeholder. The linker places it at [`SEAL_ADDRESS`]
/// (`memory.x`); the seal tool replaces it with the real seal when it
/// packages a build. An ELF flashed as-is keeps the placeholder and runs
/// without redundancy.
#[allow(unsafe_code)]
// SAFETY: `.image_seal` is a section of its own in `memory.x`, in the
// otherwise empty SEAL region, so the placement cannot overlap anything.
#[unsafe(link_section = ".image_seal")]
#[used]
static IMAGE_SEAL: [u32; 4] = UNSEALED;

/// Start of the XIP no-cache, no-allocate alias of the flash.
const XIP_NOCACHE_NOALLOC_BASE: u32 = 0x1300_0000;

/// The three slots on the board's flash.
struct Slots<'a> {
    flash: &'a mut BoardFlash,
}

impl SlotFlash for Slots<'_> {
    type Error = Error;

    fn read(&mut self, slot: Slot, offset: u32, buf: &mut [u8]) -> Result<(), Error> {
        let start = slot.offset() + offset;
        let len = buf.len() as u32;
        if !start.is_multiple_of(4) || !len.is_multiple_of(4) {
            return Err(Error::Unaligned);
        }
        if start.checked_add(len).is_none_or(|end| end > FLASH_SIZE) {
            return Err(Error::OutOfBounds);
        }
        let base = XIP_NOCACHE_NOALLOC_BASE + start;
        for (i, out) in buf.chunks_exact_mut(4).enumerate() {
            let address = base + 4 * i as u32;
            #[allow(unsafe_code)]
            // SAFETY: `address` is word-aligned and inside the 2 MB flash
            // as mapped by the uncached XIP alias (checked above). XIP is
            // enabled whenever code runs from flash, which this does, and
            // reading has no side effects.
            let word = unsafe { core::ptr::read_volatile(address as *const u32) };
            out.copy_from_slice(&word.to_le_bytes());
        }
        Ok(())
    }

    fn rewrite_sector(
        &mut self,
        slot: Slot,
        sector: u32,
        data: &[u8; SECTOR_BYTES],
    ) -> Result<(), Error> {
        let start = slot.offset() + sector * SECTOR_SIZE;
        self.flash.blocking_erase(start, start + SECTOR_SIZE)?;
        // `data` is in RAM, so the driver programs it in one go.
        self.flash.blocking_write(start, data)
    }
}

/// `true` if the placeholder is linked where the seal tool and
/// [`fw_logic::redundancy`] expect the seal.
fn seal_is_where_expected() -> bool {
    core::ptr::addr_of!(IMAGE_SEAL) as u32 == SEAL_ADDRESS
}

/// Checks and heals the firmware image; returns the seal for
/// [`scrub_task`] if it should run.
///
/// Blocking, and bounded by the number of protected sectors: well under a
/// second normally, a few seconds the first time a new build provisions
/// its backups.
pub(crate) fn boot_check(flash: &mut BoardFlash) -> Option<Seal> {
    if !seal_is_where_expected() {
        log::error!(
            "flash: seal placeholder linked at {:#010x}, expected {SEAL_ADDRESS:#010x}; \
             redundancy disabled",
            core::ptr::addr_of!(IMAGE_SEAL) as u32
        );
        FLASH_PROTECTION.set(Protection::Faulty);
        return None;
    }
    let mut buf = [0u8; SECTOR_BYTES];
    match check(&mut Slots { flash }, &mut buf) {
        Ok(outcome) => {
            report(&outcome);
            FLASH_PROTECTION.set(outcome.protection);
            outcome.scrub_seal()
        }
        Err(e) => {
            log::error!("flash: boot check failed: {e:?}");
            FLASH_PROTECTION.set(Protection::Faulty);
            None
        }
    }
}

fn report(outcome: &BootOutcome) {
    let BootOutcome {
        plan,
        sectors_written,
        unrepaired,
        provision_failed,
        image_intact,
        protection,
    } = *outcome;
    match plan {
        Plan::Unsealed => log::warn!("flash: image is unsealed; running without redundancy"),
        Plan::Refuse(reason) => {
            log::error!("flash: not touching flash ({reason:?}); running without redundancy");
        }
        Plan::Provision(seal) if provision_failed => log::error!(
            "flash: provisioning the backups failed after {sectors_written} sectors \
             (image {} bytes)",
            seal.image_len
        ),
        Plan::Provision(seal) => log::info!(
            "flash: new build ({} bytes, CRC {:#010x}); wrote {sectors_written} backup sectors",
            seal.image_len,
            seal.image_crc
        ),
        Plan::Scrub(seal) => log::info!(
            "flash: scrubbed {} sectors: {sectors_written} repaired, {unrepaired} unrepairable, \
             image CRC {}",
            seal.protected_count(),
            if image_intact { "ok" } else { "MISMATCH" }
        ),
    }
    log::info!("flash: protection {protection:?}");
}

/// Scrubs one protected sector every [`SCRUB_INTERVAL`], forever.
#[embassy_executor::task]
pub(crate) async fn scrub_task(mut flash: BoardFlash, seal: Seal) -> ! {
    let mut scrubber = Scrubber::new(seal);
    let mut buf = [0u8; SECTOR_BYTES];
    let mut ticker = Ticker::every(SCRUB_INTERVAL);
    loop {
        ticker.next().await;
        let mut protection = FLASH_PROTECTION.get();
        match scrubber.step(&mut Slots { flash: &mut flash }, &mut buf) {
            Ok(report) => {
                match report.outcome {
                    SectorOutcome::Healthy => {}
                    SectorOutcome::Repaired(slot) => {
                        log::warn!("flash: repaired sector {} of slot {slot:?}", report.sector);
                    }
                    SectorOutcome::RepairFailed(slot) => log::error!(
                        "flash: sector {} of slot {slot:?} did not take its repair",
                        report.sector
                    ),
                    SectorOutcome::NoMajority => log::error!(
                        "flash: sector {} differs in all three slots; cannot repair",
                        report.sector
                    ),
                }
                protection = protection.after(report.outcome);
                if report.pass_intact == Some(false) {
                    log::error!("flash: image CRC mismatch at the end of a scrub pass");
                    protection = protection.worst(Protection::Faulty);
                }
            }
            Err(e) => {
                log::error!("flash: scrub failed: {e:?}");
                protection = protection.worst(Protection::Faulty);
            }
        }
        FLASH_PROTECTION.set(protection);
    }
}
