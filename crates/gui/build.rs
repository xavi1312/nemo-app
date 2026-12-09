//! Compiles the Slint UI and bundles its translations into the executable.

fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    if let Err(err) = slint_build::compile_with_config("ui/app.slint", config) {
        // A build script reports failures by panicking.
        panic!("cannot compile the UI: {err}");
    }
}
