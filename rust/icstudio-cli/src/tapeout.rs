//! `tapeout.package` and `tapeout.verify` on the headless CLI (M8 tapeout
//! evidence).
//!
//! Packaging collects the stored layout GDSII, the schematic netlist, the
//! latest signoff reports, and the model versions into
//! `<project>/.icstudio/tapeout/<design>/` (see [`icstudio_project::tapeout`]).
//! Verification re-hashes the package and applies the signoff gates.

use std::path::Path;

use icstudio_project::tapeout::{
    TapeoutArtifact, TapeoutError, TapeoutManifest, TapeoutSummary, package, verify,
};
use icstudio_project::{LayoutStore, ProjectNames};
use icstudio_schematic::{SchematicStore, netlist};
use icstudio_spice::schematic_library;

/// The schematic netlist artifact of `design`, or nothing when the project has
/// no stored schematic with that name.
fn netlist_artifact(project: &Path, design: &str) -> Result<Option<TapeoutArtifact>, String> {
    let stored = SchematicStore::list(project)
        .map_err(|error| error.0)?
        .iter()
        .any(|name| name == design);
    if !stored {
        return Ok(None);
    }
    let schematic = SchematicStore::open(project, design).map_err(|error| error.0)?;
    let library = schematic_library(project).map_err(|error| error.0)?;
    let flattened = netlist(&schematic, &library).map_err(|error| error.0)?;
    let text = icstudio_netlist::SpiceWriter::canonical_text(&flattened)
        .map_err(|error| error.to_string())?;
    Ok(Some(TapeoutArtifact::text(
        "netlist",
        "netlist.spice",
        &text,
    )))
}

/// Packages `design` from `project`; returns the manifest.
pub fn package_design(project: &Path, design: &str) -> Result<TapeoutManifest, String> {
    // The design name addresses the stored layout: reject it before the store.
    ProjectNames::component("design", design.to_string()).map_err(|error| error.to_string())?;
    LayoutStore::path(project, design).map_err(|error| error.to_string())?;
    let extras: Vec<TapeoutArtifact> = netlist_artifact(project, design)?.into_iter().collect();
    package(project, design, &extras).map_err(|error| error.0)
}

/// Verifies the packaged `design`; see [`verify`].
pub fn verify_design(project: &Path, design: &str) -> Result<TapeoutSummary, String> {
    verify(project, design).map_err(|error: TapeoutError| error.0)
}
