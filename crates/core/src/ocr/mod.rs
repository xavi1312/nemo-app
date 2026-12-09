//! Local OCR of scanned pages and images with PaddleOCR PP-OCRv5 models
//! (text detector plus Latin text recognizer) run on the pure-Rust `tract`.
//!
//! The caller decodes the image into a [`GrayPage`] and gives the model
//! directory; this module never touches the network, reads no environment
//! variables and never puts recognized text in an error.

mod manifest;
mod pipeline;
mod tract_engine;

use std::path::{Path, PathBuf};

use thiserror::Error;

use manifest::{DET_FILE, DICT_FILE, Manifest, REC_FILE};
use tract_engine::TractEngine;

pub use manifest::MANIFEST_FILE;

/// Largest page or image that is read, in pixels (50 megapixels).
pub const MAX_PAGE_PIXELS: u64 = 50_000_000;

/// Why a model could not be loaded or a page could not be read. No variant
/// holds text from a document.
#[derive(Debug, Error)]
pub enum OcrError {
    #[error("no OCR model is installed")]
    NotInstalled,
    #[error("cannot read the OCR model manifest")]
    ManifestRead(#[source] std::io::Error),
    #[error("the OCR model manifest is not valid JSON")]
    ManifestSyntax(#[source] serde_json::Error),
    #[error(
        "incompatible OCR model: manifest format {found} is not supported (expected {supported})"
    )]
    UnsupportedFormat { found: u64, supported: u64 },
    #[error("invalid OCR model manifest: {0}")]
    InvalidManifest(&'static str),
    #[error("OCR model file {name} is missing")]
    MissingFile { name: String },
    #[error("cannot read OCR model file {name}")]
    FileRead {
        name: String,
        #[source]
        source: std::io::Error,
    },
    #[error("OCR model file {name} has {actual} bytes, expected {expected}")]
    FileSize {
        name: String,
        expected: u64,
        actual: u64,
    },
    #[error("the OCR model dictionary is empty or not valid UTF-8")]
    InvalidDictionary,
    #[error("cannot load the OCR model")]
    ModelLoad,
    #[error("the OCR model has unexpected inputs")]
    ModelInputs,
    #[error("the OCR model has unexpected outputs")]
    ModelOutputs,
    #[error("the OCR model output does not match its dictionary")]
    DictionaryMismatch,
    #[error("the OCR model failed to run")]
    Inference,
    #[error("the page data does not match its width and height")]
    InvalidPage,
    #[error("the page is too large to read with OCR (over {MAX_PAGE_PIXELS} pixels)")]
    PageTooLarge,
}

/// An owned 8-bit grayscale page: `width * height` bytes, row by row, 0 is
/// black.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayPage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl GrayPage {
    /// Wraps `pixels`, which must hold exactly `width * height` bytes, with
    /// both sides at least 1.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, OcrError> {
        let expected = u64::from(width) * u64::from(height);
        if width == 0 || height == 0 || pixels.len() as u64 != expected {
            return Err(OcrError::InvalidPage);
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

/// Raw output of one model run: the tensor shape and its values, row-major.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Output {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

/// The two models. `data` is a `[1, 3, height, width]` tensor, row-major.
pub(crate) trait Engine: Send {
    /// Text detector: returns the `[1, 1, H, W]` probability map.
    fn run_det(&mut self, height: usize, width: usize, data: Vec<f32>) -> Result<Output, OcrError>;

    /// Text recognizer for a line of height 48: returns `[1, steps, classes]`
    /// logits.
    fn run_rec(&mut self, width: usize, data: Vec<f32>) -> Result<Output, OcrError>;
}

/// An installed OCR model, ready to read pages.
pub struct OcrModel {
    engine: Box<dyn Engine>,
    dict: Vec<String>,
    version: String,
}

impl OcrModel {
    /// Loads the model package in `dir`: validates `manifest.json`, checks
    /// that `det.onnx`, `rec.onnx` and `dict.txt` have the declared size, and
    /// builds the inference plans. A missing manifest is
    /// [`OcrError::NotInstalled`]; anything else wrong is a damaged or
    /// incompatible model.
    ///
    /// The SHA-256 of the files is not recomputed here: it is verified once,
    /// when the model is installed.
    pub fn load(dir: &Path) -> Result<Self, OcrError> {
        let manifest = Manifest::read(dir)?;
        let dict = std::fs::read(dir.join(DICT_FILE)).map_err(|source| OcrError::FileRead {
            name: DICT_FILE.to_owned(),
            source,
        })?;
        let dict = parse_dictionary(&dict)?;
        let engine = TractEngine::load(&dir.join(DET_FILE), &dir.join(REC_FILE))?;
        Ok(Self::from_parts(
            Box::new(engine),
            dict,
            manifest.version().to_owned(),
        ))
    }

    pub(crate) fn from_parts(engine: Box<dyn Engine>, dict: Vec<String>, version: String) -> Self {
        Self {
            engine,
            dict,
            version,
        }
    }

    /// Version of the model package, shown in the report.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Reads the text of `page`: one line of text per `\n`, the pieces of a
    /// line separated by one space, in reading order. A page without text
    /// gives an empty string.
    pub fn recognize(&mut self, page: &GrayPage) -> Result<String, OcrError> {
        pipeline::recognize(self.engine.as_mut(), &self.dict, page)
    }
}

/// Version of the model package installed in `dir`, after validating its
/// manifest and the size of its files, without loading the model. Fails like
/// [`OcrModel::load`] when the model is missing, damaged or incompatible.
pub fn installed_version(dir: &Path) -> Result<String, OcrError> {
    Ok(Manifest::read(dir)?.version().to_owned())
}

/// The OCR model an extraction uses: either already loaded, or loaded from a
/// directory the first time a page needs it, so a run without anything to
/// read with OCR never pays for loading it.
#[derive(Debug)]
pub struct Ocr {
    state: State,
}

#[derive(Debug)]
enum State {
    Lazy(PathBuf),
    Loaded(Box<OcrModel>),
}

impl Ocr {
    /// Loads the model in `dir` on first use.
    pub fn lazy(dir: impl Into<PathBuf>) -> Self {
        Self {
            state: State::Lazy(dir.into()),
        }
    }

    /// Uses a model that is already loaded.
    pub fn loaded(model: OcrModel) -> Self {
        Self {
            state: State::Loaded(Box::new(model)),
        }
    }

    /// The model, loading it if this is the first use.
    pub(crate) fn model(&mut self) -> Result<&mut OcrModel, OcrError> {
        if let State::Lazy(dir) = &self.state {
            let model = OcrModel::load(dir)?;
            self.state = State::Loaded(Box::new(model));
        }
        match &mut self.state {
            State::Loaded(model) => Ok(model),
            State::Lazy(_) => Err(OcrError::NotInstalled),
        }
    }
}

impl std::fmt::Debug for OcrModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcrModel")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

fn parse_dictionary(bytes: &[u8]) -> Result<Vec<String>, OcrError> {
    let text = std::str::from_utf8(bytes).map_err(|_| OcrError::InvalidDictionary)?;
    let dict: Vec<String> = text.lines().map(str::to_owned).collect();
    if dict.is_empty() {
        return Err(OcrError::InvalidDictionary);
    }
    Ok(dict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_page_checks_its_size() {
        assert!(GrayPage::new(2, 3, vec![0; 6]).is_ok());
        for (w, h, len) in [(2, 3, 5), (2, 3, 7), (0, 3, 0), (3, 0, 0)] {
            assert!(matches!(
                GrayPage::new(w, h, vec![0; len]),
                Err(OcrError::InvalidPage)
            ));
        }
    }

    #[test]
    fn dictionary_lines_become_entries() {
        let dict = parse_dictionary("a\nñ\n·\n".as_bytes()).unwrap();
        assert_eq!(dict, ["a", "ñ", "·"]);
        assert!(matches!(
            parse_dictionary(b""),
            Err(OcrError::InvalidDictionary)
        ));
        assert!(matches!(
            parse_dictionary(&[0xff, 0xfe]),
            Err(OcrError::InvalidDictionary)
        ));
    }

    #[test]
    fn load_reports_a_missing_model() {
        let dir = std::env::temp_dir().join(format!("nemo-ocr-missing-{}", std::process::id()));
        assert!(matches!(OcrModel::load(&dir), Err(OcrError::NotInstalled)));
    }
}
