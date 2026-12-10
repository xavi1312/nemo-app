//! The user's terms list: values to always protect and values to always
//! leave as they are.
//!
//! The list is a UTF-8 text file with one entry per line:
//!
//! ```text
//! # comment
//! person: Ana Zorbaldo
//! keep: Camino Real
//! ```
//!
//! `<category>: <value>` is a term to protect; `keep: <value>` a term to
//! keep. [`TermList::parse`] validates the text; [`TermList::apply_to`] adds
//! a `High` hit of rule [`TERMS_RULE`] for every occurrence of a term to
//! protect, and turns every automatic detection that lies entirely inside an
//! occurrence of a term to keep into a `Low` hit with reason [`KEEP_REASON`].
//!
//! Occurrences are found like the ones of a value added by hand (see
//! [`crate::find_occurrences`]): whole words, with the coherence rules of the
//! substitution. Errors and statistics never contain a value.

use std::collections::HashMap;

use aho_corasick::AhoCorasick;

use crate::detect::{Category, Confidence, Hit};
use crate::manual::MANUAL_RULE;
use crate::substitute::{Analysis, coherence_key, token_kind};
use crate::text::fold;

/// Rule id of the hits added from the list.
pub const TERMS_RULE: &str = "terms";
/// Reason of a detection left as is because it is inside a term to keep.
pub const KEEP_REASON: &str = "in keep list";
/// Largest list accepted, in bytes.
pub const MAX_TERMS_BYTES: usize = 1024 * 1024;
/// Most entries (to protect and to keep) accepted.
pub const MAX_TERMS: usize = 5_000;

/// Why a terms list is invalid. Lines are 1-based. Messages never contain a
/// value, nor the text before the `:` (it might be a value).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TermListError {
    #[error("the terms list is larger than 1 MiB")]
    TooLarge,
    #[error("the terms list has more than {MAX_TERMS} terms")]
    TooManyTerms,
    #[error("terms list, line {line}: expected `<category>: <value>` or `keep: <value>`")]
    MissingColon { line: usize },
    #[error(
        "terms list, line {line}: unknown category (use identity, contact, financial, person, \
         organization, location, health, legal, secret, technical or keep)"
    )]
    UnknownCategory { line: usize },
    #[error("terms list, line {line}: the value has no letters or digits")]
    EmptyValue { line: usize },
    #[error("terms list, line {line}: the same value is on line {first} with another category")]
    CategoryConflict { line: usize, first: usize },
    #[error("terms list, lines {protect} and {keep}: the same value is to protect and to keep")]
    ProtectAndKeep { protect: usize, keep: usize },
}

/// A term to protect.
#[derive(Clone, PartialEq, Eq)]
struct Protected {
    category: Category,
    /// Token kind of its hits, from the category.
    kind: &'static str,
    /// Coherence key under `kind`.
    key: String,
}

/// A parsed terms list.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct TermList {
    protect: Vec<Protected>,
    /// Coherence keys (default normalization) of the terms to keep.
    keep: Vec<String>,
}

impl std::fmt::Debug for TermList {
    // The keys derive from the values, so only counts are printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermList")
            .field("protect", &self.protect.len())
            .field("keep", &self.keep.len())
            .finish()
    }
}

/// What a terms list did in a run. Counts only, never values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TermStats {
    /// Terms to protect in the list.
    pub terms: usize,
    /// Terms to protect found in at least one file.
    pub found: usize,
    /// Occurrences replaced because of the list.
    pub replaced: usize,
    /// Automatic detections left as is because of a term to keep.
    pub kept: usize,
}

impl TermStats {
    /// Terms to protect found in no file.
    pub fn not_found(&self) -> usize {
        self.terms - self.found
    }
}

/// Per-term results while applying a list, merged across files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermTally {
    found: Vec<bool>,
    replaced: usize,
    kept: usize,
}

impl TermTally {
    pub(crate) fn merge(&mut self, other: TermTally) {
        for (mine, theirs) in self.found.iter_mut().zip(other.found) {
            *mine |= theirs;
        }
        self.replaced += other.replaced;
        self.kept += other.kept;
    }

    pub(crate) fn stats(&self) -> TermStats {
        TermStats {
            terms: self.found.len(),
            found: self.found.iter().filter(|f| **f).count(),
            replaced: self.replaced,
            kept: self.kept,
        }
    }
}

/// Token kind of the hits of a term of `category`.
fn kind_of(category: Category) -> &'static str {
    token_kind(&Hit {
        start: 0,
        end: 0,
        value: String::new(),
        rule_id: TERMS_RULE,
        category,
        confidence: Confidence::High,
        reason: None,
    })
}

/// Default coherence key, the one every kind but secrets and user names uses.
fn default_key(value: &str) -> String {
    coherence_key("PERSON", value)
}

/// Key that tells whether two entries are the same value: the exact value
/// for secrets, which are compared exactly (`ABC` and `abc` are two
/// secrets), and the default key for everything else, keep included.
fn entry_key(category: Option<Category>, value: &str) -> String {
    match category {
        Some(category) if is_exact(kind_of(category)) => format!("\u{0}{value}"),
        _ => default_key(value),
    }
}

/// True when `kind` compares values exactly (no normalization at all).
fn is_exact(kind: &str) -> bool {
    coherence_key(kind, "A a") == "A a"
}

fn parse_category(name: &str) -> Option<Category> {
    let category = match name.to_ascii_lowercase().as_str() {
        "identity" => Category::Identity,
        "contact" => Category::Contact,
        "financial" => Category::Financial,
        "person" => Category::Person,
        "organization" => Category::Organization,
        "location" => Category::Location,
        "health" => Category::Health,
        "legal" => Category::Legal,
        "secret" => Category::Secret,
        "technical" => Category::Technical,
        _ => return None,
    };
    Some(category)
}

impl TermList {
    /// Parses and validates the text of a terms list. A leading BOM is
    /// ignored.
    pub fn parse(text: &str) -> Result<Self, TermListError> {
        if text.len() > MAX_TERMS_BYTES {
            return Err(TermListError::TooLarge);
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut list = TermList::default();
        // Default key → (line, category or None for keep), to find repeats.
        let mut seen: HashMap<String, (usize, Option<Category>)> = HashMap::new();
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (name, value) = trimmed
                .split_once(':')
                .ok_or(TermListError::MissingColon { line })?;
            let name = name.trim();
            let value = value.trim();
            let category = if name.eq_ignore_ascii_case("keep") {
                None
            } else {
                Some(parse_category(name).ok_or(TermListError::UnknownCategory { line })?)
            };
            let shared = default_key(value);
            if !shared.chars().any(char::is_alphanumeric) {
                return Err(TermListError::EmptyValue { line });
            }
            let repeat = entry_key(category, value);
            if let Some(&(first, earlier)) = seen.get(&repeat) {
                match (earlier, category) {
                    (a, b) if a == b => continue,
                    (Some(_), None) => {
                        return Err(TermListError::ProtectAndKeep {
                            protect: first,
                            keep: line,
                        });
                    }
                    (None, Some(_)) => {
                        return Err(TermListError::ProtectAndKeep {
                            protect: line,
                            keep: first,
                        });
                    }
                    _ => return Err(TermListError::CategoryConflict { line, first }),
                }
            }
            seen.insert(repeat, (line, category));
            if seen.len() > MAX_TERMS {
                return Err(TermListError::TooManyTerms);
            }
            match category {
                Some(category) => {
                    let kind = kind_of(category);
                    list.protect.push(Protected {
                        category,
                        kind,
                        key: coherence_key(kind, value),
                    });
                }
                None => list.keep.push(shared),
            }
        }
        Ok(list)
    }

    /// True when the list has no entries.
    pub fn is_empty(&self) -> bool {
        self.protect.is_empty() && self.keep.is_empty()
    }

    /// Applies the list to every analysis: adds the hits of the terms to
    /// protect and leaves as is the automatic detections inside a term to
    /// keep. Overlaps are resolved later, on apply.
    pub fn apply_to(&self, analyses: &mut [Analysis]) -> TermStats {
        let mut tally = self.empty_tally();
        for analysis in analyses {
            tally.merge(self.apply_one(analysis));
        }
        tally.stats()
    }

    /// What the list accounts for in `analyses` as they are now (for example
    /// after a review): terms found, occurrences of the list that will be
    /// replaced and detections left as is because of a term to keep.
    pub fn stats(&self, analyses: &[Analysis]) -> TermStats {
        let index: HashMap<(&str, &str), usize> = self
            .protect
            .iter()
            .enumerate()
            .map(|(i, p)| ((p.kind, p.key.as_str()), i))
            .collect();
        let mut tally = self.empty_tally();
        for hit in analyses.iter().flat_map(|a| &a.hits) {
            if hit.rule_id == TERMS_RULE && hit.confidence > Confidence::Low {
                tally.replaced += 1;
                let kind = token_kind(hit);
                let key = coherence_key(kind, &hit.value);
                if let Some(&i) = index.get(&(kind, key.as_str())) {
                    tally.found[i] = true;
                }
            } else if is_kept(hit) {
                tally.kept += 1;
            }
        }
        tally.stats()
    }

    pub(crate) fn empty_tally(&self) -> TermTally {
        TermTally {
            found: vec![false; self.protect.len()],
            replaced: 0,
            kept: 0,
        }
    }

    /// Applies the list to one analysis.
    pub(crate) fn apply_one(&self, analysis: &mut Analysis) -> TermTally {
        let mut tally = self.empty_tally();
        let text = analysis.text.as_str();

        for exact in [false, true] {
            let terms: Vec<usize> = (0..self.protect.len())
                .filter(|&i| is_exact(self.protect[i].kind) == exact)
                .collect();
            if terms.is_empty() {
                continue;
            }
            let keys: Vec<&str> = terms
                .iter()
                .map(|&i| self.protect[i].key.as_str())
                .collect();
            for (pattern, start, end) in find_whole_words(text, exact, &keys) {
                let term = &self.protect[terms[pattern]];
                tally.found[terms[pattern]] = true;
                tally.replaced += 1;
                analysis.hits.push(Hit {
                    start,
                    end,
                    value: text[start..end].to_owned(),
                    rule_id: TERMS_RULE,
                    category: term.category,
                    confidence: Confidence::High,
                    reason: None,
                });
            }
        }

        if !self.keep.is_empty() {
            let keep: Vec<&str> = self.keep.iter().map(String::as_str).collect();
            let spans: Vec<(usize, usize)> = find_whole_words(text, false, &keep)
                .into_iter()
                .map(|(_, start, end)| (start, end))
                .collect();
            for hit in &mut analysis.hits {
                let automatic = hit.rule_id != TERMS_RULE && hit.rule_id != MANUAL_RULE;
                let inside = spans.iter().any(|&(s, e)| s <= hit.start && hit.end <= e);
                if automatic && inside {
                    hit.confidence = Confidence::Low;
                    hit.reason = Some(KEEP_REASON.to_owned());
                    tally.kept += 1;
                }
            }
        }
        tally
    }
}

/// An entry to add to a terms list: a value to protect with its category,
/// or to keep when `category` is `None`.
#[derive(Clone, PartialEq, Eq)]
pub struct TermEntry {
    pub category: Option<Category>,
    pub value: String,
}

impl std::fmt::Debug for TermEntry {
    // Never prints the value.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermEntry")
            .field("category", &self.category)
            .finish_non_exhaustive()
    }
}

impl TermEntry {
    /// The line of the entry: `<category>: <value>` or `keep: <value>`, with
    /// the value on a single line.
    fn line(&self) -> String {
        let value = self.value.split_whitespace().collect::<Vec<_>>().join(" ");
        let name = self.category.map_or("keep", Category::as_str);
        format!("{name}: {value}")
    }
}

/// The text of a terms list with `entries` added at the end. A value already
/// in the list with the same category (or to keep) is not repeated; one
/// listed with another category, or in the other section, has its line
/// removed, so it moves instead of being duplicated. Entries without letters
/// or digits are ignored. Other lines, comments included, are kept as they
/// are.
pub fn add_entries(mut text: &str, entries: &[TermEntry]) -> String {
    // Default key → the entry to add, the last one winning.
    let mut pending: Vec<(String, &TermEntry)> = Vec::new();
    for entry in entries {
        if !default_key(&entry.value).chars().any(char::is_alphanumeric) {
            continue;
        }
        let key = entry_key(entry.category, &entry.value);
        pending.retain(|(k, _)| *k != key);
        pending.push((key, entry));
    }
    // Keep the file's BOM and line endings.
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(text.len());
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        out.push('\u{feff}');
        text = rest;
    }
    for line in text.lines() {
        let listed = line
            .trim()
            .split_once(':')
            .filter(|_| !line.trim_start().starts_with('#'))
            .map(|(name, value)| {
                let name = name.trim();
                let category = if name.eq_ignore_ascii_case("keep") {
                    None
                } else {
                    parse_category(name)
                };
                (category, entry_key(category, value.trim()))
            });
        if let Some((category, key)) = listed
            && let Some(at) = pending.iter().position(|(k, _)| *k == key)
        {
            if pending[at].1.category == category {
                pending.remove(at);
            } else {
                continue;
            }
        }
        out.push_str(line);
        out.push_str(newline);
    }
    for (_, entry) in pending {
        out.push_str(&entry.line());
        out.push_str(newline);
    }
    out
}

/// True when `hit` was left as is because of a term to keep.
pub fn is_kept(hit: &Hit) -> bool {
    hit.confidence == Confidence::Low && hit.reason.as_deref() == Some(KEEP_REASON)
}

/// `text` under one normalization, with the byte offset in `text` of the
/// character each byte of the key comes from.
struct Normalized {
    key: String,
    origin: Vec<usize>,
}

fn normalize(text: &str, exact: bool) -> Normalized {
    let mut key = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len());
    let mut buf = [0; 4];
    for (offset, c) in text.char_indices() {
        if exact {
            key.push(c);
        } else if c.is_ascii() {
            if !c.is_ascii_whitespace() && c != '-' {
                key.push(c.to_ascii_lowercase());
            }
        } else {
            // Same result as the coherence key of the whole value: folding and
            // the filter work character by character.
            key.extend(
                fold(c.encode_utf8(&mut buf))
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '-'),
            );
        }
        origin.resize(key.len(), offset);
    }
    Normalized { key, origin }
}

/// Whole-word occurrences of each of `keys` (coherence keys) in `text`, as
/// `(index in keys, start, end)` byte spans of `text`, sorted by start. The
/// occurrences of one key do not overlap each other; those of different keys
/// may.
///
/// Uses Aho-Corasick (already a dependency of `regex`) over a normalized copy
/// of the text, so a list of thousands of terms is matched in one pass.
fn find_whole_words(text: &str, exact: bool, keys: &[&str]) -> Vec<(usize, usize, usize)> {
    let Ok(matcher) = AhoCorasick::new(keys) else {
        return Vec::new();
    };
    let norm = normalize(text, exact);
    let mut found = Vec::new();
    // End of the last accepted occurrence of each key.
    let mut resume = vec![0; keys.len()];
    for m in matcher.find_overlapping_iter(&norm.key) {
        let pattern = m.pattern().as_usize();
        let start = norm.origin[m.start()];
        let last = norm.origin[m.end() - 1];
        let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
        // The occurrence must start on a character of its own: not in the
        // middle of one whose folding gives several characters.
        let starts_char = m.start() == 0 || norm.origin[m.start() - 1] != start;
        let ends_char = norm.origin.get(m.end()).is_none_or(|&next| next != last);
        let word_before = text[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        let word_after = text[end..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric);
        if start < resume[pattern] || !starts_char || !ends_char || word_before || word_after {
            continue;
        }
        resume[pattern] = end;
        found.push((pattern, start, end));
    }
    found.sort_by_key(|&(pattern, start, end)| (start, end, pattern));
    found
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

    fn hit(text: &str, value: &str, rule_id: &'static str, category: Category) -> Hit {
        let start = text.find(value).unwrap();
        Hit {
            start,
            end: start + value.len(),
            value: value.to_owned(),
            rule_id,
            category,
            confidence: Confidence::Medium,
            reason: None,
        }
    }

    fn replaced(analysis: &Analysis) -> String {
        apply(analysis, &mut TokenMap::new()).unwrap().text
    }

    #[test]
    fn parses_entries_comments_blank_lines_and_a_bom() {
        let list = TermList::parse(
            "\u{feff}# Nemo terms\n\nperson: Ana Zorbaldo\n  ORGANIZATION : Proyecto Zafiro \nkeep: Camino Real\r\nsecret: ZX:ALPHA:7\n",
        )
        .unwrap();
        assert_eq!(list.protect.len(), 3);
        assert_eq!(list.keep.len(), 1);
        assert_eq!(list.protect[1].category, Category::Organization);
        // Only the first `:` separates: the value keeps the others.
        assert_eq!(list.protect[2].key, "ZX:ALPHA:7");
    }

    #[test]
    fn empty_and_comment_only_lists_are_valid() {
        assert!(TermList::parse("").unwrap().is_empty());
        assert!(TermList::parse("# nothing yet\n\n").unwrap().is_empty());
    }

    #[test]
    fn format_errors_give_the_line_and_never_the_value() {
        let cases = [
            (
                "person: Ana\nZorbaldo Quílez\n",
                TermListError::MissingColon { line: 2 },
            ),
            (
                "Zorbaldo Quílez: x\n",
                TermListError::UnknownCategory { line: 1 },
            ),
            ("# c\nperson:  - \n", TermListError::EmptyValue { line: 2 }),
            (
                "person: Ana Zorbaldo\norganization: ANA ZORBALDO\n",
                TermListError::CategoryConflict { line: 2, first: 1 },
            ),
            (
                "keep: Zorbaldo\nperson: zorbaldo\n",
                TermListError::ProtectAndKeep {
                    protect: 2,
                    keep: 1,
                },
            ),
            (
                "person: Zorbaldo\nkeep: Zorbaldo\n",
                TermListError::ProtectAndKeep {
                    protect: 1,
                    keep: 2,
                },
            ),
        ];
        for (text, expected) in cases {
            let err = TermList::parse(text).unwrap_err();
            assert_eq!(err, expected);
            let message = err.to_string();
            assert!(!message.contains("Zorbaldo"), "{message}");
            assert!(!message.contains("Quílez"), "{message}");
        }
    }

    #[test]
    fn a_repeated_line_with_the_same_category_is_ignored() {
        let list =
            TermList::parse("person: Ana Zorbaldo\nPerson: ana-zorbaldo\nkeep: X1\nkeep: x1\n")
                .unwrap();
        assert_eq!(list.protect.len(), 1);
        assert_eq!(list.keep.len(), 1);
    }

    #[test]
    fn rejects_lists_over_the_limits() {
        let big = "#".repeat(MAX_TERMS_BYTES + 1);
        assert_eq!(TermList::parse(&big), Err(TermListError::TooLarge));
        let many: String = (0..=MAX_TERMS).map(|i| format!("keep: t{i}\n")).collect();
        assert_eq!(TermList::parse(&many), Err(TermListError::TooManyTerms));
        let most: String = (0..MAX_TERMS).map(|i| format!("keep: t{i}\n")).collect();
        assert!(TermList::parse(&most).is_ok());
    }

    #[test]
    fn protects_every_whole_word_occurrence_in_every_file() {
        let list = TermList::parse("organization: Proyecto Zafiro\n").unwrap();
        let mut analyses = [
            analysis("El PROYECTO ZAFIRO y el proyecto-zafiro."),
            analysis("Proyecto Zafirol no cuenta. Ver Proyecto Zafiro."),
            analysis("Nada aquí."),
        ];
        let stats = list.apply_to(&mut analyses);
        assert_eq!(
            stats,
            TermStats {
                terms: 1,
                found: 1,
                replaced: 3,
                kept: 0
            }
        );
        assert_eq!(analyses[0].hits[0].rule_id, TERMS_RULE);
        assert_eq!(analyses[0].hits[0].confidence, Confidence::High);
        assert_eq!(replaced(&analyses[0]), "El [ORG_01] y el [ORG_01].");
        assert_eq!(
            replaced(&analyses[1]),
            "Proyecto Zafirol no cuenta. Ver [ORG_01]."
        );
    }

    #[test]
    fn matches_accents_and_does_not_match_inside_words() {
        let list = TermList::parse("person: Quílez\nperson: Ana\n").unwrap();
        let mut analyses = [analysis("Mariana, Anabel, QUILEZ y Ana. Pérezgil.")];
        list.apply_to(&mut analyses);
        let values: Vec<&str> = analyses[0].hits.iter().map(|h| h.value.as_str()).collect();
        assert_eq!(values, ["QUILEZ", "Ana"]);
    }

    #[test]
    fn secrets_are_compared_exactly() {
        let list = TermList::parse("secret: Hunter2\n").unwrap();
        let mut analyses = [analysis("Hunter2 hunter2 HUNTER2 Hun-ter2")];
        list.apply_to(&mut analyses);
        assert_eq!(analyses[0].hits.len(), 1);
        assert_eq!(
            replaced(&analyses[0]),
            "[SECRET_01] hunter2 HUNTER2 Hun-ter2"
        );
    }

    #[test]
    fn shares_the_token_of_the_automatic_detection_of_the_same_value() {
        let text = "Firma Ana Zorbaldo. Copia a ana zorbaldo.";
        let list = TermList::parse("person: Ana Zorbaldo\n").unwrap();
        let mut analyses = [analysis(text)];
        analyses[0]
            .hits
            .push(hit(text, "Ana Zorbaldo", "person_name", Category::Person));
        list.apply_to(&mut analyses);
        assert_eq!(
            replaced(&analyses[0]),
            "Firma [PERSON_01]. Copia a [PERSON_01]."
        );
    }

    #[test]
    fn a_term_to_protect_not_found_is_only_counted() {
        let list = TermList::parse("person: Ana Zorbaldo\nperson: Quílez\n").unwrap();
        let mut analyses = [analysis("Firma Quílez.")];
        let stats = list.apply_to(&mut analyses);
        assert_eq!((stats.terms, stats.found, stats.not_found()), (2, 1, 1));
    }

    #[test]
    fn keep_leaves_as_is_a_detection_inside_the_term_only() {
        let text = "Vive en Camino Real. Dirección: Calle Camino Real 5.";
        let list = TermList::parse("keep: Camino Real\n").unwrap();
        let mut analyses = [analysis(text)];
        analyses[0]
            .hits
            .push(hit(text, "Camino Real", "person_name", Category::Person));
        analyses[0].hits.push(hit(
            text,
            "Calle Camino Real 5",
            "address",
            Category::Contact,
        ));
        let stats = list.apply_to(&mut analyses);
        assert_eq!(stats.kept, 1);
        assert!(is_kept(&analyses[0].hits[0]));
        assert!(!is_kept(&analyses[0].hits[1]));
        assert_eq!(
            replaced(&analyses[0]),
            "Vive en Camino Real. Dirección: [ADDRESS_01]."
        );
    }

    #[test]
    fn keep_never_drops_list_or_manual_hits() {
        let text = "El Proyecto Zafiro de Quílez.";
        let list =
            TermList::parse("organization: Zafiro\nkeep: Proyecto Zafiro de Quílez\n").unwrap();
        let mut analyses = [analysis(text)];
        analyses[0]
            .hits
            .push(hit(text, "Quílez", MANUAL_RULE, Category::Person));
        let stats = list.apply_to(&mut analyses);
        assert_eq!(stats.kept, 0);
        assert_eq!(
            replaced(&analyses[0]),
            "El Proyecto [ORG_01] de [PERSON_01]."
        );
    }

    #[test]
    fn stats_reflect_the_analyses_as_they_are_now() {
        let text = "Ana Zorbaldo y Camino Real.";
        let list =
            TermList::parse("person: Ana Zorbaldo\nperson: Quílez\nkeep: Camino Real\n").unwrap();
        let mut analyses = [analysis(text)];
        analyses[0]
            .hits
            .push(hit(text, "Camino Real", "person_name", Category::Person));
        let applied = list.apply_to(&mut analyses);
        assert_eq!(list.stats(&analyses), applied);
        // Undoing the list hit in a review drops it.
        analyses[0].hits.retain(|h| h.rule_id != TERMS_RULE);
        let now = list.stats(&analyses);
        assert_eq!((now.found, now.replaced, now.kept), (0, 0, 1));
    }

    #[test]
    fn folding_into_several_characters_never_splits_a_match() {
        // `İ` lowercases to `i` plus a combining dot: the term `I` must not
        // match its first half.
        let list = TermList::parse("identity: I\n").unwrap();
        let mut analyses = [analysis("İ y I.")];
        list.apply_to(&mut analyses);
        let values: Vec<&str> = analyses[0].hits.iter().map(|h| h.value.as_str()).collect();
        assert_eq!(values, ["I"]);
    }

    #[test]
    fn add_entries_appends_moves_and_never_duplicates() {
        let text = "# Mine\nperson: Ana Zorbaldo\nkeep: Camino Real\norganization: Zafiro\n";
        let entries = [
            TermEntry {
                category: Some(Category::Person),
                value: "ANA ZORBALDO".to_owned(),
            },
            TermEntry {
                category: Some(Category::Person),
                value: "Camino\nReal".to_owned(),
            },
            TermEntry {
                category: None,
                value: "Zafiro".to_owned(),
            },
            TermEntry {
                category: Some(Category::Secret),
                value: "ZX:7".to_owned(),
            },
            TermEntry {
                category: None,
                value: " - ".to_owned(),
            },
        ];
        let updated = add_entries(text, &entries);
        assert_eq!(
            updated,
            "# Mine\nperson: Ana Zorbaldo\nperson: Camino Real\nkeep: Zafiro\nsecret: ZX:7\n"
        );
        assert!(TermList::parse(&updated).is_ok());
    }

    #[test]
    fn secrets_that_differ_only_in_case_or_spaces_are_two_terms() {
        let list = TermList::parse("secret: ABC\nsecret: abc\nsecret: a bc\n").unwrap();
        assert_eq!(list.protect.len(), 3);
        let mut analyses = [analysis("ABC abc a bc")];
        let stats = list.apply_to(&mut analyses);
        assert_eq!((stats.found, stats.replaced), (3, 3));
        assert_eq!(
            replaced(&analyses[0]),
            "[SECRET_01] [SECRET_02] [SECRET_03]"
        );
        let added = add_entries(
            "secret: Ab C\n",
            &[TermEntry {
                category: Some(Category::Secret),
                value: "AbC".to_owned(),
            }],
        );
        assert_eq!(added, "secret: Ab C\nsecret: AbC\n");
    }

    #[test]
    fn add_entries_keeps_the_bom_and_crlf_line_endings() {
        let added = add_entries(
            "\u{feff}# note: Ana\r\nperson: Ana\r\nkeep: X",
            &[TermEntry {
                category: None,
                value: "Ana".to_owned(),
            }],
        );
        assert_eq!(added, "\u{feff}# note: Ana\r\nkeep: X\r\nkeep: Ana\r\n");
    }

    #[test]
    fn add_entries_creates_a_list_from_nothing() {
        let entries = [TermEntry {
            category: None,
            value: "Camino Real".to_owned(),
        }];
        assert_eq!(add_entries("", &entries), "keep: Camino Real\n");
        assert_eq!(
            add_entries("keep: x1", &entries),
            "keep: x1\nkeep: Camino Real\n"
        );
        assert!(!format!("{:?}", entries[0]).contains("Camino"));
    }

    #[test]
    fn debug_never_prints_values() {
        let list = TermList::parse("person: Ana Zorbaldo\n").unwrap();
        assert!(!format!("{list:?}").contains("zorbaldo"));
    }

    #[test]
    fn public_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<TermList>();
        assert_send::<TermStats>();
        assert_send::<TermListError>();
    }
}
