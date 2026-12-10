//! Build-time value for model installs: the public key that verifies the
//! signatures of model packages.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    // minisign.pub lives at the repository root. Its second line is the key.
    // A build without it (a local checkout without the file) embeds no key,
    // and installing a model then refuses to continue.
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let key_path = Path::new(&manifest_dir).join("../../minisign.pub");
    println!("cargo:rerun-if-changed={}", key_path.display());
    let key = fs::read_to_string(&key_path)
        .ok()
        .and_then(|text| text.lines().nth(1).map(|line| line.trim().to_owned()))
        .unwrap_or_default();
    println!("cargo:rustc-env=NEMO_RELEASE_PUBLIC_KEY={key}");
}
