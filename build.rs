//! Tells the linker where to find `libvosk.so`.
//!
//! Looks in `$VOSK_LIB_DIR`, falling back to `./vosk-lib` inside the crate.
//! An rpath is embedded so the binary finds the library at runtime too.
use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=VOSK_LIB_DIR");
    let dir = env::var("VOSK_LIB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("vosk-lib")
        });
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", dir.display());
}
