//! `nemo` command-line interface. Only orchestrates calls into `nemo-core`.

use clap::Parser;

/// Anonymize or pseudonymize documents and convert them to Markdown.
#[derive(Debug, Parser)]
#[command(name = "nemo", version, about)]
struct Cli {}

fn main() -> anyhow::Result<()> {
    let _cli = Cli::parse();
    Ok(())
}
