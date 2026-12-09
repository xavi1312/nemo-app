//! Extraction of images and scanned PDF pages with OCR. The tests that need
//! the real model are ignored by default: run them with
//! `NEMO_OCR_MODEL_DIR=<installed model dir> cargo test --release -p nemo-core --features ocr --test ocr_extract -- --ignored`.
//! The scanned page is the invented report in `fixtures/ocr/report.jpg`.
#![cfg(feature = "ocr")]
// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use nemo_core::ocr::Ocr;
use nemo_core::{
    CancellationToken, ExtractError, Extracted, Format, IMAGE_WITHOUT_OCR, NoProgress,
    extract_bytes, extract_bytes_ocr, extract_file_ocr,
};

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

fn report_jpeg() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/report.jpg");
    std::fs::read(path).expect("fixture")
}

/// One page of a test PDF.
enum Page<'a> {
    /// Lines of text in Helvetica.
    Text(&'a [&'a str]),
    /// A full-page 300 dpi grayscale JPEG, like a scanner makes.
    Scan(&'a [u8], u32, u32),
}

/// Builds a PDF with the given pages. Every value is invented.
fn pdf(pages: &[Page<'_>]) -> Vec<u8> {
    let count = pages.len();
    // Objects: 1 catalog, 2 pages, 3 font, then per page a page, its content
    // and (scans only) its image.
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    ];
    let mut kids = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let page_id = objects.len() + 1;
        kids.push(format!("{page_id} 0 R"));
        let (content, width, height, image_id) = match page {
            Page::Text(lines) => {
                let mut stream = String::from("BT /F1 12 Tf 72 720 Td 14 TL ");
                for line in *lines {
                    stream.push_str(&format!("({line}) Tj T* "));
                }
                stream.push_str("ET");
                (stream, 612.0, 792.0, None)
            }
            Page::Scan(_, w, h) => (
                format!(
                    "q {} 0 0 {} 0 0 cm /Im{i} Do Q",
                    f64::from(*w) * 72.0 / 300.0,
                    f64::from(*h) * 72.0 / 300.0
                ),
                f64::from(*w) * 72.0 / 300.0,
                f64::from(*h) * 72.0 / 300.0,
                Some(page_id + 2),
            ),
        };
        let xobject = image_id.map_or(String::new(), |id| {
            format!("/XObject << /Im{i} {id} 0 R >>")
        });
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] \
                 /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> {xobject} >> >>",
                page_id + 1
            )
            .into_bytes(),
        );
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
            .into_bytes(),
        );
        if let Page::Scan(jpeg, w, h) = page {
            let mut image = format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
                 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode \
                 /Length {} >>\nstream\n",
                jpeg.len()
            )
            .into_bytes();
            image.extend_from_slice(jpeg);
            image.extend_from_slice(b"\nendstream");
            objects.push(image);
        }
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {count} >>",
        kids.join(" ")
    )
    .into_bytes();

    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn scan_page(jpeg: &[u8]) -> Page<'_> {
    Page::Scan(jpeg, 2480, 3508)
}

fn extract_with(
    format: Format,
    bytes: &[u8],
    ocr: Option<&mut Ocr>,
) -> Result<Extracted, ExtractError> {
    extract_bytes_ocr(format, bytes, ocr, &CancellationToken::new(), &NoProgress)
}

#[test]
fn image_extensions_are_images_case_insensitively() {
    for name in [
        "a.png", "a.jpg", "a.jpeg", "a.tif", "a.tiff", "A.PNG", "b.TiFf",
    ] {
        assert_eq!(
            Format::from_path(Path::new(name)),
            Some(Format::Image),
            "{name}"
        );
    }
    assert_eq!(Format::from_path(Path::new("a.gif")), None);
}

#[test]
fn an_image_without_a_model_is_not_available() {
    let jpeg = report_jpeg();
    let err = extract_bytes(Format::Image, &jpeg, &CancellationToken::new(), &NoProgress)
        .expect_err("no model");
    assert!(matches!(err, ExtractError::OcrNotAvailable));
    assert_eq!(err.to_string(), IMAGE_WITHOUT_OCR);
    let err = extract_with(Format::Image, &jpeg, None).expect_err("no model");
    assert!(matches!(err, ExtractError::OcrNotAvailable));
}

#[test]
fn a_model_that_cannot_load_stops_a_scanned_pdf_and_an_image() {
    let jpeg = report_jpeg();
    let missing = std::env::temp_dir().join(format!("nemo-no-ocr-model-{}", std::process::id()));
    let scanned = pdf(&[scan_page(&jpeg)]);
    for (format, bytes) in [(Format::Pdf, &scanned), (Format::Image, &jpeg)] {
        let mut ocr = Ocr::lazy(&missing);
        let err = extract_with(format, bytes, Some(&mut ocr)).expect_err("no model");
        assert!(matches!(err, ExtractError::OcrModel { .. }), "{err:?}");
    }
}

#[test]
fn the_model_is_not_loaded_when_no_page_needs_ocr() {
    let missing = std::env::temp_dir().join(format!("nemo-no-ocr-model-{}", std::process::id()));
    let mut ocr = Ocr::lazy(&missing);
    let bytes = pdf(&[Page::Text(&["Hola"]), Page::Text(&["Adios"])]);
    let out = extract_with(Format::Pdf, &bytes, Some(&mut ocr)).expect("extracts");
    assert!(out.text.contains("Hola") && out.text.contains("Adios"));
    assert_eq!(out.ocr_pages, 0);
    assert!(!out.needs_ocr);
}

#[test]
fn without_a_model_a_scanned_pdf_still_needs_ocr() {
    let jpeg = report_jpeg();
    let bytes = pdf(&[scan_page(&jpeg), scan_page(&jpeg)]);
    let out = extract_with(Format::Pdf, &bytes, None).expect("extracts");
    assert!(out.needs_ocr);
    assert_eq!(out.ocr_pages, 0);
    assert_eq!(out.text.trim(), "");
}

#[test]
fn without_a_model_a_mixed_pdf_keeps_its_text_and_is_not_needs_ocr() {
    let jpeg = report_jpeg();
    let bytes = pdf(&[Page::Text(&["Primera pagina"]), scan_page(&jpeg)]);
    let out = extract_with(Format::Pdf, &bytes, None).expect("extracts");
    assert!(!out.needs_ocr);
    assert!(out.text.contains("Primera pagina"));
    assert_eq!(out.ocr_pages, 0);
}

// --- with the real model ------------------------------------------------------

fn model_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("NEMO_OCR_MODEL_DIR").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: NEMO_OCR_MODEL_DIR is not set");
    }
    dir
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
fn a_scanned_pdf_is_read_exactly() {
    let Some(dir) = model_dir() else { return };
    let jpeg = report_jpeg();
    let mut ocr = Ocr::lazy(dir);
    let out = extract_with(Format::Pdf, &pdf(&[scan_page(&jpeg)]), Some(&mut ocr)).expect("reads");
    assert!(!out.needs_ocr);
    assert_eq!(out.ocr_pages, 1);
    assert_eq!(out.skipped_parts, 0);
    assert_eq!(collapse(&out.text), EXPECTED);
}

#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn a_mixed_pdf_gives_its_text_page_and_its_scanned_page_in_order() {
    let Some(dir) = model_dir() else { return };
    let jpeg = report_jpeg();
    let bytes = pdf(&[
        Page::Text(&["Anexo primero, pagina de texto"]),
        scan_page(&jpeg),
    ]);
    let mut ocr = Ocr::lazy(dir);
    let out = extract_with(Format::Pdf, &bytes, Some(&mut ocr)).expect("reads");
    assert_eq!(out.ocr_pages, 1);
    let text = collapse(&out.text);
    let (first, rest) = text
        .split_once("\n\n")
        .expect("two pages separated by a blank line");
    assert_eq!(first, "Anexo primero, pagina de texto");
    assert_eq!(rest, EXPECTED);
}

#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn a_jpeg_is_read_exactly() {
    let Some(dir) = model_dir() else { return };
    let mut ocr = Ocr::lazy(dir);
    let out = extract_with(Format::Image, &report_jpeg(), Some(&mut ocr)).expect("reads");
    assert_eq!(out.ocr_pages, 1);
    assert_eq!(collapse(&out.text), EXPECTED);
}

#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn every_page_of_a_multi_page_tiff_is_read_from_a_file() {
    use tiff::encoder::{TiffEncoder, colortype};

    let Some(dir) = model_dir() else { return };
    let gray = image::load_from_memory(&report_jpeg())
        .expect("decodes")
        .to_luma8();
    let mut bytes = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut bytes).expect("encoder");
    for _ in 0..2 {
        encoder
            .write_image::<colortype::Gray8>(gray.width(), gray.height(), gray.as_raw())
            .expect("page");
    }
    let path = std::env::temp_dir().join(format!("nemo-ocr-two-pages-{}.tiff", std::process::id()));
    std::fs::write(&path, bytes.into_inner()).expect("writes");

    let mut ocr = Ocr::lazy(dir);
    let result = extract_file_ocr(
        &path,
        Some(&mut ocr),
        &CancellationToken::new(),
        &NoProgress,
    );
    let _ = std::fs::remove_file(&path);
    let out = result.expect("reads");
    assert_eq!(out.ocr_pages, 2);
    assert_eq!(collapse(&out.text), format!("{EXPECTED}\n\n{EXPECTED}"));
}
