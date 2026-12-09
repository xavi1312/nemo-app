//! Per-value review: what an interface shows between `analyze_plan` and
//! `apply_plan`.
//!
//! A *value* is the set of detections that end up under the same token: the
//! same token kind and the same coherence key (case, accents, spaces and
//! hyphens ignored, except for secrets and user names). The reviewer decides
//! once per value, never per occurrence.
//!
//! The functions work on the analyses of a run as a plain `[Analysis]` (see
//! [`crate::ready_analyses`]); an occurrence's `analysis` is the position in
//! that slice. Detections are taken after overlap resolution, exactly as
//! [`crate::apply`] sees them.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::detect::{Category, Confidence, Hit, resolve_overlaps};
use crate::substitute::{Analysis, TokenMap, coherence_key, token_kind};

/// Identifies a value within one set of analyses. Opaque: it only works as a
/// key, and the same value gets the same id in every call.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId {
    kind: &'static str,
    key: String,
}

impl fmt::Debug for ValueId {
    // The key derives from the detected value, so it is never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ValueId({})", self.kind)
    }
}

/// One occurrence of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// Position in the slice of analyses given to [`review_values`].
    pub analysis: usize,
    /// Byte offsets in the analysis text, after overlap resolution.
    pub start: usize,
    pub end: usize,
    pub confidence: Confidence,
}

/// A distinct value found in the analyses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewValue {
    pub id: ValueId,
    /// The first form seen, in file then offset order.
    pub value: String,
    /// Category of the first occurrence.
    pub category: Category,
    /// The highest confidence among the occurrences.
    pub confidence: Confidence,
    /// Why the first uncertain occurrence was not replaced.
    pub reason: Option<String>,
    /// Every occurrence, in file then offset order.
    pub occurrences: Vec<Location>,
}

impl ReviewValue {
    pub fn occurrence_count(&self) -> usize {
        self.occurrences.len()
    }

    /// Number of analyses (files) the value appears in.
    pub fn file_count(&self) -> usize {
        let mut files: Vec<usize> = self.occurrences.iter().map(|o| o.analysis).collect();
        files.dedup(); // occurrences are in file order
        files.len()
    }
}

/// What to do with a value.
///
/// - `Replace`: every occurrence is replaced, including uncertain ones.
/// - `Leave`: the occurrences are left as detected: replaceable ones are
///   still replaced and uncertain ones stay in the text, listed in the
///   report as uncertain, exactly as in a run without review.
/// - `Discard`: every occurrence is dropped: nothing is replaced and nothing
///   is listed as uncertain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Replace,
    Leave,
    Discard,
}

/// The decision for a value when the user does not touch it: `Replace` when
/// it is replaced by default, `Leave` when it is uncertain.
pub fn default_decision(value: &ReviewValue) -> Decision {
    if replaced_by_default(value) {
        Decision::Replace
    } else {
        Decision::Leave
    }
}

/// True when a run without review replaces the value: its highest confidence
/// is above `Low`. Occurrences detected with `Low` confidence alone stay in a
/// run without review; see [`commit_decisions`].
pub fn replaced_by_default(value: &ReviewValue) -> bool {
    value.confidence > Confidence::Low
}

fn id_of(hit: &Hit, text: &str) -> ValueId {
    let kind = token_kind(hit);
    ValueId {
        kind,
        key: coherence_key(kind, &text[hit.start..hit.end]),
    }
}

/// Groups the detections of `analyses` per value. Low confidence values come
/// first, then medium, then high; within a group by category, then value.
/// Deterministic.
pub fn review_values(analyses: &[Analysis]) -> Vec<ReviewValue> {
    let mut by_id: HashMap<ValueId, ReviewValue> = HashMap::new();
    for (index, analysis) in analyses.iter().enumerate() {
        let text = analysis.text.as_str();
        for hit in resolve_overlaps(text, analysis.hits.clone()) {
            let location = Location {
                analysis: index,
                start: hit.start,
                end: hit.end,
                confidence: hit.confidence,
            };
            let id = id_of(&hit, text);
            let entry = by_id.entry(id.clone()).or_insert_with(|| ReviewValue {
                id,
                value: text[hit.start..hit.end].to_owned(),
                category: hit.category,
                confidence: hit.confidence,
                reason: None,
                occurrences: Vec::new(),
            });
            entry.confidence = entry.confidence.max(hit.confidence);
            if entry.reason.is_none() && hit.confidence == Confidence::Low {
                entry.reason = hit.reason.clone();
            }
            entry.occurrences.push(location);
        }
    }
    let mut values: Vec<ReviewValue> = by_id.into_values().collect();
    values.sort_by(|a, b| {
        (a.confidence, a.category, &a.value, &a.id).cmp(&(
            b.confidence,
            b.category,
            &b.value,
            &b.id,
        ))
    });
    values
}

/// Confidence a hit has once `decision` is applied, or `None` when it is
/// dropped. No decision leaves the hit as detected.
fn decided(confidence: Confidence, decision: Option<Decision>) -> Option<Confidence> {
    match decision {
        Some(Decision::Replace) => Some(confidence.max(Confidence::High)),
        Some(Decision::Discard) => None,
        Some(Decision::Leave) | None => Some(confidence),
    }
}

/// Applies the decisions to `analyses`, so that [`crate::apply`] does what
/// the user chose. `decision` returns `None` for a value the user did not
/// decide on: each of its occurrences stays as detected, so a value found
/// with mixed confidences keeps its uncertain occurrences. Pass
/// [`default_decision`] instead to treat the value as a whole, as the review
/// shows it. Hits are replaced by their overlap-resolved
/// version.
pub fn commit_decisions(
    analyses: &mut [Analysis],
    decision: &dyn Fn(&ValueId) -> Option<Decision>,
) {
    for analysis in analyses.iter_mut() {
        let text = analysis.text.as_str();
        let hits = resolve_overlaps(text, std::mem::take(&mut analysis.hits));
        analysis.hits = hits
            .into_iter()
            .filter_map(|mut hit| {
                let confidence = decided(hit.confidence, decision(&id_of(&hit, text)))?;
                if confidence != hit.confidence {
                    hit.confidence = confidence;
                    hit.reason = None;
                }
                Some(hit)
            })
            .collect();
    }
}

/// The token each value will receive if the decisions are committed and the
/// analyses applied, in order, with `map` as the starting map. Values that
/// will not be replaced have no entry. `map` is not modified.
pub fn preview_tokens(
    analyses: &[Analysis],
    map: &TokenMap,
    decision: &dyn Fn(&ValueId) -> Option<Decision>,
) -> BTreeMap<ValueId, String> {
    let mut map = map.clone();
    let mut tokens = BTreeMap::new();
    for analysis in analyses {
        let text = analysis.text.as_str();
        for hit in resolve_overlaps(text, analysis.hits.clone()) {
            let id = id_of(&hit, text);
            match decided(hit.confidence, decision(&id)) {
                Some(c) if c > Confidence::Low => {
                    let token = map.token_for(id.kind, hit.category, &text[hit.start..hit.end]);
                    tokens.entry(id).or_insert(token);
                }
                _ => {}
            }
        }
    }
    tokens
}
