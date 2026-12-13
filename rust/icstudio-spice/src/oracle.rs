//! Optional, process-isolated ngspice and Xyce oracle adapters.
//!
//! External engines are corroboration only. The native simulator in this
//! crate remains authoritative (constitution §15.3 and §26): an oracle result
//! never replaces a native result, it only cross-checks it, and a missing
//! binary is a skip rather than a failure.
//!
//! Process isolation: decks are written into a private temporary directory,
//! the engine is spawned directly (never through a shell) with piped stdio, a
//! scrubbed environment and the temporary directory as its working directory,
//! and the directory is removed afterwards. Engines are located through
//! `NGSPICE_BIN`/`XYCE_BIN` or a manual `PATH` search.
//!
//! # Bounds
//!
//! - Operating point only: decks carry DC source values (transient
//!   waveforms are ignored) and [`run_operating_point`] parses operating-
//!   point node voltages; this is corroboration, never a corner run.
//! - No oracle card exists for the clean-room BSIM4 subset or for
//!   Verilog-A instances: decks containing either are refused by name
//!   rather than silently approximated.
//! - Card temperature coefficients are unrepresented: no `KT1`/`UTE`
//!   (Level-1) or `XTI` (diode) card parameter is emitted, because the
//!   native subset laws behind those fields differ from the full SPICE
//!   laws an external engine would apply to the same spelling. A circuit
//!   temperature instead travels as one deck-global temperature line
//!   (see [`Circuit::to_spice_deck`]) and each engine applies its own
//!   laws; that is a deliberate, documented divergence from the native
//!   temperature-aware evaluators, not an equivalence claim.
//! - The recorded M1 conformance corpus is M1 evidence, not corner
//!   evidence: it says nothing about temperature or supply corners, and
//!   nothing here promotes an oracle cross-check at one temperature to
//!   corner evidence.
//! - A supply override reaches a deck only as a caller-side circuit
//!   mutation ([`Circuit::set_named_source_dc`]) applied before deck
//!   generation, so the overridden DC value is simply the element value
//!   in the deck. [`OracleReport`] deliberately carries no supply echo:
//!   which source was overridden (versus natively carrying that value)
//!   is caller intent the report cannot recover from the circuit, and
//!   echoing a guessed rail would be fabrication. The circuit
//!   temperature, by contrast, is a circuit property
//!   ([`Circuit::temperature_k`]) and is echoed faithfully.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{Circuit, Element, MosfetKind, SimError};

/// How long an oracle process may run before it is killed.
const ORACLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Deck file name inside the private working directory.
const DECK_FILE: &str = "oracle.sp";

/// File `wrdata` writes for the ngspice adapter.
const NGSPICE_DATA_FILE: &str = "icstudio_oracle.dat";

/// Analysis used when the caller passes an empty string.
const DEFAULT_ANALYSIS: &str = ".op";

/// External SPICE engine that can be used as a corroborating oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OracleEngine {
    Ngspice,
    Xyce,
}

impl OracleEngine {
    /// Lower-case engine name used in decks, reports and skip messages.
    pub fn name(self) -> &'static str {
        match self {
            OracleEngine::Ngspice => "ngspice",
            OracleEngine::Xyce => "Xyce",
        }
    }

    /// Environment variable that overrides binary discovery.
    pub fn binary_env(self) -> &'static str {
        match self {
            OracleEngine::Ngspice => "NGSPICE_BIN",
            OracleEngine::Xyce => "XYCE_BIN",
        }
    }

    /// Executable name looked up on `PATH`.
    fn binary_name(self) -> &'static str {
        match self {
            OracleEngine::Ngspice => "ngspice",
            OracleEngine::Xyce => "Xyce",
        }
    }
}

/// Locates an engine binary: `NGSPICE_BIN`/`XYCE_BIN` first, then `PATH`.
///
/// A non-empty environment override is returned verbatim (a broken override is
/// reported by [`available`] instead of silently falling back). The `PATH`
/// search is manual: no shell and no `which` process.
pub fn find_binary(engine: OracleEngine) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os(engine.binary_env())
        && !override_path.is_empty()
    {
        return Some(PathBuf::from(override_path));
    }
    let path = std::env::var_os("PATH")?;
    search_path(engine.binary_name(), &path)
}

/// Manual `PATH` search for an executable file.
fn search_path(binary: &str, path: &OsString) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|directory| !directory.as_os_str().is_empty())
        .map(|directory| directory.join(binary))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// Whether an engine binary is installed and answers its version probe.
///
/// ngspice is probed with `--version`, Xyce with `-v`. The process is spawned
/// without a timeout (a version probe is expected to exit immediately) and
/// must exit successfully.
pub fn available(engine: OracleEngine) -> bool {
    match find_binary(engine) {
        Some(binary) => probe(&binary, engine),
        None => false,
    }
}

fn probe(binary: &Path, engine: OracleEngine) -> bool {
    let mut command = Command::new(binary);
    match engine {
        OracleEngine::Ngspice => {
            command.arg("--version");
        }
        OracleEngine::Xyce => {
            command.arg("-v");
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Operating-point node voltages produced by an external engine.
#[derive(Debug, Clone, PartialEq)]
pub struct OracleReport {
    pub engine: OracleEngine,
    /// Keyed by the circuit's own node names (not the sanitised SPICE names).
    pub node_voltages: BTreeMap<String, f64>,
    /// The circuit temperature (kelvin) the oracle deck ran at, copied
    /// from [`Circuit::temperature_k`] when the report was built: `Some`
    /// exactly when the deck carried a deck-global temperature line, and
    /// `None` (the engine default) otherwise. There is deliberately no
    /// supply field (see the module-level bounds).
    pub temperature_k: Option<f64>,
}

/// Sanitises every circuit node into a valid, unique SPICE identifier.
///
/// The mapping is deterministic and keeps the circuit's node order: ground
/// (index 0) is always `0`; other names keep ASCII alphanumerics and `_`, every
/// other character becomes `_`, a leading digit is prefixed with `n`, and
/// case-insensitive duplicates get a `_<n>` suffix.
pub fn sanitized_node_names(circuit: &Circuit) -> Vec<String> {
    let mut used: BTreeSet<String> = BTreeSet::new();
    used.insert("0".to_string());
    let mut names = Vec::with_capacity(circuit.node_names().len());
    for (index, raw) in circuit.node_names().iter().enumerate() {
        if index == 0 {
            names.push("0".to_string());
            continue;
        }
        let base = sanitize_identifier(raw, index);
        let mut candidate = base.clone();
        let mut suffix = 1;
        while !used.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        names.push(candidate);
    }
    names
}

/// Turns arbitrary text into a SPICE-safe identifier fragment.
fn sanitize_identifier(raw: &str, fallback_index: usize) -> String {
    let mut sanitized = String::with_capacity(raw.len().max(2));
    for character in raw.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            sanitized.push(character);
        } else {
            sanitized.push('_');
        }
    }
    if sanitized.is_empty() {
        sanitized = format!("n{fallback_index}");
    }
    if sanitized.as_bytes()[0].is_ascii_digit() {
        sanitized.insert(0, 'n');
    }
    sanitized
}

/// Allocates unique element names, forcing the SPICE device letter.
#[derive(Default)]
struct NameAllocator {
    used: BTreeSet<String>,
}

impl NameAllocator {
    fn allocate(&mut self, prefix: char, raw: &str, fallback_index: usize) -> String {
        let base = sanitize_identifier(raw, fallback_index);
        let base = if base
            .chars()
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case(&prefix))
        {
            base
        } else {
            format!("{prefix}{base}")
        };
        let mut candidate = base.clone();
        let mut suffix = 1;
        while !self.used.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        candidate
    }
}

/// Exact, SPICE-compatible decimal representation (shortest round-trip form).
fn spice_number(value: f64) -> String {
    format!("{value:e}")
}

fn finite(label: &str, value: f64) -> Result<f64, SimError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(SimError(format!("{label} must be finite, got {value}")))
    }
}

fn positive(label: &str, value: f64) -> Result<f64, SimError> {
    let value = finite(label, value)?;
    if value > 0.0 {
        Ok(value)
    } else {
        Err(SimError(format!("{label} must be positive, got {value}")))
    }
}

impl Circuit {
    /// Emits a complete SPICE deck for an external oracle.
    ///
    /// `analysis` is emitted verbatim as the analysis card(s) (`".op"` when
    /// empty). The trailing output block targets the operating point: ngspice
    /// gets a `.control` block with `op`, `wrdata <file> all` and an explicit
    /// `print v(<node>)` for every non-ground node;
    /// Xyce gets `.print dc v(<node>)` for every non-ground node. Only DC
    /// source values are emitted (transient waveforms are ignored), so this
    /// deck is meant for operating-point (and simple DC) corroboration.
    ///
    /// Temperature: when [`Circuit::temperature_k`] is `Some(t)`, exactly
    /// one deck-global temperature line is emitted, converted to Celsius
    /// because both engines document their deck temperature in Celsius:
    /// ngspice gets `.temp <celsius>` (ngspice manual §2.14 `.TEMP`, and
    /// §1.3.2/§11.1.1 for the equivalent `.options temp=` form) and Xyce
    /// gets `.OPTIONS DEVICE TEMP=<celsius>` (Xyce Reference Guide,
    /// `.OPTIONS DEVICE` package table: `TEMP`, default 27.0 °C; a
    /// `.TEMP` line is explicitly not recognised by Xyce). No card-level
    /// `KT1`/`UTE`/`XTI` is emitted (see the module-level bounds). With
    /// no temperature set, nothing is emitted and the deck is
    /// byte-identical to the historical deck.
    pub fn to_spice_deck(&self, engine: OracleEngine, analysis: &str) -> Result<String, SimError> {
        let nodes = sanitized_node_names(self);
        let mut names = NameAllocator::default();
        let mut element_lines = Vec::with_capacity(self.elements().len());
        let mut model_cards = Vec::new();
        for (index, element) in self.elements().iter().enumerate() {
            let (line, model) = element_line(index, element, &nodes, &mut names)?;
            element_lines.push(line);
            if let Some(model) = model {
                model_cards.push(model);
            }
        }

        let mut deck = String::new();
        let _ = writeln!(deck, "* ICStudio oracle deck ({})", engine.name());
        for line in element_lines {
            let _ = writeln!(deck, "{line}");
        }
        for card in model_cards {
            let _ = writeln!(deck, "{card}");
        }
        // One deck-global temperature line, iff a circuit temperature is
        // set (kelvin here, Celsius in the engines; see the doc above for
        // the verified spellings and citations). Absent: no line, so
        // legacy decks stay byte-identical.
        if let Some(temperature_k) = self.temperature_k() {
            let celsius = spice_number(temperature_k - 273.15);
            match engine {
                OracleEngine::Ngspice => {
                    let _ = writeln!(deck, ".temp {celsius}");
                }
                OracleEngine::Xyce => {
                    let _ = writeln!(deck, ".OPTIONS DEVICE TEMP={celsius}");
                }
            }
        }
        let analysis = analysis.trim();
        let analysis = if analysis.is_empty() {
            DEFAULT_ANALYSIS
        } else {
            analysis
        };
        for line in analysis.lines() {
            let line = line.trim();
            if !line.is_empty() {
                let _ = writeln!(deck, "{line}");
            }
        }
        match engine {
            OracleEngine::Ngspice => {
                let _ = writeln!(deck, ".control");
                let _ = writeln!(deck, "op");
                let _ = writeln!(deck, "wrdata {NGSPICE_DATA_FILE} all");
                let print = nodes
                    .iter()
                    .skip(1)
                    .map(|node| format!("v({node})"))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !print.is_empty() {
                    let _ = writeln!(deck, "print {print}");
                }
                let _ = writeln!(deck, ".endc");
            }
            OracleEngine::Xyce => {
                let print = nodes
                    .iter()
                    .skip(1)
                    .map(|node| format!("v({node})"))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !print.is_empty() {
                    let _ = writeln!(deck, ".print dc {print}");
                }
            }
        }
        let _ = writeln!(deck, ".end");
        Ok(deck)
    }
}

/// One element line plus its optional model card.
fn element_line(
    index: usize,
    element: &Element,
    nodes: &[String],
    names: &mut NameAllocator,
) -> Result<(String, Option<String>), SimError> {
    let node = |node_index: usize| -> Result<&str, SimError> {
        nodes.get(node_index).map(String::as_str).ok_or_else(|| {
            SimError(format!(
                "element '{}' references unknown node {node_index}",
                element.name()
            ))
        })
    };
    match element {
        Element::Resistor {
            name,
            a,
            b,
            resistance,
        } => {
            let resistance = positive("resistance", *resistance)?;
            Ok((
                format!(
                    "{} {} {} {}",
                    names.allocate('R', name, index),
                    node(*a)?,
                    node(*b)?,
                    spice_number(resistance)
                ),
                None,
            ))
        }
        Element::Capacitor {
            name,
            a,
            b,
            capacitance,
        } => {
            let capacitance = positive("capacitance", *capacitance)?;
            Ok((
                format!(
                    "{} {} {} {}",
                    names.allocate('C', name, index),
                    node(*a)?,
                    node(*b)?,
                    spice_number(capacitance)
                ),
                None,
            ))
        }
        Element::Inductor {
            name,
            a,
            b,
            inductance,
        } => {
            let inductance = positive("inductance", *inductance)?;
            Ok((
                format!(
                    "{} {} {} {}",
                    names.allocate('L', name, index),
                    node(*a)?,
                    node(*b)?,
                    spice_number(inductance)
                ),
                None,
            ))
        }
        Element::VoltageSource {
            name,
            positive,
            negative,
            dc,
            ac,
            ..
        } => {
            let dc = finite("voltage source value", *dc)?;
            let mut line = format!(
                "{} {} {} dc {}",
                names.allocate('V', name, index),
                node(*positive)?,
                node(*negative)?,
                spice_number(dc)
            );
            if *ac != crate::Complex::ZERO {
                let _ = write!(
                    line,
                    " ac {} {}",
                    spice_number(ac.magnitude()),
                    spice_number(ac.phase().to_degrees())
                );
            }
            Ok((line, None))
        }
        Element::CurrentSource {
            name,
            positive,
            negative,
            dc,
            ac,
            ..
        } => {
            let dc = finite("current source value", *dc)?;
            // The native engine injects `dc` into `positive`; SPICE injects
            // into the second node, so the terminals are swapped here.
            let mut line = format!(
                "{} {} {} dc {}",
                names.allocate('I', name, index),
                node(*negative)?,
                node(*positive)?,
                spice_number(dc)
            );
            if *ac != crate::Complex::ZERO {
                let _ = write!(
                    line,
                    " ac {} {}",
                    spice_number(ac.magnitude()),
                    spice_number(ac.phase().to_degrees())
                );
            }
            Ok((line, None))
        }
        Element::Diode {
            name,
            anode,
            cathode,
            model,
        } => {
            let model_name = format!("DMODEL{index}");
            let line = format!(
                "{} {} {} {model_name}",
                names.allocate('D', name, index),
                node(*anode)?,
                node(*cathode)?
            );
            // Completeness fields appended only when non-default, so
            // historical default cards export byte-identically.
            let mut extras = String::new();
            for (key, value) in [
                ("RS", model.rs),
                ("CJO", model.cjo),
                ("M", model.m),
                ("PB", model.pb),
                ("TT", model.tt),
                ("BV", model.bv),
                ("IBV", model.ibv),
            ] {
                if value != 0.0 {
                    extras.push_str(&format!(" {key}={}", spice_number(value)));
                }
            }
            let card = format!(
                ".model {model_name} D (IS={} N={}{extras})",
                spice_number(model.saturation_current),
                spice_number(model.emission)
            );
            // `thermal_voltage` is the engine temperature (kT/q), which has no
            // per-model card parameter: the oracle runs at its default TEMP.
            Ok((line, Some(card)))
        }
        Element::Mosfet {
            name,
            drain,
            gate,
            source,
            bulk,
            width,
            length,
            model,
        } => {
            let width = positive("MOSFET width", *width)?;
            let length = positive("MOSFET length", *length)?;
            let model_name = format!("MMODEL{index}");
            let line = format!(
                "{} {} {} {} {} {model_name} W={} L={}",
                names.allocate('M', name, index),
                node(*drain)?,
                node(*gate)?,
                node(*source)?,
                node(*bulk)?,
                spice_number(width),
                spice_number(length)
            );
            let (kind, vto) = match model.kind {
                MosfetKind::Nmos => ("NMOS", model.vto),
                // SPICE PMOS models use a negative threshold.
                MosfetKind::Pmos => ("PMOS", -model.vto),
            };
            let card = format!(
                ".model {model_name} {kind} (LEVEL=1 VTO={} KP={} LAMBDA={} GAMMA={} PHI={})",
                spice_number(vto),
                spice_number(model.kp),
                spice_number(model.lambda),
                spice_number(model.gamma),
                spice_number(model.phi)
            );
            Ok((line, Some(card)))
        }
        Element::Bsim4Mosfet { name, .. } => Err(SimError(format!(
            "element '{name}' uses the clean-room BSIM4 subset, which has no external SPICE oracle card"
        ))),
        Element::VerilogA { name, .. } => Err(SimError(format!(
            "element '{name}' is a Verilog-A module instance, which has no external SPICE oracle card"
        ))),
    }
}

/// A private temporary directory removed on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create(label: &str) -> Result<Self, SimError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-spice-{label}-{}-{nanos}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).map_err(|error| {
            SimError(format!(
                "failed to create oracle directory {}: {error}",
                path.display()
            ))
        })?;
        Ok(TempDir { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Runs an operating point on an external engine and returns its node voltages.
///
/// The deck is written to a unique temporary directory, the engine runs there
/// with piped stdio and a scrubbed environment, and the directory is removed on
/// every exit path. Engine failures (missing binary, spawn error, non-zero
/// exit, timeout, unparsable output) become [`SimError`]s carrying stderr
/// context; this function never panics on engine failure.
pub fn run_operating_point(
    circuit: &Circuit,
    engine: OracleEngine,
) -> Result<OracleReport, SimError> {
    let binary = find_binary(engine).ok_or_else(|| {
        SimError(format!(
            "{} oracle binary not found; install it or set {}",
            engine.name(),
            engine.binary_env()
        ))
    })?;
    let deck = circuit.to_spice_deck(engine, DEFAULT_ANALYSIS)?;
    let directory = TempDir::create("oracle")?;
    let deck_path = directory.path().join(DECK_FILE);
    std::fs::write(&deck_path, deck).map_err(|error| {
        SimError(format!(
            "failed to write oracle deck {}: {error}",
            deck_path.display()
        ))
    })?;

    let mut command = Command::new(&binary);
    match engine {
        OracleEngine::Ngspice => {
            command.arg("-b").arg(&deck_path);
        }
        OracleEngine::Xyce => {
            command.arg(&deck_path);
        }
    }
    command
        .current_dir(directory.path())
        .env_clear()
        .env("HOME", directory.path())
        .env("TMPDIR", directory.path())
        .env("LC_ALL", "C")
        .env("LANG", "C");

    let output = run_with_timeout(&mut command, ORACLE_TIMEOUT)?;
    if !output.status.success() {
        return Err(SimError(format!(
            "{} oracle failed with {}: {}",
            engine.name(),
            output.status,
            excerpt(&output.stderr)
        )));
    }

    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if engine == OracleEngine::Xyce {
        // Xyce writes .print data next to the deck (oracle.sp.prn) and the
        // detailed bias-point listing to oracle.sp.out.
        for extension in ["prn", "out"] {
            let path = directory.path().join(format!("{DECK_FILE}.{extension}"));
            if let Ok(extra) = std::fs::read_to_string(&path) {
                text.push('\n');
                text.push_str(&extra);
            }
        }
    }

    let parsed = parse_operating_point(engine, &text);
    let names = sanitized_node_names(circuit);
    let mut node_voltages = BTreeMap::new();
    for (node, value) in parsed {
        let lower = node.to_ascii_lowercase();
        let Some(index) = names
            .iter()
            .position(|name| name.to_ascii_lowercase() == lower)
        else {
            continue;
        };
        if let Some(original) = circuit.node_names().get(index) {
            node_voltages.insert(original.clone(), value);
        }
    }
    if node_voltages.is_empty() {
        return Err(SimError(format!(
            "{} oracle produced no recognisable node voltages: {}",
            engine.name(),
            excerpt(text.as_bytes())
        )));
    }
    Ok(OracleReport {
        engine,
        node_voltages,
        temperature_k: circuit.temperature_k(),
    })
}

/// Result of one bounded child process run.
struct CommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Spawns `command` with piped stdio and kills it after `timeout`.
fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<CommandOutput, SimError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| SimError(format!("failed to start oracle process: {error}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SimError("oracle process has no stdout pipe".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SimError("oracle process has no stderr pipe".to_string()))?;
    // Drain both pipes concurrently so a chatty engine cannot deadlock on a
    // full pipe buffer while we poll for exit.
    let stdout_reader = std::thread::spawn(move || read_all(stdout));
    let stderr_reader = std::thread::spawn(move || read_all(stderr));
    let status = wait_with_timeout(&mut child, timeout);
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(CommandOutput {
        status: status?,
        stdout,
        stderr,
    })
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, SimError> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SimError(format!(
                        "oracle process timed out after {} s",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SimError(format!(
                    "failed while waiting for oracle process: {error}"
                )));
            }
        }
    }
}

fn read_all(mut reader: impl Read) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer);
    buffer
}

/// Short, single-line excerpt of engine output for error messages.
fn excerpt(bytes: &[u8]) -> String {
    const LIMIT: usize = 600;
    let text = String::from_utf8_lossy(bytes);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= LIMIT {
        text
    } else {
        let mut short: String = text.chars().take(LIMIT).collect();
        short.push_str("...");
        short
    }
}

/// Extracts node voltages from raw engine output.
///
/// Recognises ngspice `v(<node>) = <value>` print lines, the `Node / Voltage`
/// tables printed by both engines, and Xyce `.prn` print tables. Keys keep the
/// engine's spelling of the node name; non-voltage vectors such as branch
/// currents are ignored.
pub fn parse_operating_point(engine: OracleEngine, output: &str) -> BTreeMap<String, f64> {
    let mut voltages = BTreeMap::new();
    match engine {
        OracleEngine::Ngspice => {
            parse_named_values(output, &mut voltages);
            parse_node_tables(output, &mut voltages);
        }
        OracleEngine::Xyce => {
            parse_print_table(output, &mut voltages);
            parse_node_tables(output, &mut voltages);
            parse_named_values(output, &mut voltages);
        }
    }
    voltages
}

/// Parses `v(<node>) = <value>` lines.
fn parse_named_values(output: &str, voltages: &mut BTreeMap<String, f64>) {
    for line in output.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("v(") {
            continue;
        }
        let Some(close) = lower.find(')') else {
            continue;
        };
        let name = trimmed[2..close].trim();
        let rest = trimmed[close + 1..].trim();
        let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
        if !name.is_empty()
            && let Some(value) = first_number(rest)
        {
            voltages.insert(name.to_string(), value);
        }
    }
}

fn first_number(text: &str) -> Option<f64> {
    text.split_whitespace()
        .next()?
        .trim_end_matches(',')
        .parse()
        .ok()
}

/// Parses `Node / Voltage` tables (one or more name/value pairs per line).
fn parse_node_tables(output: &str, voltages: &mut BTreeMap<String, f64>) {
    let mut in_table = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if !in_table {
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("node") && lower.contains("voltage") && !lower.starts_with("v(") {
                in_table = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            in_table = false;
            continue;
        }
        if trimmed
            .chars()
            .all(|character| character == '-' || character.is_whitespace())
        {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let mut index = 0;
        let mut parsed = false;
        while index + 1 < tokens.len() {
            if let Ok(value) = tokens[index + 1].parse::<f64>() {
                let name = strip_voltage_wrapper(tokens[index]);
                if !name.is_empty() {
                    voltages.insert(name.to_string(), value);
                }
                index += 2;
                parsed = true;
            } else {
                index += 1;
            }
        }
        if !parsed {
            in_table = false;
        }
    }
}

/// Parses Xyce `.prn` tables: a header with `Index`/`TIME` and `V(...)`
/// columns followed by numeric rows (the last row is the operating point).
fn parse_print_table(output: &str, voltages: &mut BTreeMap<String, f64>) {
    let mut columns: Option<Vec<String>> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        match &columns {
            None => {
                let has_voltage = tokens
                    .iter()
                    .any(|token| token.to_ascii_lowercase().starts_with("v("));
                let has_axis = tokens.iter().any(|token| {
                    let lower = token.to_ascii_lowercase();
                    lower == "index" || lower == "time"
                });
                if has_voltage && has_axis {
                    columns = Some(tokens.iter().map(|token| (*token).to_string()).collect());
                }
            }
            Some(names) => {
                if tokens.len() != names.len() || tokens[0].parse::<f64>().is_err() {
                    continue;
                }
                for (name, token) in names.iter().zip(&tokens) {
                    if name.to_ascii_lowercase().starts_with("v(")
                        && let Ok(value) = token.parse::<f64>()
                    {
                        voltages.insert(strip_voltage_wrapper(name).to_string(), value);
                    }
                }
            }
        }
    }
}

/// Strips a `v(...)` wrapper, leaving other tokens untouched.
fn strip_voltage_wrapper(token: &str) -> &str {
    let trimmed = token.trim();
    if trimmed.len() > 3 && trimmed.to_ascii_lowercase().starts_with("v(") && trimmed.ends_with(')')
    {
        &trimmed[2..trimmed.len() - 1]
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn scratch(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "icstudio-oracle-unit-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn path_search_finds_executables_only() {
        let directory = scratch("path");
        let binary = directory.join("ngspice");
        let path: OsString = directory.clone().into();
        assert_eq!(None, search_path("ngspice", &path));
        std::fs::write(&binary, "not executable").unwrap();
        assert_eq!(None, search_path("ngspice", &path));
        write_script(&binary, "#!/bin/sh\nexit 0\n");
        assert_eq!(Some(binary), search_path("ngspice", &path));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[cfg(unix)]
    #[test]
    fn probe_checks_the_process_exit() {
        let directory = scratch("probe");
        let good = directory.join("good");
        write_script(&good, "#!/bin/sh\nexit 0\n");
        assert!(probe(&good, OracleEngine::Ngspice));
        let bad = directory.join("bad");
        write_script(&bad, "#!/bin/sh\nexit 3\n");
        assert!(!probe(&bad, OracleEngine::Xyce));
        assert!(!probe(&directory.join("missing"), OracleEngine::Ngspice));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn sanitize_identifier_is_stable() {
        assert_eq!("in", sanitize_identifier("in", 0));
        assert_eq!("out_net", sanitize_identifier("out net", 1));
        assert_eq!("n1v", sanitize_identifier("1v", 2));
        assert_eq!("n3", sanitize_identifier("", 3));
        assert_eq!("a_b", sanitize_identifier("a-b", 4));
    }
}
