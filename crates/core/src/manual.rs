//! Detections added by hand during review.
//!
//! Review works per value, not per occurrence: when the user marks a value the
//! detectors missed, every occurrence of it in every file of the run is marked
//! too. [`find_occurrences`] finds them without touching anything, so the
//! caller can show how many occurrences and files will change before
//! confirming, and [`Occurrences::add_to`] then adds them to the analyses.

use crate::detect::{Category, Confidence, Hit};
use crate::substitute::{Analysis, coherence_key, token_kind};

/// Rule id of every hit added by hand. It is not a detection rule, so its
/// token type comes from the category (`[ID_01]`, `[CONTACT_01]`…).
pub const MANUAL_RULE: &str = "manual";

/// Errors raised while adding a value by hand. Messages never contain the
/// value or document text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManualHitError {
    /// The value is empty or has no letters or digits once normalized.
    #[error("the selected value has no letters or digits")]
    EmptyValue,
    /// The analyses passed to [`Occurrences::add_to`] are not the ones the
    /// occurrences were found in, or their text changed since.
    #[error("the analyses changed since the occurrences were found")]
    StaleOccurrences,
}

/// Every occurrence of a value in the analyses of a run, one list per
/// analysis, in the same order as the analyses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrences {
    per_analysis: Vec<Vec<Hit>>,
}

impl Occurrences {
    /// Total number of occurrences across every analysis.
    pub fn occurrences(&self) -> usize {
        self.per_analysis.iter().map(Vec::len).sum()
    }

    /// Number of analyses (files) with at least one occurrence.
    pub fn files(&self) -> usize {
        self.per_analysis.iter().filter(|h| !h.is_empty()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.occurrences() == 0
    }

    /// The hits to add, one list per analysis, in the order of the analyses.
    pub fn hits(&self) -> &[Vec<Hit>] {
        &self.per_analysis
    }

    /// Adds the hits to `analyses`, which must be the analyses they were found
    /// in, unchanged. Nothing is added if they are not.
    ///
    /// Hits that overlap existing ones are still added; [`crate::apply`]
    /// resolves overlaps again. A manual hit is `High`, so an uncertain
    /// (`Low`) hit that overlaps it is dropped and never hides it. If it
    /// overlaps a longer replaceable hit, that one keeps its rule and its span
    /// grows to cover the manual hit, so the text is still replaced.
    pub fn add_to(self, analyses: &mut [Analysis]) -> Result<(), ManualHitError> {
        let matches = analyses.len() == self.per_analysis.len()
            && analyses
                .iter()
                .zip(&self.per_analysis)
                .all(|(analysis, hits)| {
                    hits.iter()
                        .all(|h| analysis.text.get(h.start..h.end) == Some(h.value.as_str()))
                });
        if !matches {
            return Err(ManualHitError::StaleOccurrences);
        }
        for (analysis, hits) in analyses.iter_mut().zip(self.per_analysis) {
            analysis.hits.extend(hits);
        }
        Ok(())
    }
}

/// Finds every occurrence of `value` in `analyses`, as `High` hits of rule
/// [`MANUAL_RULE`] and the given `category`. Modifies nothing.
///
/// An occurrence matches when it shares the value's token under the
/// coherence rules of the substitution: with the default normalization, case,
/// accents, spaces and hyphens are ignored; secrets are compared exactly.
/// Occurrences are whole words: `Ana` does not match inside `Mariana`, nor
/// `Pérez` inside `Pérezgil`.
pub fn find_occurrences(
    value: &str,
    category: Category,
    analyses: &[Analysis],
) -> Result<Occurrences, ManualHitError> {
    let hit = |start: usize, end: usize, text: &str| Hit {
        start,
        end,
        value: text[start..end].to_owned(),
        rule_id: MANUAL_RULE,
        category,
        confidence: Confidence::High,
        reason: None,
    };
    let kind = token_kind(&hit(0, 0, ""));
    let target: String = value.chars().map(|c| char_key(kind, c)).collect();
    if !target.chars().any(char::is_alphanumeric) {
        return Err(ManualHitError::EmptyValue);
    }
    let per_analysis = analyses
        .iter()
        .map(|analysis| {
            let text = analysis.text.as_str();
            find_in(text, kind, &target)
                .into_iter()
                .map(|(start, end)| hit(start, end, text))
                .collect()
        })
        .collect();
    Ok(Occurrences { per_analysis })
}

/// Coherence key of a single character: empty when the coherence rules of
/// `kind` ignore it. Applied char by char so a match can be found in one pass.
fn char_key(kind: &str, c: char) -> String {
    coherence_key(kind, c.encode_utf8(&mut [0; 4]))
}

/// Byte spans of the non-overlapping, whole-word occurrences of `target` (a
/// coherence key) in `text`.
fn find_in(text: &str, kind: &str, target: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut resume = 0;
    let mut prev: Option<char> = None;
    for (start, c) in text.char_indices() {
        let at_boundary = !prev.is_some_and(char::is_alphanumeric);
        prev = Some(c);
        if start < resume || !at_boundary {
            continue;
        }
        if let Some(end) = match_at(text, start, kind, target) {
            found.push((start, end));
            resume = end;
        }
    }
    found
}

/// End of the occurrence of `target` that starts at `start`, if any. The
/// occurrence starts and ends on a character the key keeps, and is not
/// followed by a letter or digit.
fn match_at(text: &str, start: usize, kind: &str, target: &str) -> Option<usize> {
    let mut rest = target;
    for (offset, c) in text[start..].char_indices() {
        let piece = char_key(kind, c);
        if piece.is_empty() {
            if offset == 0 {
                return None;
            }
            continue;
        }
        rest = rest.strip_prefix(piece.as_str())?;
        if rest.is_empty() {
            let end = start + offset + c.len_utf8();
            let followed_by_word = text[end..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
            return (!followed_by_word).then_some(end);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substitute::{TokenMap, apply};

    fn analysis(text: &str) -> Analysis {
        Analysis {
            text: text.to_owned(),
            hits: Vec::new(),
        }
    }

    fn values(occ: &Occurrences, index: usize) -> Vec<&str> {
        occ.hits()[index].iter().map(|h| h.value.as_str()).collect()
    }

    #[test]
    fn matches_case_accent_space_and_hyphen_variants() {
        let analyses = [analysis(
            "Ana María Rovira firmó. ANA MARIA ROVIRA pagó y ana-maria rovira llamó. AnaMaría Rovira.",
        )];
        let occ = find_occurrences("Ana María Rovira", Category::Person, &analyses).unwrap();
        assert_eq!(
            values(&occ, 0),
            [
                "Ana María Rovira",
                "ANA MARIA ROVIRA",
                "ana-maria rovira",
                "AnaMaría Rovira"
            ]
        );
    }

    #[test]
    fn matches_whole_words_only() {
        let analyses = [analysis("Mariana, Anabel y Ana. Pérezgil y Pérez.")];
        let ana = find_occurrences("Ana", Category::Person, &analyses).unwrap();
        assert_eq!(values(&ana, 0), ["Ana"]);
        let perez = find_occurrences("Pérez", Category::Person, &analyses).unwrap();
        assert_eq!(values(&perez, 0), ["Pérez"]);
        let text = &analyses[0].text;
        let hit = &perez.hits()[0][0];
        assert_eq!(&text[hit.start..hit.end], "Pérez");
    }

    #[test]
    fn counts_occurrences_and_files_without_modifying_anything() {
        let analyses = [
            analysis("Expediente de Quilez. Quilez firmó."),
            analysis("Sin datos."),
            analysis("Copia a QUÍLEZ."),
        ];
        let before = analyses.clone();
        let occ = find_occurrences("Quílez", Category::Person, &analyses).unwrap();
        assert_eq!(occ.occurrences(), 3);
        assert_eq!(occ.files(), 2);
        assert!(occ.hits()[1].is_empty());
        assert_eq!(analyses, before);
    }

    #[test]
    fn secrets_are_compared_exactly() {
        let analyses = [analysis("Hunter2 hunter2 HUNTER2 Hun-ter2")];
        let occ = find_occurrences("Hunter2", Category::Secret, &analyses).unwrap();
        assert_eq!(values(&occ, 0), ["Hunter2"]);
    }

    #[test]
    fn technical_values_use_the_default_normalization() {
        // A manual hit has no rule of its own, so a user name marked by hand
        // gets the category token type (`TECHNICAL`), not the exact one.
        let analyses = [analysis("jdoe y JDoe")];
        let occ = find_occurrences("jdoe", Category::Technical, &analyses).unwrap();
        assert_eq!(values(&occ, 0), ["jdoe", "JDoe"]);
    }

    #[test]
    fn rejects_values_without_letters_or_digits() {
        let analyses = [analysis("a - b ... c")];
        for value in ["", "   ", "-", " - ", "..."] {
            assert_eq!(
                find_occurrences(value, Category::Person, &analyses),
                Err(ManualHitError::EmptyValue)
            );
        }
    }

    #[test]
    fn added_hits_are_replaced_with_the_category_token_in_every_file() {
        let mut analyses = [analysis("Ref. ZX-41 y zx41."), analysis("Ver ZX 41.")];
        let occ = find_occurrences("ZX-41", Category::Identity, &analyses).unwrap();
        occ.add_to(&mut analyses).unwrap();
        let hit = &analyses[0].hits[0];
        assert_eq!(hit.rule_id, MANUAL_RULE);
        assert_eq!(hit.confidence, Confidence::High);
        assert_eq!(hit.reason, None);
        let mut map = TokenMap::new();
        let first = apply(&analyses[0], &mut map).unwrap();
        let second = apply(&analyses[1], &mut map).unwrap();
        assert_eq!(first.text, "Ref. [ID_01] y [ID_01].");
        assert_eq!(second.text, "Ver [ID_01].");
    }

    #[test]
    fn an_uncertain_hit_never_hides_a_manual_one() {
        let mut analyses = [analysis("Firma: Nayzorith Quílez.")];
        analyses[0].hits.push(Hit {
            start: 7,
            end: 16,
            value: "Nayzorith".to_owned(),
            rule_id: "person_name",
            category: Category::Person,
            confidence: Confidence::Low,
            reason: Some("low score".to_owned()),
        });
        let occ = find_occurrences("Nayzorith Quílez", Category::Person, &analyses).unwrap();
        occ.add_to(&mut analyses).unwrap();
        let output = apply(&analyses[0], &mut TokenMap::new()).unwrap();
        assert_eq!(output.text, "Firma: [PERSON_01].");
    }

    #[test]
    fn add_to_refuses_other_analyses_and_changes_nothing() {
        let analyses = [analysis("Quílez")];
        let occ = find_occurrences("Quílez", Category::Person, &analyses).unwrap();
        let mut other = [analysis("Otro texto")];
        assert_eq!(
            occ.clone().add_to(&mut other),
            Err(ManualHitError::StaleOccurrences)
        );
        assert!(other[0].hits.is_empty());
        let mut fewer: [Analysis; 0] = [];
        assert_eq!(
            occ.add_to(&mut fewer),
            Err(ManualHitError::StaleOccurrences)
        );
    }

    #[test]
    fn public_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Occurrences>();
        assert_send::<ManualHitError>();
    }
}
