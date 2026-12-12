//! Operating-system helpers: opening files and folders, the base directory
//! of a run and the status of the local models.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Opens `path` with the system's default application (a folder in the
/// file manager). Starts a local program; nothing goes over the network.
pub fn open(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        Command::new("explorer")
    } else {
        Command::new("xdg-open")
    };
    let mut child = command.arg(path).spawn()?;
    // Waited for on its own thread, so the finished opener does not linger
    // as a zombie process while the window stays open.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Opens an `https://` page in the default browser. Anything else is
/// refused, so a value from the network can never start another program.
pub fn open_url(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "only https pages are opened",
        ));
    }
    open(Path::new(url))
}

/// The deepest directory that contains every input. Report paths are shown
/// relative to it, so they never include the user's home directory.
pub fn common_base(inputs: &[PathBuf]) -> Option<PathBuf> {
    let mut dirs = inputs.iter().map(|input| {
        if input.is_dir() {
            input.clone()
        } else {
            input.parent().map(Path::to_path_buf).unwrap_or_default()
        }
    });
    let mut base = dirs.next()?;
    for dir in dirs {
        while !dir.starts_with(&base) {
            if !base.pop() {
                return None;
            }
        }
    }
    // A bare relative file name has an empty parent, which contains nothing.
    (!base.as_os_str().is_empty()).then_some(base)
}

/// Status of the NER model: `(state, version)` with state 0 installed,
/// 1 not installed, 2 not available on this platform, 3 damaged.
#[cfg(feature = "ner")]
pub fn ner_status() -> (i32, String) {
    use nemo_core::detect::ner::{Manifest, NerError, available};
    if !available() {
        return (2, String::new());
    }
    let Some(dir) = nemo_host::ner_model_dir() else {
        return (1, String::new());
    };
    match Manifest::read(&dir) {
        Ok(manifest) => (0, manifest.version().to_owned()),
        Err(NerError::NotInstalled) => (1, String::new()),
        Err(_) => (3, String::new()),
    }
}

#[cfg(not(feature = "ner"))]
pub fn ner_status() -> (i32, String) {
    (2, String::new())
}

/// Status of the OCR model, with the same states as [`ner_status`].
#[cfg(feature = "ocr")]
pub fn ocr_status() -> (i32, String) {
    use nemo_core::ocr::{OcrError, installed_version};
    let Some(dir) = nemo_host::ocr_model_dir() else {
        return (1, String::new());
    };
    match installed_version(&dir) {
        Ok(version) => (0, version),
        Err(OcrError::NotInstalled) => (1, String::new()),
        Err(_) => (3, String::new()),
    }
}

#[cfg(not(feature = "ocr"))]
pub fn ocr_status() -> (i32, String) {
    (2, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_of_files_in_sibling_folders_is_their_parent() {
        let dir = std::env::temp_dir().join(format!("nemo-gui-base-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let base = common_base(&[a.join("x.txt"), b.clone()]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(base, Some(dir));
    }

    #[test]
    fn only_https_pages_are_opened() {
        for url in ["file:///etc/passwd", "http://example.test", "/bin/ls", ""] {
            assert!(open_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn no_inputs_have_no_base() {
        assert_eq!(common_base(&[]), None);
    }

    #[test]
    fn a_bare_relative_file_name_has_no_base() {
        assert_eq!(common_base(&[PathBuf::from("notes.txt")]), None);
    }
}
