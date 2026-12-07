//! Puts `memory.x` on the linker search path.
//!
//! `cortex-m-rt`'s `link.x` includes `memory.x`; `embassy-rp` provides
//! `link-rp.x` (the `.boot2` section). Both are passed to the linker from
//! `.cargo/config.toml`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join("memory.x"), include_bytes!("memory.x")).expect("write memory.x");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");
    println!("cargo:rerun-if-changed=build.rs");
}
