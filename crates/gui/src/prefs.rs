//! The interface language and the only preference the GUI keeps on disk
//! (SPEC «Idioma de la interfaz»).
//!
//! The choice is saved in `gui-preferences.json` inside the user config
//! directory: `~/Library/Application Support/nemo` on macOS, `%APPDATA%\nemo`
//! on Windows and `$XDG_CONFIG_HOME/nemo` (or `~/.config/nemo`) elsewhere.
//! The file holds the language and nothing else: never paths or values.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Name of the preferences file inside the config directory.
const FILE_NAME: &str = "gui-preferences.json";

/// A language the interface is translated into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Spanish,
    Catalan,
}

impl Language {
    /// Languages in the order the header menu lists them.
    pub const ALL: [Language; 2] = [Language::Spanish, Language::Catalan];

    /// The gettext code of its bundled translation.
    pub fn code(self) -> &'static str {
        match self {
            Language::Spanish => "es",
            Language::Catalan => "ca",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|lang| lang.code() == code)
    }

    /// Position in [`Language::ALL`], the index the UI uses.
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// The supported language of a system locale such as `ca-ES`,
    /// `ca_ES.UTF-8` or `es-419`, read from its primary subtag.
    pub fn from_locale(locale: &str) -> Option<Self> {
        let primary = locale
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Self::from_code(&primary)
    }
}

/// The language to start with: the saved choice, else the system language
/// when it is supported, else Spanish.
pub fn initial(saved: Option<Language>, system_locales: &[String]) -> Language {
    saved
        .or_else(|| {
            system_locales
                .iter()
                .find_map(|locale| Language::from_locale(locale))
        })
        .unwrap_or(Language::Spanish)
}

/// The system's preferred locales, most preferred first.
pub fn system_locales() -> Vec<String> {
    sys_locale::get_locales().collect()
}

/// Where the preferences file lives, or `None` when the config directory
/// cannot be found (then the choice lasts only for the session).
pub fn preferences_path() -> Option<PathBuf> {
    Some(config_dir()?.join("nemo").join(FILE_NAME))
}

/// The saved language. A missing, unreadable or damaged file, or an
/// unsupported language in it, counts as no choice.
pub fn load(path: &Path) -> Option<Language> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Language::from_code(value.get("language")?.as_str()?)
}

/// Saves the language, atomically. Other keys are not kept: the file holds
/// only the language.
pub fn save(path: &Path, language: Language) -> io::Result<()> {
    let text = serde_json::json!({ "language": language.code() }).to_string();
    nemo_core::write_atomically(path, format!("{text}\n")).map_err(io::Error::other)
}

#[cfg(target_os = "macos")]
fn config_dir() -> Option<PathBuf> {
    Some(
        absolute_var("HOME")?
            .join("Library")
            .join("Application Support"),
    )
}

#[cfg(windows)]
fn config_dir() -> Option<PathBuf> {
    absolute_var("APPDATA")
}

#[cfg(not(any(target_os = "macos", windows)))]
fn config_dir() -> Option<PathBuf> {
    absolute_var("XDG_CONFIG_HOME").or_else(|| Some(absolute_var("HOME")?.join(".config")))
}

/// An environment variable holding an absolute path; relative values are
/// ignored, as the XDG specification asks.
fn absolute_var(name: &str) -> Option<PathBuf> {
    let value = PathBuf::from(env::var_os(name)?);
    value.is_absolute().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty scratch folder outside the worktree, unique to the test.
    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("nemo-prefs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn locales(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_system_language_is_read_from_the_primary_subtag() {
        assert_eq!(Language::from_locale("ca-ES"), Some(Language::Catalan));
        assert_eq!(
            Language::from_locale("ca_ES.UTF-8"),
            Some(Language::Catalan)
        );
        assert_eq!(Language::from_locale("ES-419"), Some(Language::Spanish));
        assert_eq!(Language::from_locale("en-GB"), None);
        assert_eq!(Language::from_locale(""), None);
    }

    #[test]
    fn the_saved_choice_wins_over_the_system_language() {
        let lang = initial(Some(Language::Spanish), &locales(&["ca-ES"]));
        assert_eq!(lang, Language::Spanish);
    }

    #[test]
    fn without_a_choice_the_first_supported_system_language_is_used() {
        let lang = initial(None, &locales(&["en-GB", "ca-ES", "es-ES"]));
        assert_eq!(lang, Language::Catalan);
    }

    #[test]
    fn an_unsupported_system_language_falls_back_to_spanish() {
        assert_eq!(
            initial(None, &locales(&["en-US", "fr-FR"])),
            Language::Spanish
        );
        assert_eq!(initial(None, &[]), Language::Spanish);
    }

    #[test]
    fn the_choice_survives_a_restart() {
        let dir = scratch("restart");
        let path = dir.join("nemo").join(FILE_NAME);
        assert_eq!(load(&path), None);
        save(&path, Language::Catalan).unwrap();
        assert_eq!(load(&path), Some(Language::Catalan));
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text, "{\"language\":\"ca\"}\n");
        save(&path, Language::Spanish).unwrap();
        assert_eq!(load(&path), Some(Language::Spanish));
        // No temporary file is left next to it.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_or_unknown_file_counts_as_no_choice() {
        let dir = scratch("damaged");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        for content in [
            "not json",
            "{\"language\":\"fr\"}",
            "{\"language\":3}",
            "[]",
        ] {
            fs::write(&path, content).unwrap();
            assert_eq!(load(&path), None, "{content}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_preferences_file_is_inside_a_nemo_folder() {
        if let Some(path) = preferences_path() {
            assert!(path.ends_with(Path::new("nemo").join(FILE_NAME)));
            assert!(path.is_absolute());
        }
    }
}
