//! Review state between analyzing and applying: per-value decisions, the
//! value list grouped by confidence, the text preview and values added by
//! hand. Pure logic, without any Slint type, so it can be tested.
//!
//! Detected values live only here, in memory. The state is dropped when the
//! run is applied or the window closes (SPEC «Privacidad de los valores»).

use std::collections::BTreeMap;
use std::fmt::Write;

use nemo_core::review::{
    Decision, ReviewValue, ValueId, commit_decisions, default_decision, preview_tokens,
    review_values,
};
use nemo_core::{Analysis, Category, Confidence, ManualHitError, Occurrences, TokenMap};

/// Every category, in the order the UI numbers them (`AppState.category-names`).
pub const CATEGORIES: [Category; 10] = [
    Category::Identity,
    Category::Contact,
    Category::Financial,
    Category::Person,
    Category::Organization,
    Category::Health,
    Category::Legal,
    Category::Secret,
    Category::Technical,
    Category::Location,
];

/// Lines of text shown around the current occurrence in the preview.
const PREVIEW_LINES: usize = 40;

pub fn category_index(category: Category) -> usize {
    CATEGORIES.iter().position(|c| *c == category).unwrap_or(0)
}

/// 0 uncertain, 1 medium, 2 high.
fn level(confidence: Confidence) -> usize {
    match confidence {
        Confidence::Low => 0,
        Confidence::Medium => 1,
        Confidence::High => 2,
    }
}

/// One row of the value list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub id: usize,
    pub value: String,
    pub category: usize,
    pub token: String,
    pub occurrences: usize,
    pub files: usize,
    pub reason: String,
    pub level: usize,
    pub replaced: bool,
    pub selected: bool,
}

/// A group of the value list: uncertain, medium or high.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    pub level: usize,
    /// Values in the group; for the uncertain group, those still undecided.
    pub count: usize,
    pub collapsed: bool,
    /// Category the bulk action accepts, with how many values it accepts.
    pub bulk: Option<(usize, usize)>,
    pub rows: Vec<RowView>,
}

/// The extracted text around the current occurrence of the selected value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// Index of the analysis (among the ready ones) shown.
    pub analysis: usize,
    /// Byte offset in the analysis text where `plain` starts.
    pub offset: usize,
    pub plain: String,
    /// `plain` as Markdown, with every detection colored.
    pub markdown: String,
    /// `plain` as it will be written: every replaced value shows its token,
    /// colored the same way; values left as they are keep their text.
    pub result: String,
    pub value: String,
    /// 1-based position of the occurrence among the value's occurrences.
    pub index: usize,
    pub total: usize,
}

pub struct ReviewState {
    analyses: Vec<Analysis>,
    values: Vec<ReviewValue>,
    decisions: BTreeMap<ValueId, Decision>,
    tokens: BTreeMap<ValueId, String>,
    map: TokenMap,
    collapsed: [bool; 3],
    selected: Option<usize>,
    occurrence: usize,
}

impl ReviewState {
    /// `analyses` are the ready analyses of a run; `map` is the token map the
    /// run will apply with (empty, or the loaded pseudonymize map).
    pub fn new(analyses: Vec<Analysis>, map: TokenMap) -> Self {
        let mut state = Self {
            analyses,
            values: Vec::new(),
            decisions: BTreeMap::new(),
            tokens: BTreeMap::new(),
            map,
            // High values are folded by default (SPEC «Revisión»).
            collapsed: [false, false, true],
            selected: None,
            occurrence: 0,
        };
        state.refresh();
        state.selected = (!state.values.is_empty()).then_some(0);
        state
    }

    fn refresh(&mut self) {
        // Keep the selected value and the occurrence on screen by identity:
        // adding a value by hand can shift both positions.
        let selected = self.selected_value().map(|v| v.id.clone());
        let shown = self
            .selected_value()
            .and_then(|v| v.occurrences.get(self.occurrence))
            .map(|o| (o.analysis, o.start));
        self.values = review_values(&self.analyses);
        self.selected = selected.and_then(|id| self.values.iter().position(|v| v.id == id));
        self.occurrence = self
            .selected_value()
            .and_then(|v| {
                v.occurrences
                    .iter()
                    .position(|o| Some((o.analysis, o.start)) == shown)
            })
            .unwrap_or(0);
        let decisions = &self.decisions;
        let values = &self.values;
        self.tokens = preview_tokens(&self.analyses, &self.map, &|id| {
            decision_of(decisions, values, id)
        });
    }

    pub fn values(&self) -> &[ReviewValue] {
        &self.values
    }

    pub fn file_count(&self) -> usize {
        self.analyses.len()
    }

    fn selected_value(&self) -> Option<&ReviewValue> {
        self.values.get(self.selected?)
    }

    /// The decision for the value at `index`; `None` when the index is out
    /// of range, for example a stale row of the UI.
    pub fn decision(&self, index: usize) -> Option<Decision> {
        self.values.get(index).map(|value| self.decision_for(value))
    }

    fn decision_for(&self, value: &ReviewValue) -> Decision {
        self.decisions
            .get(&value.id)
            .copied()
            .unwrap_or_else(|| default_decision(value))
    }

    pub fn is_replaced(&self, index: usize) -> bool {
        self.decision(index) == Some(Decision::Replace)
    }

    /// Accepts or leaves an uncertain value; discards or restores any other.
    pub fn toggle(&mut self, index: usize) {
        let Some(value) = self.values.get(index) else {
            return;
        };
        let next = match (value.confidence, self.decision_for(value)) {
            (Confidence::Low, Decision::Replace) => Decision::Leave,
            (Confidence::Low, _) => Decision::Replace,
            (_, Decision::Replace) => Decision::Discard,
            (_, _) => Decision::Replace,
        };
        self.decisions.insert(value.id.clone(), next);
        self.refresh();
    }

    /// Accepts every uncertain value of `category` that matches `search`,
    /// the same values the bulk action counts in [`Self::groups`].
    pub fn accept_all(&mut self, category: usize, search: &str) {
        let search = search.trim().to_lowercase();
        let ids: Vec<ValueId> = self
            .values
            .iter()
            .filter(|v| {
                v.confidence == Confidence::Low
                    && category_index(v.category) == category
                    && matches_search(&v.value, &search)
            })
            .map(|v| v.id.clone())
            .collect();
        for id in ids {
            self.decisions.insert(id, Decision::Replace);
        }
        self.refresh();
    }

    pub fn toggle_group(&mut self, level: usize) {
        if let Some(collapsed) = self.collapsed.get_mut(level) {
            *collapsed = !*collapsed;
        }
    }

    /// Uncertain values that will stay in the text.
    pub fn pending(&self) -> usize {
        (0..self.values.len())
            .filter(|&i| self.values[i].confidence == Confidence::Low && !self.is_replaced(i))
            .count()
    }

    /// Medium or high values the user discarded.
    pub fn discarded(&self) -> usize {
        (0..self.values.len())
            .filter(|&i| self.decision(i) == Some(Decision::Discard))
            .count()
    }

    /// Values per category index.
    pub fn category_counts(&self) -> Vec<(usize, usize)> {
        let mut counts = BTreeMap::new();
        for value in &self.values {
            *counts.entry(category_index(value.category)).or_insert(0) += 1;
        }
        counts.into_iter().collect()
    }

    /// The value list, filtered by category and by a case-insensitive search.
    pub fn groups(&self, category: Option<usize>, search: &str) -> Vec<GroupView> {
        let search = search.trim().to_lowercase();
        let mut groups: Vec<GroupView> = (0..3)
            .map(|level| GroupView {
                level,
                count: 0,
                collapsed: self.collapsed[level],
                bulk: None,
                rows: Vec::new(),
            })
            .collect();
        let mut bulk: BTreeMap<usize, usize> = BTreeMap::new();
        for (i, value) in self.values.iter().enumerate() {
            let level = level(value.confidence);
            let replaced = self.is_replaced(i);
            let cat = category_index(value.category);
            let found = matches_search(&value.value, &search);
            if level == 0 && !replaced {
                groups[0].count += 1;
                // The bulk action only takes values the search shows.
                if found {
                    *bulk.entry(cat).or_insert(0) += 1;
                }
            } else if level > 0 {
                groups[level].count += 1;
            }
            if !(found && category.is_none_or(|c| c == cat)) {
                continue;
            }
            groups[level].rows.push(RowView {
                id: i,
                value: value.value.clone(),
                category: cat,
                token: self.tokens.get(&value.id).cloned().unwrap_or_default(),
                occurrences: value.occurrence_count(),
                files: value.file_count(),
                reason: value.reason.clone().unwrap_or_default(),
                level,
                replaced,
                selected: self.selected == Some(i),
            });
        }
        // The bulk action accepts the filtered category, or else the one with
        // the most undecided values.
        groups[0].bulk = match category {
            Some(c) => bulk.get(&c).map(|n| (c, *n)),
            None => bulk
                .iter()
                .max_by_key(|(c, n)| (**n, std::cmp::Reverse(**c)))
                .map(|(c, n)| (*c, *n)),
        };
        groups.retain(|g| !g.rows.is_empty());
        groups
    }

    pub fn select(&mut self, index: usize) {
        if index < self.values.len() {
            self.selected = Some(index);
            self.occurrence = 0;
        }
    }

    /// Moves to the next (`step` 1) or previous (`step` -1) occurrence.
    pub fn step_occurrence(&mut self, step: isize) {
        if let Some(value) = self.selected_value() {
            let total = value.occurrences.len() as isize;
            if total > 0 {
                self.occurrence = (self.occurrence as isize + step).rem_euclid(total) as usize;
            }
        }
    }

    pub fn preview(&self) -> Option<Preview> {
        let value = self.selected_value()?;
        let location = value.occurrences.get(self.occurrence)?;
        let text = &self.analyses.get(location.analysis)?.text;
        let (start, end) = line_window(text, location.start, PREVIEW_LINES);
        let mut spans: Vec<(usize, usize, usize)> = self
            .values
            .iter()
            .enumerate()
            .flat_map(|(i, v)| {
                v.occurrences
                    .iter()
                    .filter(|o| o.analysis == location.analysis && o.start >= start && o.end <= end)
                    .map(move |o| (o.start, o.end, i))
            })
            .collect();
        spans.sort_unstable();
        let mut markdown = String::new();
        let mut result = String::new();
        let mut cursor = start;
        for (s, e, i) in spans {
            if s < cursor {
                continue;
            }
            push_escaped(&mut markdown, &text[cursor..s]);
            push_escaped(&mut result, &text[cursor..s]);
            let shown = &self.values[i];
            let token = self
                .tokens
                .get(&shown.id)
                .filter(|_| self.decision_for(shown) == Decision::Replace);
            let current = Some(i) == self.selected;
            for (out, piece) in [
                (&mut markdown, &text[s..e]),
                (&mut result, token.map_or(&text[s..e], String::as_str)),
            ] {
                let _ = write!(out, "<font color=\"{}\">", self.color(shown));
                if current {
                    out.push_str("<u>");
                }
                push_escaped(out, piece);
                if current {
                    out.push_str("</u>");
                }
                out.push_str("</font>");
            }
            cursor = e;
        }
        push_escaped(&mut markdown, &text[cursor..end]);
        push_escaped(&mut result, &text[cursor..end]);
        Some(Preview {
            analysis: location.analysis,
            offset: start,
            plain: text[start..end].to_owned(),
            markdown,
            result,
            value: value.value.clone(),
            index: self.occurrence + 1,
            total: value.occurrences.len(),
        })
    }

    fn color(&self, value: &ReviewValue) -> &'static str {
        match self.decision_for(value) {
            Decision::Discard => "#8A929C",
            Decision::Leave => "#B45309",
            Decision::Replace if value.confidence == Confidence::Medium => "#1E4FBF",
            Decision::Replace => "#2F6B4F",
        }
    }

    /// The text selected in the preview, from byte offsets in it, grown to
    /// whole words and without the punctuation around it: values are found
    /// as whole words only, so a selection that cuts a word, or takes the
    /// `**` of a markdown file, would find nothing. `None` for an empty
    /// selection, when nothing remains, or when the offsets are not on
    /// character boundaries.
    pub fn selection(&self, preview: &Preview, a: usize, b: usize) -> Option<String> {
        let text = preview.plain.as_str();
        let (mut from, mut to) = (a.min(b), a.max(b));
        // A click without a drag selects nothing.
        if from == to {
            return None;
        }
        text.get(from..to)?;
        let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        while alnum(text[..from].chars().next_back()) && alnum(text[from..].chars().next()) {
            from -= text[..from].chars().next_back().map_or(0, char::len_utf8);
        }
        while alnum(text[..to].chars().next_back()) && alnum(text[to..].chars().next()) {
            to += text[to..].chars().next().map_or(0, char::len_utf8);
        }
        let value = text[from..to].trim_matches(|c: char| !c.is_alphanumeric());
        (!value.is_empty()).then(|| value.to_owned())
    }

    /// Finds every whole-word occurrence of `value` in every file.
    pub fn find(&self, value: &str, category: Category) -> Result<Occurrences, ManualHitError> {
        nemo_core::find_occurrences(value, category, &self.analyses)
    }

    /// Adds the occurrences found by [`Self::find`] and selects their value.
    pub fn add(&mut self, occurrences: Occurrences) -> Result<(), ManualHitError> {
        let first = occurrences
            .hits()
            .iter()
            .enumerate()
            .find_map(|(i, hits)| hits.first().map(|h| (i, h.start)));
        occurrences.add_to(&mut self.analyses)?;
        self.refresh();
        if let Some((analysis, start)) = first {
            let found = self.values.iter().position(|v| {
                v.occurrences
                    .iter()
                    .any(|o| o.analysis == analysis && o.start <= start && start < o.end)
            });
            if let Some(index) = found {
                self.select(index);
            }
        }
        Ok(())
    }

    /// The analyses with every decision applied, ready for `apply_plan`.
    /// Consumes the state, so the values leave memory with it.
    pub fn commit(self) -> Vec<Analysis> {
        let Self {
            mut analyses,
            values,
            decisions,
            ..
        } = self;
        commit_decisions(&mut analyses, &|id| decision_of(&decisions, &values, id));
        analyses
    }
}

fn matches_search(value: &str, search: &str) -> bool {
    search.is_empty() || value.to_lowercase().contains(search)
}

fn decision_of(
    decisions: &BTreeMap<ValueId, Decision>,
    values: &[ReviewValue],
    id: &ValueId,
) -> Option<Decision> {
    decisions
        .get(id)
        .copied()
        .or_else(|| values.iter().find(|v| &v.id == id).map(default_decision))
}

/// Byte range of the `lines` lines centered on `offset`.
fn line_window(text: &str, offset: usize, lines: usize) -> (usize, usize) {
    let half = lines / 2;
    let before = &text[..offset];
    let start = before
        .match_indices('\n')
        .rev()
        .nth(half)
        .map_or(0, |(i, _)| i + 1);
    let end = text[offset..]
        .match_indices('\n')
        .nth(half)
        .map_or(text.len(), |(i, _)| offset + i);
    (start, end)
}

/// Appends `text` as literal Markdown: ASCII punctuation is escaped and
/// every line break is kept as a hard break.
fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\\n"),
            '\r' => {}
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nemo_core::Hit;

    fn hit(text: &str, value: &str, rule: &'static str, category: Category, c: Confidence) -> Hit {
        let start = text.find(value).unwrap();
        Hit {
            start,
            end: start + value.len(),
            value: value.to_owned(),
            rule_id: rule,
            category,
            confidence: c,
            reason: (c == Confidence::Low).then(|| "invented reason".to_owned()),
        }
    }

    fn state() -> ReviewState {
        let a = "Signed by Laura Gomez in Sabadell.\nPhone 612 345 678.".to_owned();
        let b = "Laura Gomez lives in Terrassa.".to_owned();
        let hits_a = vec![
            hit(
                &a,
                "Laura Gomez",
                "person_name",
                Category::Person,
                Confidence::Medium,
            ),
            hit(
                &a,
                "Sabadell",
                "ner_location",
                Category::Location,
                Confidence::Low,
            ),
            hit(
                &a,
                "612 345 678",
                "phone_es",
                Category::Contact,
                Confidence::Medium,
            ),
        ];
        let hits_b = vec![
            hit(
                &b,
                "Laura Gomez",
                "person_name",
                Category::Person,
                Confidence::Medium,
            ),
            hit(
                &b,
                "Terrassa",
                "ner_location",
                Category::Location,
                Confidence::Low,
            ),
        ];
        ReviewState::new(
            vec![
                Analysis {
                    text: a,
                    hits: hits_a,
                },
                Analysis {
                    text: b,
                    hits: hits_b,
                },
            ],
            TokenMap::new(),
        )
    }

    fn index_of(state: &ReviewState, value: &str) -> usize {
        state
            .values()
            .iter()
            .position(|v| v.value == value)
            .unwrap()
    }

    #[test]
    fn uncertain_values_come_first_and_start_pending() {
        let state = state();
        let groups = state.groups(None, "");
        assert_eq!(groups[0].level, 0);
        assert_eq!(groups[0].count, 2);
        assert_eq!(state.pending(), 2);
        assert!(groups[0].rows.iter().all(|r| !r.replaced));
        assert_eq!(groups[1].level, 1);
        assert!(groups[1].rows.iter().all(|r| r.replaced));
    }

    #[test]
    fn a_value_shared_by_two_files_is_one_row() {
        let state = state();
        let row = state
            .groups(None, "")
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.value == "Laura Gomez")
            .unwrap();
        assert_eq!((row.occurrences, row.files), (2, 2));
        assert_eq!(row.token, "[PERSON_01]");
    }

    #[test]
    fn accepting_all_locations_replaces_them_on_commit() {
        let mut state = state();
        let groups = state.groups(None, "");
        assert_eq!(
            groups[0].bulk,
            Some((category_index(Category::Location), 2))
        );
        state.accept_all(category_index(Category::Location), "");
        assert_eq!(state.pending(), 0);
        let analyses = state.commit();
        let mut map = TokenMap::new();
        let out = nemo_core::apply(&analyses[0], &mut map).unwrap();
        assert!(!out.text.contains("Sabadell"));
    }

    #[test]
    fn discarding_a_value_keeps_it_in_the_text() {
        let mut state = state();
        let phone = index_of(&state, "612 345 678");
        state.toggle(phone);
        assert_eq!(state.discarded(), 1);
        let analyses = state.commit();
        let out = nemo_core::apply(&analyses[0], &mut TokenMap::new()).unwrap();
        assert!(out.text.contains("612 345 678"));
        assert!(!out.text.contains("Laura Gomez"));
    }

    #[test]
    fn toggling_twice_restores_the_default() {
        let mut state = state();
        let place = index_of(&state, "Sabadell");
        state.toggle(place);
        assert!(state.is_replaced(place));
        state.toggle(place);
        assert!(!state.is_replaced(place));
    }

    #[test]
    fn filters_by_category_and_search() {
        let state = state();
        let person = category_index(Category::Person);
        let rows: Vec<_> = state
            .groups(Some(person), "")
            .into_iter()
            .flat_map(|g| g.rows)
            .collect();
        assert_eq!(rows.len(), 1);
        assert!(
            state
                .groups(None, "terra")
                .iter()
                .all(|g| g.rows.len() == 1)
        );
        assert!(state.groups(None, "nothing").is_empty());
    }

    #[test]
    fn preview_colors_detections_and_escapes_markdown() {
        let mut state = state();
        state.select(index_of(&state, "612 345 678"));
        let preview = state.preview().unwrap();
        assert_eq!((preview.index, preview.total), (1, 1));
        assert!(preview.markdown.contains("<u>612 345 678</u>"));
        assert!(preview.markdown.contains("Sabadell</font>\\."));
        assert!(preview.markdown.contains("\\\nPhone"));
        assert_eq!(preview.plain, state.analyses[0].text);
    }

    #[test]
    fn the_result_preview_shows_tokens_for_replaced_values_only() {
        let mut state = state();
        let phone = index_of(&state, "612 345 678");
        state.select(phone);
        let token = state.tokens.get(&state.values()[phone].id).unwrap().clone();
        let preview = state.preview().unwrap();
        assert!(!preview.result.contains("612 345 678"));
        assert!(
            preview
                .result
                .contains(&format!("<u>{}</u>", escaped(&token)))
        );
        // The uncertain place is left as it is by default.
        assert!(preview.result.contains("Sabadell</font>"));
        state.toggle(phone);
        assert!(
            state
                .preview()
                .unwrap()
                .result
                .contains("<u>612 345 678</u>")
        );
    }

    fn escaped(text: &str) -> String {
        let mut out = String::new();
        push_escaped(&mut out, text);
        out
    }

    #[test]
    fn occurrence_navigation_wraps_around() {
        let mut state = state();
        state.select(index_of(&state, "Laura Gomez"));
        state.step_occurrence(-1);
        let preview = state.preview().unwrap();
        assert_eq!((preview.index, preview.analysis), (2, 1));
        state.step_occurrence(1);
        assert_eq!(state.preview().unwrap().index, 1);
    }

    #[test]
    fn a_value_added_by_hand_is_selected_and_replaced() {
        let mut state = state();
        let found = state.find("Phone", Category::Contact).unwrap();
        assert_eq!((found.occurrences(), found.files()), (1, 1));
        state.add(found).unwrap();
        let index = state.selected.unwrap();
        assert_eq!(state.values()[index].value, "Phone");
        assert!(state.is_replaced(index));
    }

    #[test]
    fn the_bulk_action_only_takes_values_the_search_shows() {
        let mut state = state();
        let location = category_index(Category::Location);
        assert_eq!(state.groups(None, "terr")[0].bulk, Some((location, 1)));
        state.accept_all(location, "terr");
        assert_eq!(state.pending(), 1, "the hidden uncertain value stays");
    }

    #[test]
    fn the_occurrence_on_screen_survives_a_refresh() {
        let mut state = state();
        state.select(index_of(&state, "Laura Gomez"));
        state.step_occurrence(1);
        state.accept_all(category_index(Category::Location), "");
        let preview = state.preview().unwrap();
        assert_eq!((preview.value.as_str(), preview.index), ("Laura Gomez", 2));
    }

    #[test]
    fn a_stale_index_has_no_decision() {
        let state = state();
        let stale = state.values().len();
        assert_eq!(state.decision(stale), None);
        assert!(!state.is_replaced(stale));
    }

    #[test]
    fn a_selection_grows_to_whole_words_without_punctuation() {
        let state = state();
        let preview = state.preview().unwrap();
        let at = |needle: &str| preview.plain.find(needle).unwrap();
        // "ura Go" inside "Laura Gomez" becomes the whole name.
        let start = at("ura Go");
        assert_eq!(
            state.selection(&preview, start, start + "ura Go".len()),
            Some("Laura Gomez".to_owned())
        );
        // "Sabadell." loses the final point; a selection of only
        // punctuation offers nothing.
        let start = at("Sabadell.");
        assert_eq!(
            state.selection(&preview, start, start + "Sabadell.".len()),
            Some("Sabadell".to_owned())
        );
        assert_eq!(state.selection(&preview, start + 8, start + 9), None);
    }

    #[test]
    fn an_empty_selection_is_not_offered() {
        let state = state();
        let preview = state.preview().unwrap();
        assert_eq!(state.selection(&preview, 3, 3), None);
        assert_eq!(state.selection(&preview, 9, 10), None);
        assert_eq!(state.selection(&preview, 10, 15).as_deref(), Some("Laura"));
    }
}
