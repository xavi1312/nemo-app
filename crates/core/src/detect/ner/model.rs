//! An installed model loaded from its directory.

use std::path::Path;

use super::{Manifest, NerError, NerSpan, Recognizer};
use crate::progress::{CancellationToken, ProgressSink};

/// Whether this build can run NER. It is `false` on targets without
/// prebuilt ONNX Runtime binaries (macOS Intel).
pub const fn available() -> bool {
    cfg!(ner_runtime)
}

/// A model loaded from an installed model directory, ready to run.
pub struct NerModel {
    manifest: Manifest,
    inner: Inner,
}

#[cfg(ner_runtime)]
struct Inner {
    config: super::NerConfig,
    encoder: super::runtime::TokenizerEncoder,
    engine: super::runtime::OrtEngine,
}

/// Without a runtime no model can be loaded, so `NerModel` is never built.
#[cfg(not(ner_runtime))]
enum Inner {}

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
    /// creates the ONNX Runtime session. This is slow (seconds) and uses
    /// several hundred MiB, so callers load it once and only when needed.
    pub fn load(dir: &Path) -> Result<Self, NerError> {
        #[cfg(ner_runtime)]
        {
            let manifest = Manifest::read(dir)?;
            let config = super::NerConfig::new(manifest.labels(), manifest.special_tokens())?;
            let encoder =
                super::runtime::TokenizerEncoder::from_file(&dir.join(super::TOKENIZER_FILE))?;
            let engine = super::runtime::OrtEngine::load(
                &dir.join(super::MODEL_FILE),
                config.label_count(),
            )?;
            Ok(Self {
                manifest,
                inner: Inner {
                    config,
                    encoder,
                    engine,
                },
            })
        }
        #[cfg(not(ner_runtime))]
        {
            let _ = dir;
            Err(NerError::UnavailablePlatform)
        }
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
        #[cfg(ner_runtime)]
        {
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
        #[cfg(not(ner_runtime))]
        {
            let _ = (text, cancel, progress);
            match self.inner {}
        }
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
    fn availability_follows_the_platform() {
        let expected = !(cfg!(target_os = "macos") && cfg!(target_arch = "x86_64"));
        assert_eq!(available(), expected);
    }

    #[test]
    fn missing_directory_fails_to_load() {
        let dir = std::env::temp_dir().join("nemo-ner-test-no-such-model-dir");
        let error = NerModel::load(&dir).unwrap_err();
        if available() {
            assert!(matches!(error, NerError::NotInstalled));
        } else {
            assert!(matches!(error, NerError::UnavailablePlatform));
            assert_eq!(error.to_string(), "NER is not available on this platform");
        }
    }

    #[test]
    #[cfg(ner_runtime)]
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
        let tokenizer = super::super::runtime::tests::TOKENIZER_JSON.as_bytes();
        write(&dir, tokenizer, b"not a model");
        let error = NerModel::load(dir.path()).unwrap_err();
        assert!(matches!(error, NerError::SessionCreation));
        assert_eq!(error.to_string(), "cannot create the inference session");
    }
}
