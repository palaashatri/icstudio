//! Guarded agent recipes: a fixed, provenance-recording sequence of existing
//! tool calls over the active project.
//!
//! A recipe is a small state machine. Every step delegates to the same tool
//! implementation the MCP surface exposes ([`McpServer::schematic_inspect_tool`],
//! [`McpServer::schematic_patch_tool`], [`McpServer::simulate_tool`], and
//! [`McpServer::drc_run_tool`]), so there is no second code path.
//!
//! # The `inverter_characterize` recipe
//!
//! 1. `inspect`: read the stored schematic and its revision `R`.
//! 2. `dry_run`: preview a semantic patch (set `w=2u` on the first instance)
//!    and prove it wrote nothing: the stored schematic must still be identical.
//! 3. `commit`: apply the same patch with `expectedRevision = R`; the store
//!    moves to exactly `R + 1`.
//! 4. `simulate`: run the operating point through the shared
//!    [`icstudio_spice::run_simulation`] path and persist the result.
//! 5. `drc`: only when a layout was named; check it with the structural
//!    baseline deck and persist the report.
//!
//! Every step appends a provenance entry `{step, tool, requestId, revision?,
//! runId?}` (`violations` on the DRC step, `error` on a failed step). The first
//! failing step aborts the recipe: no later step runs. The single mutation is
//! the revision-checked patch commit, which is atomic, so the store is either
//! untouched or exactly one revision ahead - never partially edited.

use icstudio_pdk::DevicePackage;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{Schematic, SchematicStore};

use crate::McpServer;
use crate::tools::{json_string, optional_string, required_string, tool_result};

/// The only recipe implemented by this module.
pub const INVERTER_RECIPE: &str = "inverter_characterize";

/// One recipe step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Inspect,
    DryRun,
    Commit,
    Simulate,
    Drc,
    Done,
}

impl Phase {
    fn step_and_tool(self) -> (&'static str, &'static str) {
        match self {
            Phase::Inspect => ("inspect", "schematic.inspect"),
            Phase::DryRun => ("dry_run", "schematic.patch"),
            Phase::Commit => ("commit", "schematic.patch"),
            Phase::Simulate => ("simulate", "simulate"),
            Phase::Drc => ("drc", "drc.run"),
            Phase::Done => ("done", "done"),
        }
    }
}

/// One recorded provenance entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProvenanceStep {
    step: &'static str,
    tool: &'static str,
    request_id: String,
    revision: Option<u64>,
    run_id: Option<String>,
    violations: Option<usize>,
    error: Option<String>,
}

impl ProvenanceStep {
    fn success(
        step: &'static str,
        tool: &'static str,
        request_id: String,
        revision: Option<u64>,
    ) -> Self {
        ProvenanceStep {
            step,
            tool,
            request_id,
            revision,
            run_id: None,
            violations: None,
            error: None,
        }
    }

    fn to_json(&self) -> String {
        let mut fields = vec![
            format!("\"step\":{}", json_string(self.step)),
            format!("\"tool\":{}", json_string(self.tool)),
            format!("\"requestId\":{}", json_string(&self.request_id)),
        ];
        if let Some(revision) = self.revision {
            fields.push(format!("\"revision\":{revision}"));
        }
        if let Some(run_id) = &self.run_id {
            fields.push(format!("\"runId\":{}", json_string(run_id)));
        }
        if let Some(violations) = self.violations {
            fields.push(format!("\"violations\":{violations}"));
        }
        if let Some(error) = &self.error {
            fields.push(format!("\"error\":{}", json_string(error)));
        }
        format!("{{{}}}", fields.join(","))
    }
}

/// A guarded recipe execution. Drive it with [`RecipeRun::advance`] until it
/// returns `false`, then read [`RecipeRun::to_json`].
///
/// The `agent.recipe` tool runs the whole sequence in one request; tests can
/// advance step by step to observe a guard (for example, a store bumped
/// between the dry run and the commit).
#[derive(Debug, Clone)]
pub struct RecipeRun {
    recipe: String,
    schematic: String,
    layout: Option<String>,
    request_prefix: String,
    phase: Phase,
    steps: Vec<ProvenanceStep>,
    revision: u64,
    final_revision: u64,
    ok: bool,
    failure: Option<(i32, String)>,
    target_instance: Option<String>,
    snapshot: Option<Schematic>,
}

impl RecipeRun {
    /// Starts a recipe. An unknown recipe is an error (reported as -32602 by
    /// the tool).
    pub fn new(
        request_id: &str,
        recipe: &str,
        schematic: &str,
        layout: Option<String>,
    ) -> Result<Self, String> {
        if recipe != INVERTER_RECIPE {
            return Err(format!(
                "unknown recipe '{recipe}'; expected '{INVERTER_RECIPE}'"
            ));
        }
        Ok(RecipeRun {
            recipe: recipe.to_string(),
            schematic: schematic.to_string(),
            layout,
            request_prefix: request_id.to_string(),
            phase: Phase::Inspect,
            steps: Vec::new(),
            revision: 0,
            final_revision: 0,
            ok: true,
            failure: None,
            target_instance: None,
            snapshot: None,
        })
    }

    /// Runs one step. Returns `true` while the recipe can continue and `false`
    /// once it is finished or aborted.
    pub fn advance(&mut self, server: &McpServer) -> bool {
        if self.phase == Phase::Done {
            return false;
        }
        let request_id = format!("{}.{}", self.request_prefix, self.steps.len() + 1);
        let phase = self.phase;
        let outcome = match phase {
            Phase::Inspect => self.inspect(server, &request_id),
            Phase::DryRun => self.dry_run(server, &request_id),
            Phase::Commit => self.commit(server, &request_id),
            Phase::Simulate => self.simulate(server, &request_id),
            Phase::Drc => self.drc(server, &request_id),
            Phase::Done => unreachable!("done is handled above"),
        };
        match outcome {
            Ok(next) => {
                self.phase = next;
                true
            }
            Err((code, message)) => {
                let (step, tool) = phase.step_and_tool();
                let mut entry = ProvenanceStep::success(step, tool, request_id, None);
                entry.error = Some(message.clone());
                self.steps.push(entry);
                self.failure = Some((code, message));
                self.ok = false;
                self.phase = Phase::Done;
                self.refresh_revision(server);
                false
            }
        }
    }

    /// Whether the recipe ran to completion without a failed step.
    pub fn ok(&self) -> bool {
        self.ok && self.phase == Phase::Done
    }

    /// The last known revision of the stored schematic.
    pub fn final_revision(&self) -> u64 {
        self.final_revision
    }

    /// A failure of the very first step, which the tool reports as a JSON-RPC
    /// error instead of an `ok: false` result.
    pub fn first_step_failure(&self) -> Option<(i32, &str)> {
        if self.steps.len() == 1 && !self.ok {
            self.failure
                .as_ref()
                .map(|(code, message)| (*code, message.as_str()))
        } else {
            None
        }
    }

    /// The provenance result `{recipe, steps, finalRevision, ok}`.
    pub fn to_json(&self) -> String {
        let steps = self
            .steps
            .iter()
            .map(ProvenanceStep::to_json)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"recipe\":{},\"steps\":[{}],\"finalRevision\":{},\"ok\":{}}}",
            json_string(&self.recipe),
            steps,
            self.final_revision,
            self.ok
        )
    }

    fn inspect(&mut self, server: &McpServer, request_id: &str) -> Result<Phase, (i32, String)> {
        let arguments = parse(&format!("{{\"name\":{}}}", json_string(&self.schematic)))
            .expect("generated arguments are valid JSON");
        let response = server.schematic_inspect_tool(request_id, &arguments);
        let structured = structured_result(&response)?;
        let revision = structured
            .get("revision")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| (-32001, "schematic.inspect returned no revision".to_string()))?;
        self.revision = revision as u64;
        self.final_revision = self.revision;

        // The guard snapshot: the stored schematic must stay identical
        // through the dry run.
        let active = active_project(server)?;
        let snapshot =
            SchematicStore::open(active, &self.schematic).map_err(|error| (-32001, error.0))?;
        self.target_instance =
            Some(snapshot.instances().keys().next().cloned().ok_or_else(|| {
                (
                    -32001,
                    format!("schematic '{}' has no instances to patch", self.schematic),
                )
            })?);
        self.snapshot = Some(snapshot);

        self.steps.push(ProvenanceStep::success(
            "inspect",
            "schematic.inspect",
            request_id.to_string(),
            Some(self.revision),
        ));
        Ok(Phase::DryRun)
    }

    fn dry_run(&mut self, server: &McpServer, request_id: &str) -> Result<Phase, (i32, String)> {
        let arguments = self.patch_arguments(true);
        let response = server.schematic_patch_tool(request_id, &arguments);
        let structured = structured_result(&response)?;

        // No write: the stored schematic is still exactly the inspected one.
        let active = active_project(server)?;
        let stored =
            SchematicStore::open(active, &self.schematic).map_err(|error| (-32001, error.0))?;
        if Some(&stored) != self.snapshot.as_ref() {
            return Err((-32001, "dry run modified the stored schematic".to_string()));
        }
        let revision = structured
            .get("revision")
            .and_then(JsonValue::as_i64)
            .unwrap_or(self.revision as i64) as u64;
        if revision != self.revision {
            return Err((
                -32004,
                format!(
                    "revision conflict: expected {}, current {revision}",
                    self.revision
                ),
            ));
        }
        self.steps.push(ProvenanceStep::success(
            "dry_run",
            "schematic.patch",
            request_id.to_string(),
            Some(self.revision),
        ));
        Ok(Phase::Commit)
    }

    fn commit(&mut self, server: &McpServer, request_id: &str) -> Result<Phase, (i32, String)> {
        let arguments = self.patch_arguments(false);
        let response = server.schematic_patch_tool(request_id, &arguments);
        let structured = structured_result(&response)?;
        let revision = structured
            .get("revision")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| (-32001, "schematic.patch returned no revision".to_string()))?
            as u64;
        if revision != self.revision + 1 {
            return Err((
                -32001,
                format!(
                    "commit advanced to revision {revision}, expected {}",
                    self.revision + 1
                ),
            ));
        }
        self.revision = revision;
        self.final_revision = revision;
        self.steps.push(ProvenanceStep::success(
            "commit",
            "schematic.patch",
            request_id.to_string(),
            Some(revision),
        ));
        Ok(Phase::Simulate)
    }

    fn simulate(&mut self, server: &McpServer, request_id: &str) -> Result<Phase, (i32, String)> {
        let arguments = parse(&format!(
            "{{\"name\":{},\"analysis\":\"op\",\"persist\":true}}",
            json_string(&self.schematic)
        ))
        .expect("generated arguments are valid JSON");
        let response = server.simulate_tool(request_id, &arguments);
        let structured = structured_result(&response)?;
        let mut entry = ProvenanceStep::success(
            "simulate",
            "simulate",
            request_id.to_string(),
            Some(self.revision),
        );
        entry.run_id = structured
            .get("persistedRun")
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        self.steps.push(entry);
        Ok(if self.layout.is_some() {
            Phase::Drc
        } else {
            Phase::Done
        })
    }

    fn drc(&mut self, server: &McpServer, request_id: &str) -> Result<Phase, (i32, String)> {
        let layout = self
            .layout
            .clone()
            .expect("the DRC phase only runs when a layout was named");
        let deck = baseline_drc_deck();
        let arguments = parse(&format!(
            "{{\"layout\":{},\"rules\":{},\"persist\":true}}",
            json_string(&layout),
            json_string(&deck)
        ))
        .expect("generated arguments are valid JSON");
        let response = server.drc_run_tool(request_id, &arguments);
        let structured = structured_result(&response)?;
        let violations = structured
            .get("violationCount")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| (-32001, "drc.run returned no violation count".to_string()))?;
        let mut entry = ProvenanceStep::success(
            "drc",
            "drc.run",
            request_id.to_string(),
            Some(self.revision),
        );
        entry.violations = Some(violations as usize);
        entry.run_id = structured
            .get("persistedRun")
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        self.steps.push(entry);
        Ok(Phase::Done)
    }

    /// The dry-run/commit arguments: set `w=2u` on the first instance.
    fn patch_arguments(&self, dry_run: bool) -> JsonValue {
        let dry_run = if dry_run { ",\"dryRun\":true" } else { "" };
        parse(&format!(
            "{{\"name\":{},\"expectedRevision\":{}{dry_run},\
\"operations\":[{{\"op\":\"set_instance_parameter\",\"instance\":{},\"name\":\"w\",\"value\":\"2u\"}}]}}",
            json_string(&self.schematic),
            self.revision,
            json_string(self.target_instance.as_deref().unwrap_or_default())
        ))
        .expect("generated arguments are valid JSON")
    }

    fn refresh_revision(&mut self, server: &McpServer) {
        let Some(active) = &server.active_project else {
            return;
        };
        if let Ok(stored) = SchematicStore::open(active, &self.schematic) {
            self.final_revision = stored.revision();
        }
    }
}

/// Runs `agent.recipe`: validate the arguments, execute the guarded sequence,
/// and return either the provenance result or the first-step error.
pub(crate) fn agent_recipe_tool(server: &McpServer, id: &str, arguments: &JsonValue) -> String {
    let recipe = match required_string(arguments, "recipe") {
        Ok(value) => value,
        Err(message) => return crate::error_response(id, -32602, &message),
    };
    let schematic = match required_string(arguments, "schematic") {
        Ok(value) => value,
        Err(message) => return crate::error_response(id, -32602, &message),
    };
    let layout = match optional_string(arguments, "layout") {
        Ok(value) => value,
        Err(message) => return crate::error_response(id, -32602, &message),
    };
    let mut run = match RecipeRun::new(id, &recipe, &schematic, layout) {
        Ok(run) => run,
        Err(message) => return crate::error_response(id, -32602, &message),
    };
    while run.advance(server) {}
    if let Some((code, message)) = run.first_step_failure() {
        return crate::error_response(id, code, message);
    }
    tool_result(id, &run.to_json())
}

fn active_project(server: &McpServer) -> Result<&std::path::Path, (i32, String)> {
    server.active_project.as_deref().ok_or_else(|| {
        (
            -32003,
            "ICSTUDIO_ACTIVE_PROJECT is not configured".to_string(),
        )
    })
}

/// Extracts `structuredContent` from a tool response, or the JSON-RPC error.
fn structured_result(response: &str) -> Result<JsonValue, (i32, String)> {
    let value = parse(response).map_err(|error| (-32001, error.0))?;
    if let Some(error) = value.get("error") {
        let code = error
            .get("code")
            .and_then(JsonValue::as_i64)
            .unwrap_or(i64::from(-32001)) as i32;
        let message = error
            .get("message")
            .and_then(JsonValue::as_str)
            .unwrap_or("tool call failed")
            .to_string();
        return Err((code, message));
    }
    value
        .get("result")
        .and_then(|result| result.get("structuredContent"))
        .cloned()
        .ok_or_else(|| {
            (
                -32001,
                "tool response has no structured content".to_string(),
            )
        })
}

/// The structural baseline DRC deck over the built-in placeholder layers.
fn baseline_drc_deck() -> String {
    let package = DevicePackage::sky130_style();
    let technology = package.technology();
    let lookup = |name: &str, purpose: &str| {
        let layer = technology
            .layer(name, purpose)
            .unwrap_or_else(|| panic!("built-in package is missing layer {name}/{purpose}"));
        (layer.gds_layer, layer.gds_datatype)
    };
    let metal1 = lookup("metal1", "drawing");
    let pin = lookup("metal1", "pin");
    let diff = lookup("diff", "drawing");
    let poly = lookup("poly", "drawing");
    format!(
        "ICSTUDIO_DRC\t1\n\
layer\tM1\t{}\t{}\n\
layer\tPIN\t{}\t{}\n\
layer\tDIFF\t{}\t{}\n\
layer\tPOLY\t{}\t{}\n\
rule\tM1.WIDTH\tmin_width\tM1\t10\n\
rule\tM1.SPACE\tmin_spacing\tM1\tM1\t10\n\
rule\tPIN.WIDTH\tmin_width\tPIN\t5\n\
rule\tDIFF.WIDTH\tmin_width\tDIFF\t10\n\
rule\tPOLY.WIDTH\tmin_width\tPOLY\t10\n",
        metal1.0, metal1.1, pin.0, pin.1, diff.0, diff.1, poly.0, poly.1
    )
}
