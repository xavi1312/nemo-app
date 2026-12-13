//! Switches the interface language and remembers the choice (SPEC «Idioma
//! de la interfaz»). The rules live in [`crate::prefs`].

use slint::ComponentHandle;

use crate::prefs::{self, Language};
use crate::ui::{AppWindow, LanguageChoice};

/// Shows the interface in the saved language, or the system one the first
/// time, and saves the language the user picks in the header menu.
pub fn install(window: &AppWindow) {
    let path = prefs::preferences_path();
    let saved = path.as_deref().and_then(|path| prefs::load(path).language);
    show(window, prefs::initial(saved, &prefs::system_locales()));

    let weak = window.as_weak();
    window.global::<LanguageChoice>().on_choose(move |index| {
        let (Some(window), Some(language)) = (
            weak.upgrade(),
            usize::try_from(index).ok().and_then(Language::from_index),
        ) else {
            return;
        };
        show(&window, language);
        // Without a config folder, or if it cannot be written, the language
        // still changes for this session.
        if let Some(path) = &path
            && let Err(err) = prefs::save_language(path, language)
        {
            eprintln!("nemo-gui: cannot save the interface language: {err}");
        }
    });
}

fn show(window: &AppWindow, language: Language) {
    // Needs a component to exist first; if it fails, the texts stay in
    // English.
    if let Err(err) = slint::select_bundled_translation(language.code()) {
        eprintln!(
            "nemo-gui: cannot select the {} texts: {err}",
            language.code()
        );
    }
    let index = i32::try_from(language.index()).unwrap_or(0);
    window.global::<LanguageChoice>().set_current(index);
}
