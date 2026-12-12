//! Turns OCR on or off for `nemo process`, with the messages of the command
//! line. The model handling lives in `nemo-host`.

use nemo_core::{FileStatus, Plan, Report};
pub use nemo_host::{OcrRuntime, OcrState};

/// Decides whether OCR runs. A damaged or incompatible model stops the run,
/// never falling back in silence.
pub fn attach(disabled: bool, plan: &Plan) -> anyhow::Result<(OcrState, Option<OcrRuntime>)> {
    nemo_host::attach_ocr(disabled, plan).map_err(|error| match error {
        nemo_host::OcrAttachError::Damaged(cause) => anyhow::anyhow!(
            "the OCR model is damaged or incompatible ({cause}); \
             reinstall it with `nemo model install ocr`"
        ),
    })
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
                removed: Default::default(),
                markdown_reason: None,
                blacked_out: false,
            })
            .collect();
        Report {
            version: "0",
            files,
            distinct: Default::default(),
            terms: None,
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
