//! Tests with the real NER model. They are ignored by default because the
//! model is not in the repository: run them with
//! `NEMO_NER_MODEL_DIR=<installed model dir> cargo test -p nemo-core --features ner -- --ignored`.
//! All text is invented.
#![cfg(feature = "ner")]

use std::path::PathBuf;

use nemo_core::detect::ner::{NerKind, NerModel, Recognizer, available};
use nemo_core::{CancellationToken, NoProgress};

/// Model directory given to the test, if any.
fn model_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("NEMO_NER_MODEL_DIR").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: NEMO_NER_MODEL_DIR is not set");
    }
    dir
}

#[test]
#[ignore = "needs the real model: set NEMO_NER_MODEL_DIR"]
fn finds_a_person_in_spanish() {
    if !available() {
        eprintln!("skipped: NER is not available on this platform");
        return;
    }
    let Some(dir) = model_dir() else { return };
    let mut model = NerModel::load(&dir).unwrap();
    let text =
        "Ayer por la tarde, la abogada Marta Vilaró Esteve presentó el recurso en el juzgado.";
    let cancel = CancellationToken::new();
    let spans = model.recognize(text, &cancel, &NoProgress).unwrap();
    let persons: Vec<&str> = spans
        .iter()
        .filter(|span| span.kind == NerKind::Person)
        .map(|span| &text[span.start..span.end])
        .collect();
    assert_eq!(persons, ["Marta Vilaró Esteve"]);
    assert!(
        model
            .recognize("", &cancel, &NoProgress)
            .unwrap()
            .is_empty()
    );
}
