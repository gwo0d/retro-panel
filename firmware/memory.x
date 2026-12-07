/* Pimoroni Tiny2040, 2 MB variant (W25Q16 flash).
 *
 * The flash holds three 512 KiB slots: A (the live image, here), and the
 * backups B (0x10080000) and C (0x10100000), which the firmware writes
 * itself (see `fw_logic::redundancy`). Slot A ends with a 4 KiB seal
 * sector; the image proper must fit in front of it. These numbers must
 * match `SLOT_SIZE` and `SEAL_ADDRESS` in `logic/src/redundancy.rs`; the
 * seal tool refuses an ELF whose placeholder is anywhere else.
 */
MEMORY {
    /* Second-stage bootloader: the first 256 bytes of flash. */
    BOOT2 : ORIGIN = 0x10000000, LENGTH = 0x100
    /* The rest of slot A, up to its seal sector. */
    FLASH : ORIGIN = 0x10000100, LENGTH = 512K - 0x100 - 4K
    /* Slot A's seal sector: only the 16-byte seal is used. */
    SEAL  : ORIGIN = 0x1007F000, LENGTH = 4K
    /* The four striped 64 KiB SRAM banks. SRAM4/5 (2 x 4 KiB at
       0x20040000) are left unused. */
    RAM   : ORIGIN = 0x20000000, LENGTH = 256K
}

SECTIONS {
    /* The "unsealed" placeholder (`IMAGE_SEAL` in src/redundancy.rs). */
    .image_seal ORIGIN(SEAL) :
    {
        KEEP(*(.image_seal));
    } > SEAL
}
