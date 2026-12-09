//! Compiles the Slint UI and bundles its translations into the executable.

fn main() {
    // The light variant of the Fluent widgets: the screens are drawn on light
    // backgrounds, and with the system in dark mode the widgets would use
    // white text on them.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-light".into())
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    if let Err(err) = slint_build::compile_with_config("ui/app.slint", config) {
        // A build script reports failures by panicking.
        panic!("cannot compile the UI: {err}");
    }
}
