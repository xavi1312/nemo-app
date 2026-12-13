//! The interface language and the other preferences the GUI keeps on disk
//! (SPEC «Idioma de la interfaz» and «Actualizar desde la interfaz»).
//!
//! They are saved in `gui-preferences.json` inside the user config
//! directory: `~/Library/Application Support/nemo` on macOS, `%APPDATA%\nemo`
//! on Windows and `$XDG_CONFIG_HOME/nemo` (or `~/.config/nemo`) elsewhere.
//! The file holds the language, whether to look for updates when the GUI
//! opens and when it last did, and nothing else: never paths or values.
//! Saving one preference keeps the others, and keys this version does not
//! know are left as they are.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// What the GUI remembers between runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preferences {
    /// The saved language; `None` until the user picks one.
    pub language: Option<Language>,
    /// Whether to look for a newer version when the GUI opens.
    pub check_updates: bool,
    /// Unix seconds of the last successful check for updates.
    pub last_update_check: Option<u64>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: None,
            check_updates: true,
            last_update_check: None,
        }
    }
}

/// The saved preferences. A missing, unreadable or damaged file counts as
/// the defaults, and so does any key that is missing or has an unexpected
/// value (an unsupported language, for example).
pub fn load(path: &Path) -> Preferences {
    let value = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let Some(value) = value else {
        return Preferences::default();
    };
    Preferences {
        language: value
            .get("language")
            .and_then(serde_json::Value::as_str)
            .and_then(Language::from_code),
        check_updates: value
            .get("check_updates")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        last_update_check: value
            .get("last_update_check")
            .and_then(serde_json::Value::as_u64),
    }
}

/// Saves the language, atomically, keeping the other preferences.
pub fn save_language(path: &Path, language: Language) -> io::Result<()> {
    set(path, "language", language.code().into())
}

/// Saves whether to look for updates when the GUI opens.
pub fn save_check_updates(path: &Path, enabled: bool) -> io::Result<()> {
    set(path, "check_updates", enabled.into())
}

/// Saves when the last successful check for updates happened (Unix seconds).
pub fn save_last_update_check(path: &Path, seconds: u64) -> io::Result<()> {
    set(path, "last_update_check", seconds.into())
}

/// Serialises the saves: a check that ends while the user changes the
/// language must not lose either.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// Sets one key of the file, atomically. The rest of the file is kept; a
/// damaged file is replaced.
fn set(path: &Path, key: &str, value: serde_json::Value) -> io::Result<()> {
    let _guard = SAVE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut object = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| match value {
            serde_json::Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    object.insert(key.to_owned(), value);
    let text = serde_json::Value::Object(object).to_string();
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
        assert_eq!(load(&path).language, None);
        save_language(&path, Language::Catalan).unwrap();
        assert_eq!(load(&path).language, Some(Language::Catalan));
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text, "{\"language\":\"ca\"}\n");
        save_language(&path, Language::Spanish).unwrap();
        assert_eq!(load(&path).language, Some(Language::Spanish));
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
            assert_eq!(load(&path).language, None, "{content}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_preference_survives_a_round_trip() {
        let dir = scratch("round-trip");
        let path = dir.join("nemo").join(FILE_NAME);
        save_language(&path, Language::Catalan).unwrap();
        save_check_updates(&path, false).unwrap();
        save_last_update_check(&path, 1_700_000_000).unwrap();
        assert_eq!(
            load(&path),
            Preferences {
                language: Some(Language::Catalan),
                check_updates: false,
                last_update_check: Some(1_700_000_000),
            }
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_older_file_with_only_the_language_loads_with_defaults() {
        let dir = scratch("older");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(&path, "{\"language\":\"ca\"}\n").unwrap();
        assert_eq!(
            load(&path),
            Preferences {
                language: Some(Language::Catalan),
                check_updates: true,
                last_update_check: None,
            }
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = scratch("missing");
        let loaded = load(&dir.join(FILE_NAME));
        assert_eq!(loaded, Preferences::default());
        assert!(loaded.check_updates);
    }

    #[test]
    fn saving_one_preference_keeps_the_others_and_unknown_keys() {
        let dir = scratch("keeps");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(
            &path,
            "{\"language\":\"ca\",\"check_updates\":false,\"last_update_check\":42,\"future\":[1]}",
        )
        .unwrap();
        save_last_update_check(&path, 100).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.language, Some(Language::Catalan));
        assert!(!loaded.check_updates);
        assert_eq!(loaded.last_update_check, Some(100));
        save_language(&path, Language::Spanish).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.language, Some(Language::Spanish));
        assert_eq!(loaded.last_update_check, Some(100));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"future\":[1]"), "{text}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_replaced_when_saving() {
        let dir = scratch("replaced");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(&path, "[1, 2").unwrap();
        save_check_updates(&path, false).unwrap();
        assert!(!load(&path).check_updates);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wrong_typed_update_keys_fall_back_to_the_defaults() {
        let dir = scratch("typed");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(&path, "{\"check_updates\":\"no\",\"last_update_check\":-3}").unwrap();
        assert_eq!(load(&path), Preferences::default());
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
