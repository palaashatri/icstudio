//! `tapeout.package` and `tapeout.verify` over the active project.
//!
//! Packaging writes the deterministic signoff package under
//! `<activeProject>/.icstudio/tapeout/<design>/` (a derived artifact, never
//! project state) and returns a bounded manifest summary. Verification
//! re-hashes the package and returns the bounded signoff gate summary.

use icstudio_platform::json::JsonValue;
use icstudio_project::tapeout::{self, TapeoutArtifact};
use icstudio_schematic::{SchematicStore, netlist};
use icstudio_spice::schematic_library;

use crate::tools::{required_string, tool_result};
use crate::{McpServer, error_response};

impl McpServer {
    /// The schematic netlist artifact of `design`, or nothing when no stored
    /// schematic has that name.
    fn tapeout_netlist(
        &self,
        project: &std::path::Path,
        design: &str,
    ) -> Result<Option<TapeoutArtifact>, String> {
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

    /// `tapeout.package`: collect, stage, and publish the design package.
    pub(crate) fn tapeout_package_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let design = match required_string(arguments, "design") {
            Ok(design) => design,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let extras: Vec<TapeoutArtifact> = match self.tapeout_netlist(active, &design) {
            Ok(artifact) => artifact.into_iter().collect(),
            Err(message) => return error_response(id, -32001, &message),
        };
        match tapeout::package(active, &design, &extras) {
            Ok(manifest) => tool_result(
                id,
                &format!(
                    "{{\"design\":\"{}\",\"files\":{}}}",
                    icstudio_platform::json::escape(&manifest.design),
                    manifest.files.len()
                ),
            ),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    /// `tapeout.verify`: re-hash the package and apply the signoff gates.
    pub(crate) fn tapeout_verify_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let design = match required_string(arguments, "design") {
            Ok(design) => design,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match tapeout::verify(active, &design) {
            Ok(summary) => tool_result(id, &summary.to_json()),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }
}
