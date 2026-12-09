//! Real [`Encoder`]: the `tokenizers` crate.
//!
//! Errors from the library are dropped and replaced by fixed [`NerError`]
//! variants, because their messages could quote the input.

use std::path::Path;

use tokenizers::Tokenizer;

use super::{Encoded, Encoder, NerError};

/// Metaspace marker that starts a word in SentencePiece tokens.
const METASPACE: char = '\u{2581}';

/// Tokenizer loaded from `tokenizer.json`, with truncation and padding
/// disabled (windows are built by [`super::recognize`]).
pub(crate) struct TokenizerEncoder {
    tokenizer: Tokenizer,
}

impl TokenizerEncoder {
    pub(crate) fn from_file(path: &Path) -> Result<Self, NerError> {
        let mut tokenizer = Tokenizer::from_file(path).map_err(|_| NerError::TokenizerLoad)?;
        tokenizer
            .with_truncation(None)
            .map_err(|_| NerError::TokenizerLoad)?;
        tokenizer.with_padding(None);
        Ok(Self { tokenizer })
    }
}

impl Encoder for TokenizerEncoder {
    /// Encodes without special tokens. Offsets are byte offsets; a token
    /// starts a word when it carries the metaspace prefix or follows a lone
    /// metaspace token.
    fn encode(&self, text: &str) -> Result<Encoded, NerError> {
        let encoding = self
            .tokenizer
            .encode(text, false)
            .map_err(|_| NerError::Tokenizer)?;
        let tokens = encoding.get_tokens();
        let mut word_start = Vec::with_capacity(tokens.len());
        let mut after_lone_metaspace = false;
        for token in tokens {
            word_start.push(after_lone_metaspace || token.starts_with(METASPACE));
            after_lone_metaspace = token.chars().eq([METASPACE]);
        }
        Ok(Encoded {
            ids: encoding.get_ids().iter().map(|&id| i64::from(id)).collect(),
            offsets: encoding.get_offsets().to_vec(),
            word_start,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::Engine;
    use super::super::manifest::tests::TempDir;
    use super::*;

    /// Tiny invented Unigram tokenizer with a metaspace pre-tokenizer. It
    /// declares truncation and padding to check that both are disabled.
    pub(crate) const TOKENIZER_JSON: &str = r#"{
  "version": "1.0",
  "truncation": { "direction": "Right", "max_length": 2, "strategy": "LongestFirst", "stride": 0 },
  "padding": { "strategy": { "Fixed": 16 }, "direction": "Right", "pad_to_multiple_of": null, "pad_id": 1, "pad_type_id": 0, "pad_token": "<pad>" },
  "added_tokens": [],
  "normalizer": null,
  "pre_tokenizer": { "type": "Metaspace", "replacement": "▁", "prepend_scheme": "always", "split": true },
  "post_processor": null,
  "decoder": null,
  "model": {
    "type": "Unigram",
    "unk_id": 0,
    "byte_fallback": false,
    "vocab": [
      ["<unk>", 0.0], ["<pad>", 0.0], ["▁", -3.0], ["▁Ona", -1.0], ["▁Bó", -1.0],
      ["reas", -1.0], [",", -1.0], ["(", -1.0], [")", -1.0], ["Ferrer", -1.0],
      ["▁de", -1.0]
    ]
  }
}"#;

    fn encoder() -> TokenizerEncoder {
        let dir = TempDir::new();
        dir.write("tokenizer.json", TOKENIZER_JSON.as_bytes());
        TokenizerEncoder::from_file(&dir.path().join("tokenizer.json")).unwrap()
    }

    #[test]
    fn encodes_ids_byte_offsets_and_word_starts() {
        let text = "Ona  Bóreas, de (Ferrer)";
        let encoded = encoder().encode(text).unwrap();
        let pieces: Vec<&str> = encoded
            .offsets
            .iter()
            .map(|&(start, end)| &text[start..end])
            .collect();
        assert_eq!(
            pieces,
            [
                "Ona", " ", " Bó", "reas", ",", " de", " ", "(", "Ferrer", ")"
            ]
        );
        assert_eq!(encoded.ids, [3, 2, 4, 5, 6, 10, 2, 7, 9, 8]);
        assert_eq!(
            encoded.word_start,
            [
                true, true, true, false, false, true, true, true, false, false
            ]
        );
    }

    #[test]
    fn spans_come_out_with_byte_offsets() {
        /// Labels `Bó` (B-PER), `reas` (I-PER) and `(` (B-PER) as persons.
        /// `(` starts the word `(Ferrer)` after a lone metaspace, so the
        /// word is a person and its brackets are trimmed.
        struct Fake;
        impl Engine for Fake {
            fn logits(&mut self, ids: &[i64], _mask: &[i64]) -> Result<Vec<f32>, NerError> {
                let mut logits = vec![0.0; ids.len() * 3];
                for (row, id) in ids.iter().enumerate() {
                    let label = match id {
                        4 | 7 => 1,
                        5 => 2,
                        _ => 0,
                    };
                    logits[row * 3 + label] = 5.0;
                }
                Ok(logits)
            }
        }
        let special = super::super::SpecialTokens {
            bos: 0,
            eos: 1,
            pad: 1,
        };
        let config = super::super::NerConfig::new(&["O", "B-PER", "I-PER"], special).unwrap();
        let text = "Ona  Bóreas, de (Ferrer)";
        let spans = super::super::recognize(
            text,
            &encoder(),
            &mut Fake,
            &config,
            &crate::progress::CancellationToken::new(),
            &crate::progress::NoProgress,
        )
        .unwrap();
        let found: Vec<&str> = spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(found, ["Bóreas", "Ferrer"]);
    }

    #[test]
    fn empty_text_has_no_tokens() {
        let encoded = encoder().encode("").unwrap();
        assert!(encoded.ids.is_empty());
    }

    #[test]
    fn invalid_tokenizer_file_fails() {
        let dir = TempDir::new();
        dir.write("tokenizer.json", b"{\"model\": 3}");
        let error = TokenizerEncoder::from_file(&dir.path().join("tokenizer.json"));
        assert!(matches!(error, Err(NerError::TokenizerLoad)));
    }
}
