//! XLSX extraction: one `## <sheet>` section per non-empty sheet, with its
//! cells as a Markdown table.

use std::io::Cursor;

use calamine::{Data, Reader, Xlsx};

use super::zipguard::{GuardedZip, LIMITS};
use super::{ExtractError, Raw, table};

const FORMAT: &str = "xlsx";

/// A sheet that cannot be read (a chart sheet, a damaged part) is skipped and
/// counted; the workbook only fails when it has sheets and none can be read.
pub(super) fn extract(bytes: &[u8]) -> Result<Raw, ExtractError> {
    check_zip_limits(bytes)?;
    let mut workbook: Xlsx<_> =
        Xlsx::new(Cursor::new(bytes)).map_err(|_| ExtractError::Corrupt { format: FORMAT })?;

    let names = workbook.sheet_names();
    let mut sections = Vec::new();
    let mut skipped = 0;
    for name in &names {
        let Ok(range) = workbook.worksheet_range(name) else {
            skipped += 1;
            continue;
        };
        let rows: Vec<Vec<String>> = range
            .rows()
            .map(|row| row.iter().map(cell_text).collect())
            .collect();
        let markdown = table::render(&rows)?;
        if !markdown.is_empty() {
            sections.push(format!("## {name}\n\n{markdown}"));
        }
    }
    if !names.is_empty() && skipped == names.len() {
        return Err(ExtractError::Corrupt { format: FORMAT });
    }
    Ok(Raw {
        text: sections.join("\n"),
        needs_ocr: false,
        skipped_parts: skipped,
        ocr_pages: 0,
    })
}

/// calamine decompresses the parts itself, so every entry is first read
/// through the guard to enforce the limits on the real sizes.
fn check_zip_limits(bytes: &[u8]) -> Result<(), ExtractError> {
    let mut zip = GuardedZip::open(bytes, FORMAT, &LIMITS)?;
    for name in zip.names() {
        zip.read(&name)?;
    }
    Ok(())
}

fn cell_text(cell: &Data) -> String {
    match cell {
        // Excel stores dates as serial numbers; written as such they would
        // hide birth dates from detection.
        Data::DateTime(date) if date.is_datetime() => {
            let (year, month, day, hour, minute, second, _) = date.to_ymd_hms_milli();
            if (hour, minute, second) == (0, 0, 0) {
                format!("{day:02}/{month:02}/{year:04}")
            } else {
                format!("{day:02}/{month:02}/{year:04} {hour:02}:{minute:02}")
            }
        }
        other => other.to_string(),
    }
}
