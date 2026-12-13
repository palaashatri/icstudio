//! Autonomous (free-running oscillator) shooting PSS: the ring-oscillator
//! spike gate at the library layer, the shared simulate layer
//! (`Analysis::PssAutonomous` on a stored ring schematic), named
//! rejections, and the lossless-LC non-convergence pin.
//!
//! Tolerance derivations. Backward Euler is first order: with `N` steps
//! per period the discrete period shifts by `O(h)` relative to the
//! continuous one (measured: 8.46 ns at `N = 100` rising to 8.58 ns at
//! `N = 1000` against the 8.51 ns fine-step crossing estimate), so the
//! solved period is asserted inside the modules.rs 20% band around the
//! crossing estimate, not against a closed form. The shooting residual
//! itself is certified at the weighted Newton tolerance
//! (`vntol + reltol * scale`, moderate: `1e-9 + 1e-6 * |v|`) with the
//! phase equation included, so endpoint periodicity is at that level;
//! asserted at `1e-3` V with the printed margin on record. Each test
//! prints its measured counters.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    AccuracyMode, Analysis, AutonomousPssOptions, Circuit, Element, MosfetModel, SimulationRequest,
    Waveform, load_circuit, parse_verilog_a, results_root, run_simulation,
};

const VDD: f64 = 2.0;

fn nmos(lambda: f64) -> MosfetModel {
    MosfetModel {
        lambda,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    }
}

fn pmos(lambda: f64) -> MosfetModel {
    MosfetModel {
        lambda,
        ..MosfetModel::pmos(0.4, 5.0e-4)
    }
}

/// Linear interpolation of upward crossings of `level` (the modules.rs
/// ring-oscillator estimate machinery).
fn rising_crossings(times: &[f64], values: &[f64], level: f64) -> Vec<f64> {
    let mut crossings = Vec::new();
    for index in 1..values.len() {
        if values[index - 1] < level && values[index] >= level {
            let span = values[index] - values[index - 1];
            let fraction = if span > 0.0 {
                (level - values[index - 1]) / span
            } else {
                0.0
            };
            crossings.push(times[index - 1] + fraction * (times[index] - times[index - 1]));
        }
    }
    crossings
}

fn inverter(
    circuit: &mut Circuit,
    stage: &str,
    input: usize,
    output: usize,
    vdd: usize,
    ground: usize,
) {
    circuit.mosfet(
        &format!("MN{stage}"),
        output,
        input,
        ground,
        ground,
        10.0,
        1.0,
        nmos(0.02),
    );
    circuit.mosfet(
        &format!("MP{stage}"),
        output,
        input,
        vdd,
        vdd,
        20.0,
        1.0,
        pmos(0.02),
    );
}

/// The modules.rs three-inverter ring oscillator: load capacitors plus a
/// one-shot current kick that breaks the symmetric metastable point. The
/// kick is a single-shot pulse, so the shooting window (which starts at a
/// late seed crossing) is autonomous.
fn ring_oscillator() -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let ground = circuit.ground();
    let nodes = [circuit.node("n1"), circuit.node("n2"), circuit.node("n3")];
    circuit.voltage_source("VDD", vdd, ground, VDD);
    inverter(&mut circuit, "1", nodes[0], nodes[1], vdd, ground);
    inverter(&mut circuit, "2", nodes[1], nodes[2], vdd, ground);
    inverter(&mut circuit, "3", nodes[2], nodes[0], vdd, ground);
    for (index, node) in nodes.iter().enumerate() {
        circuit.capacitor(&format!("CL{index}"), *node, ground, 10.0e-12);
    }
    circuit.current_source("KICK", nodes[0], ground, 0.0);
    for element in circuit.elements_mut() {
        if let Element::CurrentSource { name, waveform, .. } = element
            && name == "KICK"
        {
            *waveform = Some(Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0e-4,
                delay: 0.0,
                rise: 0.0,
                fall: 0.0,
                width: 2.0e-9,
                period: 0.0,
            });
        }
    }
    circuit
}

/// Settled crossing-estimated period of the ring, the modules.rs way:
/// last few rising crossings of `n1` at half-rail after 250 ns of a
/// 500 ns, 50 ps-step transient.
fn ring_crossing_period(circuit: &Circuit) -> f64 {
    let result = circuit.transient(5.0e-11, 5.0e-7).unwrap();
    let crossings = rising_crossings(&result.times, result.trace("n1").unwrap(), VDD / 2.0);
    let settled: Vec<f64> = crossings
        .iter()
        .copied()
        .filter(|time| *time > 2.5e-7)
        .collect();
    assert!(settled.len() >= 2, "not enough crossings: {settled:?}");
    (settled.last().unwrap() - settled.first().unwrap()) / (settled.len() - 1) as f64
}

#[test]
fn ring_oscillator_autonomous_pss_converges() {
    let circuit = ring_oscillator();
    let estimated = ring_crossing_period(&circuit);
    println!("ring: crossing-estimated period {estimated:e}");

    // N = 200: h ~ 42 ps at the solved period, near the 50 ps fine-step
    // estimate, so the BE period shift is ~0.1% (asserted in the 20% band
    // the modules test uses against its stage-delay prediction).
    let options = AutonomousPssOptions {
        initial_period: estimated,
        steps_per_period: 200,
        ..AutonomousPssOptions::default()
    };
    let solution = circuit
        .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "ring-autonomous: period={:e} phase={:e} shooting={} evals={} newton={} residual={:e}",
        solution.period,
        solution.phase_time,
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.newton_iterations,
        solution.residual_ratio
    );
    assert!(solution.residual_ratio <= 1.0, "residual {solution:?}");
    assert!(
        solution.period_evaluations <= 1_000,
        "evaluations {} over the default budget",
        solution.period_evaluations
    );
    assert!(
        solution.shooting_iterations >= 1,
        "FD Newton over (y, T) never updated: {solution:?}"
    );
    assert!(
        ((solution.period - estimated) / estimated).abs() < 0.2,
        "solved period {} vs crossing estimate {estimated}",
        solution.period
    );
    assert_eq!(solution.times.len(), 201);
    assert_eq!(solution.times[0], 0.0);
    assert!(
        (solution.times.last().unwrap() - solution.period).abs() <= 1e-9 * solution.period,
        "last tau {} vs solved period {}",
        solution.times.last().unwrap(),
        solution.period
    );
    let out = solution.trace("n1").unwrap();
    let minimum = out.iter().copied().fold(f64::INFINITY, f64::min);
    let maximum = out.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    println!("ring-autonomous: n1 swing {minimum}..{maximum}");
    assert!(minimum < 0.2, "output never went low: {minimum}");
    assert!(maximum > 1.8, "output never went high: {maximum}");
    let periodicity = (out.last().unwrap() - out[0]).abs();
    println!("ring-autonomous: endpoint periodicity = {periodicity:e}");
    assert!(periodicity <= 1e-3, "periodicity {periodicity}");

    // Cold (no warmup) and a 2x-off initial guess: the seed crossings
    // re-estimate the period and FD-Newton itself must converge.
    for (label, initial, warmup) in [
        ("cold", estimated, 0),
        ("rough 2x guess", 2.0 * estimated, 2),
    ] {
        let options = AutonomousPssOptions {
            initial_period: initial,
            steps_per_period: 200,
            warmup_periods: warmup,
            ..AutonomousPssOptions::default()
        };
        let solution = circuit
            .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
            .unwrap();
        println!(
            "ring-autonomous {label}: period={:e} shooting={} evals={} residual={:e}",
            solution.period,
            solution.shooting_iterations,
            solution.period_evaluations,
            solution.residual_ratio
        );
        assert!(solution.residual_ratio <= 1.0, "{label}: {solution:?}");
        assert!(
            ((solution.period - estimated) / estimated).abs() < 0.2,
            "{label}: period {} vs estimate {estimated}",
            solution.period
        );
    }
}

fn kick(circuit: &mut Circuit, node: usize, ground: usize, amplitude: f64, width: f64) {
    circuit.current_source("KICK", node, ground, 0.0);
    for element in circuit.elements_mut() {
        if let Element::CurrentSource { name, waveform, .. } = element
            && name == "KICK"
        {
            *waveform = Some(Waveform::Pulse {
                initial: 0.0,
                pulsed: amplitude,
                delay: 0.0,
                rise: 0.0,
                fall: 0.0,
                width,
                period: 0.0,
            });
        }
    }
}

/// Runs autonomous PSS expecting a named rejection containing every needle.
fn expect_autonomous_rejection(
    circuit: &Circuit,
    options: &AutonomousPssOptions,
    needles: &[&str],
) {
    let error = circuit
        .periodic_steady_state_autonomous(options, AccuracyMode::Moderate)
        .expect_err("autonomous PSS must reject this circuit/options");
    let message = error.to_string();
    println!("rejection: {message}");
    for needle in needles {
        assert!(
            message.contains(needle),
            "message lacks '{needle}': {message}"
        );
    }
}

#[test]
fn autonomous_rejections_are_named() {
    let valid = AutonomousPssOptions {
        initial_period: 8.5e-9,
        steps_per_period: 200,
        ..AutonomousPssOptions::default()
    };

    // A driven RC-sine circuit through the autonomous entry: periodic
    // sources belong to the driven entry, by name.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "V1",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, output, 1e3);
        circuit.capacitor("C1", output, ground, 1e-6);
        expect_autonomous_rejection(
            &circuit,
            &AutonomousPssOptions {
                initial_period: 1e-3,
                ..valid
            },
            &["periodic source", "V1", "driven"],
        );
    }

    // Decaying RC: a kick charges the capacitor, which then decays to the
    // fixed point (tau = 1 ns against a 160 ns seed), so the settled seed
    // half is flat -- no limit-cycle candidate.
    {
        let mut circuit = Circuit::new();
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.resistor("R1", output, ground, 1e3);
        circuit.capacitor("C1", output, ground, 1e-12);
        kick(&mut circuit, output, ground, 1e-3, 1e-9);
        expect_autonomous_rejection(
            &circuit,
            &AutonomousPssOptions {
                initial_period: 20e-9,
                ..valid
            },
            &["no limit-cycle candidate", "flat"],
        );
    }

    // Tiny period-evaluation budget on the ring: named non-convergence
    // reporting the best residual seen.
    {
        let circuit = ring_oscillator();
        expect_autonomous_rejection(
            &circuit,
            &AutonomousPssOptions {
                max_period_evaluations: 1,
                ..valid
            },
            &["did not converge", "budget exhausted", "residual_ratio"],
        );
    }

    // Verilog-A element present: same named rejection as driven PSS.
    {
        const VA_RESISTOR: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";
        let module = parse_verilog_a(VA_RESISTOR).unwrap();
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDC", input, ground, 1.0);
        circuit
            .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
            .unwrap();
        circuit.resistor("R2", output, ground, 1e3);
        expect_autonomous_rejection(&circuit, &valid, &["Verilog-A", "idt"]);
    }
}

#[test]
fn lossless_lc_tank_fails_by_name_not_by_success() {
    // Parallel LC (L = 1 uH, C = 10 pF, T0 = 2 pi sqrt(LC) ~ 19.9 ns) kicked
    // into oscillation by a one-shot current pulse. A lossless tank has a
    // whole family of periodic orbits (one per amplitude) and the
    // backward-Euler map dissipates, so no nonzero orbit can satisfy the
    // discrete shooting equations: the run must fail by name inside its
    // budget -- singular/non-convergence, never a hang or a success. No
    // LC detection is special-cased; this is the generic budget path.
    let mut circuit = Circuit::new();
    let node = circuit.node("a");
    let ground = circuit.ground();
    circuit.capacitor("C1", node, ground, 10e-12);
    circuit.inductor("L1", node, ground, 1e-6);
    kick(&mut circuit, node, ground, 1e-2, 1e-9);
    let period0 = 2.0 * std::f64::consts::PI * (1e-6 * 10e-12f64).sqrt();

    let options = AutonomousPssOptions {
        initial_period: period0,
        steps_per_period: 200,
        ..AutonomousPssOptions::default()
    };
    let error = circuit
        .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
        .expect_err("a lossless LC family must not converge to a named success");
    let message = error.to_string();
    println!("lc rejection: {message}");
    assert!(
        message.contains("singular") || message.contains("did not converge"),
        "LC failure is not a named singular/non-convergence error: {message}"
    );
    assert!(message.contains("residual_ratio"), "{message}");
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-pss-auto-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// Stored three-inverter ring schematic (the waveform_source.rs inverter
/// pattern closed into a loop): 1.8 V rail, 10 pF loads, one-shot kick.
fn ring_project() -> PathBuf {
    let root = unique_temp("ring");
    icstudio_project::ProjectStore::create(
        &root,
        "pss-auto-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let mut schematic = Schematic::new("ring")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap();
    let nodes = ["n1", "n2", "n3"];
    for index in 0..3 {
        let input = nodes[index];
        let output = nodes[(index + 1) % 3];
        schematic = schematic
            .with_instance(
                Instance::primitive(
                    format!("MN{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "0", "0"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "1u")
                .unwrap()
                .with_parameter("l", "0.15u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("MP{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap()
                .with_parameter("w", "2u")
                .unwrap()
                .with_parameter("l", "0.15u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("CL{index}"),
                    DeviceKind::Capacitor,
                    nets(&[output, "0"]),
                    "10p",
                )
                .unwrap(),
            )
            .unwrap();
    }
    schematic = schematic
        .with_instance(
            Instance::primitive("KICK", DeviceKind::CurrentSource, nets(&["n1", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,100u,0,0,2n,0")
                .unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    root
}

/// Last `-`-separated segment of a run id: the input hash.
fn run_hash(summary: &icstudio_spice::SimulationSummary) -> &str {
    summary.run_id().rsplit('-').next().unwrap()
}

#[test]
fn simulate_pss_autonomous_end_to_end_identity_and_persisted_manifest() {
    let root = ring_project();
    // Crossing-estimated period of this schematic ring from a fine
    // fixed-step tran on the loaded circuit (~7.80 ns; measured at
    // 2 ps/5 ps steps). The solved period must land in the 20% band.
    let circuit = load_circuit(
        &root,
        "ring",
        icstudio_spice::DEFAULT_DEVICE_PACKAGE,
        icstudio_spice::DEFAULT_MODEL_PACKAGE,
    )
    .unwrap();
    let tran = circuit.transient(5.0e-12, 2.0e-7).unwrap();
    let crossings = rising_crossings(&tran.times, tran.trace("n1").unwrap(), 0.9);
    assert!(crossings.len() >= 3, "schematic ring does not oscillate");
    let tail = &crossings[crossings.len() - 4..];
    let estimated = (tail.last().unwrap() - tail.first().unwrap()) / (tail.len() - 1) as f64;
    println!("schematic ring: crossing-estimated period {estimated:e}");

    let steps: u32 = 200;
    let request = SimulationRequest::pss_autonomous("ring", estimated, steps);
    assert_eq!(
        request.analysis,
        Analysis::PssAutonomous {
            initial_period: estimated,
            steps_per_period: steps,
        }
    );
    assert_eq!(
        Analysis::PssAutonomous {
            initial_period: estimated,
            steps_per_period: steps
        }
        .name(),
        "pss-auto"
    );
    assert_eq!(
        Analysis::Pss {
            period: estimated,
            time_step: estimated / steps as f64
        }
        .name(),
        "pss"
    );

    let summary = run_simulation(&root, &request).unwrap();
    println!("pss-auto summary: {}", summary.to_json());
    assert_eq!(summary.analysis(), "pss-auto");
    let counters = summary.pss().expect("pss counters");
    println!(
        "pss-auto: period={:e} shooting={} evals={} residual={:e}",
        counters.period,
        counters.shooting_iterations,
        counters.period_evaluations,
        counters.residual_ratio
    );
    assert!(counters.residual_ratio <= 1.0, "{counters:?}");
    assert!(counters.period_evaluations <= 1_000);
    assert!(
        ((counters.period - estimated) / estimated).abs() < 0.2,
        "summary period {} vs crossing estimate {estimated}",
        counters.period
    );
    assert_ne!(
        counters.period, estimated,
        "summary period must be the solved period, not the initial guess"
    );
    // The block period is exactly the library solved period for the same
    // bound circuit and options (the simulate layer adds no arithmetic).
    let library = circuit
        .periodic_steady_state_autonomous(
            &AutonomousPssOptions {
                initial_period: estimated,
                steps_per_period: steps as usize,
                ..AutonomousPssOptions::default()
            },
            AccuracyMode::Moderate,
        )
        .unwrap();
    assert_eq!(counters.period, library.period);
    let json = summary.to_json();
    assert!(json.contains("\"analysis\":\"pss-auto\""), "{json}");
    assert!(json.contains("\"pss\":{\"period\":"), "{json}");

    // Identity: the pss-auto hash differs from a tran run at the same
    // step/period scale and from the driven-pss identity at the same
    // parameters (name layer above); repeating the run is stable. Legacy
    // tran/pss identities are pinned unchanged by tests/pss.rs.
    let tran_summary = run_simulation(
        &root,
        &SimulationRequest::tran("ring", estimated / steps as f64, estimated),
    )
    .unwrap();
    assert_eq!(tran_summary.analysis(), "tran");
    assert!(tran_summary.pss().is_none());
    assert_ne!(run_hash(&summary), run_hash(&tran_summary));
    let again = run_simulation(&root, &request).unwrap();
    assert_eq!(again.run_id(), summary.run_id());
    assert_eq!(again.to_json(), summary.to_json());

    // Adaptive step control stays tran-only.
    let error = run_simulation(&root, &request.clone().with_adaptive(true)).unwrap_err();
    assert_eq!(
        error.kind(),
        icstudio_spice::SimulationErrorKind::Request,
        "{error}"
    );
    assert!(
        error
            .message()
            .contains("adaptive is only supported for tran"),
        "{error}"
    );

    // Persisted: the result-set manifest names analysis `pss-auto`.
    let persisted = run_simulation(&root, &request.with_persist(true)).unwrap();
    assert_eq!(persisted.run_id(), summary.run_id());
    assert_eq!(persisted.persisted_run(), Some(summary.run_id()));
    let stored = icstudio_results::ResultStore::open(&results_root(&root).join(summary.run_id()))
        .expect("persisted pss-auto result set");
    assert_eq!(stored.manifest().analysis, "pss-auto");
    assert_eq!(stored.manifest().run_id, summary.run_id());

    let _ = std::fs::remove_dir_all(root);
}
