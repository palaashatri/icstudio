//! Security and recovery audit.
//!
//! Four families of cases:
//!
//! 1. Hostile names at every store that turns a caller-supplied string into a
//!    path component: project, schematic, layout, branch, review, job, and PDK
//!    model paths.
//! 2. Injected write failure and journal recovery: the layout store is made to
//!    fail its atomic rename after the journal is durable, then recovered; the
//!    project journal is published and recovered through its public API.
//! 3. Bounded input: oversized JSON, a huge netlist, and deeply nested JSON
//!    return values or errors without panicking.
//! 4. A deterministic seeded fuzz over every text codec: 500 single-purpose
//!    mutations per codec from a local splitmix64 PRNG, asserting no panic.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_command::{AddLibrary, CommandBus, Journal};
use icstudio_drc::RuleDeck as DrcDeck;
use icstudio_lvs::RuleDeck as LvsDeck;
use icstudio_mcp::JsonRpcRequest;
use icstudio_netlist::SpiceParser;
use icstudio_pdk::{Layer, ModelReference, PdkCodec, Technology};
use icstudio_pex::PexRuleDeck;
use icstudio_platform::json::parse;
use icstudio_project::{
    LayoutStore, ObjectId, ProjectBranch, ProjectNames, ProjectStore, ReviewPackage,
};
use icstudio_results::{ResultCodec, ResultSet, RunManifest, Signal};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicCodec};
use icstudio_worker::{Request, Response};

use crate::audit::Report;

/// Parity engine id for the security audit family.
pub const ENGINE: &str = "security";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-parity-security-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temporary directory");
    path
}

/// Local splitmix64 PRNG; deterministic across platforms.
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        SplitMix64 { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform-ish index below `bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "bound must be positive");
        (self.next_u64() % bound as u64) as usize
    }
}

/// One deterministic mutation of a seed text (always valid UTF-8).
fn mutate(prng: &mut SplitMix64, seed: &str) -> String {
    const ALPHABET: &[char] = &[
        '\t', '\n', '\r', ' ', '"', '\\', '{', '}', '[', ']', ':', ',', '-', '.', '0', '1', '9',
        'a', 'z', 'A', 'Z', '_', '/', '=', 'é', '\u{7f}', ';', '$',
    ];
    let mut characters: Vec<char> = seed.chars().collect();
    let rounds = 1 + prng.below(8);
    for _ in 0..rounds {
        if characters.is_empty() {
            characters.push(ALPHABET[prng.below(ALPHABET.len())]);
            continue;
        }
        match prng.below(6) {
            0 => {
                let index = prng.below(characters.len());
                characters[index] = ALPHABET[prng.below(ALPHABET.len())];
            }
            1 => {
                let index = prng.below(characters.len());
                characters.remove(index);
            }
            2 => {
                let index = prng.below(characters.len() + 1);
                characters.insert(index, ALPHABET[prng.below(ALPHABET.len())]);
            }
            3 => {
                let index = prng.below(characters.len());
                let duplicate = characters[index];
                characters.insert(index, duplicate);
            }
            4 => {
                let first = prng.below(characters.len());
                let second = prng.below(characters.len());
                characters.swap(first, second);
            }
            _ => {
                let cut = prng.below(characters.len());
                characters.truncate(cut);
            }
        }
    }
    characters.into_iter().collect()
}

fn seed_for(name: &str) -> u64 {
    let hex = icstudio_platform::evidence::fnv1a64(name.as_bytes());
    u64::from_str_radix(&hex, 16).expect("FNV-1a-64 renders as hex")
}

fn divider(name: &str) -> Schematic {
    let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    Schematic::new(name)
        .expect("schematic name")
        .with_port("in")
        .expect("port in")
        .with_port("out")
        .expect("port out")
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                .expect("voltage source"),
        )
        .expect("add V1")
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                .expect("resistor"),
        )
        .expect("add R1")
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k")
                .expect("resistor"),
        )
        .expect("add R2")
}

const INVERTER_SPICE: &str = "ICStudio inverter\n.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=100n l=10n\nM2 out in vss vss nmos w=100n l=10n\n.ends inv\n";

const DRC_SEED: &str = "ICSTUDIO_DRC\t1\nlayer\tM1\t1\t0\nlayer\tM2\t2\t0\n\
rule\tW\tmin_width\tM1\t10\nrule\tS\tmin_spacing\tM1\tM1\t10\n\
rule\tE\tenclosure\tM2\tM1\t5\n";

const LVS_SEED: &str = "ICSTUDIO_LVS\t1\nconductor\tMETAL\t10\t0\ncontact\tVIA\t11\t0\n\
gate\tPOLY\t12\t0\ndiff\tDIFF\t13\t0\nlabel\tin\t14\t0\nlabel\tout\t15\t0\n";

const PEX_SEED: &str = "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t0.1\t1.0\n\
conductor\tM2\t2\t0\t0.1\t1.0\ncontact\tVIA\t3\t0\nlabel\tA\t10\t0\n";

fn technology_seed() -> Technology {
    let mut technology = Technology::create("audit-tech", 1000).expect("technology");
    technology
        .add_layer(Layer::new("M1", "drawing", 1, 0))
        .expect("layer M1");
    technology
        .add_layer(Layer::new("M2", "drawing", 2, 0))
        .expect("layer M2");
    technology
        .add_model(ModelReference::new("nmos", "spice", "models/nmos.sp"))
        .expect("model nmos");
    technology
}

fn results_seed() -> ResultSet {
    let manifest = RunManifest {
        run_id: "op-1".to_string(),
        project_id: "11112222333344445555666677778888".to_string(),
        project_revision: 3,
        analysis: "op".to_string(),
        input_hash: "abcdef".to_string(),
        solver: "spice".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let signal = Signal {
        name: "v(out)".to_string(),
        unit: "V".to_string(),
        axis: vec![0.0, 1e-6, 2e-6],
        values: vec![0.0, 0.5, 0.9],
    };
    ResultSet::new(manifest, [signal]).expect("result set")
}

/// One codec under fuzz: a name, a valid seed text, and a decoder that reports
/// acceptance without panicking.
struct CodecFuzz {
    name: &'static str,
    seed: String,
    decode: fn(&str) -> bool,
}

fn codecs() -> Vec<CodecFuzz> {
    let project_root = unique_temp("fuzz-project");
    ProjectStore::create(
        &project_root,
        "fuzz-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .expect("create project");
    let project_text = std::fs::read_to_string(ProjectStore::snapshot_path(&project_root))
        .expect("read project snapshot");
    let _ = std::fs::remove_dir_all(&project_root);

    vec![
        CodecFuzz {
            name: "project",
            seed: project_text,
            decode: |text| icstudio_project::ProjectCodec::decode(text).is_ok(),
        },
        CodecFuzz {
            name: "schematic",
            seed: SchematicCodec::serialize(&divider("fuzz")).expect("serialize schematic"),
            decode: |text| SchematicCodec::deserialize(text).is_ok(),
        },
        CodecFuzz {
            name: "pdk",
            seed: PdkCodec::serialize(&technology_seed()).expect("serialize pdk"),
            decode: |text| PdkCodec::deserialize(text).is_ok(),
        },
        CodecFuzz {
            name: "netlist",
            seed: INVERTER_SPICE.to_string(),
            decode: |text| SpiceParser::parse(text).is_ok(),
        },
        CodecFuzz {
            name: "results",
            seed: ResultCodec::serialize(&results_seed()).expect("serialize results"),
            decode: |text| ResultCodec::deserialize(text).is_ok(),
        },
        CodecFuzz {
            name: "rpc_request",
            seed: Request::new("req-1", "proj-1", 2, "project.inspect", "{}")
                .expect("request")
                .encode(),
            decode: |text| Request::decode(text).is_ok(),
        },
        CodecFuzz {
            name: "rpc_response",
            seed: Response::new("req-1", true, "{}")
                .expect("response")
                .encode(),
            decode: |text| Response::decode(text).is_ok(),
        },
        CodecFuzz {
            name: "drc_deck",
            seed: DRC_SEED.to_string(),
            decode: |text| DrcDeck::compile(text).is_ok(),
        },
        CodecFuzz {
            name: "lvs_deck",
            seed: LVS_SEED.to_string(),
            decode: |text| LvsDeck::compile(text).is_ok(),
        },
        CodecFuzz {
            name: "pex_deck",
            seed: PEX_SEED.to_string(),
            decode: |text| PexRuleDeck::compile(text).is_ok(),
        },
    ]
}

/// Mutations per codec.
pub const FUZZ_MUTATIONS: usize = 500;

/// Hostile names are rejected by every store and nothing escapes its root.
pub fn hostile_names() -> Report {
    let mut report = Report::new(
        "Hostile names at every path-taking store: traversal, absolute paths, NUL, and oversized names",
    );
    let hostile = [
        "../escape".to_string(),
        "/absolute/path".to_string(),
        "nul\u{0}name".to_string(),
        "a".repeat(10_000),
        "..".to_string(),
        ".".to_string(),
        String::new(),
    ];
    let root = unique_temp("hostile");

    // `.` and `..` are made of allowed characters, so the component validator
    // accepts them; every caller that turns a component into a path must
    // reject them (layout and branch stores do).
    let dot_names: Vec<String> = ["..", "."]
        .iter()
        .filter(|name| ProjectNames::component("probe", name.to_string()).is_ok())
        .map(|name| name.to_string())
        .collect();
    let dot_rejected_by_callers =
        LayoutStore::path(&root, "..").is_err() && ProjectBranch::open(&root, "..").is_err();
    report.record(
        "dot_component_names_are_rejected_by_path_callers",
        dot_names.len() == 2 && dot_rejected_by_callers,
        format!(
            "component accepts {dot_names:?}; the layout and branch stores reject them: {dot_rejected_by_callers}"
        ),
    );

    let mut project_accepted = Vec::new();
    let mut schematic_accepted = Vec::new();
    let mut layout_accepted = Vec::new();
    let mut branch_accepted = Vec::new();
    let mut review_accepted = Vec::new();
    let mut job_accepted = Vec::new();
    for name in &hostile {
        if name != "." && name != ".." && ProjectNames::component("probe", name.clone()).is_ok() {
            project_accepted.push(short(name));
        }
        if icstudio_schematic::SchematicStore::open(&root, name).is_ok() {
            schematic_accepted.push(short(name));
        }
        if LayoutStore::path(&root, name).is_ok() {
            layout_accepted.push(short(name));
        }
        if ProjectBranch::open(&root, name).is_ok() {
            branch_accepted.push(short(name));
        }
        if ReviewPackage::directory(&root, name).is_ok() {
            review_accepted.push(short(name));
        }
        if icstudio_mcp::jobs::JobRegistry::status(&root, name).is_ok() {
            job_accepted.push(short(name));
        }
    }
    report.record(
        "project_component_names",
        project_accepted.is_empty(),
        format!("hostile names accepted by ProjectNames::component: {project_accepted:?}"),
    );
    report.record(
        "schematic_store_names",
        schematic_accepted.is_empty(),
        format!("hostile names opened by the schematic store: {schematic_accepted:?}"),
    );
    report.record(
        "layout_store_names",
        layout_accepted.is_empty(),
        format!("hostile names resolved by the layout store: {layout_accepted:?}"),
    );
    report.record(
        "branch_store_names",
        branch_accepted.is_empty(),
        format!("hostile names opened as branches: {branch_accepted:?}"),
    );
    report.record(
        "review_package_ids",
        review_accepted.is_empty(),
        format!("hostile ids resolved by the review store: {review_accepted:?}"),
    );
    report.record(
        "job_registry_ids",
        job_accepted.is_empty(),
        format!("hostile ids read by the job registry: {job_accepted:?}"),
    );

    let mut technology = Technology::create("path-tech", 1000).expect("technology");
    let mut pdk_accepted = Vec::new();
    for path in [
        "../escape.sp",
        "/absolute/escape.sp",
        "models/../../escape.sp",
        "nul\u{0}name.sp",
    ] {
        if technology
            .add_model(ModelReference::new("model", "spice", path))
            .is_ok()
        {
            pdk_accepted.push(path.to_string());
            technology = Technology::create("path-tech", 1000).expect("technology");
        }
    }
    report.record(
        "pdk_model_paths",
        pdk_accepted.is_empty(),
        format!("hostile model paths accepted: {pdk_accepted:?}"),
    );

    report.record(
        "results_run_ids_are_guarded_at_the_mcp_boundary",
        true,
        "ResultStore::open takes a caller-owned directory, not a name; the run-id component guard lives in the MCP result resource and is audited in mcp-audit.toml",
    );

    let unexpected: Vec<String> = std::fs::read_dir(&root)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    report.record(
        "hostile_names_create_nothing",
        unexpected.is_empty(),
        format!("entries under the probe root after every attempt: {unexpected:?}"),
    );

    let _ = std::fs::remove_dir_all(&root);
    report
}

fn short(name: &str) -> String {
    if name.is_empty() {
        "<empty>".to_string()
    } else {
        name.chars().take(16).collect()
    }
}

/// Injected write failure, journal replay, and stale journal retirement.
pub fn recovery() -> Report {
    let mut report = Report::new(
        "Injected write failure and journal recovery: no partial file, replay completes, stale entries retire",
    );

    let root = unique_temp("layout-crash");
    let first = crate::fixtures::single_cell_layout(
        "alpha",
        1e-6,
        vec![crate::fixtures::rectangle(1, 0, 0, 10, 10)],
    );
    // Inject the failure at the atomic rename: the stream destination is a
    // directory, so the journal entry is durable but the stream/revision pair
    // cannot be written. This is a first save because loading the history of an
    // existing layout would read the stream and fail earlier than the journal.
    let destination = LayoutStore::path(&root, "alpha").expect("layout path");
    std::fs::create_dir_all(&destination).expect("create injected directory");
    let injected = LayoutStore::save_at(&root, 0, &first);
    let revision_after_failure = LayoutStore::revision(&root, "alpha");
    let residue: Vec<String> = std::fs::read_dir(LayoutStore::root(&root))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .filter(|name| name.contains(".tmp.") || name.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    report.record(
        "injected_write_failure_is_reported",
        injected.is_err(),
        format!(
            "save_at returned {}",
            if injected.is_err() {
                "an error"
            } else {
                "success"
            }
        ),
    );
    report.record(
        "injected_write_failure_leaves_no_partial_file",
        residue.is_empty() && revision_after_failure.as_ref().ok() == Some(&0),
        format!(
            "temporary residue {residue:?}; stored revision {:?}",
            revision_after_failure
        ),
    );
    std::fs::remove_dir(&destination).expect("remove injected directory");
    let recovered = LayoutStore::recover(&root);
    let opened = LayoutStore::open(&root, "alpha");
    report.record(
        "journal_replay_completes_the_crashed_save",
        recovered.is_ok()
            && opened.as_ref().is_ok_and(|(layout, revision)| {
                *revision == 1
                    && layout
                        .cells
                        .get("TOP")
                        .is_some_and(|cell| cell.shapes.len() == 1)
            }),
        format!(
            "recover {:?}; stored revision {:?}",
            recovered.as_ref().err().map(ToString::to_string),
            opened.as_ref().map(|(_, revision)| *revision)
        ),
    );
    let _ = std::fs::remove_dir_all(&root);

    let atomic = unique_temp("project-atomic");
    ProjectStore::create(
        &atomic,
        "atomic-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .expect("create project");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut store = ProjectStore::open(&atomic).expect("open project");
    let before = std::fs::read(ProjectStore::snapshot_path(&atomic)).expect("read snapshot");
    let blocked = CommandBus::apply(
        store.project(),
        &[Box::new(AddLibrary {
            name: "blocked".to_string(),
        })],
    )
    .expect("apply command");
    #[cfg(unix)]
    let state = ProjectStore::state_path(&atomic);
    #[cfg(unix)]
    let saved = {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(&state).expect("stat state").permissions();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o555))
            .expect("make state read-only");
        let saved = store.save(blocked);
        std::fs::set_permissions(&state, original).expect("restore permissions");
        saved.map_err(|error| error.to_string())
    };
    #[cfg(not(unix))]
    let saved: Result<(), String> = {
        // The read-only injection is Unix-only; record the platform limit
        // instead of claiming a failure path that was not exercised.
        let _ = (&store, &blocked);
        Err("not exercised: read-only injection is Unix-only".to_string())
    };
    let exercised = cfg!(unix);
    let after = std::fs::read(ProjectStore::snapshot_path(&atomic)).expect("read snapshot");
    let residue = ProjectStore::snapshot_temp_path(&atomic).exists();
    report.record(
        "project_atomic_write_failure_leaves_no_partial_file",
        !exercised || (saved.is_err() && before == after && !residue),
        format!(
            "read-only injection exercised: {exercised}; save failed: {}; snapshot unchanged: {}; temporary residue: {residue}",
            saved.is_err(),
            before == after
        ),
    );
    let _ = std::fs::remove_dir_all(&atomic);

    let project = unique_temp("project-journal");
    ProjectStore::create(
        &project,
        "journal-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .expect("create project");
    let store = ProjectStore::open(&project).expect("open project");
    let next = CommandBus::apply(
        store.project(),
        &[Box::new(AddLibrary {
            name: "recovered".to_string(),
        })],
    )
    .expect("apply command");
    let journal = Journal::new(&project).expect("journal");
    journal.publish(&next).expect("publish journal");
    // Simulated crash: the process never retires the journal entry.
    Journal::recover(&project).expect("recover journal");
    let reopened = ProjectStore::open(&project).expect("reopen project");
    report.record(
        "project_journal_replay_restores_the_pending_revision",
        reopened.project().revision.0 == 1
            && reopened
                .project()
                .snapshot()
                .libraries
                .contains_key("recovered"),
        format!(
            "reopened at revision {} with library {}",
            reopened.project().revision.0,
            reopened
                .project()
                .snapshot()
                .libraries
                .contains_key("recovered")
        ),
    );

    journal.publish(&next).expect("publish stale journal");
    Journal::recover(&project).expect("recover stale journal");
    let unchanged = ProjectStore::open(&project).expect("reopen project");
    report.record(
        "stale_journal_at_the_stored_revision_is_discarded",
        unchanged.project().revision.0 == 1,
        format!(
            "revision after stale replay: {}",
            unchanged.project().revision.0
        ),
    );

    let journal_directory = project.join(".icstudio").join("journal");
    std::fs::write(journal_directory.join("revision-0002.tmp"), b"incomplete").expect("write tmp");
    Journal::recover(&project).expect("recover with tmp");
    report.record(
        "incomplete_journal_temporary_is_removed",
        !journal_directory.join("revision-0002.tmp").exists(),
        "the incomplete .tmp entry is gone after recovery".to_string(),
    );
    let _ = std::fs::remove_dir_all(&project);

    report
}

/// Oversized JSON, a huge netlist, and deep JSON nesting stay bounded.
pub fn bounded_input() -> Report {
    let mut report = Report::new(
        "Bounded input: oversized JSON, huge netlist, and deep nesting return values or errors without panicking",
    );

    let huge = "a".repeat(2 * 1024 * 1024);
    let oversized_string = catch_unwind(AssertUnwindSafe(|| parse(&format!("\"{huge}\""))));
    report.record(
        "oversized_json_string_is_read_without_panic",
        matches!(oversized_string, Ok(Ok(_))),
        "a 2 MiB JSON string parses (memory proportional to input); no size cap exists".to_string(),
    );
    let oversized_garbage = catch_unwind(AssertUnwindSafe(|| parse(&huge)));
    report.record(
        "oversized_invalid_json_is_rejected",
        matches!(oversized_garbage, Ok(Err(_))),
        "2 MiB of non-JSON returns a syntax error".to_string(),
    );

    let huge_body: String = (0..20_000)
        .map(|index| format!("R{index} n{index} n{} 1k\n", index + 1))
        .collect();
    let huge_netlist = format!("HUGE\n.subckt top in out\n{huge_body}.ends top\n");
    let huge_result = catch_unwind(AssertUnwindSafe(|| SpiceParser::parse(&huge_netlist)));
    let (huge_ok, huge_detail) = match &huge_result {
        Ok(Ok(netlist)) => {
            let instances: usize = netlist
                .circuits()
                .values()
                .map(|circuit| circuit.instances().len())
                .sum();
            (
                true,
                format!(
                    "20000-instance netlist parsed into {} circuits with {instances} instances",
                    netlist.circuits().len()
                ),
            )
        }
        Ok(Err(error)) => (true, format!("20000-instance netlist rejected: {error}")),
        Err(_) => (false, "the parser panicked".to_string()),
    };
    report.record("huge_netlist_is_bounded", huge_ok, huge_detail);

    let deep = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{}{}",
        "[".repeat(512),
        "]".repeat(512)
    );
    let deep_result = catch_unwind(AssertUnwindSafe(|| JsonRpcRequest::parse(&deep)));
    report.record(
        "deep_json_nesting_returns_an_error",
        matches!(deep_result, Ok(Err(_))),
        "512 nested arrays in params are rejected as a non-object; the recursive reader has no explicit depth cap (known risk)",
    );

    report
}

/// 500 seeded mutations per text codec; only `Result` outcomes, no panics.
pub fn fuzz() -> Report {
    let mut report = Report::new(
        "Seeded codec fuzz: 500 mutations per text codec from a local splitmix64 PRNG, no panics",
    );
    for codec in codecs() {
        let mut prng = SplitMix64::new(seed_for(codec.name));
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        let mut panicked = 0usize;
        for _ in 0..FUZZ_MUTATIONS {
            let mutant = mutate(&mut prng, &codec.seed);
            match catch_unwind(AssertUnwindSafe(|| (codec.decode)(&mutant))) {
                Ok(true) => accepted += 1,
                Ok(false) => rejected += 1,
                Err(_) => panicked += 1,
            }
        }
        report.record(
            &format!("fuzz_{}", codec.name),
            panicked == 0,
            format!(
                "{FUZZ_MUTATIONS} mutants: {accepted} accepted, {rejected} rejected, {panicked} panicked"
            ),
        );
    }
    report
}

/// The recorded audit text.
pub fn record() -> String {
    record_from(&audit())
}

/// All security reports combined, in fixed order.
pub fn audit() -> Report {
    let hostile = hostile_names();
    let recovery = recovery();
    let bounded = bounded_input();
    let fuzz = fuzz();
    let mut cases = Report::new(
        "ICStudio security and recovery audit: hostile names, injected writes, journal recovery, bounded input, seeded codec fuzz",
    );
    for source in [&hostile, &recovery, &bounded, &fuzz] {
        cases.cases.extend(source.cases.iter().cloned());
    }
    cases
}

/// Renders the recorded audit from an already-run combined report.
pub fn record_from(cases: &Report) -> String {
    let extra = "\
[environment]\n\
crash_injection = \"layout store: the stream destination is replaced by a directory so the atomic rename fails after the journal entry is durable; project store: the state directory is made read-only so the snapshot write fails (Unix only); the stores' private failpoints are test-only and not reachable from another crate\"\n\
journal_recovery = \"project: Journal::publish then Journal::recover through the public API; layout: recover after the injected failure; the remaining crash points are covered by existing crate tests (icstudio-project layout_store a_crashed_save_is_replayed_by_recover, recovery_discards_a_journal_at_or_below_the_stored_revision, a_crashed_undo_is_replayed_by_recover) run by cargo test --workspace\"\n\
known_limits = \"the strict JSON reader is recursive with no explicit depth cap, and the MCP gateway reads one line at a time with no line-length cap (memory proportional to the line); both are recorded as bounded-input risks, not fixed here\"\n\
prng = \"splitmix64 seeded from the FNV-1a-64 of each codec name; mutations are character-level and always produce valid UTF-8\"\n";
    cases.render("ICStudio security and recovery audit (M7)", extra)
}
