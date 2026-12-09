//! `manifest.json` of an installed OCR model directory: parsing and validation.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::OcrError;

/// Name of the manifest inside a model directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Text detector, which the manifest must list.
pub(super) const DET_FILE: &str = "det.onnx";
/// Text recognizer, which the manifest must list.
pub(super) const REC_FILE: &str = "rec.onnx";
/// Characters of the recognizer, one per line, which the manifest must list.
pub(super) const DICT_FILE: &str = "dict.txt";
/// Value of the `model` field of an OCR package.
const MODEL_KIND: &str = "ocr";
/// The only manifest format this binary supports.
const MANIFEST_FORMAT: u64 = 1;
/// Upper bound for `manifest.json`, which is a few hundred bytes.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Validated manifest of an OCR model directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Manifest {
    version: String,
    files: BTreeMap<String, u64>,
}

#[derive(Deserialize)]
struct RawManifest {
    model: String,
    version: String,
    source: String,
    license: String,
    files: BTreeMap<String, RawFile>,
}

#[derive(Deserialize)]
struct RawFile {
    sha256: String,
    size: u64,
}

impl Manifest {
    /// Reads and validates `manifest.json` in `dir`, then checks that every
    /// listed file exists with the declared size.
    pub(super) fn read(dir: &Path) -> Result<Self, OcrError> {
        let path = dir.join(MANIFEST_FILE);
        let length = std::fs::metadata(&path)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => OcrError::NotInstalled,
                _ => OcrError::ManifestRead(error),
            })?
            .len();
        if length > MAX_MANIFEST_BYTES {
            return Err(OcrError::InvalidManifest("manifest too large"));
        }
        let json = std::fs::read_to_string(&path).map_err(OcrError::ManifestRead)?;
        let manifest = Self::parse(&json)?;
        manifest.check_files(dir)?;
        Ok(manifest)
    }

    /// The format is checked before anything else, so a newer manifest is
    /// reported as incompatible rather than malformed.
    fn parse(json: &str) -> Result<Self, OcrError> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(OcrError::ManifestSyntax)?;
        let format = value
            .get("format")
            .ok_or(OcrError::InvalidManifest("missing format"))?
            .as_u64()
            .ok_or(OcrError::InvalidManifest("format is not a number"))?;
        if format != MANIFEST_FORMAT {
            return Err(OcrError::UnsupportedFormat {
                found: format,
                supported: MANIFEST_FORMAT,
            });
        }
        let raw: RawManifest = serde_json::from_value(value).map_err(OcrError::ManifestSyntax)?;
        if raw.model != MODEL_KIND {
            return Err(OcrError::InvalidManifest("not an OCR model"));
        }
        for (value, message) in [
            (&raw.version, "empty or invalid version"),
            (&raw.source, "empty or invalid source"),
            (&raw.license, "empty or invalid license"),
        ] {
            if value.trim().is_empty() || value.chars().any(char::is_control) {
                return Err(OcrError::InvalidManifest(message));
            }
        }
        let mut files = BTreeMap::new();
        for (name, file) in raw.files {
            if !is_plain_file_name(&name) {
                return Err(OcrError::InvalidManifest("file name is not a plain name"));
            }
            if file.sha256.len() != 64
                || !file
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(OcrError::InvalidManifest("invalid SHA-256"));
            }
            files.insert(name, file.size);
        }
        for (required, message) in [
            (DET_FILE, "det.onnx is not listed"),
            (REC_FILE, "rec.onnx is not listed"),
            (DICT_FILE, "dict.txt is not listed"),
        ] {
            if !files.contains_key(required) {
                return Err(OcrError::InvalidManifest(message));
            }
        }
        Ok(Self {
            version: raw.version,
            files,
        })
    }

    fn check_files(&self, dir: &Path) -> Result<(), OcrError> {
        for (name, &size) in &self.files {
            let metadata = match std::fs::metadata(dir.join(name)) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => return Err(OcrError::MissingFile { name: name.clone() }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(OcrError::MissingFile { name: name.clone() });
                }
                Err(source) => {
                    return Err(OcrError::FileRead {
                        name: name.clone(),
                        source,
                    });
                }
            };
            if metadata.len() != size {
                return Err(OcrError::FileSize {
                    name: name.clone(),
                    expected: size,
                    actual: metadata.len(),
                });
            }
        }
        Ok(())
    }

    /// Model package version, shown in the report.
    pub(super) fn version(&self) -> &str {
        &self.version
    }
}

/// A single path component that stays inside the model directory.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name != MANIFEST_FILE
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// Temporary directory removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "nemo-ocr-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, content: &[u8]) {
            std::fs::write(self.0.join(name), content).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn manifest_json(files: &[(&str, u64)]) -> serde_json::Value {
        let files: serde_json::Map<String, serde_json::Value> = files
            .iter()
            .map(|(name, size)| {
                (
                    name.to_string(),
                    serde_json::json!({ "sha256": HASH, "size": size }),
                )
            })
            .collect();
        serde_json::json!({
            "format": 1,
            "model": "ocr",
            "version": "3",
            "source": "Invented test model",
            "license": "Invented-1.0",
            "files": files,
        })
    }

    const FILES: [(&str, u64); 3] = [(DET_FILE, 3), (REC_FILE, 3), (DICT_FILE, 2)];

    fn model_dir() -> TempDir {
        let dir = TempDir::new();
        dir.write(DET_FILE, b"det");
        dir.write(REC_FILE, b"rec");
        dir.write(DICT_FILE, b"a\n");
        dir.write(MANIFEST_FILE, manifest_json(&FILES).to_string().as_bytes());
        dir
    }

    fn parse(value: &serde_json::Value) -> Result<Manifest, OcrError> {
        Manifest::parse(&value.to_string())
    }

    #[test]
    fn valid_manifest_is_read() {
        let dir = model_dir();
        let manifest = Manifest::read(&dir.0).unwrap();
        assert_eq!(manifest.version(), "3");
        assert_eq!(manifest.files.len(), 3);
    }

    #[test]
    fn unsupported_format_is_incompatible() {
        let mut json = manifest_json(&FILES);
        json["format"] = 2.into();
        json["files"] = "changed".into();
        let error = parse(&json).unwrap_err();
        assert!(matches!(
            error,
            OcrError::UnsupportedFormat {
                found: 2,
                supported: 1
            }
        ));
    }

    #[test]
    fn a_manifest_of_another_model_is_rejected() {
        let mut json = manifest_json(&FILES);
        json["model"] = "ner".into();
        assert!(matches!(
            parse(&json),
            Err(OcrError::InvalidManifest("not an OCR model"))
        ));
        // A manifest without `model` is a NER package.
        json.as_object_mut().unwrap().remove("model");
        assert!(matches!(parse(&json), Err(OcrError::ManifestSyntax(_))));
    }

    #[test]
    fn missing_or_invalid_fields_are_rejected() {
        let valid = manifest_json(&FILES);
        for field in ["version", "source", "license", "files"] {
            let mut json = valid.clone();
            json.as_object_mut().unwrap().remove(field);
            assert!(
                matches!(parse(&json), Err(OcrError::ManifestSyntax(_))),
                "{field}"
            );
        }
        let mut json = valid.clone();
        json.as_object_mut().unwrap().remove("format");
        assert!(matches!(
            parse(&json),
            Err(OcrError::InvalidManifest("missing format"))
        ));
        let mut json = valid.clone();
        json["version"] = " ".into();
        assert!(matches!(parse(&json), Err(OcrError::InvalidManifest(_))));
        let mut json = valid.clone();
        json["files"][DET_FILE]["sha256"] = "ABC".into();
        assert!(matches!(
            parse(&json),
            Err(OcrError::InvalidManifest("invalid SHA-256"))
        ));
        assert!(matches!(
            Manifest::parse("{not json"),
            Err(OcrError::ManifestSyntax(_))
        ));
    }

    #[test]
    fn file_names_must_stay_in_the_directory() {
        for name in ["../det.onnx", "sub/x", "a\\b", "..", "", MANIFEST_FILE] {
            let mut files = FILES.to_vec();
            files.push((name, 1));
            assert!(
                matches!(
                    parse(&manifest_json(&files)),
                    Err(OcrError::InvalidManifest("file name is not a plain name"))
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn the_three_files_must_be_listed() {
        for (skip, message) in [
            (DET_FILE, "det.onnx is not listed"),
            (REC_FILE, "rec.onnx is not listed"),
            (DICT_FILE, "dict.txt is not listed"),
        ] {
            let files: Vec<_> = FILES.iter().filter(|(n, _)| *n != skip).copied().collect();
            assert!(
                matches!(
                    parse(&manifest_json(&files)),
                    Err(OcrError::InvalidManifest(m)) if m == message
                ),
                "{skip}"
            );
        }
    }

    #[test]
    fn missing_manifest_means_not_installed() {
        let dir = TempDir::new();
        assert!(matches!(
            Manifest::read(&dir.0),
            Err(OcrError::NotInstalled)
        ));
        assert!(matches!(
            Manifest::read(&dir.0.join("missing")),
            Err(OcrError::NotInstalled)
        ));
    }

    #[test]
    fn an_unreadable_manifest_is_reported() {
        let dir = TempDir::new();
        std::fs::create_dir(dir.0.join(MANIFEST_FILE)).unwrap();
        assert!(matches!(
            Manifest::read(&dir.0),
            Err(OcrError::ManifestRead(_))
        ));
    }

    #[test]
    fn missing_file_is_reported() {
        let dir = model_dir();
        std::fs::remove_file(dir.0.join(REC_FILE)).unwrap();
        let error = Manifest::read(&dir.0).unwrap_err();
        assert!(matches!(&error, OcrError::MissingFile { name } if name == REC_FILE));
        assert_eq!(error.to_string(), "OCR model file rec.onnx is missing");
    }

    #[test]
    fn size_mismatch_is_reported() {
        let dir = model_dir();
        dir.write(DET_FILE, b"short!");
        let error = Manifest::read(&dir.0).unwrap_err();
        assert!(matches!(
            &error,
            OcrError::FileSize { name, expected: 3, actual: 6 } if name == DET_FILE
        ));
    }
}
