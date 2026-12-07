/* Pimoroni Tiny2040, 2 MB variant (W25Q16 flash). */
MEMORY {
    /* Second-stage bootloader: the first 256 bytes of flash. */
    BOOT2 : ORIGIN = 0x10000000, LENGTH = 0x100
    /* The rest of the 2 MB flash. */
    FLASH : ORIGIN = 0x10000100, LENGTH = 2048K - 0x100
    /* The four striped 64 KiB SRAM banks. SRAM4/5 (2 x 4 KiB at
       0x20040000) are left unused. */
    RAM   : ORIGIN = 0x20000000, LENGTH = 256K
}
