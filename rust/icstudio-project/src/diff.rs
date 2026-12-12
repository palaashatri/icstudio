//! Semantic project diffs between two authoritative snapshots.
//!
//! The diff is a flat set comparison: every library, cell, or view present in
//! the later snapshot but not the earlier one is reported as added, and every
//! entry present only in the earlier one is reported as removed. A library
//! added together with its cells therefore reports both the library and each
//! of its cells; that keeps the diff self-describing for conflict reports and
//! review packages.
//!
//! All collections are sorted, so two runs over the same snapshots produce
//! byte-identical JSON and text, independent of map iteration.

use crate::ProjectSnapshot;

/// Added and removed hierarchy entries between two project snapshots.
///
/// Revisions and project identity are deliberately not part of the diff: two
/// snapshots with equal hierarchy compare equal even when their revisions
/// differ.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectDiff {
    /// Library names present only in the later snapshot.
    pub libraries_added: Vec<String>,
    /// Library names present only in the earlier snapshot.
    pub libraries_removed: Vec<String>,
    /// `(library, cell)` pairs present only in the later snapshot.
    pub cells_added: Vec<(String, String)>,
    /// `(library, cell)` pairs present only in the earlier snapshot.
    pub cells_removed: Vec<(String, String)>,
    /// `(library, cell, view)` triples present only in the later snapshot.
    pub views_added: Vec<(String, String, String)>,
    /// `(library, cell, view)` triples present only in the earlier snapshot.
    pub views_removed: Vec<(String, String, String)>,
}

impl ProjectDiff {
    /// Computes the semantic difference `before -> after`.
    pub fn between(before: &ProjectSnapshot, after: &ProjectSnapshot) -> Self {
        let mut diff = ProjectDiff::default();

        for (library_name, library) in &after.libraries {
            let previous = before.libraries.get(library_name);
            if previous.is_none() {
                diff.libraries_added.push(library_name.clone());
            }
            for (cell_name, cell) in &library.cells {
                let previous_cell = previous.and_then(|value| value.cells.get(cell_name));
                if previous_cell.is_none() {
                    diff.cells_added
                        .push((library_name.clone(), cell_name.clone()));
                }
                for view_name in cell.views.keys() {
                    if !previous_cell.is_some_and(|value| value.views.contains_key(view_name)) {
                        diff.views_added.push((
                            library_name.clone(),
                            cell_name.clone(),
                            view_name.clone(),
                        ));
                    }
                }
            }
        }

        for (library_name, library) in &before.libraries {
            let next = after.libraries.get(library_name);
            if next.is_none() {
                diff.libraries_removed.push(library_name.clone());
            }
            for (cell_name, cell) in &library.cells {
                let next_cell = next.and_then(|value| value.cells.get(cell_name));
                if next_cell.is_none() {
                    diff.cells_removed
                        .push((library_name.clone(), cell_name.clone()));
                }
                for view_name in cell.views.keys() {
                    if !next_cell.is_some_and(|value| value.views.contains_key(view_name)) {
                        diff.views_removed.push((
                            library_name.clone(),
                            cell_name.clone(),
                            view_name.clone(),
                        ));
                    }
                }
            }
        }

        diff.sort();
        diff
    }

    /// True when the two snapshots have the same hierarchy.
    pub fn is_empty(&self) -> bool {
        self.libraries_added.is_empty()
            && self.libraries_removed.is_empty()
            && self.cells_added.is_empty()
            && self.cells_removed.is_empty()
            && self.views_added.is_empty()
            && self.views_removed.is_empty()
    }

    /// Total number of reported entries.
    pub fn len(&self) -> usize {
        self.libraries_added.len()
            + self.libraries_removed.len()
            + self.cells_added.len()
            + self.cells_removed.len()
            + self.views_added.len()
            + self.views_removed.len()
    }

    /// Canonical one-line JSON with a fixed key order and sorted arrays.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"librariesAdded\":{},\"librariesRemoved\":{},\
\"cellsAdded\":{},\"cellsRemoved\":{},\
\"viewsAdded\":{},\"viewsRemoved\":{}}}",
            string_array(&self.libraries_added),
            string_array(&self.libraries_removed),
            pair_array(&self.cells_added),
            pair_array(&self.cells_removed),
            triple_array(&self.views_added),
            triple_array(&self.views_removed)
        )
    }

    /// Canonical line-oriented text: one `kind +/- path` line per entry.
    ///
    /// ```text
    /// library + analog
    /// cell + analog/inverter
    /// view + analog/inverter/schematic
    /// ```
    ///
    /// An empty diff renders as the empty string.
    pub fn to_text(&self) -> String {
        let mut lines = Vec::with_capacity(self.len());
        for name in &self.libraries_added {
            lines.push(format!("library + {name}"));
        }
        for name in &self.libraries_removed {
            lines.push(format!("library - {name}"));
        }
        for (library, cell) in &self.cells_added {
            lines.push(format!("cell + {library}/{cell}"));
        }
        for (library, cell) in &self.cells_removed {
            lines.push(format!("cell - {library}/{cell}"));
        }
        for (library, cell, view) in &self.views_added {
            lines.push(format!("view + {library}/{cell}/{view}"));
        }
        for (library, cell, view) in &self.views_removed {
            lines.push(format!("view - {library}/{cell}/{view}"));
        }
        lines.join("\n")
    }

    fn sort(&mut self) {
        self.libraries_added.sort();
        self.libraries_removed.sort();
        self.cells_added.sort();
        self.cells_removed.sort();
        self.views_added.sort();
        self.views_removed.sort();
    }
}

impl std::fmt::Display for ProjectDiff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_text())
    }
}

fn string_array(values: &[String]) -> String {
    let items = values
        .iter()
        .map(|value| format!("\"{}\"", crate::escape_json(value)))
        .collect::<Vec<_>>();
    format!("[{}]", items.join(","))
}

fn pair_array(values: &[(String, String)]) -> String {
    let items = values
        .iter()
        .map(|(first, second)| {
            format!(
                "[\"{}\",\"{}\"]",
                crate::escape_json(first),
                crate::escape_json(second)
            )
        })
        .collect::<Vec<_>>();
    format!("[{}]", items.join(","))
}

fn triple_array(values: &[(String, String, String)]) -> String {
    let items = values
        .iter()
        .map(|(first, second, third)| {
            format!(
                "[\"{}\",\"{}\",\"{}\"]",
                crate::escape_json(first),
                crate::escape_json(second),
                crate::escape_json(third)
            )
        })
        .collect::<Vec<_>>();
    format!("[{}]", items.join(","))
}
