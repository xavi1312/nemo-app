//! Compiles the Slint UI and bundles its translations into the executable,
//! and on Windows embeds the application icon (assets/nemo.ico).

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

    // The icon Explorer, the Start menu and shortcuts show for nemo-gui.exe.
    // Build scripts run on the host, so the target is read from Cargo.
    println!("cargo:rerun-if-changed=assets/nemo.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/nemo.ico");
        if let Err(err) = resource.compile() {
            panic!("cannot embed the application icon: {err}");
        }
    }
}
