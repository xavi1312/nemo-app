//! The pseudonymize map: where it may live, its lock and how it is opened.
//!
//! Prompting for the password is the caller's job (the CLI reads it from the
//! terminal, the GUI from a text field): [`prepare_map`] checks the location
//! and takes the lock, then [`PendingMap::open`] takes the password.

use std::path::{Path, PathBuf};

use nemo_core::{
    MapError as CoreMapError, Plan, SecretString, TokenMap, load_map, relative_to, resolve_path,
};

use crate::clock::utc_now;

/// Why a map could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    #[error("the map cannot be inside --output: anything there may be shared")]
    InsideOutput,
    #[error("the map cannot be an input, an output or the report")]
    ClashesWithRun,
    #[error("the map is in use by another nemo run; if none is running, delete {}", .0.display())]
    InUse(PathBuf),
    #[error("the map was created or removed by something else meanwhile; run again")]
    Changed,
    #[error("cannot lock the map")]
    Lock(#[source] std::io::Error),
    #[error(transparent)]
    Load(#[from] CoreMapError),
}

/// Where the pseudonymize map is saved after the run, and how. Holds the
/// map's lock until it is dropped, after the map is saved.
#[derive(Debug)]
pub struct MapTarget {
    pub path: PathBuf,
    pub password: SecretString,
    pub created: String,
    _lock: MapLock,
}

/// An exclusive `<map>.lock` file next to the map. Two runs sharing a map
/// would both continue the same numbering and the last save would win, so
/// the other run's outputs could not be reverted. Removed when dropped.
#[derive(Debug)]
pub struct MapLock(PathBuf);

impl MapLock {
    /// Creates the lock file next to `map`.
    pub fn acquire(map: &Path) -> Result<Self, MapError> {
        let mut name = map.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let path = map.with_file_name(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Ok(Self(path)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(MapError::InUse(path))
            }
            Err(err) => Err(MapError::Lock(err)),
        }
    }
}

impl Drop for MapLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A map whose location was checked and whose lock is held, waiting for its
/// password.
#[derive(Debug)]
pub struct PendingMap {
    path: PathBuf,
    lock: MapLock,
    /// Whether the file existed when the lock was taken: the password asked
    /// for depends on it, so [`PendingMap::open`] must decide the same way.
    existed: bool,
}

impl PendingMap {
    fn new(path: PathBuf, lock: MapLock) -> Self {
        let existed = path.exists();
        Self {
            path,
            lock,
            existed,
        }
    }

    /// Whether the map file exists (ask for its password) or will be created
    /// (ask for a new one).
    pub fn exists(&self) -> bool {
        self.existed
    }

    /// Loads the map with `password`, or starts a new one when the file did
    /// not exist. Refused with [`MapError::Changed`] if the file appeared or
    /// disappeared since [`prepare_map`]: a new map would overwrite it, or
    /// the password was asked for the wrong case.
    pub fn open(self, password: SecretString) -> Result<(MapTarget, TokenMap), MapError> {
        let Self {
            path,
            lock,
            existed,
        } = self;
        if path.exists() != existed {
            return Err(MapError::Changed);
        }
        if existed {
            let loaded = load_map(&path, &password)?;
            let target = MapTarget {
                path,
                password,
                created: loaded.created,
                _lock: lock,
            };
            Ok((target, loaded.map))
        } else {
            let target = MapTarget {
                path,
                password,
                created: utc_now(),
                _lock: lock,
            };
            Ok((target, TokenMap::new()))
        }
    }
}

/// Checks where the map at `map_path` may live and locks it.
pub fn prepare_map(map_path: &Path, cwd: &Path, plan: &Plan) -> Result<PendingMap, MapError> {
    // Resolved like the plan paths, so the location checks compare like with like.
    let path = resolve_path(cwd, map_path);
    check_map_location(&path, plan)?;
    let lock = MapLock::acquire(&path)?;
    Ok(PendingMap::new(path, lock))
}

/// The map must stay out of the output (which may be shared with an LLM) and
/// must not be one of the files being processed or written, a PDF's Markdown
/// fallback included.
pub fn check_map_location(map: &Path, plan: &Plan) -> Result<(), MapError> {
    if let Some(dir) = &plan.output_dir
        && map.ancestors().any(|ancestor| same_path(ancestor, dir))
    {
        return Err(MapError::InsideOutput);
    }
    let mut run_paths =
        std::iter::once(plan.report_path.as_path()).chain(plan.files.iter().flat_map(|f| {
            [f.input.as_path(), f.output.as_path()]
                .into_iter()
                .chain(f.fallback.as_ref().map(|o| o.output.as_path()))
        }));
    if run_paths.any(|path| same_path(map, path)) {
        return Err(MapError::ClashesWithRun);
    }
    Ok(())
}

/// True when both paths name the same entry: equal without regard to case,
/// or, when both exist, the same file by identity (links included).
///
/// Case is ignored because the default file systems of macOS and Windows
/// ignore it and the output may not exist yet to ask. On a case-sensitive
/// file system this only refuses a name that differs in case, and the user
/// picks another.
fn same_path(a: &Path, b: &Path) -> bool {
    let folded = |path: &Path| -> Vec<String> {
        path.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    if folded(a) == folded(b) {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// An input as the report header shows it: relative, never absolute (which
/// would include the user name), with a trailing `/` for directories.
pub fn display_input(input: &Path, cwd: &Path) -> String {
    let absolute: PathBuf = if input.is_absolute() {
        input.to_path_buf()
    } else {
        cwd.join(input)
    };
    let absolute = absolute.canonicalize().unwrap_or(absolute);
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let mut shown = relative_to(&absolute, &cwd)
        .to_string_lossy()
        .replace('\\', "/");
    if absolute.is_dir() && !shown.ends_with('/') {
        shown.push('/');
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder, removed when dropped, also when a test fails.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("nemo-host-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_second_lock_on_the_same_map_is_refused_until_the_first_is_dropped() {
        let dir = Scratch::new("lock");
        let map = dir.0.join("run.map");
        let first = MapLock::acquire(&map).expect("first lock");
        assert!(matches!(MapLock::acquire(&map), Err(MapError::InUse(_))));
        drop(first);
        assert!(MapLock::acquire(&map).is_ok());
    }

    #[test]
    fn a_map_created_after_preparing_is_not_overwritten() {
        let dir = Scratch::new("changed");
        let map = dir.0.join("run.map");
        let pending = PendingMap::new(map.clone(), MapLock::acquire(&map).expect("lock"));
        assert!(!pending.exists());
        std::fs::write(&map, "invented other map").expect("write");
        let result = pending.open(SecretString::from("invented-pass".to_owned()));
        assert!(matches!(result, Err(MapError::Changed)));
        assert_eq!(std::fs::read(&map).expect("read"), b"invented other map");
    }

    #[test]
    fn a_map_deleted_after_preparing_is_not_replaced_by_a_new_one() {
        let dir = Scratch::new("deleted");
        let map = dir.0.join("run.map");
        std::fs::write(&map, "invented map").expect("write");
        let pending = PendingMap::new(map.clone(), MapLock::acquire(&map).expect("lock"));
        assert!(pending.exists());
        std::fs::remove_file(&map).expect("remove");
        let result = pending.open(SecretString::from("invented-pass".to_owned()));
        assert!(matches!(result, Err(MapError::Changed)));
    }

    /// A plan with one file: `input` written to `output`, with an optional
    /// Markdown fallback, into `output_dir` (or a single output).
    fn plan_of(dir: &Path, output: &str, fallback: Option<&str>, output_dir: Option<&str>) -> Plan {
        let output = dir.join(output);
        Plan {
            files: vec![nemo_core::plan::PlannedFile {
                input: dir.join("c.pdf"),
                relative_input: PathBuf::from("c.pdf"),
                relative_output: PathBuf::from(output.file_name().expect("name")),
                output,
                renamed_from: None,
                keep_format: fallback.is_some(),
                fallback: fallback.map(|f| nemo_core::plan::PlannedOutput {
                    output: dir.join(f),
                    relative_output: PathBuf::from(f),
                    renamed_from: None,
                }),
            }],
            report_path: dir.join("report.md"),
            output_dir: output_dir.map(|d| dir.join(d)),
        }
    }

    #[test]
    fn a_map_in_the_output_folder_written_with_other_case_is_refused() {
        let dir = Scratch::new("case-dir");
        let plan = plan_of(&dir.0, "Out/c.md", None, Some("Out"));
        let map = dir.0.join("out").join("run.map");
        assert!(matches!(
            check_map_location(&map, &plan),
            Err(MapError::InsideOutput)
        ));
    }

    #[test]
    fn a_map_that_is_an_output_with_other_case_is_refused() {
        let dir = Scratch::new("case-file");
        let plan = plan_of(&dir.0, "Result.md", None, None);
        assert!(matches!(
            check_map_location(&dir.0.join("result.md"), &plan),
            Err(MapError::ClashesWithRun)
        ));
    }

    #[test]
    fn a_map_that_is_the_markdown_fallback_of_a_pdf_is_refused() {
        let dir = Scratch::new("fallback");
        let plan = plan_of(&dir.0, "c.anon.pdf", Some("c.anon.md"), None);
        assert!(matches!(
            check_map_location(&dir.0.join("c.anon.md"), &plan),
            Err(MapError::ClashesWithRun)
        ));
    }

    #[test]
    fn a_map_beside_the_run_is_accepted() {
        let dir = Scratch::new("beside");
        let plan = plan_of(&dir.0, "Out/c.md", None, Some("Out"));
        assert!(check_map_location(&dir.0.join("run.map"), &plan).is_ok());
    }

    #[test]
    fn location_errors_keep_the_cli_messages() {
        assert_eq!(
            MapError::InsideOutput.to_string(),
            "the map cannot be inside --output: anything there may be shared"
        );
        assert_eq!(
            MapError::ClashesWithRun.to_string(),
            "the map cannot be an input, an output or the report"
        );
        assert_eq!(
            MapError::InUse(PathBuf::from("run.map.lock")).to_string(),
            "the map is in use by another nemo run; if none is running, delete run.map.lock"
        );
    }
}
