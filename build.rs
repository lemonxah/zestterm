use std::fs;
use std::path::PathBuf;

const PRIME: u64 = 0x0100_0000_01b3;

fn main() {
    let engine = "crates/zestterm-vt/src";
    let mut files: Vec<PathBuf> = ["src/wire.rs", "src/pty.rs", "src/layout.rs"]
        .map(PathBuf::from)
        .to_vec();
    let entries = fs::read_dir(engine).expect("the terminal engine is part of the source");
    files.extend(entries.flatten().map(|entry| entry.path()));
    files.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        for byte in fs::read(file).unwrap_or_default() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(PRIME);
        }
    }
    println!("cargo:rerun-if-changed={engine}");
    println!("cargo:rustc-env=ZESTTERM_BUILD={hash:016x}");
}
