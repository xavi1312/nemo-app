//! Offset normalization and trimming of span edges.

/// Drops the leading whitespace that a metaspace token offset may include.
/// Offsets must be valid for `text`; otherwise they are returned unchanged.
pub(crate) fn trim_leading_whitespace(text: &str, start: usize, end: usize) -> (usize, usize) {
    match text.get(start..end) {
        Some(slice) => (end - slice.trim_start().len(), end),
        None => (start, end),
    }
}

/// Trims punctuation, quotes and elided articles (`l'`, `d'`) from both
/// edges. Returns `None` when what is left has no letter or is a single
/// character.
pub(crate) fn trim_span(text: &str, mut start: usize, mut end: usize) -> Option<(usize, usize)> {
    loop {
        let slice = text.get(start..end)?;
        if let Some(length) = leading_elision(slice) {
            start += length;
        } else if let Some(c) = slice.chars().next().filter(|c| !c.is_alphanumeric()) {
            start += c.len_utf8();
        } else if let Some(length) = trailing_elision(slice) {
            end -= length;
        } else if let Some(c) = slice.chars().next_back().filter(|c| !c.is_alphanumeric()) {
            end -= c.len_utf8();
        } else {
            break;
        }
    }
    let slice = text.get(start..end)?;
    let mut chars = slice.chars();
    let single = chars.next().is_some() && chars.next().is_none();
    if single || !slice.chars().any(char::is_alphabetic) {
        return None;
    }
    Some((start, end))
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

fn is_elided_article(c: char) -> bool {
    matches!(c, 'l' | 'L' | 'd' | 'D')
}

/// Byte length of an `l'` or `d'` at the start of `slice`.
fn leading_elision(slice: &str) -> Option<usize> {
    let mut chars = slice.chars();
    let article = chars.next().filter(|&c| is_elided_article(c))?;
    let apostrophe = chars.next().filter(|&c| is_apostrophe(c))?;
    Some(article.len_utf8() + apostrophe.len_utf8())
}

/// Byte length of a standalone `l'` or `d'` at the end of `slice`.
fn trailing_elision(slice: &str) -> Option<usize> {
    let mut chars = slice.chars().rev();
    let apostrophe = chars.next().filter(|&c| is_apostrophe(c))?;
    let article = chars.next().filter(|&c| is_elided_article(c))?;
    if chars.next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    Some(article.len_utf8() + apostrophe.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trimmed(text: &str) -> Option<&str> {
        trim_span(text, 0, text.len()).map(|(start, end)| &text[start..end])
    }

    #[test]
    fn trims_leading_whitespace_only() {
        let text = "x \u{a0}Oriol ";
        assert_eq!(
            trim_leading_whitespace(text, 1, text.len()),
            (4, text.len())
        );
        assert_eq!(trim_leading_whitespace(text, 4, 9), (4, 9));
        assert_eq!(trim_leading_whitespace(text, 1, 2), (2, 2));
    }

    #[test]
    fn trims_quotes_and_punctuation() {
        assert_eq!(
            trimmed("'Hospital Comarcal de Vilaclara"),
            Some("Hospital Comarcal de Vilaclara")
        );
        assert_eq!(trimmed("Iker Montalbán."), Some("Iker Montalbán"));
        assert_eq!(trimmed("«Talleres Brisa»,"), Some("Talleres Brisa"));
        assert_eq!(trimmed("\"Ona Ferrer\""), Some("Ona Ferrer"));
        assert_eq!(trimmed("(Vilaclara)"), Some("Vilaclara"));
    }

    #[test]
    fn trims_elided_articles() {
        assert_eq!(trimmed("l'Hospital"), Some("Hospital"));
        assert_eq!(trimmed("L'Hospital"), Some("Hospital"));
        assert_eq!(trimmed("d'Arenys"), Some("Arenys"));
        assert_eq!(trimmed("D’Arenys"), Some("Arenys"));
        assert_eq!(trimmed("l’Escola Nova"), Some("Escola Nova"));
        assert_eq!(trimmed("\"l'Hospital\""), Some("Hospital"));
        assert_eq!(trimmed("Hospital d'"), Some("Hospital"));
        assert_eq!(trimmed("Hospital l’"), Some("Hospital"));
    }

    #[test]
    fn keeps_inner_apostrophes_and_points() {
        assert_eq!(trimmed("Torre d'en Ferran"), Some("Torre d'en Ferran"));
        assert_eq!(trimmed("Bernat d'Olzet"), Some("Bernat d'Olzet"));
        assert_eq!(trimmed("Àlex"), Some("Àlex"));
    }

    #[test]
    fn trims_within_a_larger_text() {
        let text = "a «Nerea Vidal». b";
        assert_eq!(trim_span(text, 1, 18), Some((4, 15)));
    }

    #[test]
    fn drops_letterless_and_single_character_spans() {
        assert_eq!(trimmed("12345"), None);
        assert_eq!(trimmed("'.'"), None);
        assert_eq!(trimmed("A."), None);
        assert_eq!(trimmed("l'"), None);
        assert_eq!(trimmed("Ñ"), None);
        assert_eq!(trimmed(""), None);
        assert_eq!(trimmed("Bo"), Some("Bo"));
        assert_eq!(trimmed("A3"), Some("A3"));
    }
}
