//! XLSX extraction tests. Workbooks are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::io::Write;

use nemo_core::{CancellationToken, ExtractError, Format, NoProgress, extract_bytes};
use zip::write::SimpleFileOptions;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

enum Cell<'a> {
    Text(&'a str),
    Number(&'a str),
    /// An Excel serial date shown with the built-in date format.
    Date(&'a str),
    Empty,
    /// A text cell at an explicit reference, whatever its position in the row.
    At(&'a str, &'a str),
}

/// Builds a minimal .xlsx with one worksheet per `(name, rows)`.
fn xlsx(sheets: &[(&str, Vec<Vec<Cell<'_>>>)]) -> Vec<u8> {
    let mut files: Vec<(String, String)> = Vec::new();
    let mut overrides = String::new();
    let mut workbook_sheets = String::new();
    let mut workbook_rels = String::new();
    for (i, (name, rows)) in sheets.iter().enumerate() {
        let n = i + 1;
        overrides.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        workbook_sheets.push_str(&format!(
            r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#
        ));
        workbook_rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="{REL}/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
        let mut data = String::new();
        for (r, row) in rows.iter().enumerate() {
            data.push_str(&format!(r#"<row r="{}">"#, r + 1));
            for (c, cell) in row.iter().enumerate() {
                let reference = format!("{}{}", char::from(b'A' + c as u8), r + 1);
                data.push_str(&match cell {
                    Cell::Text(t) => {
                        format!(r#"<c r="{reference}" t="inlineStr"><is><t>{t}</t></is></c>"#)
                    }
                    Cell::Number(v) => format!(r#"<c r="{reference}"><v>{v}</v></c>"#),
                    Cell::Date(v) => format!(r#"<c r="{reference}" s="1"><v>{v}</v></c>"#),
                    Cell::Empty => String::new(),
                    Cell::At(reference, t) => {
                        format!(r#"<c r="{reference}" t="inlineStr"><is><t>{t}</t></is></c>"#)
                    }
                });
            }
            data.push_str("</row>");
        }
        files.push((
            format!("xl/worksheets/sheet{n}.xml"),
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData>{data}</sheetData></worksheet>"#),
        ));
    }
    let styles_id = sheets.len() + 1;
    workbook_rels.push_str(&format!(
        r#"<Relationship Id="rId{styles_id}" Type="{REL}/styles" Target="styles.xml"/>"#
    ));
    files.push((
        "[Content_Types].xml".into(),
        format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>{overrides}</Types>"#
        ),
    ));
    files.push((
        "_rels/.rels".into(),
        format!(
            r#"<Relationships xmlns="{PKG_REL}"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        ),
    ));
    files.push((
        "xl/workbook.xml".into(),
        format!(
            r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets>{workbook_sheets}</sheets></workbook>"#
        ),
    ));
    files.push((
        "xl/_rels/workbook.xml.rels".into(),
        format!(r#"<Relationships xmlns="{PKG_REL}">{workbook_rels}</Relationships>"#),
    ));
    files.push((
        "xl/styles.xml".into(),
        format!(
            r#"<styleSheet xmlns="{MAIN}"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#
        ),
    ));

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, content) in &files {
        zip.start_file(path.as_str(), SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    extract_bytes(Format::Xlsx, bytes, &CancellationToken::new(), &NoProgress).map(|e| e.text)
}

#[test]
fn each_sheet_becomes_a_section_with_a_table() {
    let bytes = xlsx(&[
        (
            "Clientes",
            vec![
                vec![Cell::Text("Nombre"), Cell::Text("DNI")],
                vec![Cell::Text("Ana Zorbaldo"), Cell::Text("12345678Z")],
            ],
        ),
        (
            "Pagos",
            vec![vec![Cell::Text("Importe")], vec![Cell::Number("12.5")]],
        ),
    ]);
    assert_eq!(
        extract(&bytes).expect("extracts"),
        "## Clientes\n\n| Nombre | DNI |\n|---|---|\n| Ana Zorbaldo | 12345678Z |\n\n\
         ## Pagos\n\n| Importe |\n|---|\n| 12.5 |\n"
    );
}

#[test]
fn numbers_keep_their_digits_and_empty_cells_stay_empty() {
    let bytes = xlsx(&[(
        "Hoja1",
        vec![
            vec![Cell::Text("Tel"), Cell::Text("Nota"), Cell::Text("Fin")],
            vec![Cell::Number("612345678"), Cell::Empty, Cell::Text("x")],
        ],
    )]);
    assert_eq!(
        extract(&bytes).expect("extracts"),
        "## Hoja1\n\n| Tel | Nota | Fin |\n|---|---|---|\n| 612345678 |  | x |\n"
    );
}

#[test]
fn dates_are_written_as_day_month_year() {
    // Serial 28856 is 1 January 1979.
    let bytes = xlsx(&[(
        "Datos",
        vec![
            vec![Cell::Text("Fecha de nacimiento")],
            vec![Cell::Date("28856")],
        ],
    )]);
    assert_eq!(
        extract(&bytes).expect("extracts"),
        "## Datos\n\n| Fecha de nacimiento |\n|---|\n| 01/01/1979 |\n"
    );
}

#[test]
fn empty_sheets_are_skipped() {
    let bytes = xlsx(&[("Vacía", vec![]), ("Datos", vec![vec![Cell::Text("a")]])]);
    assert_eq!(
        extract(&bytes).expect("extracts"),
        "## Datos\n\n| a |\n|---|\n"
    );
}

#[test]
fn not_a_workbook_is_corrupt() {
    let err = extract(b"not a workbook").expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "xlsx" }));
}

#[test]
fn password_protected_workbook_is_reported() {
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.extend_from_slice(&[0; 504]);
    let err = extract(&ole).expect_err("encrypted");
    assert!(matches!(err, ExtractError::Encrypted));
}

#[test]
fn an_unreadable_sheet_is_skipped_and_counted() {
    let mut bytes = xlsx(&[
        ("Buena", vec![vec![Cell::Text("ok")]]),
        ("Rota", vec![vec![Cell::Text("x")]]),
    ]);
    // Break the second worksheet's XML while keeping the zip valid.
    bytes = {
        let mut source = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..source.len() {
            let mut entry = source.by_index(i).expect("entry");
            let name = entry.name().expect("entry name").into_owned();
            let mut content = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut content).expect("read");
            if name == "xl/worksheets/sheet2.xml" {
                content = b"<worksheet><sheetData><row".to_vec();
            }
            zip.start_file(name, SimpleFileOptions::default())
                .expect("start");
            zip.write_all(&content).expect("write");
        }
        zip.finish().expect("finish").into_inner()
    };
    let out = extract_bytes(Format::Xlsx, &bytes, &CancellationToken::new(), &NoProgress)
        .expect("the good sheet survives");
    assert_eq!(out.text, "## Buena\n\n| ok |\n|---|\n");
    assert_eq!(out.skipped_parts, 1);
}

fn sparse(far: &str) -> Vec<u8> {
    xlsx(&[(
        "Hoja1",
        vec![vec![Cell::At("A1", "a")], vec![Cell::At(far, "z")]],
    )])
}

#[test]
fn a_sheet_whose_used_range_is_too_large_is_rejected_before_it_is_built() {
    // XFD3200 spans 16,384 x 3,200 = 52.4 million cells, over the cap.
    let err = extract(&sparse("XFD3200")).expect_err("too large");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}

#[test]
fn the_largest_possible_sheet_is_rejected_without_allocating_it() {
    // About 17 billion cells from a few KB.
    let err = extract(&sparse("XFD1048576")).expect_err("too large");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}

#[test]
fn a_wide_sheet_under_the_cap_still_extracts() {
    // XFD1 is 16,384 x 1 cells.
    let out = extract(&sparse("XFD1")).expect("extracts");
    assert!(out.starts_with("## Hoja1\n\n| a |"));
}
