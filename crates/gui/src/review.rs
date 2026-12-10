//! Review state between analyzing and applying: per-value decisions, the
//! value list grouped by confidence, the text preview and values added by
//! hand. Pure logic, without any Slint type, so it can be tested.
//!
//! Detected values live only here, in memory. The state is dropped when the
//! run is applied or the window closes (SPEC «Privacidad de los valores»).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use nemo_core::review::{
    Decision, ReviewValue, ValueId, commit_decisions, default_decision, preview_tokens,
    review_values,
};
use nemo_core::{
    Analysis, Category, Confidence, ManualHitError, Occurrences, TERMS_RULE, TokenMap, is_kept,
};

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

/// What the interface knows about a category, in the order of [`CATEGORIES`].
pub struct CategoryInfo {
    /// English name, as in `AppState.category-names`.
    pub name: &'static str,
    /// Prefix of the code a value added by hand gets (`[PERSON_01]`); it is
    /// the one the core assigns to a manual hit of the category.
    pub code: &'static str,
    /// The category colour, the same as the `cat-*` token in `theme.slint`
    /// (a test keeps them in step); the preview needs it as text.
    pub color: &'static str,
    /// Examples the category selector searches, in English.
    keywords: &'static [&'static str],
    /// Words of the documents' languages (Spanish and Catalan) that find
    /// the category too; only used for matching, never shown.
    aliases: &'static [&'static str],
}

pub const CATEGORY_INFO: [CategoryInfo; 10] = [
    CategoryInfo {
        name: "Identity",
        code: "ID",
        color: "#1D63D8",
        keywords: &["DNI", "NIE", "CIF", "NSS", "passport", "number plate"],
        aliases: &[
            "identidad",
            "identitat",
            "pasaporte",
            "passaport",
            "matricula",
            "documento",
            "document",
        ],
    },
    CategoryInfo {
        name: "Contact",
        code: "CONTACT",
        color: "#0B7A55",
        keywords: &["email", "phone", "postal address", "GPS"],
        aliases: &[
            "contacto",
            "contacte",
            "telefono",
            "telefon",
            "correo",
            "correu",
            "direccion",
            "adreca",
        ],
    },
    CategoryInfo {
        name: "Financial",
        code: "FINANCIAL",
        color: "#7A6A00",
        keywords: &["IBAN", "card number", "BIC", "bank"],
        aliases: &[
            "financiero",
            "financer",
            "tarjeta",
            "targeta",
            "banco",
            "banc",
            "cuenta",
            "compte",
        ],
    },
    CategoryInfo {
        name: "Person",
        code: "PERSON",
        color: "#6B4EE6",
        keywords: &["first name", "surname", "full name"],
        aliases: &["persona", "nombre", "nom", "apellido", "cognom"],
    },
    CategoryInfo {
        name: "Organization",
        code: "ORG",
        color: "#4B5563",
        keywords: &["company", "clinic", "school"],
        aliases: &[
            "organizacion",
            "organitzacio",
            "empresa",
            "clinica",
            "escuela",
            "escola",
        ],
    },
    CategoryInfo {
        name: "Health",
        code: "HEALTH",
        color: "#C0265E",
        keywords: &[
            "health card",
            "CIP",
            "medical record",
            "diagnosis",
            "ICD-10",
        ],
        aliases: &[
            "salud",
            "salut",
            "historia clinica",
            "historial",
            "diagnostico",
            "diagnostic",
        ],
    },
    CategoryInfo {
        name: "Legal",
        code: "LEGAL",
        color: "#3F5B8C",
        keywords: &["case number", "NIG", "date of birth", "birth date"],
        aliases: &[
            "juridico",
            "judicial",
            "expediente",
            "expedient",
            "fecha de nacimiento",
            "data de naixement",
        ],
    },
    CategoryInfo {
        name: "Secret",
        code: "SECRET",
        color: "#8C3A3A",
        keywords: &["API key", "password", "token", "private key"],
        aliases: &["secreto", "contrasena", "contrasenya", "clave", "clau"],
    },
    CategoryInfo {
        name: "Technical",
        code: "TECHNICAL",
        color: "#2F6F77",
        keywords: &["IP address", "user path", "folder"],
        aliases: &["tecnico", "tecnic", "ruta", "direccion ip"],
    },
    CategoryInfo {
        name: "Location",
        code: "LOCATION",
        color: "#A85A00",
        keywords: &["place", "region", "city"],
        aliases: &[
            "ubicacion",
            "ubicacio",
            "lugar",
            "lloc",
            "ciudad",
            "ciutat",
            "regio",
        ],
    },
];

/// Indices of the categories offered first when choosing one by hand:
/// person, location and organization.
const SUGGESTED: [usize; 3] = [3, 9, 4];

pub fn is_suggested(category: usize) -> bool {
    SUGGESTED.contains(&category)
}

/// Lowercase without accents, so a search ignores both.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// The categories a query finds, as indices of [`CATEGORIES`]: by name and
/// by example, ignoring case and accents. The suggested ones (person,
/// location, organization) come first, then the others alphabetically; an
/// empty query finds every category.
pub fn search_categories(query: &str) -> Vec<usize> {
    let query = fold(query.trim());
    let mut found: Vec<usize> = (0..CATEGORY_INFO.len())
        .filter(|&i| {
            let info = &CATEGORY_INFO[i];
            query.is_empty()
                || fold(info.name).contains(&query)
                || info
                    .keywords
                    .iter()
                    .chain(info.aliases)
                    .any(|word| fold(word).contains(&query))
        })
        .collect();
    found.sort_by_key(|&i| match SUGGESTED.iter().position(|&s| s == i) {
        Some(at) => (0, at, ""),
        None => (1, 0, CATEGORY_INFO[i].name),
    });
    found
}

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

/// Where a value comes from when the user's terms list has a say in it. The
/// UI words each one with `@tr()` (`ValueRow.origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Detected, or added by hand.
    None,
    /// Found because of a term to protect: «from your terms list».
    Terms,
    /// Detected, but inside a term to keep: «in your keep list».
    Keep,
}

impl Origin {
    /// The number `ValueRow.origin` uses.
    pub fn index(self) -> usize {
        self as usize
    }
}

/// The tab of the review a value is listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Uncertain values nobody decided yet.
    ToDecide,
    /// Values that will be replaced.
    Replaced,
    /// Values the user left as they are, or undid.
    Left,
}

impl Tab {
    /// From the index the interface uses (0, 1 or 2).
    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Replaced,
            2 => Self::Left,
            _ => Self::ToDecide,
        }
    }
}

/// What the user does to a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Replace,
    Leave,
    /// Takes back a decision: an uncertain value goes back to be decided,
    /// any other is left as it is.
    Undo,
}

impl Action {
    /// From the index the interface uses (0 replace, 1 leave, 2 undo).
    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Replace),
            1 => Some(Self::Leave),
            2 => Some(Self::Undo),
            _ => None,
        }
    }
}

/// What the value list shows: one tab, an optional category and a search.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub tab: Tab,
    pub category: Option<usize>,
    pub search: &'a str,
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
    pub origin: Origin,
    pub replaced: bool,
    pub selected: bool,
}

/// The values of one category in the current tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    pub category: usize,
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
    /// `plain` as it will be written: every replaced value shows its token,
    /// colored the same way; values left as they are keep their text.
    pub result: String,
    pub value: String,
    /// 1-based position of the occurrence among the value's occurrences.
    pub index: usize,
    pub total: usize,
    /// How many occurrences of the value come before this one in the same
    /// file: the Original view finds the same one in the file as it is.
    pub nth_in_file: usize,
}

pub struct ReviewState {
    analyses: Vec<Analysis>,
    values: Vec<ReviewValue>,
    /// Parallel to `values`: what the terms list did to each.
    origins: Vec<Origin>,
    decisions: BTreeMap<ValueId, Decision>,
    tokens: BTreeMap<ValueId, String>,
    map: TokenMap,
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
            origins: Vec::new(),
            decisions: BTreeMap::new(),
            tokens: BTreeMap::new(),
            map,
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
        self.origins = origins(&self.analyses, &self.values);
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

    /// Whether the terms list left the value at `index` as is: it needs no
    /// decision, unlike an uncertain one.
    fn is_kept(&self, index: usize) -> bool {
        self.origins.get(index) == Some(&Origin::Keep)
    }

    /// What the list did to the value at `index`, as the row shows it: a
    /// detection kept by the list that the user replaced is just replaced.
    pub fn origin(&self, index: usize) -> Origin {
        match self.origins.get(index) {
            Some(Origin::Keep) if self.is_replaced(index) => Origin::None,
            Some(origin) => *origin,
            None => Origin::None,
        }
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

    /// The tab a value is listed in. An uncertain value is in «To decide»
    /// until the user replaces or leaves it; every other value starts in
    /// «Will be replaced».
    pub fn tab_of(&self, index: usize) -> Tab {
        let Some(value) = self.values.get(index) else {
            return Tab::Left;
        };
        let undecided = value.confidence == Confidence::Low
            && !self.decisions.contains_key(&value.id)
            && !self.is_kept(index);
        if undecided {
            Tab::ToDecide
        } else if self.decision_for(value) == Decision::Replace {
            Tab::Replaced
        } else {
            Tab::Left
        }
    }

    /// Values in «To decide», «Will be replaced» and «Left as is».
    pub fn tab_counts(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for i in 0..self.values.len() {
            counts[self.tab_of(i) as usize] += 1;
        }
        counts
    }

    /// Uncertain values the user replaced or left, and all the uncertain
    /// ones: «X of N decided».
    pub fn decided(&self) -> (usize, usize) {
        let uncertain = (0..self.values.len())
            .filter(|&i| self.values[i].confidence == Confidence::Low && !self.is_kept(i));
        let total = uncertain.clone().count();
        let decided = uncertain
            .filter(|&i| self.decisions.contains_key(&self.values[i].id))
            .count();
        (decided, total)
    }

    /// Applies `action` to the value at `index`, without refreshing.
    fn set(&mut self, index: usize, action: Action) {
        let Some(value) = self.values.get(index) else {
            return;
        };
        let id = value.id.clone();
        let uncertain = value.confidence == Confidence::Low;
        match (action, uncertain) {
            (Action::Replace, _) => {
                self.decisions.insert(id, Decision::Replace);
            }
            (Action::Leave, true) => {
                self.decisions.insert(id, Decision::Leave);
            }
            // A certain value is replaced by default: leaving it is
            // discarding it, as undoing it is.
            (Action::Leave | Action::Undo, false) => {
                self.decisions.insert(id, Decision::Discard);
            }
            (Action::Undo, true) => {
                self.decisions.remove(&id);
            }
        }
    }

    /// Replaces, leaves or undoes one value; every occurrence follows.
    pub fn act(&mut self, index: usize, action: Action) {
        self.set(index, action);
        self.refresh();
    }

    /// Applies `action` to every value of `category` in the tab of `view`
    /// that its search shows.
    pub fn bulk(&mut self, view: &View, category: usize, action: Action) {
        let search = fold(view.search.trim());
        let targets: Vec<usize> = (0..self.values.len())
            .filter(|&i| {
                self.tab_of(i) == view.tab
                    && category_index(self.values[i].category) == category
                    && matches_search(&self.values[i].value, &search)
            })
            .collect();
        for i in targets {
            self.set(i, action);
        }
        self.refresh();
    }

    /// Indices of the values `view` shows, in the order of the list.
    fn visible(&self, view: &View) -> Vec<usize> {
        self.groups(view)
            .into_iter()
            .flat_map(|g| g.rows)
            .map(|r| r.id)
            .collect()
    }

    /// Applies `action` to the selected value; if it leaves the list, the
    /// next one (or else the previous one) is selected.
    pub fn act_on_selected(&mut self, view: &View, action: Action) {
        let Some(selected) = self.selected else {
            return;
        };
        let before = self.visible(view);
        self.act(selected, action);
        let after = self.visible(view);
        if after.contains(&selected) {
            return;
        }
        let at = before.iter().position(|&i| i == selected).unwrap_or(0);
        let next = before[at.min(before.len())..]
            .iter()
            .skip(1)
            .chain(before[..at].iter().rev())
            .find(|i| after.contains(i));
        if let Some(&next) = next {
            self.select(next);
        }
    }

    /// Selects the first value of the list when the selected one is not in it.
    pub fn sync_selection(&mut self, view: &View) {
        let visible = self.visible(view);
        if self.selected.is_none_or(|s| !visible.contains(&s))
            && let Some(&first) = visible.first()
        {
            self.select(first);
        }
    }

    /// Moves the selection `delta` values through the list, stopping at both
    /// ends.
    pub fn move_selection(&mut self, view: &View, delta: isize) {
        let visible = self.visible(view);
        let Some(last) = visible.len().checked_sub(1) else {
            return;
        };
        let at = self
            .selected
            .and_then(|s| visible.iter().position(|&i| i == s));
        let to = match at {
            Some(at) => at.saturating_add_signed(delta).min(last),
            None => 0,
        };
        self.select(visible[to]);
    }

    /// Uncertain values that will stay in the text.
    pub fn pending(&self) -> usize {
        (0..self.values.len())
            .filter(|&i| {
                self.values[i].confidence == Confidence::Low
                    && !self.is_kept(i)
                    && !self.is_replaced(i)
            })
            .count()
    }

    /// Medium or high values the user discarded.
    pub fn discarded(&self) -> usize {
        (0..self.values.len())
            .filter(|&i| self.decision(i) == Some(Decision::Discard))
            .count()
    }

    /// Values of `tab` per category index.
    pub fn category_counts(&self, tab: Tab) -> Vec<(usize, usize)> {
        let mut counts = BTreeMap::new();
        for (i, value) in self.values.iter().enumerate() {
            if self.tab_of(i) == tab {
                *counts.entry(category_index(value.category)).or_insert(0) += 1;
            }
        }
        counts.into_iter().collect()
    }

    /// The values of the tab, grouped by category, filtered by category and
    /// by a case- and accent-insensitive search.
    pub fn groups(&self, view: &View) -> Vec<GroupView> {
        let search = fold(view.search.trim());
        let mut groups: Vec<GroupView> = (0..CATEGORIES.len())
            .map(|category| GroupView {
                category,
                rows: Vec::new(),
            })
            .collect();
        for (i, value) in self.values.iter().enumerate() {
            let cat = category_index(value.category);
            if self.tab_of(i) != view.tab
                || !view.category.is_none_or(|c| c == cat)
                || !matches_search(&value.value, &search)
            {
                continue;
            }
            let origin = self.origin(i);
            groups[cat].rows.push(RowView {
                id: i,
                value: value.value.clone(),
                category: cat,
                token: self.tokens.get(&value.id).cloned().unwrap_or_default(),
                occurrences: value.occurrence_count(),
                files: value.file_count(),
                // The list has its own wording, in the interface.
                reason: if origin == Origin::None {
                    value.reason.clone().unwrap_or_default()
                } else {
                    String::new()
                },
                level: level(value.confidence),
                origin,
                replaced: self.is_replaced(i),
                selected: self.selected == Some(i),
            });
        }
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
        let mut result = String::new();
        let mut cursor = start;
        for (s, e, i) in spans {
            if s < cursor {
                continue;
            }
            push_escaped(&mut result, &text[cursor..s]);
            let shown = &self.values[i];
            let token = self
                .tokens
                .get(&shown.id)
                .filter(|_| self.decision_for(shown) == Decision::Replace);
            let current = Some(i) == self.selected;
            // Uncertain values that will stay in the text are underlined;
            // the selected one is bold (Markdown: styled text has no `<b>`).
            let uncertain = shown.confidence == Confidence::Low
                && self.decision_for(shown) != Decision::Replace
                && !self.is_kept(i);
            let (mark, close) = if current { ("**", "**") } else { ("", "") };
            let _ = write!(result, "<font color=\"{}\">", self.color(i, shown));
            if uncertain {
                result.push_str("<u>");
            }
            result.push_str(mark);
            match token {
                // A code in monospace, in the colour of its category.
                Some(token) => {
                    let _ = write!(result, "`{token}`");
                }
                None => push_escaped(&mut result, &text[s..e]),
            }
            result.push_str(close);
            if uncertain {
                result.push_str("</u>");
            }
            result.push_str("</font>");
            cursor = e;
        }
        push_escaped(&mut result, &text[cursor..end]);
        // A hard break with nothing after it shows as a backslash.
        while let Some(trimmed) = result.strip_suffix("\\\n") {
            result.truncate(trimmed.len());
        }
        let nth_in_file = value.occurrences[..self.occurrence]
            .iter()
            .filter(|o| o.analysis == location.analysis)
            .count();
        Some(Preview {
            analysis: location.analysis,
            offset: start,
            plain: text[start..end].to_owned(),
            result,
            value: value.value.clone(),
            index: self.occurrence + 1,
            total: value.occurrences.len(),
            nth_in_file,
        })
    }

    /// Replaced values take their category colour; uncertain ones stay in
    /// the warning colour, and discarded ones fade.
    fn color(&self, index: usize, value: &ReviewValue) -> &'static str {
        match self.decision_for(value) {
            Decision::Replace => CATEGORY_INFO[category_index(value.category)].color,
            // Kept by the list: nothing to decide, so no warning colour.
            Decision::Leave if self.is_kept(index) => "#8A929C",
            Decision::Leave => "#C47A1A",
            Decision::Discard => "#8A929C",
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
        let first = first_hit(&occurrences);
        occurrences.add_to(&mut self.analyses)?;
        self.refresh();
        if let Some(index) = first.and_then(|first| locate(&self.values, first)) {
            self.select(index);
        }
        Ok(())
    }

    /// The code `value` would get if added by hand as the category at
    /// `category` (an index of [`CATEGORIES`]), such as `[PERSON_04]`: the
    /// run is replayed on a copy with the value added, so the number is the
    /// one the output will have. `None` when nothing would be replaced (no
    /// occurrence, or a decision already made for that value).
    pub fn manual_code(&self, value: &str, category: usize) -> Option<String> {
        let found = self.find(value, *CATEGORIES.get(category)?).ok()?;
        let first = first_hit(&found)?;
        let mut analyses = self.analyses.clone();
        found.add_to(&mut analyses).ok()?;
        let values = review_values(&analyses);
        let target = &values[locate(&values, first)?];
        let decisions = &self.decisions;
        let tokens = preview_tokens(&analyses, &self.map, &|id| {
            decision_of(decisions, &values, id)
        });
        tokens.get(&target.id).cloned()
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

/// What the terms list did to each of `values` (parallel to it). A value is
/// from the list when any of its occurrences is a hit of the list; it is
/// kept by the list only when every occurrence is a detection the list left
/// as is, because anything else still needs a decision.
fn origins(analyses: &[Analysis], values: &[ReviewValue]) -> Vec<Origin> {
    // (start, end) → (from the list, kept by the list), for each analysis.
    let spans: Vec<HashMap<(usize, usize), (bool, bool)>> = analyses
        .iter()
        .map(|analysis| {
            let mut spans: HashMap<(usize, usize), (bool, bool)> = HashMap::new();
            for hit in &analysis.hits {
                let entry = spans.entry((hit.start, hit.end)).or_default();
                entry.0 |= hit.rule_id == TERMS_RULE && hit.confidence > Confidence::Low;
                entry.1 |= is_kept(hit);
            }
            spans
        })
        .collect();
    values
        .iter()
        .map(|value| {
            let flags = |o: &nemo_core::review::Location| {
                spans
                    .get(o.analysis)
                    .and_then(|s| s.get(&(o.start, o.end)))
                    .copied()
                    .unwrap_or_default()
            };
            if value.occurrences.iter().any(|o| flags(o).0) {
                Origin::Terms
            } else if value.confidence == Confidence::Low
                && value.occurrences.iter().all(|o| flags(o).1)
            {
                Origin::Keep
            } else {
                Origin::None
            }
        })
        .collect()
}

/// Analysis and start of the first hit of the occurrences found.
fn first_hit(occurrences: &Occurrences) -> Option<(usize, usize)> {
    occurrences
        .hits()
        .iter()
        .enumerate()
        .find_map(|(i, hits)| hits.first().map(|h| (i, h.start)))
}

/// The value that has a detection covering `at` (analysis, offset).
fn locate(values: &[ReviewValue], at: (usize, usize)) -> Option<usize> {
    values.iter().position(|v| {
        v.occurrences
            .iter()
            .any(|o| o.analysis == at.0 && o.start <= at.1 && at.1 < o.end)
    })
}

/// `search` is already folded.
fn matches_search(value: &str, search: &str) -> bool {
    search.is_empty() || fold(value).contains(search)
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

/// The part of an input file the Original view shows: the file exactly as it
/// is, around the `nth` place (0-based) where `value` appears. When it does
/// not appear as it is (the extractor changed it, as in a Word table), the
/// start of the file; past the last place, the last one.
pub fn original_excerpt(source: &str, value: &str, nth: usize) -> String {
    let places: Vec<usize> = if value.is_empty() {
        Vec::new()
    } else {
        source.match_indices(value).map(|(at, _)| at).collect()
    };
    let offset = places
        .get(nth)
        .or_else(|| places.last())
        .copied()
        .unwrap_or(0);
    let (start, end) = line_window(source, offset, PREVIEW_LINES);
    source[start..end].to_owned()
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
    fn uncertain_values_start_to_decide_and_pending_and_the_rest_replaced() {
        let state = state();
        assert_eq!(names(&state, Tab::ToDecide), ["Sabadell", "Terrassa"]);
        assert_eq!(state.pending(), 2);
        let replaced = state.groups(&View {
            tab: Tab::Replaced,
            category: None,
            search: "",
        });
        assert!(replaced.iter().flat_map(|g| &g.rows).all(|r| r.replaced));
    }

    #[test]
    fn a_value_shared_by_two_files_is_one_row() {
        let state = state();
        let row = state
            .groups(&View {
                tab: Tab::Replaced,
                category: None,
                search: "",
            })
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.value == "Laura Gomez")
            .unwrap();
        assert_eq!((row.occurrences, row.files), (2, 2));
        assert_eq!(row.token, "[PERSON_01]");
    }

    #[test]
    fn replacing_all_locations_replaces_them_on_commit() {
        let mut state = state();
        let view = View {
            tab: Tab::ToDecide,
            category: None,
            search: "",
        };
        state.bulk(&view, category_index(Category::Location), Action::Replace);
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
        state.act(phone, Action::Undo);
        assert_eq!(state.discarded(), 1);
        let analyses = state.commit();
        let out = nemo_core::apply(&analyses[0], &mut TokenMap::new()).unwrap();
        assert!(out.text.contains("612 345 678"));
        assert!(!out.text.contains("Laura Gomez"));
    }

    #[test]
    fn undoing_a_decision_restores_the_default() {
        let mut state = state();
        let place = index_of(&state, "Sabadell");
        state.act(place, Action::Replace);
        assert!(state.is_replaced(place));
        state.act(place, Action::Undo);
        assert!(!state.is_replaced(place));
        assert_eq!(state.tab_of(place), Tab::ToDecide);
    }

    #[test]
    fn preview_colors_detections_and_escapes_markdown() {
        let mut state = state();
        let phone = index_of(&state, "612 345 678");
        state.select(phone);
        let token = state.tokens.get(&state.values()[phone].id).unwrap().clone();
        let preview = state.preview().unwrap();
        assert_eq!((preview.index, preview.total), (1, 1));
        // The selected value is bold, in the colour of its category.
        assert!(
            preview
                .result
                .contains(&format!("<font color=\"#0B7A55\">**`{token}`**</font>"))
        );
        // An uncertain value that stays in the text is underlined.
        assert!(
            preview
                .result
                .contains("<font color=\"#C47A1A\"><u>Sabadell</u></font>\\.")
        );
        assert!(preview.result.contains("\\\nPhone"));
        assert_eq!(preview.plain, state.analyses[0].text);
    }

    #[test]
    fn the_preview_never_ends_with_a_stray_line_break() {
        let mut state = state();
        // The window ends at a line break: a hard break there would show as
        // a backslash.
        state.analyses[1].text.push('\n');
        state.select(index_of(&state, "Terrassa"));
        let preview = state.preview().unwrap();
        assert!(!preview.result.ends_with('\\'), "{:?}", preview.result);
        assert!(!preview.result.ends_with("\\\n"), "{:?}", preview.result);
    }

    #[test]
    fn the_preview_knows_which_occurrence_of_its_file_it_shows() {
        let mut state = state();
        state.select(index_of(&state, "Laura Gomez"));
        let first = state.preview().unwrap();
        assert_eq!((first.analysis, first.nth_in_file), (0, 0));
        state.step_occurrence(1);
        let second = state.preview().unwrap();
        // The second occurrence is the first one of the other file.
        assert_eq!((second.analysis, second.nth_in_file), (1, 0));
    }

    #[test]
    fn the_original_view_shows_the_file_as_it_is() {
        let csv = "nombre;email\nAna Zorbaldo;ana@example.com\n";
        assert_eq!(
            original_excerpt(csv, "Ana Zorbaldo", 0),
            csv,
            "the whole file, byte for byte"
        );
    }

    #[test]
    fn the_original_view_centres_on_the_shown_occurrence() {
        let lines: Vec<String> = (0..200)
            .map(|n| match n {
                10 | 150 => format!("line {n}: Ana Zorbaldo"),
                _ => format!("line {n}"),
            })
            .collect();
        let source = lines.join("\n");
        let first = original_excerpt(&source, "Ana Zorbaldo", 0);
        assert!(first.contains("line 10: Ana"), "{first}");
        assert!(!first.contains("line 150"), "{first}");
        let second = original_excerpt(&source, "Ana Zorbaldo", 1);
        assert!(second.contains("line 150: Ana"), "{second}");
        assert!(!second.contains("line 10:"), "{second}");
        // An occurrence past the last one shows the last one.
        assert_eq!(original_excerpt(&source, "Ana Zorbaldo", 7), second);
        // A value the file does not contain as it is (the extractor changed
        // it) shows the start of the file.
        assert!(original_excerpt(&source, "Nobody", 0).starts_with("line 0\n"));
    }

    #[test]
    fn the_result_preview_shows_tokens_for_replaced_values_only() {
        let mut state = state();
        let phone = index_of(&state, "612 345 678");
        state.select(phone);
        let token = state.tokens.get(&state.values()[phone].id).unwrap().clone();
        let preview = state.preview().unwrap();
        assert!(!preview.result.contains("612 345 678"));
        assert!(preview.result.contains(&format!("**`{token}`**")));
        // The uncertain place is left as it is by default.
        assert!(preview.result.contains("<u>Sabadell</u></font>"));
        state.act(phone, Action::Undo);
        assert!(state.preview().unwrap().result.contains("**612 345 678**"));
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
    fn the_occurrence_on_screen_survives_a_refresh() {
        let mut state = state();
        state.select(index_of(&state, "Laura Gomez"));
        state.step_occurrence(1);
        let view = View {
            tab: Tab::ToDecide,
            category: None,
            search: "",
        };
        state.bulk(&view, category_index(Category::Location), Action::Replace);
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

    fn names(state: &ReviewState, tab: Tab) -> Vec<String> {
        state
            .groups(&View {
                tab,
                category: None,
                search: "",
            })
            .into_iter()
            .flat_map(|g| g.rows)
            .map(|r| r.value)
            .collect()
    }

    #[test]
    fn an_uncertain_value_moves_between_tabs_as_it_is_decided() {
        let mut state = state();
        let place = index_of(&state, "Sabadell");
        assert!(names(&state, Tab::ToDecide).contains(&"Sabadell".to_owned()));
        assert_eq!(state.tab_counts(), [2, 2, 0]);

        state.act(place, Action::Replace);
        assert_eq!(state.tab_of(place), Tab::Replaced);
        assert!(names(&state, Tab::Replaced).contains(&"Sabadell".to_owned()));
        assert_eq!(state.tab_counts(), [1, 3, 0]);

        state.act(place, Action::Undo);
        assert_eq!(state.tab_of(place), Tab::ToDecide);

        state.act(place, Action::Leave);
        assert_eq!(state.tab_of(place), Tab::Left);
        assert!(names(&state, Tab::Left).contains(&"Sabadell".to_owned()));
        assert_eq!(state.tab_counts(), [1, 2, 1]);
        // Left as is is not replaced and still counts as pending.
        assert!(!state.is_replaced(place));
        assert_eq!(state.pending(), 2);

        state.act(place, Action::Undo);
        assert_eq!(state.tab_of(place), Tab::ToDecide);
    }

    #[test]
    fn undoing_a_medium_value_leaves_it_as_is_and_replace_brings_it_back() {
        let mut state = state();
        let phone = index_of(&state, "612 345 678");
        assert_eq!(state.tab_of(phone), Tab::Replaced);
        state.act(phone, Action::Undo);
        assert_eq!(state.tab_of(phone), Tab::Left);
        assert!(!state.is_replaced(phone));
        assert_eq!(state.discarded(), 1);
        state.act(phone, Action::Replace);
        assert_eq!(state.tab_of(phone), Tab::Replaced);
        // Leave on a certain value is the same as undo.
        state.act(phone, Action::Leave);
        assert_eq!(state.tab_of(phone), Tab::Left);
    }

    #[test]
    fn decided_counts_only_uncertain_values_the_user_replaced_or_left() {
        let mut state = state();
        assert_eq!(state.decided(), (0, 2));
        state.act(index_of(&state, "Sabadell"), Action::Replace);
        assert_eq!(state.decided(), (1, 2));
        state.act(index_of(&state, "Terrassa"), Action::Leave);
        assert_eq!(state.decided(), (2, 2));
        // A certain value never counts.
        state.act(index_of(&state, "612 345 678"), Action::Undo);
        assert_eq!(state.decided(), (2, 2));
        state.act(index_of(&state, "Terrassa"), Action::Undo);
        assert_eq!(state.decided(), (1, 2));
    }

    #[test]
    fn groups_are_by_category_with_filter_and_search() {
        let state = state();
        let groups = state.groups(&View {
            tab: Tab::Replaced,
            category: None,
            search: "",
        });
        let cats: Vec<usize> = groups.iter().map(|g| g.category).collect();
        assert_eq!(
            cats,
            [
                category_index(Category::Contact),
                category_index(Category::Person)
            ]
        );
        let only = state.groups(&View {
            tab: Tab::Replaced,
            category: Some(category_index(Category::Person)),
            search: "",
        });
        assert_eq!(only.len(), 1);
        assert!(
            state
                .groups(&View {
                    tab: Tab::ToDecide,
                    category: None,
                    search: "TERRA"
                })
                .iter()
                .all(|g| g.rows.len() == 1)
        );
        assert_eq!(
            state.category_counts(Tab::Replaced),
            [
                (category_index(Category::Contact), 1),
                (category_index(Category::Person), 1)
            ]
        );
    }

    #[test]
    fn a_bulk_action_takes_the_values_of_one_category_the_search_shows() {
        let mut state = state();
        let location = category_index(Category::Location);
        let view = View {
            tab: Tab::ToDecide,
            category: None,
            search: "terr",
        };
        state.bulk(&view, location, Action::Replace);
        assert_eq!(state.tab_of(index_of(&state, "Terrassa")), Tab::Replaced);
        assert_eq!(state.tab_of(index_of(&state, "Sabadell")), Tab::ToDecide);
        let all = View {
            tab: Tab::Replaced,
            category: None,
            search: "",
        };
        state.bulk(&all, location, Action::Undo);
        assert_eq!(state.tab_of(index_of(&state, "Terrassa")), Tab::ToDecide);
        // Persons are untouched by a bulk action on locations.
        assert_eq!(state.tab_of(index_of(&state, "Laura Gomez")), Tab::Replaced);
    }

    #[test]
    fn deciding_the_selected_value_moves_on_to_the_next_one_in_the_tab() {
        let mut state = state();
        let view = View {
            tab: Tab::ToDecide,
            category: None,
            search: "",
        };
        state.select(index_of(&state, "Sabadell"));
        state.act_on_selected(&view, Action::Replace);
        assert_eq!(state.tab_of(index_of(&state, "Sabadell")), Tab::Replaced);
        assert_eq!(state.preview().unwrap().value, "Terrassa");
    }

    #[test]
    fn arrows_move_the_selection_through_what_the_view_shows() {
        let mut state = state();
        let view = View {
            tab: Tab::Replaced,
            category: None,
            search: "",
        };
        state.sync_selection(&view);
        let first = state.preview().unwrap().value;
        state.move_selection(&view, 1);
        let second = state.preview().unwrap().value;
        assert_ne!(first, second);
        // At the end it stays on the last one.
        state.move_selection(&view, 1);
        assert_eq!(state.preview().unwrap().value, second);
        state.move_selection(&view, -1);
        assert_eq!(state.preview().unwrap().value, first);
        // A selection outside the view moves to its first value.
        state.select(index_of(&state, "Sabadell"));
        state.sync_selection(&view);
        assert_eq!(state.preview().unwrap().value, first);
    }

    fn found(query: &str) -> Vec<&'static str> {
        search_categories(query)
            .into_iter()
            .map(|c| CATEGORY_INFO[c].name)
            .collect()
    }

    #[test]
    fn the_category_search_matches_names_and_examples_without_accents_or_case() {
        assert_eq!(found("loc"), ["Location"]);
        assert_eq!(found("IBAN"), ["Financial"]);
        assert_eq!(found("dni"), ["Identity"]);
        assert_eq!(found("  DNI "), ["Identity"]);
        assert_eq!(found("passport"), ["Identity"]);
        assert_eq!(found("email"), ["Contact"]);
        assert_eq!(found("api key"), ["Secret"]);
        // Words of the documents' languages find the same categories.
        assert_eq!(found("ubicación"), ["Location"]);
        assert_eq!(found("UBICACION"), ["Location"]);
        assert_eq!(found("teléfono"), ["Contact"]);
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn without_a_query_the_suggested_categories_come_first() {
        let all = found("");
        assert_eq!(all.len(), 10);
        assert_eq!(all[..3], ["Person", "Location", "Organization"]);
        let mut rest = all[3..].to_vec();
        let mut sorted = rest.clone();
        sorted.sort_unstable();
        rest.dedup();
        assert_eq!(rest, sorted, "the others are alphabetical");
        assert_eq!(found("   "), all);
    }

    #[test]
    fn a_query_keeps_the_suggested_ones_first_among_the_matches() {
        // "o" is in many names: Person, Location, Organization stay on top.
        let all = found("o");
        assert_eq!(all[..3], ["Person", "Location", "Organization"]);
    }

    #[test]
    fn the_code_of_a_manual_value_is_the_next_free_one_or_none() {
        let state = state();
        let contact = category_index(Category::Contact);
        let person = category_index(Category::Person);
        assert_eq!(
            state.manual_code("Phone", contact).as_deref(),
            Some("[CONTACT_01]")
        );
        // "Laura Gomez" is PERSON_01 and appears first in the text.
        assert_eq!(
            state.manual_code("Sabadell", person).as_deref(),
            Some("[PERSON_02]")
        );
        // Nothing found, so there is no honest code.
        assert_eq!(state.manual_code("Nowhere", person), None);
        // Prefix of every category as the core assigns it.
        for (i, info) in CATEGORY_INFO.iter().enumerate() {
            let code = state.manual_code("Phone", i).unwrap();
            assert!(code.starts_with(&format!("[{}_", info.code)), "{code}");
        }
    }

    #[test]
    fn category_colors_match_the_theme_tokens() {
        let theme = include_str!("../ui/theme.slint");
        for info in CATEGORY_INFO {
            let token = format!("cat-{}: {};", info.name.to_lowercase(), info.color);
            assert!(theme.contains(&token), "theme.slint lacks {token}");
        }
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

    /// "Camino Real" is detected as a place (uncertain) and the list keeps
    /// it; "Zafiro Labs" is only known to the list.
    fn with_terms() -> ReviewState {
        let text = "Camino Real, near Zafiro Labs. Phone 612 345 678.".to_owned();
        let mut analyses = vec![Analysis {
            hits: vec![
                hit(
                    &text,
                    "Camino Real",
                    "ner_location",
                    Category::Location,
                    Confidence::Low,
                ),
                hit(
                    &text,
                    "612 345 678",
                    "phone_es",
                    Category::Contact,
                    Confidence::Medium,
                ),
            ],
            text,
        }];
        let list =
            nemo_core::TermList::parse("organization: Zafiro Labs\nkeep: Camino Real\n").unwrap();
        list.apply_to(&mut analyses);
        ReviewState::new(analyses, TokenMap::new())
    }

    fn origin_of(state: &ReviewState, tab: Tab, value: &str) -> Option<Origin> {
        state
            .groups(&View {
                tab,
                category: None,
                search: "",
            })
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.value == value)
            .map(|r| r.origin)
    }

    #[test]
    fn a_term_of_the_list_is_replaced_with_its_origin() {
        let state = with_terms();
        assert_eq!(
            origin_of(&state, Tab::Replaced, "Zafiro Labs"),
            Some(Origin::Terms)
        );
        // Other detections have no origin.
        assert_eq!(
            origin_of(&state, Tab::Replaced, "612 345 678"),
            Some(Origin::None)
        );
    }

    #[test]
    fn a_detection_kept_by_the_list_is_left_as_is_and_needs_no_decision() {
        let state = with_terms();
        assert_eq!(names(&state, Tab::ToDecide), Vec::<String>::new());
        assert_eq!(names(&state, Tab::Left), ["Camino Real"]);
        assert_eq!(
            origin_of(&state, Tab::Left, "Camino Real"),
            Some(Origin::Keep)
        );
        // Not an uncertain value: nothing pending, nothing to decide.
        assert_eq!(state.pending(), 0);
        assert_eq!(state.decided(), (0, 0));
        assert_eq!(state.tab_counts(), [0, 2, 1]);
    }

    #[test]
    fn list_values_change_like_any_other_for_this_run_only() {
        let mut state = with_terms();
        let kept = index_of(&state, "Camino Real");
        state.act(kept, Action::Replace);
        assert_eq!(state.tab_of(kept), Tab::Replaced);
        // Replaced by the user, it no longer says it is in the keep list.
        assert_eq!(
            origin_of(&state, Tab::Replaced, "Camino Real"),
            Some(Origin::None)
        );
        state.act(kept, Action::Undo);
        assert_eq!(state.tab_of(kept), Tab::Left);

        let term = index_of(&state, "Zafiro Labs");
        state.act(term, Action::Undo);
        assert_eq!(state.tab_of(term), Tab::Left);
        assert_eq!(
            origin_of(&state, Tab::Left, "Zafiro Labs"),
            Some(Origin::Terms)
        );
        state.act(term, Action::Replace);
        assert_eq!(state.tab_of(term), Tab::Replaced);
    }
}
