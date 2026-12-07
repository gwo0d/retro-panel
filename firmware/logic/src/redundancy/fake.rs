//! A simulated flash for the tests: three slots in memory, a write log,
//! and the ability to lose power in the middle of a write.

use std::vec;
use std::vec::Vec;

use retro_engine::rng::Rng;

use super::crc32::crc32;
use super::scrub::SlotFlash;
use super::seal::{SEAL_BYTES, Seal};
use super::{SEAL_OFFSET, SECTOR_BYTES, SECTOR_SIZE, SLOT_SIZE, Slot};

/// The error the fake returns when its power is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PowerCut;

/// Three slots of erased flash.
pub(crate) struct FakeFlash {
    mem: Vec<u8>,
    writes: Vec<(Slot, u32)>,
    write_count: usize,
    cut_at: Option<usize>,
    stuck: Option<(Slot, u32)>,
}

impl FakeFlash {
    pub(crate) fn new() -> Self {
        Self {
            mem: vec![0xFF; 3 * SLOT_SIZE as usize],
            writes: Vec::new(),
            write_count: 0,
            cut_at: None,
            stuck: None,
        }
    }

    fn addr(slot: Slot, offset: u32) -> usize {
        (slot.offset() + offset) as usize
    }

    /// Writes an image and its seal into `slot`, as flashing would.
    pub(crate) fn install(&mut self, slot: Slot, image: &[u8], seal: &[u8; SEAL_BYTES]) {
        let start = Self::addr(slot, 0);
        self.mem[start..start + image.len()].copy_from_slice(image);
        let seal_at = Self::addr(slot, SEAL_OFFSET);
        self.mem[seal_at..seal_at + SEAL_BYTES].copy_from_slice(seal);
    }

    pub(crate) fn flip_bit(&mut self, slot: Slot, offset: u32, bit: u8) {
        self.mem[Self::addr(slot, offset)] ^= 1 << bit;
    }

    /// Makes bit 0 of the byte at `offset` in `slot` come out inverted
    /// every time its sector is programmed: a worn-out cell.
    pub(crate) fn set_stuck_bit(&mut self, slot: Slot, offset: u32) {
        self.stuck = Some((slot, offset));
    }

    /// Loses power half-way through programming the `index`-th sector
    /// write from now (counting from 0), once.
    pub(crate) fn cut_power_at_write(&mut self, index: usize) {
        self.cut_at = Some(self.write_count + index);
    }

    pub(crate) fn writes(&self) -> &[(Slot, u32)] {
        &self.writes
    }

    pub(crate) fn clear_writes(&mut self) {
        self.writes.clear();
    }

    /// A checksum of the whole flash, to show nothing was written.
    pub(crate) fn checksum(&self) -> u32 {
        crc32(&self.mem)
    }
}

impl SlotFlash for FakeFlash {
    type Error = PowerCut;

    fn read(&mut self, slot: Slot, offset: u32, buf: &mut [u8]) -> Result<(), PowerCut> {
        assert!(
            offset.is_multiple_of(4) && buf.len().is_multiple_of(4),
            "unaligned read"
        );
        assert!(
            offset as usize + buf.len() <= SLOT_SIZE as usize,
            "read past slot"
        );
        let start = Self::addr(slot, offset);
        buf.copy_from_slice(&self.mem[start..start + buf.len()]);
        Ok(())
    }

    fn rewrite_sector(
        &mut self,
        slot: Slot,
        sector: u32,
        data: &[u8; SECTOR_BYTES],
    ) -> Result<(), PowerCut> {
        assert!(sector < SLOT_SIZE / SECTOR_SIZE, "sector past slot");
        let index = self.write_count;
        self.write_count += 1;
        self.writes.push((slot, sector));

        let start = Self::addr(slot, sector * SECTOR_SIZE);
        let target = &mut self.mem[start..start + SECTOR_BYTES];
        target.fill(0xFF);
        if self.cut_at == Some(index) {
            self.cut_at = None;
            let half = SECTOR_BYTES / 2;
            target[..half].copy_from_slice(&data[..half]);
            return Err(PowerCut);
        }
        target.copy_from_slice(data);
        if let Some((stuck_slot, offset)) = self.stuck
            && stuck_slot == slot
            && offset / SECTOR_SIZE == sector
        {
            self.mem[Self::addr(slot, offset)] ^= 1;
        }
        Ok(())
    }
}

/// A pseudo-random image of `len` bytes and its seal.
pub(crate) fn sealed_image(len: u32, seed: u32) -> (Vec<u8>, Seal) {
    let mut rng = Rng::from_seed([seed, seed ^ 0x9E37_79B9, 7, 11]);
    let image: Vec<u8> = (0..len).map(|_| rng.next_u32() as u8).collect();
    let seal = Seal {
        image_len: len,
        image_crc: crc32(&image),
    };
    (image, seal)
}
