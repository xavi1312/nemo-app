//! Compiles the Slint UI into the executable.

fn main() {
    if let Err(err) = slint_build::compile("ui/app.slint") {
        // A build script reports failures by panicking.
        panic!("cannot compile the UI: {err}");
    }
}
