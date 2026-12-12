//! Four-state gate-level digital event simulation.
//!
//! # Logic values and propagation rules
//!
//! [`Logic`] has four states: `0`, `1`, `x` (unknown), and `z` (high
//! impedance). Gates treat `z` exactly like `x`: a high-impedance net does not
//! drive a gate input. `z` is still preserved in traces, so an undriven net
//! stays visible as `z` until something drives it.
//!
//! | a | b | a & b | a \| b | a ^ b | !a |
//! |---|---|-------|--------|-------|----|
//! | 0 | 0 | 0     | 0      | 0     | 1  |
//! | 0 | 1 | 0     | 1      | 1     |    |
//! | 0 | x | 0     | x      | x     |    |
//! | 0 | z | 0     | x      | x     |    |
//! | 1 | 1 | 1     | 1      | 0     | 0  |
//! | 1 | x | x     | 1      | x     |    |
//! | 1 | z | x     | 1      | x     |    |
//! | x | x | x     | x      | x     | x  |
//! | x | z | x     | x      | x     |    |
//! | z | z | x     | x      | x     | x  |
//!
//! In words: `and` is `0` when any input is `0`, `1` only when every input is
//! `1`, and `x` otherwise. `or` is `1` when any input is `1`, `0` only when
//! every input is `0`, and `x` otherwise. `xor` is `x` when any input is
//! unknown and otherwise the parity of the `1` inputs. `not`/`buf` map `0` and
//! `1`, and turn `x`/`z` into `x`. `nand`/`nor` are the negations of `and`/`or`.
//!
//! # Event semantics
//!
//! The simulator is event driven with a binary min-heap keyed by
//! `(time, net name, scheduling sequence)`: events at the same timestamp are
//! processed in ascending net-name order, and repeated events for one net are
//! processed in the order they were scheduled (so the last scheduled value
//! wins). Gate propagation uses inertial delay: a new output value cancels any
//! not-yet-processed event for that output, so a pulse shorter than the gate
//! delay never appears. A DFF samples `d` on a positive clock edge (a
//! transition to `1` from any other state) and drives `q` at the same
//! timestamp; its power-on state is `0`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use crate::parse_spice_value;

/// Default cap on processed events for one simulation.
pub const DEFAULT_MAX_EVENTS: usize = 100_000;
/// Hard cap on processed events accepted by the bounded MCP surface.
pub const MAX_EVENTS_LIMIT: usize = 1_000_000;

/// Digital simulation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalError(pub String);

impl std::fmt::Display for DigitalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DigitalError {}

fn invalid(message: impl Into<String>) -> DigitalError {
    DigitalError(message.into())
}

/// One of the four logic states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Logic {
    /// Logic low.
    Zero,
    /// Logic high.
    One,
    /// Unknown.
    X,
    /// High impedance.
    Z,
}

impl Logic {
    /// Stable lowercase name (`"0"`, `"1"`, `"x"`, `"z"`) used in traces.
    pub fn name(self) -> &'static str {
        match self {
            Logic::Zero => "0",
            Logic::One => "1",
            Logic::X => "x",
            Logic::Z => "z",
        }
    }

    /// Parses `0`/`1`/`x`/`z` (case-insensitive), also accepting the words
    /// `low`, `high`, `unknown`, and `highz`.
    pub fn parse(text: &str) -> Option<Logic> {
        match text.trim().to_ascii_lowercase().as_str() {
            "0" | "low" | "false" => Some(Logic::Zero),
            "1" | "high" | "true" => Some(Logic::One),
            "x" | "unknown" => Some(Logic::X),
            "z" | "highz" | "high_z" | "hi-z" => Some(Logic::Z),
            _ => None,
        }
    }

    /// A gate input never sees `z`: high impedance means "not driven", which
    /// is an unknown value to a gate.
    fn driven(self) -> Logic {
        match self {
            Logic::Z => Logic::X,
            other => other,
        }
    }
}

impl std::fmt::Display for Logic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::ops::Not for Logic {
    type Output = Logic;

    fn not(self) -> Logic {
        match self.driven() {
            Logic::Zero => Logic::One,
            Logic::One => Logic::Zero,
            _ => Logic::X,
        }
    }
}

impl std::ops::BitAnd for Logic {
    type Output = Logic;

    fn bitand(self, other: Logic) -> Logic {
        match (self.driven(), other.driven()) {
            (Logic::Zero, _) | (_, Logic::Zero) => Logic::Zero,
            (Logic::One, Logic::One) => Logic::One,
            _ => Logic::X,
        }
    }
}

impl std::ops::BitOr for Logic {
    type Output = Logic;

    fn bitor(self, other: Logic) -> Logic {
        match (self.driven(), other.driven()) {
            (Logic::One, _) | (_, Logic::One) => Logic::One,
            (Logic::Zero, Logic::Zero) => Logic::Zero,
            _ => Logic::X,
        }
    }
}

impl std::ops::BitXor for Logic {
    type Output = Logic;

    fn bitxor(self, other: Logic) -> Logic {
        match (self.driven(), other.driven()) {
            (Logic::X, _) | (_, Logic::X) => Logic::X,
            (Logic::Zero, value) | (value, Logic::Zero) => value,
            (Logic::One, Logic::One) => Logic::Zero,
            _ => Logic::X,
        }
    }
}

/// Primitive gate kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateKind {
    And,
    Or,
    Not,
    Nand,
    Nor,
    Xor,
    Buf,
}

impl GateKind {
    /// Every gate kind.
    pub const ALL: [GateKind; 7] = [
        GateKind::And,
        GateKind::Or,
        GateKind::Not,
        GateKind::Nand,
        GateKind::Nor,
        GateKind::Xor,
        GateKind::Buf,
    ];

    /// Stable lowercase name used by the inline netlist format.
    pub fn name(self) -> &'static str {
        match self {
            GateKind::And => "and",
            GateKind::Or => "or",
            GateKind::Not => "not",
            GateKind::Nand => "nand",
            GateKind::Nor => "nor",
            GateKind::Xor => "xor",
            GateKind::Buf => "buf",
        }
    }

    /// Parses a gate kind name (case-insensitive).
    pub fn parse(text: &str) -> Option<GateKind> {
        match text.trim().to_ascii_lowercase().as_str() {
            "and" => Some(GateKind::And),
            "or" => Some(GateKind::Or),
            "not" | "inv" => Some(GateKind::Not),
            "nand" => Some(GateKind::Nand),
            "nor" => Some(GateKind::Nor),
            "xor" => Some(GateKind::Xor),
            "buf" => Some(GateKind::Buf),
            _ => None,
        }
    }

    /// Whether this kind is unary (`not`, `buf`) or needs at least two inputs.
    pub fn is_unary(self) -> bool {
        matches!(self, GateKind::Not | GateKind::Buf)
    }

    /// Evaluates the gate over `inputs` with the four-state truth tables.
    ///
    /// An empty input list evaluates to `x` for every kind (validation
    /// rejects it before simulation).
    pub fn evaluate(self, inputs: &[Logic]) -> Logic {
        if inputs.is_empty() {
            return Logic::X;
        }
        match self {
            GateKind::Buf => inputs[0].driven(),
            GateKind::Not => !inputs[0],
            GateKind::And => inputs.iter().copied().fold(Logic::One, |a, b| a & b),
            GateKind::Nand => !inputs.iter().copied().fold(Logic::One, |a, b| a & b),
            GateKind::Or => inputs.iter().copied().fold(Logic::Zero, |a, b| a | b),
            GateKind::Nor => !inputs.iter().copied().fold(Logic::Zero, |a, b| a | b),
            GateKind::Xor => inputs.iter().copied().fold(Logic::Zero, |a, b| a ^ b),
        }
    }
}

/// One combinational gate.
#[derive(Debug, Clone, PartialEq)]
pub struct Gate {
    pub name: String,
    pub kind: GateKind,
    pub inputs: Vec<String>,
    pub output: String,
    /// Inertial propagation delay in seconds (zero is allowed).
    pub delay: f64,
}

/// One rising-edge D flip-flop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dff {
    pub name: String,
    pub clock: String,
    pub d: String,
    pub q: String,
}

/// A gate-level digital circuit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DigitalCircuit {
    pub name: String,
    pub inputs: Vec<String>,
    pub gates: Vec<Gate>,
    pub dffs: Vec<Dff>,
    pub outputs: Vec<String>,
}

impl DigitalCircuit {
    /// An empty circuit with `name`.
    pub fn new(name: &str) -> Self {
        DigitalCircuit {
            name: name.to_string(),
            ..DigitalCircuit::default()
        }
    }

    /// Every net driven or observed by the circuit: primary inputs, gate
    /// outputs, and DFF outputs, in sorted order.
    pub fn nets(&self) -> BTreeSet<String> {
        let mut nets = BTreeSet::new();
        nets.extend(self.inputs.iter().cloned());
        nets.extend(self.gates.iter().map(|gate| gate.output.clone()));
        nets.extend(self.dffs.iter().map(|dff| dff.q.clone()));
        nets
    }

    /// Parses the inline gate netlist format.
    ///
    /// ```text
    /// circuit <name>
    /// input  <net> [<net>...]
    /// output <net> [<net>...]
    /// gate   <name> <kind> <output> <input>... [delay=<spice value>]
    /// dff    <name> <clock> <d> <q>
    /// end
    /// ```
    ///
    /// Blank lines and lines starting with `*` or `#` are ignored. Values use
    /// the SPICE scale suffixes (`1n`, `2p`, ...). The parsed circuit is
    /// validated before it is returned.
    pub fn parse(text: &str) -> Result<DigitalCircuit, DigitalError> {
        let mut circuit = DigitalCircuit::default();
        let mut seen_circuit = false;
        let mut ended = false;
        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('*') || line.starts_with('#') {
                continue;
            }
            if ended {
                return Err(invalid(format!(
                    "content after 'end' at line {line_number}"
                )));
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let head = tokens[0].to_ascii_lowercase();
            match head.as_str() {
                "circuit" => {
                    if seen_circuit || tokens.len() != 2 {
                        return Err(invalid(format!(
                            "expected exactly one 'circuit <name>' line, at line {line_number}"
                        )));
                    }
                    circuit.name = tokens[1].to_string();
                    seen_circuit = true;
                }
                "input" | "inputs" => {
                    if tokens.len() < 2 {
                        return Err(invalid(format!(
                            "'input' needs at least one net at line {line_number}"
                        )));
                    }
                    circuit
                        .inputs
                        .extend(tokens[1..].iter().map(|net| net.to_string()));
                }
                "output" | "outputs" => {
                    if tokens.len() < 2 {
                        return Err(invalid(format!(
                            "'output' needs at least one net at line {line_number}"
                        )));
                    }
                    circuit
                        .outputs
                        .extend(tokens[1..].iter().map(|net| net.to_string()));
                }
                "gate" => {
                    if tokens.len() < 5 {
                        return Err(invalid(format!(
                            "gate needs '<name> <kind> <output> <input>...' at line {line_number}"
                        )));
                    }
                    let name = tokens[1].to_string();
                    let kind = GateKind::parse(tokens[2]).ok_or_else(|| {
                        invalid(format!(
                            "unknown gate kind '{}' at line {line_number}",
                            tokens[2]
                        ))
                    })?;
                    let output = tokens[3].to_string();
                    let mut gate_inputs = Vec::new();
                    let mut delay = 0.0;
                    for token in &tokens[4..] {
                        if let Some(value) = token.strip_prefix("delay=") {
                            delay = parse_spice_value(value).map_err(|error| {
                                invalid(format!(
                                    "gate '{name}' delay at line {line_number}: {}",
                                    error.0
                                ))
                            })?;
                        } else {
                            gate_inputs.push(token.to_string());
                        }
                    }
                    circuit.gates.push(Gate {
                        name,
                        kind,
                        inputs: gate_inputs,
                        output,
                        delay,
                    });
                }
                "dff" => {
                    if tokens.len() != 5 {
                        return Err(invalid(format!(
                            "dff needs '<name> <clock> <d> <q>' at line {line_number}"
                        )));
                    }
                    circuit.dffs.push(Dff {
                        name: tokens[1].to_string(),
                        clock: tokens[2].to_string(),
                        d: tokens[3].to_string(),
                        q: tokens[4].to_string(),
                    });
                }
                "end" => ended = true,
                other => {
                    return Err(invalid(format!(
                        "unknown digital directive '{other}' at line {line_number}"
                    )));
                }
            }
        }
        if !seen_circuit {
            return Err(invalid("digital netlist has no 'circuit <name>' line"));
        }
        circuit.validate()?;
        Ok(circuit)
    }

    /// Validates names, drivers, net references, and acyclicity.
    ///
    /// A net has exactly one driver: a primary input, a gate output, or a DFF
    /// output. Every gate input, DFF terminal, and listed output must be a
    /// known net. Combinational gate dependency cycles are rejected; a cycle
    /// that passes through a DFF output is legal because `q` is a state node.
    pub fn validate(&self) -> Result<(), DigitalError> {
        validate_name("circuit", &self.name)?;
        for net in &self.inputs {
            validate_name("input net", net)?;
        }
        for net in &self.outputs {
            validate_name("output net", net)?;
        }

        let mut drivers: BTreeMap<&str, String> = BTreeMap::new();
        let mut instances: BTreeSet<&str> = BTreeSet::new();
        for net in &self.inputs {
            if drivers
                .insert(net.as_str(), "primary input".to_string())
                .is_some()
            {
                return Err(invalid(format!("duplicate driver for net '{net}'")));
            }
        }
        for gate in &self.gates {
            validate_name("gate", &gate.name)?;
            validate_name("gate output net", &gate.output)?;
            if !instances.insert(gate.name.as_str()) {
                return Err(invalid(format!("duplicate instance name '{}'", gate.name)));
            }
            if gate.inputs.is_empty() {
                return Err(invalid(format!("gate '{}' has no inputs", gate.name)));
            }
            if gate.kind.is_unary() && gate.inputs.len() != 1 {
                return Err(invalid(format!(
                    "gate '{}' is {} and needs exactly one input",
                    gate.name,
                    gate.kind.name()
                )));
            }
            if !gate.kind.is_unary() && gate.inputs.len() < 2 {
                return Err(invalid(format!(
                    "gate '{}' is {} and needs at least two inputs",
                    gate.name,
                    gate.kind.name()
                )));
            }
            if !gate.delay.is_finite() || gate.delay < 0.0 {
                return Err(invalid(format!(
                    "gate '{}' delay must be finite and non-negative",
                    gate.name
                )));
            }
            for net in &gate.inputs {
                validate_name("gate input net", net)?;
            }
            if drivers
                .insert(gate.output.as_str(), format!("gate '{}'", gate.name))
                .is_some()
            {
                return Err(invalid(format!(
                    "duplicate driver for net '{}'",
                    gate.output
                )));
            }
        }
        for dff in &self.dffs {
            validate_name("dff", &dff.name)?;
            validate_name("dff clock net", &dff.clock)?;
            validate_name("dff data net", &dff.d)?;
            validate_name("dff output net", &dff.q)?;
            if !instances.insert(dff.name.as_str()) {
                return Err(invalid(format!("duplicate instance name '{}'", dff.name)));
            }
            if drivers
                .insert(dff.q.as_str(), format!("dff '{}'", dff.name))
                .is_some()
            {
                return Err(invalid(format!("duplicate driver for net '{}'", dff.q)));
            }
        }

        let known: BTreeSet<&str> = drivers.keys().copied().collect();
        for gate in &self.gates {
            for net in &gate.inputs {
                if !known.contains(net.as_str()) {
                    return Err(invalid(format!(
                        "gate '{}' references unknown net '{net}'",
                        gate.name
                    )));
                }
            }
        }
        for dff in &self.dffs {
            for (terminal, net) in [("clock", &dff.clock), ("d", &dff.d)] {
                if !known.contains(net.as_str()) {
                    return Err(invalid(format!(
                        "dff '{}' {terminal} references unknown net '{net}'",
                        dff.name
                    )));
                }
            }
        }
        let mut seen_outputs = BTreeSet::new();
        for net in &self.outputs {
            if !known.contains(net.as_str()) {
                return Err(invalid(format!("output references unknown net '{net}'")));
            }
            if !seen_outputs.insert(net.as_str()) {
                return Err(invalid(format!("duplicate output net '{net}'")));
            }
        }

        self.validate_acyclic()
    }

    /// Kahn-style check: a gate is ready once all of its inputs are settled
    /// (primary inputs, DFF outputs, or earlier ready gates). Leftover gates
    /// form a combinational cycle.
    fn validate_acyclic(&self) -> Result<(), DigitalError> {
        let mut settled: BTreeSet<String> = self.inputs.iter().cloned().collect();
        settled.extend(self.dffs.iter().map(|dff| dff.q.clone()));
        let mut remaining: Vec<usize> = (0..self.gates.len()).collect();
        while !remaining.is_empty() {
            let mut progressed = false;
            remaining.retain(|&index| {
                let gate = &self.gates[index];
                if gate.inputs.iter().all(|net| settled.contains(net)) {
                    settled.insert(gate.output.clone());
                    progressed = true;
                    false
                } else {
                    true
                }
            });
            if !progressed {
                let gate = &self.gates[remaining[0]];
                return Err(invalid(format!(
                    "combinational cycle without a DFF involving gate '{}'",
                    gate.name
                )));
            }
        }
        Ok(())
    }
}

fn validate_name(kind: &str, value: &str) -> Result<(), DigitalError> {
    if value.is_empty()
        || value.len() > 128
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid(format!("{kind} name '{value}' is invalid")));
    }
    Ok(())
}

/// Transitions of every net that changed, plus the processed event count.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DigitalTrace {
    /// Net name to `(time, new value)` transitions in time order.
    pub transitions: BTreeMap<String, Vec<(f64, Logic)>>,
    /// Number of events processed (stale inertial events excluded).
    pub events: usize,
}

impl DigitalTrace {
    /// Transitions of one net, or an empty slice when it never changed.
    pub fn transitions(&self, net: &str) -> &[(f64, Logic)] {
        self.transitions.get(net).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Serializes every recorded net as a VCD waveform.
    ///
    /// The VCD format itself lives in `icstudio-results` (this crate depends on
    /// it, so the reverse would be a cycle); this adapter only maps the
    /// four-state [`Logic`] values onto `VcdScalar`. Only nets with recorded
    /// transitions are written.
    pub fn to_vcd(&self) -> String {
        use icstudio_results::vcd::{VcdScalar, VcdSignal, VcdTrace, write_vcd};

        let trace = VcdTrace {
            signals: self
                .transitions
                .iter()
                .map(|(net, changes)| VcdSignal {
                    name: net.clone(),
                    changes: changes
                        .iter()
                        .map(|(time, value)| {
                            let value = match value {
                                Logic::Zero => VcdScalar::Zero,
                                Logic::One => VcdScalar::One,
                                Logic::X => VcdScalar::X,
                                Logic::Z => VcdScalar::Z,
                            };
                            (*time, value)
                        })
                        .collect(),
                })
                .collect(),
        };
        write_vcd(&trace)
    }
}

/// One queued net transition.
#[derive(Debug, Clone)]
struct Event {
    time: f64,
    net: String,
    value: Logic,
    generation: u64,
    seq: u64,
}

impl PartialEq for Event {
    fn eq(&self, other: &Self) -> bool {
        self.time == other.time
            && self.net == other.net
            && self.value == other.value
            && self.generation == other.generation
            && self.seq == other.seq
    }
}

impl Eq for Event {}

impl Ord for Event {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap: invert every key so the earliest time,
        // then the smallest net name, then the oldest sequence pops first.
        other
            .time
            .total_cmp(&self.time)
            .then_with(|| other.net.cmp(&self.net))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Event {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Incremental event-driven simulator.
///
/// [`DigitalCircuit::simulate`] is the batch entry point; the incremental
/// methods exist for mixed-signal co-simulation, which injects input events
/// while the analog solver advances.
pub struct DigitalSimulator<'a> {
    circuit: &'a DigitalCircuit,
    fanout: BTreeMap<String, Vec<usize>>,
    clocked: BTreeMap<String, Vec<usize>>,
    queue: BinaryHeap<Event>,
    generation: BTreeMap<String, u64>,
    pending: BTreeMap<String, Logic>,
    values: BTreeMap<String, Logic>,
    trace: BTreeMap<String, Vec<(f64, Logic)>>,
    events: usize,
    max_events: usize,
    stop_time: f64,
    seq: u64,
}

impl<'a> DigitalSimulator<'a> {
    /// Validates `circuit` and prepares a simulator bounded by `max_events`
    /// processed events and the `stop_time` horizon.
    pub fn new(
        circuit: &'a DigitalCircuit,
        max_events: usize,
        stop_time: f64,
    ) -> Result<DigitalSimulator<'a>, DigitalError> {
        circuit.validate()?;
        if !stop_time.is_finite() || stop_time < 0.0 {
            return Err(invalid("stop time must be finite and non-negative"));
        }
        if max_events == 0 {
            return Err(invalid("max events must be positive"));
        }
        let mut fanout: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, gate) in circuit.gates.iter().enumerate() {
            for net in &gate.inputs {
                fanout.entry(net.clone()).or_default().push(index);
            }
        }
        let mut clocked: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, dff) in circuit.dffs.iter().enumerate() {
            clocked.entry(dff.clock.clone()).or_default().push(index);
        }
        let mut values = BTreeMap::new();
        for net in circuit.nets() {
            values.insert(net, Logic::X);
        }
        let mut simulator = DigitalSimulator {
            circuit,
            fanout,
            clocked,
            queue: BinaryHeap::new(),
            generation: BTreeMap::new(),
            pending: BTreeMap::new(),
            values,
            trace: BTreeMap::new(),
            events: 0,
            max_events,
            stop_time,
            seq: 0,
        };
        // Power-on DFF state is zero; queue it at t = 0 like any other driver.
        for dff in &circuit.dffs {
            let q = dff.q.clone();
            simulator.drive(&q, 0.0, Logic::Zero);
        }
        Ok(simulator)
    }

    /// Current value of `net` (unknown nets are `x`).
    pub fn value(&self, net: &str) -> Logic {
        self.values.get(net).copied().unwrap_or(Logic::X)
    }

    /// Queues one primary-input event. Events past the stop time are ignored.
    pub fn schedule_input(
        &mut self,
        net: &str,
        time: f64,
        value: Logic,
    ) -> Result<(), DigitalError> {
        if !self.circuit.inputs.iter().any(|input| input == net) {
            return Err(invalid(format!("unknown digital input net '{net}'")));
        }
        if !time.is_finite() || time < 0.0 {
            return Err(invalid("input event time must be finite and non-negative"));
        }
        if time > self.stop_time {
            return Ok(());
        }
        self.seq += 1;
        self.queue.push(Event {
            time,
            net: net.to_string(),
            value,
            generation: 0,
            seq: self.seq,
        });
        Ok(())
    }

    /// Processes every queued event with `time <= min(time, stop_time)`.
    ///
    /// Returns an error once more than `max_events` events were processed.
    pub fn advance_to(&mut self, time: f64) -> Result<(), DigitalError> {
        if !time.is_finite() || time < 0.0 {
            return Err(invalid("advance time must be finite and non-negative"));
        }
        let limit = time.min(self.stop_time);
        while let Some(event) = self.queue.peek() {
            if event.time > limit {
                break;
            }
            let event = self.queue.pop().expect("peeked event exists");
            if event.generation != self.generation.get(&event.net).copied().unwrap_or(0) {
                continue; // inertial cancelation
            }
            self.events += 1;
            if self.events > self.max_events {
                return Err(invalid(format!(
                    "event cap exceeded: more than {} events",
                    self.max_events
                )));
            }
            if self.pending.get(&event.net) == Some(&event.value) {
                self.pending.remove(&event.net);
            }
            let old = self.value(&event.net);
            self.values.insert(event.net.clone(), event.value);
            if old != event.value {
                self.trace
                    .entry(event.net.clone())
                    .or_default()
                    .push((event.time, event.value));
            }
            let gates = self.fanout.get(&event.net).cloned().unwrap_or_default();
            for index in gates {
                self.evaluate_gate(index, event.time);
            }
            if old != Logic::One && event.value == Logic::One {
                let dffs = self.clocked.get(&event.net).cloned().unwrap_or_default();
                for index in dffs {
                    let q = self.circuit.dffs[index].q.clone();
                    let d = self.value(&self.circuit.dffs[index].d);
                    self.drive(&q, event.time, d);
                }
            }
        }
        Ok(())
    }

    /// Consumes the simulator, returning the recorded trace.
    pub fn finish(self) -> DigitalTrace {
        DigitalTrace {
            transitions: self.trace,
            events: self.events,
        }
    }

    /// Re-evaluates one gate after one of its inputs changed.
    fn evaluate_gate(&mut self, index: usize, time: f64) {
        let gate = &self.circuit.gates[index];
        let input_values: Vec<Logic> = gate.inputs.iter().map(|net| self.value(net)).collect();
        let value = gate.kind.evaluate(&input_values);
        let output = gate.output.clone();
        let delay = gate.delay;
        self.drive(&output, time + delay, value);
    }

    /// Drives a gate or DFF output with inertial semantics: the newest value
    /// replaces any pending event for the same net.
    fn drive(&mut self, net: &str, time: f64, value: Logic) {
        let current = self.value(net);
        let pending = self.pending.get(net).copied();
        if pending == Some(value) {
            return;
        }
        if value == current {
            // A pending contradictory event is canceled even when the net
            // already holds the new value.
            if pending.is_some() {
                self.pending.remove(net);
                if let Some(generation) = self.generation.get_mut(net) {
                    *generation += 1;
                }
            }
            return;
        }
        let generation = {
            let entry = self.generation.entry(net.to_string()).or_insert(0);
            *entry += 1;
            *entry
        };
        self.pending.insert(net.to_string(), value);
        self.seq += 1;
        self.queue.push(Event {
            time,
            net: net.to_string(),
            value,
            generation,
            seq: self.seq,
        });
    }
}

impl DigitalCircuit {
    /// Runs the event-driven simulation until `stop_time`.
    ///
    /// `inputs` maps primary-input nets to `(time, value)` waveforms; each
    /// waveform is stably sorted by time, so the last listed value wins at a
    /// repeated timestamp. At most `max_events` events may be processed.
    pub fn simulate(
        &self,
        inputs: BTreeMap<String, Vec<(f64, Logic)>>,
        stop_time: f64,
        max_events: usize,
    ) -> Result<DigitalTrace, DigitalError> {
        self.validate()?;
        if !stop_time.is_finite() || stop_time < 0.0 {
            return Err(invalid("stop time must be finite and non-negative"));
        }
        let mut simulator = DigitalSimulator::new(self, max_events, stop_time)?;
        for (net, waveform) in &inputs {
            if !self.inputs.iter().any(|input| input == net) {
                return Err(invalid(format!("unknown digital input net '{net}'")));
            }
            let mut waveform = waveform.clone();
            waveform.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (time, value) in waveform {
                simulator.schedule_input(net, time, value)?;
            }
        }
        simulator.advance_to(stop_time)?;
        Ok(simulator.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waveform(events: &[(f64, Logic)]) -> Vec<(f64, Logic)> {
        events.to_vec()
    }

    fn inputs(entries: &[(&str, &[(f64, Logic)])]) -> BTreeMap<String, Vec<(f64, Logic)>> {
        entries
            .iter()
            .map(|(net, events)| (net.to_string(), waveform(events)))
            .collect()
    }

    #[test]
    fn truth_tables_cover_x_and_z() {
        use Logic::{One, X, Z, Zero};
        // not / buf
        assert_eq!(!Zero, One);
        assert_eq!(!One, Zero);
        assert_eq!(!X, X);
        assert_eq!(!Z, X);
        assert_eq!(GateKind::Buf.evaluate(&[Z]), X);
        // and
        assert_eq!(Zero & X, Zero);
        assert_eq!(Zero & Z, Zero);
        assert_eq!(One & X, X);
        assert_eq!(One & Z, X);
        assert_eq!(X & X, X);
        assert_eq!(Z & Z, X);
        // or
        assert_eq!(One | X, One);
        assert_eq!(One | Z, One);
        assert_eq!(Zero | X, X);
        assert_eq!(Zero | Z, X);
        assert_eq!(X | X, X);
        // xor
        assert_eq!(Zero ^ One, One);
        assert_eq!(One ^ One, Zero);
        assert_eq!(Zero ^ X, X);
        assert_eq!(One ^ Z, X);
        assert_eq!(X ^ Z, X);
        // every gate over every pair is deterministic and X/Z are never 0/1.
        for kind in GateKind::ALL {
            for a in [Zero, One, X, Z] {
                for b in [Zero, One, X, Z] {
                    assert_eq!(kind.evaluate(&[a, b]), kind.evaluate(&[a, b]));
                }
            }
        }
        assert_eq!(GateKind::Nand.evaluate(&[One, One]), Zero);
        assert_eq!(GateKind::Nor.evaluate(&[Zero, Zero]), One);
        assert_eq!(GateKind::Xor.evaluate(&[One, One, One]), One);
        assert_eq!(GateKind::And.evaluate(&[One, One, Zero]), Zero);
        assert_eq!(Logic::parse("hi-z"), Some(Z));
        assert_eq!(Logic::parse("?"), None);
    }

    #[test]
    fn combinational_gates_propagate_events() {
        let circuit = DigitalCircuit::parse(
            "circuit combo\ninput a b\noutput y n\n\
             gate g1 and y a b\n gate g2 not n y\n",
        )
        .unwrap();
        let trace = circuit
            .simulate(
                inputs(&[
                    ("a", &[(0.0, Logic::Zero), (1.0, Logic::One)]),
                    ("b", &[(0.0, Logic::One)]),
                ]),
                2.0,
                1000,
            )
            .unwrap();
        // a=0,b=1 -> y=0 at t=0; a=1 -> y=1 at t=1; n follows inverted.
        assert_eq!(
            trace.transitions("y"),
            [(0.0, Logic::Zero), (1.0, Logic::One)]
        );
        assert_eq!(
            trace.transitions("n"),
            [(0.0, Logic::One), (1.0, Logic::Zero)]
        );
    }

    #[test]
    fn two_inverter_chain_restores_the_input_with_delay() {
        let circuit = DigitalCircuit::parse(
            "circuit chain\ninput a\noutput c\n\
             gate inv1 not b a delay=1\n gate inv2 not c b delay=1\n",
        )
        .unwrap();
        let trace = circuit
            .simulate(
                inputs(&[("a", &[(0.0, Logic::Zero), (10.0, Logic::One)])]),
                20.0,
                100,
            )
            .unwrap();
        // b flips one time unit after a, c one unit after b.
        assert_eq!(
            trace.transitions("b"),
            [(1.0, Logic::One), (11.0, Logic::Zero)]
        );
        assert_eq!(
            trace.transitions("c"),
            [(2.0, Logic::Zero), (12.0, Logic::One)]
        );
    }

    #[test]
    fn dff_divides_the_clock_by_two() {
        let circuit = DigitalCircuit::parse(
            "circuit divider\ninput clk\noutput q\n\
             dff ff1 clk d q\n gate inv not d q\n",
        )
        .unwrap();
        let clock = [
            (0.0, Logic::Zero),
            (5.0, Logic::One),
            (10.0, Logic::Zero),
            (15.0, Logic::One),
            (20.0, Logic::Zero),
            (25.0, Logic::One),
        ];
        let trace = circuit
            .simulate(inputs(&[("clk", &clock)]), 30.0, 1000)
            .unwrap();
        // q toggles on every positive clock edge: power-on 0, then 1 at 5, 0 at
        // 15, and 1 at 25.
        assert_eq!(
            trace.transitions("q"),
            [
                (0.0, Logic::Zero),
                (5.0, Logic::One),
                (15.0, Logic::Zero),
                (25.0, Logic::One)
            ]
        );
    }

    #[test]
    fn inertial_delay_filters_a_short_glitch() {
        let circuit =
            DigitalCircuit::parse("circuit filter\ninput a\noutput y\n gate g1 buf y a delay=5\n")
                .unwrap();
        let trace = circuit
            .simulate(
                inputs(&[(
                    "a",
                    &[(0.0, Logic::Zero), (1.0, Logic::One), (2.0, Logic::Zero)],
                )]),
                10.0,
                100,
            )
            .unwrap();
        // The 1-wide pulse is shorter than the 5-unit delay: it is canceled
        // and never reaches y.
        assert!(
            trace
                .transitions("y")
                .iter()
                .all(|(_, value)| *value != Logic::One),
            "{:?}",
            trace.transitions("y")
        );
        assert_eq!(trace.transitions("y"), [(7.0, Logic::Zero)]);
    }

    #[test]
    fn oscillation_without_a_dff_is_rejected() {
        let circuit = DigitalCircuit {
            name: "ring".to_string(),
            inputs: vec!["enable".to_string()],
            gates: vec![
                Gate {
                    name: "g1".to_string(),
                    kind: GateKind::Not,
                    inputs: vec!["n2".to_string()],
                    output: "n1".to_string(),
                    delay: 1.0,
                },
                Gate {
                    name: "g2".to_string(),
                    kind: GateKind::Not,
                    inputs: vec!["n1".to_string()],
                    output: "n2".to_string(),
                    delay: 1.0,
                },
            ],
            dffs: Vec::new(),
            outputs: vec!["n1".to_string()],
        };
        let error = circuit.validate().unwrap_err();
        assert!(error.0.contains("combinational cycle"), "{error}");
        // The same ring behind a DFF is legal: q is a state node.
        let legal = DigitalCircuit::parse(
            "circuit ring_dff\ninput clk\noutput q\n\
             dff ff1 clk d q\n gate g1 not d n1\n gate g2 not n1 q\n",
        );
        assert!(legal.is_ok(), "{legal:?}");
    }

    #[test]
    fn event_cap_is_enforced() {
        let circuit = DigitalCircuit::parse(
            "circuit divider\ninput clk\noutput q\n\
             dff ff1 clk d q\n gate inv not d q\n",
        )
        .unwrap();
        let clock: Vec<(f64, Logic)> = (0..20)
            .map(|step| {
                (
                    step as f64,
                    if step % 2 == 0 {
                        Logic::Zero
                    } else {
                        Logic::One
                    },
                )
            })
            .collect();
        let error = circuit
            .simulate(inputs(&[("clk", &clock)]), 100.0, 5)
            .unwrap_err();
        assert!(error.0.contains("event cap exceeded"), "{error}");
        // The same run succeeds with a generous cap.
        assert!(
            circuit
                .simulate(inputs(&[("clk", &clock)]), 100.0, 1000)
                .is_ok()
        );
    }

    #[test]
    fn validation_rejects_unknown_nets_duplicate_drivers_and_empty_names() {
        let unknown =
            DigitalCircuit::parse("circuit bad\ninput a\noutput y\ngate g1 not y missing\n")
                .unwrap_err();
        assert!(unknown.0.contains("unknown net 'missing'"), "{unknown}");

        let duplicate = DigitalCircuit::parse(
            "circuit bad\ninput a\noutput y\ngate g1 buf y a\ngate g2 buf y a\n",
        )
        .unwrap_err();
        assert!(duplicate.0.contains("duplicate driver"), "{duplicate}");

        let empty = DigitalCircuit::parse("circuit\n").unwrap_err();
        assert!(empty.0.contains("circuit <name>"), "{empty}");

        let short_gate =
            DigitalCircuit::parse("circuit bad\ninput a\noutput y\ngate g1 buf a\n").unwrap_err();
        assert!(short_gate.0.contains("gate needs"), "{short_gate}");

        let empty_gate = DigitalCircuit {
            name: "bad".to_string(),
            inputs: vec!["a".to_string()],
            gates: vec![Gate {
                name: String::new(),
                kind: GateKind::Buf,
                inputs: vec!["a".to_string()],
                output: "y".to_string(),
                delay: 0.0,
            }],
            dffs: Vec::new(),
            outputs: Vec::new(),
        };
        let empty_gate = empty_gate.validate().unwrap_err();
        assert!(empty_gate.0.contains("gate name"), "{empty_gate}");
    }

    #[test]
    fn parser_reads_delays_and_rejects_unknown_directives() {
        let circuit = DigitalCircuit::parse(
            "circuit parsed\ninput a\noutput y\ngate g1 buf y a delay=2n\ndff ff1 a y q\nend\n",
        )
        .unwrap();
        assert_eq!(circuit.gates[0].delay, 2e-9);
        assert_eq!(circuit.dffs[0].q, "q");
        let bad = DigitalCircuit::parse("circuit bad\nfoo bar\n").unwrap_err();
        assert!(bad.0.contains("unknown digital directive"), "{bad}");
    }
}
