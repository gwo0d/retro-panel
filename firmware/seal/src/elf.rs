//! Just enough ELF parsing to find what a program loads into flash: the
//! `PT_LOAD` program headers of a 32-bit little-endian ARM executable.
//! Segments are placed at their *physical* (load) address, as picotool
//! does, so initialised RAM data appears at its flash copy.

use core::fmt;

/// A loadable segment's file contents and load address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    /// Physical (load) address.
    pub address: u32,
    /// The bytes stored in the file (`p_filesz` of them).
    pub data: &'a [u8],
}

/// Why a file is not a usable ELF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    /// Missing `\x7fELF` magic.
    NotElf,
    /// Not 32-bit, little-endian ARM.
    WrongKind,
    /// A header or segment points past the end of the file.
    Truncated,
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotElf => "not an ELF file",
            Self::WrongKind => "not a 32-bit little-endian ARM ELF",
            Self::Truncated => "truncated or malformed headers",
        })
    }
}

const PT_LOAD: u32 = 1;
const EM_ARM: u16 = 40;

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, ElfError> {
    let field = bytes.get(offset..offset + 2).ok_or(ElfError::Truncated)?;
    Ok(u16::from_le_bytes([field[0], field[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, ElfError> {
    let field = bytes.get(offset..offset + 4).ok_or(ElfError::Truncated)?;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

/// The `PT_LOAD` segments that carry file data (zero-filled `.bss`-style
/// segments are skipped: nothing of them is written to flash).
///
/// # Errors
///
/// See [`ElfError`].
pub fn load_segments(bytes: &[u8]) -> Result<Vec<Segment<'_>>, ElfError> {
    if bytes.get(..4) != Some(b"\x7fELF".as_slice()) {
        return Err(ElfError::NotElf);
    }
    let (class, data) = (bytes.get(4), bytes.get(5));
    if class != Some(&1) || data != Some(&1) || u16_at(bytes, 0x12)? != EM_ARM {
        return Err(ElfError::WrongKind);
    }
    let phoff = u32_at(bytes, 0x1C)? as usize;
    let phentsize = usize::from(u16_at(bytes, 0x2A)?);
    let phnum = usize::from(u16_at(bytes, 0x2C)?);
    if phentsize < 32 {
        return Err(ElfError::Truncated);
    }

    let mut segments = Vec::new();
    for i in 0..phnum {
        let header = phoff + i * phentsize;
        if u32_at(bytes, header)? != PT_LOAD {
            continue;
        }
        let offset = u32_at(bytes, header + 4)? as usize;
        let address = u32_at(bytes, header + 12)?;
        let filesz = u32_at(bytes, header + 16)? as usize;
        if filesz == 0 {
            continue;
        }
        let data = bytes
            .get(offset..offset.checked_add(filesz).ok_or(ElfError::Truncated)?)
            .ok_or(ElfError::Truncated)?;
        segments.push(Segment { address, data });
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::make_elf;

    #[test]
    fn reads_segments() {
        let elf = make_elf(&[(0x1000_0000, b"abcd"), (0x2000_0000, b"xy")]);
        let segments = load_segments(&elf).unwrap();
        assert_eq!(
            segments,
            [
                Segment {
                    address: 0x1000_0000,
                    data: b"abcd"
                },
                Segment {
                    address: 0x2000_0000,
                    data: b"xy"
                }
            ]
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(load_segments(b"hello"), Err(ElfError::NotElf));
        let mut elf = make_elf(&[(0, b"abcd")]);
        elf[4] = 2; // 64-bit
        assert_eq!(load_segments(&elf), Err(ElfError::WrongKind));
        let elf = make_elf(&[(0, b"abcd")]);
        assert_eq!(load_segments(&elf[..60]), Err(ElfError::Truncated));
        assert_eq!(
            load_segments(&elf[..elf.len() - 1]),
            Err(ElfError::Truncated)
        );
    }
}
