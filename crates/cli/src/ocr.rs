//! Turns OCR on or off for `nemo process`, like `ner` does for NER.
//!
//! OCR runs by default when a compatible model is installed. Without a model
//! the run goes on as before (scanned PDFs need OCR, images are skipped) and
//! one line at the end says how to install it; a damaged or incompatible
//! model stops the run, never falling back in silence.
//!
//! The model is loaded here, once, only when the plan has an image: images
//! are read in this process. PDFs are read by `nemo extract-worker`, which
//! gets the model directory and loads it itself on its first page without
//! text; so for a plan with only PDFs the manifest alone is checked.

use nemo_core::{FileStatus, Plan, Report};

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
pub fn attach(disabled: bool, plan: &Plan) -> anyhow::Result<(OcrState, Option<OcrRuntime>)> {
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
        Err(error) => Err(damaged(&error)),
    }
}

/// Without the `ocr` feature this build never runs OCR.
#[cfg(not(feature = "ocr"))]
pub fn attach(disabled: bool, _plan: &Plan) -> anyhow::Result<(OcrState, Option<OcrRuntime>)> {
    Ok((
        if disabled {
            OcrState::Disabled
        } else {
            OcrState::Unavailable
        },
        None,
    ))
}

#[cfg(feature = "ocr")]
fn damaged(cause: &nemo_core::ocr::OcrError) -> anyhow::Error {
    anyhow::anyhow!(
        "the OCR model is damaged or incompatible ({cause}); \
         reinstall it with `nemo model install ocr`"
    )
}

/// Whether some planned file is an image.
#[cfg(feature = "ocr")]
fn has_images(plan: &Plan) -> bool {
    plan.files
        .iter()
        .any(|file| nemo_core::Format::from_path(&file.input) == Some(nemo_core::Format::Image))
}

/// The one line that suggests installing the model: shown when no model is
/// installed and a file needed it (a PDF without text, or an image).
pub fn install_hint(state: &OcrState, report: &Report) -> Option<&'static str> {
    if *state != OcrState::NoModel {
        return None;
    }
    let needed = report.files.iter().any(|file| match &file.status {
        FileStatus::NeedsOcr => true,
        FileStatus::Skipped { reason } => reason == nemo_core::IMAGE_WITHOUT_OCR,
        _ => false,
    });
    needed.then_some(
        "nemo: some files need OCR (scanned PDFs, images); \
         install the OCR model with `nemo model install ocr`",
    )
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

    fn report(statuses: Vec<FileStatus>) -> Report {
        let files = statuses
            .into_iter()
            .map(|status| nemo_core::FileReport {
                input: "a".into(),
                output: None,
                status,
                counts: Default::default(),
                uncertain: Vec::new(),
                renamed_from: None,
                skipped_parts: 0,
                ocr_pages: 0,
                format: None,
            })
            .collect();
        Report {
            version: "0",
            files,
            distinct: Default::default(),
        }
    }

    #[test]
    fn the_hint_appears_only_without_a_model_and_when_a_file_needed_one() {
        let needs = report(vec![FileStatus::Ok, FileStatus::NeedsOcr]);
        let image = report(vec![FileStatus::Skipped {
            reason: nemo_core::IMAGE_WITHOUT_OCR.to_owned(),
        }]);
        let other = report(vec![FileStatus::Skipped {
            reason: "unsupported format (.doc).".to_owned(),
        }]);
        assert!(install_hint(&OcrState::NoModel, &needs).is_some());
        assert!(install_hint(&OcrState::NoModel, &image).is_some());
        assert!(install_hint(&OcrState::NoModel, &other).is_none());
        assert!(install_hint(&OcrState::Disabled, &needs).is_none());
        assert!(install_hint(&OcrState::Unavailable, &image).is_none());
        assert!(install_hint(&OcrState::On("1".to_owned()), &needs).is_none());
    }
}
