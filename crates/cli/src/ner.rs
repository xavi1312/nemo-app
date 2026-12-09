//! Turns named-entity recognition on or off for `nemo process`.
//!
//! NER runs by default when a compatible model is installed. Without a model
//! the run uses the rules only and one line says how to install it; a
//! damaged or incompatible model stops the run, never falling back to the
//! rules in silence.

use nemo_core::{Detector, Plan};

/// Whether NER runs, for the report header.
// Without the `ner` feature only `Disabled` and `Unavailable` are built.
#[cfg_attr(not(feature = "ner"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NerState {
    /// The model with this version is used.
    On(String),
    NoModel,
    Disabled,
    Unavailable,
}

impl NerState {
    /// Text of the `NER:` line of the report header.
    pub fn header(&self) -> String {
        match self {
            Self::On(version) => format!("on (model {version})"),
            Self::NoModel => "off (no model installed)".to_owned(),
            Self::Disabled => "off (--no-ner)".to_owned(),
            Self::Unavailable => "off (not available on this platform)".to_owned(),
        }
    }
}

/// Attaches the installed model to `detector` unless `disabled`.
///
/// The model is loaded only when `plan` has a file that can be analyzed
/// (images only when `images` says OCR reads them); otherwise its manifest
/// alone decides what the header says. Fails when the installed model is
/// damaged or incompatible.
#[cfg(feature = "ner")]
pub fn attach(
    detector: &mut Detector,
    disabled: bool,
    plan: &Plan,
    images: bool,
) -> anyhow::Result<NerState> {
    use nemo_core::DetectError;
    use nemo_core::detect::ner::{Manifest, NerError, available};

    if disabled {
        return Ok(NerState::Disabled);
    }
    if !available() {
        return Ok(NerState::Unavailable);
    }
    let Some(dir) = crate::model_dir::ner_model_dir() else {
        return Ok(no_model());
    };
    if !has_files_to_analyze(plan, images) {
        return match Manifest::read(&dir) {
            Ok(manifest) => Ok(NerState::On(manifest.version().to_owned())),
            Err(NerError::NotInstalled) => Ok(no_model()),
            Err(error) => Err(damaged(&error)),
        };
    }
    match detector.load_ner_model(&dir) {
        Ok(()) => Ok(NerState::On(
            detector.ner_model_version().unwrap_or_default().to_owned(),
        )),
        Err(DetectError::NerModelNotInstalled) => Ok(no_model()),
        Err(DetectError::NerUnavailable) => Ok(NerState::Unavailable),
        Err(DetectError::NerModel(error)) => Err(damaged(&error)),
        Err(error) => Err(error.into()),
    }
}

/// Without the `ner` feature this build never runs NER.
#[cfg(not(feature = "ner"))]
pub fn attach(
    _detector: &mut Detector,
    disabled: bool,
    _plan: &Plan,
    _images: bool,
) -> anyhow::Result<NerState> {
    Ok(if disabled {
        NerState::Disabled
    } else {
        NerState::Unavailable
    })
}

#[cfg(feature = "ner")]
fn no_model() -> NerState {
    eprintln!(
        "nemo: no NER model installed, so only the rules run; \
         install one with `nemo model install`"
    );
    NerState::NoModel
}

#[cfg(feature = "ner")]
fn damaged(cause: &nemo_core::detect::ner::NerError) -> anyhow::Error {
    anyhow::anyhow!(
        "the NER model is damaged or incompatible ({cause}); \
         reinstall it with `nemo model install`"
    )
}

/// Whether some planned file has a format that can be extracted. Images can
/// only when `images`: without OCR they are skipped.
#[cfg(feature = "ner")]
fn has_files_to_analyze(plan: &Plan, images: bool) -> bool {
    plan.files
        .iter()
        .any(|file| match nemo_core::Format::from_path(&file.input) {
            Some(nemo_core::Format::Image) => images,
            other => other.is_some(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_lines_follow_the_spec() {
        assert_eq!(NerState::On("3".to_owned()).header(), "on (model 3)");
        assert_eq!(NerState::NoModel.header(), "off (no model installed)");
        assert_eq!(NerState::Disabled.header(), "off (--no-ner)");
        assert_eq!(
            NerState::Unavailable.header(),
            "off (not available on this platform)"
        );
    }
}
