//! Person name detection by dictionary and context.
//!
//! A candidate is a sequence of 1 to 5 capitalized words (lowercase particles
//! such as `de`, `la` or `i` may join them). It is scored:
//! - +2 if a word is a known given name;
//! - +2 if another word is a known surname;
//! - +3 if a title (`Sr.`, `Dra.`…) precedes it;
//! - +3 if a label (`paciente:`, `firmado por`…) precedes it.
//!
//! Candidates scoring 0 are ignored. Below [`NAME_THRESHOLD`] they are
//! uncertain (`Low`, never replaced); from it on they are `Medium`. A run of
//! more than 5 name words is split at its conjunctions (`y`, `i`), and so is a
//! conjunction followed by a given name; what is still too long is reported as
//! uncertain rather than dropped.

use std::collections::HashSet;

use regex::Regex;

use super::{Category, Confidence, DetectError, Hit};
use crate::text::fold;

/// Minimum score for a name to be replaced.
pub const NAME_THRESHOLD: u8 = 4;

pub(super) const RULE_ID: &str = "person_name";

const MAX_NAME_WORDS: usize = 5;
const GIVEN_NAME_POINTS: u8 = 2;
const SURNAME_POINTS: u8 = 2;
const TITLE_POINTS: u8 = 3;
const LABEL_POINTS: u8 = 3;
/// How many characters before a name are searched for a label.
const LABEL_WINDOW_CHARS: usize = 40;

const GIVEN_NAMES: &str = include_str!("../../data/given_names.txt");
const SURNAMES: &str = include_str!("../../data/surnames.txt");
const COMMON_WORDS: &str = include_str!("../../data/common_words.txt");

/// Lowercase (or, in uppercase text, uppercase) words allowed inside a name:
/// `María de la Cruz`, `MARÍA DE LA CRUZ`, `Puig i Ferrer`.
const PARTICLES: &[&str] = &["de", "del", "la", "las", "los", "y", "i"];
/// Particles that may also join two different names: `Juan Pérez y Ana López`.
const CONJUNCTIONS: &[&str] = &["y", "i"];
/// Folded titles. They add points but are never part of the name.
const TITLES: &[&str] = &[
    "sr", "sra", "srta", "d", "dna", "dª", "dr", "dra", "don", "dona",
];

/// A word: letters, optionally joined by an apostrophe, middle dot or hyphen.
const WORD_PATTERN: &str = r"\p{L}(?:[\p{L}\p{M}]|['’·-]\p{L})*";
const LABEL_PATTERN: &str = r"(?i)\b(?:paciente|pacient|titular|firmad[oa]\s+por|firmat\s+per|signat\s+per|nombre(?:\s+y\s+apellidos)?|nom(?:\s+i\s+cognoms)?|apellidos|cognoms|demandante|demandad[oa]|testigo|representante|otorgante|interesad[oa]|solicitante|sol·licitant|beneficiari[oa]|atendid[oa]\s+por|at[eè]s[a]?\s+per)\s*:?\s*$";

pub(super) struct NameDetector {
    word: Regex,
    label: Regex,
    given_names: HashSet<String>,
    surnames: HashSet<String>,
    common_words: HashSet<String>,
}

/// A run of name words, possibly joined by conjunctions.
struct Sequence {
    words: Vec<usize>,
    /// Positions in `words` reached through a conjunction.
    conjunctions: Vec<usize>,
}

impl Sequence {
    /// Splits the run into names at the conjunctions for which `splits`
    /// returns `true`.
    fn pieces(&self, splits: impl Fn(usize) -> bool) -> Vec<&[usize]> {
        let mut pieces = Vec::new();
        let mut start = 0;
        for &split in self.conjunctions.iter().filter(|&&c| splits(c)) {
            pieces.push(&self.words[start..split]);
            start = split;
        }
        pieces.push(&self.words[start..]);
        pieces
    }
}

struct Token<'t> {
    start: usize,
    end: usize,
    text: &'t str,
    folded: String,
}

impl NameDetector {
    pub(super) fn new() -> Result<Self, DetectError> {
        let compile = |pattern| {
            Regex::new(pattern).map_err(|source| DetectError::InvalidPattern {
                rule_id: RULE_ID,
                source: Box::new(source),
            })
        };
        Ok(Self {
            word: compile(WORD_PATTERN)?,
            label: compile(LABEL_PATTERN)?,
            given_names: load_list(GIVEN_NAMES),
            surnames: load_list(SURNAMES),
            common_words: load_list(COMMON_WORDS),
        })
    }

    pub(super) fn detect(&self, text: &str) -> Vec<Hit> {
        let tokens: Vec<Token<'_>> = self
            .word
            .find_iter(text)
            .map(|m| Token {
                start: m.start(),
                end: m.end(),
                text: m.as_str(),
                folded: fold(m.as_str()),
            })
            .collect();

        let mut hits = Vec::new();
        let mut i = 0;
        while i < tokens.len() {
            if !self.is_name_word(&tokens[i]) {
                i += 1;
                continue;
            }
            let sequence = self.extend_sequence(text, &tokens, i);
            let last = sequence.words[sequence.words.len() - 1];
            // A label before the first name also applies to the names
            // coordinated with it: "Paciente: Juan Pérez y Ana López".
            let mut first_has_label = false;
            // A conjunction starts a new name when a given name follows it
            // ("Laura García y Juan Pérez"), but not before a surname ("Puig i
            // Ferrer"). A single last word that is also a surname is the second
            // surname, not a new person ("Puig i Martí"). Runs too long for one
            // name split at every conjunction.
            let too_long = sequence.words.len() > MAX_NAME_WORDS;
            let pieces = sequence.pieces(|position| {
                let word = &tokens[sequence.words[position]].folded;
                let is_last = position + 1 == sequence.words.len();
                too_long || (self.given_names.contains(word) && !(is_last && self.is_surname(word)))
            });
            for (n, piece) in pieces.into_iter().enumerate() {
                let (piece, trimmed) = self.trim_leading(text, &tokens, piece);
                if let (Some(&a), Some(&b)) = (trimmed.first(), trimmed.last()) {
                    hits.push(uncertain_person(text, &tokens[a], &tokens[b]));
                }
                if let Some((hit, has_label)) =
                    self.score(text, &tokens, piece, n > 0 && first_has_label)
                {
                    hits.push(hit);
                    if n == 0 {
                        first_has_label = has_label;
                    }
                }
            }
            i = last + 1;
        }
        hits
    }

    /// The name words of the sequence that starts at `first`.
    fn extend_sequence(&self, text: &str, tokens: &[Token<'_>], first: usize) -> Sequence {
        let mut sequence = Sequence {
            words: vec![first],
            conjunctions: Vec::new(),
        };
        let mut current = first;
        loop {
            let mut next = current + 1;
            let mut via_conjunction = false;
            while next < tokens.len()
                && PARTICLES.contains(&tokens[next].folded.as_str())
                && is_space_gap(text, &tokens[next - 1], &tokens[next])
            {
                via_conjunction |= CONJUNCTIONS.contains(&tokens[next].folded.as_str());
                next += 1;
            }
            if next < tokens.len()
                && is_space_gap(text, &tokens[next - 1], &tokens[next])
                && self.is_name_word(&tokens[next])
            {
                if via_conjunction {
                    sequence.conjunctions.push(sequence.words.len());
                }
                sequence.words.push(next);
                current = next;
            } else {
                return sequence;
            }
        }
    }

    /// Splits off leading words that are probably not part of the name: in
    /// "Llamó Juan Pérez" the name starts at "Juan". Returns `(name, trimmed)`.
    ///
    /// Only words at the start of a sentence are trimmed, only when they are in
    /// neither dictionary and a given name follows, and never after a title or a
    /// label: "Paciente: Oksana María López" keeps "Oksana". The caller reports
    /// trimmed words as uncertain so they are never silently dropped.
    fn trim_leading<'w>(
        &self,
        text: &str,
        tokens: &[Token<'_>],
        words: &'w [usize],
    ) -> (&'w [usize], &'w [usize]) {
        let first = &tokens[words[0]];
        if !is_sentence_start(text, first.start)
            || self.title_before(text, tokens, words[0]).is_some()
            || self.label.is_match(window_before(text, first.start))
        {
            return (words, &[]);
        }
        let mut cut = 0;
        while cut < words.len() {
            let word = &tokens[words[cut]].folded;
            let known = self.given_names.contains(word) || self.surnames.contains(word);
            let given_follows = words[cut + 1..]
                .iter()
                .any(|w| self.given_names.contains(&tokens[*w].folded));
            if known || !given_follows {
                break;
            }
            cut += 1;
        }
        (&words[cut..], &words[..cut])
    }

    /// The title token right before `word`, if any: "Sr." in "Sr. Pérez".
    fn title_before<'a, 't>(
        &self,
        text: &str,
        tokens: &'a [Token<'t>],
        word: usize,
    ) -> Option<&'a Token<'t>> {
        word.checked_sub(1)
            .map(|t| &tokens[t])
            .filter(|t| TITLES.contains(&t.folded.as_str()) && is_title_gap(text, t, &tokens[word]))
    }

    /// Scores a candidate. Returns the hit and whether a label preceded it.
    fn score(
        &self,
        text: &str,
        tokens: &[Token<'_>],
        words: &[usize],
        inherited_label: bool,
    ) -> Option<(Hit, bool)> {
        let first = &tokens[words[0]];
        let last = &tokens[words[words.len() - 1]];

        let given: Vec<usize> = words
            .iter()
            .copied()
            .filter(|&w| self.given_names.contains(&tokens[w].folded))
            .collect();
        let surnames: Vec<usize> = words
            .iter()
            .copied()
            .filter(|&w| self.is_surname(&tokens[w].folded))
            .collect();
        // A single word can count as a given name or a surname, never both.
        let both = given.iter().any(|g| surnames.iter().any(|s| s != g));
        let dictionary = if both {
            GIVEN_NAME_POINTS + SURNAME_POINTS
        } else if !given.is_empty() {
            GIVEN_NAME_POINTS
        } else if !surnames.is_empty() {
            SURNAME_POINTS
        } else {
            0
        };

        let title = self.title_before(text, tokens, words[0]);
        let label_end = title.map_or(first.start, |t| t.start);
        let has_label = inherited_label || self.label.is_match(window_before(text, label_end));

        let score = dictionary
            + if title.is_some() { TITLE_POINTS } else { 0 }
            + if has_label { LABEL_POINTS } else { 0 };
        if score == 0 {
            return None;
        }
        // Too long to be a single name: report it for review, never drop it.
        let too_long = words.len() > MAX_NAME_WORDS;
        let (confidence, reason) = if too_long {
            (
                Confidence::Low,
                Some("too many words for one name".to_owned()),
            )
        } else if score < NAME_THRESHOLD {
            let context = if title.is_none() && !has_label {
                ", no title or label"
            } else {
                ""
            };
            (
                Confidence::Low,
                Some(format!("low score: {score}/{NAME_THRESHOLD}{context}")),
            )
        } else {
            (Confidence::Medium, None)
        };
        let hit = Hit {
            start: first.start,
            end: last.end,
            value: text[first.start..last.end].to_owned(),
            rule_id: RULE_ID,
            category: Category::Person,
            confidence,
            reason,
        };
        Some((hit, has_label))
    }

    /// A known surname, or a hyphenated word whose parts all are:
    /// `Pérez-Gómez`. `folded` is the [`fold`]ed word.
    fn is_surname(&self, folded: &str) -> bool {
        self.surnames.contains(folded)
            || (folded.contains('-')
                && folded
                    .split('-')
                    .all(|part| !part.is_empty() && self.surnames.contains(part)))
    }

    /// Capitalized, at least two letters, and neither a common word nor a title.
    fn is_name_word(&self, token: &Token<'_>) -> bool {
        token.text.chars().next().is_some_and(char::is_uppercase)
            && token.text.chars().count() >= 2
            && !self.common_words.contains(&token.folded)
            && !TITLES.contains(&token.folded.as_str())
    }
}

/// An uncertain person hit from `first` to `last`, both included.
fn uncertain_person(text: &str, first: &Token<'_>, last: &Token<'_>) -> Hit {
    Hit {
        start: first.start,
        end: last.end,
        value: text[first.start..last.end].to_owned(),
        rule_id: RULE_ID,
        category: Category::Person,
        confidence: Confidence::Low,
        reason: Some("left out of the name that follows it".to_owned()),
    }
}

/// True at the start of the text, a line or a sentence (after `.`, `!` or `?`).
fn is_sentence_start(text: &str, position: usize) -> bool {
    let before = text[..position].trim_end_matches([' ', '\t']);
    before.is_empty() || before.ends_with(['.', '!', '?', '\n', '\r'])
}

/// Parses a data file: one entry per line, `#` comments and blank lines ignored.
pub(super) fn load_list(data: &str) -> HashSet<String> {
    data.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(fold)
        .collect()
}

/// True when only spaces or tabs separate the two tokens.
fn is_space_gap(text: &str, a: &Token<'_>, b: &Token<'_>) -> bool {
    let gap = &text[a.end..b.start];
    !gap.is_empty() && gap.chars().all(is_horizontal_space)
}

/// A space, a tab or another horizontal Unicode space (non-breaking, narrow
/// non-breaking, en/em spaces…). The text itself is never normalized, so
/// offsets stay byte-correct.
fn is_horizontal_space(c: char) -> bool {
    c == '\t'
        || (c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ))
}

/// True for `Sr. Pérez`, `Sr.Pérez` and `Don Juan`.
fn is_title_gap(text: &str, title: &Token<'_>, name: &Token<'_>) -> bool {
    let gap = &text[title.end..name.start];
    let rest = gap.strip_prefix('.').unwrap_or(gap);
    (gap.starts_with('.') || !rest.is_empty()) && rest.chars().all(is_horizontal_space)
}

/// The last [`LABEL_WINDOW_CHARS`] characters before `end`.
fn window_before(text: &str, end: usize) -> &str {
    let prefix = &text[..end];
    let start = prefix
        .char_indices()
        .rev()
        .nth(LABEL_WINDOW_CHARS - 1)
        .map_or(0, |(i, _)| i);
    &prefix[start..]
}
