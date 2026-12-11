//! Substitution of detections by coherent tokens, and its reverse.
//!
//! The flow is `analyze_text` → (the caller may edit the [`Analysis`]) →
//! [`apply`]. Every file of a run is applied with the same [`TokenMap`], in
//! path order, so the same person gets the same token everywhere and the
//! numbering is deterministic.

use std::collections::{BTreeMap, HashMap};

use crate::detect::{Category, Confidence, DetectError, Detector, Hit, resolve_overlaps};
use crate::progress::{CancellationToken, ProgressSink};
use crate::text::fold;

/// Longest token kind accepted by [`revert`], to bound the scan.
const MAX_TOKEN_LEN: usize = 40;

/// Extracted text and its detections, before anything is replaced.
///
/// Callers may edit `hits` before [`apply`]: accept an uncertain hit (raise its
/// confidence), drop one, or add one by hand. Overlaps are resolved again on
/// apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub text: String,
    pub hits: Vec<Hit>,
}

/// Detects personal data in `text` without replacing anything. `cancel` is
/// checked between NER windows.
pub fn analyze_text(
    detector: &Detector,
    text: &str,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Analysis, DetectError> {
    Ok(Analysis {
        text: text.to_owned(),
        hits: detector.detect(text, cancel, progress)?,
    })
}

/// What a token stands for.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MapEntry {
    /// The first form of the value seen in the documents.
    pub value: String,
    /// Token kind, such as `PERSON` or `DNI`.
    pub kind: String,
    pub category: Category,
}

/// Table of tokens shared by every file of a run (and, in pseudonymize mode,
/// across runs).
#[derive(Debug, Clone, Default)]
pub struct TokenMap {
    entries: BTreeMap<String, MapEntry>,
    /// `(kind, coherence key)` → token.
    by_value: HashMap<(String, String), String>,
    /// Last number used per kind.
    counters: HashMap<String, u32>,
}

impl TokenMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuilds a map from saved entries; new tokens continue each kind's numbering.
    pub fn from_entries(entries: impl IntoIterator<Item = (String, MapEntry)>) -> Self {
        let mut map = Self::new();
        for (token, entry) in entries {
            if let Some(number) = token_number(&token) {
                let counter = map.counters.entry(entry.kind.clone()).or_default();
                *counter = (*counter).max(number);
            }
            map.by_value
                .entry((entry.kind.clone(), coherence_key(&entry.kind, &entry.value)))
                .or_insert_with(|| token.clone());
            map.entries.insert(token, entry);
        }
        map
    }

    /// Returns the token for `value`, creating the next one of `kind` if needed.
    pub fn token_for(&mut self, kind: &str, category: Category, value: &str) -> String {
        let key = (kind.to_owned(), coherence_key(kind, value));
        if let Some(token) = self.by_value.get(&key) {
            return token.clone();
        }
        let counter = self.counters.entry(kind.to_owned()).or_default();
        *counter += 1;
        let token = format!("[{kind}_{counter:02}]");
        self.entries.insert(
            token.clone(),
            MapEntry {
                value: value.to_owned(),
                kind: kind.to_owned(),
                category,
            },
        );
        self.by_value.insert(key, token.clone());
        token
    }

    pub fn get(&self, token: &str) -> Option<&MapEntry> {
        self.entries.get(token)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every token and its entry, sorted by token.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &MapEntry)> {
        self.entries.iter().map(|(t, e)| (t.as_str(), e))
    }
}

/// Key under which values of `kind` share a token.
///
/// By default, values that only differ in case, accents, spaces or hyphens
/// share it. Secrets and user names are compared exactly, because `Hunter2`
/// and `hunter2` are different passwords; emails only ignore case, because
/// `juan-perez@` and `juanperez@` are different addresses.
pub(crate) fn coherence_key(kind: &str, value: &str) -> String {
    match kind {
        "SECRET" | "USERNAME" => value.to_owned(),
        "EMAIL" => value.to_lowercase(),
        _ => fold(value)
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect(),
    }
}

fn token_number(token: &str) -> Option<u32> {
    let inner = token.strip_prefix('[')?.strip_suffix(']')?;
    inner.rsplit_once('_')?.1.parse().ok()
}

/// Token kind for a hit: Spanish identifiers keep their acronym (`DNI`), the
/// rest use an English name (`PERSON`).
pub fn token_kind(hit: &Hit) -> &'static str {
    match hit.rule_id {
        "dni" => "DNI",
        "nie" => "NIE",
        "cif" => "CIF",
        "nss" => "NSS",
        "passport" => "PASSPORT",
        "plate" => "PLATE",
        "email" => "EMAIL",
        "phone_es" | "phone_intl" => "PHONE",
        "address" => "ADDRESS",
        "gps" => "GPS",
        "iban" => "IBAN",
        "card" => "CARD",
        "bic" => "BIC",
        "person_name" => "PERSON",
        "company" => "ORG",
        "nhc" => "NHC",
        "cip" => "CIP",
        "icd10" => "ICD10",
        "health_label" => "HEALTH",
        "case_number" => "CASE",
        "nig" => "NIG",
        "birth_date" => "BIRTHDATE",
        "api_key" | "jwt" | "private_key" | "connection_string" | "credential_assignment" => {
            "SECRET"
        }
        "ipv4" => "IP",
        "user_path" => "USERNAME",
        // Hits added by hand with another rule id fall back to their category.
        _ => match hit.category {
            Category::Identity => "ID",
            Category::Contact => "CONTACT",
            Category::Financial => "FINANCIAL",
            Category::Person => "PERSON",
            Category::Organization => "ORG",
            Category::Health => "HEALTH",
            Category::Legal => "LEGAL",
            Category::Secret => "SECRET",
            Category::Technical => "TECHNICAL",
            Category::Location => "LOCATION",
        },
    }
}

/// Result of [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The text with every replaceable hit swapped for its token.
    pub text: String,
    /// Replacements made, per category.
    pub counts: BTreeMap<Category, usize>,
    /// Distinct tokens used, in order of first appearance.
    pub tokens: Vec<String>,
}

/// Errors raised while applying an analysis.
#[derive(Debug, thiserror::Error)]
pub enum SubstituteError {
    #[error("hit span {start}..{end} is not a valid range of the text")]
    InvalidSpan { start: usize, end: usize },
}

/// One value to replace: a byte range of the analyzed text and its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Replacement {
    pub start: usize,
    pub end: usize,
    pub token: String,
}

/// Result of [`replacements`]: what [`apply`] replaces, without the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Replacements {
    /// Sorted by position, never overlapping.
    pub items: Vec<Replacement>,
    pub counts: BTreeMap<Category, usize>,
    pub tokens: Vec<String>,
}

/// Decides which hits are replaced and by which token, exactly as [`apply`]
/// does, so a document rewritten in its own format replaces the same values
/// as its Markdown output would.
pub(crate) fn replacements(
    analysis: &Analysis,
    map: &mut TokenMap,
) -> Result<Replacements, SubstituteError> {
    let text = analysis.text.as_str();
    if let Some(bad) = analysis
        .hits
        .iter()
        .find(|h| h.start >= h.end || text.get(h.start..h.end).is_none())
    {
        return Err(SubstituteError::InvalidSpan {
            start: bad.start,
            end: bad.end,
        });
    }

    let hits = resolve_overlaps(text, analysis.hits.clone());
    let mut items = Vec::new();
    let mut counts = BTreeMap::new();
    let mut tokens: Vec<String> = Vec::new();
    for hit in hits.iter().filter(|h| h.confidence > Confidence::Low) {
        let token = map.token_for(token_kind(hit), hit.category, &text[hit.start..hit.end]);
        if !tokens.contains(&token) {
            tokens.push(token.clone());
        }
        *counts.entry(hit.category).or_insert(0) += 1;
        items.push(Replacement {
            start: hit.start,
            end: hit.end,
            token,
        });
    }
    Ok(Replacements {
        items,
        counts,
        tokens,
    })
}

/// Replaces every `Medium` and `High` hit with its token. Uncertain (`Low`)
/// hits are left untouched.
pub fn apply(analysis: &Analysis, map: &mut TokenMap) -> Result<Output, SubstituteError> {
    let text = analysis.text.as_str();
    let replaced = replacements(analysis, map)?;
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for item in &replaced.items {
        out.push_str(&text[cursor..item.start]);
        out.push_str(&item.token);
        cursor = item.end;
    }
    out.push_str(&text[cursor..]);
    Ok(Output {
        text: out,
        counts: replaced.counts,
        tokens: replaced.tokens,
    })
}

/// Result of [`revert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reverted {
    pub text: String,
    /// Token-shaped strings not found in the map, in order of first appearance.
    pub unknown_tokens: Vec<String>,
}

/// Replaces every known token with its original value.
pub fn revert(text: &str, map: &TokenMap) -> Reverted {
    let mut out = String::with_capacity(text.len());
    let mut unknown_tokens: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let candidate = &rest[open..];
        match token_len(candidate) {
            Some(len) => {
                let token = &candidate[..len];
                match map.get(token) {
                    Some(entry) => out.push_str(&entry.value),
                    None => {
                        out.push_str(token);
                        if !unknown_tokens.iter().any(|t| t == token) {
                            unknown_tokens.push(token.to_owned());
                        }
                    }
                }
                rest = &candidate[len..];
            }
            None => {
                out.push('[');
                rest = &candidate[1..];
            }
        }
    }
    out.push_str(rest);
    Reverted {
        text: out,
        unknown_tokens,
    }
}

/// Length of the token at the start of `s` (`[KIND_NN]`: an uppercase kind,
/// an underscore and at least two digits), or `None` if there is none.
fn token_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let close = bytes.iter().take(MAX_TOKEN_LEN).position(|&b| b == b']')?;
    let inner = s.get(1..close)?;
    let (kind, number) = inner.rsplit_once('_')?;
    let kind_ok = kind.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && kind
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let number_ok = number.len() >= 2 && number.bytes().all(|b| b.is_ascii_digit());
    (kind_ok && number_ok).then_some(close + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shape_is_recognized_strictly() {
        assert_eq!(token_len("[PERSON_01] x"), Some(11));
        assert_eq!(token_len("[ICD10_123]"), Some(11));
        assert_eq!(token_len("[PERSON_1]"), None);
        assert_eq!(token_len("[person_01]"), None);
        assert_eq!(token_len("[_01]"), None);
        assert_eq!(token_len("[see note]"), None);
        assert_eq!(token_len("[PERSON_01"), None);
    }

    #[test]
    fn coherence_key_ignores_case_accents_spaces_and_hyphens() {
        assert_eq!(
            coherence_key("PERSON", "Juan Pérez"),
            coherence_key("PERSON", "JUAN PEREZ")
        );
        assert_eq!(
            coherence_key("PHONE", "612-345-678"),
            coherence_key("PHONE", "612 345 678")
        );
    }

    #[test]
    fn revert_leaves_brackets_that_are_not_tokens() {
        let reverted = revert("[nota] y [PERSON_1] y [", &TokenMap::new());
        assert_eq!(reverted.text, "[nota] y [PERSON_1] y [");
        assert!(reverted.unknown_tokens.is_empty());
    }
}
