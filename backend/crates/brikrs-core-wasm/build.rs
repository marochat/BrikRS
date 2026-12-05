//! JS に返す版番号を、システム全体の版番号（backend/Cargo.toml の [package] version）から取る。
//! フロントはこれを自分の版番号と比べて、wasm の作り直し忘れに気づけるようにする

use std::{env, fs, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", root.display());
    let toml = fs::read_to_string(&root).expect("backend/Cargo.toml が読めません");
    let version = toml
        .split("\n[")
        .find(|s| s.trim_start_matches('[').starts_with("package]"))
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"')))
        .expect("backend/Cargo.toml の [package] に version がありません");
    println!("cargo:rustc-env=BRIKRS_VERSION={version}");
}
