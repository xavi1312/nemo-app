//! Text normalization helpers, shared with the dictionary generator.

/// Lowercases and removes Spanish and Catalan accents: `Muñoz` → `munoz`,
/// `Mercè` → `merce`. Used to compare words against the name dictionaries.
pub fn fold(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::fold;

    #[test]
    fn fold_lowercases_and_strips_accents() {
        assert_eq!(fold("Muñoz"), "munoz");
        assert_eq!(fold("MERCÈ"), "merce");
        assert_eq!(fold("Ángel"), "angel");
        assert_eq!(fold("Ibáñez"), "ibanez");
        assert_eq!(fold("Çà"), "ca");
    }
}
