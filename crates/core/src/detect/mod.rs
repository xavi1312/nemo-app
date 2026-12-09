//! Detection of personal data in extracted text: pattern rules, person
//! names and, optionally, named-entity recognition (NER).

mod names;
pub mod ner;
mod resolve;
mod rules;

pub use names::NAME_THRESHOLD;
pub use resolve::resolve_overlaps;

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use regex::Regex;

use crate::progress::{CancellationToken, ProgressSink};
use crate::text::fold;
use ner::{NerError, NerKind, NerSpan, Recognizer};

const ORG_KEYWORDS: &str = include_str!("../../data/org_keywords.txt");

/// Kind of personal data a detection belongs to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Identity,
    Contact,
    Financial,
    Person,
    Organization,
    Health,
    Legal,
    Secret,
    Technical,
    /// Places found by NER. Always uncertain unless someone accepts them.
    Location,
}

impl Category {
    /// Stable identifier used in the report.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Contact => "contact",
            Self::Financial => "financial",
            Self::Person => "person",
            Self::Organization => "organization",
            Self::Health => "health",
            Self::Legal => "legal",
            Self::Secret => "secret",
            Self::Technical => "technical",
            Self::Location => "location",
        }
    }
}

/// How reliable a detection is.
///
/// `High`: passed a checksum or has an unambiguous format.
/// `Medium`: matches a pattern that cannot be validated.
/// `Low`: uncertain; reported but never replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// A single detection. Offsets are byte positions in the extracted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub start: usize,
    pub end: usize,
    pub value: String,
    pub rule_id: &'static str,
    pub category: Category,
    pub confidence: Confidence,
    /// Why an uncertain (`Low`) hit was not replaced, for the review report:
    /// `low score: 2/4, no title or label`, `checksum failed: dni`. Never
    /// contains the detected value. `None` for replaceable hits.
    pub reason: Option<String>,
}

/// Errors raised while building the detector or detecting. Messages never
/// contain document text.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DetectError {
    #[error("invalid pattern for rule `{rule_id}`")]
    InvalidPattern {
        rule_id: &'static str,
        #[source]
        source: Box<regex::Error>,
    },
    /// No NER model is installed in the given directory.
    #[error("no NER model is installed")]
    NerModelNotInstalled,
    /// This build cannot run NER on this platform.
    #[error("NER is not available on this platform")]
    NerUnavailable,
    /// The installed NER model cannot be loaded: damaged or incompatible.
    #[error("the NER model is damaged or incompatible")]
    NerModel(#[source] NerError),
    /// The NER model failed while analyzing a text.
    #[error("named-entity recognition failed")]
    Ner(#[source] NerError),
    #[error("cancelled")]
    Cancelled,
}

/// Static description of a rule, compiled into a [`Rule`] by [`RuleSet::new`].
struct RuleSpec {
    id: &'static str,
    category: Category,
    confidence: Confidence,
    /// If the pattern has a group named `v`, only that group is the hit;
    /// otherwise the whole match is.
    pattern: &'static str,
    validate: Option<fn(&str) -> bool>,
    /// When validation fails, retry after dropping trailing whitespace-separated
    /// chunks (see `Rule::candidate_ends`).
    trim_on_failure: bool,
    /// When validation fails but this returns `true`, the shape is unmistakable
    /// (for example a DNI with a wrong letter) and the match is kept as an
    /// uncertain hit instead of being dropped.
    uncertain_shape: Option<fn(&str) -> bool>,
}

struct Rule {
    spec: &'static RuleSpec,
    regex: Regex,
}

/// Full detector: pattern rules plus person names and, when a recognizer is
/// attached, NER, with overlaps resolved.
pub struct Detector {
    rules: RuleSet,
    names: names::NameDetector,
    /// Folded first words or phrases that turn a NER location into an
    /// organization.
    org_keywords: HashSet<String>,
    ner: Option<NerState>,
}

/// The recognizer runs one text at a time (`&mut`), so it sits behind a
/// mutex while the detector is shared.
struct NerState {
    recognizer: Mutex<Box<dyn Recognizer>>,
    version: Option<String>,
}

/// Reason shown in the review list for an unsure person or organization.
pub const LOW_CONFIDENCE_REASON: &str = "low confidence";
/// Reason shown in the review list for a place.
pub const POSSIBLE_LOCATION_REASON: &str = "possible location";

impl Detector {
    /// Builds every rule and loads the name dictionaries. NER stays off until
    /// a model or recognizer is attached.
    pub fn new() -> Result<Self, DetectError> {
        Ok(Self {
            rules: RuleSet::new()?,
            names: names::NameDetector::new()?,
            org_keywords: names::load_list(ORG_KEYWORDS),
            ner: None,
        })
    }

    /// Loads the NER model installed in `dir` (the caller resolves the
    /// directory) and runs it on every text from now on. This is slow, so
    /// load it once per run and only when there is something to analyze.
    ///
    /// A missing model is [`DetectError::NerModelNotInstalled`], a platform
    /// without NER is [`DetectError::NerUnavailable`], and a model that
    /// cannot be loaded is [`DetectError::NerModel`]. On error the detector
    /// keeps working with the rules only.
    #[cfg(feature = "ner")]
    pub fn load_ner_model(&mut self, dir: &std::path::Path) -> Result<(), DetectError> {
        let model = ner::NerModel::load(dir).map_err(|error| match error {
            NerError::NotInstalled => DetectError::NerModelNotInstalled,
            NerError::UnavailablePlatform => DetectError::NerUnavailable,
            error => DetectError::NerModel(error),
        })?;
        let version = model.manifest().version().to_owned();
        self.attach(Box::new(model), Some(version));
        Ok(())
    }

    /// Runs `recognizer` on every text from now on, for example a fake one
    /// in tests.
    pub fn with_recognizer(mut self, recognizer: Box<dyn Recognizer>) -> Self {
        self.attach(recognizer, None);
        self
    }

    fn attach(&mut self, recognizer: Box<dyn Recognizer>, version: Option<String>) {
        self.ner = Some(NerState {
            recognizer: Mutex::new(recognizer),
            version,
        });
    }

    /// Version of the loaded NER model, if one was loaded with
    /// [`Self::load_ner_model`].
    pub fn ner_model_version(&self) -> Option<&str> {
        self.ner.as_ref()?.version.as_deref()
    }

    /// Returns the surviving hits sorted by position: replaceable hits
    /// (`Medium`, `High`) and the uncertain ones (`Low`) that overlap none of them.
    ///
    /// NER hits are merged with the rule hits before overlaps are resolved,
    /// and go last so a rule wins a full tie. `cancel` is checked between
    /// model windows.
    pub fn detect(
        &self,
        text: &str,
        cancel: &CancellationToken,
        progress: &dyn ProgressSink,
    ) -> Result<Vec<Hit>, DetectError> {
        if cancel.is_cancelled() {
            return Err(DetectError::Cancelled);
        }
        let mut hits = self.rules.detect(text);
        hits.extend(self.names.detect(text));
        if let Some(state) = &self.ner {
            // A panic in another thread leaves the recognizer usable: it
            // holds no partial state between texts.
            let mut recognizer = state
                .recognizer
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let spans =
                recognizer
                    .recognize(text, cancel, progress)
                    .map_err(|error| match error {
                        NerError::Cancelled => DetectError::Cancelled,
                        error => DetectError::Ner(error),
                    })?;
            hits.extend(
                spans
                    .iter()
                    .filter_map(|span| ner_hit(text, span, &self.org_keywords)),
            );
        }
        Ok(resolve_overlaps(text, hits))
    }
}

/// Turns a NER span into a hit. Spans outside the text or not on character
/// boundaries are dropped. A location whose first word is an organization
/// keyword, followed by at least one more word, becomes an organization.
fn ner_hit(text: &str, span: &NerSpan, org_keywords: &HashSet<String>) -> Option<Hit> {
    let value = text.get(span.start..span.end)?;
    let span = match span.kind {
        NerKind::Location if starts_with_org_keyword(value, org_keywords) => NerSpan {
            kind: NerKind::Organization,
            ..*span
        },
        _ => *span,
    };
    let (rule_id, category) = match span.kind {
        NerKind::Person => ("ner_person", Category::Person),
        NerKind::Organization => ("ner_org", Category::Organization),
        NerKind::Location => ("ner_location", Category::Location),
    };
    let confidence = span.confidence();
    let reason = (confidence == Confidence::Low).then(|| {
        match span.kind {
            NerKind::Location => POSSIBLE_LOCATION_REASON,
            NerKind::Person | NerKind::Organization => LOW_CONFIDENCE_REASON,
        }
        .to_owned()
    });
    Some(Hit {
        start: span.start,
        end: span.end,
        value: value.to_owned(),
        rule_id,
        category,
        confidence,
        reason,
    })
}

/// True when the span starts with an organization keyword (a word or a
/// whole phrase) and another word with a letter follows: `Hospital Comarcal
/// de …` and `Centro de Salud Vallnova`, but not `Hospital` alone or
/// `Centro de Vallnova`. Typographic apostrophes match straight ones.
fn starts_with_org_keyword(value: &str, org_keywords: &HashSet<String>) -> bool {
    let words: Vec<String> = value
        .split_whitespace()
        .map(|word| fold(word).replace('’', "'"))
        .collect();
    (1..words.len()).any(|len| {
        org_keywords.contains(&words[..len].join(" "))
            && words[len..]
                .iter()
                .any(|word| word.chars().any(char::is_alphabetic))
    })
}

/// The compiled set of pattern rules (everything except person names).
pub struct RuleSet {
    rules: Vec<Rule>,
}

impl RuleSet {
    /// Compiles every built-in rule.
    pub fn new() -> Result<Self, DetectError> {
        let rules = rules::SPECS
            .iter()
            .map(|spec| {
                Regex::new(spec.pattern)
                    .map(|regex| Rule { spec, regex })
                    .map_err(|source| DetectError::InvalidPattern {
                        rule_id: spec.id,
                        source: Box::new(source),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { rules })
    }

    /// Identifiers of every compiled rule, in evaluation order.
    pub fn rule_ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.rules.iter().map(|r| r.spec.id)
    }

    /// Runs every rule over `text` and returns all hits sorted by position.
    ///
    /// Hits from different rules may overlap; resolving overlaps is a separate step.
    pub fn detect(&self, text: &str) -> Vec<Hit> {
        let mut hits: Vec<Hit> = self.rules.iter().flat_map(|rule| rule.find(text)).collect();
        hits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        hits
    }
}

impl Rule {
    fn find<'t>(&'t self, text: &'t str) -> impl Iterator<Item = Hit> + 't {
        self.regex.captures_iter(text).filter_map(move |caps| {
            let m = caps.name("v").or_else(|| caps.get(0))?;
            let (end, confidence) = self.classify(text, m.start(), m.end())?;
            Some(Hit {
                start: m.start(),
                end,
                value: text[m.start()..end].to_owned(),
                rule_id: self.spec.id,
                category: self.spec.category,
                confidence,
                reason: (confidence == Confidence::Low)
                    .then(|| format!("checksum failed: {}", self.spec.id)),
            })
        })
    }

    /// Returns the end of the hit and its confidence, or `None` if the match
    /// is dropped. Valid spans win; otherwise an unmistakable shape is kept as
    /// an uncertain hit.
    fn classify(&self, text: &str, start: usize, end: usize) -> Option<(usize, Confidence)> {
        let Some(validate) = self.spec.validate else {
            return Some((end, self.spec.confidence));
        };
        if let Some(end) = self
            .candidate_ends(text, start, end)
            .find(|&e| validate(&text[start..e]))
        {
            return Some((end, self.spec.confidence));
        }
        let looks_valid = self.spec.uncertain_shape?;
        self.candidate_ends(text, start, end)
            .find(|&e| looks_valid(&text[start..e]))
            .map(|e| (e, Confidence::Low))
    }

    /// Ends to try for a match: the full match and, for rules that trim on
    /// failure, each shorter span without its trailing whitespace-separated
    /// chunk, so a greedy match that swallowed a following word is not lost.
    fn candidate_ends<'t>(
        &self,
        text: &'t str,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = usize> + 't {
        let trim = self.spec.trim_on_failure;
        std::iter::successors(Some(end), move |&end| {
            if !trim {
                return None;
            }
            let span = text[start..end].trim_end();
            let cut = span.rfind(char::is_whitespace)?;
            Some(start + span[..cut].trim_end().len())
        })
        .filter(move |&e| e > start)
    }
}
