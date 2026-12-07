//! `retro-panel-seal <firmware.elf> <output.uf2>`: writes a sealed UF2 of
//! the firmware for the triple-redundant flash layout. See the library
//! docs (`seal`) for what sealing means.

use std::process::ExitCode;

use fw_logic::redundancy::SECTOR_SIZE;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, elf_path, uf2_path] = args.as_slice() else {
        eprintln!("usage: retro-panel-seal <firmware.elf> <output.uf2>");
        return ExitCode::from(2);
    };
    let elf = match std::fs::read(elf_path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("seal: cannot read {elf_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let sealed = match seal::seal_elf(&elf) {
        Ok(sealed) => sealed,
        Err(e) => {
            eprintln!("seal: {elf_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = std::fs::write(uf2_path, sealed.to_uf2()) {
        eprintln!("seal: cannot write {uf2_path}: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "seal: {} bytes ({} sectors), CRC-32 {:#010x} -> {uf2_path}",
        sealed.seal.image_len,
        sealed.seal.image_len.div_ceil(SECTOR_SIZE),
        sealed.seal.image_crc
    );
    ExitCode::SUCCESS
}
