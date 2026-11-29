//! Build-time values for `nemo update`: the target triple (to pick the right
//! release archive) and the public key that verifies release signatures.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let target = env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=NEMO_TARGET={target}");

    // minisign.pub lives at the repository root. Its second line is the key.
    // A build without it (a local checkout without the file) embeds no key,
    // and `nemo update` then refuses to install anything.
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let key_path = Path::new(&manifest_dir).join("../../minisign.pub");
    println!("cargo:rerun-if-changed={}", key_path.display());
    let key = fs::read_to_string(&key_path)
        .ok()
        .and_then(|text| text.lines().nth(1).map(|line| line.trim().to_owned()))
        .unwrap_or_default();
    println!("cargo:rustc-env=NEMO_RELEASE_PUBLIC_KEY={key}");
}
