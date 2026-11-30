//! Emits `cfg(ner_runtime)` when the `ner` feature is on and the target has
//! prebuilt ONNX Runtime binaries. The target list must match the
//! target-specific `ort` dependency in Cargo.toml.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ner_runtime)");
    let ner = std::env::var_os("CARGO_FEATURE_NER").is_some();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let prebuilt = !(os == "macos" && arch == "x86_64");
    if ner && prebuilt {
        println!("cargo::rustc-cfg=ner_runtime");
    }
}
