//! Turns OCR on or off for a run, like `ner` does for NER.
//!
//! OCR runs by default when a compatible model is installed. Without a model
//! the run goes on as before (scanned PDFs need OCR, images are skipped) and
//! one line at the end says how to install it; a damaged or incompatible
//! model stops the run, never falling back in silence.
//!
//! The model is loaded here, once, only when the plan has an image: images
//! are read in this process. PDFs are read by the extract worker, which
//! gets the model directory and loads it itself on its first page without
//! text; so for a plan with only PDFs the manifest alone is checked.

use nemo_core::Plan;

/// Why the OCR model could not be attached.
#[derive(Debug, thiserror::Error)]
pub enum OcrAttachError {
    /// The installed model is damaged or incompatible; it must be reinstalled.
    #[error("the OCR model is damaged or incompatible ({0})")]
    Damaged(String),
}

/// Whether OCR runs, for the report header.
// With the `ocr` feature `Unavailable` is never built, and without it neither
// `On` nor `NoModel` are.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrState {
    /// The model with this version is used.
    On(String),
    NoModel,
    Disabled,
    Unavailable,
}

impl OcrState {
    /// Text of the `OCR:` line of the report header.
    pub fn header(&self) -> String {
        match self {
            Self::On(version) => format!("on (model {version})"),
            Self::NoModel => "off (no model installed)".to_owned(),
            Self::Disabled => "off (--no-ocr)".to_owned(),
            Self::Unavailable => "off (not available on this platform)".to_owned(),
        }
    }

    pub fn is_on(&self) -> bool {
        matches!(self, Self::On(_))
    }
}

/// The OCR model of a run, ready to read pages.
// Without the `ocr` feature there is never one.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
pub struct OcrRuntime {
    #[cfg(feature = "ocr")]
    dir: std::path::PathBuf,
    /// For images; PDFs are read by a child process with its own copy.
    #[cfg(feature = "ocr")]
    model: std::sync::Mutex<nemo_core::ocr::Ocr>,
}

#[cfg(feature = "ocr")]
impl OcrRuntime {
    /// Directory of the installed model, which a child process loads from.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Runs `f` with the model of this process.
    pub fn with_model<T>(&self, f: impl FnOnce(&mut nemo_core::ocr::Ocr) -> T) -> T {
        // A panic while reading an image is caught in the core, so the lock
        // is never poisoned in practice; if it is, the model is still usable.
        let mut model = self
            .model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut model)
    }
}

/// Decides whether OCR runs. The model is loaded when `plan` has an image;
/// otherwise its manifest alone decides what the header says. Fails when the
/// installed model is damaged or incompatible.
#[cfg(feature = "ocr")]
pub fn attach(
    disabled: bool,
    plan: &Plan,
) -> Result<(OcrState, Option<OcrRuntime>), OcrAttachError> {
    use nemo_core::ocr::{Ocr, OcrError, OcrModel, installed_version};

    if disabled {
        return Ok((OcrState::Disabled, None));
    }
    let Some(dir) = crate::model_dir::ocr_model_dir() else {
        return Ok((OcrState::NoModel, None));
    };
    let loaded = if has_images(plan) {
        OcrModel::load(&dir).map(|model| (model.version().to_owned(), Ocr::loaded(model)))
    } else {
        installed_version(&dir).map(|version| (version, Ocr::lazy(&dir)))
    };
    match loaded {
        Ok((version, model)) => Ok((
            OcrState::On(version),
            Some(OcrRuntime {
                dir,
                model: std::sync::Mutex::new(model),
            }),
        )),
        Err(OcrError::NotInstalled) => Ok((OcrState::NoModel, None)),
        Err(error) => Err(OcrAttachError::Damaged(error.to_string())),
    }
}

/// Without the `ocr` feature this build never runs OCR.
#[cfg(not(feature = "ocr"))]
pub fn attach(
    disabled: bool,
    _plan: &Plan,
) -> Result<(OcrState, Option<OcrRuntime>), OcrAttachError> {
    Ok((
        if disabled {
            OcrState::Disabled
        } else {
            OcrState::Unavailable
        },
        None,
    ))
}

/// Whether some planned file is an image.
#[cfg(feature = "ocr")]
fn has_images(plan: &Plan) -> bool {
    plan.files
        .iter()
        .any(|file| nemo_core::Format::from_path(&file.input) == Some(nemo_core::Format::Image))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_lines_follow_the_spec() {
        assert_eq!(OcrState::On("3".to_owned()).header(), "on (model 3)");
        assert_eq!(OcrState::NoModel.header(), "off (no model installed)");
        assert_eq!(OcrState::Disabled.header(), "off (--no-ocr)");
        assert_eq!(
            OcrState::Unavailable.header(),
            "off (not available on this platform)"
        );
    }
}
