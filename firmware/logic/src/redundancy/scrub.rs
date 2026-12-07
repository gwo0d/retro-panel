//! Voting, repair, provisioning, the boot plan and the runtime scrubber.
//!
//! Everything here works through [`SlotFlash`], so the host tests run it
//! against a simulated flash that can lose power in the middle of a write.
//!
//! Every `Result` here carries the [`SlotFlash`] driver's error unchanged;
//! the functions add no failure modes of their own (problems with the
//! flash *contents* are reported in the `Ok` value).
#![allow(
    clippy::missing_errors_doc,
    reason = "the only error is the flash driver's, passed through"
)]

use super::crc32::Crc32;
use super::seal::{self, SEAL_BYTES, Seal, SealState};
use super::{SEAL_OFFSET, SECTOR_BYTES, SECTOR_SIZE, Slot};

/// Bytes compared at a time when voting. Three such chunks live on the
/// stack, so a vote needs no sector-sized buffer.
pub const CHUNK_BYTES: usize = 256;
const CHUNKS_PER_SECTOR: u32 = SECTOR_SIZE / CHUNK_BYTES as u32;

/// Access to the three image slots.
///
/// Offsets are relative to the start of a slot. Reads are always 4-byte
/// aligned in offset and length (the seal guarantees an aligned image
/// length).
pub trait SlotFlash {
    /// Error from the flash driver.
    type Error: core::fmt::Debug;

    /// Reads `buf.len()` bytes at `offset` within `slot`, bypassing any
    /// cache, so the result is what the flash chip holds.
    fn read(&mut self, slot: Slot, offset: u32, buf: &mut [u8]) -> Result<(), Self::Error>;

    /// Erases sector `sector` of `slot` and programs `data` into it.
    fn rewrite_sector(
        &mut self,
        slot: Slot,
        sector: u32,
        data: &[u8; SECTOR_BYTES],
    ) -> Result<(), Self::Error>;
}

/// The result of comparing one sector across the three slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vote {
    /// All three copies are identical.
    Agree,
    /// Two copies are identical and this one differs from them.
    Outvoted(Slot),
    /// All three differ: there is no majority to repair from.
    NoMajority,
}

/// Compares sector `sector` of all three slots.
///
/// Whole-sector equality is transitive, so "A = B and A = C" implies
/// "B = C", and the five cases below are the only possible ones.
pub fn vote<F: SlotFlash>(flash: &mut F, sector: u32) -> Result<Vote, F::Error> {
    let mut a = [0u8; CHUNK_BYTES];
    let mut b = [0u8; CHUNK_BYTES];
    let mut c = [0u8; CHUNK_BYTES];
    let (mut ab, mut ac, mut bc) = (true, true, true);
    for chunk in 0..CHUNKS_PER_SECTOR {
        let offset = sector * SECTOR_SIZE + chunk * CHUNK_BYTES as u32;
        flash.read(Slot::A, offset, &mut a)?;
        flash.read(Slot::B, offset, &mut b)?;
        flash.read(Slot::C, offset, &mut c)?;
        ab &= a == b;
        ac &= a == c;
        bc &= b == c;
        if !(ab || ac || bc) {
            break;
        }
    }
    Ok(match (ab, ac, bc) {
        (true, true, _) => Vote::Agree,
        (true, false, _) => Vote::Outvoted(Slot::C),
        (false, true, _) => Vote::Outvoted(Slot::B),
        (false, false, true) => Vote::Outvoted(Slot::A),
        (false, false, false) => Vote::NoMajority,
    })
}

/// What scrubbing one sector found and did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectorOutcome {
    /// All three copies agreed.
    Healthy,
    /// This slot's copy was outvoted and has been rewritten.
    Repaired(Slot),
    /// This slot's copy was outvoted, but still differs after rewriting it
    /// (the sector may be worn out).
    RepairFailed(Slot),
    /// All three copies differ; nothing was written.
    NoMajority,
}

impl SectorOutcome {
    /// `true` if the sector is left without an agreed majority of three.
    pub const fn is_fault(self) -> bool {
        matches!(self, Self::RepairFailed(_) | Self::NoMajority)
    }
}

/// Votes on sector `sector` and, if one copy is outvoted, rewrites it from
/// the other two. `buf` is scratch space.
///
/// A sector is only erased when the other two copies agree, so losing
/// power part-way through leaves two good copies for the next attempt.
pub fn scrub_sector<F: SlotFlash>(
    flash: &mut F,
    sector: u32,
    buf: &mut [u8; SECTOR_BYTES],
) -> Result<SectorOutcome, F::Error> {
    Ok(match vote(flash, sector)? {
        Vote::Agree => SectorOutcome::Healthy,
        Vote::NoMajority => SectorOutcome::NoMajority,
        Vote::Outvoted(bad) => {
            flash.read(bad.donor(), sector * SECTOR_SIZE, buf)?;
            flash.rewrite_sector(bad, sector, buf)?;
            if vote(flash, sector)? == Vote::Agree {
                SectorOutcome::Repaired(bad)
            } else {
                SectorOutcome::RepairFailed(bad)
            }
        }
    })
}

/// Reads the seal of `slot`.
pub fn read_seal<F: SlotFlash>(flash: &mut F, slot: Slot) -> Result<SealState, F::Error> {
    let mut bytes = [0u8; SEAL_BYTES];
    flash.read(slot, SEAL_OFFSET, &mut bytes)?;
    Ok(seal::parse_bytes(&bytes))
}

/// The CRC-32 of the first `len` bytes of `slot`. `len` must be a multiple
/// of 4, which every valid seal's image length is.
pub fn image_crc<F: SlotFlash>(flash: &mut F, slot: Slot, len: u32) -> Result<u32, F::Error> {
    let mut crc = Crc32::new();
    let mut chunk = [0u8; CHUNK_BYTES];
    let mut offset = 0;
    while offset < len {
        let n = (len - offset).min(CHUNK_BYTES as u32);
        let piece = &mut chunk[..n as usize];
        flash.read(slot, offset, piece)?;
        crc.update(piece);
        offset += n;
    }
    Ok(crc.finish())
}

/// `true` if sector `sector` of `slot` holds exactly `expected`.
fn sector_matches<F: SlotFlash>(
    flash: &mut F,
    slot: Slot,
    sector: u32,
    expected: &[u8; SECTOR_BYTES],
) -> Result<bool, F::Error> {
    let mut chunk = [0u8; CHUNK_BYTES];
    for (i, want) in expected.chunks_exact(CHUNK_BYTES).enumerate() {
        flash.read(
            slot,
            sector * SECTOR_SIZE + (i * CHUNK_BYTES) as u32,
            &mut chunk,
        )?;
        if chunk != want {
            return Ok(false);
        }
    }
    Ok(true)
}

/// What provisioning did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Provisioned {
    /// Backup sectors that differed from A and were rewritten.
    pub sectors_written: u32,
    /// A rewritten sector did not read back correctly; provisioning
    /// stopped there.
    pub failed: bool,
}

/// Copies the protected sectors of the image in A into B, then C.
///
/// Only sectors that differ are written. Each backup's seal sector comes
/// last ([`Seal::protected_sectors`] ends with it), so a backup only claims
/// to hold this build once all of its image sectors do. If power is lost
/// part-way, the next boot sees a backup that does not match yet and
/// provisions again.
pub fn provision<F: SlotFlash>(
    flash: &mut F,
    seal: Seal,
    buf: &mut [u8; SECTOR_BYTES],
) -> Result<Provisioned, F::Error> {
    let mut sectors_written = 0;
    for slot in Slot::BACKUPS {
        for sector in seal.protected_sectors() {
            flash.read(Slot::A, sector * SECTOR_SIZE, buf)?;
            if sector_matches(flash, slot, sector, buf)? {
                continue;
            }
            flash.rewrite_sector(slot, sector, buf)?;
            sectors_written += 1;
            if !sector_matches(flash, slot, sector, buf)? {
                return Ok(Provisioned {
                    sectors_written,
                    failed: true,
                });
            }
        }
    }
    Ok(Provisioned {
        sectors_written,
        failed: false,
    })
}

/// Why the boot check refused to touch flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefuseReason {
    /// A carries a seal no backup shares (a new build), but its CRC does
    /// not match. Copying it would spread the damage, and repairing it from
    /// the backups would overwrite the running build with an older one.
    NewImageCorrupt,
    /// A's seal is unreadable and the backups do not agree on one either,
    /// so it is unknown which build is meant to be running.
    SealsUnreadable,
}

/// What the boot check will do, decided from the three seals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Plan {
    /// A holds the unsealed placeholder: it was flashed from a plain ELF.
    /// Flash is left alone and nothing is protected.
    Unsealed,
    /// The backups hold the same build as A: vote on and repair every
    /// protected sector.
    Scrub(Seal),
    /// A holds a new, intact build: copy it into B and C.
    Provision(Seal),
    /// Write nothing; see the reason.
    Refuse(RefuseReason),
}

/// Decides the boot plan.
///
/// `a_intact` is whether A's image matches A's own seal (only meaningful
/// when A is sealed).
///
/// | A's seal            | Backups                 | A's CRC | Plan       |
/// |---------------------|-------------------------|---------|------------|
/// | placeholder         | any                     | –       | `Unsealed` |
/// | valid               | at least one equal to A | any     | `Scrub`    |
/// | valid               | neither equal to A      | good    | `Provision`|
/// | valid               | neither equal to A      | bad     | `Refuse`   |
/// | garbled             | B = C, valid            | –       | `Scrub` with the backups' seal |
/// | garbled             | otherwise               | –       | `Refuse`   |
///
/// A garbled seal in A is treated as damage to A, not as a new build,
/// because flashing always writes a well-formed seal or the placeholder.
pub fn plan(a: SealState, a_intact: bool, b: SealState, c: SealState) -> Plan {
    match a {
        SealState::Unsealed => Plan::Unsealed,
        SealState::Sealed(seal) => {
            if b == a || c == a {
                Plan::Scrub(seal)
            } else if a_intact {
                Plan::Provision(seal)
            } else {
                Plan::Refuse(RefuseReason::NewImageCorrupt)
            }
        }
        SealState::Garbled => match (b, c) {
            (SealState::Sealed(seal), SealState::Sealed(other)) if seal == other => {
                Plan::Scrub(seal)
            }
            _ => Plan::Refuse(RefuseReason::SealsUnreadable),
        },
    }
}

/// How well the firmware image is protected, worst last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protection {
    /// Three agreeing copies, and A matches its seal.
    #[default]
    Protected,
    /// As `Protected`, after repairing at least one sector since boot.
    Healed,
    /// No redundancy: the image was flashed unsealed.
    Unprotected,
    /// Redundancy is broken: a sector has no majority or would not repair,
    /// A does not match its seal, or the seals could not be trusted.
    Faulty,
}

impl Protection {
    /// The worse of the two.
    #[must_use]
    pub fn worst(self, other: Self) -> Self {
        self.max(other)
    }

    /// Encoding for a single-byte atomic.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Protected => 0,
            Self::Healed => 1,
            Self::Unprotected => 2,
            Self::Faulty => 3,
        }
    }

    /// Decodes [`Self::to_u8`]; anything unknown reads as `Faulty`.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Protected,
            1 => Self::Healed,
            2 => Self::Unprotected,
            _ => Self::Faulty,
        }
    }

    /// The protection after a scrubbed sector's outcome.
    #[must_use]
    pub fn after(self, outcome: SectorOutcome) -> Self {
        match outcome {
            SectorOutcome::Healthy => self,
            SectorOutcome::Repaired(_) => self.worst(Self::Healed),
            SectorOutcome::RepairFailed(_) | SectorOutcome::NoMajority => self.worst(Self::Faulty),
        }
    }
}

/// The result of [`boot_check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BootOutcome {
    /// What was decided.
    pub plan: Plan,
    /// Sectors rewritten, by repair or provisioning.
    pub sectors_written: u32,
    /// Sectors left without an agreed majority.
    pub unrepaired: u32,
    /// Provisioning stopped on a sector that would not write.
    pub provision_failed: bool,
    /// A's image matches its seal at the end (`false` when unsealed).
    pub image_intact: bool,
    /// The resulting protection.
    pub protection: Protection,
}

impl BootOutcome {
    /// The seal the runtime [`Scrubber`] should use, if it should run.
    ///
    /// Not after a failed provisioning: then a backup is half new and half
    /// old, and in the old half it would agree with the other backup and
    /// outvote A, overwriting the running build with the previous one.
    pub fn scrub_seal(&self) -> Option<Seal> {
        match self.plan {
            Plan::Scrub(seal) => Some(seal),
            Plan::Provision(seal) if !self.provision_failed => Some(seal),
            Plan::Provision(_) | Plan::Unsealed | Plan::Refuse(_) => None,
        }
    }
}

/// Checks and heals the image at boot; see the [module docs](super).
///
/// Bounded: at most every protected sector is read a few times and written
/// up to twice. `buf` is scratch space.
pub fn boot_check<F: SlotFlash>(
    flash: &mut F,
    buf: &mut [u8; SECTOR_BYTES],
) -> Result<BootOutcome, F::Error> {
    let a = read_seal(flash, Slot::A)?;
    let b = read_seal(flash, Slot::B)?;
    let c = read_seal(flash, Slot::C)?;
    let a_intact = match a {
        SealState::Sealed(seal) => image_crc(flash, Slot::A, seal.image_len)? == seal.image_crc,
        SealState::Unsealed | SealState::Garbled => false,
    };
    let plan = plan(a, a_intact, b, c);
    let mut outcome = BootOutcome {
        plan,
        sectors_written: 0,
        unrepaired: 0,
        provision_failed: false,
        image_intact: a_intact,
        protection: Protection::Protected,
    };
    match plan {
        Plan::Unsealed => outcome.protection = Protection::Unprotected,
        Plan::Refuse(_) => outcome.protection = Protection::Faulty,
        Plan::Provision(seal) => {
            let done = provision(flash, seal, buf)?;
            outcome.sectors_written = done.sectors_written;
            outcome.provision_failed = done.failed;
            if done.failed {
                outcome.protection = Protection::Faulty;
            }
        }
        Plan::Scrub(seal) => {
            let mut protection = Protection::Protected;
            for sector in seal.protected_sectors() {
                let result = scrub_sector(flash, sector, buf)?;
                match result {
                    SectorOutcome::Healthy => {}
                    SectorOutcome::Repaired(_) => outcome.sectors_written += 1,
                    SectorOutcome::RepairFailed(_) | SectorOutcome::NoMajority => {
                        outcome.unrepaired += 1;
                    }
                }
                protection = protection.after(result);
            }
            outcome.image_intact = image_crc(flash, Slot::A, seal.image_len)? == seal.image_crc;
            if !outcome.image_intact {
                protection = Protection::Faulty;
            }
            outcome.protection = protection;
        }
    }
    Ok(outcome)
}

/// What one [`Scrubber::step`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StepReport {
    /// The sector scrubbed.
    pub sector: u32,
    /// What was found and done.
    pub outcome: SectorOutcome,
    /// At the end of a pass over every protected sector: whether A's
    /// image matched its seal's CRC. `None` mid-pass.
    pub pass_intact: Option<bool>,
}

/// Scrubs the protected sectors one at a time, round and round, and checks
/// A's CRC at the end of every pass.
///
/// The CRC is taken over each sector *after* it has been voted on (and
/// repaired), so a repair mid-pass does not cause a false alarm; a mismatch
/// means damage the vote could not see, such as the same flip in two
/// copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scrubber {
    seal: Seal,
    index: u32,
    crc: Crc32,
}

impl Scrubber {
    /// Starts at the first protected sector.
    pub const fn new(seal: Seal) -> Self {
        Self {
            seal,
            index: 0,
            crc: Crc32::new(),
        }
    }

    /// Protected sectors per pass.
    pub const fn sectors_per_pass(&self) -> u32 {
        self.seal.protected_count()
    }

    /// Scrubs the next sector. Bounded: three sector reads for the vote,
    /// one for the CRC, and at most one sector rewrite. `buf` is scratch
    /// space.
    pub fn step<F: SlotFlash>(
        &mut self,
        flash: &mut F,
        buf: &mut [u8; SECTOR_BYTES],
    ) -> Result<StepReport, F::Error> {
        let Some(sector) = self.seal.protected_sector(self.index) else {
            // Unreachable: `index` wraps below. Restart the pass if it ever
            // were reached.
            self.restart();
            return self.step(flash, buf);
        };
        let outcome = scrub_sector(flash, sector, buf)?;

        let bytes = self.seal.image_bytes_in(sector);
        let piece = &mut buf[..(bytes.end - bytes.start) as usize];
        flash.read(Slot::A, bytes.start, piece)?;
        self.crc.update(piece);

        self.index += 1;
        let pass_intact = if self.index >= self.seal.protected_count() {
            let intact = self.crc.finish() == self.seal.image_crc;
            self.restart();
            Some(intact)
        } else {
            None
        };
        Ok(StepReport {
            sector,
            outcome,
            pass_intact,
        })
    }

    fn restart(&mut self) {
        self.index = 0;
        self.crc = Crc32::new();
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeFlash, PowerCut, sealed_image};
    use super::super::seal::{UNSEALED, words_to_bytes};
    use super::super::{SEAL_SECTOR, SLOT_SIZE};
    use super::*;
    use retro_engine::rng::Rng;
    use std::boxed::Box;
    use std::vec::Vec;

    /// An image of three and a half sectors.
    const IMAGE_LEN: u32 = 3 * SECTOR_SIZE + 2048;

    fn buf() -> Box<[u8; SECTOR_BYTES]> {
        Box::new([0; SECTOR_BYTES])
    }

    /// A board freshly flashed with a sealed build, backups still blank.
    fn fresh(seed: u32) -> (FakeFlash, Seal) {
        let (image, seal) = sealed_image(IMAGE_LEN, seed);
        let mut flash = FakeFlash::new();
        flash.install(Slot::A, &image, &seal.to_bytes());
        (flash, seal)
    }

    /// A board where all three slots hold the same sealed build.
    fn provisioned(seed: u32) -> (FakeFlash, Seal) {
        let (image, seal) = sealed_image(IMAGE_LEN, seed);
        let mut flash = FakeFlash::new();
        for slot in Slot::ALL {
            flash.install(slot, &image, &seal.to_bytes());
        }
        (flash, seal)
    }

    fn assert_all_agree(flash: &mut FakeFlash, seal: Seal) {
        for sector in seal.protected_sectors() {
            assert_eq!(vote(flash, sector).unwrap(), Vote::Agree, "sector {sector}");
        }
        assert_eq!(
            image_crc(flash, Slot::A, seal.image_len).unwrap(),
            seal.image_crc
        );
    }

    // --- vote and repair ---------------------------------------------------

    #[test]
    fn identical_copies_agree() {
        let (mut flash, _) = provisioned(1);
        assert_eq!(vote(&mut flash, 0).unwrap(), Vote::Agree);
        assert_eq!(vote(&mut flash, SEAL_SECTOR).unwrap(), Vote::Agree);
    }

    #[test]
    fn the_odd_copy_out_is_outvoted() {
        for slot in Slot::ALL {
            let (mut flash, _) = provisioned(2);
            // The very last byte of the sector, to check every chunk is compared.
            flash.flip_bit(slot, 2 * SECTOR_SIZE - 1, 7);
            assert_eq!(vote(&mut flash, 1).unwrap(), Vote::Outvoted(slot));
            assert_eq!(vote(&mut flash, 0).unwrap(), Vote::Agree);
        }
    }

    #[test]
    fn three_different_copies_have_no_majority() {
        let (mut flash, _) = provisioned(3);
        flash.flip_bit(Slot::A, 10, 0);
        flash.flip_bit(Slot::B, 20, 0);
        assert_eq!(vote(&mut flash, 0).unwrap(), Vote::NoMajority);
        let before = flash.checksum();
        assert_eq!(
            scrub_sector(&mut flash, 0, &mut buf()).unwrap(),
            SectorOutcome::NoMajority
        );
        assert_eq!(flash.checksum(), before, "nothing may be written");
    }

    #[test]
    fn scrubbing_repairs_any_one_copy() {
        for slot in Slot::ALL {
            let (mut flash, seal) = provisioned(4);
            flash.flip_bit(slot, 100, 3);
            assert_eq!(
                scrub_sector(&mut flash, 0, &mut buf()).unwrap(),
                SectorOutcome::Repaired(slot)
            );
            assert_eq!(flash.writes(), &[(slot, 0)]);
            assert_all_agree(&mut flash, seal);
        }
    }

    #[test]
    fn a_sector_that_will_not_program_is_reported() {
        let (mut flash, _) = provisioned(5);
        flash.flip_bit(Slot::C, 0, 0);
        flash.set_stuck_bit(Slot::C, 0);
        assert_eq!(
            scrub_sector(&mut flash, 0, &mut buf()).unwrap(),
            SectorOutcome::RepairFailed(Slot::C)
        );
    }

    // --- boot plan ---------------------------------------------------------

    #[test]
    fn plan_table() {
        let s = |crc| {
            SealState::Sealed(Seal {
                image_len: 4096,
                image_crc: crc,
            })
        };
        let seal = |crc| Seal {
            image_len: 4096,
            image_crc: crc,
        };
        let (u, g) = (SealState::Unsealed, SealState::Garbled);

        assert_eq!(plan(u, false, s(1), s(1)), Plan::Unsealed);
        assert_eq!(plan(s(1), true, s(1), s(1)), Plan::Scrub(seal(1)));
        assert_eq!(plan(s(1), false, s(1), s(2)), Plan::Scrub(seal(1)));
        assert_eq!(plan(s(1), true, g, s(1)), Plan::Scrub(seal(1)));
        assert_eq!(plan(s(2), true, s(1), s(1)), Plan::Provision(seal(2)));
        assert_eq!(plan(s(2), true, g, u), Plan::Provision(seal(2)));
        assert_eq!(
            plan(s(2), false, s(1), s(1)),
            Plan::Refuse(RefuseReason::NewImageCorrupt)
        );
        assert_eq!(plan(g, false, s(1), s(1)), Plan::Scrub(seal(1)));
        for (b, c) in [(s(1), s(2)), (g, s(1)), (u, u), (g, g)] {
            assert_eq!(
                plan(g, false, b, c),
                Plan::Refuse(RefuseReason::SealsUnreadable)
            );
        }
    }

    // --- boot check --------------------------------------------------------

    #[test]
    fn first_boot_provisions_then_second_boot_is_quiet() {
        let (mut flash, seal) = fresh(6);
        let first = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(first.plan, Plan::Provision(seal));
        assert_eq!(first.sectors_written, 2 * seal.protected_count());
        assert_eq!(first.protection, Protection::Protected);
        assert_eq!(first.scrub_seal(), Some(seal));
        assert_all_agree(&mut flash, seal);

        flash.clear_writes();
        let second = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(second.plan, Plan::Scrub(seal));
        assert_eq!(second.sectors_written, 0);
        assert_eq!(second.protection, Protection::Protected);
        assert!(flash.writes().is_empty());
    }

    #[test]
    fn a_new_build_replaces_the_backups() {
        let (mut flash, _) = provisioned(7);
        let (image, seal) = sealed_image(IMAGE_LEN - 1024, 8);
        flash.install(Slot::A, &image, &seal.to_bytes());

        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(outcome.plan, Plan::Provision(seal));
        assert_all_agree(&mut flash, seal);
    }

    #[test]
    fn provisioning_writes_each_seal_after_its_image() {
        let (mut flash, seal) = fresh(9);
        boot_check(&mut flash, &mut buf()).unwrap();
        let writes = flash.writes();
        let n = seal.protected_count() as usize;
        assert_eq!(writes.len(), 2 * n);
        assert_eq!(writes[n - 1], (Slot::B, SEAL_SECTOR));
        assert_eq!(writes[2 * n - 1], (Slot::C, SEAL_SECTOR));
        assert!(writes[..n].iter().all(|&(slot, _)| slot == Slot::B));
    }

    #[test]
    fn unsealed_images_are_left_alone() {
        let (image, _) = sealed_image(IMAGE_LEN, 10);
        let mut flash = FakeFlash::new();
        flash.install(Slot::A, &image, &words_to_bytes(UNSEALED));
        let before = flash.checksum();
        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(outcome.plan, Plan::Unsealed);
        assert_eq!(outcome.protection, Protection::Unprotected);
        assert_eq!(outcome.scrub_seal(), None);
        assert_eq!(flash.checksum(), before);
    }

    #[test]
    fn a_corrupt_new_build_is_not_copied_or_reverted() {
        let (mut flash, _) = provisioned(11);
        let (image, seal) = sealed_image(IMAGE_LEN, 12);
        flash.install(Slot::A, &image, &seal.to_bytes());
        flash.flip_bit(Slot::A, 5000, 2);
        let before = flash.checksum();

        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(outcome.plan, Plan::Refuse(RefuseReason::NewImageCorrupt));
        assert_eq!(outcome.protection, Protection::Faulty);
        assert_eq!(outcome.scrub_seal(), None);
        assert_eq!(flash.checksum(), before);
    }

    #[test]
    fn boot_heals_a_flip_in_any_slot() {
        for slot in Slot::ALL {
            let (mut flash, seal) = provisioned(13);
            flash.flip_bit(slot, 2 * SECTOR_SIZE + 17, 5);
            let outcome = boot_check(&mut flash, &mut buf()).unwrap();
            assert_eq!(outcome.plan, Plan::Scrub(seal));
            assert_eq!(outcome.sectors_written, 1);
            assert_eq!(outcome.protection, Protection::Healed);
            assert!(outcome.image_intact);
            assert_all_agree(&mut flash, seal);
        }
    }

    #[test]
    fn boot_heals_a_damaged_seal_in_a() {
        let (mut flash, seal) = provisioned(14);
        flash.flip_bit(Slot::A, SEAL_OFFSET + 5, 1);
        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(outcome.plan, Plan::Scrub(seal));
        assert_eq!(outcome.protection, Protection::Healed);
        assert_all_agree(&mut flash, seal);
    }

    #[test]
    fn the_same_flip_in_two_copies_is_caught_by_the_crc() {
        let (mut flash, _) = provisioned(15);
        // B and C are now the majority, and wrong: the vote "repairs" A to
        // match them, and only the end-to-end CRC notices.
        flash.flip_bit(Slot::B, 40, 0);
        flash.flip_bit(Slot::C, 40, 0);
        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert!(!outcome.image_intact);
        assert_eq!(outcome.protection, Protection::Faulty);
    }

    #[test]
    fn two_copies_damaged_differently_are_reported_not_written() {
        let (mut flash, _) = provisioned(16);
        flash.flip_bit(Slot::B, 40, 0);
        flash.flip_bit(Slot::C, 80, 0);
        let outcome = boot_check(&mut flash, &mut buf()).unwrap();
        assert_eq!(outcome.unrepaired, 1);
        assert_eq!(outcome.sectors_written, 0);
        assert_eq!(outcome.protection, Protection::Faulty);
    }

    #[test]
    fn random_single_flips_are_always_healed() {
        let mut rng = Rng::from_seed([17, 18, 19, 20]);
        let (mut flash, seal) = provisioned(21);
        let sectors: Vec<u32> = seal.protected_sectors().collect();
        for _ in 0..300 {
            let slot = Slot::ALL[rng.index(3)];
            let sector = sectors[rng.index(sectors.len())];
            let offset = sector * SECTOR_SIZE + rng.below(SECTOR_SIZE);
            flash.flip_bit(slot, offset, rng.below(8) as u8);
            let outcome = boot_check(&mut flash, &mut buf()).unwrap();
            assert_eq!(outcome.protection, Protection::Healed);
        }
        assert_all_agree(&mut flash, seal);
    }

    // --- power loss --------------------------------------------------------

    /// Repeats `boot_check` with the power cut during write number `cut`
    /// until a boot gets through; returns the final outcome.
    fn boot_until_done(flash: &mut FakeFlash) -> BootOutcome {
        for _ in 0..10 {
            if let Ok(outcome) = boot_check(flash, &mut buf()) {
                return outcome;
            }
        }
        panic!("never booted cleanly");
    }

    #[test]
    fn provisioning_survives_a_power_cut_at_every_write() {
        let (_, seal) = fresh(22);
        let total = 2 * seal.protected_count() as usize;
        for cut in 0..total {
            let (mut flash, seal) = fresh(22);
            flash.cut_power_at_write(cut);
            assert_eq!(boot_check(&mut flash, &mut buf()), Err(PowerCut));
            let outcome = boot_until_done(&mut flash);
            assert!(
                matches!(outcome.plan, Plan::Provision(_) | Plan::Scrub(_)),
                "cut {cut}: {outcome:?}"
            );
            assert_ne!(outcome.protection, Protection::Faulty, "cut {cut}");
            assert_all_agree(&mut flash, seal);
        }
    }

    #[test]
    fn a_repair_survives_a_power_cut() {
        for slot in Slot::ALL {
            let (mut flash, seal) = provisioned(23);
            flash.flip_bit(slot, SECTOR_SIZE + 8, 4);
            flash.cut_power_at_write(0);
            assert_eq!(boot_check(&mut flash, &mut buf()), Err(PowerCut));
            // The half-written sector is still the odd one out.
            let outcome = boot_until_done(&mut flash);
            assert_eq!(outcome.protection, Protection::Healed, "{slot:?}");
            assert_all_agree(&mut flash, seal);
        }
    }

    // --- runtime scrubber --------------------------------------------------

    #[test]
    fn a_clean_pass_ends_with_an_intact_crc() {
        let (mut flash, seal) = provisioned(24);
        let mut scrubber = Scrubber::new(seal);
        let n = scrubber.sectors_per_pass();
        for pass in 0..3 {
            for i in 0..n {
                let report = scrubber.step(&mut flash, &mut buf()).unwrap();
                assert_eq!(report.outcome, SectorOutcome::Healthy);
                assert_eq!(Some(report.sector), seal.protected_sector(i));
                let expected = (i == n - 1).then_some(true);
                assert_eq!(report.pass_intact, expected, "pass {pass} step {i}");
            }
        }
        assert!(flash.writes().is_empty());
    }

    #[test]
    fn the_scrubber_repairs_a_flip_without_a_false_crc_alarm() {
        let (mut flash, seal) = provisioned(25);
        let mut scrubber = Scrubber::new(seal);
        flash.flip_bit(Slot::A, SECTOR_SIZE + 3, 6);
        let mut repaired = 0;
        let mut last = None;
        for _ in 0..scrubber.sectors_per_pass() {
            let report = scrubber.step(&mut flash, &mut buf()).unwrap();
            if report.outcome == SectorOutcome::Repaired(Slot::A) {
                repaired += 1;
            }
            last = report.pass_intact;
        }
        assert_eq!(repaired, 1);
        assert_eq!(last, Some(true));
    }

    #[test]
    fn protection_only_gets_worse() {
        let p = Protection::Protected;
        assert_eq!(p.after(SectorOutcome::Healthy), Protection::Protected);
        assert_eq!(
            p.after(SectorOutcome::Repaired(Slot::B)),
            Protection::Healed
        );
        assert_eq!(
            Protection::Healed.after(SectorOutcome::NoMajority),
            Protection::Faulty
        );
        assert_eq!(
            Protection::Faulty.after(SectorOutcome::Repaired(Slot::A)),
            Protection::Faulty
        );
        for p in [
            Protection::Protected,
            Protection::Healed,
            Protection::Unprotected,
            Protection::Faulty,
        ] {
            assert_eq!(Protection::from_u8(p.to_u8()), p);
        }
        assert_eq!(Protection::from_u8(200), Protection::Faulty);
    }

    #[test]
    fn slots_do_not_overlap() {
        assert_eq!(Slot::B.offset() - Slot::A.offset(), SLOT_SIZE);
        assert_eq!(Slot::C.offset() - Slot::B.offset(), SLOT_SIZE);
        for slot in Slot::ALL {
            assert_ne!(slot.donor(), slot);
        }
    }
}
