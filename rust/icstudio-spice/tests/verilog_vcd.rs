//! Integration: Verilog source -> digital simulation -> VCD export -> VCD
//! import, checking that the imported waveform matches the simulator
//! transitions at the same times.

use std::collections::BTreeMap;

use icstudio_results::read_vcd;
use icstudio_spice::{Logic, parse_verilog};

fn numeric(value: Logic) -> f64 {
    match value {
        Logic::Zero => 0.0,
        Logic::One => 1.0,
        Logic::X | Logic::Z => f64::NAN,
    }
}

#[test]
fn verilog_dff_toggle_round_trips_through_vcd() {
    let circuit = parse_verilog(
        "\
module toggle(input clk, output reg q);
  always @(posedge clk) q <= ~q;
endmodule
",
    )
    .unwrap();
    let clock = vec![
        (0.0, Logic::Zero),
        (5.0, Logic::One),
        (10.0, Logic::Zero),
        (15.0, Logic::One),
        (20.0, Logic::Zero),
        (25.0, Logic::One),
    ];
    let mut inputs = BTreeMap::new();
    inputs.insert("clk".to_string(), clock);
    let trace = circuit.simulate(inputs, 30.0, 10_000).unwrap();
    // q is 0 at power-on and toggles on every rising edge.
    assert_eq!(
        trace.transitions("q"),
        [
            (0.0, Logic::Zero),
            (5.0, Logic::One),
            (15.0, Logic::Zero),
            (25.0, Logic::One)
        ]
    );

    let vcd = trace.to_vcd();
    assert!(vcd.contains("$timescale 1ns $end"), "{vcd}");
    assert!(vcd.contains("$scope module top $end"), "{vcd}");
    assert!(vcd.contains("$var wire 1 "), "{vcd}");
    assert!(vcd.contains(" q $end"), "{vcd}");
    assert!(vcd.contains("$enddefinitions $end"), "{vcd}");

    let imported = read_vcd(&vcd).unwrap();
    // The imported value at every union-axis point equals the simulator value
    // held at that time (unknown before the first transition).
    let held = |transitions: &[(f64, Logic)], time: f64| {
        let mut value = f64::NAN;
        for (at, logic) in transitions {
            if *at <= time {
                value = numeric(*logic);
            }
        }
        value
    };
    for (net, transitions) in &trace.transitions {
        let signal = &imported.signals()[&format!("top.{net}")];
        assert_eq!(signal.unit, "logic");
        for (index, time) in signal.axis.iter().enumerate() {
            let expected = held(transitions, *time);
            let actual = signal.values[index];
            if expected.is_nan() {
                assert!(
                    actual.is_nan(),
                    "{net} at {time}: expected unknown, got {actual}"
                );
            } else {
                assert_eq!(actual, expected, "{net} at {time}");
            }
        }
    }
}
