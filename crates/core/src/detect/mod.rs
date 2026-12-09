//! Rule-based detection of personal data in extracted text.

mod names;
pub mod ner;
mod resolve;
mod rules;

pub use names::NAME_THRESHOLD;
pub use resolve::resolve_overlaps;

use regex::Regex;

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

/// Errors raised while building the detection rules.
#[derive(Debug, thiserror::Error)]
pub enum DetectError {
    #[error("invalid pattern for rule `{rule_id}`")]
    InvalidPattern {
        rule_id: &'static str,
        #[source]
        source: Box<regex::Error>,
    },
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

/// Full detector: pattern rules plus person names, with overlaps resolved.
pub struct Detector {
    rules: RuleSet,
    names: names::NameDetector,
}

impl Detector {
    /// Builds every rule and loads the name dictionaries.
    pub fn new() -> Result<Self, DetectError> {
        Ok(Self {
            rules: RuleSet::new()?,
            names: names::NameDetector::new()?,
        })
    }

    /// Returns the surviving hits sorted by position: replaceable hits
    /// (`Medium`, `High`) and the uncertain ones (`Low`) that overlap none of them.
    pub fn detect(&self, text: &str) -> Vec<Hit> {
        let mut hits = self.rules.detect(text);
        hits.extend(self.names.detect(text));
        resolve_overlaps(text, hits)
    }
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
