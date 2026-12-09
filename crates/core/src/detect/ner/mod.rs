//! Engine-independent part of named-entity recognition (NER).
//!
//! The text is encoded by an [`Encoder`] (a subword tokenizer), split into
//! overlapping windows, classified token by token by an [`Engine`] (the
//! model), and the per-token labels are aggregated into [`NerSpan`]s with
//! byte offsets into the original text.
//!
//! Both seams are traits so tests can run with a fake tokenizer and a fake
//! model; the real implementations live behind the `ner` feature.
//!
//! With that feature, [`NerModel`] loads an installed model directory
//! (validated by its [`Manifest`]) and runs [`recognize`] with ONNX Runtime.
//! On macOS Intel, where ONNX Runtime has no prebuilt binaries, the same
//! model package runs on the pure-Rust `tract` instead.

/// Model input names, as exported for Hugging Face token classification.
#[cfg(ner_runtime)]
const INPUT_IDS: &str = "input_ids";
#[cfg(ner_runtime)]
const ATTENTION_MASK: &str = "attention_mask";

mod aggregate;
#[cfg(feature = "ner")]
mod manifest;
#[cfg(feature = "ner")]
mod model;
#[cfg(ner_ort)]
mod ort_engine;
#[cfg(ner_runtime)]
mod tokenizer;
#[cfg(any(ner_tract, all(test, feature = "ner")))]
mod tract_engine;
mod trim;
mod window;

#[cfg(feature = "ner")]
pub use manifest::{
    MANIFEST_FILE, MANIFEST_FORMAT, MODEL_FILE, Manifest, ManifestFile, TOKENIZER_FILE,
};
#[cfg(feature = "ner")]
pub use model::{NerModel, available};

use aggregate::{Tag, aggregate};
use trim::{trim_leading_whitespace, trim_span};

use super::Confidence;
use crate::progress::{CancellationToken, ProgressSink};

/// Mean probability from which a person or organization span is `Medium`.
pub const MEDIUM_SCORE: f32 = 0.80;

/// Errors raised by NER. Messages never contain document text: errors from
/// the tokenizer and ONNX Runtime are replaced by fixed messages, because
/// theirs could quote the input.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NerError {
    #[error("invalid NER configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("invalid NER label at index {index}")]
    InvalidLabel { index: usize },
    #[error("tokenizer output has inconsistent lengths")]
    InconsistentEncoding,
    #[error("token {index} has offsets outside the text")]
    InvalidOffsets { index: usize },
    #[error("model returned {actual} values, expected {expected}")]
    OutputShape { expected: usize, actual: usize },
    #[error("model returned a non-finite value")]
    NonFiniteOutput,
    #[error("tokenizer failed")]
    Tokenizer,
    #[error("inference failed")]
    Inference,
    #[error("cancelled")]
    Cancelled,
    #[error("NER is not available on this platform")]
    UnavailablePlatform,
    #[error("no model is installed")]
    NotInstalled,
    #[error("cannot read the model manifest")]
    ManifestRead(#[source] std::io::Error),
    #[error("the model manifest is not valid JSON")]
    ManifestSyntax(#[source] serde_json::Error),
    #[error("invalid model manifest: {0}")]
    InvalidManifest(&'static str),
    #[error("incompatible model: manifest format {found} is not supported (expected {supported})")]
    UnsupportedFormat { found: u64, supported: u64 },
    #[error("model file {name} is missing")]
    MissingFile { name: String },
    #[error("cannot read model file {name}")]
    FileRead {
        name: String,
        #[source]
        source: std::io::Error,
    },
    #[error("model file {name} has {actual} bytes, expected {expected}")]
    FileSize {
        name: String,
        expected: u64,
        actual: u64,
    },
    #[error("cannot load the model tokenizer")]
    TokenizerLoad,
    #[error("cannot create the inference session")]
    SessionCreation,
    #[error("model inputs are not input_ids and attention_mask")]
    ModelInputs,
    #[error("model output does not match the manifest labels")]
    ModelOutputs,
}

/// Kind of entity kept from the model output. `DATE` and any other label
/// type are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NerKind {
    Person,
    Organization,
    Location,
}

/// An entity found by the model. Offsets are byte positions in the text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NerSpan {
    pub start: usize,
    pub end: usize,
    pub kind: NerKind,
    /// Mean probability of the chosen label over the span's word-start
    /// tokens (the tokens whose label decides the span; continuation
    /// subtokens only extend it).
    pub score: f32,
}

impl NerSpan {
    /// Confidence level: persons and organizations are `Medium` when the
    /// score is at least [`MEDIUM_SCORE`], otherwise `Low`; locations are
    /// always `Low`.
    pub fn confidence(&self) -> Confidence {
        match self.kind {
            NerKind::Location => Confidence::Low,
            NerKind::Person | NerKind::Organization if self.score >= MEDIUM_SCORE => {
                Confidence::Medium
            }
            NerKind::Person | NerKind::Organization => Confidence::Low,
        }
    }
}

/// Tokenizer output for a whole text, without special tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Encoded {
    pub ids: Vec<i64>,
    /// Byte offsets of each token into the text. They may include the
    /// leading space of a metaspace token; it is trimmed here.
    pub offsets: Vec<(usize, usize)>,
    /// Whether each token starts a new word.
    pub word_start: Vec<bool>,
}

/// Subword tokenizer.
pub trait Encoder {
    fn encode(&self, text: &str) -> Result<Encoded, NerError>;
}

/// Token classification model.
pub trait Engine {
    /// Classifies one padded window. `ids` and `mask` have the window length
    /// `SEQ`; the result holds `SEQ * labels` logits, row by row.
    fn logits(&mut self, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>, NerError>;
}

/// Special token ids added around each window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpecialTokens {
    pub bos: i64,
    pub eos: i64,
    pub pad: i64,
}

/// Model-dependent parameters: labels, special tokens and window geometry.
#[derive(Debug, Clone)]
pub struct NerConfig {
    tags: Vec<Tag>,
    /// Kind kept for each entity type referenced by `tags`; `None` drops it.
    entity_kinds: Vec<Option<NerKind>>,
    special: SpecialTokens,
    window: usize,
    overlap: usize,
}

impl NerConfig {
    /// Window length in tokens, including the two special tokens.
    pub const DEFAULT_WINDOW: usize = 512;
    /// Tokens shared by two consecutive windows.
    pub const DEFAULT_OVERLAP: usize = 64;

    /// Builds a configuration from the model labels (`O`, `B-PER`,
    /// `I-PER`…, in output order) with the default window geometry.
    pub fn new<S: AsRef<str>>(labels: &[S], special: SpecialTokens) -> Result<Self, NerError> {
        if labels.is_empty() {
            return Err(NerError::InvalidConfig("no labels"));
        }
        let mut tags = Vec::with_capacity(labels.len());
        let mut entity_names: Vec<&str> = Vec::new();
        let mut entity_kinds = Vec::new();
        for (index, label) in labels.iter().enumerate() {
            let label = label.as_ref();
            if label == "O" {
                tags.push(Tag::Outside);
                continue;
            }
            let (begin, name) = match (label.strip_prefix("B-"), label.strip_prefix("I-")) {
                (Some(name), _) => (true, name),
                (_, Some(name)) => (false, name),
                _ => return Err(NerError::InvalidLabel { index }),
            };
            if name.is_empty() {
                return Err(NerError::InvalidLabel { index });
            }
            let entity = match entity_names.iter().position(|known| *known == name) {
                Some(entity) => entity,
                None => {
                    entity_names.push(name);
                    entity_kinds.push(match name {
                        "PER" => Some(NerKind::Person),
                        "ORG" => Some(NerKind::Organization),
                        "LOC" => Some(NerKind::Location),
                        _ => None,
                    });
                    entity_names.len() - 1
                }
            };
            tags.push(if begin {
                Tag::Begin(entity)
            } else {
                Tag::Inside(entity)
            });
        }
        Ok(Self {
            tags,
            entity_kinds,
            special,
            window: Self::DEFAULT_WINDOW,
            overlap: Self::DEFAULT_OVERLAP,
        })
    }

    /// Changes the window length (special tokens included) and the overlap.
    pub fn with_window(mut self, window: usize, overlap: usize) -> Result<Self, NerError> {
        if window < 3 {
            return Err(NerError::InvalidConfig("window too short"));
        }
        if overlap >= window - 2 {
            return Err(NerError::InvalidConfig(
                "overlap not smaller than the window",
            ));
        }
        self.window = window;
        self.overlap = overlap;
        Ok(self)
    }

    /// Window length in tokens, special tokens included.
    pub fn window(&self) -> usize {
        self.window
    }

    /// Number of labels per token in the model output.
    pub fn label_count(&self) -> usize {
        self.tags.len()
    }
}

/// Something that finds entities in a text: the loaded model, or a fake in
/// tests. The [`Detector`](super::Detector) holds one and merges its spans
/// with the rule hits.
pub trait Recognizer: Send {
    /// Finds persons, organizations and locations in `text`. Returns
    /// [`NerError::Cancelled`] when `cancel` is set during the work.
    fn recognize(
        &mut self,
        text: &str,
        cancel: &CancellationToken,
        progress: &dyn ProgressSink,
    ) -> Result<Vec<NerSpan>, NerError>;
}

/// Finds persons, organizations and locations in `text`.
///
/// Empty text (or text without tokens) never calls the engine. `cancel` is
/// checked between windows, and progress is reported after each one.
pub fn recognize<C, E>(
    text: &str,
    encoder: &C,
    engine: &mut E,
    config: &NerConfig,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Vec<NerSpan>, NerError>
where
    C: Encoder + ?Sized,
    E: Engine + ?Sized,
{
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let encoded = encoder.encode(text)?;
    let offsets = normalize_offsets(text, &encoded)?;
    let predictions = window::predict(&encoded.ids, engine, config, cancel, progress)?;
    let mut spans = Vec::new();
    for raw in aggregate(&offsets, &encoded.word_start, &predictions, &config.tags) {
        let Some(Some(kind)) = config.entity_kinds.get(raw.entity).copied() else {
            continue;
        };
        let Some((start, end)) = trim_span(text, raw.start, raw.end) else {
            continue;
        };
        spans.push(NerSpan {
            start,
            end,
            kind,
            score: raw.score(),
        });
    }
    Ok(spans)
}

/// Checks the encoder output against the text and trims the leading
/// whitespace that metaspace offsets may include.
fn normalize_offsets(text: &str, encoded: &Encoded) -> Result<Vec<(usize, usize)>, NerError> {
    let count = encoded.ids.len();
    if encoded.offsets.len() != count || encoded.word_start.len() != count {
        return Err(NerError::InconsistentEncoding);
    }
    encoded
        .offsets
        .iter()
        .enumerate()
        .map(|(index, &(start, end))| {
            if start > end || text.get(start..end).is_none() {
                return Err(NerError::InvalidOffsets { index });
            }
            Ok(trim_leading_whitespace(text, start, end))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::NoProgress;

    const LABELS: [&str; 9] = [
        "O", "B-DATE", "I-DATE", "B-PER", "I-PER", "B-ORG", "I-ORG", "B-LOC", "I-LOC",
    ];
    const O: usize = 0;
    const B_PER: usize = 3;
    const I_PER: usize = 4;
    const B_LOC: usize = 7;
    const I_LOC: usize = 8;
    const B_DATE: usize = 1;
    const I_DATE: usize = 2;

    const SPECIAL: SpecialTokens = SpecialTokens {
        bos: 0,
        eos: 2,
        pad: 1,
    };
    /// Fake ids encode the label the fake engine must predict.
    const LABEL_ID_BASE: i64 = 100;

    /// Splits on whitespace into runs of alphanumeric characters and single
    /// other characters. Word-start tokens carry the preceding space in
    /// their offsets, like metaspace. Each word gets the label given in
    /// `labels` (by its text), `O` otherwise; the id encodes that label.
    struct FakeEncoder {
        labels: Vec<(&'static str, usize)>,
    }

    impl Encoder for FakeEncoder {
        fn encode(&self, text: &str) -> Result<Encoded, NerError> {
            let mut encoded = Encoded::default();
            let mut chars = text.char_indices().peekable();
            let mut after_space = true;
            let mut space_start = None;
            while let Some((start, c)) = chars.next() {
                if c.is_whitespace() {
                    after_space = true;
                    space_start.get_or_insert(start);
                    continue;
                }
                let mut end = start + c.len_utf8();
                if c.is_alphanumeric() {
                    while let Some(&(next, n)) = chars.peek() {
                        if !n.is_alphanumeric() {
                            break;
                        }
                        end = next + n.len_utf8();
                        chars.next();
                    }
                }
                let piece = &text[start..end];
                let label = self
                    .labels
                    .iter()
                    .find(|(word, _)| *word == piece)
                    .map_or(O, |(_, label)| *label);
                let offset_start = if after_space {
                    space_start.unwrap_or(start)
                } else {
                    start
                };
                encoded.ids.push(LABEL_ID_BASE + label as i64);
                encoded.offsets.push((offset_start, end));
                encoded.word_start.push(after_space);
                after_space = false;
                space_start = None;
            }
            Ok(encoded)
        }
    }

    /// Predicts, for each real token, the label encoded in its id.
    #[derive(Default)]
    struct LabelEngine {
        calls: usize,
    }

    impl Engine for LabelEngine {
        fn logits(&mut self, ids: &[i64], _mask: &[i64]) -> Result<Vec<f32>, NerError> {
            self.calls += 1;
            let mut logits = vec![0.0; ids.len() * LABELS.len()];
            for (row, &id) in ids.iter().enumerate() {
                let label = usize::try_from(id - LABEL_ID_BASE).unwrap_or(O);
                logits[row * LABELS.len() + label] = 5.0;
            }
            Ok(logits)
        }
    }

    fn config() -> NerConfig {
        NerConfig::new(&LABELS, SPECIAL).unwrap()
    }

    fn run(text: &str, labels: Vec<(&'static str, usize)>) -> Vec<(String, NerKind)> {
        let mut engine = LabelEngine::default();
        recognize(
            text,
            &FakeEncoder { labels },
            &mut engine,
            &config(),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap()
        .into_iter()
        .map(|span| (text[span.start..span.end].to_string(), span.kind))
        .collect()
    }

    #[test]
    fn empty_text_never_calls_engine() {
        let mut engine = LabelEngine::default();
        let spans = recognize(
            "",
            &FakeEncoder { labels: vec![] },
            &mut engine,
            &config(),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        assert!(spans.is_empty());
        assert_eq!(engine.calls, 0);
        let spans = recognize(
            "   ",
            &FakeEncoder { labels: vec![] },
            &mut engine,
            &config(),
            &CancellationToken::new(),
            &NoProgress,
        );
        assert!(spans.unwrap().is_empty());
        assert_eq!(engine.calls, 0);
    }

    #[test]
    fn end_to_end_spans_have_byte_offsets_without_leading_space() {
        let text = "Vimos a Iker Montalbán. en l'Hospital Comarcal de Vilaclara ayer";
        let spans = run(
            text,
            vec![
                ("Iker", B_PER),
                ("Montalbán", I_PER),
                ("l", B_LOC),
                ("Hospital", I_LOC),
                ("Comarcal", I_LOC),
                ("de", I_LOC),
                ("Vilaclara", I_LOC),
            ],
        );
        assert_eq!(
            spans,
            vec![
                ("Iker Montalbán".to_string(), NerKind::Person),
                (
                    "Hospital Comarcal de Vilaclara".to_string(),
                    NerKind::Location
                ),
            ]
        );
    }

    #[test]
    fn date_spans_are_dropped() {
        let spans = run(
            "el 3 de marzo Ona Ferrer",
            vec![
                ("3", B_DATE),
                ("de", I_DATE),
                ("marzo", I_DATE),
                ("Ona", B_PER),
                ("Ferrer", I_PER),
            ],
        );
        assert_eq!(spans, vec![("Ona Ferrer".to_string(), NerKind::Person)]);
    }

    #[test]
    fn leading_space_is_trimmed_from_offsets() {
        let text = "a  Bóreas";
        let encoded = Encoded {
            ids: vec![1, 2],
            offsets: vec![(0, 1), (1, text.len())],
            word_start: vec![true, true],
        };
        assert_eq!(
            normalize_offsets(text, &encoded).unwrap(),
            vec![(0, 1), (3, text.len())]
        );
    }

    #[test]
    fn invalid_offsets_are_rejected() {
        let text = "Ñandú";
        let outside = Encoded {
            ids: vec![1],
            offsets: vec![(0, 99)],
            word_start: vec![true],
        };
        assert!(matches!(
            normalize_offsets(text, &outside),
            Err(NerError::InvalidOffsets { index: 0 })
        ));
        let mid_char = Encoded {
            ids: vec![1],
            offsets: vec![(1, 3)],
            word_start: vec![true],
        };
        assert!(matches!(
            normalize_offsets(text, &mid_char),
            Err(NerError::InvalidOffsets { index: 0 })
        ));
        let mismatch = Encoded {
            ids: vec![1, 2],
            offsets: vec![(0, 1)],
            word_start: vec![true, true],
        };
        assert!(matches!(
            normalize_offsets(text, &mismatch),
            Err(NerError::InconsistentEncoding)
        ));
    }

    #[test]
    fn labels_are_parsed_and_validated() {
        let config = config();
        assert_eq!(config.label_count(), 9);
        assert_eq!(config.window, NerConfig::DEFAULT_WINDOW);
        assert_eq!(config.overlap, NerConfig::DEFAULT_OVERLAP);
        assert_eq!((config.window, config.overlap), (512, 64));
        assert!(matches!(
            NerConfig::new(&["O", "PER"], SPECIAL),
            Err(NerError::InvalidLabel { index: 1 })
        ));
        assert!(matches!(
            NerConfig::new(&["O", "B-"], SPECIAL),
            Err(NerError::InvalidLabel { index: 1 })
        ));
        assert!(matches!(
            NerConfig::new::<&str>(&[], SPECIAL),
            Err(NerError::InvalidConfig(_))
        ));
        assert!(config.clone().with_window(2, 0).is_err());
        assert!(config.clone().with_window(6, 4).is_err());
        assert!(config.with_window(6, 3).is_ok());
    }

    fn span(kind: NerKind, score: f32) -> NerSpan {
        NerSpan {
            start: 0,
            end: 2,
            kind,
            score,
        }
    }

    #[test]
    fn confidence_follows_threshold_and_location_is_always_low() {
        for kind in [NerKind::Person, NerKind::Organization] {
            assert_eq!(span(kind, 0.79).confidence(), Confidence::Low);
            assert_eq!(span(kind, 0.80).confidence(), Confidence::Medium);
            assert_eq!(span(kind, 0.99).confidence(), Confidence::Medium);
        }
        assert_eq!(span(NerKind::Location, 0.79).confidence(), Confidence::Low);
        assert_eq!(span(NerKind::Location, 0.80).confidence(), Confidence::Low);
        assert_eq!(span(NerKind::Location, 1.0).confidence(), Confidence::Low);
    }

    #[test]
    fn error_messages_carry_no_text() {
        let error = NerError::InvalidOffsets { index: 3 };
        assert_eq!(error.to_string(), "token 3 has offsets outside the text");
    }
}
