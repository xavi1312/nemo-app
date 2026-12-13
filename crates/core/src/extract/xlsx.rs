//! XLSX extraction: one `## <sheet>` section per non-empty sheet, with its
//! cells as a Markdown table.

use std::io::Cursor;

use calamine::{Data, DataRef, Reader, Xlsx};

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
        // calamine builds a dense rows x columns grid, so the extent is checked
        // first, from the cells themselves.
        check_extent(&mut workbook, name)?;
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

/// Fails with [`ExtractError::TooLarge`] when the sheet's non-empty cells span
/// more than [`table::MAX_CELLS`] cells. The cells are scanned instead of
/// trusting the `<dimension>` element, which a crafted file can understate. A
/// sheet that cannot be read is left to `worksheet_range`, which skips it.
fn check_extent(workbook: &mut Xlsx<Cursor<&[u8]>>, name: &str) -> Result<(), ExtractError> {
    let Ok(mut cells) = workbook.worksheet_cells_reader(name) else {
        return Ok(());
    };
    let mut rows = (u32::MAX, 0u32);
    let mut columns = (u32::MAX, 0u32);
    while let Ok(Some(cell)) = cells.next_cell() {
        if matches!(cell.get_value(), DataRef::Empty) {
            continue;
        }
        let (row, column) = cell.get_position();
        rows = (rows.0.min(row), rows.1.max(row));
        columns = (columns.0.min(column), columns.1.max(column));
    }
    if rows.0 > rows.1 {
        return Ok(());
    }
    let height = u64::from(rows.1 - rows.0) + 1;
    let width = u64::from(columns.1 - columns.0) + 1;
    table::check_size(height, width)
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
