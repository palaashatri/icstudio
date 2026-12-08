//! Coupled multi-physics parity checks (M6 coupled demonstrations).
//!
//! Each check drives two or more real engines through their public APIs on a
//! small self-contained case and compares the coupled result with an analytic
//! reference computed here:
//!
//! - [`electrothermal`] iterates a temperature-dependent resistor's dissipated
//!   power through the finite-volume thermal solver and compares the
//!   self-consistent temperature rise with the bisection root of the same
//!   fixed-point equation;
//! - [`ams_bridge`] runs the analog/digital co-simulation across an A2D and a
//!   D2A bridge and checks the digital transition against the analytic RC
//!   threshold crossing and the analog settling against the driven level;
//! - [`post_layout_rf`] extracts RC parasitics from a layout, back-annotates a
//!   netlist, and compares the S-parameter bandwidth with the ideal case;
//! - [`em_extracted_passive`] extracts a 2.5D capacitance matrix, builds the
//!   lumped RC circuit from it, and compares the AC dominant pole with the
//!   analytic `R * C` estimate.

use std::collections::BTreeMap;

use crate::Check;
use crate::checks::guard;
use crate::fixtures::{rectangle, single_cell_layout, thermal_slab_stack, thermal_solver};
use icstudio_netlist::SpiceParser;
use icstudio_pex::{
    CapacitanceMatrix, Conductor, DielectricLayer, ElectrostaticOptions, HeatSource, PexRuleDeck,
    back_annotate, extract, extract_electrostatic,
};
use icstudio_project::Rect;
use icstudio_spice::{
    AmsBridge, AmsDirection, Circuit, Complex, DigitalCircuit, Logic, ams_cosim, from_netlist,
};

/// Bisects `f` on `[low, high]`, assuming `f(low) * f(high) < 0`.
fn bisect(f: impl Fn(f64) -> f64, mut low: f64, mut high: f64) -> f64 {
    for _ in 0..200 {
        let middle = 0.5 * (low + high);
        if f(middle) > 0.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
    0.5 * (low + high)
}

/// Electrothermal fixed point: a resistor network dissipates power, the
/// thermal solver turns it into a temperature rise, the rise changes the
/// resistor value, and the iteration repeats to convergence.
///
/// The heated resistor `RH(T) = R0 (1 + alpha T)` sits in a divider with
/// `RS = 1 kohm` across 1 V, so it dissipates `P = V^2 / RH(T)` and the slab
/// returns `T = Rth P`. The check asserts that the converged rise is positive,
/// that every fixed-point residual is smaller than the previous one, and that
/// the converged rise equals the bisection root of `T = Rth P(T)` within
/// `1e-6` relative (the documented tolerance).
pub fn electrothermal() -> Check {
    const ENGINE: &str = "thermal";
    const NAME: &str = "electrothermal_fixed_point";
    guard(ENGINE, NAME, || {
        let stack = thermal_slab_stack();
        let solver = thermal_solver(10);
        let area = Rect::new(0, 0, 100, 100).map_err(|error| error.to_string())?;
        // Thermal resistance measured by the engine itself for a 1 mW probe.
        let probe_source = HeatSource::new(area, 100, 1e-3).map_err(|error| error.to_string())?;
        let probe = solver
            .steady(&stack, &[probe_source])
            .map_err(|error| error.to_string())?;
        let thermal_resistance = probe.max_rise / 1e-3;

        const R0: f64 = 1000.0;
        const ALPHA: f64 = 0.004;
        const SUPPLY: f64 = 1.0;
        const SERIES: f64 = 1000.0;
        const ITERATIONS: usize = 16;

        let mut rise = 0.0;
        let mut residuals = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let resistance = R0 * (1.0 + ALPHA * rise);
            let mut circuit = Circuit::new();
            let supply = circuit.node("supply");
            let heated = circuit.node("heated");
            let ground = circuit.ground();
            circuit.voltage_source("V1", supply, ground, SUPPLY);
            circuit.resistor("RS", supply, heated, SERIES);
            circuit.resistor("RH", heated, ground, resistance);
            let point = circuit
                .operating_point()
                .map_err(|error| error.to_string())?;
            let voltage = point.voltage("heated").map_err(|error| error.to_string())?;
            let power = voltage * voltage / resistance;
            let source = HeatSource::new(area, 100, power).map_err(|error| error.to_string())?;
            let thermal = solver
                .steady(&stack, &[source])
                .map_err(|error| error.to_string())?;
            let next = thermal.max_rise;
            residuals.push((next - rise).abs());
            rise = next;
        }

        let power_at = |temperature: f64| {
            let resistance = R0 * (1.0 + ALPHA * temperature);
            let voltage = SUPPLY * resistance / (SERIES + resistance);
            voltage * voltage / resistance
        };
        let expected = bisect(
            |temperature| thermal_resistance * power_at(temperature) - temperature,
            0.0,
            100.0,
        );
        // The thermal solve is converged to a 1e-10 relative residual, so below
        // a 1e-9 K floor the fixed-point residual is solver noise; above it
        // every iteration must be strictly smaller than the previous one.
        const RESIDUAL_FLOOR: f64 = 1e-9;
        let residual_decreases = residuals
            .windows(2)
            .all(|pair| pair[1] < pair[0] || pair[0] <= RESIDUAL_FLOOR);
        let converged = residuals.last().copied().unwrap_or(f64::INFINITY)
            <= 1e-6 * residuals.first().copied().unwrap_or(f64::INFINITY);
        let close = (rise - expected).abs() <= 1e-6 * expected.abs();
        Ok(Check::custom(
            ENGINE,
            NAME,
            expected,
            rise,
            1e-6,
            rise > 0.0 && residual_decreases && converged && close,
            "self-consistent rise of a temperature-dependent divider resistor on a 100 um slab; \
             criterion rise > 0, every residual above the 1e-9 K solver floor smaller than the \
             previous, final residual <= 1e-6 * first, and \
             |measured - bisection root| <= 1e-6 * root",
        ))
    })
}

/// AMS bridge round trip: an analog RC drives a digital input through A2D, and
/// the buffered digital output drives an analog RC through D2A.
///
/// With `tau = R C = 1 us`, a 1 V step at `t = 1 us`, and a 0.5 V threshold, the
/// analytic crossing is `1 us + tau ln 2`. The check asserts that the first
/// digital `1` transition is at or after the crossing and at most one time
/// step later (the sampling grid), and that the D2A-driven analog output
/// settles within 0.1 V of the 1 V high level by the end of the run.
pub fn ams_bridge() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "ams_a2d_d2a";
    guard(ENGINE, NAME, || {
        let mut circuit = Circuit::new();
        let pulse = circuit.node("pulse");
        let sense = circuit.node("sense");
        let drive = circuit.node("drive");
        let out = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_pulse("V1", pulse, ground, 0.0, 1.0, 1e-6, 0.0, 4e-6, 0.0);
        circuit.resistor("R1", pulse, sense, 1e3);
        circuit.capacitor("C1", sense, ground, 1e-9);
        circuit.voltage_source("V2", drive, ground, 0.0);
        circuit.resistor("R2", drive, out, 1e3);
        circuit.capacitor("C2", out, ground, 1e-9);
        let digital = DigitalCircuit::parse("circuit sense\ninput a\noutput q\ngate g1 buf q a\n")
            .map_err(|error| error.to_string())?;
        let bridge = |analog_node: &str, digital_net: &str, direction| AmsBridge {
            analog_node: analog_node.to_string(),
            digital_net: digital_net.to_string(),
            direction,
            threshold: 0.5,
            low: 0.0,
            high: 1.0,
        };
        let bridges = vec![
            bridge("sense", "a", AmsDirection::A2d),
            bridge("drive", "q", AmsDirection::D2a),
        ];
        let time_step = 0.1e-6;
        let result = ams_cosim(
            &circuit,
            &digital,
            &bridges,
            time_step,
            5e-6,
            BTreeMap::new(),
        )
        .map_err(|error| error.to_string())?;
        let crossing = 1e-6 + 1e-6 * std::f64::consts::LN_2;
        let a_one = result
            .digital
            .transitions("a")
            .iter()
            .find(|(_, value)| *value == Logic::One)
            .map(|(time, _)| *time)
            .ok_or("the digital input never reached logic 1")?;
        let final_out = *result
            .analog
            .traces
            .get("out")
            .and_then(|trace| trace.last())
            .ok_or("the analog output trace is empty")?;
        let ordered = a_one >= crossing && a_one - crossing <= time_step;
        let settled = (final_out - 1.0).abs() <= 0.1;
        Ok(Check::custom(
            ENGINE,
            NAME,
            crossing,
            a_one,
            time_step,
            ordered && settled,
            "A2D sample of a 0.5 V threshold crossing (1 us + tau ln 2) drives a buf whose D2A \
             output charges a 1 us RC; criterion crossing <= transition <= crossing + step and \
             |final output - 1 V| <= 0.1 V",
        ))
    })
}

/// PEX deck for the coupled checks: two labelled conductors, sheet
/// resistance 0.1 ohm/square, 1 fF/um^2 area capacitance.
fn coupled_deck() -> PexRuleDeck {
    PexRuleDeck::compile(
        "ICSTUDIO_PEX\t1\n\
         conductor\tM1\t1\t0\t0.1\t1.0\n\
         label\tin\t10\t0\n\
         label\tout\t11\t0\n",
    )
    .expect("the coupled PEX deck compiles")
}

/// Layout with a 50 x 1 um net `in` and a 20 x 1 um net `out` on M1.
fn rf_layout() -> icstudio_project::Layout {
    single_cell_layout(
        "RF_RC",
        1e-6,
        vec![
            rectangle(1, 0, 0, 50, 1),
            rectangle(10, 0, 0, 1, 1),
            rectangle(1, 100, 0, 120, 1),
            rectangle(11, 100, 0, 101, 1),
        ],
    )
}

/// The -3 dB frequency of `|S21|` in a log-spaced sweep (log-log linear
/// interpolation between the bracketing points).
fn bandwidth(sparams: &icstudio_spice::Sparams) -> Option<f64> {
    let magnitude: Vec<f64> = sparams.s21.iter().map(|s21| s21.magnitude()).collect();
    let reference = magnitude.first().copied()? / std::f64::consts::SQRT_2;
    for pair in 0..magnitude.len().saturating_sub(1) {
        let (first, second) = (magnitude[pair], magnitude[pair + 1]);
        if first > reference && second <= reference {
            let f1 = sparams.frequencies[pair].ln();
            let f2 = sparams.frequencies[pair + 1].ln();
            let fraction = (first.ln() - reference.ln()) / (first.ln() - second.ln());
            return Some((f1 + fraction * (f2 - f1)).exp());
        }
    }
    None
}

/// Post-layout RF: the extracted series resistance and ground capacitance of a
/// two-net layout are back-annotated into a low-pass netlist, and the
/// S-parameter bandwidth is compared with the same netlist without parasitics.
///
/// The documented tolerance is directional plus bounded: the parasitic
/// bandwidth must be strictly lower than the ideal one, with a reduction
/// between 2 and 50 percent. (The layout adds about 7 ohm of series resistance
/// and 70 fF of shunt capacitance to a 5 ohm / 1 pF low pass, so a clear but
/// bounded reduction is the physically expected outcome; the measured
/// reduction is printed in the check detail.)
pub fn post_layout_rf() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "post_layout_rf_bandwidth";
    guard(ENGINE, NAME, || {
        let layout = rf_layout();
        let extraction = extract(&layout, &coupled_deck()).map_err(|error| error.to_string())?;
        const LOW_PASS: &str =
            "post-layout RF low pass\n.subckt lp in out\nR1 in out 5\nC1 out 0 1p\n.ends lp\n";
        let netlist = SpiceParser::parse(LOW_PASS).map_err(|error| error.0)?;
        // The PEX report expresses capacitance in femtofarads (the deck unit);
        // the SPICE netlist is in farads, so convert before back-annotation.
        let mut scaled = extraction.clone();
        for net in &mut scaled.nets {
            net.ground_capacitance *= 1e-15;
            for value in net.coupling.values_mut() {
                *value *= 1e-15;
            }
        }
        let annotated = back_annotate(&netlist, &scaled).map_err(|error| error.0)?;

        let ideal_netlist = SpiceParser::parse(LOW_PASS).map_err(|error| error.0)?;
        let models = BTreeMap::new();
        let diodes = BTreeMap::new();
        let ideal =
            from_netlist(&ideal_netlist, &models, &diodes).map_err(|error| error.to_string())?;
        let parasitic =
            from_netlist(&annotated, &models, &diodes).map_err(|error| error.to_string())?;

        let node = |circuit: &Circuit, wanted: &str| {
            circuit
                .node_names()
                .iter()
                .position(|name| name == wanted)
                .ok_or_else(|| format!("node '{wanted}' is missing"))
        };
        let sweep = |circuit: &Circuit| {
            let ports = ((node(circuit, "in")?, 0), (node(circuit, "out")?, 0));
            circuit
                .sparameters(ports.0, ports.1, 50.0, 1.0e6, 1.0e11, 101)
                .map_err(|error| error.to_string())
        };
        let ideal_band =
            bandwidth(&sweep(&ideal)?).ok_or("the ideal low pass has no -3 dB crossing")?;
        let parasitic_band =
            bandwidth(&sweep(&parasitic)?).ok_or("the parasitic low pass has no -3 dB crossing")?;
        let reduction = (ideal_band - parasitic_band) / ideal_band;
        Ok(Check::custom(
            ENGINE,
            NAME,
            ideal_band,
            parasitic_band,
            0.5,
            parasitic_band < ideal_band && (0.02..=0.5).contains(&reduction),
            &format!(
                "back-annotated 50 x 1 um and 20 x 1 um M1 nets into a 5 ohm / 1 pF low pass; \
                 bandwidth reduction {}%; criterion parasitic < ideal and 2% <= reduction <= 50%",
                crate::number(reduction * 100.0)
            ),
        ))
    })
}

/// EM-extracted passive: 2.5D electrostatic extraction of a two-conductor
/// cross-section, a lumped SPICE ladder built from the Maxwell matrix, an AC
/// sweep, and the dominant pole against the analytic `R * C11`.
///
/// The ground conductor is tied to ground through a 1e-9 ohm resistor, so at
/// the pole the signal node sees the diagonal coefficient `C11` and the
/// analytic estimate is `1 / (2 pi R C11)`. The documented tolerance is 5
/// percent (the first-order finite-volume extraction is exact enough here
/// because the estimate reuses the extracted `C11`; the 5 percent covers the
/// AC sweep discretisation of the pole).
pub fn em_extracted_passive() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "em_extracted_passive_pole";
    guard(ENGINE, NAME, || {
        let bounds = Rect::new(0, 0, 40, 20).map_err(|error| error.to_string())?;
        let layers = [DielectricLayer {
            z_bottom: 0,
            z_top: 20,
            relative_permittivity: 3.9,
        }];
        let conductors = [
            Conductor {
                name: "signal".to_string(),
                rect: Rect::new(5, 0, 15, 10).map_err(|error| error.to_string())?,
                z: 5,
            },
            Conductor {
                name: "ground".to_string(),
                rect: Rect::new(0, 0, 40, 10).map_err(|error| error.to_string())?,
                z: 15,
            },
        ];
        let options = ElectrostaticOptions {
            spacing: (1, 1),
            unit_in_meters: 1e-6,
            ..ElectrostaticOptions::default()
        };
        let extraction = extract_electrostatic(bounds, &layers, &conductors, &options)
            .map_err(|error| error.to_string())?;
        let matrix: &CapacitanceMatrix = &extraction.capacitance;
        let ground: Vec<f64> = matrix.to_ground();

        const RESISTANCE: f64 = 1.0e6;
        let mut circuit = Circuit::new();
        let source = circuit.node("source");
        let signal = circuit.node("signal");
        let reference = circuit.node("reference");
        let zero = circuit.ground();
        circuit.voltage_source_ac("V1", source, zero, 0.0, Complex::real(1.0));
        circuit.resistor("R1", source, signal, RESISTANCE);
        // Lumped model: each conductor to ground by its row sum, and the
        // mutual capacitance -C[i][j] between conductors.
        for (index, capacitance) in ground.iter().enumerate() {
            let node = if index == 0 { signal } else { reference };
            circuit.capacitor(&format!("Cg{index}"), node, zero, *capacitance);
        }
        for i in 0..matrix.dimension() {
            for j in (i + 1)..matrix.dimension() {
                circuit.capacitor(
                    &format!("Cm{i}{j}"),
                    if i == 0 { signal } else { reference },
                    if j == 0 { signal } else { reference },
                    -matrix.mutual(i, j),
                );
            }
        }
        circuit.resistor("Rg", reference, zero, 1e-9);

        // The dominant pole is the first frequency whose |V| falls below the
        // low-frequency magnitude over sqrt(2); the 2 percent sweep spacing
        // bounds the pole resolution well inside the 5 percent tolerance.
        let magnitude_at = |frequency: f64| -> Result<f64, String> {
            circuit
                .ac(frequency)
                .map_err(|error| error.to_string())?
                .voltage("signal")
                .map_err(|error| error.to_string())
                .map(Complex::magnitude)
        };
        let reference_magnitude = magnitude_at(1.0e3)?;
        let threshold = reference_magnitude / std::f64::consts::SQRT_2;
        let mut pole = None;
        let mut frequency = 1.0e3;
        while frequency < 1.0e12 {
            if magnitude_at(frequency)? < threshold {
                pole = Some(frequency);
                break;
            }
            frequency *= 1.02;
        }
        let measured = pole.ok_or("the RC network has no -3 dB point below 1 THz")?;
        let expected = 1.0 / (2.0 * std::f64::consts::PI * RESISTANCE * matrix.mutual(0, 0));
        Ok(Check::relative(
            ENGINE,
            NAME,
            expected,
            measured,
            0.05,
            &format!(
                "dominant pole of the lumped matrix circuit (C11 = {} F, C12 = {} F) \
                 against 1 / (2 pi R C11)",
                crate::number(matrix.mutual(0, 0)),
                crate::number(matrix.mutual(0, 1))
            ),
        ))
    })
}
