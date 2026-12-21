//! Mixed-signal (AMS) co-simulation between the analog transient solver and
//! the event-driven digital simulator.
//!
//! # Synchronisation contract
//!
//! Both domains advance on the analog time grid `t_k = k * time_step`
//! (the final point is the exact `stop_time`, with a shortened last
//! interval when `stop_time` is not a multiple of `time_step`):
//!
//! 1. At `t = 0` the digital simulator settles its initial events (DFF
//!    power-on state and any input events stamped `0`), and every D2A bridge
//!    sets its analog voltage source before the operating point is solved.
//! 2. For each `k = 1..=steps` the analog transient solves at `t_k` while the
//!    voltage sources hold the D2A levels from the previous step.
//! 3. Every A2D bridge samples its analog node at `t_k`; when the sampled logic
//!    level changes, it injects a digital input event stamped exactly `t_k`.
//! 4. The digital simulator advances through every event with time `<= t_k`.
//! 5. Every D2A bridge updates its analog voltage source from the new digital
//!    level (`0 -> low`, `1 -> high`; `x`/`z` keep the previous level).
//!
//! So a D2A change takes effect at the next analog step, and no digital event
//! is stamped before the analog sample that caused it. `sync_points` counts
//! the analog steps at which at least one bridge was processed.
//!
//! A D2A bridge is bound to exactly one independent voltage source connected
//! between `analog_node` and ground (`0`); that source must not carry a
//! waveform, because the bridge owns its value. An A2D bridge must name a
//! primary input of the digital circuit. `low` and `high` are the analog logic
//! levels (`low < high`); an A2D threshold must lie inside that window.

use std::collections::BTreeMap;

use crate::digital::{DigitalCircuit, DigitalSimulator, DigitalTrace, Logic};
use crate::{Circuit, Element, SimError, TransientSolution, TransientState};

/// Event cap used by [`ams_cosim`].
pub const AMS_MAX_EVENTS: usize = 1_000_000;
/// Maximum number of analog time steps accepted by one AMS run.
const MAX_AMS_STEPS: usize = 10_000_000;

/// Direction of one mixed-signal bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmsDirection {
    /// Analog node to digital net: the sampled voltage becomes a logic level.
    A2d,
    /// Digital net to analog node: the logic level drives a voltage source.
    D2a,
}

/// One analog/digital boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct AmsBridge {
    /// Analog circuit node observed (A2D) or driven (D2A).
    pub analog_node: String,
    /// Digital net observed (D2A) or driven (A2D).
    pub digital_net: String,
    pub direction: AmsDirection,
    /// A2D switching threshold in volts.
    pub threshold: f64,
    /// Analog level driven for digital `0` (D2A).
    pub low: f64,
    /// Analog level driven for digital `1` (D2A).
    pub high: f64,
}

/// The result of one mixed-signal run.
#[derive(Debug, Clone, PartialEq)]
pub struct AmsResult {
    pub analog: TransientSolution,
    pub digital: DigitalTrace,
    /// Analog steps at which at least one bridge was synchronised.
    pub sync_points: usize,
}

/// Runs AMS co-simulation with [`AMS_MAX_EVENTS`] as the digital event cap.
#[allow(clippy::too_many_arguments)]
pub fn ams_cosim(
    circuit: &Circuit,
    digital: &DigitalCircuit,
    bridges: &[AmsBridge],
    time_step: f64,
    stop_time: f64,
    inputs: BTreeMap<String, Vec<(f64, Logic)>>,
) -> Result<AmsResult, SimError> {
    ams_cosim_with_cap(
        circuit,
        digital,
        bridges,
        time_step,
        stop_time,
        inputs,
        AMS_MAX_EVENTS,
    )
}

/// [`ams_cosim`] with an explicit digital event cap.
#[allow(clippy::too_many_arguments)]
pub fn ams_cosim_with_cap(
    circuit: &Circuit,
    digital: &DigitalCircuit,
    bridges: &[AmsBridge],
    time_step: f64,
    stop_time: f64,
    inputs: BTreeMap<String, Vec<(f64, Logic)>>,
    max_events: usize,
) -> Result<AmsResult, SimError> {
    if !time_step.is_finite() || time_step <= 0.0 || !stop_time.is_finite() || stop_time <= 0.0 {
        return Err(SimError(
            "AMS time step and stop time must be positive".to_string(),
        ));
    }
    // Land exactly on `stop_time`: `ceil` intervals with the last one
    // shortened to `stop - (steps - 1) * step`, mirroring the fixed-step
    // transient grid. A ratio within 1e-9 (relative) of an integer is
    // that integer, so exactly divisible grids keep their historic count.
    let ratio = stop_time / time_step;
    let nearest = ratio.round();
    let steps_f = if nearest >= 1.0 && (ratio - nearest).abs() <= 1e-9 * ratio.max(1.0) {
        nearest
    } else {
        ratio.ceil()
    };
    if !steps_f.is_finite() || steps_f < 1.0 || steps_f > MAX_AMS_STEPS as f64 {
        return Err(SimError("AMS step count is out of range".to_string()));
    }
    let steps = steps_f as usize;
    digital.validate().map_err(|error| SimError(error.0))?;

    // Resolve every bridge once: analog node index, and for D2A the element
    // index of the voltage source it owns.
    let mut analog_index = Vec::with_capacity(bridges.len());
    let mut d2a_sources: Vec<(usize, usize)> = Vec::new();
    let known_nets = digital.nets();
    for (bridge_index, bridge) in bridges.iter().enumerate() {
        let node = circuit
            .node_names()
            .iter()
            .position(|name| name == &bridge.analog_node)
            .ok_or_else(|| {
                SimError(format!(
                    "bridge {}: unknown analog node '{}'",
                    bridge_index, bridge.analog_node
                ))
            })?;
        analog_index.push(node);
        if !known_nets.contains(&bridge.digital_net) {
            return Err(SimError(format!(
                "bridge {}: unknown digital net '{}'",
                bridge_index, bridge.digital_net
            )));
        }
        if !bridge.threshold.is_finite()
            || !bridge.low.is_finite()
            || !bridge.high.is_finite()
            || bridge.low >= bridge.high
        {
            return Err(SimError(format!(
                "bridge {bridge_index}: threshold, low, and high must be finite with low < high"
            )));
        }
        match bridge.direction {
            AmsDirection::A2d => {
                if !digital.inputs.contains(&bridge.digital_net) {
                    return Err(SimError(format!(
                        "bridge {bridge_index}: A2D target '{}' is not a digital input",
                        bridge.digital_net
                    )));
                }
                if bridge.threshold < bridge.low || bridge.threshold > bridge.high {
                    return Err(SimError(format!(
                        "bridge {bridge_index}: A2D threshold must lie between low and high"
                    )));
                }
            }
            AmsDirection::D2a => {
                let mut found = None;
                for (element_index, element) in circuit.elements().iter().enumerate() {
                    if let Element::VoltageSource {
                        positive,
                        negative,
                        waveform,
                        ..
                    } = element
                        && *positive == node
                        && *negative == circuit.ground()
                    {
                        if waveform.is_some() {
                            return Err(SimError(format!(
                                "bridge {bridge_index}: D2A source at '{}' must not have a waveform",
                                bridge.analog_node
                            )));
                        }
                        if found.is_some() {
                            return Err(SimError(format!(
                                "bridge {bridge_index}: more than one voltage source drives '{}'",
                                bridge.analog_node
                            )));
                        }
                        found = Some(element_index);
                    }
                }
                let element = found.ok_or_else(|| {
                    SimError(format!(
                        "bridge {bridge_index}: no voltage source from '{}' to ground",
                        bridge.analog_node
                    ))
                })?;
                d2a_sources.push((bridge_index, element));
            }
        }
    }

    let mut circuit = circuit.clone();
    let mut simulator =
        DigitalSimulator::new(digital, max_events, stop_time).map_err(|error| SimError(error.0))?;
    for (net, waveform) in &inputs {
        let mut waveform = waveform.clone();
        waveform.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (time, value) in waveform {
            simulator
                .schedule_input(net, time, value)
                .map_err(|error| SimError(error.0))?;
        }
    }
    simulator
        .advance_to(0.0)
        .map_err(|error| SimError(error.0))?;
    apply_d2a(&mut circuit, bridges, &d2a_sources, &simulator);

    let mut x_prev = circuit.operating_point()?.x();
    // Verilog-A dynamic-operator state at the operating point.
    let initial = vec![None; circuit.elements().len()];
    let mut committed = circuit.verilog_a_dynamics(&x_prev, &initial, None)?;
    let mut times = vec![0.0];
    let mut traces: BTreeMap<String, Vec<f64>> = circuit
        .node_names()
        .iter()
        .map(|name| (name.clone(), vec![0.0]))
        .collect();
    for (index, name) in circuit.node_names().iter().enumerate() {
        traces.get_mut(name).expect("node trace exists")[0] =
            if index == 0 { 0.0 } else { x_prev[index - 1] };
    }

    let mut a2d_last: Vec<Option<Logic>> = vec![None; bridges.len()];
    let mut sync_points = 0usize;
    for step in 1..=steps {
        // The final interval lands exactly on `stop_time` and integrates
        // with its true shortened size, like the fixed-step transient.
        let (time, step_dt) = if step == steps {
            (stop_time, stop_time - (steps - 1) as f64 * time_step)
        } else {
            (step as f64 * time_step, time_step)
        };
        let transient = TransientState {
            time_step: step_dt,
            committed: &committed,
            previous: &x_prev,
        };
        let solution = circuit.newton(
            x_prev.clone(),
            Some(time),
            1.0,
            Some(&transient),
            |system, iteration| {
                circuit.stamp_transient_companions(system, &x_prev, step_dt, iteration)
            },
        )?;
        x_prev = solution.x();
        committed = circuit.verilog_a_dynamics(&x_prev, &committed, Some(step_dt))?;
        times.push(time);
        for (index, name) in circuit.node_names().iter().enumerate() {
            let value = if index == 0 { 0.0 } else { x_prev[index - 1] };
            traces.get_mut(name).expect("node trace exists").push(value);
        }

        for (bridge_index, bridge) in bridges.iter().enumerate() {
            if bridge.direction != AmsDirection::A2d {
                continue;
            }
            let voltage = solution.voltage_at(analog_index[bridge_index]);
            let logic = if voltage >= bridge.threshold {
                Logic::One
            } else {
                Logic::Zero
            };
            if a2d_last[bridge_index] != Some(logic) {
                a2d_last[bridge_index] = Some(logic);
                simulator
                    .schedule_input(&bridge.digital_net, time, logic)
                    .map_err(|error| SimError(error.0))?;
            }
        }
        simulator
            .advance_to(time)
            .map_err(|error| SimError(error.0))?;
        apply_d2a(&mut circuit, bridges, &d2a_sources, &simulator);
        if !bridges.is_empty() {
            sync_points += 1;
        }
    }

    Ok(AmsResult {
        analog: TransientSolution { times, traces },
        digital: simulator.finish(),
        sync_points,
    })
}

/// Writes the current digital level of every D2A bridge into its voltage
/// source. `x`/`z` keep the previously driven level.
fn apply_d2a(
    circuit: &mut Circuit,
    bridges: &[AmsBridge],
    sources: &[(usize, usize)],
    simulator: &DigitalSimulator<'_>,
) {
    for (bridge_index, element_index) in sources {
        let bridge = &bridges[*bridge_index];
        let level = match simulator.value(&bridge.digital_net) {
            Logic::One => Some(bridge.high),
            Logic::Zero => Some(bridge.low),
            Logic::X | Logic::Z => None,
        };
        if let Some(level) = level
            && let Element::VoltageSource { dc, .. } = &mut circuit.elements[*element_index]
        {
            *dc = level;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(analog_node: &str, digital_net: &str, direction: AmsDirection) -> AmsBridge {
        AmsBridge {
            analog_node: analog_node.to_string(),
            digital_net: digital_net.to_string(),
            direction,
            threshold: 0.5,
            low: 0.0,
            high: 1.0,
        }
    }

    fn assert_on_grid(times: &[(f64, Logic)], time_step: f64) {
        for (time, _) in times {
            let step = time / time_step;
            assert!(
                (step - step.round()).abs() < 1e-9,
                "event time {time} is not a multiple of {time_step}"
            );
        }
    }

    #[test]
    fn analog_threshold_crossing_toggles_the_digital_net() {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        circuit.voltage_pulse("V1", input, 0, 0.0, 1.0, 1e-6, 0.1e-6, 1e-6, 0.0);
        let digital =
            DigitalCircuit::parse("circuit sense\ninput a\noutput y\ngate g1 buf y a\n").unwrap();
        let bridges = vec![bridge("in", "a", AmsDirection::A2d)];
        let time_step = 0.1e-6;
        let result = ams_cosim(
            &circuit,
            &digital,
            &bridges,
            time_step,
            3e-6,
            BTreeMap::new(),
        )
        .unwrap();
        let y = result.digital.transitions("y");
        // The first sample resolves the unknown input to 0 at 0.1 us; the
        // 0.5 V rising crossing is at 1.05 us, so the first sample at or above
        // it is the grid point at 1.1 us. The pulse falls back at 2.2 us.
        assert_eq!(y.len(), 3, "{y:?}");
        assert_eq!(y[0], (1.0 * time_step, Logic::Zero));
        assert_eq!(y[1], (11.0 * time_step, Logic::One));
        assert_eq!(y[2], (22.0 * time_step, Logic::Zero));
        assert_eq!(result.sync_points, 30);
        assert_eq!(result.analog.times.len(), 31);
    }

    #[test]
    fn digital_output_drives_the_analog_rc_to_the_high_level() {
        let mut circuit = Circuit::new();
        let drive = circuit.node("drive");
        let out = circuit.node("out");
        circuit.voltage_source("V1", drive, 0, 0.0);
        circuit.resistor("R1", drive, out, 1e3);
        circuit.capacitor("C1", out, 0, 1e-9);
        let digital =
            DigitalCircuit::parse("circuit dac\ninput d\noutput q\ngate g1 buf q d\n").unwrap();
        let bridges = vec![bridge("drive", "q", AmsDirection::D2a)];
        let time_step = 0.1e-6;
        let mut inputs = BTreeMap::new();
        inputs.insert(
            "d".to_string(),
            vec![(0.0, Logic::Zero), (5.0 * time_step, Logic::One)],
        );
        let result = ams_cosim(&circuit, &digital, &bridges, time_step, 10e-6, inputs).unwrap();
        let drive_trace = result.analog.traces.get("drive").unwrap();
        // The D2A update lands after the solve at the event time, so the
        // source is still low there and high one step later. The analog solve
        // is iterative (dense or sparse), so compare at solver accuracy
        // instead of bit equality.
        assert!(drive_trace[5].abs() < 1e-9, "{}", drive_trace[5]);
        assert!((drive_trace[6] - 1.0).abs() < 1e-9, "{}", drive_trace[6]);
        assert!(
            (*drive_trace.last().unwrap() - 1.0).abs() < 1e-9,
            "{}",
            drive_trace.last().unwrap()
        );
        let final_out = *result.analog.traces.get("out").unwrap().last().unwrap();
        // R*C = 1 us and about 8.5 us of charging remain: within 0.1% of 1 V.
        assert!((final_out - 1.0).abs() < 1e-2, "{final_out}");
        assert_eq!(result.sync_points, 100);
    }

    fn round_trip() -> (Circuit, DigitalCircuit, Vec<AmsBridge>, f64) {
        let mut circuit = Circuit::new();
        let sense = circuit.node("sense");
        let drive = circuit.node("drive");
        let out = circuit.node("out");
        circuit.voltage_pulse("V1", sense, 0, 0.0, 1.0, 1e-6, 0.1e-6, 2e-6, 0.0);
        circuit.voltage_source("V2", drive, 0, 0.0);
        circuit.resistor("R1", drive, out, 1e3);
        circuit.capacitor("C1", out, 0, 1e-9);
        let digital =
            DigitalCircuit::parse("circuit mixed\ninput a\noutput q\ngate g1 not q a\n").unwrap();
        let bridges = vec![
            bridge("sense", "a", AmsDirection::A2d),
            bridge("drive", "q", AmsDirection::D2a),
        ];
        (circuit, digital, bridges, 0.1e-6)
    }

    #[test]
    fn a2d_to_digital_to_d2a_round_trip() {
        let (circuit, digital, bridges, time_step) = round_trip();
        let result = ams_cosim(
            &circuit,
            &digital,
            &bridges,
            time_step,
            5e-6,
            BTreeMap::new(),
        )
        .unwrap();
        let a = result.digital.transitions("a");
        let q = result.digital.transitions("q");
        // The first sample resolves the unknown input to 0; the rising and
        // falling threshold crossings then flip it.
        assert_eq!(a.len(), 3, "{a:?}");
        assert_eq!(a[0].1, Logic::Zero);
        assert_eq!(a[1].1, Logic::One);
        assert_eq!(a[2].1, Logic::Zero);
        assert_eq!(q.len(), 3, "{q:?}");
        assert_eq!(q[0], (a[0].0, Logic::One));
        assert_eq!(q[1], (a[1].0, Logic::Zero));
        assert_eq!(q[2], (a[2].0, Logic::One));
        let final_out = *result.analog.traces.get("out").unwrap().last().unwrap();
        assert!(final_out > 0.5, "{final_out}");
        assert_eq!(result.sync_points, 50);
    }

    #[test]
    fn synchronised_time_is_monotonic_and_events_never_precede_their_cause() {
        let (circuit, digital, bridges, time_step) = round_trip();
        let result = ams_cosim(
            &circuit,
            &digital,
            &bridges,
            time_step,
            5e-6,
            BTreeMap::new(),
        )
        .unwrap();
        for pair in result.analog.times.windows(2) {
            assert!(pair[1] > pair[0], "{:?}", pair);
        }
        for transitions in result.digital.transitions.values() {
            assert_on_grid(transitions, time_step);
            for pair in transitions.windows(2) {
                assert!(pair[1].0 >= pair[0].0, "{transitions:?}");
            }
        }
        // The A2D sample that first reads 1 happens at or after the 1.05 us
        // analog crossing, and the digital response never precedes it.
        let crossing = 1.05e-6;
        let a_one = result
            .digital
            .transitions("a")
            .iter()
            .find(|(_, value)| *value == Logic::One)
            .unwrap()
            .0;
        assert!(a_one >= crossing, "{a_one}");
        let q_zero = result
            .digital
            .transitions("q")
            .iter()
            .find(|(_, value)| *value == Logic::Zero)
            .unwrap()
            .0;
        assert!(q_zero >= a_one, "{q_zero} < {a_one}");
        assert!(result.analog.times.last().unwrap() >= &q_zero);
    }

    #[test]
    fn bridges_are_validated() {
        let mut circuit = Circuit::new();
        let node = circuit.node("in");
        circuit.voltage_source("V1", node, 0, 0.0);
        let digital =
            DigitalCircuit::parse("circuit d\ninput a\noutput y\ngate g1 buf y a\n").unwrap();
        let inputs = BTreeMap::new();
        // Unknown analog node.
        let bad = vec![bridge("missing", "a", AmsDirection::A2d)];
        assert!(ams_cosim(&circuit, &digital, &bad, 1e-9, 1e-8, inputs.clone()).is_err());
        // Unknown digital net.
        let bad = vec![bridge("in", "missing", AmsDirection::A2d)];
        assert!(ams_cosim(&circuit, &digital, &bad, 1e-9, 1e-8, inputs.clone()).is_err());
        // A2D target is not a primary input.
        let bad = vec![bridge("in", "y", AmsDirection::A2d)];
        assert!(ams_cosim(&circuit, &digital, &bad, 1e-9, 1e-8, inputs.clone()).is_err());
        // Threshold outside the logic window.
        let mut out_of_window = bridge("in", "a", AmsDirection::A2d);
        out_of_window.threshold = 2.0;
        assert!(
            ams_cosim(
                &circuit,
                &digital,
                &[out_of_window],
                1e-9,
                1e-8,
                inputs.clone()
            )
            .is_err()
        );
        // D2A needs a source from the analog node to ground.
        let bad = vec![bridge("in", "y", AmsDirection::D2a)];
        circuit = Circuit::new();
        assert!(ams_cosim(&circuit, &digital, &bad, 1e-9, 1e-8, inputs).is_err());
    }
}
