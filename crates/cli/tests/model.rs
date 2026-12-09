//! End-to-end tests of `nemo model`, running the real binary with packages
//! built and signed here with a throwaway key. Every value is invented, and
//! nothing connects to the network.
//!
//! The throwaway key reaches nemo through `NEMO_TEST_RELEASE_PUBLIC_KEY`,
//! which only debug builds read, so these tests do not run with `--release`.
#![cfg(all(any(feature = "ner", feature = "ocr"), debug_assertions))]
// Helpers of one model kind are unused when its feature is off.
#![allow(dead_code)]
// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use sha2::{Digest, Sha256};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Largest package `nemo model install` accepts (512 MiB).
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

struct Sandbox {
    root: PathBuf,
    keys: minisign::KeyPair,
}

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("nemo-model-{}-{n}", std::process::id()));
        fs::create_dir_all(&root).expect("sandbox");
        Self {
            root: root.canonicalize().expect("canonical"),
            keys: minisign::KeyPair::generate_unencrypted_keypair().expect("keypair"),
        }
    }

    /// Runs `nemo` with `args`. The user data directory is inside the
    /// sandbox, and packages are verified with the sandbox key.
    fn nemo(&self, args: &[&str]) -> Output {
        let data = self.root.join("userdata");
        Command::new(env!("CARGO_BIN_EXE_nemo"))
            .args(args)
            .current_dir(&self.root)
            .env("HOME", &data)
            .env("XDG_DATA_HOME", &data)
            .env("LOCALAPPDATA", &data)
            .env("NEMO_TEST_RELEASE_PUBLIC_KEY", self.keys.pk.to_base64())
            .output()
            .expect("runs nemo")
    }

    /// Where `nemo` keeps the NER model with the environment of [`Self::nemo`].
    fn model_dir(&self) -> PathBuf {
        self.models_dir().join("ner")
    }

    /// Where `nemo` keeps the OCR model.
    fn ocr_dir(&self) -> PathBuf {
        self.models_dir().join("ocr")
    }

    fn models_dir(&self) -> PathBuf {
        let data = self.root.join("userdata");
        let data = if cfg!(target_os = "macos") {
            data.join("Library").join("Application Support")
        } else {
            data
        };
        data.join("nemo").join("models")
    }

    /// Writes `archive` as `downloads/<name>` with a signature whose trusted
    /// comment is `comment`, and returns the package path.
    fn write_package(&self, name: &str, archive: &[u8], comment: &str) -> PathBuf {
        let signature = sign(&self.keys, archive, comment);
        self.write_signed(name, archive, &signature)
    }

    fn write_signed(&self, name: &str, archive: &[u8], signature: &str) -> PathBuf {
        let dir = self.root.join("downloads");
        fs::create_dir_all(&dir).expect("downloads");
        let path = dir.join(name);
        fs::write(&path, archive).expect("package");
        fs::write(dir.join(format!("{name}.minisig")), signature).expect("signature");
        path
    }

    fn install_from(&self, package: &Path) -> Output {
        self.nemo(&[
            "model",
            "install",
            "--from",
            package.to_str().expect("utf-8"),
        ])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn sign(keys: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
    minisign::sign(
        Some(&keys.pk),
        &keys.sk,
        Cursor::new(data),
        Some(comment),
        None,
    )
    .expect("signs")
    .into_string()
}

fn comment(version: u64) -> String {
    format!("nemo-ner-model model-ner-v{version} nemo-ner-{version}.tar.xz")
}

fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Files of a model package with invented content. `model_override`
/// replaces the model bytes after the manifest is written.
fn package_files(version: &str, model_override: Option<&[u8]>) -> Vec<(&'static str, Vec<u8>)> {
    let model = b"invented onnx bytes".to_vec();
    let tokenizer = b"{\"invented\": true}".to_vec();
    let license = b"Invented license text".to_vec();
    let mut files = serde_json::Map::new();
    for (name, content) in [
        ("model.onnx", &model),
        ("tokenizer.json", &tokenizer),
        ("LICENSE.txt", &license),
    ] {
        files.insert(
            name.to_owned(),
            serde_json::json!({ "sha256": sha256(content), "size": content.len() }),
        );
    }
    let manifest = serde_json::json!({
        "format": 1,
        "version": version,
        "labels": ["O", "B-PER", "I-PER", "B-ORG", "I-ORG", "B-LOC", "I-LOC"],
        "special_tokens": { "bos": 0, "eos": 2, "pad": 1 },
        "source": "Invented test model",
        "license": "Invented-1.0",
        "files": files,
    });
    vec![
        ("manifest.json", manifest.to_string().into_bytes()),
        ("model.onnx", model_override.map_or(model, <[u8]>::to_vec)),
        ("tokenizer.json", tokenizer),
        ("LICENSE.txt", license),
    ]
}

/// A `.tar.xz` with `files` inside a `nemo-ner/` directory.
fn tar_xz(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    tar_xz_in("nemo-ner", files)
}

/// A `.tar.xz` with `files` inside the directory `dir`.
fn tar_xz_in(dir: &str, files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, format!("{dir}/{name}"), content.as_slice())
            .expect("append");
    }
    let tar = tar.into_inner().expect("tar");
    let mut xz = Vec::new();
    lzma_rs::xz_compress(&mut Cursor::new(tar), &mut xz).expect("xz");
    xz
}

fn package(version: u64) -> Vec<u8> {
    tar_xz(&package_files(&version.to_string(), None))
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Entries of the directory that holds the model, sorted, without the lock
/// file that `nemo model` keeps there.
fn models_entries(sandbox: &Sandbox) -> Vec<String> {
    let models = sandbox.model_dir().parent().expect("models").to_path_buf();
    if !models.exists() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(&models)
        .expect("models")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name != ".ner.lock" && name != ".ocr.lock")
        .collect();
    names.sort();
    names
}

/// Asserts that a rejected install left nothing behind: no model and no
/// temporary directories next to it.
fn assert_nothing_installed(sandbox: &Sandbox) {
    assert!(!sandbox.model_dir().exists());
    let left = models_entries(sandbox);
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[cfg(feature = "ner")]
#[test]
fn a_signed_package_is_installed_and_reported_by_status() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));

    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Installed NER model 1"),
        "{}",
        stdout(&output)
    );
    for name in [
        "manifest.json",
        "model.onnx",
        "tokenizer.json",
        "LICENSE.txt",
    ] {
        assert!(sandbox.model_dir().join(name).is_file(), "{name}");
    }
    assert_eq!(
        fs::read(sandbox.model_dir().join("model.onnx")).expect("model"),
        b"invented onnx bytes"
    );

    let output = sandbox.nemo(&["model", "status", "ner"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "NER model: 1\n");
}

#[cfg(feature = "ner")]
#[test]
fn installing_a_newer_package_replaces_the_model() {
    let sandbox = Sandbox::new();
    let first = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&first)), 0);
    let second = sandbox.write_package("nemo-ner-2.tar.xz", &package(2), &comment(2));
    let output = sandbox.install_from(&second);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&sandbox.nemo(&["model", "status", "ner"])),
        "NER model: 2\n"
    );
    assert_eq!(models_entries(&sandbox), ["ner"]);
}

#[cfg(feature = "ner")]
#[test]
fn a_bad_signature_is_rejected() {
    let sandbox = Sandbox::new();
    let archive = package(1);
    // Signed by the right key, but over other bytes.
    let signature = sign(&sandbox.keys, b"other bytes", &comment(1));
    let file = sandbox.write_signed("nemo-ner-1.tar.xz", &archive, &signature);

    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("the model signature does not match; nothing was installed"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn a_signature_from_another_key_is_rejected() {
    let sandbox = Sandbox::new();
    let archive = package(1);
    let stranger = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
    let file = sandbox.write_signed(
        "nemo-ner-1.tar.xz",
        &archive,
        &sign(&stranger, &archive, &comment(1)),
    );
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("does not match"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn a_signature_with_another_trusted_comment_is_rejected() {
    let sandbox = Sandbox::new();
    // A validly signed package 1 renamed to pass for package 2.
    let file = sandbox.write_package("nemo-ner-2.tar.xz", &package(1), &comment(1));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output)
            .contains("the signature belongs to another model package; nothing was installed"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);

    // The CLI's own comment format is not accepted for a model either.
    let file = sandbox.write_package(
        "nemo-ner-1.tar.xz",
        &package(1),
        "nemo-cli model-ner-v1 nemo-ner-1.tar.xz",
    );
    assert_eq!(code(&sandbox.install_from(&file)), 1);
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn a_sha256_mismatch_is_rejected() {
    let sandbox = Sandbox::new();
    // Same size as the manifest says, different bytes.
    let archive = tar_xz(&package_files("1", Some(b"invented onnx bytez")));
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &archive, &comment(1));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output)
            .contains("model file model.onnx does not match its SHA-256; nothing was installed"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn a_failed_install_keeps_the_installed_model() {
    let sandbox = Sandbox::new();
    let good = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&good)), 0);
    let bad = tar_xz(&package_files("2", Some(b"invented onnx bytez")));
    let bad = sandbox.write_package("nemo-ner-2.tar.xz", &bad, &comment(2));
    assert_eq!(code(&sandbox.install_from(&bad)), 1);
    assert_eq!(
        stdout(&sandbox.nemo(&["model", "status", "ner"])),
        "NER model: 1\n"
    );
}

#[cfg(feature = "ner")]
#[test]
fn an_oversized_archive_is_rejected_before_it_is_read() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", b"", &comment(1));
    // A sparse file: one byte over the limit without writing 512 MiB.
    fs::File::options()
        .write(true)
        .open(&file)
        .expect("package")
        .set_len(MAX_ARCHIVE_BYTES + 1)
        .expect("grow");
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("the package is larger than expected"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn a_package_needs_its_signature_and_its_published_name() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    fs::remove_file(sandbox.root.join("downloads/nemo-ner-1.tar.xz.minisig")).expect("remove");
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("nemo-ner-1.tar.xz.minisig must be next to the package"),
        "{}",
        stderr(&output)
    );

    // A mistyped path names the package, not its signature.
    let missing = sandbox.root.join("downloads/nemo-ner-9.tar.xz");
    let output = sandbox.install_from(&missing);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("cannot open") && stderr(&output).contains("nemo-ner-9.tar.xz"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("minisig"), "{}", stderr(&output));

    let renamed = sandbox.write_package("model (1).tar.xz", &package(1), &comment(1));
    let output = sandbox.install_from(&renamed);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("nemo-ner-<N>.tar.xz"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn leftovers_of_an_interrupted_install_are_cleared() {
    let sandbox = Sandbox::new();
    let models = sandbox.model_dir().parent().expect("models").to_path_buf();
    // PID 1 is never the nemo process under test.
    fs::create_dir_all(models.join(".ner-install-1")).expect("staging");
    fs::write(models.join(".ner-install-1/model.onnx"), b"partial").expect("partial");
    fs::write(models.join(".ner-package.tar-1"), b"partial").expect("tar");
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&file)), 0);
    assert_eq!(models_entries(&sandbox), ["ner"]);

    fs::write(models.join(".ner-download-1"), b"partial").expect("download");
    assert_eq!(code(&sandbox.nemo(&["model", "remove"])), 0);
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ner")]
#[test]
fn status_without_a_model_says_not_installed() {
    let sandbox = Sandbox::new();
    let output = sandbox.nemo(&["model", "status", "ner"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "NER model: not installed\nInstall it with `nemo model install ner`.\n"
    );
}

#[cfg(feature = "ner")]
#[test]
fn status_reports_a_damaged_model() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&file)), 0);
    fs::remove_file(sandbox.model_dir().join("tokenizer.json")).expect("remove");
    let output = sandbox.nemo(&["model", "status"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("damaged or incompatible"),
        "{}",
        stderr(&output)
    );
}

#[cfg(feature = "ner")]
#[test]
fn remove_deletes_the_installed_model() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&file)), 0);

    let output = sandbox.nemo(&["model", "remove", "ner"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "Removed the NER model.\n");
    assert_nothing_installed(&sandbox);
    assert_eq!(
        stdout(&sandbox.nemo(&["model", "status", "ner"])),
        "NER model: not installed\nInstall it with `nemo model install ner`.\n"
    );

    let output = sandbox.nemo(&["model", "remove", "ner"]);
    assert_eq!(code(&output), 0);
    assert_eq!(stdout(&output), "No NER model is installed.\n");
}

#[cfg(feature = "ner")]
#[test]
fn help_lists_the_model_commands() {
    let sandbox = Sandbox::new();
    let output = sandbox.nemo(&["model", "--help"]);
    assert_eq!(code(&output), 0);
    let help = stdout(&output);
    for command in ["install", "status", "remove"] {
        assert!(help.contains(command), "{help}");
    }
    let help = stdout(&sandbox.nemo(&["model", "install", "--help"]));
    assert!(help.contains("--from <FILE>"), "{help}");
    let help = stdout(&sandbox.nemo(&["model", "status", "--help"]));
    assert!(help.contains("--check"), "{help}");
}

fn ocr_comment(version: u64) -> String {
    format!("nemo-ocr-model model-ocr-v{version} nemo-ocr-{version}.tar.xz")
}

/// Files of an OCR package with invented content. `det_override` replaces
/// the detector bytes after the manifest is written; `mutate` edits the
/// manifest before it is written.
fn ocr_package_files(
    version: &str,
    det_override: Option<&[u8]>,
    mutate: impl FnOnce(&mut serde_json::Value),
) -> Vec<(&'static str, Vec<u8>)> {
    let det = b"invented detector bytes".to_vec();
    let rec = b"invented recognizer bytes".to_vec();
    let dict = "a\nb\n\u{f1}\n".as_bytes().to_vec();
    let license = b"Invented license text".to_vec();
    let mut files = serde_json::Map::new();
    for (name, content) in [
        ("det.onnx", &det),
        ("rec.onnx", &rec),
        ("dict.txt", &dict),
        ("LICENSE.txt", &license),
    ] {
        files.insert(
            name.to_owned(),
            serde_json::json!({ "sha256": sha256(content), "size": content.len() }),
        );
    }
    let mut manifest = serde_json::json!({
        "format": 1,
        "model": "ocr",
        "version": version,
        "source": "Invented test model",
        "license": "Invented-1.0",
        "files": files,
    });
    mutate(&mut manifest);
    vec![
        ("manifest.json", manifest.to_string().into_bytes()),
        ("det.onnx", det_override.map_or(det, <[u8]>::to_vec)),
        ("rec.onnx", rec),
        ("dict.txt", dict),
        ("LICENSE.txt", license),
    ]
}

fn ocr_package(version: u64) -> Vec<u8> {
    tar_xz_in(
        "nemo-ocr",
        &ocr_package_files(&version.to_string(), None, |_| {}),
    )
}

#[cfg(feature = "ocr")]
#[test]
fn an_ocr_package_is_installed_in_its_own_folder_and_reported_by_status() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ocr-1.tar.xz", &ocr_package(1), &ocr_comment(1));

    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Installed OCR model 1"),
        "{}",
        stdout(&output)
    );
    for name in [
        "manifest.json",
        "det.onnx",
        "rec.onnx",
        "dict.txt",
        "LICENSE.txt",
    ] {
        assert!(sandbox.ocr_dir().join(name).is_file(), "{name}");
    }
    assert_eq!(models_entries(&sandbox), ["ocr"]);

    let output = sandbox.nemo(&["model", "status", "ocr"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "OCR model: 1\n");
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn status_without_an_argument_lists_every_model() {
    let sandbox = Sandbox::new();
    let output = sandbox.nemo(&["model", "status"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "NER model: not installed\nOCR model: not installed\n\
         Install the missing models with `nemo model install`.\n"
    );

    let file = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    assert_eq!(code(&sandbox.install_from(&file)), 0);
    let output = sandbox.nemo(&["model", "status"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "NER model: 1\nOCR model: not installed\n\
         Install the missing models with `nemo model install`.\n"
    );

    let file = sandbox.write_package("nemo-ocr-2.tar.xz", &ocr_package(2), &ocr_comment(2));
    assert_eq!(code(&sandbox.install_from(&file)), 0);
    assert_eq!(
        stdout(&sandbox.nemo(&["model", "status"])),
        "NER model: 1\nOCR model: 2\n"
    );
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn remove_without_an_argument_removes_every_model() {
    let sandbox = Sandbox::new();
    let ner = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    let ocr = sandbox.write_package("nemo-ocr-1.tar.xz", &ocr_package(1), &ocr_comment(1));
    assert_eq!(code(&sandbox.install_from(&ner)), 0);
    assert_eq!(code(&sandbox.install_from(&ocr)), 0);
    assert_eq!(models_entries(&sandbox), ["ner", "ocr"]);

    let output = sandbox.nemo(&["model", "remove"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Removed the NER model.\nRemoved the OCR model.\n"
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn remove_ocr_keeps_the_ner_model() {
    let sandbox = Sandbox::new();
    let ner = sandbox.write_package("nemo-ner-1.tar.xz", &package(1), &comment(1));
    let ocr = sandbox.write_package("nemo-ocr-1.tar.xz", &ocr_package(1), &ocr_comment(1));
    assert_eq!(code(&sandbox.install_from(&ner)), 0);
    assert_eq!(code(&sandbox.install_from(&ocr)), 0);

    let output = sandbox.nemo(&["model", "remove", "ocr"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "Removed the OCR model.\n");
    assert_eq!(models_entries(&sandbox), ["ner"]);
    assert_eq!(
        stdout(&sandbox.nemo(&["model", "status", "ner"])),
        "NER model: 1\n"
    );
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn a_positional_model_that_differs_from_the_package_is_refused() {
    let sandbox = Sandbox::new();
    let file = sandbox.write_package("nemo-ocr-1.tar.xz", &ocr_package(1), &ocr_comment(1));
    let path = file.to_str().expect("utf-8");
    let output = sandbox.nemo(&["model", "install", "ner", "--from", path]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("is an OCR package, not a NER one"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);

    // The same kind is accepted.
    let output = sandbox.nemo(&["model", "install", "ocr", "--from", path]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
}

#[cfg(feature = "ocr")]
#[test]
fn an_ocr_sha256_mismatch_is_rejected() {
    let sandbox = Sandbox::new();
    // Same size as the manifest says, different bytes.
    let archive = tar_xz_in(
        "nemo-ocr",
        &ocr_package_files("1", Some(b"invented detector bytez"), |_| {}),
    );
    let file = sandbox.write_package("nemo-ocr-1.tar.xz", &archive, &ocr_comment(1));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output)
            .contains("model file det.onnx does not match its SHA-256; nothing was installed"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ocr")]
#[test]
fn an_ocr_package_must_list_its_files_and_say_it_is_ocr() {
    let sandbox = Sandbox::new();
    type Edit = fn(&mut serde_json::Value);
    let cases: [(&str, Edit, &str); 4] = [
        (
            "no model field",
            |m| {
                m.as_object_mut().expect("object").remove("model");
            },
            "its manifest says it is a NER model",
        ),
        (
            "other model",
            |m| m["model"] = serde_json::json!("ner"),
            "its manifest says it is a NER model",
        ),
        (
            "unlisted dictionary",
            |m| {
                m["files"]
                    .as_object_mut()
                    .expect("files")
                    .remove("dict.txt");
            },
            "does not list",
        ),
        (
            "other format",
            |m| m["format"] = serde_json::json!(2),
            "needs a newer nemo",
        ),
    ];
    for (what, mutate, expected) in cases {
        let archive = tar_xz_in("nemo-ocr", &ocr_package_files("1", None, mutate));
        let file = sandbox.write_package("nemo-ocr-1.tar.xz", &archive, &ocr_comment(1));
        let output = sandbox.install_from(&file);
        assert_eq!(code(&output), 1, "{what}");
        assert!(
            stderr(&output).contains(expected),
            "{what}: {}",
            stderr(&output)
        );
        assert_nothing_installed(&sandbox);
    }
}

#[cfg(feature = "ocr")]
#[test]
fn an_ocr_package_with_a_wrong_size_is_rejected() {
    let sandbox = Sandbox::new();
    let archive = tar_xz_in(
        "nemo-ocr",
        &ocr_package_files("1", None, |m| m["files"]["rec.onnx"]["size"] = 1.into()),
    );
    let file = sandbox.write_package("nemo-ocr-1.tar.xz", &archive, &ocr_comment(1));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("rec.onnx"), "{}", stderr(&output));
    assert_nothing_installed(&sandbox);
}

#[cfg(feature = "ocr")]
#[test]
fn an_ocr_signature_needs_the_ocr_trusted_comment() {
    let sandbox = Sandbox::new();
    // A NER comment on an OCR package, and the OCR comment of another version.
    for wrong in [comment(1), ocr_comment(2)] {
        let file = sandbox.write_package("nemo-ocr-1.tar.xz", &ocr_package(1), &wrong);
        let output = sandbox.install_from(&file);
        assert_eq!(code(&output), 1);
        assert!(
            stderr(&output).contains("belongs to another model package"),
            "{}",
            stderr(&output)
        );
        assert_nothing_installed(&sandbox);
    }
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn an_ner_package_whose_manifest_says_ocr_is_refused() {
    let sandbox = Sandbox::new();
    // A NER-shaped package that claims to be OCR, and an OCR one filed as NER.
    let mut files = package_files("1", None);
    let manifest: serde_json::Value = serde_json::from_slice(&files[0].1).expect("manifest");
    let mut manifest = manifest;
    manifest["model"] = serde_json::json!("ocr");
    files[0].1 = manifest.to_string().into_bytes();
    let file = sandbox.write_package("nemo-ner-1.tar.xz", &tar_xz(&files), &comment(1));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("its manifest says it is an OCR model"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);

    let file = sandbox.write_package("nemo-ner-2.tar.xz", &ocr_package(2), &comment(2));
    let output = sandbox.install_from(&file);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("its manifest says it is an OCR model"),
        "{}",
        stderr(&output)
    );
    assert_nothing_installed(&sandbox);
}

#[cfg(all(feature = "ner", feature = "ocr"))]
#[test]
fn help_names_both_models() {
    let sandbox = Sandbox::new();
    for command in ["install", "status", "remove"] {
        let help = stdout(&sandbox.nemo(&["model", command, "--help"]));
        assert!(
            help.contains("- ner:") && help.contains("- ocr:"),
            "{command}: {help}"
        );
    }
}
