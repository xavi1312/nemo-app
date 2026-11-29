//! Encrypted map file tests. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{Category, MapError, SecretString, TokenMap, load_map, save_map};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_file(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nemo-map-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("dir");
    dir.join(name)
}

fn secret(text: &str) -> SecretString {
    SecretString::from(text.to_owned())
}

fn sample_map() -> TokenMap {
    let mut map = TokenMap::new();
    map.token_for("PERSON", Category::Person, "Laura Ferzogui");
    map.token_for("DNI", Category::Identity, "12345678Z");
    map
}

#[test]
fn a_saved_map_loads_back_with_its_entries_and_numbering() {
    let path = temp_file("secret.map");
    save_map(
        &path,
        &sample_map(),
        &secret("correct horse"),
        "2026-11-29 10:00 UTC",
        "2026-11-29 10:00 UTC",
    )
    .expect("saves");
    let loaded = load_map(&path, &secret("correct horse")).expect("loads");
    let mut map = loaded.map;
    assert_eq!(loaded.created, "2026-11-29 10:00 UTC");
    assert_eq!(
        map.get("[PERSON_01]").map(|e| e.value.as_str()),
        Some("Laura Ferzogui")
    );
    assert_eq!(
        map.get("[DNI_01]").map(|e| e.category),
        Some(Category::Identity)
    );
    // The same value keeps its token and new values continue the numbering.
    assert_eq!(
        map.token_for("PERSON", Category::Person, "LAURA FERZOGUI"),
        "[PERSON_01]"
    );
    assert_eq!(
        map.token_for("PERSON", Category::Person, "Juan Quirtelo"),
        "[PERSON_02]"
    );
    let _ = fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn the_file_never_contains_values_in_clear_text() {
    let path = temp_file("secret.map");
    save_map(&path, &sample_map(), &secret("correct horse"), "c", "u").expect("saves");
    let bytes = fs::read(&path).expect("read");
    for value in ["Laura", "Ferzogui", "12345678Z", "PERSON", "person"] {
        assert!(
            !bytes.windows(value.len()).any(|w| w == value.as_bytes()),
            "map file leaks {value:?}"
        );
    }
    let _ = fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_wrong_password_is_rejected() {
    let path = temp_file("secret.map");
    save_map(&path, &sample_map(), &secret("correct horse"), "c", "u").expect("saves");
    let err = load_map(&path, &secret("wrong")).expect_err("rejected");
    assert!(matches!(err, MapError::WrongPassword), "{err:?}");
    let _ = fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_file_that_is_not_a_map_is_corrupt() {
    let path = temp_file("not-a-map");
    fs::write(&path, b"just some text").expect("write");
    let err = load_map(&path, &secret("x")).expect_err("corrupt");
    assert!(matches!(err, MapError::Corrupt), "{err:?}");
    let _ = fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_missing_map_is_reported() {
    let err = load_map(&temp_file("missing.map"), &secret("x")).expect_err("missing");
    assert!(matches!(err, MapError::NotFound), "{err:?}");
}
