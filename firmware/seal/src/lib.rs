//! Seals a firmware build for the triple-redundant flash layout.
//!
//! The firmware ELF carries an "unsealed" placeholder in slot A's seal
//! sector (see `fw_logic::redundancy`). This tool lays the ELF's flash
//! contents out exactly as they will sit in flash, computes the image's
//! length and CRC-32, and writes a UF2 file containing the image and the
//! real seal. Flashing that UF2 (with picotool, or by copying it to the
//! BOOTSEL drive) lets the firmware recognise the new build, copy it into
//! the backup slots, and protect it from then on.
//!
//! The tool is strict on purpose: anything it does not expect (data outside
//! slot A, overlapping segments, a missing or misplaced placeholder) is an
//! error, because a seal that does not describe exactly what lands in flash
//! would make the firmware refuse or, worse, mis-repair the image.

pub mod elf;
pub mod uf2;

use core::fmt;

use fw_logic::redundancy::crc32::crc32;
use fw_logic::redundancy::seal::{SEAL_BYTES, UNSEALED, words_to_bytes};
use fw_logic::redundancy::{FLASH_BASE, SEAL_ADDRESS, Seal};

/// Why an ELF could not be sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SealError {
    /// The file is not a usable ELF.
    Elf(elf::ElfError),
    /// A segment with data lies outside slot A, or straddles the seal.
    OutsideSlot {
        /// The segment's load address.
        address: u32,
        /// Its length in bytes.
        len: u32,
    },
    /// Two segments overlap.
    Overlap {
        /// Load address of the second segment.
        address: u32,
    },
    /// No segment starts at the beginning of flash (no second-stage
    /// bootloader).
    NoBootloader,
    /// No 16-byte placeholder at [`SEAL_ADDRESS`]: `memory.x` and
    /// `fw_logic::redundancy` disagree, or the ELF is not this firmware.
    NoPlaceholder,
    /// The placeholder is there but already holds something else (the ELF
    /// was sealed before, or built from different code).
    UnexpectedPlaceholder,
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Elf(e) => write!(f, "not a usable ELF: {e}"),
            Self::OutsideSlot { address, len } => write!(
                f,
                "segment at {address:#010x} ({len} bytes) lies outside slot A's image area \
                 ({FLASH_BASE:#010x}..{SEAL_ADDRESS:#010x}) and is not the seal placeholder"
            ),
            Self::Overlap { address } => write!(f, "segment at {address:#010x} overlaps another"),
            Self::NoBootloader => write!(
                f,
                "nothing is loaded at {FLASH_BASE:#010x}: the image has no second-stage bootloader"
            ),
            Self::NoPlaceholder => write!(
                f,
                "no seal placeholder at {SEAL_ADDRESS:#010x}: check memory.x against \
                 fw_logic::redundancy"
            ),
            Self::UnexpectedPlaceholder => write!(
                f,
                "the seal placeholder at {SEAL_ADDRESS:#010x} does not hold the unsealed marker"
            ),
        }
    }
}

impl std::error::Error for SealError {}

impl From<elf::ElfError> for SealError {
    fn from(e: elf::ElfError) -> Self {
        Self::Elf(e)
    }
}

/// A sealed build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    /// Slot A's image from the start of flash, gaps filled with `0xFF`,
    /// padded to a multiple of 4 bytes.
    pub image: Vec<u8>,
    /// The seal describing `image`.
    pub seal: Seal,
}

impl Sealed {
    /// The UF2 file to flash: the image, then the seal.
    pub fn to_uf2(&self) -> Vec<u8> {
        let seal = self.seal.to_bytes();
        uf2::encode(&[(FLASH_BASE, &self.image), (SEAL_ADDRESS, &seal)])
    }
}

/// Seals the ELF in `bytes`.
///
/// # Errors
///
/// See [`SealError`].
pub fn seal_elf(bytes: &[u8]) -> Result<Sealed, SealError> {
    let mut image_segments = Vec::new();
    let mut placeholder = None;
    for segment in elf::load_segments(bytes)? {
        let len = segment.data.len() as u32;
        let end = segment.address.checked_add(len);
        if segment.address == SEAL_ADDRESS && len as usize == SEAL_BYTES {
            placeholder = Some(segment.data);
        } else if segment.address >= FLASH_BASE && end.is_some_and(|end| end <= SEAL_ADDRESS) {
            image_segments.push(segment);
        } else {
            return Err(SealError::OutsideSlot {
                address: segment.address,
                len,
            });
        }
    }
    match placeholder {
        None => return Err(SealError::NoPlaceholder),
        Some(data) if data != words_to_bytes(UNSEALED) => {
            return Err(SealError::UnexpectedPlaceholder);
        }
        Some(_) => {}
    }

    image_segments.sort_by_key(|s| s.address);
    if image_segments
        .first()
        .is_none_or(|s| s.address != FLASH_BASE)
    {
        return Err(SealError::NoBootloader);
    }
    let mut image: Vec<u8> = Vec::new();
    for segment in &image_segments {
        let start = (segment.address - FLASH_BASE) as usize;
        if start < image.len() {
            return Err(SealError::Overlap {
                address: segment.address,
            });
        }
        image.resize(start, 0xFF);
        image.extend_from_slice(segment.data);
    }
    image.resize(image.len().next_multiple_of(4), 0xFF);

    let seal = Seal {
        image_len: image.len() as u32,
        image_crc: crc32(&image),
    };
    Ok(Sealed { image, seal })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fw_logic::redundancy::seal::{SealState, parse_bytes};

    /// A minimal ELF32 little-endian ARM file with the given `(paddr,
    /// data)` load segments.
    pub(crate) fn make_elf(segments: &[(u32, &[u8])]) -> Vec<u8> {
        const EHDR: usize = 52;
        const PHDR: usize = 32;
        let mut out = vec![0u8; EHDR];
        out[..4].copy_from_slice(b"\x7fELF");
        out[4] = 1; // 32-bit
        out[5] = 1; // little-endian
        out[6] = 1; // version
        out[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // executable
        out[0x12..0x14].copy_from_slice(&40u16.to_le_bytes()); // ARM
        out[0x1C..0x20].copy_from_slice(&(EHDR as u32).to_le_bytes());
        out[0x2A..0x2C].copy_from_slice(&(PHDR as u16).to_le_bytes());
        out[0x2C..0x2E].copy_from_slice(&(segments.len() as u16).to_le_bytes());
        let data_start = EHDR + PHDR * segments.len();
        let mut data_offset = data_start;
        for (address, data) in segments {
            let fields = [
                1, // PT_LOAD
                data_offset as u32,
                *address,
                *address,
                data.len() as u32,
                data.len() as u32,
                5,
                4,
            ];
            for field in fields {
                out.extend_from_slice(&field.to_le_bytes());
            }
            data_offset += data.len();
        }
        for (_, data) in segments {
            out.extend_from_slice(data);
        }
        out
    }

    fn placeholder() -> [u8; SEAL_BYTES] {
        words_to_bytes(UNSEALED)
    }

    #[test]
    fn seals_a_well_formed_build() {
        let boot2 = [0xB2u8; 256];
        let text = [0x11u8; 1000];
        let data = [0x22u8; 6];
        let elf = make_elf(&[
            (FLASH_BASE, &boot2),
            (FLASH_BASE + 256, &text),
            // A gap of two bytes, then data whose end is not word-aligned.
            (FLASH_BASE + 1258, &data),
            (SEAL_ADDRESS, &placeholder()),
        ]);
        let sealed = seal_elf(&elf).unwrap();

        assert_eq!(sealed.image.len(), 1264);
        assert_eq!(&sealed.image[..256], &boot2);
        assert_eq!(&sealed.image[256..1256], &text);
        assert_eq!(&sealed.image[1256..1258], &[0xFF, 0xFF]);
        assert_eq!(&sealed.image[1258..1264], &data);
        assert_eq!(sealed.seal.image_len, 1264);
        assert_eq!(sealed.seal.image_crc, crc32(&sealed.image));

        // What lands in flash from the UF2 is the image and a valid seal.
        let flash = uf2::tests::decode(&sealed.to_uf2());
        let mut seal = [0u8; SEAL_BYTES];
        seal.copy_from_slice(&flash[&SEAL_ADDRESS][..SEAL_BYTES]);
        assert_eq!(parse_bytes(&seal), SealState::Sealed(sealed.seal));
        let mut image = Vec::new();
        for page in 0..sealed.image.len().div_ceil(256) {
            image.extend_from_slice(&flash[&(FLASH_BASE + 256 * page as u32)]);
        }
        assert_eq!(&image[..sealed.image.len()], &sealed.image[..]);
    }

    #[test]
    fn segment_order_in_the_file_does_not_matter() {
        let boot2 = [1u8; 256];
        let text = [2u8; 8];
        let a = make_elf(&[
            (FLASH_BASE, &boot2),
            (FLASH_BASE + 256, &text),
            (SEAL_ADDRESS, &placeholder()),
        ]);
        let b = make_elf(&[
            (SEAL_ADDRESS, &placeholder()),
            (FLASH_BASE + 256, &text),
            (FLASH_BASE, &boot2),
        ]);
        assert_eq!(seal_elf(&a).unwrap(), seal_elf(&b).unwrap());
    }

    #[test]
    fn rejects_a_missing_placeholder() {
        let elf = make_elf(&[(FLASH_BASE, &[0u8; 256])]);
        assert_eq!(seal_elf(&elf), Err(SealError::NoPlaceholder));
    }

    #[test]
    fn rejects_an_already_sealed_elf() {
        let seal = Seal {
            image_len: 256,
            image_crc: 0,
        }
        .to_bytes();
        let elf = make_elf(&[(FLASH_BASE, &[0u8; 256]), (SEAL_ADDRESS, &seal)]);
        assert_eq!(seal_elf(&elf), Err(SealError::UnexpectedPlaceholder));
    }

    #[test]
    fn rejects_data_outside_the_image_area() {
        let p = placeholder();
        for address in [
            0x2000_0000,
            SEAL_ADDRESS - 4,
            SEAL_ADDRESS + 16,
            0x1008_0000,
        ] {
            let elf = make_elf(&[
                (FLASH_BASE, &[0u8; 256]),
                (address, &[0u8; 8]),
                (SEAL_ADDRESS, &p),
            ]);
            assert_eq!(
                seal_elf(&elf),
                Err(SealError::OutsideSlot { address, len: 8 }),
                "{address:#x}"
            );
        }
    }

    #[test]
    fn rejects_overlaps_and_a_missing_bootloader() {
        let p = placeholder();
        let overlap = make_elf(&[
            (FLASH_BASE, &[0u8; 256]),
            (FLASH_BASE + 200, &[0u8; 8]),
            (SEAL_ADDRESS, &p),
        ]);
        assert_eq!(
            seal_elf(&overlap),
            Err(SealError::Overlap {
                address: FLASH_BASE + 200
            })
        );
        let no_boot2 = make_elf(&[(FLASH_BASE + 256, &[0u8; 8]), (SEAL_ADDRESS, &p)]);
        assert_eq!(seal_elf(&no_boot2), Err(SealError::NoBootloader));
    }
}
