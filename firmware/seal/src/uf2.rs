//! UF2 encoding for the RP2040: 512-byte blocks, each carrying one 256-byte
//! flash page. Both picotool and the boot ROM's USB drive accept it.
//!
//! See <https://github.com/microsoft/uf2> for the format.

const MAGIC_START0: u32 = 0x0A32_4655;
const MAGIC_START1: u32 = 0x9E5D_5157;
const MAGIC_END: u32 = 0x0AB1_6F30;
/// "familyID present" flag.
const FLAG_FAMILY_ID: u32 = 0x0000_2000;
/// The RP2040's UF2 family ID.
const FAMILY_RP2040: u32 = 0xE48B_FF56;
/// Bytes of flash per block.
pub const PAGE: usize = 256;
const BLOCK: usize = 512;

/// Encodes `regions` (start address, bytes) as UF2. Each region's last page
/// is padded with `0xFF`.
///
/// # Panics
///
/// If a region does not start on a page boundary (a caller bug: the image
/// starts at the beginning of flash and the seal at a sector boundary).
pub fn encode(regions: &[(u32, &[u8])]) -> Vec<u8> {
    let mut pages: Vec<(u32, [u8; PAGE])> = Vec::new();
    for &(start, bytes) in regions {
        assert!(
            (start as usize).is_multiple_of(PAGE),
            "region at {start:#x} is not page-aligned"
        );
        for (i, chunk) in bytes.chunks(PAGE).enumerate() {
            let mut page = [0xFF; PAGE];
            page[..chunk.len()].copy_from_slice(chunk);
            pages.push((start + (i * PAGE) as u32, page));
        }
    }

    let total = pages.len() as u32;
    let mut out = Vec::with_capacity(pages.len() * BLOCK);
    for (index, (address, page)) in pages.iter().enumerate() {
        let header = [
            MAGIC_START0,
            MAGIC_START1,
            FLAG_FAMILY_ID,
            *address,
            PAGE as u32,
            index as u32,
            total,
            FAMILY_RP2040,
        ];
        for word in header {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(page);
        // Data area is 476 bytes; the rest of it is padding.
        out.resize(out.len() + 476 - PAGE, 0);
        out.extend_from_slice(&MAGIC_END.to_le_bytes());
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn word(block: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(block[offset..offset + 4].try_into().unwrap())
    }

    /// Decodes a UF2 file into page address → page contents, checking
    /// every block's framing.
    pub(crate) fn decode(uf2: &[u8]) -> BTreeMap<u32, Vec<u8>> {
        assert!(uf2.len().is_multiple_of(BLOCK));
        let total = uf2.len() / BLOCK;
        let mut pages = BTreeMap::new();
        for (index, block) in uf2.chunks_exact(BLOCK).enumerate() {
            assert_eq!(word(block, 0), MAGIC_START0);
            assert_eq!(word(block, 4), MAGIC_START1);
            assert_eq!(word(block, 8), FLAG_FAMILY_ID);
            assert_eq!(word(block, 16), PAGE as u32);
            assert_eq!(word(block, 20) as usize, index);
            assert_eq!(word(block, 24) as usize, total);
            assert_eq!(word(block, 28), FAMILY_RP2040);
            assert_eq!(word(block, 508), MAGIC_END);
            let previous = pages.insert(word(block, 12), block[32..32 + PAGE].to_vec());
            assert!(previous.is_none(), "page written twice");
        }
        pages
    }

    #[test]
    fn pages_and_padding() {
        let data: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        let uf2 = encode(&[(0x1000_0000, &data), (0x1007_F000, &[7u8; 16])]);
        let pages = decode(&uf2);
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[&0x1000_0000], data[..256]);
        assert_eq!(pages[&0x1000_0100][..44], data[256..]);
        assert!(pages[&0x1000_0100][44..].iter().all(|&b| b == 0xFF));
        assert_eq!(pages[&0x1007_F000][..16], [7u8; 16]);
    }
}
