//! Oracle adapter tests: deck generation, output parsing, and optional
//! differential operating-point checks against ngspice/Xyce.
//!
//! The differential tests are corroboration only (constitution §15.3): they
//! skip with an explicit message when the engine binary is absent, and the
//! Docker path is opt-in through `ICSTUDIO_ORACLE_DOCKER=1` because it pulls an
//! image and installs ngspice over the network.

use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use icstudio_spice::oracle::{
    OracleEngine, available, parse_operating_point, run_operating_point, sanitized_node_names,
};
use icstudio_spice::{Circuit, DiodeModel, MosfetModel};

fn divider() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);
    circuit
}

fn rc() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 5.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit
}

fn current_source_bias() -> Circuit {
    let mut circuit = Circuit::new();
    let node = circuit.node("bias");
    let ground = circuit.ground();
    circuit.current_source("I1", node, ground, 1e-3);
    circuit.resistor("R1", node, ground, 1000.0);
    circuit
}

fn every_device() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit.inductor("L1", middle, ground, 1e-3);
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit.current_source("I1", middle, ground, 1e-3);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit.mosfet(
        "M1",
        output,
        input,
        ground,
        ground,
        2.0,
        1e-6,
        MosfetModel::nmos(0.4, 1e-3),
    );
    circuit
}

#[test]
fn deck_has_a_title_one_line_per_element_and_an_end_card() {
    let deck = every_device()
        .to_spice_deck(OracleEngine::Ngspice, ".op")
        .unwrap();
    let lines: Vec<&str> = deck.lines().collect();
    assert!(
        lines[0].starts_with("* ICStudio oracle deck"),
        "title line: {}",
        lines[0]
    );
    for expected in [
        "R1 in out 1e3",
        "C1 out 0 1e-6",
        "L1 mid 0 1e-3",
        "V1 in 0 dc 1e1",
        // The native engine injects current into `positive`; SPICE injects
        // into the second node, so the terminals are swapped.
        "I1 0 mid dc 1e-3",
        "D1 out 0 DMODEL5",
        "M1 out in 0 0 MMODEL6 W=2e0 L=1e-6",
    ] {
        assert!(
            lines.contains(&expected),
            "missing element line '{expected}' in:\n{deck}"
        );
    }
    assert_eq!(Some(&".end"), lines.last());
}

#[test]
fn mosfet_and_diode_model_cards_carry_the_model_parameters() {
    let mut circuit = Circuit::new();
    let drain = circuit.node("d");
    let gate = circuit.node("g");
    let source = circuit.node("s");
    let bulk = circuit.node("b");
    let mut model = MosfetModel::nmos(0.4, 1e-3);
    model.lambda = 0.05;
    model.gamma = 0.5;
    model.phi = 0.7;
    circuit.mosfet("M1", drain, gate, source, bulk, 2.0, 1e-6, model);
    circuit.diode("D1", drain, source, DiodeModel::default());

    let deck = circuit.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    assert!(
        deck.contains(
            ".model MMODEL0 NMOS (LEVEL=1 VTO=4e-1 KP=1e-3 LAMBDA=5e-2 GAMMA=5e-1 PHI=7e-1)"
        ),
        "{deck}"
    );
    assert!(deck.contains(".model DMODEL1 D (IS=1e-14 N=1e0)"), "{deck}");

    let mut circuit = Circuit::new();
    let drain = circuit.node("d");
    let gate = circuit.node("g");
    let source = circuit.node("s");
    let bulk = circuit.node("b");
    circuit.mosfet(
        "M1",
        drain,
        gate,
        source,
        bulk,
        1.0,
        1.0,
        MosfetModel::pmos(0.5, 2e-3),
    );
    let deck = circuit.to_spice_deck(OracleEngine::Xyce, ".op").unwrap();
    // SPICE PMOS models use a negative threshold.
    assert!(
        deck.contains(".model MMODEL0 PMOS (LEVEL=1 VTO=-5e-1 KP=2e-3"),
        "{deck}"
    );
}

#[test]
fn analysis_section_is_emitted_per_engine() {
    let circuit = divider();
    let ngspice = circuit.to_spice_deck(OracleEngine::Ngspice, "").unwrap();
    assert!(ngspice.lines().any(|line| line.trim() == ".op"));
    assert!(
        ngspice
            .contains(".control\nop\nwrdata icstudio_oracle.dat all\nprint v(in) v(out)\n.endc\n"),
        "{ngspice}"
    );

    let xyce = circuit.to_spice_deck(OracleEngine::Xyce, "").unwrap();
    assert!(xyce.lines().any(|line| line.trim() == ".op"));
    assert!(xyce.contains(".print dc v(in) v(out)"), "{xyce}");
    assert!(!xyce.contains(".control"));

    let custom = circuit
        .to_spice_deck(OracleEngine::Ngspice, ".dc V1 0 10 1")
        .unwrap();
    assert!(custom.contains(".dc V1 0 10 1"), "{custom}");
}

#[test]
fn node_names_are_sanitized_deterministically() {
    let mut circuit = Circuit::new();
    let a = circuit.node("in net");
    let b = circuit.node("in-net");
    let c = circuit.node("1v");
    let d = circuit.node("in_net");
    let ground = circuit.ground();
    circuit.resistor("R1", a, ground, 1.0);
    circuit.resistor("R2", b, ground, 1.0);
    circuit.resistor("R3", c, ground, 1.0);
    circuit.resistor("R4", d, ground, 1.0);

    let names = sanitized_node_names(&circuit);
    assert_eq!(
        vec!["0", "in_net", "in_net_1", "n1v", "in_net_2"],
        names.iter().map(String::as_str).collect::<Vec<_>>()
    );

    let first = circuit.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    let second = circuit.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    assert_eq!(first, second, "deck generation must be deterministic");
    for expected in [
        "R1 in_net 0 1e0",
        "R2 in_net_1 0 1e0",
        "R3 n1v 0 1e0",
        "R4 in_net_2 0 1e0",
    ] {
        assert!(first.lines().any(|line| line == expected), "{first}");
    }
}

#[test]
fn parses_ngspice_named_values() {
    let output = "\
Circuit: * ICStudio oracle deck (ngspice)

v(in) = 1.000000e+01
v(out) = 5.000000e+00
vin#branch = -5.000000e-03
";
    let voltages = parse_operating_point(OracleEngine::Ngspice, output);
    assert_eq!(Some(10.0), voltages.get("in").copied());
    assert_eq!(Some(5.0), voltages.get("out").copied());
    assert!(!voltages.contains_key("vin#branch"));
}

#[test]
fn parses_node_voltage_tables() {
    let output = "\
Node                                   Voltage
----                                   -------
in                                     1.000000e+01
out                                    5.000000e+00

Voltage source                         Current
----                                   -------
v1#branch                              -5.000000e-03
";
    for engine in [OracleEngine::Ngspice, OracleEngine::Xyce] {
        let voltages = parse_operating_point(engine, output);
        assert_eq!(Some(10.0), voltages.get("in").copied());
        assert_eq!(Some(5.0), voltages.get("out").copied());
        assert!(!voltages.contains_key("v1#branch"), "{engine:?}");
    }
}

#[test]
fn parses_xyce_bias_point_and_print_tables() {
    let bias = "\
Operating point information:

Node                    Voltage
----                    -------
V(1)                   1.000000e+00
V(2)                   5.000000e+00
";
    let voltages = parse_operating_point(OracleEngine::Xyce, bias);
    assert_eq!(Some(1.0), voltages.get("1").copied());
    assert_eq!(Some(5.0), voltages.get("2").copied());

    let prn = "\
Index   TIME            V(in)            V(out)
0       0.000000e+00    1.000000e+00    5.000000e+00
";
    let voltages = parse_operating_point(OracleEngine::Xyce, prn);
    assert_eq!(Some(1.0), voltages.get("in").copied());
    assert_eq!(Some(5.0), voltages.get("out").copied());
}

/// Compares every native non-ground node against the oracle within a 1e-6
/// relative tolerance plus a 1 nV absolute floor.
fn compare_with_native(circuit: &Circuit, engine: OracleEngine) {
    let native = circuit.operating_point().unwrap();
    let report = run_operating_point(circuit, engine).unwrap();
    assert_eq!(engine, report.engine);
    for name in circuit.node_names().iter().skip(1) {
        let expected = native.voltage(name).unwrap();
        let actual = report.node_voltages.get(name).unwrap_or_else(|| {
            panic!(
                "{} report is missing node '{name}': {:?}",
                engine.name(),
                report.node_voltages
            )
        });
        let tolerance = 1e-6 * expected.abs() + 1e-9;
        assert!(
            (actual - expected).abs() <= tolerance,
            "{} node '{name}': oracle {actual} vs native {expected}",
            engine.name()
        );
    }
}

#[test]
fn operating_point_matches_ngspice_when_available() {
    let engine = OracleEngine::Ngspice;
    if !available(engine) {
        println!("skipping {}: binary not found", engine.name());
        return;
    }
    for circuit in [divider(), rc(), current_source_bias()] {
        compare_with_native(&circuit, engine);
    }
}

#[test]
fn operating_point_matches_xyce_when_available() {
    let engine = OracleEngine::Xyce;
    if !available(engine) {
        println!("skipping {}: binary not found", engine.name());
        return;
    }
    for circuit in [divider(), rc()] {
        compare_with_native(&circuit, engine);
    }
}

/// One optional real-ngspice path through Docker. Opt in with
/// `ICSTUDIO_ORACLE_DOCKER=1`; it is skipped (never failed) when Docker or the
/// network is unavailable. The host is never modified: the container is
/// throwaway and only a temporary directory is mounted.
#[test]
fn ngspice_docker_oracle_when_opted_in() {
    if std::env::var("ICSTUDIO_ORACLE_DOCKER").ok().as_deref() != Some("1") {
        println!("skipping ngspice docker oracle: set ICSTUDIO_ORACLE_DOCKER=1 to opt in");
        return;
    }
    match Command::new("docker")
        .arg("info")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
    {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            println!(
                "skipping ngspice docker oracle: docker info failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            return;
        }
        Err(error) => {
            println!("skipping ngspice docker oracle: docker is unavailable: {error}");
            return;
        }
    }

    for circuit in [divider(), current_source_bias()] {
        if !compare_with_docker_ngspice(&circuit) {
            break;
        }
    }
}

/// Runs one deck through the throwaway container and compares the parsed
/// result with the native engine. Returns `false` when Docker or the network
/// failed (the caller then stops instead of retrying).
fn compare_with_docker_ngspice(circuit: &Circuit) -> bool {
    let native = circuit.operating_point().unwrap();
    let deck = circuit.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    let directory = unique_dir("docker");
    std::fs::write(directory.join("deck.sp"), &deck).unwrap();
    let container = format!("icstudio-oracle-{}", std::process::id());
    let volume = format!("{}:/work", directory.display());
    let script =
        "apt-get update -qq && apt-get install -y -qq ngspice && cd /work && ngspice -b deck.sp";
    let mut command = Command::new("docker");
    command
        .arg("run")
        .arg("--rm")
        .arg("--name")
        .arg(&container)
        .arg("-v")
        .arg(&volume)
        .arg("debian:bookworm-slim")
        .arg("sh")
        .arg("-c")
        .arg(script);

    let result = run_with_timeout(&mut command, Duration::from_secs(300));
    let _ = std::fs::remove_dir_all(&directory);
    match result {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let parsed = parse_operating_point(OracleEngine::Ngspice, &text);
            let names = sanitized_node_names(circuit);
            for (index, name) in circuit.node_names().iter().enumerate().skip(1) {
                let actual = parsed
                    .iter()
                    .find(|(node, _)| node.eq_ignore_ascii_case(&names[index]))
                    .map(|(_, value)| *value)
                    .unwrap_or_else(|| {
                        panic!("docker ngspice output is missing node '{name}': {text}")
                    });
                let expected = native.voltage(name).unwrap();
                let tolerance = 1e-6 * expected.abs() + 1e-9;
                assert!(
                    (actual - expected).abs() <= tolerance,
                    "docker ngspice node '{name}': oracle {actual} vs native {expected}"
                );
            }
            true
        }
        Ok(output) => {
            println!(
                "skipping ngspice docker oracle: docker run failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            false
        }
        Err(error) => {
            let _ = Command::new("docker")
                .arg("rm")
                .arg("-f")
                .arg(&container)
                .output();
            println!("skipping ngspice docker oracle: {error}");
            false
        }
    }
}

fn unique_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // CARGO_TARGET_TMPDIR lives inside the workspace, which Docker Desktop
    // shares; a directory under /var/folders is not visible to the container.
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "icstudio-oracle-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

struct RunOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Poll-based timeout so a hung `docker run` (network stall) cannot hang the
/// whole test suite.
fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<RunOutput, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start docker: {error}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdout_reader = std::thread::spawn(move || read_all(stdout));
    let stderr_reader = std::thread::spawn(move || read_all(stderr));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(format!(
                        "docker run timed out after {} s",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed while waiting for docker: {error}"));
            }
        }
    };
    Ok(RunOutput {
        status,
        stdout: stdout_reader.join().unwrap_or_default(),
        stderr: stderr_reader.join().unwrap_or_default(),
    })
}

fn read_all(mut reader: impl std::io::Read) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer);
    buffer
}
