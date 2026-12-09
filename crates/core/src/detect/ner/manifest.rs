//! `manifest.json` of an installed model directory: parsing and validation.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::{NerError, SpecialTokens};

/// Name of the manifest inside a model directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The ONNX model (INT8), which the manifest must list.
pub const MODEL_FILE: &str = "model.onnx";
/// The tokenizer, which the manifest must list.
pub const TOKENIZER_FILE: &str = "tokenizer.json";
/// The only manifest format this binary supports.
pub const MANIFEST_FORMAT: u64 = 1;

/// Validated manifest of a model directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    version: String,
    labels: Vec<String>,
    source: String,
    license: String,
    special_tokens: SpecialTokens,
    files: BTreeMap<String, ManifestFile>,
}

/// Size and SHA-256 of one file listed in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    sha256: String,
    size: u64,
}

impl ManifestFile {
    /// Lowercase hexadecimal SHA-256 of the file.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Size of the file in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }
}

#[derive(Deserialize)]
struct RawManifest {
    version: String,
    labels: Vec<String>,
    source: String,
    license: String,
    special_tokens: RawSpecialTokens,
    files: BTreeMap<String, RawFile>,
}

#[derive(Deserialize)]
struct RawSpecialTokens {
    bos: u32,
    eos: u32,
    pad: u32,
}

#[derive(Deserialize)]
struct RawFile {
    sha256: String,
    size: u64,
}

/// Upper bound for `manifest.json`, which is a few hundred bytes.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

impl Manifest {
    /// Reads and validates `manifest.json` in `dir`, then checks that every
    /// listed file exists with the declared size. A missing manifest (or a
    /// missing `dir`) is [`NerError::NotInstalled`]; anything else wrong with
    /// an installed model is a damaged or incompatible model.
    ///
    /// The SHA-256 of each file is not recomputed here (hashing ~280 MB on
    /// every run would be slow): it is verified once, when the model is
    /// installed.
    pub fn read(dir: &Path) -> Result<Self, NerError> {
        let path = dir.join(MANIFEST_FILE);
        let length = std::fs::metadata(&path)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => NerError::NotInstalled,
                _ => NerError::ManifestRead(error),
            })?
            .len();
        if length > MAX_MANIFEST_BYTES {
            return Err(NerError::InvalidManifest("manifest too large"));
        }
        let json = std::fs::read_to_string(&path).map_err(NerError::ManifestRead)?;
        let manifest = Self::parse(&json)?;
        manifest.check_files(dir)?;
        Ok(manifest)
    }

    /// Parses and validates the manifest text, without touching the files.
    /// The format is checked before anything else, so a newer manifest is
    /// reported as incompatible rather than malformed.
    fn parse(json: &str) -> Result<Self, NerError> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(NerError::ManifestSyntax)?;
        let format = value
            .get("format")
            .ok_or(NerError::InvalidManifest("missing format"))?
            .as_u64()
            .ok_or(NerError::InvalidManifest("format is not a number"))?;
        if format != MANIFEST_FORMAT {
            return Err(NerError::UnsupportedFormat {
                found: format,
                supported: MANIFEST_FORMAT,
            });
        }
        let raw: RawManifest = serde_json::from_value(value).map_err(NerError::ManifestSyntax)?;
        Self::validate(raw)
    }

    fn validate(raw: RawManifest) -> Result<Self, NerError> {
        for (field, value) in [
            ("version", &raw.version),
            ("source", &raw.source),
            ("license", &raw.license),
        ] {
            if value.trim().is_empty() || value.chars().any(char::is_control) {
                return Err(NerError::InvalidManifest(match field {
                    "version" => "empty or invalid version",
                    "source" => "empty or invalid source",
                    _ => "empty or invalid license",
                }));
            }
        }
        let special_tokens = SpecialTokens {
            bos: i64::from(raw.special_tokens.bos),
            eos: i64::from(raw.special_tokens.eos),
            pad: i64::from(raw.special_tokens.pad),
        };
        // Rejects empty or malformed labels.
        super::NerConfig::new(&raw.labels, special_tokens)?;
        let mut files = BTreeMap::new();
        for (name, file) in raw.files {
            if !is_plain_file_name(&name) {
                return Err(NerError::InvalidManifest("file name is not a plain name"));
            }
            if file.sha256.len() != 64
                || !file
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(NerError::InvalidManifest("invalid SHA-256"));
            }
            files.insert(
                name,
                ManifestFile {
                    sha256: file.sha256,
                    size: file.size,
                },
            );
        }
        for required in [MODEL_FILE, TOKENIZER_FILE] {
            if !files.contains_key(required) {
                return Err(NerError::InvalidManifest(if required == MODEL_FILE {
                    "model.onnx is not listed"
                } else {
                    "tokenizer.json is not listed"
                }));
            }
        }
        Ok(Self {
            version: raw.version,
            labels: raw.labels,
            source: raw.source,
            license: raw.license,
            special_tokens,
            files,
        })
    }

    fn check_files(&self, dir: &Path) -> Result<(), NerError> {
        for (name, file) in &self.files {
            let metadata = match std::fs::metadata(dir.join(name)) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => return Err(NerError::MissingFile { name: name.clone() }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(NerError::MissingFile { name: name.clone() });
                }
                Err(source) => {
                    return Err(NerError::FileRead {
                        name: name.clone(),
                        source,
                    });
                }
            };
            if metadata.len() != file.size {
                return Err(NerError::FileSize {
                    name: name.clone(),
                    expected: file.size,
                    actual: metadata.len(),
                });
            }
        }
        Ok(())
    }

    /// Manifest format (always [`MANIFEST_FORMAT`] once validated).
    pub fn format(&self) -> u64 {
        MANIFEST_FORMAT
    }

    /// Model package version, shown in the report.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Model labels in output order (`O`, `B-PER`, `I-PER`…).
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Where the model comes from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// License of the model.
    pub fn license(&self) -> &str {
        &self.license
    }

    /// Special token ids added around each window.
    pub fn special_tokens(&self) -> SpecialTokens {
        self.special_tokens
    }

    /// Files of the package, by name.
    pub fn files(&self) -> &BTreeMap<String, ManifestFile> {
        &self.files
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
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// Temporary directory removed on drop.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "nemo-ner-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }

        pub(crate) fn write(&self, name: &str, content: &[u8]) {
            std::fs::write(self.0.join(name), content).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Manifest JSON listing `files` as `(name, size)`.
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
            "version": "7",
            "labels": ["O", "B-PER", "I-PER", "B-LOC", "I-LOC"],
            "source": "Invented test model",
            "license": "Invented-1.0",
            "special_tokens": { "bos": 0, "eos": 2, "pad": 1 },
            "files": files,
        })
    }

    /// Model directory with a valid manifest and its two files.
    fn model_dir() -> TempDir {
        let dir = TempDir::new();
        dir.write(MODEL_FILE, b"fake onnx");
        dir.write(TOKENIZER_FILE, b"{}");
        let json = manifest_json(&[(MODEL_FILE, 9), (TOKENIZER_FILE, 2)]);
        dir.write(MANIFEST_FILE, json.to_string().as_bytes());
        dir
    }

    fn parse(value: &serde_json::Value) -> Result<Manifest, NerError> {
        Manifest::parse(&value.to_string())
    }

    #[test]
    fn valid_manifest_is_read() {
        let dir = model_dir();
        let manifest = Manifest::read(dir.path()).unwrap();
        assert_eq!(manifest.format(), 1);
        assert_eq!(manifest.version(), "7");
        assert_eq!(manifest.labels().len(), 5);
        assert_eq!(manifest.source(), "Invented test model");
        assert_eq!(manifest.license(), "Invented-1.0");
        assert_eq!(
            manifest.special_tokens(),
            SpecialTokens {
                bos: 0,
                eos: 2,
                pad: 1
            }
        );
        let model = &manifest.files()[MODEL_FILE];
        assert_eq!((model.sha256(), model.size()), (HASH, 9));
        assert_eq!(manifest.files().len(), 2);
    }

    #[test]
    fn unsupported_format_is_incompatible() {
        let mut json = manifest_json(&[(MODEL_FILE, 9), (TOKENIZER_FILE, 2)]);
        json["format"] = 2.into();
        // A newer format may change any other field.
        json["labels"] = "changed".into();
        let error = parse(&json).unwrap_err();
        assert!(matches!(
            error,
            NerError::UnsupportedFormat {
                found: 2,
                supported: 1
            }
        ));
        assert_eq!(
            error.to_string(),
            "incompatible model: manifest format 2 is not supported (expected 1)"
        );
    }

    #[test]
    fn missing_or_invalid_fields_are_rejected() {
        let valid = manifest_json(&[(MODEL_FILE, 9), (TOKENIZER_FILE, 2)]);
        assert!(parse(&valid).is_ok());
        for field in [
            "version",
            "labels",
            "source",
            "license",
            "files",
            "special_tokens",
        ] {
            let mut json = valid.clone();
            json.as_object_mut().unwrap().remove(field);
            assert!(
                matches!(parse(&json), Err(NerError::ManifestSyntax(_))),
                "{field}"
            );
        }
        let mut json = valid.clone();
        json.as_object_mut().unwrap().remove("format");
        assert!(matches!(
            parse(&json),
            Err(NerError::InvalidManifest("missing format"))
        ));
        let mut json = valid.clone();
        json["format"] = "1".into();
        assert!(matches!(parse(&json), Err(NerError::InvalidManifest(_))));
        let mut json = valid.clone();
        json["special_tokens"] = serde_json::json!({ "bos": 0, "eos": 2 });
        assert!(matches!(parse(&json), Err(NerError::ManifestSyntax(_))));
        let mut json = valid.clone();
        json["version"] = " ".into();
        assert!(matches!(parse(&json), Err(NerError::InvalidManifest(_))));
        let mut json = valid.clone();
        json["labels"] = serde_json::json!(["O", "PER"]);
        assert!(matches!(
            parse(&json),
            Err(NerError::InvalidLabel { index: 1 })
        ));
        let mut json = valid.clone();
        json["files"][MODEL_FILE]["sha256"] = "ABC".into();
        assert!(matches!(
            parse(&json),
            Err(NerError::InvalidManifest("invalid SHA-256"))
        ));
        assert!(matches!(
            Manifest::parse("{not json"),
            Err(NerError::ManifestSyntax(_))
        ));
    }

    #[test]
    fn file_names_must_stay_in_the_directory() {
        for name in ["../model.onnx", "sub/x", "a\\b", "..", "", MANIFEST_FILE] {
            let json = manifest_json(&[(MODEL_FILE, 9), (TOKENIZER_FILE, 2), (name, 1)]);
            assert!(
                matches!(
                    parse(&json),
                    Err(NerError::InvalidManifest("file name is not a plain name"))
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn model_and_tokenizer_must_be_listed() {
        let json = manifest_json(&[(TOKENIZER_FILE, 2)]);
        assert!(matches!(
            parse(&json),
            Err(NerError::InvalidManifest("model.onnx is not listed"))
        ));
        let json = manifest_json(&[(MODEL_FILE, 9)]);
        assert!(matches!(
            parse(&json),
            Err(NerError::InvalidManifest("tokenizer.json is not listed"))
        ));
    }

    #[test]
    fn missing_manifest_means_not_installed() {
        let dir = TempDir::new();
        let error = Manifest::read(dir.path()).unwrap_err();
        assert!(matches!(error, NerError::NotInstalled));
        assert_eq!(error.to_string(), "no model is installed");
        let error = Manifest::read(&dir.path().join("missing")).unwrap_err();
        assert!(matches!(error, NerError::NotInstalled));
    }

    #[test]
    fn an_unreadable_manifest_is_reported() {
        let dir = TempDir::new();
        // A directory where the manifest should be cannot be read as a file.
        std::fs::create_dir(dir.path().join(MANIFEST_FILE)).unwrap();
        let error = Manifest::read(dir.path()).unwrap_err();
        assert!(matches!(error, NerError::ManifestRead(_)));
        assert_eq!(error.to_string(), "cannot read the model manifest");
    }

    #[test]
    fn missing_file_is_reported() {
        let dir = model_dir();
        std::fs::remove_file(dir.path().join(TOKENIZER_FILE)).unwrap();
        let error = Manifest::read(dir.path()).unwrap_err();
        assert!(matches!(&error, NerError::MissingFile { name } if name == TOKENIZER_FILE));
        assert_eq!(error.to_string(), "model file tokenizer.json is missing");
    }

    #[test]
    fn size_mismatch_is_reported() {
        let dir = model_dir();
        dir.write(MODEL_FILE, b"short");
        let error = Manifest::read(dir.path()).unwrap_err();
        assert!(matches!(
            &error,
            NerError::FileSize { name, expected: 9, actual: 5 } if name == MODEL_FILE
        ));
        assert_eq!(
            error.to_string(),
            "model file model.onnx has 5 bytes, expected 9"
        );
    }
}
