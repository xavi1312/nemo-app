//! Tests with the real OCR model. They are ignored by default because the
//! model is not in the repository: run them with
//! `NEMO_OCR_MODEL_DIR=<installed model dir> cargo test --release -p nemo-core --features ocr --test ocr_model -- --ignored`.
//! The fixture is an invented clinical report, scanned-looking (noise and
//! blur), as JPEG; all its data is invented.
#![cfg(feature = "ocr")]

use std::path::PathBuf;

use nemo_core::ocr::{GrayPage, OcrModel};

const EXPECTED: &str = "\
INFORME CLÍNICO DE ALTA
Paciente: Núria Puigdomènech Ferrer
DNI: 12345678Z Fecha de nacimiento: 14/03/1971
Domicilio: Calle de la Peña, 14, 3.º 2.ª, 08080 Vallnova
Teléfono: 600 123 456 Correo: nuria.ferrer@example.com
IBAN: ES91 2100 0418 4502 0005 1332
Médico responsable: Dr. Joaquín Muñoz Gómez, col·legiat núm. 08/12345
Diagnóstico: neumonía adquirida en la comunidad, evolución favorable.
¿Acudirá la paciente a la revisión del 3 de febrero? Sí, confirmada.
L'informe de l'Hospital Comarcal de Vallnova indica que la pacient
està estable i ha d'anar a revisió d'aquí a quinze dies.
Importe del copago: 1.250,00 € (pendiente de abono).
Firmado por: Dña. Concepción Ibáñez Güell, enfermera de planta.";

/// Model directory given to the test, if any.
fn model_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("NEMO_OCR_MODEL_DIR").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: NEMO_OCR_MODEL_DIR is not set");
    }
    dir
}

fn fixture() -> Result<GrayPage, Box<dyn std::error::Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/report.jpg");
    let gray = image::open(path)?.to_luma8();
    Ok(GrayPage::new(gray.width(), gray.height(), gray.into_raw())?)
}

/// Whitespace runs collapse to one space, as the report does not keep the
/// width of gaps.
fn collapse(text: &str) -> String {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn reads_a_scanned_report_exactly() {
    let Some(dir) = model_dir() else { return };
    let mut model = OcrModel::load(&dir).unwrap();
    assert!(!model.version().is_empty());
    let text = model.recognize(&fixture().unwrap()).unwrap();
    assert_eq!(collapse(&text), EXPECTED);
}

#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn a_blank_page_has_no_text_and_the_model_is_reusable() {
    let Some(dir) = model_dir() else { return };
    let mut model = OcrModel::load(&dir).unwrap();
    let blank = GrayPage::new(600, 400, vec![255; 600 * 400]).unwrap();
    assert_eq!(model.recognize(&blank).unwrap(), "");
    // Pages of other sizes run on the same plans.
    let text = model.recognize(&fixture().unwrap()).unwrap();
    assert_eq!(collapse(&text), EXPECTED);
}
