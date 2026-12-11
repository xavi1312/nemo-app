//! Markdown table rendering.

use crate::rewrite::source::{Sink, push_char, trim};

/// Renders rows as a Markdown table; the first row is the header. Short rows
/// are padded, `|` is escaped and line breaks inside cells become spaces.
/// Returns an empty string when there are no rows.
pub(super) fn render(rows: &[Vec<String>]) -> String {
    render_with(rows)
}

/// [`render`] for any sink: cell text keeps its origin, the table syntax has
/// none.
pub(super) fn render_with<T: Sink>(rows: &[Vec<T>]) -> T {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = T::default();
    if columns == 0 {
        return out;
    }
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
    out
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
        assert_eq!(render(&[]), "");
        assert_eq!(render(&[vec![]]), "");
    }

    #[test]
    fn single_row_is_a_header_only_table() {
        assert_eq!(render(&[vec!["a".into()]]), "| a |\n|---|\n");
    }

    #[test]
    fn cells_are_trimmed_and_escaped() {
        let rows = vec![
            vec![" a|b ".to_owned(), "x\r\ny\rz\nw".to_owned()],
            vec!["\r\r\n|".to_owned()],
        ];
        assert_eq!(
            render(&rows),
            "| a\\|b | x y z w |\n|---|---|\n| \\| |  |\n"
        );
    }
}
