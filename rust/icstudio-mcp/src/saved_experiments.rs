//! Saved-experiment tools: `experiment.save`, `experiment.list`,
//! `experiment.show`, `experiment.delete`, `experiment.run`,
//! `experiment.history`, and `experiment.check` over the
//! shared [`icstudio_project::ExperimentStore`] of the active project,
//! mirroring the CLI `experiment save|list|show|delete|run` semantics and
//! shapes (the CLI's argv synthesis has its MCP twin here: the stored
//! per-kind spec is cleaned into the corresponding `experiment.*` tool's
//! arguments and dispatched to that tool's handler).
//!
//! Bounds (the store documentation): setups live at
//! `.icstudio/experiments/<name>.json`; names are single safe components;
//! saving is create-only with a canonical (sorted-key, exact-number-text)
//! re-emission capped at 64 KiB, shallow-validated exactly as a CLI save;
//! corrupt stored files fail `list`/`show`/`run` wholesale with a named
//! `invalid experiment '<name>': ...` error. `run` executes through the
//! one-shot experiment handlers, whose annotations it mirrors: a spec
//! with `"persist":true` persists exactly as the direct call with
//! `persist:true` does, and every other run persists nothing.

use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    EXPERIMENT_SETUP_KINDS, ExperimentStore, ExperimentStoreError, StoredExperiment,
    experiment_array_value, experiment_canonical_json, experiment_integer_value,
    experiment_number_value, experiment_optional_bool, experiment_ordered_json,
    experiment_required, experiment_spec_array, experiment_spec_integer, experiment_spec_number,
    experiment_spec_string, experiment_string_value, experiment_validate_spec,
};

use crate::tools::{
    EXPERIMENT_AC_NOISE_MUTUAL_EXCLUSION, EXPERIMENT_DC_AC_MUTUAL_EXCLUSION,
    EXPERIMENT_DC_NOISE_MUTUAL_EXCLUSION, EXPERIMENT_DC_TRAN_MUTUAL_EXCLUSION,
    EXPERIMENT_HB_AC_MUTUAL_EXCLUSION, EXPERIMENT_HB_DC_MUTUAL_EXCLUSION,
    EXPERIMENT_HB_NOISE_MUTUAL_EXCLUSION, EXPERIMENT_HB_TRAN_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION, EXPERIMENT_PSS_AUTO_AC_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_AUTO_DC_MUTUAL_EXCLUSION, EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_AUTO_NOISE_MUTUAL_EXCLUSION, EXPERIMENT_PSS_AUTO_TRAN_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION, EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_MUTUAL_EXCLUSION, EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION,
    EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION, EXPERIMENT_TRAN_AC_MUTUAL_EXCLUSION,
    EXPERIMENT_TRAN_NOISE_MUTUAL_EXCLUSION, experiment_mutual_exclusion_refusal, json_string,
    optional_string, optional_usize, pac_keys_spelling, pnoise_keys_spelling, pxf_keys_spelling,
    reject_unknown_fields, required_string, tool_result,
};
use crate::{McpServer, error_response};

impl McpServer {
    /// `experiment.list`: every saved setup under the active project,
    /// sorted by name with its kind, in the CLI list shape
    /// `{"experiments":[{"name":...,"kind":...},...]}`.
    ///
    /// With no active project the tool reports `-32003`; a store failure
    /// (including a corrupt stored file, which fails the whole call) is an
    /// execution failure (`-32001`). Nothing is written.
    pub(crate) fn experiment_list_tool(&self, id: &str, _arguments: &JsonValue) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ExperimentStore::list(active) {
            Ok(experiments) => {
                let entries = experiments
                    .iter()
                    .map(|stored| {
                        format!(
                            "{{\"name\":{},\"kind\":{}}}",
                            json_string(&stored.name),
                            json_string(&stored.kind)
                        )
                    })
                    .collect::<Vec<_>>();
                tool_result(id, &format!("{{\"experiments\":[{}]}}", entries.join(",")))
            }
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `experiment.show`: the stored document `{"kind":..,"spec":..}` of
    /// the setup `name`, as its canonical JSON (sorted keys, exact number
    /// text), mirroring the CLI `experiment show`.
    ///
    /// A missing or wrong-typed `name` is an invalid parameter (`-32602`).
    /// With no active project the tool reports `-32003`. An unknown name
    /// is the store's named `unknown experiment '<name>'` execution
    /// failure (`-32001`), as are an invalid name and a corrupt or
    /// oversized stored file. Nothing is written.
    pub(crate) fn experiment_show_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ExperimentStore::open(active, &name) {
            Ok(stored) => tool_result(id, &experiment_canonical_json(&stored.document)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `experiment.save`: store a new setup `name` from the `spec`
    /// argument, which is the stored document object
    /// `{"kind":..,"spec":{...}}` using the per-kind argument names of the
    /// `experiment.*` tools, mirroring the CLI `experiment save`.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in the neighbouring experiment tools): `name` is a
    /// required string, `spec` is a required object holding a string
    /// `kind` (one of corners/montecarlo/optimize/sensitivity/yield) and
    /// an object `spec`, and that inner spec passes the store's shallow
    /// validation ([`experiment_validate_spec`]: required keys with the
    /// right JSON types, exactly one distribution per variation, an
    /// optional boolean `persist` on every kind — a wrong-typed `persist`
    /// is refused by name as `'persist' must be a boolean` — and the
    /// paired optional `supplySource`/`supplyVolts` on every kind,
    /// refused by name when unpaired or wrong-typed, and an optional
    /// non-empty `devicePackage` with a `pdkRegistry` requiring it on
    /// every kind, refused by name when unpaired or wrong-typed).
    /// With no
    /// active project the tool reports `-32003`. The store then saves
    /// create-only: a clobber (`experiment '<name>' already exists`), an
    /// invalid name, an oversized canonical document, and io failures are
    /// named `-32001` errors writing nothing. On success the structured
    /// result is the CLI save shape `{"name":...,"kind":...}`; the stored
    /// bytes are the canonical re-emission (extra spec keys preserved and
    /// ignored at run time, except a validated `persist` boolean on any
    /// kind, the validated supply pair, and the validated
    /// `devicePackage`/`pdkRegistry` selection, which `experiment.run`
    /// threads through).
    pub(crate) fn experiment_save_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let document = match arguments.get("spec") {
            Some(document @ JsonValue::Object(_)) => document.clone(),
            Some(_) => {
                return error_response(id, -32602, "'spec' must be a JSON object");
            }
            None => {
                return error_response(id, -32602, "missing JSON object field 'spec'");
            }
        };
        let kind = match required_string(&document, "kind") {
            Ok(kind) => kind,
            Err(message) => return error_response(id, -32602, &message),
        };
        let spec = match document.get("spec") {
            Some(spec @ JsonValue::Object(_)) => spec.clone(),
            Some(_) => {
                return error_response(id, -32602, "'spec.spec' must be a JSON object");
            }
            None => {
                return error_response(id, -32602, "missing JSON object field 'spec.spec'");
            }
        };
        if !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str()) {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown experiment kind '{kind}'; expected 'corners', 'montecarlo', \
                     'optimize', 'sensitivity', or 'yield'"
                ),
            );
        }
        if let Err(reason) = experiment_validate_spec(&kind, &spec) {
            return error_response(id, -32602, &reason);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ExperimentStore::save_new(active, &name, &kind, &spec) {
            Ok(stored) => tool_result(
                id,
                &format!(
                    "{{\"name\":{},\"kind\":{}}}",
                    json_string(&stored.name),
                    json_string(&stored.kind)
                ),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `experiment.delete`: remove the stored setup `name`, mirroring the
    /// CLI `experiment delete`.
    ///
    /// A missing or wrong-typed `name` is an invalid parameter (`-32602`).
    /// With no active project the tool reports `-32003`. An unknown name
    /// is the store's named `unknown experiment '<name>'` execution
    /// failure (`-32001`). The stored document is not validated before
    /// deletion. On success the structured result is
    /// `{"name":...,"deleted":true}`.
    pub(crate) fn experiment_delete_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ExperimentStore::delete(active, &name) {
            Ok(checked) => tool_result(
                id,
                &format!("{{\"name\":{},\"deleted\":true}}", json_string(&checked)),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `experiment.history`: the run-history records of the active
    /// project in log order, mirroring the CLI `experiment history`
    /// command and its output shape
    /// `{"entries":[...],"total":N,"shown":N}`.
    ///
    /// Argument discipline (all `-32602`, checked before the
    /// active-project check, as in the neighbouring experiment tools):
    /// `schematic` and `kind` are optional strings filtering by exact
    /// match on the record's fields (an unknown `kind` lists the kinds),
    /// and `limit` is an optional positive integer showing only the
    /// last N matching records. With no active project the tool reports
    /// `-32003`. A missing history file is an empty history
    /// (`{"entries":[],"total":0,"shown":0}`), not an error; a corrupt
    /// line fails the whole call with the store's named
    /// `invalid experiment history line <n> in '<path>': ...` execution
    /// failure (`-32001`). Entries are the stored records re-emitted in
    /// their log member order and number text, so a writer-produced log
    /// round-trips byte-for-byte. Nothing is written.
    pub(crate) fn experiment_history_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let schematic_filter = match optional_string(arguments, "schematic") {
            Ok(filter) => filter,
            Err(message) => return error_response(id, -32602, &message),
        };
        let kind_filter = match optional_string(arguments, "kind") {
            Ok(filter) => filter,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Some(kind) = &kind_filter
            && !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str())
        {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown experiment kind '{kind}'; expected 'corners', 'montecarlo', \
                     'optimize', 'sensitivity', or 'yield'"
                ),
            );
        }
        let limit_value = match optional_usize(arguments, "limit", 0) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let limit = if arguments.get("limit").is_some() {
            if limit_value == 0 {
                return error_response(
                    id,
                    -32602,
                    "experiment.history 'limit' must be a positive integer; got 0",
                );
            }
            Some(limit_value)
        } else {
            None
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let records = match ExperimentStore::read_history(active) {
            Ok(records) => records,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let mut matching: Vec<String> = Vec::new();
        for record in &records {
            if let Some(schematic) = &schematic_filter
                && record.get("schematic").and_then(JsonValue::as_str) != Some(schematic.as_str())
            {
                continue;
            }
            if let Some(kind) = &kind_filter
                && record.get("kind").and_then(JsonValue::as_str) != Some(kind.as_str())
            {
                continue;
            }
            matching.push(experiment_ordered_json(record));
        }
        let total = matching.len();
        let shown_entries: &[String] = match limit {
            Some(limit) if matching.len() > limit => &matching[matching.len() - limit..],
            _ => &matching,
        };
        tool_result(
            id,
            &format!(
                "{{\"entries\":[{}],\"total\":{total},\"shown\":{}}}",
                shown_entries.join(","),
                shown_entries.len()
            ),
        )
    }

    /// `experiment.check`: evaluate the recorded run history of the
    /// active project against caller-supplied spec bounds, mirroring
    /// the CLI `experiment check` command exactly (filters, per-kind
    /// evaluation, reason wordings, and the output shape
    /// `{"total":N,"evaluated":N,"passed":N,"failed":N,"skipped":N,"entries":[{"seq":..,"kind":..,"schematic":..,"status":"pass"|"fail"|"skipped","reason":...}]}`),
    /// except for the reason-wording mapping documented at
    /// [`experiment_check_entry`] and the result status: the CLI
    /// exits `1` when any evaluated entry fails, but that exit-code
    /// semantics is CLI-only — this tool's result always succeeds
    /// (when the history itself is readable) and reports `failed > 0`
    /// inside the JSON.
    ///
    /// Argument discipline (all `-32602`, checked before the
    /// active-project check, as in the neighbouring experiment tools
    /// and in `experiment.history`): `schematic` and `kind` are
    /// optional strings filtering by exact match on the record's
    /// fields (an unknown `kind` lists the kinds); at least one spec
    /// bound is required — none names `minYield`, `meanRange`, and
    /// `maxObjective`, mirroring the CLI's three options — and each
    /// bound must be finite: `minYield` and `maxObjective` are finite
    /// numbers and `meanRange` is a `{low, high}` object of finite
    /// numbers with `low <= high` (`low == high` is allowed). With no
    /// active project the tool reports `-32003`. A missing history
    /// file is an empty history (every count zero), not an error; a
    /// corrupt line fails the whole call with the store's named
    /// `invalid experiment history line <n> in '<path>': ...`
    /// execution failure (`-32001`), exactly as `experiment.history`.
    /// Entries are in `seq` order (the stored records are stably
    /// sorted by `seq`, as the CLI does, so a hand-edited out-of-order
    /// log still reports in `seq` order) and every matching entry is
    /// shown — there is deliberately no cap, so
    /// `entries.len() == total == evaluated + skipped`. Nothing is
    /// written.
    pub(crate) fn experiment_check_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let schematic_filter = match optional_string(arguments, "schematic") {
            Ok(filter) => filter,
            Err(message) => return error_response(id, -32602, &message),
        };
        let kind_filter = match optional_string(arguments, "kind") {
            Ok(filter) => filter,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Some(kind) = &kind_filter
            && !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str())
        {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown experiment kind '{kind}'; expected 'corners', 'montecarlo', \
                     'optimize', 'sensitivity', or 'yield'"
                ),
            );
        }
        if arguments.get("minYield").is_none()
            && arguments.get("meanRange").is_none()
            && arguments.get("maxObjective").is_none()
        {
            return error_response(
                id,
                -32602,
                "experiment.check requires at least one spec bound: minYield, \
                 meanRange, or maxObjective",
            );
        }
        let min_yield = match experiment_check_optional_bound(arguments, "minYield") {
            Ok(bound) => bound,
            Err(message) => return error_response(id, -32602, &message),
        };
        let mean_range = match experiment_check_mean_range(arguments) {
            Ok(range) => range,
            Err(message) => return error_response(id, -32602, &message),
        };
        let max_objective = match experiment_check_optional_bound(arguments, "maxObjective") {
            Ok(bound) => bound,
            Err(message) => return error_response(id, -32602, &message),
        };
        let bounds = ExperimentCheckBounds {
            min_yield,
            mean_range,
            max_objective,
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let mut records = match ExperimentStore::read_history(active) {
            Ok(records) => records,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        // Entries are reported in `seq` order. Writer-produced logs
        // are already in that order; the stable sort only matters for
        // a hand-edited log whose lines were renumbered out of order.
        // This mirrors the CLI `experiment check` sort exactly.
        records.sort_by_key(experiment_check_seq);
        let mut entries: Vec<String> = Vec::new();
        let mut passed = 0usize;
        let mut failed = 0usize;
        let mut skipped = 0usize;
        for record in &records {
            if let Some(schematic) = &schematic_filter
                && record.get("schematic").and_then(JsonValue::as_str) != Some(schematic.as_str())
            {
                continue;
            }
            if let Some(kind) = &kind_filter
                && record.get("kind").and_then(JsonValue::as_str) != Some(kind.as_str())
            {
                continue;
            }
            let kind = record
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            let schematic = record
                .get("schematic")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            let (status, reason) = experiment_check_entry(record, kind, &bounds);
            match status {
                "pass" => passed += 1,
                "fail" => failed += 1,
                _ => skipped += 1,
            }
            entries.push(format!(
                "{{\"seq\":{},\"kind\":{},\"schematic\":{},\"status\":{},\"reason\":{}}}",
                experiment_check_seq(record),
                json_string(kind),
                json_string(schematic),
                json_string(status),
                json_string(&reason)
            ));
        }
        let total = entries.len();
        // The tool result always succeeds here, even when `failed > 0`:
        // the CLI's exit-1-on-failure semantics are CLI-only (see the
        // method docs).
        tool_result(
            id,
            &format!(
                "{{\"total\":{total},\"evaluated\":{},\"passed\":{passed},\"failed\":{failed},\"skipped\":{skipped},\"entries\":[{}]}}",
                passed + failed,
                entries.join(",")
            ),
        )
    }

    /// `experiment.run`: load the stored setup `name` and execute it
    /// through the corresponding one-shot experiment tool
    /// (`experiment.corners`, `experiment.montecarlo`,
    /// `experiment.optimize`, `experiment.sensitivity`, or
    /// `experiment.yield`), returning that tool's structured result
    /// unchanged, mirroring the CLI `experiment run` (which synthesizes
    /// the one-shot argv instead). A corners spec's optional
    /// `temperatureCelsius` passes through when present (absent stays
    /// absent), so a saved hot run measures and records history exactly
    /// like the direct hot call; likewise every kind's optional
    /// `modelPackage` passes through in its stored source text when
    /// present (absent stays absent), so a saved BSIM4 run measures,
    /// persists, and records history exactly like the direct BSIM4
    /// call. A spec's paired `supplySource`/`supplyVolts` likewise
    /// passes through in its stored source text when present (absent
    /// stays absent) on every kind, so a saved supply-override run
    /// measures, persists, and records history exactly like the
    /// direct call. A spec's `devicePackage` (and its paired
    /// `pdkRegistry`) likewise passes through in its stored text when
    /// present (absent stays absent) on every kind, so a saved run
    /// validates exactly like the direct call at the same selection.
    /// A spec's paired `pssPeriod`/`pssTimeStep` likewise passes
    /// through in its stored source text when present (absent stays
    /// absent) on every kind, so a saved PSS run measures the endpoint
    /// voltage, persists, and records history exactly like the direct
    /// PSS call; likewise the mutually exclusive paired
    /// `pssAutoPeriod`/`pssAutoTimeStep` passes through in its exact
    /// stored source text after the driven pair when present (both
    /// pairs, or exactly one of a pair, is refused by name at store
    /// open or at synthesis), so a saved autonomous PSS run measures
    /// the endpoint voltage at the solved period, persists, and
    /// records history exactly like the direct autonomous call. A
    /// spec's paired `hbPeriod`/`hbHarmonics` likewise passes through
    /// in its exact stored source text after both PSS pairs when
    /// present (absent stays absent; mutually exclusive with either
    /// PSS pair, refused by name at store open or at synthesis), so a
    /// saved harmonic-balance run measures the endpoint voltage,
    /// persists, and records history exactly like the direct HB call.
    /// A spec's `dcSource`/`dcStart`/`dcStop`/`dcStep` quad likewise
    /// passes through in its exact stored source text after the HB
    /// pair when present (absent stays absent; mutually exclusive
    /// with either PSS pair and with the HB pair, refused by name at
    /// store open or at synthesis), so a saved DC-sweep run measures
    /// the endpoint (final sweep sample) voltage, persists, and
    /// records history exactly like the direct DC call. A spec's
    /// paired `tranStop`/`tranStep` likewise passes through in its
    /// exact stored source text after the DC quad when present
    /// (absent stays absent; mutually exclusive with either PSS
    /// pair, with the HB pair, and with the DC quad, refused by name
    /// at store open or at synthesis), so a saved transient run
    /// measures the endpoint (final time sample) voltage, persists,
    /// and records history exactly like the direct tran call. A
    /// spec's single `acFreq` likewise passes through in its exact
    /// stored source text after the Tran pair when present (absent
    /// stays absent; mutually exclusive with either PSS pair, with
    /// the HB pair, with the DC quad, and with the Tran pair,
    /// refused by name at store open or at synthesis), so a saved
    /// AC run measures the node voltage magnitude at `acFreq`,
    /// persists, and records history exactly like the direct AC
    /// call. A spec's single `noiseFreq` likewise passes through in
    /// its exact stored source text after `acFreq` when present
    /// (absent stays absent, before `persist`; mutually exclusive
    /// with either PSS pair, with the HB pair, with the DC quad,
    /// with the Tran pair, and with `acFreq`, refused by name at
    /// store open or at synthesis), so a saved noise run measures
    /// the output-referred noise density in V/sqrt(Hz) at
    /// `noiseFreq`, persists, and records history exactly like the
    /// direct noise call. A spec's PAC group
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// with the optional `pacInputSource`) likewise passes through in
    /// its exact stored source text after `noiseFreq` when present
    /// (absent stays absent, before `persist`; mutually exclusive with
    /// either PSS pair, with the HB pair, with the DC quad, with the
    /// Tran pair, with `acFreq`, and with `noiseFreq`, refused by name
    /// at store open or at synthesis), so a saved PAC run measures the
    /// `k = 0` sideband magnitude at `pacStartFrequency`, persists,
    /// and records history exactly like the direct PAC call. A spec's
    /// PXF group
    /// (`pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/`pxfStopFrequency`/`pxfPoints`)
    /// likewise passes through in its exact stored source text after
    /// the PAC group when present (absent stays absent, before
    /// `persist`; mutually exclusive with either PSS pair, with the
    /// HB pair, with the DC quad, with the Tran pair, with `acFreq`,
    /// with `noiseFreq`, and with the PAC group, refused by name at
    /// store open or at synthesis), so a saved PXF run measures the
    /// first probe's `k = 0` sideband magnitude at
    /// `pxfStartFrequency`, persists, and records history exactly
    /// like the direct PXF call. A spec's PNoise group
    /// (`pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq`) likewise
    /// passes through in its exact stored source text after the
    /// PXF group when present (absent stays absent, before
    /// `persist`; mutually exclusive with either PSS pair, with
    /// the HB pair, with the DC quad, with the Tran pair, with
    /// `acFreq`, with `noiseFreq`, with the PAC group, and with
    /// the PXF group, refused by name at store open or at
    /// synthesis), so a saved PNoise run measures the periodic
    /// noise density in V/sqrt(Hz) at `pnoiseFreq`, persists, and
    /// records history exactly like the direct PNoise call. A
    /// spec's optional `pacSteps`/`pxfSteps`/`pnoiseSteps`
    /// trajectory-steps key likewise passes through within its
    /// mode fragment in its exact stored source text when present
    /// (absent stays absent, explicit 0 included verbatim), so a
    /// saved PSS-trajectory run measures, persists, and records
    /// history exactly like the direct call.
    ///
    /// A missing or wrong-typed `name` is an invalid parameter (`-32602`).
    /// With no active project the tool reports `-32003`. An unknown name
    /// and a corrupt (unparseable, not UTF-8, missing/unknown `kind`,
    /// missing `spec`) or oversized stored file are named `-32001` errors
    /// from the store, while a stored spec failing the store's shallow
    /// validation at open -- and likewise a synthesis-detected invalid
    /// spec -- is an invalid user spec (`-32602`, classification parity
    /// with `experiment.save` and the direct `experiment.*` tools, which
    /// refuse the same spec as `-32602`). The stored spec is then cleaned
    /// into the target tool's arguments exactly as the CLI argv synthesis
    /// cleans it (known fields only, numbers in their stored source text,
    /// and every integer field canonicalized through `u64`/`i64` so
    /// spellings like `42.0` run as `42`: `seed`/`samples`/`maxIterations`
    /// as before, and now likewise every harmonics, points, trajectory
    /// steps, and conversion-sideband fragment -- a deliberate leniency
    /// for stored files, whose direct JSON-RPC spellings stay strict)
    /// and dispatched to that tool's handler, inheriting its semantic
    /// validation, error codes, and CLI-identical output JSON per kind.
    /// A spec's boolean `persist` is threaded through unchanged for every
    /// kind (absent stays absent, `false` stays `false`, so the
    /// dispatched result gains `persistedRun`/`persistedRuns` and stores
    /// runs exactly as a direct `persist:true` call); a wrong-typed
    /// `persist`
    /// is `-32602` naming `'persist'`, mirroring the direct handlers (in
    /// practice the store's open-time shallow validation reports a
    /// wrong-typed stored `persist` first, likewise as an invalid spec).
    /// The
    /// dispatched handler appends its one run-history line with
    /// `setup` set to this setup's name (a direct one-shot call records
    /// `setup: null`); it never modifies the stored setup or schematic
    /// (hence the mirrored read-only annotations).
    pub(crate) fn experiment_run_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let stored = match ExperimentStore::open(active, &name) {
            Ok(stored) => stored,
            Err(error) => {
                // An invalid stored spec (the store's shallow validation
                // refusing with its `invalid spec for kind '<kind>': ...`
                // reason -- the same validator `experiment.save` reports
                // as `-32602`) is an invalid user spec here too
                // (`-32602`); every other store-open failure (missing
                // file, unreadable/unparseable/non-UTF-8/oversized file,
                // missing or unknown `kind`, missing `spec`) stays the
                // corrupt-file `-32001`. This reaches the invalid specs
                // the open-time validation pre-empts synthesis for
                // (e.g. a `pacSteps` count below its floor).
                let code = match &error {
                    ExperimentStoreError::Invalid { reason, .. }
                        if reason.starts_with("invalid spec for kind '") =>
                    {
                        -32602
                    }
                    _ => -32001,
                };
                return error_response(id, code, &error.to_string());
            }
        };
        let run_arguments = match experiment_run_arguments(&stored) {
            Ok(arguments) => arguments,
            Err(ExperimentRunArgumentsError::InvalidPersist) => {
                return error_response(id, -32602, "'persist' must be a boolean");
            }
            Err(ExperimentRunArgumentsError::InvalidSpec(reason)) => {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "invalid experiment '{}': invalid spec for kind '{}': {reason}",
                        stored.name, stored.kind
                    ),
                );
            }
        };
        match stored.kind.as_str() {
            "corners" => {
                self.experiment_corners_tool_with_setup(id, &run_arguments, Some(&stored.name))
            }
            "montecarlo" => {
                self.experiment_montecarlo_tool_with_setup(id, &run_arguments, Some(&stored.name))
            }
            "optimize" => {
                self.experiment_optimize_tool_with_setup(id, &run_arguments, Some(&stored.name))
            }
            "sensitivity" => {
                self.experiment_sensitivity_tool_with_setup(id, &run_arguments, Some(&stored.name))
            }
            "yield" => {
                self.experiment_yield_tool_with_setup(id, &run_arguments, Some(&stored.name))
            }
            _ => error_response(
                id,
                -32001,
                &format!(
                    "invalid experiment '{}': unknown kind '{}'",
                    stored.name, stored.kind
                ),
            ),
        }
    }
}

/// One montecarlo/yield variation entry in cleaned tool-argument JSON:
/// `{parameter, uniform:{low,high}}` or `{parameter, normal:{mean,stddev}}`
/// with numbers in their exact stored source text, mirroring the CLI's
/// `--variation` argv synthesis. Unknown entry or distribution fields
/// are refused in the direct parser's contexts (`variation {index}`,
/// `variation {index}.uniform`/`.normal`: `unsupported field '<key>'`),
/// never silently dropped. Both distributions present is the latent
/// case the store's open-time validation pre-empts (`experiment.run`
/// never reaches synthesis with it); unknowns in either distribution
/// are still refused uniformly here, before the selection below.
fn experiment_variation_json(entry: &JsonValue, index: usize) -> Result<String, String> {
    let context = format!("variation {index}");
    reject_unknown_fields(entry, &["parameter", "normal", "uniform"], &context)?;
    let parameter = experiment_string_value(
        experiment_required(entry, "parameter", "variations[].parameter")?,
        "variations[].parameter",
    )?;
    if let Some(uniform) = entry.get("uniform") {
        reject_unknown_fields(uniform, &["low", "high"], &format!("{context}.uniform"))?;
    }
    if let Some(normal) = entry.get("normal") {
        reject_unknown_fields(normal, &["mean", "stddev"], &format!("{context}.normal"))?;
    }
    if let Some(uniform) = entry.get("uniform") {
        let low = experiment_number_value(
            experiment_required(uniform, "low", "uniform.low")?,
            "uniform.low",
        )?;
        let high = experiment_number_value(
            experiment_required(uniform, "high", "uniform.high")?,
            "uniform.high",
        )?;
        Ok(format!(
            "{{\"parameter\":{},\"uniform\":{{\"low\":{low},\"high\":{high}}}}}",
            json_string(parameter)
        ))
    } else if let Some(normal) = entry.get("normal") {
        let mean = experiment_number_value(
            experiment_required(normal, "mean", "normal.mean")?,
            "normal.mean",
        )?;
        let stddev = experiment_number_value(
            experiment_required(normal, "stddev", "normal.stddev")?,
            "normal.stddev",
        )?;
        Ok(format!(
            "{{\"parameter\":{},\"normal\":{{\"mean\":{mean},\"stddev\":{stddev}}}}}",
            json_string(parameter)
        ))
    } else {
        Err("'variations[]' must contain exactly one of 'uniform' or 'normal'".to_string())
    }
}

/// Why a stored spec could not be cleaned into tool arguments: either the
/// generic invalid-spec reason (reported `-32602`, classification parity
/// with the direct `experiment.*` tools), or a wrong-typed `persist`
/// (also reported `-32602` naming `'persist'`, mirroring the direct
/// handlers' boolean discipline; the variant is kept so that refusal
/// keeps its bare `'persist' must be a boolean` wording).
enum ExperimentRunArgumentsError {
    InvalidSpec(String),
    InvalidPersist,
}

impl From<String> for ExperimentRunArgumentsError {
    fn from(reason: String) -> Self {
        ExperimentRunArgumentsError::InvalidSpec(reason)
    }
}

/// The `,"temperatureCelsius":<exact stored source text>` fragment for
/// a stored spec, when present (absent stays absent); a
/// wrong-typed/non-finite stored value is an invalid-spec synthesis
/// failure naming `temperatureCelsius`.
fn experiment_optional_temperature(
    spec: &JsonValue,
) -> Result<Option<String>, ExperimentRunArgumentsError> {
    match spec.get("temperatureCelsius") {
        Some(temperature) => {
            let value = experiment_number_value(temperature, "temperatureCelsius")?;
            Ok(Some(format!(",\"temperatureCelsius\":{value}")))
        }
        None => Ok(None),
    }
}

/// The `,"modelPackage":"<name>"` fragment for a stored spec, when
/// present (absent stays absent); a wrong-typed or unknown stored
/// value is an invalid-spec synthesis failure naming `modelPackage`
/// (in integrated flows the store's open-time shallow validation
/// reports it first, as a corrupt file).
fn experiment_optional_model_package(
    spec: &JsonValue,
) -> Result<Option<String>, ExperimentRunArgumentsError> {
    match spec.get("modelPackage") {
        Some(value) => {
            let name = experiment_string_value(value, "modelPackage")?;
            if icstudio_spice::device_model_package(name).is_none() {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "invalid 'modelPackage': unknown model package '{name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                )));
            }
            Ok(Some(format!(",\"modelPackage\":{}", json_string(name))))
        }
        None => Ok(None),
    }
}

/// The `,"supplySource":"<name>","supplyVolts":<exact stored source
/// text>` fragment for a stored spec, when the pair is
/// present (absent stays absent); every kind's synthesis passes
/// them through. Exactly one present
/// (a present `null` counts as present) is an invalid-spec synthesis
/// failure naming the missing partner, checked before either value,
/// mirroring the validator; when both are present, a wrong-typed or
/// empty `supplySource` or a wrong-typed/non-finite `supplyVolts` is
/// likewise an invalid-spec synthesis failure naming the argument
/// (in integrated flows the store's open-time shallow validation
/// reports it first, as a corrupt file).
fn experiment_optional_supply(
    spec: &JsonValue,
) -> Result<Option<String>, ExperimentRunArgumentsError> {
    match (spec.get("supplySource"), spec.get("supplyVolts")) {
        (None, None) => Ok(None),
        (Some(_), None) => Err(ExperimentRunArgumentsError::InvalidSpec(
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        )),
        (None, Some(_)) => Err(ExperimentRunArgumentsError::InvalidSpec(
            "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        )),
        (Some(source), Some(volts)) => {
            let source = experiment_string_value(source, "supplySource")?;
            if source.is_empty() {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'supplySource' must be a non-empty string".to_string(),
                ));
            }
            let volts = experiment_number_value(volts, "supplyVolts")?;
            Ok(Some(format!(
                ",\"supplySource\":{},\"supplyVolts\":{volts}",
                json_string(source)
            )))
        }
    }
}

/// The `,"devicePackage":"<name>"` (and paired
/// `,"pdkRegistry":"<text>"`) fragment for a stored spec, when
/// `devicePackage` is present (absent stays absent); every kind's
/// synthesis passes them through in their exact stored texts.
/// `pdkRegistry` without `devicePackage` is an invalid-spec
/// synthesis failure naming the missing partner, checked before
/// either value, mirroring the validator; a wrong-typed or empty
/// value is likewise an invalid-spec synthesis failure naming the
/// argument (in integrated flows the store's open-time shallow
/// validation reports it first, as a corrupt file). Whether the
/// name is a known scaffold or a registered pack is left to the
/// dispatched handler, exactly as for a direct call.
fn experiment_optional_device_package(
    spec: &JsonValue,
) -> Result<Option<String>, ExperimentRunArgumentsError> {
    match (spec.get("devicePackage"), spec.get("pdkRegistry")) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(ExperimentRunArgumentsError::InvalidSpec(
            "'pdkRegistry' requires 'devicePackage'".to_string(),
        )),
        (Some(package), registry) => {
            let name = experiment_string_value(package, "devicePackage")?;
            if name.is_empty() {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'devicePackage' must be a non-empty string".to_string(),
                ));
            }
            let mut fragment = format!(",\"devicePackage\":{}", json_string(name));
            if let Some(registry) = registry {
                let registry = experiment_string_value(registry, "pdkRegistry")?;
                if registry.is_empty() {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(
                        "'pdkRegistry' must be a non-empty string".to_string(),
                    ));
                }
                fragment.push_str(&format!(",\"pdkRegistry\":{}", json_string(registry)));
            }
            Ok(Some(fragment))
        }
    }
}

/// The autonomous sub-stage fragment for a stored spec's optional
/// autonomous key (`pacAutonomous`/`pxfAutonomous`/
/// `pnoiseAutonomous`), validated after its mode's values (within
/// PNoise, after the referral values) and before its steps
/// fragment: absent and explicit `false` are valid legacy and
/// synthesize NOTHING (contrast `persist`, whose present `false`
/// passes through verbatim in the synthesized arguments -- the
/// autonomous member is emitted iff stored `true`, mirroring the
/// descriptor rule, so an explicit `false` synthesizes byte-
/// identically to absent); a present value must be a JSON boolean
/// through [`experiment_optional_bool`] (`'<key>' must be a
/// boolean`, the store validator's wording); `true` requires the
/// mode's steps key present and positive, read through
/// [`experiment_integer_value`] (a wrong-typed steps value names
/// the usual unsigned-integer refusal here, identical wording to
/// the steps stage), absent/`0` refused with the project
/// validator's steps-required wording. Returns the parsed flag
/// (for the steps fragment's floor deferral) and the
/// `,"<key>":true` fragment (empty when absent/`false`).
fn experiment_autonomous_fragment(
    spec: &JsonValue,
    autonomous_key: &str,
    steps_key: &str,
) -> Result<(bool, String), ExperimentRunArgumentsError> {
    let autonomous = experiment_optional_bool(spec, autonomous_key)?.unwrap_or(false);
    if !autonomous {
        return Ok((false, String::new()));
    }
    let required = || {
        ExperimentRunArgumentsError::InvalidSpec(format!(
            "'{autonomous_key}' requires '{steps_key}'; \
             {autonomous_key} is true while {steps_key} is absent or 0, \
             {steps_key} must be present and positive when {autonomous_key} is true"
        ))
    };
    match spec.get(steps_key) {
        None => Err(required()),
        Some(steps) => {
            if experiment_integer_value(steps, steps_key)? == 0 {
                return Err(required());
            }
            Ok((true, format!(",\"{autonomous_key}\":true")))
        }
    }
}

/// The `,"pacSteps":<canonical integer>` (or `pxfSteps` /
/// `pnoiseSteps`) fragment for a stored spec's optional
/// trajectory-steps key, when present (absent stays absent; an
/// explicit 0 passes through): an unsigned integer in
/// `0..=20000` through [`experiment_integer_value`] (`'<key>' must
/// be an unsigned 64-bit integer`), with an integral out-of-range
/// value refused as `'<key>' must be between 0 and 20000, found
/// '<text>'` and a positive count below `4*<harmonics label> + 1`
/// for the same spec's mode harmonics refused as `'<key>' must be
/// 0 or at least <minimum> (4*<harmonics label> + 1), found
/// '<text>'` — the project validator's trajectory-steps check
/// (`experiment_validate_trajectory_steps` in `icstudio-project`),
/// in its wordings with the exact stored texts. When
/// `autonomous` is true the floor is deferred to the core at the
/// solved period (the landed validator's split: integer/range
/// still checked here). Callers invoke this last within their
/// mode stage, after the mode grouping and existing values
/// (including its harmonics, already proved in `1..=10`) and the
/// autonomous sub-stage have passed.
fn experiment_optional_trajectory_steps_fragment(
    spec: &JsonValue,
    key: &str,
    harmonics_label: &str,
    harmonics: u64,
    autonomous: bool,
) -> Result<String, ExperimentRunArgumentsError> {
    match spec.get(key) {
        Some(steps) => {
            let steps_value = experiment_integer_value(steps, key)?;
            let steps_text = match steps {
                JsonValue::Number(raw) => raw.as_str(),
                _ => {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                        "'{key}' must be an unsigned 64-bit integer"
                    )));
                }
            };
            if steps_value > 20_000 {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'{key}' must be between 0 and 20000, found '{steps_text}'"
                )));
            }
            if !autonomous && steps_value > 0 {
                let minimum = 4 * harmonics + 1;
                if steps_value < minimum {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                        "'{key}' must be 0 or at least {minimum} \
                         (4*{harmonics_label} + 1), found '{steps_text}'"
                    )));
                }
            }
            Ok(format!(",\"{key}\":{steps_value}"))
        }
        None => Ok(String::new()),
    }
}

/// Signed-integer JSON number (the PNoise `pnoiseConversionSideband`
/// of a stored spec), mirroring the project validator's
/// `experiment_signed_integer_value` exactly -- an integer-valued
/// number canonicalized to its `i64` value (spellings like `-2.0`
/// parse as `-2`), otherwise
/// `'pnoiseConversionSideband' must be a signed 64-bit integer`
/// (a present string, `null`, boolean, non-finite number text such
/// as `1e999`, or non-integer number). Local because the validator
/// helper is not re-exported from `icstudio-project` at this
/// writing; the wording and parse mirror it verbatim.
fn experiment_signed_integer_value_local(
    value: &JsonValue,
) -> Result<i64, ExperimentRunArgumentsError> {
    let invalid = || {
        ExperimentRunArgumentsError::InvalidSpec(
            "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
        )
    };
    let JsonValue::Number(raw) = value else {
        return Err(invalid());
    };
    if let Ok(integer) = raw.parse::<i64>() {
        return Ok(integer);
    }
    match raw.parse::<f64>() {
        Ok(number)
            if number.is_finite()
                && number.fract() == 0.0
                && (i64::MIN as f64..=i64::MAX as f64).contains(&number) =>
        {
            Ok(number as i64)
        }
        _ => Err(invalid()),
    }
}

/// The PSS/HB/DC/Tran/AC/Noise/PAC/PXF/PNoise fragment for a stored spec: when the driven pair is
/// present, `,"pssPeriod":<exact stored source text>,"pssTimeStep":<exact
/// stored source text>`; when the mutually exclusive autonomous pair
/// is present, `,"pssAutoPeriod":<exact stored source text>,"pssAutoTimeStep":<exact
/// stored source text>` after the driven pair's position; when the
/// mutually exclusive HB pair is present,
/// `,"hbPeriod":<exact stored source text>,"hbHarmonics":<exact stored
/// source text>` after the autonomous pair's position; when the
/// mutually exclusive DC quad is present, its fragment lands after
/// the HB pair's position (no two modes can ever be present
/// together -- see below). Absent modes stay
/// absent; every kind's synthesis passes the fragment through.
/// The ordering mirrors the validator exactly: the driven pair's
/// presence pairing (exactly one present in a pair -- a present
/// `null` counts as present -- is an invalid-spec synthesis failure
/// naming the missing partner, checked before either value) and
/// values first; then any driven key with any autonomous key is the
/// shared mutual-exclusion failure naming both pairs
/// ([`EXPERIMENT_PSS_MUTUAL_EXCLUSION`], the validator's wording),
/// before the autonomous pair's own pairing or values; then the
/// autonomous pairing and values; then any PSS key with any HB key
/// is the PSS/HB mutual-exclusion failure naming the PSS and HB
/// pairs ([`EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION`] for a driven key,
/// [`EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION`] for an autonomous-only
/// spec), before the HB pair's own pairing or values; then the HB
/// pairing and values (`hbPeriod` finite and positive, `hbHarmonics`
/// an integer in 1..=10 through the store's integer mechanism). A
/// wrong-typed/non-finite value or a non-positive value is likewise
/// an invalid-spec synthesis failure naming the argument (in
/// integrated flows the store's open-time shallow validation reports
/// it first, as a corrupt file). The autonomous pair's derived step
/// count is not re-derived here: the synthesized arguments flow
/// through the dispatched handler, which owns that validation
/// exactly like a direct call. Finally the DC quad: any DC key with
/// any driven key (driven wording first), autonomous key, or HB key
/// is the DC mutual-exclusion failure naming both pairs
/// ([`EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION`] and analogs), before the
/// DC quad's own pairing; the quad is all-or-none (the first present
/// key requires the first missing key); then `dcSource` as a
/// non-empty string, `dcStart`/`dcStop` finite signed numbers,
/// `dcStep` finite and positive with `dcStop >= dcStart` and at most
/// the core's 10000 sweep points (the validator's wordings and
/// accumulation-and-clamp count), synthesizing
/// `,"dcSource":"<name>","dcStart":<exact text>,"dcStop":<exact
/// text>,"dcStep":<exact text>` after the HB pair's position. Finally
/// the Tran pair: any Tran key with any driven key (driven wording
/// first), autonomous key, HB key, or DC key is the Tran
/// mutual-exclusion failure naming both modes
/// ([`EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION`] and analogs), before the
/// Tran pair's own pairing; the pair is all-or-none (exactly one
/// present refused naming the missing partner); then `tranStop` then
/// `tranStep`, each finite and positive (finite-number wording from
/// `experiment_number_value`, then `'tranStop' must be positive,
/// found '<text>'` and its mirror), with the step count
/// `(tranStop / tranStep).round()` at least 1 and at most 10000000
/// (the validator's `'tranStop'/'tranStep' transient step count is
/// out of range, found tranStop '<text>', tranStep '<text>'`
/// wording; no `tranStep <= tranStop` rule beyond that core count),
/// synthesizing `,"tranStop":<exact text>,"tranStep":<exact text>`
/// after the DC quad's position. Finally the single AC argument:
/// `acFreq` with any driven key (driven wording first), autonomous
/// key, HB key, DC key, or Tran key is the AC mutual-exclusion
/// failure naming both modes ([`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`]
/// and analogs), before the `acFreq` value; then `acFreq` finite
/// (the store's number mechanism) and positive (`'acFreq' must be
/// positive, found '<text>'`, the validator's wording; no frequency
/// cap beyond the core's finite-positive bound), synthesizing
/// `,"acFreq":<exact text>` after the Tran pair's position. Finally
/// the single Noise argument: `noiseFreq` with any driven key
/// (driven wording first), autonomous key, HB key, DC key, Tran key,
/// or AC key is the Noise mutual-exclusion failure naming both
/// modes ([`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`] and analogs),
/// before the `noiseFreq` value; then `noiseFreq` finite (the
/// store's number mechanism) and positive (`'noiseFreq' must be
/// positive, found '<text>'`, the validator's wording; no frequency
/// cap beyond the core's finite-positive bound), synthesizing
/// `,"noiseFreq":<exact text>` after the AC argument's position.
/// Finally the PAC group: any PAC key -- the five required keys or
/// `pacInputSource` alone -- with any driven key (driven wording
/// first), autonomous key, HB key, DC key, Tran key, AC key, or
/// `noiseFreq` is the PAC mutual-exclusion failure naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs), before the
/// PAC grouping or any PAC value; the five required keys are
/// all-or-none (the first present key, `pacInputSource` alone naming
/// itself, requires the first missing required key); then in the
/// validator's value order `pacPeriod` finite and positive,
/// `pacHarmonics` an integer in 1..=10, `pacStartFrequency` and
/// `pacStopFrequency` finite and positive, `pacPoints` an integer in
/// 1..=64 (the validator's range wordings), the optional
/// `pacInputSource` a string in its exact stored text when present,
/// and `pacStopFrequency >= pacStartFrequency` (the validator's
/// progression wording), then the optional `pacSteps` trajectory
/// steps last (validator wordings, exact stored texts; the key
/// alone counts as PAC presence), synthesizing
/// `,"pacPeriod":<exact text>,"pacHarmonics":<exact text>[,"pacInputSource":"<text>"],"pacStartFrequency":<exact text>,"pacStopFrequency":<exact text>,"pacPoints":<exact text>[,"pacAutonomous":true][,"pacSteps":<exact text>]` (the autonomous member iff stored `true`, after the PAC values and before the steps, flooring deferred when autonomous)
/// after the Noise argument's position. Finally the PXF group: any
/// PXF key with any driven key (driven wording first), autonomous
/// key, HB key, DC key, Tran key, AC key, `noiseFreq`, or any PAC
/// key is the PXF mutual-exclusion failure naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs), before the
/// PXF grouping or any PXF value; the six required keys are
/// all-or-none (the first present key requires the first missing
/// key); then in the validator's value order `pxfPeriod` finite and
/// positive, `pxfHarmonics` an integer in 1..=10, `pxfInputSources`
/// an array of 1 to 8 distinct non-blank strings (the array, blank,
/// count, and duplicate wordings of the validator, in its check
/// order: element type and blank per entry, then count, then
/// duplicates by verbatim equality), `pxfStartFrequency` and
/// `pxfStopFrequency` finite and positive, `pxfPoints` an integer
/// in 1..=64, `pxfStopFrequency >= pxfStartFrequency` (the
/// validator's progression wording), and the mirrored DC-crossing
/// rejection (the swept log-spaced frequencies reconstructed
/// exactly as the core builds them, refused when any lands on
/// `f_in + k*f0 = 0` within relative tolerance 1e-9, in the
/// validator's wording with the exact stored texts), then the
/// optional `pxfSteps` trajectory steps last (validator wordings,
/// exact stored texts; the key alone counts as PXF presence),
/// synthesizing
/// `,"pxfPeriod":<exact text>,"pxfHarmonics":<exact text>,"pxfInputSources":[<text>,...],"pxfStartFrequency":<exact text>,"pxfStopFrequency":<exact text>,"pxfPoints":<exact text>[,"pxfAutonomous":true][,"pxfSteps":<exact text>]` (autonomous iff stored `true`; the DC mirror is skipped when true)
/// after the PAC group's position (the probe names in their exact
/// stored strings, spelled through [`json_string`]; the graded
/// work cap and probe existence are core-at-run, not mirrored
/// here). Finally the PNoise group: any PNoise key with any
/// driven key (driven wording first), autonomous key, HB key, DC
/// key, Tran key, AC key, `noiseFreq`, any PAC key, or any PXF
/// key is the PNoise mutual-exclusion failure naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs),
/// before the PNoise grouping or any PNoise value; the three
/// required keys are all-or-none (the first present key requires
/// the first missing key); then in the validator's value order
/// `pnoisePeriod` finite and positive, `pnoiseHarmonics` an
/// integer in 1..=10, `pnoiseFreq` finite and positive, and the
/// mirrored DC-crossing rejection (the single output frequency
/// refused when it lands on `f + k*f0 = 0` within relative
/// tolerance 1e-9, in the validator's wording with the exact
/// stored texts), then the referral sub-stage (`pnoiseInputSource`
/// a non-blank string, `pnoiseConversionSideband` a signed integer
/// in -10..=10 with `|κ| <= pnoiseHarmonics`, a nonzero sideband
/// without a source refused -- explicit `0` without a source stays
/// valid -- then the derived-axis positivity and DC-crossing
/// mirrors, all in the validator's wordings with the exact stored
/// texts), then the optional `pnoiseSteps` trajectory steps last
/// (validator wordings, exact stored texts; the referral and steps
/// keys alone each count as PNoise presence), synthesizing
/// `,"pnoisePeriod":<exact text>,"pnoiseHarmonics":<exact text>,"pnoiseFreq":<exact text>[,"pnoiseInputSource":<exact text>][,"pnoiseConversionSideband":<exact text>][,"pnoiseAutonomous":true][,"pnoiseSteps":<exact text>]` (autonomous iff stored `true`, after the referral values; the output/derived DC mirrors are skipped when true, derived positivity kept)
/// after the PXF group's position (the graded work/block caps,
/// probe existence, and zero gain are core-at-run, not mirrored
/// here).
fn experiment_optional_pss(
    spec: &JsonValue,
) -> Result<Option<String>, ExperimentRunArgumentsError> {
    // The validator's ordering, mirrored: driven pairing (a present
    // `null` counts as present) and driven values first, then the
    // mutual exclusion on any driven key with any autonomous key,
    // then the autonomous pairing below.
    let driven = match (spec.get("pssPeriod"), spec.get("pssTimeStep")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together"
                    .to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
                 given together"
                    .to_string(),
            ));
        }
        (Some(period), Some(time_step)) => Some((period, time_step)),
    };
    let mut fragment = String::new();
    if let Some((period, time_step)) = driven {
        let period_text = experiment_number_value(period, "pssPeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pssPeriod' must be positive, found '{period_text}'"
            )));
        }
        let time_step_text = experiment_number_value(time_step, "pssTimeStep")?;
        let time_step_value: f64 = time_step_text.parse().unwrap_or(f64::NAN);
        if !time_step_value.is_finite() || time_step_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pssTimeStep' must be positive, found '{time_step_text}'"
            )));
        }
        fragment.push_str(&format!(
            ",\"pssPeriod\":{period_text},\"pssTimeStep\":{time_step_text}"
        ));
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_MUTUAL_EXCLUSION.to_string(),
            ));
        }
    }
    let autonomous = match (spec.get("pssAutoPeriod"), spec.get("pssAutoTimeStep")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                 pssAutoTimeStep must be given together"
                    .to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'pssAutoTimeStep' requires 'pssAutoPeriod'; pssAutoPeriod and \
                 pssAutoTimeStep must be given together"
                    .to_string(),
            ));
        }
        (Some(period), Some(time_step)) => Some((period, time_step)),
    };
    if let Some((period, time_step)) = autonomous {
        let period_text = experiment_number_value(period, "pssAutoPeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pssAutoPeriod' must be positive, found '{period_text}'"
            )));
        }
        let time_step_text = experiment_number_value(time_step, "pssAutoTimeStep")?;
        let time_step_value: f64 = time_step_text.parse().unwrap_or(f64::NAN);
        if !time_step_value.is_finite() || time_step_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pssAutoTimeStep' must be positive, found '{time_step_text}'"
            )));
        }
        fragment.push_str(&format!(
            ",\"pssAutoPeriod\":{period_text},\"pssAutoTimeStep\":{time_step_text}"
        ));
    }
    // The PSS/HB mutual exclusions, mirroring the validator (which
    // checks the HB pair immediately after the autonomous pair): any
    // PSS key validated above together with any HB key is refused
    // naming the PSS and HB pairs, before the HB pair's own pairing
    // or values. A driven key names the driven/HB wording; an
    // autonomous-only spec names the autonomous analog.
    let hb_period = spec.get("hbPeriod");
    let hb_harmonics = spec.get("hbHarmonics");
    if hb_period.is_some() || hb_harmonics.is_some() {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION.to_string(),
            ));
        }
    }
    let hb_pair = match (hb_period, hb_harmonics) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                 given together"
                    .to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
                 given together"
                    .to_string(),
            ));
        }
        (Some(period), Some(harmonics)) => Some((period, harmonics)),
    };
    if let Some((period, harmonics)) = hb_pair {
        let period_text = experiment_number_value(period, "hbPeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'hbPeriod' must be positive, found '{period_text}'"
            )));
        }
        // `experiment_integer_value` proves the stored value is an
        // integral number; its exact source text is kept for the
        // range refusal, while the synthesized fragment carries the
        // canonical value (`3.0` synthesizes as `3`).
        let harmonics_value = experiment_integer_value(harmonics, "hbHarmonics")?;
        let harmonics_text = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'hbHarmonics' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=10).contains(&harmonics_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'hbHarmonics' must be between 1 and 10, found '{harmonics_text}'"
            )));
        }
        fragment.push_str(&format!(
            ",\"hbPeriod\":{period_text},\"hbHarmonics\":{harmonics_value}"
        ));
    }
    // The DC-quad mutual exclusions, mirroring the validator (which
    // checks the DC quad immediately after the HB pair): any DC key
    // together with any driven key (driven wording first), then any
    // autonomous key, then any HB key is refused naming both pairs,
    // before the DC quad's own pairing or values.
    let dc_keys = [
        ("dcSource", spec.get("dcSource")),
        ("dcStart", spec.get("dcStart")),
        ("dcStop", spec.get("dcStop")),
        ("dcStep", spec.get("dcStep")),
    ];
    let dc_present = dc_keys.iter().any(|(_, value)| value.is_some());
    if dc_present {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AUTO_DC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_HB_DC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
    }
    if dc_present {
        // The all-or-none grouping: the first present key requires
        // the first missing key, before any DC value.
        if dc_keys.iter().any(|(_, value)| value.is_none()) {
            let present = dc_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a DC key is present");
            let missing = dc_keys
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a DC key is missing");
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'{present}' requires '{missing}'; dcSource, dcStart, dcStop and dcStep \
                 must be given together"
            )));
        }
        let (source, start, stop, step) = (
            spec.get("dcSource").expect("all DC keys present"),
            spec.get("dcStart").expect("all DC keys present"),
            spec.get("dcStop").expect("all DC keys present"),
            spec.get("dcStep").expect("all DC keys present"),
        );
        let name = experiment_string_value(source, "dcSource")?;
        if name.is_empty() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'dcSource' must be a non-empty string".to_string(),
            ));
        }
        let start_text = experiment_number_value(start, "dcStart")?;
        let stop_text = experiment_number_value(stop, "dcStop")?;
        let step_text = experiment_number_value(step, "dcStep")?;
        let parsed = |text: &str| text.parse::<f64>().unwrap_or(f64::NAN);
        let (start_value, stop_value, step_value) =
            (parsed(start_text), parsed(stop_text), parsed(step_text));
        if !step_value.is_finite() || step_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'dcStep' must be positive, found '{step_text}'"
            )));
        }
        if !start_value.is_finite() || !stop_value.is_finite() || stop_value < start_value {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'dcStop' must be greater than or equal to 'dcStart' for a positive \
                 'dcStep', found dcStart '{start_text}' and dcStop '{stop_text}'"
            )));
        }
        // The core sweep's accumulation-and-clamp count, stopping at
        // the core's 10000-point safety limit.
        let mut points = 0usize;
        let mut value = start_value;
        loop {
            points += 1;
            if points > 10_000 {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000 points, \
                     found dcStart '{start_text}', dcStop '{stop_text}', dcStep '{step_text}'"
                )));
            }
            if value >= stop_value {
                break;
            }
            value += step_value;
            if value > stop_value {
                value = stop_value;
            }
        }
        fragment.push_str(&format!(
            ",\"dcSource\":{},\"dcStart\":{start_text},\"dcStop\":{stop_text},\"dcStep\":{step_text}",
            json_string(name)
        ));
    }
    // The Tran-pair mutual exclusions, mirroring the validator (which
    // checks the Tran pair immediately after the DC quad): any Tran
    // key together with any driven key (driven wording first), then
    // any autonomous key, then any HB key, then any DC key is refused
    // naming both modes, before the Tran pair's own pairing or values.
    let tran_stop = spec.get("tranStop");
    let tran_step = spec.get("tranStep");
    if tran_stop.is_some() || tran_step.is_some() {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AUTO_TRAN_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_HB_TRAN_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_DC_TRAN_MUTUAL_EXCLUSION.to_string(),
            ));
        }
    }
    let tran_pair = match (tran_stop, tran_step) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'tranStop' requires 'tranStep'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                "'tranStep' requires 'tranStop'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            ));
        }
        (Some(stop), Some(step)) => Some((stop, step)),
    };
    if let Some((stop, step)) = tran_pair {
        // The validator's value order: `tranStop` finite (the store's
        // number mechanism) and positive, then `tranStep` likewise,
        // then the core step-count bound.
        let stop_text = experiment_number_value(stop, "tranStop")?;
        let stop_value: f64 = stop_text.parse().unwrap_or(f64::NAN);
        if !stop_value.is_finite() || stop_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'tranStop' must be positive, found '{stop_text}'"
            )));
        }
        let step_text = experiment_number_value(step, "tranStep")?;
        let step_value: f64 = step_text.parse().unwrap_or(f64::NAN);
        if !step_value.is_finite() || step_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'tranStep' must be positive, found '{step_text}'"
            )));
        }
        // The core fixed-step transient's step count and bound, as
        // the validator mirrors it: `(stop / step).round()` must be
        // at least 1 and at most 10000000 (no step-vs-stop rule
        // beyond that count).
        let steps = (stop_value / step_value).round() as usize;
        if steps == 0 || steps > 10_000_000 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'tranStop'/'tranStep' transient step count is out of range, \
                 found tranStop '{stop_text}', tranStep '{step_text}'"
            )));
        }
        fragment.push_str(&format!(
            ",\"tranStop\":{stop_text},\"tranStep\":{step_text}"
        ));
    }
    // The AC mutual exclusions, mirroring the validator (which
    // checks `acFreq` immediately after the Tran pair): `acFreq`
    // together with any driven key (driven wording first), then any
    // autonomous key, then any HB key, then any DC key, then any
    // Tran key is refused naming both modes, before the `acFreq`
    // value.
    if let Some(freq) = spec.get("acFreq") {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AUTO_AC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_HB_AC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_DC_AC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_TRAN_AC_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        // The validator's value order: `acFreq` finite (the store's
        // number mechanism) and positive.
        let freq_text = experiment_number_value(freq, "acFreq")?;
        let freq_value: f64 = freq_text.parse().unwrap_or(f64::NAN);
        if !freq_value.is_finite() || freq_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'acFreq' must be positive, found '{freq_text}'"
            )));
        }
        fragment.push_str(&format!(",\"acFreq\":{freq_text}"));
    }
    // The Noise mutual exclusions, mirroring the validator (which
    // checks `noiseFreq` immediately after `acFreq`): `noiseFreq`
    // together with any driven key (driven wording first), then any
    // autonomous key, then any HB key, then any DC key, then any
    // Tran key, then `acFreq` is refused naming both modes, before
    // the `noiseFreq` value.
    if let Some(freq) = spec.get("noiseFreq") {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_PSS_AUTO_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_HB_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_DC_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_TRAN_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        if spec.get("acFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                EXPERIMENT_AC_NOISE_MUTUAL_EXCLUSION.to_string(),
            ));
        }
        // The validator's value order: `noiseFreq` finite (the store's
        // number mechanism) and positive.
        let freq_text = experiment_number_value(freq, "noiseFreq")?;
        let freq_value: f64 = freq_text.parse().unwrap_or(f64::NAN);
        if !freq_value.is_finite() || freq_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'noiseFreq' must be positive, found '{freq_text}'"
            )));
        }
        fragment.push_str(&format!(",\"noiseFreq\":{freq_text}"));
    }
    // The PAC mutual exclusions, mirroring the validator (which
    // checks the PAC keys immediately after `noiseFreq`): any PAC key
    // -- the five required keys, `pacInputSource`, or `pacSteps`
    // alone -- together
    // with any driven key (driven wording first), then any autonomous
    // key, then any HB key, then any DC key, then any Tran key, then
    // `acFreq`, then `noiseFreq` is refused naming both modes, before
    // the PAC grouping or any PAC value.
    let pac_keys = [
        ("pacPeriod", spec.get("pacPeriod")),
        ("pacHarmonics", spec.get("pacHarmonics")),
        ("pacStartFrequency", spec.get("pacStartFrequency")),
        ("pacStopFrequency", spec.get("pacStopFrequency")),
        ("pacPoints", spec.get("pacPoints")),
        ("pacInputSource", spec.get("pacInputSource")),
        ("pacAutonomous", spec.get("pacAutonomous")),
        ("pacSteps", spec.get("pacSteps")),
    ];
    if pac_keys.iter().any(|(_, value)| value.is_some()) {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssPeriod",
                    "pssPeriod/pssTimeStep",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssAutoPeriod",
                    "pssAutoPeriod/pssAutoTimeStep",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "hbPeriod",
                    "hbPeriod/hbHarmonics",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "dcSource",
                    "dcSource/dcStart/dcStop/dcStep",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "tranStop",
                    "tranStop/tranStep",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("acFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "acFreq",
                    "acFreq",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("noiseFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "noiseFreq",
                    "noiseFreq",
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                ),
            ));
        }
        // The five required keys are all-or-none; `pacInputSource`
        // or `pacSteps` alone still counts as present, so it names
        // itself against the first missing required key.
        let pac_required = &pac_keys[..5];
        if pac_required.iter().any(|(_, value)| value.is_none()) {
            let present = pac_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PAC key is present");
            let missing = pac_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PAC key is missing");
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'{present}' requires '{missing}'; pacPeriod, pacHarmonics, \
                 pacStartFrequency, pacStopFrequency and pacPoints must be given together"
            )));
        }
        // The validator's value order: `pacPeriod` finite and
        // positive, `pacHarmonics` an integer in 1..=10,
        // `pacStartFrequency`/`pacStopFrequency` finite and positive,
        // `pacPoints` an integer in 1..=64, the optional
        // `pacInputSource` a string, then the progression bound,
        // then the optional `pacSteps` trajectory steps last.
        let (period, harmonics, start, stop, points) = (
            pac_keys[0].1.expect("all required PAC keys present"),
            pac_keys[1].1.expect("all required PAC keys present"),
            pac_keys[2].1.expect("all required PAC keys present"),
            pac_keys[3].1.expect("all required PAC keys present"),
            pac_keys[4].1.expect("all required PAC keys present"),
        );
        let period_text = experiment_number_value(period, "pacPeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacPeriod' must be positive, found '{period_text}'"
            )));
        }
        let harmonics_value = experiment_integer_value(harmonics, "pacHarmonics")?;
        let harmonics_text = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pacHarmonics' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=10).contains(&harmonics_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacHarmonics' must be between 1 and 10, found '{harmonics_text}'"
            )));
        }
        let start_text = experiment_number_value(start, "pacStartFrequency")?;
        let start_value: f64 = start_text.parse().unwrap_or(f64::NAN);
        if !start_value.is_finite() || start_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacStartFrequency' must be positive, found '{start_text}'"
            )));
        }
        let stop_text = experiment_number_value(stop, "pacStopFrequency")?;
        let stop_value: f64 = stop_text.parse().unwrap_or(f64::NAN);
        if !stop_value.is_finite() || stop_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacStopFrequency' must be positive, found '{stop_text}'"
            )));
        }
        let points_value = experiment_integer_value(points, "pacPoints")?;
        let points_text = match points {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pacPoints' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=64).contains(&points_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacPoints' must be between 1 and 64, found '{points_text}'"
            )));
        }
        // The optional sixth key: a string when present, passed
        // through in its exact stored text (any string, including
        // empty or whitespace-only, kept verbatim -- the dispatched
        // handler and the core resolve select the default for those).
        let source_fragment = match pac_keys[5].1 {
            Some(source) => {
                let name = experiment_string_value(source, "pacInputSource")?;
                format!(",\"pacInputSource\":{}", json_string(name))
            }
            None => String::new(),
        };
        if stop_value < start_value {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency', found pacStartFrequency '{start_text}' \
                 and pacStopFrequency '{stop_text}'"
            )));
        }
        // The autonomous sub-stage (after the PAC values
        // including the progression bound, before the steps):
        // the fragment is present iff stored `true` (explicit
        // `false` synthesizes nothing, byte-identical to absent)
        // and lands after `pacPoints`, before the steps fragment
        // (the validator's key order). This synthesis path
        // carries no PAC DC-crossing mirror (as on the direct
        // path, the core owns that bound; the store validator's
        // saved-spec mirror is skipped when autonomous).
        let (autonomous, autonomous_fragment) =
            experiment_autonomous_fragment(spec, "pacAutonomous", "pacSteps")?;
        // The optional trajectory-steps key, last within the PAC
        // group: its fragment lands after `pacPoints` (and any
        // autonomous fragment) in the synthesized arguments
        // (present only when stored, explicit 0 included
        // verbatim); the floor is deferred when autonomous.
        let steps_fragment = experiment_optional_trajectory_steps_fragment(
            spec,
            "pacSteps",
            "pacHarmonics",
            harmonics_value,
            autonomous,
        )?;
        fragment.push_str(&format!(
            ",\"pacPeriod\":{period_text},\"pacHarmonics\":{harmonics_value}{source_fragment},\
             \"pacStartFrequency\":{start_text},\"pacStopFrequency\":{stop_text},\
             \"pacPoints\":{points_value}{autonomous_fragment}{steps_fragment}"
        ));
    }
    // The PXF mutual exclusions, mirroring the validator (which
    // checks the PXF keys immediately after the PAC keys): any PXF
    // key together with any driven key (driven wording first), then
    // any autonomous key, then any HB key, then any DC key, then
    // any Tran key, then `acFreq`, then `noiseFreq`, then any PAC
    // key is refused naming both modes, before the PXF grouping or
    // any PXF value.
    let pxf_keys = [
        ("pxfPeriod", spec.get("pxfPeriod")),
        ("pxfHarmonics", spec.get("pxfHarmonics")),
        ("pxfInputSources", spec.get("pxfInputSources")),
        ("pxfStartFrequency", spec.get("pxfStartFrequency")),
        ("pxfStopFrequency", spec.get("pxfStopFrequency")),
        ("pxfPoints", spec.get("pxfPoints")),
        ("pxfAutonomous", spec.get("pxfAutonomous")),
        ("pxfSteps", spec.get("pxfSteps")),
    ];
    if pxf_keys.iter().any(|(_, value)| value.is_some()) {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssPeriod",
                    "pssPeriod/pssTimeStep",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssAutoPeriod",
                    "pssAutoPeriod/pssAutoTimeStep",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "hbPeriod",
                    "hbPeriod/hbHarmonics",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "dcSource",
                    "dcSource/dcStart/dcStop/dcStep",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "tranStop",
                    "tranStop/tranStep",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("acFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "acFreq",
                    "acFreq",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("noiseFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "noiseFreq",
                    "noiseFreq",
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pacPeriod").is_some()
            || spec.get("pacHarmonics").is_some()
            || spec.get("pacStartFrequency").is_some()
            || spec.get("pacStopFrequency").is_some()
            || spec.get("pacPoints").is_some()
            || spec.get("pacInputSource").is_some()
            || spec.get("pacAutonomous").is_some()
            || spec.get("pacSteps").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                ),
            ));
        }
        // The six required keys are all-or-none: the first present
        // key requires the first missing key. `pxfSteps` is
        // optional within the mode and does not join the required
        // group (it still counts as PXF presence above).
        let pxf_required = &pxf_keys[..6];
        if pxf_required.iter().any(|(_, value)| value.is_none()) {
            let present = pxf_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PXF key is present");
            let missing = pxf_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PXF key is missing");
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'{present}' requires '{missing}'; pxfPeriod, pxfHarmonics, \
                 pxfInputSources, pxfStartFrequency, pxfStopFrequency and pxfPoints \
                 must be given together"
            )));
        }
        // The validator's value order: `pxfPeriod` finite and
        // positive, `pxfHarmonics` an integer in 1..=10,
        // `pxfInputSources` an array of 1 to 8 distinct non-blank
        // strings, `pxfStartFrequency`/`pxfStopFrequency` finite and
        // positive, `pxfPoints` an integer in 1..=64, then the
        // progression bound, then the mirrored DC-crossing
        // rejection, then the optional `pxfSteps` trajectory steps
        // last.
        let (period, harmonics, sources, start, stop, points) = (
            pxf_keys[0].1.expect("all PXF keys present"),
            pxf_keys[1].1.expect("all PXF keys present"),
            pxf_keys[2].1.expect("all PXF keys present"),
            pxf_keys[3].1.expect("all PXF keys present"),
            pxf_keys[4].1.expect("all PXF keys present"),
            pxf_keys[5].1.expect("all PXF keys present"),
        );
        let period_text = experiment_number_value(period, "pxfPeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfPeriod' must be positive, found '{period_text}'"
            )));
        }
        let harmonics_value = experiment_integer_value(harmonics, "pxfHarmonics")?;
        let harmonics_text = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pxfHarmonics' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=10).contains(&harmonics_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfHarmonics' must be between 1 and 10, found '{harmonics_text}'"
            )));
        }
        // The probe list, in the validator's check order: each
        // entry a string, then non-blank, then the 1..=8 count,
        // then verbatim duplicates.
        let entries = experiment_array_value(sources, "pxfInputSources")?;
        let mut probes: Vec<&str> = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let label = format!("pxfInputSources[{index}]");
            let text = experiment_string_value(entry, &label)?;
            if text.trim().is_empty() {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'{label}' must be a non-blank string"
                )));
            }
            probes.push(text);
        }
        if !(1..=8).contains(&probes.len()) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfInputSources' must contain between 1 and 8 entries, found '{}'",
                probes.len()
            )));
        }
        for later in 0..probes.len() {
            for earlier in 0..later {
                if probes[earlier] == probes[later] {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                        "'pxfInputSources' contains duplicate probe '{}' at indices \
                         {earlier} and {later}",
                        probes[later]
                    )));
                }
            }
        }
        let sources_text = probes
            .iter()
            .map(|probe| json_string(probe))
            .collect::<Vec<_>>()
            .join(",");
        let start_text = experiment_number_value(start, "pxfStartFrequency")?;
        let start_value: f64 = start_text.parse().unwrap_or(f64::NAN);
        if !start_value.is_finite() || start_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfStartFrequency' must be positive, found '{start_text}'"
            )));
        }
        let stop_text = experiment_number_value(stop, "pxfStopFrequency")?;
        let stop_value: f64 = stop_text.parse().unwrap_or(f64::NAN);
        if !stop_value.is_finite() || stop_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfStopFrequency' must be positive, found '{stop_text}'"
            )));
        }
        let points_value = experiment_integer_value(points, "pxfPoints")?;
        let points_text = match points {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pxfPoints' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=64).contains(&points_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfPoints' must be between 1 and 64, found '{points_text}'"
            )));
        }
        if stop_value < start_value {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pxfStopFrequency' must be greater than or equal to \
                 'pxfStartFrequency', found pxfStartFrequency '{start_text}' \
                 and pxfStopFrequency '{stop_text}'"
            )));
        }
        // The mirrored DC-crossing rejection, in the validator's
        // wording with the exact stored texts: the swept
        // log-spaced frequencies reconstructed exactly as the core
        // builds them, refused when any lands on `f_in + k*f0 = 0`
        // within the core relative tolerance 1e-9 -- SKIPPED when
        // `pxfAutonomous` is stored `true` (peeked: the guess-period
        // crossing is meaningless once the core solves the period,
        // the landed validator split; a wrong-typed value is not
        // `true`, so the mirror still runs and wins over the
        // autonomous shape refusal below).
        let autonomous_peek = matches!(spec.get("pxfAutonomous"), Some(JsonValue::Bool(true)));
        if !autonomous_peek {
            let points_count = points_value as usize;
            let frequencies: Vec<f64> = if points_count == 1 {
                vec![start_value]
            } else {
                let ratio = stop_value / start_value;
                (0..points_count)
                    .map(|index| {
                        if index == 0 {
                            start_value
                        } else if index == points_count - 1 {
                            stop_value
                        } else {
                            start_value * ratio.powf(index as f64 / (points_count - 1) as f64)
                        }
                    })
                    .collect()
            };
            let f0 = 1.0 / period_value;
            for frequency in &frequencies {
                for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                    let crossing = -(k as f64) * f0;
                    let tolerance = 1.0e-9 * frequency.abs().max(crossing.abs());
                    if (frequency - crossing).abs() <= tolerance {
                        return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                            "'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a \
                         sideband, found pxfPeriod '{period_text}', pxfStartFrequency \
                         '{start_text}' and pxfStopFrequency '{stop_text}': input \
                         frequency {frequency:e} Hz crosses DC at sideband k = {k} \
                         (f_in + k*f0 = 0 within relative tolerance \
                         {tol:e}, f0 = {f0:e} Hz, harmonics = {harmonics_value})",
                            tol = 1.0e-9_f64
                        )));
                    }
                }
            }
        }
        // The autonomous sub-stage (after the PXF values, before
        // the steps): fragment iff stored `true`, landing after
        // `pxfPoints`, before the steps fragment.
        let (autonomous, autonomous_fragment) =
            experiment_autonomous_fragment(spec, "pxfAutonomous", "pxfSteps")?;
        // The optional trajectory-steps key, last within the PXF
        // group: its fragment lands after `pxfPoints` (and any
        // autonomous fragment) in the synthesized arguments
        // (present only when stored, explicit 0 included
        // verbatim); the floor is deferred when autonomous.
        let steps_fragment = experiment_optional_trajectory_steps_fragment(
            spec,
            "pxfSteps",
            "pxfHarmonics",
            harmonics_value,
            autonomous,
        )?;
        fragment.push_str(&format!(
            ",\"pxfPeriod\":{period_text},\"pxfHarmonics\":{harmonics_value},\
             \"pxfInputSources\":[{sources_text}],\"pxfStartFrequency\":{start_text},\
             \"pxfStopFrequency\":{stop_text},\"pxfPoints\":{points_value}{autonomous_fragment}{steps_fragment}"
        ));
    }
    // The PNoise mutual exclusions, mirroring the validator
    // (which checks the PNoise keys immediately after the PXF
    // keys): any PNoise key together with any driven key
    // (driven wording first), then any autonomous key, then any
    // HB key, then any DC key, then any Tran key, then `acFreq`,
    // then `noiseFreq`, then any PAC key, then any PXF key is
    // refused naming both modes, before the PNoise grouping or
    // any PNoise value.
    let pnoise_keys = [
        ("pnoisePeriod", spec.get("pnoisePeriod")),
        ("pnoiseHarmonics", spec.get("pnoiseHarmonics")),
        ("pnoiseFreq", spec.get("pnoiseFreq")),
        ("pnoiseInputSource", spec.get("pnoiseInputSource")),
        (
            "pnoiseConversionSideband",
            spec.get("pnoiseConversionSideband"),
        ),
        ("pnoiseAutonomous", spec.get("pnoiseAutonomous")),
        ("pnoiseSteps", spec.get("pnoiseSteps")),
    ];
    if pnoise_keys.iter().any(|(_, value)| value.is_some()) {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssPeriod",
                    "pssPeriod/pssTimeStep",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pssAutoPeriod",
                    "pssAutoPeriod/pssAutoTimeStep",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "hbPeriod",
                    "hbPeriod/hbHarmonics",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "dcSource",
                    "dcSource/dcStart/dcStop/dcStep",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "tranStop",
                    "tranStop/tranStep",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("acFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "acFreq",
                    "acFreq",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("noiseFreq").is_some() {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "noiseFreq",
                    "noiseFreq",
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pacPeriod").is_some()
            || spec.get("pacHarmonics").is_some()
            || spec.get("pacStartFrequency").is_some()
            || spec.get("pacStopFrequency").is_some()
            || spec.get("pacPoints").is_some()
            || spec.get("pacInputSource").is_some()
            || spec.get("pacAutonomous").is_some()
            || spec.get("pacSteps").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pacPeriod",
                    pac_keys_spelling(
                        spec.get("pacAutonomous").is_some(),
                        spec.get("pacSteps").is_some(),
                    ),
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        if spec.get("pxfPeriod").is_some()
            || spec.get("pxfHarmonics").is_some()
            || spec.get("pxfInputSources").is_some()
            || spec.get("pxfStartFrequency").is_some()
            || spec.get("pxfStopFrequency").is_some()
            || spec.get("pxfPoints").is_some()
            || spec.get("pxfAutonomous").is_some()
            || spec.get("pxfSteps").is_some()
        {
            return Err(ExperimentRunArgumentsError::InvalidSpec(
                experiment_mutual_exclusion_refusal(
                    "pxfPeriod",
                    pxf_keys_spelling(
                        spec.get("pxfAutonomous").is_some(),
                        spec.get("pxfSteps").is_some(),
                    ),
                    "pnoisePeriod",
                    &pnoise_keys_spelling(
                        spec.get("pnoiseInputSource").is_some(),
                        spec.get("pnoiseConversionSideband").is_some(),
                        spec.get("pnoiseAutonomous").is_some(),
                        spec.get("pnoiseSteps").is_some(),
                    ),
                ),
            ));
        }
        // The three required keys are all-or-none: the first
        // present key requires the first missing key. The referral
        // keys and `pnoiseSteps` are optional within the mode and
        // do not join the required group (they still count as
        // PNoise presence).
        let pnoise_required = &pnoise_keys[..3];
        if pnoise_required.iter().any(|(_, value)| value.is_none()) {
            let present = pnoise_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PNoise key is present");
            let missing = pnoise_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PNoise key is missing");
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'{present}' requires '{missing}'; pnoisePeriod, pnoiseHarmonics \
                 and pnoiseFreq must be given together"
            )));
        }
        // The validator's value order: `pnoisePeriod` finite and
        // positive, `pnoiseHarmonics` an integer in 1..=10,
        // `pnoiseFreq` finite and positive, then the mirrored
        // DC-crossing rejection, then the referral sub-stage, then
        // the optional `pnoiseSteps` trajectory steps last.
        let (period, harmonics, freq) = (
            pnoise_keys[0].1.expect("all PNoise keys present"),
            pnoise_keys[1].1.expect("all PNoise keys present"),
            pnoise_keys[2].1.expect("all PNoise keys present"),
        );
        let period_text = experiment_number_value(period, "pnoisePeriod")?;
        let period_value: f64 = period_text.parse().unwrap_or(f64::NAN);
        if !period_value.is_finite() || period_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pnoisePeriod' must be positive, found '{period_text}'"
            )));
        }
        let harmonics_value = experiment_integer_value(harmonics, "pnoiseHarmonics")?;
        let harmonics_text = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
                ));
            }
        };
        if !(1..=10).contains(&harmonics_value) {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pnoiseHarmonics' must be between 1 and 10, found '{harmonics_text}'"
            )));
        }
        let freq_text = experiment_number_value(freq, "pnoiseFreq")?;
        let freq_value: f64 = freq_text.parse().unwrap_or(f64::NAN);
        if !freq_value.is_finite() || freq_value <= 0.0 {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "'pnoiseFreq' must be positive, found '{freq_text}'"
            )));
        }
        // The mirrored DC-crossing rejection, in the validator's
        // wording with the exact stored texts: the single output
        // frequency refused when it lands on `f + k*f0 = 0` within
        // the core relative tolerance 1e-9 -- SKIPPED when
        // `pnoiseAutonomous` is stored `true` (peeked, the PXF
        // stage's rule; the derived-axis DC mirror below is
        // likewise skipped, its positivity bound unchanged).
        let autonomous_peek = matches!(spec.get("pnoiseAutonomous"), Some(JsonValue::Bool(true)));
        let f0 = 1.0 / period_value;
        if !autonomous_peek {
            for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                let crossing = -(k as f64) * f0;
                let tolerance = 1.0e-9 * freq_value.abs().max(crossing.abs());
                if (freq_value - crossing).abs() <= tolerance {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                        "'pnoiseFreq' must not cross DC at a sideband, found \
                     pnoisePeriod '{period_text}' and pnoiseFreq '{freq_text}': \
                     output frequency {freq_value:e} Hz crosses DC at sideband \
                     k = {k} (f_in + k*f0 = 0 within relative tolerance \
                     {tol:e}, f0 = {f0:e} Hz, harmonics = {harmonics_value})",
                        tol = 1.0e-9_f64
                    )));
                }
            }
        }
        // Referral sub-stage, mirroring the landed validator with
        // the exact stored texts: source string/non-blank first,
        // then the signed sideband (`-10..=10`, `|κ| <=
        // pnoiseHarmonics`, nonzero-without-source pair rule --
        // explicit `0` without a source stays valid), then the
        // derived-axis bounds with a probe. Each present key passes
        // through verbatim after `pnoiseFreq` in the synthesized
        // arguments (absent stays absent, explicit `0` included);
        // the dispatched handler re-validates as `-32602`.
        let source_value = pnoise_keys[3].1;
        let sideband_value = pnoise_keys[4].1;
        let mut referral_fragment = String::new();
        let mut conversion_sideband: i64 = 0;
        let mut sideband_text = "0".to_string();
        if let Some(source) = source_value {
            let text = experiment_string_value(source, "pnoiseInputSource")?;
            if text.trim().is_empty() {
                return Err(ExperimentRunArgumentsError::InvalidSpec(
                    "'pnoiseInputSource' must be a non-blank string".to_string(),
                ));
            }
            referral_fragment.push_str(&format!(",\"pnoiseInputSource\":{}", json_string(text)));
        }
        if let Some(sideband) = sideband_value {
            let value = experiment_signed_integer_value_local(sideband)?;
            let found = match sideband {
                JsonValue::Number(raw) => raw.as_str(),
                _ => {
                    return Err(ExperimentRunArgumentsError::InvalidSpec(
                        "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
                    ));
                }
            };
            if !(-10..=10).contains(&value) {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'pnoiseConversionSideband' must be between -10 and 10, \
                     found '{found}'"
                )));
            }
            let harmonics_i64 = harmonics_value as i64;
            if value.abs() > harmonics_i64 {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'pnoiseConversionSideband' must be between -{harmonics_i64} \
                     and {harmonics_i64} (|pnoiseConversionSideband| <= \
                     pnoiseHarmonics), found '{found}'"
                )));
            }
            if source_value.is_none() && value != 0 {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'pnoiseConversionSideband' requires 'pnoiseInputSource': \
                     pnoiseConversionSideband '{found}' is nonzero while \
                     pnoiseInputSource is absent; name the independent source \
                     element to drive with a unit phasor for the referral \
                     (pnoiseInputSource), or set pnoiseConversionSideband to 0 \
                     or absent with pnoiseInputSource absent for referral off"
                )));
            }
            conversion_sideband = value;
            sideband_text = found.to_string();
            referral_fragment.push_str(&format!(",\"pnoiseConversionSideband\":{value}"));
        }
        if source_value.is_some() {
            let derived = freq_value - conversion_sideband as f64 * f0;
            if !derived.is_finite() || derived <= 0.0 {
                return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                    "'pnoiseConversionSideband' must give a positive derived \
                     input frequency, found pnoisePeriod '{period_text}', \
                     pnoiseFreq '{freq_text}' and pnoiseConversionSideband \
                     '{sideband_text}': derived input frequency f_in = \
                     {derived:e} Hz (f_in = pnoiseFreq - κ*f0 with κ = \
                     {conversion_sideband} and f0 = {f0:e} Hz) must be finite \
                     and positive (Hz); choose a \
                     pnoiseConversionSideband/pnoiseFreq pair whose derived \
                     f_in is positive"
                )));
            }
            if !autonomous_peek {
                for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                    let crossing = -(k as f64) * f0;
                    let tolerance = 1.0e-9 * derived.abs().max(crossing.abs());
                    if (derived - crossing).abs() <= tolerance {
                        return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                            "'pnoiseConversionSideband' derived input frequency \
                         must not cross DC at a sideband, found pnoisePeriod \
                         '{period_text}', pnoiseFreq '{freq_text}' and \
                         pnoiseConversionSideband '{sideband_text}': derived \
                         input frequency {derived:e} Hz crosses DC at \
                         sideband k = {k} (f_in + k*f0 = 0 within relative \
                         tolerance {tol:e}, f0 = {f0:e} Hz, harmonics = \
                         {harmonics_value})",
                            tol = 1.0e-9_f64
                        )));
                    }
                }
            }
        }
        // The autonomous sub-stage (after the referral values,
        // before the steps): fragment iff stored `true`, landing
        // after `pnoiseFreq` (and any referral members), before
        // the steps fragment.
        let (autonomous, autonomous_fragment) =
            experiment_autonomous_fragment(spec, "pnoiseAutonomous", "pnoiseSteps")?;
        // The optional trajectory-steps key, last within the
        // PNoise group: its fragment lands after `pnoiseFreq` (and
        // any referral and autonomous members) in the synthesized
        // arguments (present only when stored, explicit 0 included
        // verbatim); the floor is deferred when autonomous.
        let steps_fragment = experiment_optional_trajectory_steps_fragment(
            spec,
            "pnoiseSteps",
            "pnoiseHarmonics",
            harmonics_value,
            autonomous,
        )?;
        fragment.push_str(&format!(
            ",\"pnoisePeriod\":{period_text},\"pnoiseHarmonics\":{harmonics_value},\
             \"pnoiseFreq\":{freq_text}{referral_fragment}{autonomous_fragment}{steps_fragment}"
        ));
    }
    Ok(if fragment.is_empty() {
        None
    } else {
        Some(fragment)
    })
}

/// Converts a validated stored spec into the argument object of the
/// corresponding one-shot experiment tool, mirroring the CLI's
/// `experiment_setup_argv` cleaning exactly: only known fields are kept
/// (extra top-level spec keys are ignored, as at CLI run time, but
/// unknown nested variation/distribution, yield-`spec`, and optimize
/// parameter-entry keys are refused by name, mirroring the direct
/// parsers), numbers keep their stored source text, and every integer
/// field is canonicalized through `u64`/`i64` (`seed`/`samples`/
/// `maxIterations`, every harmonics/points/trajectory-steps fragment,
/// and `pnoiseConversionSideband`) so a stored `3.0` synthesizes as `3`
/// and is accepted on the saved path although the direct JSON-RPC
/// spellings stay strict -- the pinned asymmetry of the stored-file
/// leniency. A
/// spec's boolean `persist` passes through when present for every kind
/// (absent stays absent, `false` stays `false`); a wrong-typed `persist`
/// is the named `-32602` refusal mirroring the direct handlers (in
/// practice the store's open-time validation reports it first). A
/// corners/montecarlo/optimize/sensitivity/yield spec's finite-number
/// `temperatureCelsius` likewise passes through in its stored source
/// text when present (absent stays absent); a wrong-typed/non-finite
/// stored value is an invalid-spec synthesis failure, and an
/// at/below-absolute-zero value is refused by the dispatched handler as
/// `-32602` naming `temperatureCelsius`. Every kind's optional
/// `modelPackage` likewise passes through when present (absent stays
/// absent); a wrong-typed or unknown stored value is an invalid-spec
/// synthesis failure naming `modelPackage` (in practice the store's
/// open-time validation reports it first). Every kind's paired
/// `supplySource`/`supplyVolts` likewise passes through in its exact
/// stored source text when present (absent stays absent); exactly
/// one present, or a wrong-typed/empty `supplySource` or
/// wrong-typed/non-finite `supplyVolts`, is an invalid-spec synthesis
/// failure (in practice the store's open-time validation reports it
/// first, as a corrupt stored file). Every kind's optional
/// `devicePackage`, with its `pdkRegistry` requiring it, likewise
/// passes through in its exact stored text when present (absent
/// stays absent); a `pdkRegistry` alone, or a wrong-typed/empty
/// value, is an invalid-spec synthesis failure (in practice the
/// store's open-time validation reports it first, as a corrupt
/// stored file). Every kind's paired `pssPeriod`/`pssTimeStep`
/// likewise passes through in its exact stored source text when
/// present (absent stays absent, after `devicePackage` and before
/// `persist`); exactly one present, or a wrong-typed/non-finite or
/// non-positive value, is an invalid-spec synthesis failure (in
/// practice the store's open-time validation reports it first, as a
/// corrupt stored file). Every kind's paired
/// `pssAutoPeriod`/`pssAutoTimeStep` likewise passes through in its
/// exact stored source text when present (absent stays absent, after
/// the driven pair and before `persist`); exactly one present, both
/// pairs present, or a wrong-typed/non-finite or non-positive value,
/// is an invalid-spec synthesis failure (in practice the store's
/// open-time validation reports it first, as a corrupt stored file);
/// the derived step count is re-validated by the dispatched handler
/// as `-32602`, exactly like a direct call. Every kind's paired
/// `hbPeriod`/`hbHarmonics` likewise passes through in its exact
/// stored source text when present (absent stays absent, after both
/// PSS pairs and before `persist`); exactly one present, a PSS pair
/// present with any HB key, or a wrong-typed/non-finite or
/// non-positive `hbPeriod` or a non-integer/out-of-range
/// `hbHarmonics`, is an invalid-spec synthesis failure (in practice
/// the store's open-time validation reports it first, as a corrupt
/// stored file). Every kind's DC quad (`dcSource`/`dcStart`/`dcStop`/
/// `dcStep`) likewise passes through in its exact stored source text
/// when present (absent stays absent, after the HB pair and before
/// `persist`); any key missing, a PSS/HB key present with any DC
/// key, a wrong-typed/empty `dcSource`, a wrong-typed/non-finite
/// endpoint, a non-positive `dcStep`, `dcStop < dcStart`, or more
/// than the core's 10000 sweep points is an invalid-spec synthesis
/// failure (in practice the store's open-time validation reports it
/// first, as a corrupt stored file). Every kind's PXF group
/// (`pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/
/// `pxfStopFrequency`/`pxfPoints`) likewise passes through in its
/// exact stored source text when present (absent stays absent,
/// after the PAC group and before `persist`); any key missing, a
/// prior-mode key (driven, autonomous, HB, DC, Tran, AC, noise, or
/// PAC) present with any PXF key, a wrong-typed/non-finite or
/// non-positive value, a non-array/`pxfInputSources` with a
/// non-string or blank element, more than 8 entries, a duplicate
/// probe, `pxfStopFrequency < pxfStartFrequency`, or a swept input
/// frequency crossing DC at a sideband is an invalid-spec synthesis
/// failure (in practice the store's open-time validation reports
/// it first, as a corrupt stored file). Every kind's PNoise group
/// (`pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq`, with the optional
/// referral keys `pnoiseInputSource`/`pnoiseConversionSideband`
/// after `pnoiseFreq` and before `pnoiseSteps`) likewise passes
/// through in its exact stored source text when present (absent
/// stays absent, after the PXF group and before `persist`); any
/// trio key missing, a prior-mode key (driven, autonomous, HB, DC,
/// Tran, AC, noise, PAC, or PXF) present with any PNoise key, a
/// wrong-typed/non-finite or non-positive value, a
/// non-integer/out-of-range `pnoiseHarmonics`, a blank or
/// wrong-typed `pnoiseInputSource`, a wrong-typed/out-of-range or
/// over-cap `pnoiseConversionSideband`, a nonzero sideband without
/// a source, a non-positive or DC-crossing derived input
/// frequency, or the single output frequency crossing DC at a
/// sideband is an invalid-spec synthesis failure (in practice the
/// store's open-time validation reports it first, as a corrupt
/// stored file).
fn experiment_run_arguments(
    stored: &StoredExperiment,
) -> Result<JsonValue, ExperimentRunArgumentsError> {
    let spec = &stored.spec;
    let text = match stored.kind.as_str() {
        "corners" => {
            let parameter = experiment_spec_string(spec, "param")?;
            // The values array is already shallow-validated (strings, no
            // commas); its canonical form keeps the exact strings.
            let _ = experiment_spec_array(spec, "values")?;
            let values = spec.get("values").expect("validated values field");
            let mut text = format!(
                "{{\"schematic\":{},\"param\":{},\"values\":{},\"measure\":{}",
                json_string(experiment_spec_string(spec, "schematic")?),
                json_string(parameter),
                experiment_canonical_json(values),
                json_string(experiment_spec_string(spec, "measure")?)
            );
            // A stored corners `temperatureCelsius` passes through in its
            // exact stored source text when present (absent stays absent,
            // so the dispatched call keeps the legacy byte-identical
            // shape); the dispatched handler re-validates it (`-32602`
            // naming `temperatureCelsius`, e.g. at/below absolute zero).
            // A wrong-typed or non-finite stored value is refused here as
            // an invalid spec (`-32602`, like every neighbouring synthesis
            // failure) -- in practice the store's open-time shallow
            // validation reports it first when it knows the field.
            if let Some(temperature) = experiment_optional_temperature(spec)? {
                text.push_str(&temperature);
            }
            if let Some(model_package) = experiment_optional_model_package(spec)? {
                text.push_str(&model_package);
            }
            // A stored supply pair passes through in its exact
            // stored source text when present (absent stays absent, so
            // the dispatched call keeps the legacy byte-identical
            // shape); the dispatched handler re-validates it (`-32602`
            // naming the argument or the missing partner).
            if let Some(supply) = experiment_optional_supply(spec)? {
                text.push_str(&supply);
            }
            if let Some(device_package) = experiment_optional_device_package(spec)? {
                text.push_str(&device_package);
            }
            // A stored PSS pair (driven, or the mutually exclusive
            // autonomous pair after it) passes through in its exact
            // stored source text when present (absent stays absent);
            // the dispatched handler re-validates it (`-32602` naming
            // the argument, the missing partner, or the other pair).
            if let Some(pss) = experiment_optional_pss(spec)? {
                text.push_str(&pss);
            }
            if let Some(persist) = experiment_optional_bool(spec, "persist")
                .map_err(|_| ExperimentRunArgumentsError::InvalidPersist)?
            {
                text.push_str(&format!(",\"persist\":{persist}"));
            }
            text.push('}');
            text
        }
        "montecarlo" | "yield" => {
            let seed = experiment_spec_integer(spec, "seed")?;
            let samples = experiment_spec_integer(spec, "samples")?;
            let variations = experiment_spec_array(spec, "variations")?;
            let mut variation_texts = Vec::with_capacity(variations.len());
            for (index, entry) in variations.iter().enumerate() {
                variation_texts.push(experiment_variation_json(entry, index)?);
            }
            let mut text = format!(
                "{{\"schematic\":{},\"measure\":{},\"seed\":{seed},\"samples\":{samples},\"variations\":[{}]",
                json_string(experiment_spec_string(spec, "schematic")?),
                json_string(experiment_spec_string(spec, "measure")?),
                variation_texts.join(",")
            );
            if stored.kind == "yield" {
                let yield_spec = experiment_required(spec, "spec", "spec")?;
                reject_unknown_fields(yield_spec, &["low", "high"], "spec")?;
                let low = experiment_number_value(
                    experiment_required(yield_spec, "low", "spec.low")?,
                    "spec.low",
                )?;
                let high = experiment_number_value(
                    experiment_required(yield_spec, "high", "spec.high")?,
                    "spec.high",
                )?;
                text.push_str(&format!(",\"spec\":{{\"low\":{low},\"high\":{high}}}"));
            }
            if let Some(temperature) = experiment_optional_temperature(spec)? {
                text.push_str(&temperature);
            }
            if let Some(model_package) = experiment_optional_model_package(spec)? {
                text.push_str(&model_package);
            }
            // A stored supply pair passes through in its exact stored
            // source text when present (absent stays absent); the
            // dispatched handler re-validates it (`-32602` naming the
            // argument or the missing partner).
            if let Some(supply) = experiment_optional_supply(spec)? {
                text.push_str(&supply);
            }
            if let Some(device_package) = experiment_optional_device_package(spec)? {
                text.push_str(&device_package);
            }
            // A stored PSS pair (driven, or the mutually exclusive
            // autonomous pair after it) passes through in its exact
            // stored source text when present (absent stays absent);
            // the dispatched handler re-validates it (`-32602` naming
            // the argument, the missing partner, or the other pair).
            if let Some(pss) = experiment_optional_pss(spec)? {
                text.push_str(&pss);
            }
            if let Some(persist) = experiment_optional_bool(spec, "persist")
                .map_err(|_| ExperimentRunArgumentsError::InvalidPersist)?
            {
                text.push_str(&format!(",\"persist\":{persist}"));
            }
            text.push('}');
            text
        }
        "optimize" => {
            let target = experiment_spec_number(spec, "target")?;
            let parameters = experiment_spec_array(spec, "parameters")?;
            let mut parameter_texts = Vec::with_capacity(parameters.len());
            for (index, entry) in parameters.iter().enumerate() {
                reject_unknown_fields(
                    entry,
                    &["name", "low", "high", "start"],
                    &format!("parameter {index}"),
                )?;
                let label = format!("parameters[{index}]");
                let parameter_name = experiment_string_value(
                    experiment_required(entry, "name", &format!("{label}.name"))?,
                    &format!("{label}.name"),
                )?;
                let low = experiment_number_value(
                    experiment_required(entry, "low", &format!("{label}.low"))?,
                    &format!("{label}.low"),
                )?;
                let high = experiment_number_value(
                    experiment_required(entry, "high", &format!("{label}.high"))?,
                    &format!("{label}.high"),
                )?;
                let mut text = format!(
                    "{{\"name\":{},\"low\":{low},\"high\":{high}",
                    json_string(parameter_name)
                );
                if let Some(start) = entry.get("start") {
                    let start = experiment_number_value(start, &format!("{label}.start"))?;
                    text.push_str(&format!(",\"start\":{start}"));
                }
                text.push('}');
                parameter_texts.push(text);
            }
            let mut text = format!(
                "{{\"schematic\":{},\"measure\":{},\"target\":{target},\"parameters\":[{}]",
                json_string(experiment_spec_string(spec, "schematic")?),
                json_string(experiment_spec_string(spec, "measure")?),
                parameter_texts.join(",")
            );
            if let Some(max_iterations) = spec.get("maxIterations") {
                let value = experiment_integer_value(max_iterations, "maxIterations")?;
                text.push_str(&format!(",\"maxIterations\":{value}"));
            }
            if let Some(tolerance) = spec.get("tolerance") {
                let value = experiment_number_value(tolerance, "tolerance")?;
                text.push_str(&format!(",\"tolerance\":{value}"));
            }
            if let Some(temperature) = experiment_optional_temperature(spec)? {
                text.push_str(&temperature);
            }
            if let Some(model_package) = experiment_optional_model_package(spec)? {
                text.push_str(&model_package);
            }
            if let Some(supply) = experiment_optional_supply(spec)? {
                text.push_str(&supply);
            }
            if let Some(device_package) = experiment_optional_device_package(spec)? {
                text.push_str(&device_package);
            }
            // A stored PSS pair (driven, or the mutually exclusive
            // autonomous pair after it) passes through in its exact
            // stored source text when present (absent stays absent);
            // the dispatched handler re-validates it (`-32602` naming
            // the argument, the missing partner, or the other pair).
            if let Some(pss) = experiment_optional_pss(spec)? {
                text.push_str(&pss);
            }
            if let Some(persist) = experiment_optional_bool(spec, "persist")
                .map_err(|_| ExperimentRunArgumentsError::InvalidPersist)?
            {
                text.push_str(&format!(",\"persist\":{persist}"));
            }
            text.push('}');
            text
        }
        "sensitivity" => {
            let parameters = experiment_spec_array(spec, "parameters")?;
            let mut parameter_texts = Vec::with_capacity(parameters.len());
            for (index, value) in parameters.iter().enumerate() {
                parameter_texts.push(json_string(experiment_string_value(
                    value,
                    &format!("parameters[{index}]"),
                )?));
            }
            let mut text = format!(
                "{{\"schematic\":{},\"measure\":{},\"parameters\":[{}]",
                json_string(experiment_spec_string(spec, "schematic")?),
                json_string(experiment_spec_string(spec, "measure")?),
                parameter_texts.join(",")
            );
            if let Some(step_scale) = spec.get("stepScale") {
                let value = experiment_number_value(step_scale, "stepScale")?;
                text.push_str(&format!(",\"stepScale\":{value}"));
            }
            if let Some(temperature) = experiment_optional_temperature(spec)? {
                text.push_str(&temperature);
            }
            if let Some(model_package) = experiment_optional_model_package(spec)? {
                text.push_str(&model_package);
            }
            if let Some(supply) = experiment_optional_supply(spec)? {
                text.push_str(&supply);
            }
            if let Some(device_package) = experiment_optional_device_package(spec)? {
                text.push_str(&device_package);
            }
            // A stored PSS pair (driven, or the mutually exclusive
            // autonomous pair after it) passes through in its exact
            // stored source text when present (absent stays absent);
            // the dispatched handler re-validates it (`-32602` naming
            // the argument, the missing partner, or the other pair).
            if let Some(pss) = experiment_optional_pss(spec)? {
                text.push_str(&pss);
            }
            if let Some(persist) = experiment_optional_bool(spec, "persist")
                .map_err(|_| ExperimentRunArgumentsError::InvalidPersist)?
            {
                text.push_str(&format!(",\"persist\":{persist}"));
            }
            text.push('}');
            text
        }
        _ => {
            return Err(ExperimentRunArgumentsError::InvalidSpec(format!(
                "unknown kind '{}'",
                stored.kind
            )));
        }
    };
    parse(&text).map_err(|error| ExperimentRunArgumentsError::InvalidSpec(error.to_string()))
}

/// The spec bounds of `experiment.check`: at least one must be given
/// (see [`McpServer::experiment_check_tool`]). The field meanings mirror
/// the CLI `experiment check` bounds exactly.
struct ExperimentCheckBounds {
    /// Minimum recorded `yield` fraction a yield entry must reach.
    min_yield: Option<f64>,
    /// Inclusive `[low, high]` range a corners/montecarlo summary mean
    /// or a sensitivity nominal output must lie in.
    mean_range: Option<(f64, f64)>,
    /// Maximum recorded `objective` an optimize entry must not exceed.
    max_objective: Option<f64>,
}

/// Evaluates one history `record` of the given `kind` against `bounds`,
/// returning the entry status (`"pass"`, `"fail"`, or `"skipped"`) and
/// its reason, mirroring the CLI `experiment check` per-kind evaluation
/// exactly.
///
/// Reason wording mapping (CLI -> MCP): the CLI names its options
/// `--min-yield`, `--mean-range`, and `--max-objective`; the MCP
/// equivalents are the argument names `minYield`, `meanRange` (rendered
/// `low:high` in reasons, as the CLI renders its range), and
/// `maxObjective`. Every other reason is verbatim from the CLI,
/// including the null-summary `no successful corners/samples`, the
/// `no recorded ...` failures, and the unknown-kind skip. Numbers in
/// reasons are rendered with the CLI's `json_number` rule (see
/// [`experiment_check_number_text`]), not the six-significant-digit
/// rendering used elsewhere in this gateway, so a reason naming a
/// recorded metric or a bound matches the CLI's byte for byte apart
/// from the option-name mapping above.
fn experiment_check_entry(
    record: &JsonValue,
    kind: &str,
    bounds: &ExperimentCheckBounds,
) -> (&'static str, String) {
    // The recorded per-kind summary object, if the record carries one
    // at all; a missing/non-object summary simply yields no metric
    // below, which is a `fail` (when a bound applies), not a crash.
    let summary = record.get("summary");
    let metric = |field: &str| experiment_check_number(summary.and_then(|value| value.get(field)));
    match kind {
        "yield" => match bounds.min_yield {
            None => (
                "skipped",
                "no minYield bound given for yield entries".to_string(),
            ),
            Some(min_yield) => match metric("yield") {
                Some(value) if value >= min_yield => (
                    "pass",
                    format!(
                        "yield {} >= minYield {}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(min_yield)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "yield {} below minYield {}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(min_yield)
                    ),
                ),
                None => ("fail", "no recorded yield".to_string()),
            },
        },
        "corners" | "montecarlo" => match bounds.mean_range {
            None => (
                "skipped",
                format!("no meanRange bound given for {kind} entries"),
            ),
            Some((low, high)) => {
                let mean = experiment_check_number(
                    summary
                        .and_then(|value| value.get("summary"))
                        .and_then(|value| value.get("mean")),
                );
                match mean {
                    Some(mean) if (low..=high).contains(&mean) => (
                        "pass",
                        format!(
                            "mean {} within meanRange {}:{}",
                            experiment_check_number_text(mean),
                            experiment_check_number_text(low),
                            experiment_check_number_text(high)
                        ),
                    ),
                    Some(mean) => (
                        "fail",
                        format!(
                            "mean {} outside meanRange {}:{}",
                            experiment_check_number_text(mean),
                            experiment_check_number_text(low),
                            experiment_check_number_text(high)
                        ),
                    ),
                    // A null inner summary (no corner/sample
                    // succeeded) or a mean-less one: distinctly
                    // named, never an out-of-range verdict on a
                    // measurement that does not exist.
                    None => ("fail", "no successful corners/samples".to_string()),
                }
            }
        },
        "optimize" => match bounds.max_objective {
            None => (
                "skipped",
                "no maxObjective bound given for optimize entries".to_string(),
            ),
            Some(max_objective) => match metric("objective") {
                Some(value) if value <= max_objective => (
                    "pass",
                    format!(
                        "objective {} <= maxObjective {}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(max_objective)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "objective {} above maxObjective {}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(max_objective)
                    ),
                ),
                None => ("fail", "no recorded objective".to_string()),
            },
        },
        "sensitivity" => match bounds.mean_range {
            // The sensitivity `nominal` is a measured output voltage:
            // the same `meanRange` bound and inclusive-range semantics
            // as a corners/montecarlo mean (see the CLI command docs).
            None => (
                "skipped",
                "no meanRange bound given for sensitivity entries".to_string(),
            ),
            Some((low, high)) => match metric("nominal") {
                Some(value) if (low..=high).contains(&value) => (
                    "pass",
                    format!(
                        "nominal {} within meanRange {}:{}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(low),
                        experiment_check_number_text(high)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "nominal {} outside meanRange {}:{}",
                        experiment_check_number_text(value),
                        experiment_check_number_text(low),
                        experiment_check_number_text(high)
                    ),
                ),
                None => ("fail", "no recorded nominal".to_string()),
            },
        },
        other => (
            "skipped",
            format!("unknown kind '{other}'; no spec bound applies to this kind"),
        ),
    }
}

/// The finite `f64` a recorded JSON number denotes, if it is a number
/// at all and finite (JSON parse already rejects non-finite literal
/// spellings, but a parsed `1e999` is infinite). Mirrors the CLI
/// `experiment_check_number`.
fn experiment_check_number(value: Option<&JsonValue>) -> Option<f64> {
    value
        .and_then(JsonValue::as_f64)
        .filter(|number| number.is_finite())
}

/// A finite `f64` as number text in a check reason: `0` for zero,
/// otherwise the full `Display` text. Mirrors the CLI's `json_number`
/// (`experiment check` reasons must match the CLI's except for the
/// option-name mapping documented at [`experiment_check_entry`]), so
/// this deliberately does not use the gateway's six-significant-digit
/// number rendering. Callers only pass finite values (recorded metrics
/// are filtered by [`experiment_check_number`]; bounds are validated
/// finite), matching the CLI call sites.
fn experiment_check_number_text(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// The positive-integer `seq` of a validated history record (the
/// store's `read_history` has already rejected any record without one,
/// so the `0` fallback is unreachable in practice). Mirrors the CLI
/// `experiment_check_seq` exactly.
fn experiment_check_seq(record: &JsonValue) -> u64 {
    match record.get("seq") {
        Some(JsonValue::Number(raw)) => raw
            .parse::<u64>()
            .ok()
            .filter(|seq| *seq > 0)
            .or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|number| {
                        number.is_finite()
                            && number.fract() == 0.0
                            && *number >= 1.0
                            && *number <= u64::MAX as f64
                    })
                    .map(|number| number as u64)
            })
            .unwrap_or(0),
        _ => 0,
    }
}

/// Reads an optional scalar `experiment.check` bound (`minYield` /
/// `maxObjective`): absent is `None`; a present value must be a finite
/// number (a wrong-typed or non-finite value — including a JSON number
/// such as `1e999` that parses to infinity — is refused naming the
/// argument, mirroring the CLI's finite-bound parsing). No range
/// restriction beyond finiteness: an out-of-range bound simply fails
/// (or passes) every entry it applies to, which the per-entry reasons
/// then state plainly.
fn experiment_check_optional_bound(
    arguments: &JsonValue,
    key: &str,
) -> Result<Option<f64>, String> {
    match arguments.get(key) {
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| format!("experiment.check '{key}' must be a finite number")),
        None => Ok(None),
    }
}

/// Parses the optional `experiment.check` `meanRange` argument:
/// `{low, high}` finite numbers with `low <= high`, mirroring the CLI
/// `--mean-range LOW:HIGH` grammar and the `experiment.yield` `spec`
/// object discipline of this gateway. `low == high` is allowed (an
/// exact-value range). Absent is `None`; a non-object, unknown fields,
/// missing bounds, and wrong-typed or non-finite bounds are refused
/// naming the argument, as is `low > high`.
fn experiment_check_mean_range(arguments: &JsonValue) -> Result<Option<(f64, f64)>, String> {
    let Some(range) = arguments.get("meanRange") else {
        return Ok(None);
    };
    if !matches!(range, JsonValue::Object(_)) {
        return Err("experiment.check 'meanRange' must be an object {low,high}".to_string());
    }
    reject_unknown_fields(range, &["low", "high"], "experiment.check 'meanRange'")?;
    let bound = |key: &str| -> Result<f64, String> {
        match range.get(key) {
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite())
                .ok_or_else(|| {
                    format!("experiment.check 'meanRange.{key}' must be a finite number")
                }),
            None => Err(format!("missing JSON number field 'meanRange.{key}'")),
        }
    };
    let low = bound("low")?;
    let high = bound("high")?;
    if low > high {
        return Err(format!(
            "experiment.check 'meanRange' bounds must satisfy low <= high \
             (low > high), got ({low}, {high})"
        ));
    }
    Ok(Some((low, high)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(kind: &str, spec: &str) -> StoredExperiment {
        let spec = parse(spec).expect("spec is JSON");
        StoredExperiment {
            name: "unit-setup".to_string(),
            kind: kind.to_string(),
            spec: spec.clone(),
            document: spec,
        }
    }

    fn synthesized(kind: &str, spec: &str) -> JsonValue {
        match experiment_run_arguments(&stored(kind, spec)) {
            Ok(arguments) => arguments,
            Err(ExperimentRunArgumentsError::InvalidSpec(reason)) => {
                panic!("unexpected invalid spec: {reason}")
            }
            Err(ExperimentRunArgumentsError::InvalidPersist) => {
                panic!("unexpected invalid persist")
            }
        }
    }

    fn synthesis_error(kind: &str, spec: &str) -> String {
        match experiment_run_arguments(&stored(kind, spec)) {
            Ok(arguments) => panic!("unexpected synthesized arguments: {arguments:?}"),
            Err(ExperimentRunArgumentsError::InvalidSpec(reason)) => reason,
            Err(ExperimentRunArgumentsError::InvalidPersist) => {
                "'persist' must be a boolean".to_string()
            }
        }
    }

    fn number(value: Option<&JsonValue>) -> String {
        match value {
            Some(JsonValue::Number(raw)) => raw.clone(),
            other => panic!("expected a JSON number, got {other:?}"),
        }
    }

    /// Every integer fragment synthesizes canonically: a stored
    /// `3.0`/`2.0`/`17.0`/`-2.0` spelling runs as `3`/`2`/`17`/`-2`
    /// on the saved path (a deliberate stored-file leniency; the
    /// direct JSON-RPC spellings stay strict -- see
    /// `direct_integer_spellings_stay_strict` in the integration
    /// tests). `seed`/`samples` were canonicalized already and are
    /// pinned here alongside the harmonized fragments.
    #[test]
    fn integer_fragments_synthesize_canonically() {
        let arguments = synthesized(
            "corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"hbPeriod\":0.001,\"hbHarmonics\":3.0}",
        );
        assert_eq!(number(arguments.get("hbHarmonics")), "3");
        assert_eq!(number(arguments.get("hbPeriod")), "0.001");

        let arguments = synthesized(
            "corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"pacPeriod\":0.001,\"pacHarmonics\":3.0,\
             \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2.0,\
             \"pacSteps\":17.0}",
        );
        assert_eq!(number(arguments.get("pacHarmonics")), "3");
        assert_eq!(number(arguments.get("pacPoints")), "2");
        assert_eq!(number(arguments.get("pacSteps")), "17");

        let arguments = synthesized(
            "corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"pxfPeriod\":0.001,\"pxfHarmonics\":3.0,\
             \"pxfInputSources\":[\"V1\"],\"pxfStartFrequency\":300,\
             \"pxfStopFrequency\":1700,\"pxfPoints\":2.0,\"pxfSteps\":17.0}",
        );
        assert_eq!(number(arguments.get("pxfHarmonics")), "3");
        assert_eq!(number(arguments.get("pxfPoints")), "2");
        assert_eq!(number(arguments.get("pxfSteps")), "17");

        let arguments = synthesized(
            "corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"pnoisePeriod\":0.001,\"pnoiseHarmonics\":3.0,\
             \"pnoiseFreq\":10000,\"pnoiseInputSource\":\"V1\",\
             \"pnoiseConversionSideband\":-2.0,\"pnoiseSteps\":17.0}",
        );
        assert_eq!(number(arguments.get("pnoiseHarmonics")), "3");
        assert_eq!(number(arguments.get("pnoiseConversionSideband")), "-2");
        assert_eq!(number(arguments.get("pnoiseSteps")), "17");

        let arguments = synthesized(
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42.0,\
             \"samples\":2.0,\"variations\":[{\"parameter\":\"rval\",\
             \"uniform\":{\"low\":1000,\"high\":3000}}]}",
        );
        assert_eq!(number(arguments.get("seed")), "42");
        assert_eq!(number(arguments.get("samples")), "2");
    }

    /// Unknown nested fields are refused in the direct parsers'
    /// contexts, never dropped; an unknown field in either
    /// distribution of a both-distributions entry is refused too
    /// (the store's open-time validation pre-empts the both case in
    /// integrated flows, so no new both-selection behavior is added).
    #[test]
    fn nested_unknown_fields_refused_in_direct_contexts() {
        let reason = synthesis_error(
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\
             \"high\":3000},\"bogus\":1}]}",
        );
        assert_eq!(reason, "variation 0: unsupported field 'bogus'");

        let reason = synthesis_error(
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\
             \"high\":3000,\"bogus\":1}}]}",
        );
        assert_eq!(reason, "variation 0.uniform: unsupported field 'bogus'");

        let reason = synthesis_error(
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\
             \"stddev\":100,\"bogus\":1}}]}",
        );
        assert_eq!(reason, "variation 0.normal: unsupported field 'bogus'");

        let reason = synthesis_error(
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000},\
             \"normal\":{\"mean\":1000,\"stddev\":100,\"bogus\":1}}]}",
        );
        assert_eq!(reason, "variation 0.normal: unsupported field 'bogus'");

        let reason = synthesis_error(
            "yield",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"spec\":{\"low\":0.25,\"high\":0.5,\"bogus\":1}}",
        );
        assert_eq!(reason, "spec: unsupported field 'bogus'");

        let reason = synthesis_error(
            "optimize",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"bogus\":1}]}",
        );
        assert_eq!(reason, "parameter 0: unsupported field 'bogus'");
    }
}
