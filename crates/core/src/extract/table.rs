//! Markdown table rendering.

/// Renders rows as a Markdown table; the first row is the header. Short rows
/// are padded, `|` is escaped and line breaks inside cells become spaces.
/// Returns an empty string when there are no rows.
pub(super) fn render(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..columns {
            out.push(' ');
            out.push_str(&escape(row.get(c).map_or("", String::as_str)));
            out.push_str(" |");
        }
        out.push('\n');
        if i == 0 {
            out.push('|');
            out.push_str(&"---|".repeat(columns));
            out.push('\n');
        }
    }
    out
}

fn escape(cell: &str) -> String {
    cell.trim()
        .replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
        .replace('|', "\\|")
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
}
