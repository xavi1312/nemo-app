//! Emits the NER runtime cfgs.
//!
//! - `ner_runtime`: the `ner` feature is on (every target has an engine).
//! - `ner_ort`: ONNX Runtime runs the model (every target except macOS Intel,
//!   where `ort` has no prebuilt binaries).
//! - `ner_tract`: the pure-Rust `tract` runs the same model (macOS Intel).
//!
//! The macOS Intel test must match the target-specific `ort` and `tract-onnx`
//! dependencies in Cargo.toml.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ner_runtime)");
    println!("cargo::rustc-check-cfg=cfg(ner_ort)");
    println!("cargo::rustc-check-cfg=cfg(ner_tract)");
    let ner = std::env::var_os("CARGO_FEATURE_NER").is_some();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let macos_intel = os == "macos" && arch == "x86_64";
    if ner {
        println!("cargo::rustc-cfg=ner_runtime");
        if macos_intel {
            println!("cargo::rustc-cfg=ner_tract");
        } else {
            println!("cargo::rustc-cfg=ner_ort");
        }
    }
}
