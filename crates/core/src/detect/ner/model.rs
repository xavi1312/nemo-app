//! An installed model loaded from its directory.

use std::path::Path;

use super::{Manifest, NerError, NerSpan, Recognizer};
use crate::progress::{CancellationToken, ProgressSink};

/// Whether this build can run NER: true on every target when the `ner`
/// feature is on (ONNX Runtime, or `tract` on macOS Intel). A build without
/// the feature does not have this module at all.
pub const fn available() -> bool {
    cfg!(ner_runtime)
}

/// A model loaded from an installed model directory, ready to run.
pub struct NerModel {
    manifest: Manifest,
    inner: Inner,
}

#[cfg(ner_ort)]
type EngineImpl = super::ort_engine::OrtEngine;
#[cfg(ner_tract)]
type EngineImpl = super::tract_engine::TractEngine;

struct Inner {
    config: super::NerConfig,
    encoder: super::tokenizer::TokenizerEncoder,
    engine: EngineImpl,
}

impl std::fmt::Debug for NerModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NerModel")
            .field("version", &self.manifest.version())
            .finish_non_exhaustive()
    }
}

impl NerModel {
    /// Loads the model in `dir`: validates `manifest.json` and the declared
    /// file sizes (see [`Manifest::read`]), then loads the tokenizer and
    /// creates the inference engine. This is slow (seconds) and uses several
    /// hundred MiB, so callers load it once and only when needed.
    pub fn load(dir: &Path) -> Result<Self, NerError> {
        let manifest = Manifest::read(dir)?;
        let config = super::NerConfig::new(manifest.labels(), manifest.special_tokens())?;
        let encoder =
            super::tokenizer::TokenizerEncoder::from_file(&dir.join(super::TOKENIZER_FILE))?;
        let model_path = dir.join(super::MODEL_FILE);
        #[cfg(ner_ort)]
        let engine = EngineImpl::load(&model_path, config.label_count())?;
        #[cfg(ner_tract)]
        let engine = EngineImpl::load(&model_path, config.label_count(), config.window())?;
        Ok(Self {
            manifest,
            inner: Inner {
                config,
                encoder,
                engine,
            },
        })
    }

    /// Manifest of the loaded model.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

impl Recognizer for NerModel {
    fn recognize(
        &mut self,
        text: &str,
        cancel: &CancellationToken,
        progress: &dyn ProgressSink,
    ) -> Result<Vec<NerSpan>, NerError> {
        let inner = &mut self.inner;
        super::recognize(
            text,
            &inner.encoder,
            &mut inner.engine,
            &inner.config,
            cancel,
            progress,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NerModel>();
    }

    #[test]
    fn ner_is_available_on_every_target() {
        assert!(available());
    }

    #[test]
    fn missing_directory_fails_to_load() {
        let dir = std::env::temp_dir().join("nemo-ner-test-no-such-model-dir");
        let error = NerModel::load(&dir).unwrap_err();
        assert!(matches!(error, NerError::NotInstalled));
    }

    #[test]
    fn invalid_tokenizer_or_model_fails_to_load() {
        use super::super::manifest::tests::TempDir;
        use super::super::{MANIFEST_FILE, MODEL_FILE, TOKENIZER_FILE};

        let hash = "0".repeat(64);
        let write = |dir: &TempDir, tokenizer: &[u8], model: &[u8]| {
            dir.write(TOKENIZER_FILE, tokenizer);
            dir.write(MODEL_FILE, model);
            let manifest = serde_json::json!({
                "format": 1,
                "version": "1",
                "labels": ["O", "B-PER", "I-PER"],
                "source": "Invented test model",
                "license": "Invented-1.0",
                "special_tokens": { "bos": 0, "eos": 2, "pad": 1 },
                "files": {
                    MODEL_FILE: { "sha256": hash, "size": model.len() },
                    TOKENIZER_FILE: { "sha256": hash, "size": tokenizer.len() },
                },
            });
            dir.write(MANIFEST_FILE, manifest.to_string().as_bytes());
        };

        let dir = TempDir::new();
        write(&dir, b"not a tokenizer", b"not a model");
        let error = NerModel::load(dir.path()).unwrap_err();
        assert!(matches!(error, NerError::TokenizerLoad));
        assert_eq!(error.to_string(), "cannot load the model tokenizer");

        let dir = TempDir::new();
        let tokenizer = super::super::tokenizer::tests::TOKENIZER_JSON.as_bytes();
        write(&dir, tokenizer, b"not a model");
        let error = NerModel::load(dir.path()).unwrap_err();
        assert!(matches!(error, NerError::SessionCreation));
        assert_eq!(error.to_string(), "cannot create the inference session");
    }
}
