//! Layout file store: `.icstudio/layouts/<name>.gds` GDSII streams.
//!
//! A stored layout is keyed by its GDSII library name, so `save`, `open`, and
//! `list` round trip without aliasing. Names are restricted components
//! (`[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or `..`), which keeps every
//! store operation inside the layouts directory. Writes go through a temporary
//! file and an atomic rename.

use std::io;
use std::path::{Path, PathBuf};

use crate::layout::{Layout, LayoutError, read_gds, write_gds};
use crate::names::ProjectNames;
use crate::store::{STATE_DIRECTORY, replace_atomic};

/// Directory under `.icstudio` holding stored layouts.
pub const LAYOUTS_DIRECTORY: &str = "layouts";
/// File extension of a stored GDSII stream.
pub const GDS_EXTENSION: &str = "gds";

/// Error opening, validating, or writing a stored layout.
#[derive(Debug)]
pub enum LayoutStoreError {
    Io(io::Error),
    Layout(LayoutError),
    InvalidName(String),
}

impl std::fmt::Display for LayoutStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutStoreError::Io(error) => write!(f, "layout file error: {error}"),
            LayoutStoreError::Layout(error) => write!(f, "invalid layout: {}", error.0),
            LayoutStoreError::InvalidName(message) => f.write_str(message),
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

    /// Path of the stored layout `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = ProjectNames::component("layout", name.to_string())
            .map_err(|error| LayoutStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(LayoutStoreError::InvalidName(format!(
                "layout name '{checked}' is not a file name"
            )));
        }
        Ok(Self::root(project).join(format!("{checked}.{GDS_EXTENSION}")))
    }

    /// Writes `layout` under its own library name; returns the stored path.
    pub fn save(project: &Path, layout: &Layout) -> Result<PathBuf, LayoutStoreError> {
        let bytes = write_gds(layout)?;
        let destination = Self::path(project, &layout.name)?;
        std::fs::create_dir_all(Self::root(project))?;
        let temporary = destination.with_extension(format!("{GDS_EXTENSION}.tmp"));
        std::fs::write(&temporary, &bytes)?;
        replace_atomic(&temporary, &destination)?;
        Ok(destination)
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

    /// Reads and validates a stored layout.
    pub fn open(project: &Path, name: &str) -> Result<Layout, LayoutStoreError> {
        Self::read(project, name).map(|(layout, _)| layout)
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
        assert_eq!(LayoutStore::open(&root, "beta").unwrap(), sample("beta"));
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
        }
        assert!(LayoutStore::path(root, "top").is_ok());
        assert!(LayoutStore::path(root, "top-1_v2.gds").is_ok());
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
