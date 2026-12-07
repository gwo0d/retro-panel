//! The image seal: 16 bytes at [`SEAL_OFFSET`](super::SEAL_OFFSET) of each
//! slot describing the image in that slot.
//!
//! | Word | Sealed                    | Placeholder (unsealed ELF) |
//! |------|---------------------------|----------------------------|
//! | 0    | [`SEALED_MAGIC`] `"RPS1"`   | [`UNSEALED_MAGIC`] `"RPU1"`  |
//! | 1    | image length in bytes     | 0                          |
//! | 2    | CRC-32 of the image       | 0                          |
//! | 3    | CRC-32 of words 0–2       | 0                          |
//!
//! Words are little-endian. The image length is a multiple of 4 (the seal
//! tool pads the image), so the image can be read a word at a time. Word 3 lets a corrupted seal be told apart from
//! a seal that describes a different build: any bit flip in the seal makes
//! it [`SealState::Garbled`].

use super::crc32::crc32;
use super::{SEAL_OFFSET, SEAL_SECTOR, SECTOR_SIZE};

/// First word of a real seal: `"RPS1"`.
pub const SEALED_MAGIC: u32 = u32::from_le_bytes(*b"RPS1");
/// First word of the placeholder linked into every ELF: `"RPU1"`.
pub const UNSEALED_MAGIC: u32 = u32::from_le_bytes(*b"RPU1");
/// The placeholder seal, exactly as the firmware links it.
pub const UNSEALED: [u32; 4] = [UNSEALED_MAGIC, 0, 0, 0];
/// Size of a seal in bytes.
pub const SEAL_BYTES: usize = 16;

/// What a seal says about the image in its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Seal {
    /// Image length in bytes from the start of the slot (including the
    /// second-stage bootloader).
    pub image_len: u32,
    /// CRC-32 of those bytes.
    pub image_crc: u32,
}

/// The result of reading a seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SealState {
    /// The placeholder: the slot was flashed from an unsealed ELF.
    Unsealed,
    /// A well-formed seal.
    Sealed(Seal),
    /// Neither: erased, corrupted, or never written.
    Garbled,
}

impl Seal {
    /// The four seal words.
    pub fn to_words(self) -> [u32; 4] {
        [
            SEALED_MAGIC,
            self.image_len,
            self.image_crc,
            check_word(SEALED_MAGIC, self.image_len, self.image_crc),
        ]
    }

    /// The seal as it is stored in flash.
    pub fn to_bytes(self) -> [u8; SEAL_BYTES] {
        words_to_bytes(self.to_words())
    }

    /// Number of sectors the image occupies (the last may be partial).
    pub const fn image_sectors(self) -> u32 {
        self.image_len.div_ceil(SECTOR_SIZE)
    }

    /// Number of protected sectors: the image's plus the seal's.
    pub const fn protected_count(self) -> u32 {
        self.image_sectors() + 1
    }

    /// The `index`-th protected sector, in scrub order: the image sectors
    /// from the start, then the seal sector. `None` past the end.
    pub const fn protected_sector(self, index: u32) -> Option<u32> {
        let image = self.image_sectors();
        if index < image {
            Some(index)
        } else if index == image {
            Some(SEAL_SECTOR)
        } else {
            None
        }
    }

    /// Every protected sector, seal sector last.
    pub fn protected_sectors(self) -> impl Iterator<Item = u32> {
        (0..self.protected_count()).filter_map(move |i| self.protected_sector(i))
    }

    /// The bytes of image sector `sector` that the CRC covers.
    pub fn image_bytes_in(self, sector: u32) -> core::ops::Range<u32> {
        let start = sector * SECTOR_SIZE;
        let end = (start + SECTOR_SIZE).min(self.image_len);
        start.min(end)..end
    }
}

/// Word 3 of a seal.
fn check_word(magic: u32, len: u32, crc: u32) -> u32 {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&magic.to_le_bytes());
    bytes[4..8].copy_from_slice(&len.to_le_bytes());
    bytes[8..].copy_from_slice(&crc.to_le_bytes());
    crc32(&bytes)
}

/// Converts seal words to their stored form.
pub fn words_to_bytes(words: [u32; 4]) -> [u8; SEAL_BYTES] {
    let mut bytes = [0u8; SEAL_BYTES];
    for (out, word) in bytes.chunks_exact_mut(4).zip(words) {
        out.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

/// Interprets four seal words.
pub fn parse_words(words: [u32; 4]) -> SealState {
    if words == UNSEALED {
        return SealState::Unsealed;
    }
    let [magic, image_len, image_crc, check] = words;
    let well_formed = magic == SEALED_MAGIC
        && check == check_word(magic, image_len, image_crc)
        && image_len > 0
        && image_len <= SEAL_OFFSET
        && image_len.is_multiple_of(4);
    if well_formed {
        SealState::Sealed(Seal {
            image_len,
            image_crc,
        })
    } else {
        SealState::Garbled
    }
}

/// Interprets a seal as stored in flash.
pub fn parse_bytes(bytes: &[u8; SEAL_BYTES]) -> SealState {
    let mut words = [0u32; 4];
    for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(4)) {
        let mut le = [0u8; 4];
        le.copy_from_slice(chunk);
        *word = u32::from_le_bytes(le);
    }
    parse_words(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const SEAL: Seal = Seal {
        image_len: 3 * SECTOR_SIZE + 100,
        image_crc: 0x1234_5678,
    };

    #[test]
    fn round_trips() {
        assert_eq!(parse_bytes(&SEAL.to_bytes()), SealState::Sealed(SEAL));
        assert_eq!(parse_words(SEAL.to_words()), SealState::Sealed(SEAL));
    }

    #[test]
    fn placeholder_reads_as_unsealed() {
        assert_eq!(parse_words(UNSEALED), SealState::Unsealed);
        assert_eq!(parse_bytes(&words_to_bytes(UNSEALED)), SealState::Unsealed);
    }

    #[test]
    fn erased_flash_is_garbled() {
        assert_eq!(parse_bytes(&[0xFF; SEAL_BYTES]), SealState::Garbled);
        assert_eq!(parse_bytes(&[0; SEAL_BYTES]), SealState::Garbled);
    }

    #[test]
    fn any_bit_flip_garbles_a_seal() {
        for (name, original) in [
            ("sealed", SEAL.to_bytes()),
            ("placeholder", words_to_bytes(UNSEALED)),
        ] {
            for byte in 0..SEAL_BYTES {
                for bit in 0..8 {
                    let mut bytes = original;
                    bytes[byte] ^= 1 << bit;
                    assert_eq!(
                        parse_bytes(&bytes),
                        SealState::Garbled,
                        "{name}: flip at {byte}.{bit}"
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_impossible_lengths() {
        for image_len in [0, 6, SEAL_OFFSET + 4, u32::MAX] {
            let seal = Seal {
                image_len,
                image_crc: 1,
            };
            assert_eq!(parse_words(seal.to_words()), SealState::Garbled);
        }
        let largest = Seal {
            image_len: SEAL_OFFSET,
            image_crc: 1,
        };
        assert_eq!(parse_words(largest.to_words()), SealState::Sealed(largest));
    }

    #[test]
    fn protected_sectors_cover_the_image_then_the_seal() {
        let sectors: Vec<u32> = SEAL.protected_sectors().collect();
        assert_eq!(sectors, [0, 1, 2, 3, SEAL_SECTOR]);
        assert_eq!(SEAL.protected_count(), 5);
        assert_eq!(SEAL.protected_sector(5), None);

        let exact = Seal {
            image_len: 2 * SECTOR_SIZE,
            image_crc: 0,
        };
        assert_eq!(
            exact.protected_sectors().collect::<Vec<_>>(),
            [0, 1, SEAL_SECTOR]
        );
    }

    #[test]
    fn image_bytes_stop_at_the_image_end() {
        assert_eq!(SEAL.image_bytes_in(0), 0..SECTOR_SIZE);
        assert_eq!(
            SEAL.image_bytes_in(3),
            3 * SECTOR_SIZE..3 * SECTOR_SIZE + 100
        );
        assert!(SEAL.image_bytes_in(4).is_empty());
    }
}
