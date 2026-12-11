//! Problems shown to the user. Known ones carry a code, so the UI words them
//! itself with `@tr()` (see `AppState.problem-text`); any other keeps the
//! English message of the core. None ever contains a detected value.

use nemo_core::MapError as LoadError;
use nemo_host::{MapError, TermsError};

/// Codes the UI translates; keep in step with `AppState.problem-text`.
pub mod code {
    /// Shown as its English detail.
    pub const OTHER: i32 = 0;
    pub const RECOVERY_INSIDE_OUTPUT: i32 = 1;
    pub const RECOVERY_CLASHES: i32 = 2;
    pub const RECOVERY_IN_USE: i32 = 3;
    pub const RECOVERY_CHANGED: i32 = 4;
    pub const RECOVERY_WRONG_PASSWORD: i32 = 5;
    pub const RECOVERY_NOT_FOUND: i32 = 6;
    pub const RECOVERY_DAMAGED: i32 = 7;
    pub const RECOVERY_NEWER: i32 = 8;
    pub const RECOVERY_ACCESS: i32 = 9;
    /// The outputs were written but the recovery file was not saved.
    pub const RECOVERY_NOT_SAVED: i32 = 10;
    /// The installed OCR model cannot be used.
    pub const OCR_DAMAGED: i32 = 11;
    /// The installed NER model cannot be used.
    pub const NER_DAMAGED: i32 = 12;
    /// «Save» was pressed without an output.
    pub const OUTPUT_REQUIRED: i32 = 13;
    /// The documents at Save are not the ones that were analyzed.
    pub const INPUTS_CHANGED: i32 = 14;
    /// The terms list is inside the output folder.
    pub const TERMS_INSIDE_OUTPUT: i32 = 15;
    /// The terms list is a document, an output, the report or the recovery file.
    pub const TERMS_CLASHES: i32 = 16;
    /// The terms list cannot be read.
    pub const TERMS_UNREADABLE: i32 = 17;
    /// The terms list is not UTF-8 text.
    pub const TERMS_NOT_UTF8: i32 = 18;
    /// The outputs were written but the terms list could not be updated.
    pub const TERMS_NOT_SAVED: i32 = 19;
    /// The output file does not end in the extension of the chosen format
    /// (`AppState.output-extension`).
    pub const OUTPUT_EXTENSION: i32 = 20;
    /// An output file was chosen for several documents or a folder.
    pub const FILE_OUTPUT_NEEDS_ONE_FILE: i32 = 21;
    /// The output would be written over one of the documents.
    pub const OUTPUT_IS_INPUT: i32 = 22;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: i32,
    /// English text, shown when `code` is [`code::OTHER`].
    pub detail: String,
}

impl Problem {
    pub fn new(code: i32, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl From<String> for Problem {
    fn from(detail: String) -> Self {
        Self::new(code::OTHER, detail)
    }
}

impl From<&str> for Problem {
    fn from(detail: &str) -> Self {
        Self::new(code::OTHER, detail)
    }
}

impl From<&MapError> for Problem {
    fn from(err: &MapError) -> Self {
        let code = match err {
            MapError::InsideOutput => code::RECOVERY_INSIDE_OUTPUT,
            MapError::ClashesWithRun => code::RECOVERY_CLASHES,
            MapError::InUse(_) => code::RECOVERY_IN_USE,
            MapError::Changed => code::RECOVERY_CHANGED,
            MapError::Lock(_) => code::RECOVERY_ACCESS,
            MapError::Load(load) => return load.into(),
        };
        Self::new(code, err.to_string())
    }
}

impl From<&TermsError> for Problem {
    /// A line error keeps its English detail: it names the line and the
    /// reason, never the value.
    fn from(err: &TermsError) -> Self {
        let code = match err {
            TermsError::InsideOutput => code::TERMS_INSIDE_OUTPUT,
            TermsError::ClashesWithRun => code::TERMS_CLASHES,
            TermsError::Read(_) => code::TERMS_UNREADABLE,
            TermsError::NotUtf8 => code::TERMS_NOT_UTF8,
            TermsError::Write(_) => code::TERMS_NOT_SAVED,
            TermsError::Invalid(_) => code::OTHER,
        };
        Self::new(code, err.to_string())
    }
}

impl From<&LoadError> for Problem {
    fn from(err: &LoadError) -> Self {
        let code = match err {
            LoadError::NotFound => code::RECOVERY_NOT_FOUND,
            LoadError::WrongPassword => code::RECOVERY_WRONG_PASSWORD,
            LoadError::Corrupt => code::RECOVERY_DAMAGED,
            LoadError::UnsupportedVersion(_) => code::RECOVERY_NEWER,
            LoadError::Encrypt | LoadError::Io { .. } => code::RECOVERY_ACCESS,
        };
        Self::new(code, err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_errors_get_their_own_codes() {
        assert_eq!(
            Problem::from(&LoadError::WrongPassword).code,
            code::RECOVERY_WRONG_PASSWORD
        );
        assert_eq!(
            Problem::from(&MapError::Load(LoadError::Corrupt)).code,
            code::RECOVERY_DAMAGED
        );
        assert_eq!(
            Problem::from(&MapError::InsideOutput).code,
            code::RECOVERY_INSIDE_OUTPUT
        );
        assert_eq!(Problem::from("anything").code, code::OTHER);
    }

    #[test]
    fn terms_errors_get_codes_and_a_line_error_keeps_its_detail_without_the_value() {
        assert_eq!(
            Problem::from(&TermsError::InsideOutput).code,
            code::TERMS_INSIDE_OUTPUT
        );
        assert_eq!(
            Problem::from(&TermsError::ClashesWithRun).code,
            code::TERMS_CLASHES
        );
        let invalid =
            TermsError::from(nemo_core::TermList::parse("person Invented Name\n").unwrap_err());
        let problem = Problem::from(&invalid);
        assert_eq!(problem.code, code::OTHER);
        assert!(problem.detail.contains("line 1"), "{}", problem.detail);
        assert!(!problem.detail.contains("Invented"), "{}", problem.detail);
    }
}
