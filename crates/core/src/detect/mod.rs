//! Rule-based detection of personal data in extracted text.

mod rules;

use regex::Regex;

/// Kind of personal data a detection belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// chunks, so a greedy match that swallowed a following word is not lost.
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
            let (end, confidence) = match self.validated_end(text, m.start(), m.end()) {
                Some(end) => (end, self.spec.confidence),
                None => {
                    let looks_valid = self.spec.uncertain_shape?;
                    if !looks_valid(m.as_str()) {
                        return None;
                    }
                    (m.end(), Confidence::Low)
                }
            };
            Some(Hit {
                start: m.start(),
                end,
                value: text[m.start()..end].to_owned(),
                rule_id: self.spec.id,
                category: self.spec.category,
                confidence,
            })
        })
    }

    /// Returns the end of the valid span, or `None` if it fails validation.
    fn validated_end(&self, text: &str, start: usize, end: usize) -> Option<usize> {
        let Some(validate) = self.spec.validate else {
            return Some(end);
        };
        let mut end = end;
        loop {
            if validate(&text[start..end]) {
                return Some(end);
            }
            if !self.spec.trim_on_failure {
                return None;
            }
            end = start + text[start..end].trim_end().rfind(char::is_whitespace)?;
            end = start + text[start..end].trim_end().len();
        }
    }
}
