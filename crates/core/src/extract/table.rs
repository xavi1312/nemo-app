//! Markdown table rendering.

use super::ExtractError;
use crate::rewrite::source::{Sink, push_char, trim};

/// Most cells (rows x widest row) a table may render. Padding makes the output
/// grow with that product, not with the size of the input.
pub(super) const MAX_CELLS: u64 = 50_000_000;

/// The `limit` label of the error raised when a table exceeds [`MAX_CELLS`].
const LIMIT: &str = "maximum number of table cells";

/// Fails with [`ExtractError::TooLarge`] when `rows` x `columns` exceeds
/// [`MAX_CELLS`].
pub(super) fn check_size(rows: u64, columns: u64) -> Result<(), ExtractError> {
    if rows.saturating_mul(columns) > MAX_CELLS {
        return Err(ExtractError::TooLarge { limit: LIMIT });
    }
    Ok(())
}

/// Renders rows as a Markdown table; the first row is the header. Short rows
/// are padded, `|` is escaped and line breaks inside cells become spaces.
/// Returns an empty string when there are no rows, and an error when the
/// padded table would exceed [`MAX_CELLS`].
pub(super) fn render(rows: &[Vec<String>]) -> Result<String, ExtractError> {
    render_with(rows)
}

/// [`render`] for any sink: cell text keeps its origin, the table syntax has
/// none.
pub(super) fn render_with<T: Sink>(rows: &[Vec<T>]) -> Result<T, ExtractError> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = T::default();
    if columns == 0 {
        return Ok(out);
    }
    check_size(rows.len() as u64, columns as u64)?;
    let empty = T::default();
    for (i, row) in rows.iter().enumerate() {
        out.push_plain("|");
        for c in 0..columns {
            out.push_plain(" ");
            escape(&mut out, row.get(c).unwrap_or(&empty));
            out.push_plain(" |");
        }
        out.push_plain("\n");
        if i == 0 {
            out.push_plain("|");
            out.push_plain(&"---|".repeat(columns));
            out.push_plain("\n");
        }
    }
    Ok(out)
}

/// Appends a trimmed cell: `\r\n`, `\n` and `\r` become a space and `|` is
/// escaped.
fn escape<T: Sink>(out: &mut T, cell: &T) {
    let cell = trim(cell);
    let text = cell.text();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let src = cell.src_at(i);
        match c {
            '\r' => {
                if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next();
                }
                push_char(out, ' ', src);
            }
            '\n' => push_char(out, ' ', src),
            '|' => {
                out.push_plain("\\");
                push_char(out, '|', src);
            }
            _ => push_char(out, c, src),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn empty_rows_render_nothing() {
        assert_eq!(render(&[]).ok().as_deref(), Some(""));
        assert_eq!(render(&[vec![]]).ok().as_deref(), Some(""));
    }

    #[test]
    fn single_row_is_a_header_only_table() {
        assert_eq!(
            render(&[vec!["a".into()]]).ok().as_deref(),
            Some("| a |\n|---|\n")
        );
    }

    #[test]
    fn cells_are_trimmed_and_escaped() {
        let rows = vec![
            vec![" a|b ".to_owned(), "x\r\ny\rz\nw".to_owned()],
            vec!["\r\r\n|".to_owned()],
        ];
        assert_eq!(
            render(&rows).ok().as_deref(),
            Some("| a\\|b | x y z w |\n|---|---|\n| \\| |  |\n")
        );
    }

    #[test]
    fn the_cell_limit_is_inclusive() {
        assert!(super::check_size(5_000, 10_000).is_ok());
        assert!(super::check_size(5_000, 10_001).is_err());
        assert!(super::check_size(u64::MAX, u64::MAX).is_err());
    }
}
