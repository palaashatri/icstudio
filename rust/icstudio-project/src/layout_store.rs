//! Layout file store: `.icstudio/layouts/<name>.gds` GDSII streams.
//!
//! A stored layout is keyed by its GDSII library name, so `save`, `open`, and
//! `list` round trip without aliasing. Names are restricted components
//! (`[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or `..`), which keeps every
//! store operation inside the layouts directory. Writes go through a temporary
//! file and an atomic rename.
//!
//! Every layout also has a revision sidecar `<name>.rev` holding one unsigned
//! 64-bit integer. [`LayoutStore::save_at`] replaces the stream (and bumps the
//! sidecar to `expected_revision + 1`) only when the stored revision equals the
//! caller's expected revision; [`LayoutStore::open`] returns the layout and its
//! revision together. [`LayoutStore::save`] is the unchecked compatibility
//! entry point: it saves at whatever revision is currently stored. A layout
//! without a sidecar (written before revisions existed) reads as revision 0.
//!
//! Both files are staged as temporaries and renamed; the revision is renamed
//! first so an interrupted save can only make the store look *newer* than its
//! stream, never older, which keeps a stale writer from winning.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::layout::{Layout, LayoutError, read_gds, write_gds};
use crate::names::ProjectNames;
use crate::store::{STATE_DIRECTORY, replace_atomic};

/// Directory under `.icstudio` holding stored layouts.
pub const LAYOUTS_DIRECTORY: &str = "layouts";
/// File extension of a stored GDSII stream.
pub const GDS_EXTENSION: &str = "gds";
/// File extension of a stored layout revision sidecar.
pub const REVISION_EXTENSION: &str = "rev";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error opening, validating, or writing a stored layout.
#[derive(Debug)]
pub enum LayoutStoreError {
    Io(io::Error),
    Layout(LayoutError),
    InvalidName(String),
    /// The caller's expected revision does not match the stored one.
    RevisionConflict {
        expected: u64,
        current: u64,
    },
    /// The revision sidecar is unreadable as an unsigned 64-bit integer.
    InvalidRevision(String),
}

impl std::fmt::Display for LayoutStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutStoreError::Io(error) => write!(f, "layout file error: {error}"),
            LayoutStoreError::Layout(error) => write!(f, "invalid layout: {}", error.0),
            LayoutStoreError::InvalidName(message) => f.write_str(message),
            LayoutStoreError::RevisionConflict { expected, current } => {
                write!(
                    f,
                    "revision conflict: expected {expected}, current {current}"
                )
            }
            LayoutStoreError::InvalidRevision(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LayoutStoreError {}

impl From<io::Error> for LayoutStoreError {
    fn from(error: io::Error) -> Self {
        LayoutStoreError::Io(error)
    }
}

impl From<LayoutError> for LayoutStoreError {
    fn from(error: LayoutError) -> Self {
        LayoutStoreError::Layout(error)
    }
}

/// Durable store of GDSII layouts under a project root.
pub struct LayoutStore;

impl LayoutStore {
    /// `<project>/.icstudio/layouts`.
    pub fn root(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY).join(LAYOUTS_DIRECTORY)
    }

    /// Validated file-name stem shared by the stream and the sidecar.
    fn checked_name(name: &str) -> Result<String, LayoutStoreError> {
        let checked = ProjectNames::component("layout", name.to_string())
            .map_err(|error| LayoutStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(LayoutStoreError::InvalidName(format!(
                "layout name '{checked}' is not a file name"
            )));
        }
        Ok(checked)
    }

    /// Path of the stored layout `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{GDS_EXTENSION}")))
    }

    /// Path of the revision sidecar of the stored layout `name`.
    pub fn revision_path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{REVISION_EXTENSION}")))
    }

    /// Reads the stored revision; a missing sidecar is revision 0.
    fn stored_revision(sidecar: &Path) -> Result<u64, LayoutStoreError> {
        match std::fs::read_to_string(sidecar) {
            Ok(text) => text.trim().parse::<u64>().map_err(|_| {
                LayoutStoreError::InvalidRevision(format!(
                    "layout revision file '{}' is not an unsigned 64-bit integer: {:?}",
                    sidecar.display(),
                    text
                ))
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error.into()),
        }
    }

    /// Current revision of a stored layout (`0` when no sidecar exists).
    pub fn revision(project: &Path, name: &str) -> Result<u64, LayoutStoreError> {
        Self::stored_revision(&Self::revision_path(project, name)?)
    }

    /// Writes `layout` at the currently stored revision; returns the stored path.
    ///
    /// Compatibility entry point for callers that do not participate in
    /// revision checking. Prefer [`LayoutStore::save_at`].
    pub fn save(project: &Path, layout: &Layout) -> Result<PathBuf, LayoutStoreError> {
        let destination = Self::path(project, &layout.name)?;
        let current = Self::revision(project, &layout.name)?;
        Self::save_at(project, current, layout)?;
        Ok(destination)
    }

    /// Writes `layout` when the stored revision equals `expected_revision`.
    ///
    /// On success both the GDSII stream and its `<name>.rev` sidecar hold the
    /// new state at revision `expected_revision + 1`, which is returned. A
    /// stale expectation is rejected with
    /// `revision conflict: expected N, current M` before anything is written.
    pub fn save_at(
        project: &Path,
        expected_revision: u64,
        layout: &Layout,
    ) -> Result<u64, LayoutStoreError> {
        // Encoding validates the layout before any file is touched.
        let bytes = write_gds(layout)?;
        let destination = Self::path(project, &layout.name)?;
        let sidecar = Self::revision_path(project, &layout.name)?;
        let current = Self::stored_revision(&sidecar)?;
        if current != expected_revision {
            return Err(LayoutStoreError::RevisionConflict {
                expected: expected_revision,
                current,
            });
        }
        let next = expected_revision.checked_add(1).ok_or_else(|| {
            LayoutStoreError::InvalidRevision("layout revision overflow".to_string())
        })?;

        std::fs::create_dir_all(Self::root(project))?;
        let stream_tmp = temporary_sibling(&destination, GDS_EXTENSION);
        let revision_tmp = temporary_sibling(&sidecar, REVISION_EXTENSION);

        let staged = (|| -> Result<(), LayoutStoreError> {
            write_synced(&stream_tmp, &bytes)?;
            write_synced(&revision_tmp, next.to_string().as_bytes())?;
            // Revision first: if the stream rename then fails, the store is
            // conservatively newer and a stale writer is rejected, not applied.
            replace_atomic(&revision_tmp, &sidecar)?;
            replace_atomic(&stream_tmp, &destination)?;
            Ok(())
        })();
        if staged.is_err() {
            let _ = std::fs::remove_file(&stream_tmp);
            let _ = std::fs::remove_file(&revision_tmp);
        }
        staged?;
        Ok(next)
    }

    /// Reads a stored layout and the exact bytes it was decoded from.
    pub fn read(project: &Path, name: &str) -> Result<(Layout, Vec<u8>), LayoutStoreError> {
        let path = Self::path(project, name)?;
        let bytes = std::fs::read(&path)?;
        let layout = read_gds(&bytes)?;
        if layout.name != name {
            return Err(LayoutStoreError::InvalidName(format!(
                "stored layout '{name}' contains GDSII library '{}'",
                layout.name
            )));
        }
        Ok((layout, bytes))
    }

    /// Reads a stored layout together with its stored revision.
    pub fn open(project: &Path, name: &str) -> Result<(Layout, u64), LayoutStoreError> {
        let (layout, _) = Self::read(project, name)?;
        let revision = Self::stored_revision(&Self::revision_path(project, name)?)?;
        Ok((layout, revision))
    }

    /// Sorted names of the stored layouts; a missing directory is empty.
    pub fn list(project: &Path) -> Result<Vec<String>, LayoutStoreError> {
        let entries = match std::fs::read_dir(Self::root(project)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some(GDS_EXTENSION) {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        Ok(names)
    }
}

/// Unique sibling temporary path for an atomic write.
fn temporary_sibling(destination: &Path, extension: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("layout");
    destination.with_file_name(format!(
        ".{file_name}.{extension}.tmp.{}.{sequence}",
        std::process::id()
    ))
}

/// Writes and fsyncs one staged file.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), LayoutStoreError> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Geometry, LayoutCell, LayoutShape, Rect};

    fn temporary(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-layout-store-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sample(name: &str) -> Layout {
        let cell = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 10).unwrap()),
            }],
            instances: Vec::new(),
        };
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("TOP".to_string(), cell);
        Layout {
            name: name.to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn save_open_and_list_round_trip() {
        let root = temporary("round-trip");
        assert_eq!(LayoutStore::list(&root).unwrap(), Vec::<String>::new());
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        LayoutStore::save(&root, &sample("beta")).unwrap();
        assert_eq!(LayoutStore::list(&root).unwrap(), ["alpha", "beta"]);
        let (layout, bytes) = LayoutStore::read(&root, "alpha").unwrap();
        assert_eq!(layout, sample("alpha"));
        assert!(!bytes.is_empty());
        assert_eq!(
            LayoutStore::open(&root, "beta").unwrap(),
            (sample("beta"), 1)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn revisions_advance_and_stale_saves_are_rejected() {
        let root = temporary("revision");
        assert_eq!(LayoutStore::save_at(&root, 0, &sample("alpha")).unwrap(), 1);
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 1);
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap().1, 1);

        let mut moved = sample("alpha");
        moved.cells.get_mut("TOP").unwrap().shapes[0].geometry =
            Geometry::Rectangle(Rect::new(5, 5, 20, 20).unwrap());
        assert_eq!(LayoutStore::save_at(&root, 1, &moved).unwrap(), 2);
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap().0, moved);

        let before = std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap();
        let error = LayoutStore::save_at(&root, 1, &sample("alpha")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "revision conflict: expected 1, current 2"
        );
        // The rejected save left the stream and the sidecar untouched.
        assert_eq!(
            std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap(),
            before
        );
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compatibility_save_advances_from_the_stored_revision() {
        let root = temporary("compat");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_layout_without_a_sidecar_reads_as_revision_zero() {
        let root = temporary("legacy");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        std::fs::remove_file(LayoutStore::revision_path(&root, "alpha").unwrap()).unwrap();
        let (layout, revision) = LayoutStore::open(&root, "alpha").unwrap();
        assert_eq!(layout, sample("alpha"));
        assert_eq!(revision, 0);
        // Saving at the observed revision recreates the sidecar.
        assert_eq!(
            LayoutStore::save_at(&root, revision, &sample("alpha")).unwrap(),
            1
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_sidecar_is_rejected() {
        let root = temporary("corrupt");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        std::fs::write(
            LayoutStore::revision_path(&root, "alpha").unwrap(),
            b"not-a-number",
        )
        .unwrap();
        let error = LayoutStore::open(&root, "alpha").unwrap_err();
        assert!(error.to_string().contains("unsigned 64-bit"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_must_be_single_safe_components() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                LayoutStore::path(root, name).is_err(),
                "name '{name}' must be rejected"
            );
            assert!(LayoutStore::revision_path(root, name).is_err());
        }
        assert!(LayoutStore::path(root, "top").is_ok());
        assert!(LayoutStore::path(root, "top-1_v2.gds").is_ok());
        assert_eq!(
            LayoutStore::revision_path(root, "top").unwrap(),
            Path::new("/tmp/project/.icstudio/layouts/top.rev")
        );
    }

    #[test]
    fn a_mismatched_library_name_is_rejected_on_open() {
        let root = temporary("mismatch");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let stored = LayoutStore::root(&root).join("alias.gds");
        std::fs::copy(LayoutStore::root(&root).join("alpha.gds"), &stored).unwrap();
        let error = LayoutStore::open(&root, "alias").unwrap_err();
        assert!(error.to_string().contains("contains GDSII library 'alpha'"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
