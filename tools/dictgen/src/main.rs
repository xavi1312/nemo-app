//! Builds the name dictionaries in `crates/core/data` from the INE name and
//! surname spreadsheets.
//!
//! The raw spreadsheets are not part of the repository. Download them from
//! <https://www.ine.es/daco/daco42/nombyapel/nombyapel2.htm> and run:
//!
//! ```text
//! cargo run -p nemo-dictgen -- \
//!     --names ~/Projects/nemo-data/raw/nombres_por_edad_media.xls \
//!     --surnames ~/Projects/nemo-data/raw/apellidos_frecuencia.xls
//! ```
//!
//! Compound entries ("MARIA CARMEN", "DE LA FUENTE") are split into words,
//! particles are dropped, and each word gets the sum of the frequencies of
//! the entries that contain it. Only words at or above the minimum frequency
//! are written.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use calamine::{Data, Reader, open_workbook_auto};
use clap::Parser;
use nemo_core::text::fold;

/// Words dropped from compound entries: they join names but are not names.
const PARTICLES: &[&str] = &[
    "al", "da", "das", "de", "del", "do", "dos", "e", "el", "i", "la", "las", "los", "san",
    "santa", "van", "von", "y",
];

/// Frequencies shown by `--stats`.
const STAT_THRESHOLDS: &[u64] = &[20, 100, 500, 1_000, 5_000, 10_000];

const LICENSE_URL: &str = "https://creativecommons.org/licenses/by/4.0/";

/// Builds nemo-core's name dictionaries from INE spreadsheets.
#[derive(Debug, Parser)]
struct Args {
    /// INE spreadsheet of given names by frequency (one sheet per sex).
    #[arg(long)]
    names: PathBuf,
    /// INE spreadsheet of surnames by frequency.
    #[arg(long)]
    surnames: PathBuf,
    /// Directory where `given_names.txt` and `surnames.txt` are written.
    #[arg(long, default_value = "crates/core/data")]
    out: PathBuf,
    /// Minimum number of people with a given name word.
    #[arg(long, default_value_t = 1_000)]
    min_name_freq: u64,
    /// Minimum number of people with a surname word as first surname.
    #[arg(long, default_value_t = 1_000)]
    min_surname_freq: u64,
    /// Only print how many words each threshold would keep; write nothing.
    #[arg(long)]
    stats: bool,
}

/// Entries of a spreadsheet plus the line that says where the data comes from.
struct Source {
    entries: Vec<(String, u64)>,
    provenance: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let names = read_source(&args.names).context("reading the names spreadsheet")?;
    let surnames = read_source(&args.surnames).context("reading the surnames spreadsheet")?;
    let name_words = word_frequencies(&names.entries);
    let surname_words = word_frequencies(&surnames.entries);

    if args.stats {
        print_stats("given names", &name_words);
        print_stats("surnames", &surname_words);
        return Ok(());
    }

    let written_names = write_list(
        &args.out.join("given_names.txt"),
        "Given names",
        &names.provenance,
        &name_words,
        args.min_name_freq,
    )?;
    let written_surnames = write_list(
        &args.out.join("surnames.txt"),
        "Surnames",
        &surnames.provenance,
        &surname_words,
        args.min_surname_freq,
    )?;
    println!(
        "given_names.txt: {written_names} words (frequency >= {})",
        args.min_name_freq
    );
    println!(
        "surnames.txt: {written_surnames} words (frequency >= {})",
        args.min_surname_freq
    );
    Ok(())
}

/// Reads every sheet. A data row starts with its rank (an integer), followed
/// by the name and its frequency; header and note rows are skipped.
fn read_source(path: &Path) -> Result<Source> {
    let mut workbook =
        open_workbook_auto(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut entries = Vec::new();
    let mut provenance = String::new();
    for sheet in workbook.sheet_names().to_owned() {
        let range = workbook
            .worksheet_range(&sheet)
            .with_context(|| format!("cannot read sheet {sheet:?}"))?;
        for row in range.rows() {
            let first = cell_text(row.first());
            if provenance.is_empty() && first.starts_with("Datos procedentes") {
                provenance = first.clone();
            }
            if first.parse::<f64>().is_err() {
                continue;
            }
            let name = cell_text(row.get(1));
            let Some(frequency) = cell_number(row.get(2)) else {
                continue;
            };
            if !name.is_empty() {
                entries.push((name, frequency));
            }
        }
    }
    if entries.is_empty() {
        bail!("no data rows found in {}", path.display());
    }
    Ok(Source {
        entries,
        provenance,
    })
}

fn cell_text(cell: Option<&Data>) -> String {
    cell.map(|c| c.to_string().trim().to_owned())
        .unwrap_or_default()
}

fn cell_number(cell: Option<&Data>) -> Option<u64> {
    let value = cell_text(cell).parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value as u64)
}

/// Splits entries into normalized words and sums the frequency of each word.
fn word_frequencies(entries: &[(String, u64)]) -> HashMap<String, u64> {
    let mut words: HashMap<String, u64> = HashMap::new();
    for (entry, frequency) in entries {
        for word in entry.split(|c: char| c.is_whitespace() || c == '-') {
            let word = fold(word);
            if word.chars().count() < 2 || PARTICLES.contains(&word.as_str()) {
                continue;
            }
            *words.entry(word).or_default() += frequency;
        }
    }
    words
}

fn print_stats(label: &str, words: &HashMap<String, u64>) {
    println!("{label}: {} distinct words", words.len());
    for threshold in STAT_THRESHOLDS {
        let kept = words.values().filter(|&&f| f >= *threshold).count();
        println!("  frequency >= {threshold:>6}: {kept:>6} words");
    }
}

/// Writes the words at or above `min_frequency`, sorted, through a temporary
/// file that is renamed into place. Returns how many words were written.
fn write_list(
    path: &Path,
    title: &str,
    provenance: &str,
    words: &HashMap<String, u64>,
    min_frequency: u64,
) -> Result<usize> {
    let kept: BTreeMap<&str, u64> = words
        .iter()
        .filter(|(_, f)| **f >= min_frequency)
        .map(|(w, f)| (w.as_str(), *f))
        .collect();

    let mut content = String::new();
    content.push_str(&format!(
        "# {title}. Generated by tools/dictgen: do not edit by hand.\n"
    ));
    content.push_str("# Source: Instituto Nacional de Estadística (INE), https://www.ine.es\n");
    if !provenance.is_empty() {
        content.push_str(&format!("# {provenance}\n"));
    }
    content.push_str(&format!("# License: CC BY 4.0, {LICENSE_URL}\n"));
    content.push_str(&format!(
        "# Words in at least {min_frequency} people's names; compound entries split.\n"
    ));
    for word in kept.keys() {
        content.push_str(word);
        content.push('\n');
    }

    let tmp = path.with_extension("txt.tmp");
    let mut file =
        fs::File::create(&tmp).with_context(|| format!("cannot create {}", tmp.display()))?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(kept.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_entries_are_split_and_frequencies_summed() {
        let entries = vec![
            ("MARIA CARMEN".to_owned(), 100),
            ("MARIA".to_owned(), 50),
            ("MARIA DE LOS ANGELES".to_owned(), 10),
            ("JOSE-LUIS".to_owned(), 7),
        ];
        let words = word_frequencies(&entries);
        assert_eq!(words.get("maria"), Some(&160));
        assert_eq!(words.get("carmen"), Some(&100));
        assert_eq!(words.get("angeles"), Some(&10));
        assert_eq!(words.get("luis"), Some(&7));
        assert!(!words.contains_key("de"));
        assert!(!words.contains_key("los"));
    }

    #[test]
    fn words_are_normalized() {
        let words = word_frequencies(&[("MUÑOZ".to_owned(), 5), ("Ángel".to_owned(), 3)]);
        assert_eq!(words.get("munoz"), Some(&5));
        assert_eq!(words.get("angel"), Some(&3));
    }

    #[test]
    fn written_list_keeps_only_frequent_words_sorted_with_attribution() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("nemo-dictgen-test-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let path = dir.join("list.txt");
        let words = HashMap::from([
            ("zeta".to_owned(), 10),
            ("alfa".to_owned(), 10),
            ("rara".to_owned(), 1),
        ]);
        let written = write_list(&path, "Test", "Datos procedentes de X", &words, 5)?;
        let content = fs::read_to_string(&path)?;
        fs::remove_dir_all(&dir)?;

        assert_eq!(written, 2);
        let entries: Vec<&str> = content.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(entries, ["alfa", "zeta"]);
        assert!(content.contains("CC BY 4.0"));
        assert!(content.contains("Datos procedentes de X"));
        Ok(())
    }
}
