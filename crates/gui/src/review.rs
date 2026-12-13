//! Review state between analyzing and applying: per-value decisions, the
//! value list grouped by confidence, the text preview and values added by
//! hand. Pure logic, without any Slint type, so it can be tested.
//!
//! Detected values live only here, in memory. The state is dropped when the
//! run is applied or the window closes (SPEC «Privacidad de los valores»).

use std::collections::{BTreeMap, HashMap};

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
        keywords: &["first name", "surname", "full name"],
        aliases: &["persona", "nombre", "nom", "apellido", "cognom"],
    },
    CategoryInfo {
        name: "Organization",
        code: "ORG",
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
        keywords: &["API key", "password", "token", "private key"],
        aliases: &["secreto", "contrasena", "contrasenya", "clave", "clau"],
    },
    CategoryInfo {
        name: "Technical",
        code: "TECHNICAL",
        keywords: &["IP address", "user path", "folder"],
        aliases: &["tecnico", "tecnic", "ruta", "direccion ip"],
    },
    CategoryInfo {
        name: "Location",
        code: "LOCATION",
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

/// Where a value comes from when the user's terms list has a say in it. The
/// UI words each one with `@tr()` (`DatumInfo.origin`).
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

/// What the user does to a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// «Hide».
    Replace,
    /// «Leave as is».
    Leave,
    /// Takes back a decision: an uncertain value goes back to be decided,
    /// any other is left as it is.
    Undo,
}

impl Action {
    /// From the index the interface uses (0 hide, 1 leave, 2 undo).
    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Replace),
            1 => Some(Self::Leave),
            2 => Some(Self::Undo),
            _ => None,
        }
    }
}

/// Where a doubt (a value Nemo is unsure about) stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubtState {
    /// Nobody decided: it stays as it is unless the user hides it.
    Pending,
    Hidden,
    Left,
}

impl DoubtState {
    /// The number the interface uses (0 pending, 1 hidden, 2 left).
    pub fn index(self) -> usize {
        self as usize
    }
}

/// One row under a file in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoubtView {
    /// Index of the value in [`ReviewState::values`].
    pub value: usize,
    pub text: String,
    pub category: usize,
    pub state: DoubtState,
    /// The doubt the guide is on.
    pub current: bool,
    /// A value the user added by hand, not a doubt.
    pub manual: bool,
}

/// One analysed file in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    /// Position among the ready analyses.
    pub analysis: usize,
    /// Doubts of the file nobody decided yet.
    pub pending: usize,
    /// Every doubt of the file.
    pub total: usize,
    pub active: bool,
    /// The doubts of the file in reading order, then the values added by
    /// hand that it contains. Only filled for the active file.
    pub rows: Vec<DoubtView>,
}

/// One segment of the guide strip: a doubt of the active file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub state: DoubtState,
    pub current: bool,
}

/// The file with doubts that comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextFile {
    pub analysis: usize,
    pub pending: usize,
}

/// What the guide strip says about the active file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guide {
    /// 1-based position of the current doubt among the file's doubts; 0
    /// when the file has nothing left to decide.
    pub position: usize,
    pub total: usize,
    /// The current doubt's text (empty without one).
    pub value: String,
    pub segments: Vec<Segment>,
    /// Doubts that still need a decision and are not in this file, and the
    /// other files that have them.
    pub more: usize,
    pub more_files: usize,
    /// The next file with doubts, when this one has none left.
    pub next: Option<NextFile>,
}

/// How a word of the text is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    Plain,
    /// Part of a value that will be hidden.
    Hidden,
    /// Part of a doubt nobody decided.
    Doubt,
    /// Part of a value that stays as it is.
    Left,
}

impl WordKind {
    /// The number the interface uses (0 plain, 1 hidden, 2 doubt, 3 left).
    pub fn index(self) -> usize {
        self as usize
    }
}

/// A word, or a code, of the text shown in a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub kind: WordKind,
    pub category: usize,
    /// Index of the value it belongs to.
    pub value: Option<usize>,
    /// Byte offsets of the word in [`Document::plain`].
    pub start: usize,
    pub end: usize,
    /// Where the value the word belongs to starts in the whole text of the
    /// file (what the popover of that occurrence is opened with).
    pub span_start: usize,
    /// Position among the words of the pane, for the selection.
    pub index: usize,
    /// A space follows the word.
    pub space: bool,
    /// Part of the occurrence the popover or the guide is on.
    pub current: bool,
    /// The first word of that occurrence.
    pub anchor: bool,
    /// A code such as `[PERSON_01]`, shown instead of the value.
    pub code: bool,
}

/// The text around the occurrence on screen, as the words of both panes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Index of the analysis (among the ready ones) shown.
    pub analysis: usize,
    /// Byte offset in the analysis text where `plain` starts.
    pub offset: usize,
    pub plain: String,
    /// «Your document»: the words as they are, the values highlighted.
    pub left: Vec<Vec<Word>>,
    /// «What the AI will see»: the hidden values as codes.
    pub ai: Vec<Vec<Word>>,
}

/// What the popover of a value says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datum {
    pub value: usize,
    pub text: String,
    pub category: usize,
    /// 0 a doubt nobody decided, 1 hidden, 2 left as it is.
    pub state: usize,
    pub token: String,
    pub reason: String,
    pub occurrences: usize,
    pub files: usize,
    pub origin: Origin,
}

/// The occurrence a popover is open on.
struct Focus {
    value: ValueId,
    /// Byte offset in the active file where the occurrence starts.
    start: usize,
}

/// What the last value added by hand changed, so its undo can take it back.
struct LastAdd {
    /// The value added, as listed after the add.
    id: ValueId,
    /// Hits of each analysis before the add, which only appended to them.
    hit_counts: Vec<usize>,
    /// The value was already listed as added by hand.
    was_manual: bool,
    /// The decision the value had, which the add overrode.
    decision: Option<Decision>,
}

/// A value found in the text window, in the order of the text.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    value: usize,
}

pub struct ReviewState {
    analyses: Vec<Analysis>,
    values: Vec<ReviewValue>,
    /// Parallel to `values`: what the terms list did to each.
    origins: Vec<Origin>,
    decisions: BTreeMap<ValueId, Decision>,
    tokens: BTreeMap<ValueId, String>,
    map: TokenMap,
    /// Values the user added by hand, listed in the sidebar.
    manual: Vec<ValueId>,
    /// The last value added by hand, until another change is made.
    last_add: Option<LastAdd>,
    /// The file on screen (a position among the analyses).
    active: usize,
    /// The doubt the guide is on: always a pending doubt of the active file.
    current: Option<ValueId>,
    /// The occurrence whose popover is open.
    focus: Option<Focus>,
    /// Where the text window is centred, in the active file.
    anchor: usize,
    /// Changes whenever the view moves on its own, so the panes scroll to it.
    serial: u32,
}

impl ReviewState {
    /// `analyses` are the ready analyses of a run; `map` is the token map the
    /// run will apply with (empty, or the loaded pseudonymize map). The first
    /// file with doubts is shown, on its first doubt.
    pub fn new(analyses: Vec<Analysis>, map: TokenMap) -> Self {
        let mut state = Self {
            analyses,
            values: Vec::new(),
            origins: Vec::new(),
            decisions: BTreeMap::new(),
            tokens: BTreeMap::new(),
            map,
            manual: Vec::new(),
            last_add: None,
            active: 0,
            current: None,
            focus: None,
            anchor: 0,
            serial: 0,
        };
        state.refresh();
        let first = (0..state.analyses.len())
            .find(|&file| state.pending_in(file) > 0)
            .unwrap_or(0);
        state.open_file(first);
        state
    }

    fn refresh(&mut self) {
        self.values = review_values(&self.analyses);
        self.origins = origins(&self.analyses, &self.values);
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

    /// What the list did to the value at `index`, as the popover shows it: a
    /// detection kept by the list that the user replaced is just replaced.
    pub fn origin(&self, index: usize) -> Origin {
        match self.origins.get(index) {
            Some(Origin::Keep) if self.is_replaced(index) => Origin::None,
            Some(origin) => *origin,
            None => Origin::None,
        }
    }

    /// The decision for the value at `index`; `None` when the index is out
    /// of range, for example a stale one of the UI.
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

    /// A doubt: a value Nemo is unsure about that the terms list does not
    /// settle.
    fn is_doubt(&self, index: usize) -> bool {
        self.values
            .get(index)
            .is_some_and(|v| v.confidence == Confidence::Low && !self.is_kept(index))
    }

    /// Where the doubt at `index` stands.
    fn state_of(&self, index: usize) -> DoubtState {
        match self
            .values
            .get(index)
            .and_then(|v| self.decisions.get(&v.id))
        {
            Some(Decision::Replace) => DoubtState::Hidden,
            Some(_) => DoubtState::Left,
            None => DoubtState::Pending,
        }
    }

    fn index_of(&self, id: &ValueId) -> Option<usize> {
        self.values.iter().position(|v| &v.id == id)
    }

    /// Start of the first occurrence of the value at `index` in `file`.
    fn first_in(&self, index: usize, file: usize) -> Option<usize> {
        self.values
            .get(index)?
            .occurrences
            .iter()
            .find(|o| o.analysis == file)
            .map(|o| o.start)
    }

    /// The doubts of `file` with the start of their first occurrence in it,
    /// in reading order.
    fn doubts_in(&self, file: usize) -> Vec<(usize, usize)> {
        let mut doubts: Vec<(usize, usize)> = (0..self.values.len())
            .filter(|&i| self.is_doubt(i))
            .filter_map(|i| Some((i, self.first_in(i, file)?)))
            .collect();
        doubts.sort_by_key(|&(_, start)| start);
        doubts
    }

    fn pending_in(&self, file: usize) -> usize {
        self.doubts_in(file)
            .into_iter()
            .filter(|&(i, _)| self.state_of(i) == DoubtState::Pending)
            .count()
    }

    /// Uncertain values the user replaced or left, and all the uncertain
    /// ones: «X of N doubts».
    pub fn decided(&self) -> (usize, usize) {
        let doubts = (0..self.values.len()).filter(|&i| self.is_doubt(i));
        let total = doubts.clone().count();
        let decided = doubts
            .filter(|&i| self.state_of(i) != DoubtState::Pending)
            .count();
        (decided, total)
    }

    /// Applies `action` to the value at `index`, without moving the view.
    fn act(&mut self, index: usize, action: Action) {
        let Some(value) = self.values.get(index) else {
            return;
        };
        let id = value.id.clone();
        let uncertain = value.confidence == Confidence::Low;
        self.last_add = None;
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
        self.refresh();
    }

    /// Hides, leaves or undoes one value; every occurrence follows. Deciding
    /// the current doubt moves on to the next pending one and opens it; any
    /// other decision just closes the popover.
    pub fn decide(&mut self, index: usize, action: Action) {
        let Some(id) = self.values.get(index).map(|v| v.id.clone()) else {
            return;
        };
        let after = self.first_in(index, self.active).unwrap_or(self.anchor);
        let was_current = self.current.as_ref() == Some(&id);
        self.act(index, action);
        let still_pending = self
            .current
            .as_ref()
            .and_then(|c| self.index_of(c))
            .is_some_and(|i| self.is_doubt(i) && self.state_of(i) == DoubtState::Pending);
        if was_current || !still_pending {
            self.current = self.pending_after(after);
            self.focus_current();
        } else {
            self.focus = None;
        }
    }

    /// Moves to the next pending doubt of the file without deciding this
    /// one; at the end it wraps to the first.
    pub fn skip(&mut self) {
        let Some(current) = self.current.as_ref().and_then(|c| self.index_of(c)) else {
            return;
        };
        let at = self.first_in(current, self.active).unwrap_or(0);
        let others: Vec<(usize, usize)> = self
            .doubts_in(self.active)
            .into_iter()
            .filter(|&(i, _)| i != current && self.state_of(i) == DoubtState::Pending)
            .collect();
        let next = others
            .iter()
            .find(|&&(_, start)| start > at)
            .or(others.first());
        if let Some(&(i, _)) = next {
            self.current = Some(self.values[i].id.clone());
        }
        self.focus_current();
    }

    /// The first pending doubt of the active file that starts after
    /// `offset`, or else the first one.
    fn pending_after(&self, offset: usize) -> Option<ValueId> {
        let pending: Vec<(usize, usize)> = self
            .doubts_in(self.active)
            .into_iter()
            .filter(|&(i, _)| self.state_of(i) == DoubtState::Pending)
            .collect();
        pending
            .iter()
            .find(|&&(_, start)| start > offset)
            .or(pending.first())
            .map(|&(i, _)| self.values[i].id.clone())
    }

    /// Opens the popover on the current doubt, if any, and centres the text
    /// on it.
    fn focus_current(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        let current = self.current.as_ref().and_then(|c| self.index_of(c));
        match current.and_then(|i| Some((i, self.first_in(i, self.active)?))) {
            Some((i, start)) => {
                self.anchor = start;
                self.focus = Some(Focus {
                    value: self.values[i].id.clone(),
                    start,
                });
            }
            None => self.focus = None,
        }
    }

    /// Shows another file, on its first pending doubt.
    pub fn open_file(&mut self, analysis: usize) {
        if analysis >= self.analyses.len() {
            return;
        }
        self.active = analysis;
        self.anchor = 0;
        let first = self
            .doubts_in(analysis)
            .into_iter()
            .find(|&(i, _)| self.state_of(i) == DoubtState::Pending);
        self.current = first.map(|(i, _)| self.values[i].id.clone());
        self.focus_current();
    }

    /// The next file with doubts nobody decided, after the active one and
    /// wrapping around; nothing happens when there is none.
    pub fn next_file(&mut self) {
        if let Some(next) = self.next_with_doubts() {
            self.open_file(next.analysis);
        }
    }

    fn next_with_doubts(&self) -> Option<NextFile> {
        let count = self.analyses.len();
        (1..count)
            .map(|step| (self.active + step) % count)
            .find_map(|file| {
                let pending = self.pending_in(file);
                (pending > 0).then_some(NextFile {
                    analysis: file,
                    pending,
                })
            })
    }

    /// Opens the popover on the occurrence of the value at `index` that
    /// starts at `start`; a pending doubt of the file becomes the current one.
    pub fn open_datum(&mut self, index: usize, start: usize) {
        let Some(id) = self.values.get(index).map(|v| v.id.clone()) else {
            return;
        };
        self.serial = self.serial.wrapping_add(1);
        self.anchor = start;
        if self.is_doubt(index)
            && self.state_of(index) == DoubtState::Pending
            && self.first_in(index, self.active).is_some()
        {
            self.current = Some(id.clone());
        }
        self.focus = Some(Focus { value: id, start });
    }

    /// Closes the popover; the current doubt stays.
    pub fn close_popover(&mut self) {
        self.focus = None;
    }

    /// The current doubt (an index of [`Self::values`]).
    pub fn current(&self) -> Option<usize> {
        self.current.as_ref().and_then(|c| self.index_of(c))
    }

    #[cfg(test)]
    pub fn active(&self) -> usize {
        self.active
    }

    /// Changes whenever the view moves by itself (a new current doubt, a
    /// file, a click on a value).
    pub fn serial(&self) -> u32 {
        self.serial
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

    /// Values that are hidden without the user having done anything: not a
    /// doubt, not added by hand.
    pub fn hidden_automatically(&self) -> usize {
        (0..self.values.len())
            .filter(|&i| {
                !self.is_doubt(i)
                    && self.is_replaced(i)
                    && !self.manual.contains(&self.values[i].id)
            })
            .count()
    }

    /// Every file, with its doubts; the active one also lists them.
    pub fn files(&self) -> Vec<FileView> {
        (0..self.analyses.len())
            .map(|file| {
                let doubts = self.doubts_in(file);
                let pending = doubts
                    .iter()
                    .filter(|&&(i, _)| self.state_of(i) == DoubtState::Pending)
                    .count();
                let active = file == self.active;
                FileView {
                    analysis: file,
                    pending,
                    total: doubts.len(),
                    active,
                    rows: if active {
                        self.rows(&doubts)
                    } else {
                        Vec::new()
                    },
                }
            })
            .collect()
    }

    /// The sidebar rows of the active file: its doubts, then the values
    /// added by hand that it contains.
    fn rows(&self, doubts: &[(usize, usize)]) -> Vec<DoubtView> {
        let current = self.current();
        let view = |i: usize, state: DoubtState, manual: bool| DoubtView {
            value: i,
            text: self.values[i].value.clone(),
            category: category_index(self.values[i].category),
            state,
            current: current == Some(i),
            manual,
        };
        let mut rows: Vec<DoubtView> = doubts
            .iter()
            .map(|&(i, _)| view(i, self.state_of(i), false))
            .collect();
        let mut added: Vec<(usize, usize)> = self
            .manual
            .iter()
            .filter_map(|id| self.index_of(id))
            .filter(|&i| self.is_replaced(i))
            .filter_map(|i| Some((i, self.first_in(i, self.active)?)))
            .collect();
        added.sort_by_key(|&(_, start)| start);
        rows.extend(
            added
                .into_iter()
                .map(|(i, _)| view(i, DoubtState::Hidden, true)),
        );
        rows
    }

    /// What the guide strip says about the active file.
    pub fn guide(&self) -> Guide {
        let doubts = self.doubts_in(self.active);
        let current = self.current();
        let segments = doubts
            .iter()
            .map(|&(i, _)| Segment {
                state: self.state_of(i),
                current: current == Some(i),
            })
            .collect();
        let position = doubts
            .iter()
            .position(|&(i, _)| current == Some(i))
            .map_or(0, |at| at + 1);
        // Pending doubts that are not in this file, and the files that have
        // them.
        let elsewhere: Vec<usize> = (0..self.values.len())
            .filter(|&i| {
                self.is_doubt(i)
                    && self.state_of(i) == DoubtState::Pending
                    && self.first_in(i, self.active).is_none()
            })
            .collect();
        let more_files = (0..self.analyses.len())
            .filter(|&file| {
                file != self.active && elsewhere.iter().any(|&i| self.first_in(i, file).is_some())
            })
            .count();
        Guide {
            position,
            total: doubts.len(),
            value: current
                .map(|i| self.values[i].value.clone())
                .unwrap_or_default(),
            segments,
            more: elsewhere.len(),
            more_files,
            next: if position == 0 {
                self.next_with_doubts()
            } else {
                None
            },
        }
    }

    /// What the popover shows, when one is open.
    pub fn datum(&self) -> Option<Datum> {
        let focus = self.focus.as_ref()?;
        let index = self.index_of(&focus.value)?;
        let value = &self.values[index];
        let state = if self.is_replaced(index) {
            1
        } else if self.is_doubt(index) && self.state_of(index) == DoubtState::Pending {
            0
        } else {
            2
        };
        Some(Datum {
            value: index,
            text: value.value.clone(),
            category: category_index(value.category),
            state,
            token: self.tokens.get(&value.id).cloned().unwrap_or_default(),
            reason: if self.origin(index) == Origin::None {
                value.reason.clone().unwrap_or_default()
            } else {
                String::new()
            },
            occurrences: value.occurrence_count(),
            files: value.file_count(),
            origin: self.origin(index),
        })
    }

    /// The occurrence the popover or the guide is on: its value and start.
    fn target(&self) -> Option<(usize, usize)> {
        if let Some(focus) = &self.focus {
            return Some((self.index_of(&focus.value)?, focus.start));
        }
        let current = self.current()?;
        Some((current, self.first_in(current, self.active)?))
    }

    /// How a value is shown in the text.
    fn kind_of(&self, index: usize) -> WordKind {
        if self.is_replaced(index) {
            WordKind::Hidden
        } else if self.is_doubt(index) && self.state_of(index) == DoubtState::Pending {
            WordKind::Doubt
        } else {
            WordKind::Left
        }
    }

    /// The text around the occurrence on screen, as the words of both panes.
    pub fn document(&self) -> Option<Document> {
        let text = &self.analyses.get(self.active)?.text;
        let anchor = if text.is_char_boundary(self.anchor) {
            self.anchor
        } else {
            0
        };
        let (start, end) = line_window(text, anchor, PREVIEW_LINES);
        let mut found: Vec<Span> = self
            .values
            .iter()
            .enumerate()
            .flat_map(|(i, v)| {
                v.occurrences
                    .iter()
                    .filter(|o| o.analysis == self.active && o.start >= start && o.end <= end)
                    .map(move |o| Span {
                        start: o.start,
                        end: o.end,
                        value: i,
                    })
            })
            .collect();
        found.sort_unstable_by_key(|s| (s.start, s.end, s.value));
        let mut spans = Vec::new();
        let mut cursor = start;
        for span in found {
            if span.start >= cursor {
                cursor = span.end;
                spans.push(span);
            }
        }
        let plain = &text[start..end];
        let target = self.target();
        Some(Document {
            analysis: self.active,
            offset: start,
            plain: plain.to_owned(),
            left: self.words(plain, start, &spans, target, false),
            ai: self.words(plain, start, &spans, target, true),
        })
    }

    /// The paragraphs (one per line) of words of one pane. `ai` replaces the
    /// hidden values with their codes.
    fn words(
        &self,
        plain: &str,
        base: usize,
        spans: &[Span],
        target: Option<(usize, usize)>,
        ai: bool,
    ) -> Vec<Vec<Word>> {
        let mut paragraphs = Vec::new();
        // Spans that already have their first word, to mark the anchor and
        // to show a code once.
        let mut started = vec![false; spans.len()];
        let mut line_start = 0;
        for line in plain.split('\n') {
            let line_end = line_start + line.len();
            // The line cut into pieces: text between values, and values.
            let mut pieces: Vec<(usize, usize, Option<usize>)> = Vec::new();
            let mut cursor = line_start;
            for (n, span) in spans.iter().enumerate() {
                let (from, to) = (span.start - base, span.end - base);
                if to <= line_start || from >= line_end {
                    continue;
                }
                let (from, to) = (from.max(line_start), to.min(line_end));
                if from > cursor {
                    pieces.push((cursor, from, None));
                }
                pieces.push((from, to, Some(n)));
                cursor = to;
            }
            if cursor < line_end {
                pieces.push((cursor, line_end, None));
            }
            let mut words: Vec<Word> = Vec::new();
            for (from, to, owner) in pieces {
                let space_after = |at: usize| {
                    plain[at..line_end]
                        .chars()
                        .next()
                        .is_some_and(char::is_whitespace)
                };
                let Some(n) = owner else {
                    for (a, b) in runs(plain, from, to) {
                        words.push(self.word(plain, a, b, None, false, space_after(b)));
                    }
                    continue;
                };
                let span = spans[n];
                let first = !started[n];
                started[n] = true;
                let current = target == Some((span.value, span.start));
                let kind = self.kind_of(span.value);
                let category = category_index(self.values[span.value].category);
                if ai && kind == WordKind::Hidden {
                    // One code for the whole value, at its first word.
                    if first && let Some(token) = self.tokens.get(&self.values[span.value].id) {
                        words.push(Word {
                            text: token.clone(),
                            kind,
                            category,
                            value: Some(span.value),
                            start: from,
                            end: to,
                            span_start: span.start,
                            index: 0,
                            space: space_after(to),
                            current,
                            anchor: current,
                            code: true,
                        });
                    }
                    continue;
                }
                // The whole value is one item, so it is one chip that wraps
                // as a whole.
                let mut word =
                    self.word(plain, from, to, Some(span.value), current, space_after(to));
                word.span_start = span.start;
                word.kind = kind;
                word.category = category;
                word.anchor = current && first;
                words.push(word);
            }
            paragraphs.push(words);
            line_start = line_end + 1;
        }
        for (index, word) in paragraphs.iter_mut().flatten().enumerate() {
            word.index = index;
        }
        paragraphs
    }

    /// A plain word of the text, or the start of a value's word.
    fn word(
        &self,
        plain: &str,
        from: usize,
        to: usize,
        value: Option<usize>,
        current: bool,
        space: bool,
    ) -> Word {
        Word {
            text: plain[from..to].to_owned(),
            kind: WordKind::Plain,
            category: 0,
            value,
            start: from,
            end: to,
            span_start: 0,
            index: 0,
            space,
            current,
            anchor: false,
            code: false,
        }
    }

    /// The text selected in a pane, from byte offsets in the document's
    /// `plain`, grown to whole words and without the punctuation around it:
    /// values are found as whole words only, so a selection that cuts a
    /// word would find nothing. `None` for an empty selection, when nothing
    /// remains, or when the offsets are not on character boundaries.
    pub fn selection(&self, document: &Document, a: usize, b: usize) -> Option<String> {
        let text = document.plain.as_str();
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

    /// Adds the occurrences found by [`Self::find`] and lists their value as
    /// added by hand. Returns the index of that value.
    pub fn add(&mut self, occurrences: Occurrences) -> Result<Option<usize>, ManualHitError> {
        let first = first_hit(&occurrences);
        let hit_counts = self.analyses.iter().map(|a| a.hits.len()).collect();
        occurrences.add_to(&mut self.analyses)?;
        self.refresh();
        let index = first.and_then(|first| locate(&self.values, first));
        self.last_add = None;
        if let Some(i) = index {
            let id = self.values[i].id.clone();
            let was_manual = self.manual.contains(&id);
            // Adding by hand overrides an earlier leave or discard.
            let decision = self.decisions.insert(id.clone(), Decision::Replace);
            if !was_manual {
                self.manual.push(id.clone());
            }
            self.last_add = Some(LastAdd {
                id,
                hit_counts,
                was_manual,
                decision,
            });
        }
        Ok(index)
    }

    /// Takes back the last value added by hand, at `index`: its occurrences
    /// added by hand are removed, so the value is as it was before the add,
    /// detected or not and with its earlier decision. Any other change made
    /// since the add makes this do nothing.
    pub fn undo_manual(&mut self, index: usize) {
        let Some(last) = self.last_add.take() else {
            return;
        };
        if self.values.get(index).map(|v| &v.id) != Some(&last.id) {
            return;
        }
        for (analysis, &count) in self.analyses.iter_mut().zip(&last.hit_counts) {
            analysis.hits.truncate(count);
        }
        match last.decision {
            Some(decision) => self.decisions.insert(last.id.clone(), decision),
            None => self.decisions.remove(&last.id),
        };
        if !last.was_manual {
            self.manual.retain(|m| m != &last.id);
        }
        if self.focus.as_ref().is_some_and(|f| f.value == last.id) {
            self.focus = None;
        }
        self.refresh();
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
        let target_id = target.id.clone();
        let decisions = &self.decisions;
        // The add overrides an earlier decision on this value.
        let tokens = preview_tokens(&analyses, &self.map, &|id| {
            if id == &target_id {
                Some(Decision::Replace)
            } else {
                decision_of(decisions, &values, id)
            }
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

/// The runs of non-whitespace characters of `plain[from..to]`, as byte
/// ranges of `plain`.
fn runs(plain: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut begin = None;
    for (at, c) in plain[from..to].char_indices() {
        match (c.is_whitespace(), begin) {
            (false, None) => begin = Some(from + at),
            (true, Some(b)) => {
                found.push((b, from + at));
                begin = None;
            }
            _ => {}
        }
    }
    if let Some(b) = begin {
        found.push((b, to));
    }
    found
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

#[cfg(test)]
mod tests {
    use super::*;
    use nemo_core::Hit;

    fn hit_nth(
        text: &str,
        value: &str,
        nth: usize,
        rule: &'static str,
        category: Category,
        c: Confidence,
    ) -> Hit {
        let start = text.match_indices(value).nth(nth).unwrap().0;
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

    fn hit(text: &str, value: &str, rule: &'static str, category: Category, c: Confidence) -> Hit {
        hit_nth(text, value, 0, rule, category, c)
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

    /// Four files: three doubts in the first, two in the second (one of them
    /// shared with the first), none in the third and one in the fourth.
    fn big_files() -> Vec<Analysis> {
        let a = "Meet Sol at Alegria today.\nCall 612 345 678 about Fenix.".to_owned();
        let b = "Sol went to Granollers. Granollers is far.".to_owned();
        let c = "Plain text, Laura Gomez only.".to_owned();
        let d = "Another Sabadell note.".to_owned();
        let low = Confidence::Low;
        let hits_a = vec![
            hit(&a, "Sol", "ner_person", Category::Person, low),
            hit(&a, "Alegria", "ner_location", Category::Location, low),
            hit(
                &a,
                "612 345 678",
                "phone_es",
                Category::Contact,
                Confidence::Medium,
            ),
            hit(&a, "Fenix", "ner_org", Category::Organization, low),
        ];
        let hits_b = vec![
            hit(&b, "Sol", "ner_person", Category::Person, low),
            hit_nth(&b, "Granollers", 0, "ner_location", Category::Location, low),
            hit_nth(&b, "Granollers", 1, "ner_location", Category::Location, low),
        ];
        let hits_c = vec![hit(
            &c,
            "Laura Gomez",
            "person_name",
            Category::Person,
            Confidence::Medium,
        )];
        let hits_d = vec![hit(&d, "Sabadell", "ner_location", Category::Location, low)];
        vec![
            Analysis {
                text: a,
                hits: hits_a,
            },
            Analysis {
                text: b,
                hits: hits_b,
            },
            Analysis {
                text: c,
                hits: hits_c,
            },
            Analysis {
                text: d,
                hits: hits_d,
            },
        ]
    }

    fn big() -> ReviewState {
        ReviewState::new(big_files(), TokenMap::new())
    }

    fn index_of(state: &ReviewState, value: &str) -> usize {
        state
            .values()
            .iter()
            .position(|v| v.value == value)
            .unwrap()
    }

    fn current_text(state: &ReviewState) -> Option<String> {
        state.current().map(|i| state.values()[i].value.clone())
    }

    fn texts(file: &FileView) -> Vec<&str> {
        file.rows
            .iter()
            .filter(|r| !r.manual)
            .map(|r| r.text.as_str())
            .collect()
    }

    #[test]
    fn files_list_their_doubts_in_reading_order_with_pending_counts() {
        let mut state = big();
        let files = state.files();
        assert_eq!(files.len(), 4);
        assert_eq!(
            (files[0].pending, files[0].total, files[0].active),
            (3, 3, true)
        );
        assert_eq!(texts(&files[0]), ["Sol", "Alegria", "Fenix"]);
        assert_eq!((files[1].pending, files[1].total), (2, 2));
        assert_eq!((files[2].pending, files[2].total), (0, 0));
        assert_eq!((files[3].pending, files[3].total), (1, 1));
        // Only the active file lists its doubts.
        assert!(files[1].rows.is_empty());
        state.open_file(1);
        let files = state.files();
        assert!(files[1].active && !files[0].active);
        assert_eq!(texts(&files[1]), ["Sol", "Granollers"]);
    }

    #[test]
    fn the_first_file_with_doubts_is_active_and_its_first_doubt_current() {
        let mut files = big_files();
        // A file without doubts goes first.
        let clean = files.remove(2);
        files.insert(0, clean);
        let state = ReviewState::new(files, TokenMap::new());
        assert_eq!(state.active(), 1);
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
    }

    #[test]
    fn a_decision_applies_to_every_file_that_has_the_value() {
        let mut state = big();
        assert_eq!(state.decided(), (0, 5));
        state.decide(index_of(&state, "Sol"), Action::Replace);
        let files = state.files();
        assert_eq!((files[0].pending, files[1].pending), (2, 1));
        assert_eq!(files[0].rows[0].state, DoubtState::Hidden);
        state.open_file(1);
        assert_eq!(state.files()[1].rows[0].state, DoubtState::Hidden);
        assert_eq!(state.decided(), (1, 5));
    }

    #[test]
    fn undoing_a_decision_brings_the_doubt_back() {
        let mut state = big();
        let sol = index_of(&state, "Sol");
        state.decide(sol, Action::Replace);
        assert_eq!(state.files()[0].rows[0].state, DoubtState::Hidden);
        state.decide(sol, Action::Undo);
        assert_eq!(state.files()[0].rows[0].state, DoubtState::Pending);
        assert_eq!(state.decided(), (0, 5));
    }

    #[test]
    fn deciding_the_current_doubt_moves_to_the_next_pending_one() {
        let mut state = big();
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
        state.decide(index_of(&state, "Sol"), Action::Replace);
        assert_eq!(current_text(&state).as_deref(), Some("Alegria"));
        // Deciding another doubt leaves the current one where it is.
        state.decide(index_of(&state, "Fenix"), Action::Leave);
        assert_eq!(current_text(&state).as_deref(), Some("Alegria"));
        state.decide(index_of(&state, "Alegria"), Action::Leave);
        assert_eq!(current_text(&state), None);
    }

    #[test]
    fn after_the_last_doubt_of_the_file_it_wraps_to_the_first_pending_one() {
        let mut state = big();
        state.skip();
        state.skip();
        assert_eq!(current_text(&state).as_deref(), Some("Fenix"));
        state.decide(index_of(&state, "Fenix"), Action::Replace);
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
    }

    #[test]
    fn skipping_moves_to_the_next_pending_doubt_without_deciding() {
        let mut state = big();
        let pending = state.pending();
        let seen: Vec<_> = (0..4)
            .map(|_| {
                state.skip();
                current_text(&state).unwrap()
            })
            .collect();
        assert_eq!(seen, ["Alegria", "Fenix", "Sol", "Alegria"]);
        assert_eq!(state.decided(), (0, 5));
        assert_eq!(state.pending(), pending);
        // With only one doubt left, skipping stays on it.
        state.decide(index_of(&state, "Sol"), Action::Leave);
        state.decide(index_of(&state, "Fenix"), Action::Leave);
        state.skip();
        assert_eq!(current_text(&state).as_deref(), Some("Alegria"));
    }

    #[test]
    fn the_guide_counts_the_doubts_of_this_file_and_of_the_others() {
        let mut state = big();
        let guide = state.guide();
        assert_eq!((guide.position, guide.total), (1, 3));
        assert_eq!(guide.value, "Sol");
        assert_eq!(
            guide.segments,
            [
                Segment {
                    state: DoubtState::Pending,
                    current: true
                },
                Segment {
                    state: DoubtState::Pending,
                    current: false
                },
                Segment {
                    state: DoubtState::Pending,
                    current: false
                },
            ]
        );
        // Granollers and Sabadell are in other files; Sol is shared with the
        // active one, so it is not «more».
        assert_eq!((guide.more, guide.more_files), (2, 2));
        assert_eq!(guide.next, None);

        state.decide(index_of(&state, "Sol"), Action::Replace);
        let guide = state.guide();
        assert_eq!((guide.position, guide.value.as_str()), (2, "Alegria"));
        assert_eq!(guide.segments[0].state, DoubtState::Hidden);
        assert!(guide.segments[1].current);
        assert_eq!((guide.more, guide.more_files), (2, 2));
    }

    #[test]
    fn when_a_file_has_nothing_left_the_next_file_with_doubts_is_offered() {
        let mut state = big();
        for value in ["Sol", "Alegria", "Fenix"] {
            state.decide(index_of(&state, value), Action::Replace);
        }
        let guide = state.guide();
        assert_eq!((guide.position, guide.total), (0, 3));
        assert_eq!(
            guide.next,
            Some(NextFile {
                analysis: 1,
                pending: 1
            })
        );
        assert_eq!((guide.more, guide.more_files), (2, 2));

        state.next_file();
        assert_eq!(state.active(), 1);
        assert_eq!(current_text(&state).as_deref(), Some("Granollers"));
        state.decide(index_of(&state, "Granollers"), Action::Leave);
        // The file without doubts is skipped.
        assert_eq!(
            state.guide().next,
            Some(NextFile {
                analysis: 3,
                pending: 1
            })
        );
        state.next_file();
        assert_eq!(state.active(), 3);
        state.decide(index_of(&state, "Sabadell"), Action::Replace);
        assert_eq!(state.guide().next, None);
        // Nothing is pending anywhere: it stays where it is.
        state.next_file();
        assert_eq!(state.active(), 3);
    }

    #[test]
    fn leaving_a_sure_value_and_hiding_it_again() {
        let mut state = big();
        let phone = index_of(&state, "612 345 678");
        assert!(state.is_replaced(phone));
        let automatic = state.hidden_automatically();
        state.decide(phone, Action::Leave);
        assert!(!state.is_replaced(phone));
        assert_eq!(state.discarded(), 1);
        assert_eq!(state.hidden_automatically(), automatic - 1);
        // It is a datum, not a doubt: nothing changes in the guide.
        assert_eq!(state.guide().total, 3);
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
        state.decide(phone, Action::Replace);
        assert!(state.is_replaced(phone));
        assert_eq!(state.discarded(), 0);
        assert_eq!(state.hidden_automatically(), automatic);
    }

    #[test]
    fn the_popover_starts_on_the_current_doubt_and_follows_the_decisions() {
        let mut state = big();
        let datum = state.datum().unwrap();
        assert_eq!((datum.text.as_str(), datum.state), ("Sol", 0));
        assert_eq!(datum.reason, "invented reason");
        assert_eq!((datum.occurrences, datum.files), (2, 2));
        state.decide(index_of(&state, "Sol"), Action::Replace);
        assert_eq!(state.datum().unwrap().text, "Alegria");
        state.close_popover();
        assert!(state.datum().is_none());
        // The current doubt stays, only the popover is closed.
        assert_eq!(current_text(&state).as_deref(), Some("Alegria"));
    }

    #[test]
    fn clicking_a_hidden_value_opens_its_popover_and_deciding_closes_it() {
        let mut state = big();
        let phone = index_of(&state, "612 345 678");
        let start = state.values()[phone].occurrences[0].start;
        state.open_datum(phone, start);
        let datum = state.datum().unwrap();
        assert_eq!((datum.text.as_str(), datum.state), ("612 345 678", 1));
        assert_eq!(datum.token, "[PHONE_01]");
        assert_eq!((datum.occurrences, datum.files), (1, 1));
        // The current doubt is still the same one.
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
        state.decide(phone, Action::Leave);
        assert!(state.datum().is_none());
        assert_eq!(current_text(&state).as_deref(), Some("Sol"));
        state.open_datum(phone, start);
        assert_eq!(state.datum().unwrap().state, 2);
    }

    #[test]
    fn clicking_a_doubt_makes_it_the_current_one() {
        let mut state = big();
        let fenix = index_of(&state, "Fenix");
        let start = state.values()[fenix].occurrences[0].start;
        state.open_datum(fenix, start);
        assert_eq!(current_text(&state).as_deref(), Some("Fenix"));
        assert_eq!(state.guide().position, 3);
    }

    #[test]
    fn the_serial_changes_when_the_view_moves() {
        let mut state = big();
        let first = state.serial();
        state.skip();
        let second = state.serial();
        assert_ne!(first, second);
        state.open_file(1);
        assert_ne!(second, state.serial());
    }

    #[test]
    fn hidden_automatically_leaves_out_doubts_and_values_added_by_hand() {
        let mut state = big();
        // Laura Gomez and the phone.
        assert_eq!(state.hidden_automatically(), 2);
        state.decide(index_of(&state, "Sol"), Action::Replace);
        assert_eq!(state.hidden_automatically(), 2);
        let found = state.find("Meet", Category::Person).unwrap();
        state.add(found).unwrap();
        assert_eq!(state.hidden_automatically(), 2);
    }

    /// Two files with the same name: detected (certain) in the first, missed
    /// in the second.
    fn missed_in_one_file() -> ReviewState {
        let a = "Signed by Laura Gomez today.".to_owned();
        let b = "Witness: Laura Gomez.".to_owned();
        let hits_a = vec![hit(
            &a,
            "Laura Gomez",
            "person_name",
            Category::Person,
            Confidence::Medium,
        )];
        ReviewState::new(
            vec![
                Analysis {
                    text: a,
                    hits: hits_a,
                },
                Analysis {
                    text: b,
                    hits: Vec::new(),
                },
            ],
            TokenMap::new(),
        )
    }

    #[test]
    fn undoing_a_value_added_by_hand_keeps_it_hidden_where_it_was_detected() {
        let mut state = missed_in_one_file();
        assert!(state.is_replaced(index_of(&state, "Laura Gomez")));
        let found = state.find("Laura Gomez", Category::Person).unwrap();
        let index = state.add(found).unwrap().unwrap();
        state.undo_manual(index);
        let laura = index_of(&state, "Laura Gomez");
        assert!(
            state.is_replaced(laura),
            "still hidden where it was detected"
        );
        assert!(
            state
                .files()
                .iter()
                .all(|f| f.rows.iter().all(|r| !r.manual))
        );
        // Only the detection of the first file is left.
        let files: Vec<usize> = state.values()[laura]
            .occurrences
            .iter()
            .map(|o| o.analysis)
            .collect();
        assert_eq!(files, vec![0]);
    }

    #[test]
    fn undoing_a_value_added_by_hand_brings_back_the_earlier_decision() {
        let mut state = big();
        let sol = index_of(&state, "Sol");
        state.decide(sol, Action::Replace);
        let found = state.find("Sol", Category::Person).unwrap();
        let index = state.add(found).unwrap().unwrap();
        state.undo_manual(index);
        let sol = index_of(&state, "Sol");
        assert_eq!(state.decision(sol), Some(Decision::Replace));
        assert!(state.is_replaced(sol));
    }

    #[test]
    fn adding_by_hand_overrides_an_earlier_leave() {
        let mut state = big();
        let sol = index_of(&state, "Sol");
        state.decide(sol, Action::Leave);
        assert!(!state.is_replaced(sol));
        // The code announced before the add is a real one.
        let person = category_index(Category::Person);
        assert!(state.manual_code("Sol", person).is_some());
        let found = state.find("Sol", Category::Person).unwrap();
        let index = state.add(found).unwrap().unwrap();
        assert!(state.is_replaced(index), "hidden everywhere");
        let listed = state.files()[0]
            .rows
            .iter()
            .any(|r| r.manual && r.text == "Sol");
        assert!(listed, "listed as added by hand");
    }

    #[test]
    fn adding_by_hand_overrides_an_earlier_discard_of_a_sure_value() {
        let mut state = big();
        let laura = index_of(&state, "Laura Gomez");
        state.decide(laura, Action::Leave);
        assert_eq!(state.decision(laura), Some(Decision::Discard));
        let found = state.find("Laura Gomez", Category::Person).unwrap();
        let index = state.add(found).unwrap().unwrap();
        assert!(state.is_replaced(index));
    }

    #[test]
    fn undoing_an_add_that_overrode_a_leave_brings_the_leave_back() {
        let mut state = big();
        let sol = index_of(&state, "Sol");
        state.decide(sol, Action::Leave);
        let found = state.find("Sol", Category::Person).unwrap();
        let index = state.add(found).unwrap().unwrap();
        state.undo_manual(index);
        let sol = index_of(&state, "Sol");
        assert_eq!(state.decision(sol), Some(Decision::Leave));
        assert!(!state.is_replaced(sol));
        assert!(state.files()[0].rows.iter().all(|r| !r.manual));
    }

    #[test]
    fn a_value_added_by_hand_is_listed_until_it_is_undone() {
        let mut state = big();
        let found = state.find("Meet", Category::Person).unwrap();
        assert_eq!((found.occurrences(), found.files()), (1, 1));
        let index = state.add(found).unwrap().unwrap();
        assert_eq!(state.values()[index].value, "Meet");
        assert!(state.is_replaced(index));
        let rows = &state.files()[0].rows;
        let added = rows.iter().find(|r| r.manual).unwrap();
        assert_eq!(
            (added.text.as_str(), added.state),
            ("Meet", DoubtState::Hidden)
        );
        // It is not a doubt.
        assert_eq!(state.guide().total, 3);
        state.undo_manual(index);
        assert!(!state.is_replaced(index));
        assert!(state.files()[0].rows.iter().all(|r| !r.manual));
    }

    #[test]
    fn the_document_has_a_word_each_and_a_code_for_hidden_values() {
        let mut state = big();
        let doc = state.document().unwrap();
        assert_eq!(doc.analysis, 0);
        assert_eq!(doc.left.len(), 2, "one paragraph per line");
        let line: Vec<&str> = doc.left[0].iter().map(|w| w.text.as_str()).collect();
        assert_eq!(line, ["Meet", "Sol", "at", "Alegria", "today."]);
        let sol = &doc.left[0][1];
        assert_eq!(sol.kind, WordKind::Doubt);
        assert!(sol.current && sol.anchor, "the current doubt is marked");
        assert!(!doc.left[0][3].current);
        assert_eq!(&doc.plain[sol.start..sol.end], "Sol");
        assert!(sol.space);
        // A value of several words is one chip, as its code is.
        let phone: Vec<_> = doc.left[1]
            .iter()
            .filter(|w| w.kind == WordKind::Hidden)
            .collect();
        assert_eq!(phone.len(), 1);
        assert!(phone[0].text.contains(' '), "{:?}", phone[0].text);
        assert_eq!(&doc.plain[phone[0].start..phone[0].end], phone[0].text);
        let ai: Vec<&str> = doc.ai[1].iter().map(|w| w.text.as_str()).collect();
        assert_eq!(ai, ["Call", "[PHONE_01]", "about", "Fenix", "."]);
        let code = &doc.ai[1][1];
        assert!(code.code && code.kind == WordKind::Hidden);
        // Indices run through the whole pane.
        let indices: Vec<usize> = doc.left.iter().flatten().map(|w| w.index).collect();
        assert_eq!(indices, (0..indices.len()).collect::<Vec<_>>());
        // Hiding the doubt turns it into a code too.
        state.decide(index_of(&state, "Sol"), Action::Replace);
        let doc = state.document().unwrap();
        assert_eq!(doc.ai[0][1].text, "[PERSON_01]");
        assert_eq!(doc.left[0][1].kind, WordKind::Hidden);
        // Leaving a doubt shows it as it is, marked as left.
        state.decide(index_of(&state, "Alegria"), Action::Leave);
        let doc = state.document().unwrap();
        assert_eq!(doc.ai[0][3].text, "Alegria");
        assert_eq!(doc.ai[0][3].kind, WordKind::Left);
    }

    #[test]
    fn the_document_is_a_window_of_lines_around_the_occurrence_on_screen() {
        let lines: Vec<String> = (0..200)
            .map(|n| match n {
                10 | 150 => format!("line {n}: Ana"),
                _ => format!("line {n}"),
            })
            .collect();
        let text = lines.join("\n");
        let hits = vec![
            hit_nth(
                &text,
                "Ana",
                0,
                "ner_person",
                Category::Person,
                Confidence::Low,
            ),
            hit_nth(
                &text,
                "Ana",
                1,
                "ner_person",
                Category::Person,
                Confidence::Low,
            ),
        ];
        let mut state = ReviewState::new(vec![Analysis { text, hits }], TokenMap::new());
        let first = state.document().unwrap();
        assert!(first.plain.contains("line 10: Ana"));
        assert!(!first.plain.contains("line 150"));
        // Clicking the second place moves the window to it.
        let ana = index_of(&state, "Ana");
        let second = state.values()[ana].occurrences[1].start;
        state.open_datum(ana, second);
        let moved = state.document().unwrap();
        assert!(moved.plain.contains("line 150: Ana"));
        assert!(!moved.plain.contains("line 10:"));
        assert!(moved.left.iter().flatten().any(|w| w.current));
    }

    #[test]
    fn a_selection_grows_to_whole_words_without_punctuation() {
        let state = state();
        let doc = state.document().unwrap();
        let at = |needle: &str| doc.plain.find(needle).unwrap();
        // "ura Go" inside "Laura Gomez" becomes the whole name.
        let start = at("ura Go");
        assert_eq!(
            state.selection(&doc, start, start + "ura Go".len()),
            Some("Laura Gomez".to_owned())
        );
        // "Sabadell." loses the final point; a selection of only
        // punctuation offers nothing.
        let start = at("Sabadell.");
        assert_eq!(
            state.selection(&doc, start, start + "Sabadell.".len()),
            Some("Sabadell".to_owned())
        );
        assert_eq!(state.selection(&doc, start + 8, start + 9), None);
    }

    #[test]
    fn an_empty_selection_is_not_offered() {
        let state = state();
        let doc = state.document().unwrap();
        assert_eq!(state.selection(&doc, 3, 3), None);
        assert_eq!(state.selection(&doc, 9, 10), None);
        assert_eq!(state.selection(&doc, 10, 15).as_deref(), Some("Laura"));
    }

    #[test]
    fn uncertain_values_start_pending() {
        let state = state();
        assert_eq!(state.pending(), 2);
        assert_eq!(state.decided(), (0, 2));
        assert!(state.is_replaced(index_of(&state, "Laura Gomez")));
        assert!(!state.is_replaced(index_of(&state, "Sabadell")));
    }

    #[test]
    fn replacing_every_doubt_replaces_them_on_commit() {
        let mut state = state();
        for value in ["Sabadell", "Terrassa"] {
            state.decide(index_of(&state, value), Action::Replace);
        }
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
        state.decide(phone, Action::Undo);
        assert_eq!(state.discarded(), 1);
        let analyses = state.commit();
        let out = nemo_core::apply(&analyses[0], &mut TokenMap::new()).unwrap();
        assert!(out.text.contains("612 345 678"));
        assert!(!out.text.contains("Laura Gomez"));
    }

    #[test]
    fn leaving_a_doubt_is_not_replacing_it_and_still_counts_as_pending() {
        let mut state = state();
        let place = index_of(&state, "Sabadell");
        state.decide(place, Action::Leave);
        assert!(!state.is_replaced(place));
        assert_eq!(state.pending(), 2);
        assert_eq!(state.decided(), (1, 2));
    }

    #[test]
    fn decided_counts_only_uncertain_values_the_user_replaced_or_left() {
        let mut state = state();
        assert_eq!(state.decided(), (0, 2));
        state.decide(index_of(&state, "Sabadell"), Action::Replace);
        assert_eq!(state.decided(), (1, 2));
        state.decide(index_of(&state, "Terrassa"), Action::Leave);
        assert_eq!(state.decided(), (2, 2));
        // A certain value never counts.
        state.decide(index_of(&state, "612 345 678"), Action::Undo);
        assert_eq!(state.decided(), (2, 2));
        state.decide(index_of(&state, "Terrassa"), Action::Undo);
        assert_eq!(state.decided(), (1, 2));
    }

    #[test]
    fn a_stale_index_has_no_decision() {
        let mut state = state();
        let stale = state.values().len();
        assert_eq!(state.decision(stale), None);
        assert!(!state.is_replaced(stale));
        // Acting on it does nothing.
        state.decide(stale, Action::Replace);
        assert_eq!(state.pending(), 2);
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

    #[test]
    fn a_term_of_the_list_is_replaced_with_its_origin() {
        let state = with_terms();
        let term = index_of(&state, "Zafiro Labs");
        assert!(state.is_replaced(term));
        assert_eq!(state.origin(term), Origin::Terms);
        // Other detections have no origin.
        let phone = index_of(&state, "612 345 678");
        assert_eq!(state.origin(phone), Origin::None);
    }

    #[test]
    fn a_detection_kept_by_the_list_is_left_as_is_and_needs_no_decision() {
        let mut state = with_terms();
        let kept = index_of(&state, "Camino Real");
        assert!(!state.is_replaced(kept));
        assert_eq!(state.origin(kept), Origin::Keep);
        // Not an uncertain value: nothing pending, nothing to decide.
        assert_eq!(state.pending(), 0);
        assert_eq!(state.decided(), (0, 0));
        assert_eq!(state.files()[0].total, 0);
        assert!(state.current().is_none());
        // It is a datum anyway, so it can be hidden by clicking it.
        let start = state.values()[kept].occurrences[0].start;
        state.open_datum(kept, start);
        let datum = state.datum().unwrap();
        assert_eq!((datum.state, datum.origin), (2, Origin::Keep));
    }

    #[test]
    fn list_values_change_like_any_other_for_this_run_only() {
        let mut state = with_terms();
        let kept = index_of(&state, "Camino Real");
        state.decide(kept, Action::Replace);
        assert!(state.is_replaced(kept));
        // Replaced by the user, it no longer says it is in the keep list.
        assert_eq!(state.origin(kept), Origin::None);
        state.decide(kept, Action::Undo);
        assert!(!state.is_replaced(kept));

        let term = index_of(&state, "Zafiro Labs");
        state.decide(term, Action::Undo);
        assert!(!state.is_replaced(term));
        assert_eq!(state.origin(term), Origin::Terms);
        state.decide(term, Action::Replace);
        assert!(state.is_replaced(term));
    }
}
