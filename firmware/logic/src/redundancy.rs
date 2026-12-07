//! Triple-redundant firmware image: flash layout, seal, majority vote,
//! repair and scrubbing.
//!
//! The RP2040 has no ECC anywhere, so the firmware protects its own code by
//! keeping three copies of it in flash and repairing whichever copy
//! disagrees with the other two.
//!
//! # Layout
//!
//! The 2 MB flash is split into [`SLOT_SIZE`] slots:
//!
//! | Slot      | Offset    | Contents                                        |
//! |-----------|-----------|-------------------------------------------------|
//! | [`Slot::A`] | 0         | the live image: the only one that ever runs      |
//! | [`Slot::B`] | 512 KiB   | backup copy                                    |
//! | [`Slot::C`] | 1 MiB     | backup copy                                    |
//! | (unused)  | 1.5 MiB   |                                                 |
//!
//! Inside a slot the image starts at offset 0 (the boot ROM expects the
//! second-stage bootloader there) and the [`seal`] sits in the slot's last
//! sector, [`SEAL_SECTOR`]. `memory.x` keeps the image out of that sector.
//!
//! # The seal
//!
//! A host tool (`firmware/seal`) writes the image's length and CRC-32 into
//! the seal when it packages a build for flashing; the ELF itself carries
//! an "unsealed" placeholder there. The seal tells the firmware three
//! things: which sectors make up the image (only those are protected), that
//! slot A's image is intact (its CRC matches), and whether B and C hold the
//! same build as A (their seals match A's).
//!
//! # What happens at boot
//!
//! [`boot_check`] runs on core 0 before anything else starts and picks a
//! [`Plan`] from the three seals (see [`plan`] for the full table):
//!
//! * **Same build in A and at least one backup:** scrub every protected
//!   sector (vote and repair), then check A's CRC.
//! * **A is a new, intact build:** copy it into B and C (*provisioning*).
//! * **A is unsealed** (flashed as a plain ELF): leave flash alone.
//! * **Anything else:** refuse to write and report a fault.
//!
//! Afterwards a [`Scrubber`] keeps checking one sector at a time while the
//! games run, so a flipped bit is found and repaired long before the next
//! reset needs it.
//!
//! # Why a power cut cannot make things worse
//!
//! A sector is only ever erased when the other two copies of it agree
//! ([`Vote::Outvoted`]), so an interrupted repair still leaves two good
//! copies and the next scrub finishes the job. Provisioning writes each
//! backup's seal sector *last*, so a half-written backup never claims to
//! hold the new build. The one window that cannot be closed is a power cut
//! while a sector of **A** that the boot path needs is erased: A is the
//! only copy the boot ROM can start.

pub mod crc32;
pub mod scrub;
pub mod seal;

#[cfg(test)]
mod fake;

pub use scrub::{
    BootOutcome, Plan, Protection, RefuseReason, Scrubber, SectorOutcome, SlotFlash, StepReport,
    Vote, boot_check, image_crc, plan, provision, read_seal, scrub_sector, vote,
};
pub use seal::{Seal, SealState};

/// Address at which the flash is mapped (cached XIP alias).
pub const FLASH_BASE: u32 = 0x1000_0000;
/// Total flash on the Tiny2040 (2 MB variant).
pub const FLASH_SIZE: u32 = 2 * 1024 * 1024;
/// Flash erase unit.
pub const SECTOR_SIZE: u32 = 4096;
/// [`SECTOR_SIZE`] as a `usize`, for buffers.
pub const SECTOR_BYTES: usize = SECTOR_SIZE as usize;
/// Size of one image slot. `memory.x` must agree: its `FLASH` region ends
/// where this slot's seal sector begins.
pub const SLOT_SIZE: u32 = 512 * 1024;
/// Sectors per slot.
pub const SLOT_SECTORS: u32 = SLOT_SIZE / SECTOR_SIZE;
/// The sector of each slot that holds the seal: the last one.
pub const SEAL_SECTOR: u32 = SLOT_SECTORS - 1;
/// Offset of the seal within a slot.
pub const SEAL_OFFSET: u32 = SEAL_SECTOR * SECTOR_SIZE;
/// Absolute address of slot A's seal. The firmware's placeholder static is
/// linked here, and the seal tool checks that it is.
pub const SEAL_ADDRESS: u32 = FLASH_BASE + SEAL_OFFSET;

const _: () = assert!(3 * SLOT_SIZE <= FLASH_SIZE);
const _: () = assert!(SLOT_SIZE.is_multiple_of(SECTOR_SIZE));

/// One of the three image copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The live copy at the start of flash: the boot ROM runs this one.
    A,
    /// First backup.
    B,
    /// Second backup.
    C,
}

impl Slot {
    /// All three slots, live copy first.
    pub const ALL: [Self; 3] = [Self::A, Self::B, Self::C];
    /// The two backups, in the order they are provisioned.
    pub const BACKUPS: [Self; 2] = [Self::B, Self::C];

    /// Offset of the slot from the start of flash.
    pub const fn offset(self) -> u32 {
        match self {
            Self::A => 0,
            Self::B => SLOT_SIZE,
            Self::C => 2 * SLOT_SIZE,
        }
    }

    /// A slot other than `self`, to copy from when `self` was outvoted.
    /// The other two agree, so either would do.
    #[must_use]
    pub const fn donor(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B | Self::C => Self::A,
        }
    }
}
