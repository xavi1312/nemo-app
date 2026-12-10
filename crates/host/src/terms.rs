//! The user's terms list on disk: where it may live, reading it within the
//! size limit and, for the GUI, adding entries to it.
//!
//! The list holds values in plain text, so it is never written unless the
//! user asks (the GUI, when saving), and nothing here ever prints a value.

use std::io::Read;
use std::path::{Path, PathBuf};

use nemo_core::{
    MAX_TERMS_BYTES, Plan, TermEntry, TermList, TermListError, add_entries, resolve_path,
    write_atomically,
};

/// Why a terms list cannot be used or saved.
#[derive(Debug, thiserror::Error)]
pub enum TermsError {
    #[error("the terms list cannot be inside --output: anything there may be shared")]
    InsideOutput,
    #[error("the terms list cannot be an input, an output, the report or the map")]
    ClashesWithRun,
    #[error("cannot read the terms list ({0})")]
    Read(std::io::ErrorKind),
    #[error("the terms list is not UTF-8 text")]
    NotUtf8,
    #[error("cannot save the terms list ({0})")]
    Write(std::io::ErrorKind),
    #[error(transparent)]
    Invalid(#[from] TermListError),
}

/// Reads and validates the terms list at `path`. Reads at most one byte more
/// than the size limit, so a huge file is refused without loading it.
pub fn load_terms(path: &Path) -> Result<TermList, TermsError> {
    Ok(TermList::parse(&read_text(path)?)?)
}

fn read_text(path: &Path) -> Result<String, TermsError> {
    let file = std::fs::File::open(path).map_err(|e| TermsError::Read(e.kind()))?;
    let mut bytes = Vec::new();
    file.take(MAX_TERMS_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| TermsError::Read(e.kind()))?;
    if bytes.len() > MAX_TERMS_BYTES {
        return Err(TermListError::TooLarge.into());
    }
    String::from_utf8(bytes).map_err(|_| TermsError::NotUtf8)
}

/// The terms list must stay out of the output (which may be shared with an
/// LLM) and must not be an input given by the user, an output, the report or
/// the map. A list found inside an input directory is fine: see
/// [`exclude_from_plan`].
pub fn check_terms_location(
    terms: &Path,
    plan: &Plan,
    inputs: &[PathBuf],
    map: Option<&Path>,
) -> Result<(), TermsError> {
    if let Some(dir) = &plan.output_dir
        && terms.starts_with(dir)
    {
        return Err(TermsError::InsideOutput);
    }
    let clashes = terms == plan.report_path
        || plan.files.iter().any(|f| f.output == terms)
        || inputs.iter().any(|i| i == terms)
        || map.is_some_and(|m| m == terms);
    if clashes {
        return Err(TermsError::ClashesWithRun);
    }
    Ok(())
}

/// Removes the terms list from the files of `plan`, so a list kept inside an
/// input directory is not processed as one more document. True if it was
/// there.
pub fn exclude_from_plan(plan: &mut Plan, terms: &Path) -> bool {
    let before = plan.files.len();
    plan.files.retain(|f| f.input != terms);
    plan.files.len() != before
}

/// Resolves the terms list given on the command line against `cwd` (like
/// the plan paths), checks where it is, takes it out of `plan` if an input
/// directory contains it, and loads it. `inputs` and `map` are as given by
/// the user.
pub fn prepare_terms(
    terms: &Path,
    cwd: &Path,
    inputs: &[PathBuf],
    map: Option<&Path>,
    plan: &mut Plan,
) -> Result<TermList, TermsError> {
    let path = resolve_path(cwd, terms);
    let inputs: Vec<PathBuf> = inputs.iter().map(|i| resolve_path(cwd, i)).collect();
    let map = map.map(|m| resolve_path(cwd, m));
    check_terms_location(&path, plan, &inputs, map.as_deref())?;
    let list = load_terms(&path)?;
    exclude_from_plan(plan, &path);
    Ok(list)
}

/// Adds `entries` to the terms list at `path`, or creates it, writing
/// atomically. See [`add_entries`] for how repeated values are handled.
pub fn save_entries(path: &Path, entries: &[TermEntry]) -> Result<(), TermsError> {
    if entries.is_empty() {
        return Ok(());
    }
    let current = match read_text(path) {
        Ok(text) => text,
        Err(TermsError::Read(std::io::ErrorKind::NotFound)) => String::new(),
        Err(err) => return Err(err),
    };
    // A list with errors is reported, never rewritten: a hand-edited line
    // could be lost.
    TermList::parse(&current)?;
    let updated = add_entries(&current, entries);
    // Never write a list that could not be read back.
    TermList::parse(&updated)?;
    write_atomically(path, updated).map_err(|err| match err {
        nemo_core::RunError::Write { kind, .. } => TermsError::Write(kind),
        _ => TermsError::Write(std::io::ErrorKind::Other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nemo_core::{Category, plan};
    use std::fs;

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("nemo-host-terms-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn write(&self, relative: &str, content: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn plan_for(s: &Sandbox, inputs: &[PathBuf]) -> Plan {
        plan(inputs, &s.0.join("anon"), &s.0, true).unwrap()
    }

    #[test]
    fn a_list_inside_an_input_directory_is_loaded_and_not_processed() {
        let s = Sandbox::new("inside-input");
        s.write("docs/a.txt", "Texto.");
        s.write("docs/terms.txt", "person: Ana Zorbaldo\n");
        let inputs = [PathBuf::from("docs")];
        let mut plan = plan_for(&s, &[s.0.join("docs")]);
        assert_eq!(plan.files.len(), 2);
        let list =
            prepare_terms(Path::new("docs/terms.txt"), &s.0, &inputs, None, &mut plan).unwrap();
        assert!(!list.is_empty());
        assert_eq!(plan.files.len(), 1);
        assert!(plan.files[0].input.ends_with("a.txt"));
    }

    #[test]
    fn refuses_a_list_inside_the_output_or_clashing_with_the_run() {
        let s = Sandbox::new("location");
        let input = s.write("a.txt", "Texto.");
        s.write("anon/terms.txt", "keep: x1\n");
        s.write("map.age", "");
        let inputs = [PathBuf::from("a.txt")];
        let mut plan = plan_for(&s, &[input]);
        let inside = prepare_terms(Path::new("anon/terms.txt"), &s.0, &inputs, None, &mut plan);
        assert!(matches!(inside, Err(TermsError::InsideOutput)));
        let as_input = prepare_terms(Path::new("a.txt"), &s.0, &inputs, None, &mut plan);
        assert!(matches!(as_input, Err(TermsError::ClashesWithRun)));
        let as_map = prepare_terms(
            Path::new("map.age"),
            &s.0,
            &inputs,
            Some(Path::new("map.age")),
            &mut plan,
        );
        assert!(matches!(as_map, Err(TermsError::ClashesWithRun)));
    }

    #[test]
    fn read_errors_never_show_values() {
        let s = Sandbox::new("errors");
        let missing = load_terms(&s.0.join("none.txt"));
        assert!(matches!(
            missing,
            Err(TermsError::Read(std::io::ErrorKind::NotFound))
        ));
        let bad = s.write("bad.txt", "person: Ana Zorbaldo\nZorbaldo\n");
        let err = load_terms(&bad).unwrap_err().to_string();
        assert!(err.contains("line 2"), "{err}");
        assert!(!err.contains("Zorbaldo"), "{err}");
        let latin1 = s.0.join("latin1.txt");
        fs::write(&latin1, b"person: Qu\xedlez\n").unwrap();
        assert!(matches!(load_terms(&latin1), Err(TermsError::NotUtf8)));
        let big = s.write("big.txt", &"#".repeat(MAX_TERMS_BYTES + 1));
        assert!(matches!(
            load_terms(&big),
            Err(TermsError::Invalid(TermListError::TooLarge))
        ));
    }

    #[test]
    fn save_entries_creates_or_extends_the_list() {
        let s = Sandbox::new("save");
        let path = s.0.join("terms.txt");
        let entry = |category, value: &str| TermEntry {
            category,
            value: value.to_owned(),
        };
        save_entries(&path, &[entry(Some(Category::Person), "Ana Zorbaldo")]).unwrap();
        save_entries(
            &path,
            &[
                entry(Some(Category::Person), "ana zorbaldo"),
                entry(None, "Camino Real"),
            ],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "person: Ana Zorbaldo\nkeep: Camino Real\n"
        );
        save_entries(&path, &[]).unwrap();
        assert!(load_terms(&path).is_ok());
    }

    #[test]
    fn save_entries_never_rewrites_a_list_with_errors() {
        let s = Sandbox::new("invalid");
        let original = "bogus: Ana Zorbaldo\nperson: Luis\n";
        let path = s.write("terms.txt", original);
        let result = save_entries(
            &path,
            &[TermEntry {
                category: Some(Category::Person),
                value: "Ana Zorbaldo".to_owned(),
            }],
        );
        assert!(matches!(
            result,
            Err(TermsError::Invalid(TermListError::UnknownCategory {
                line: 1
            }))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}
