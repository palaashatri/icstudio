//! M4 end-to-end experiment: a CMOS inverter measured through a deterministic
//! corner sweep (TT/FF/SS) and a Monte Carlo of the n-channel `VTH0`, both
//! driven by `icstudio-models` cards and summarised by `icstudio-experiment`.

use std::collections::BTreeMap;

use icstudio_experiment::{Corner, Distribution, MonteCarlo, Summary, Variation, run_corners};
use icstudio_models::Bsim4Subset;
use icstudio_spice::{Circuit, Element, MosfetModel};

/// Level-1 transconductance parameter shared by both devices (A/V^2).
const KP: f64 = 1.0e-3;
/// Nominal p-channel threshold magnitude (V).
const VTH_P: f64 = 0.5;
/// Channel-length modulation of the Level-1 devices. A finite output
/// conductance matters here: with `lambda = 0` and both devices saturated the
/// inverter has a continuum of DC solutions and the switching threshold is
/// not defined.
const LAMBDA: f64 = 0.05;

/// A CMOS inverter with the given supply and zero-bias thresholds.
fn inverter(supply: f64, vth_n: f64, vth_p: f64) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, supply);
    circuit.voltage_source("VIN", input, ground, 0.0);
    let nmos = MosfetModel {
        lambda: LAMBDA,
        ..MosfetModel::nmos(vth_n, KP)
    };
    let pmos = MosfetModel {
        lambda: LAMBDA,
        ..MosfetModel::pmos(vth_p, KP)
    };
    circuit.mosfet("MN", output, input, ground, ground, 1.0, 1.0, nmos);
    circuit.mosfet("MP", output, input, vdd, vdd, 1.0, 1.0, pmos);
    circuit
}

/// Sets the DC value of the input source.
fn set_input(mut circuit: Circuit, vin: f64) -> Circuit {
    for element in circuit.elements_mut() {
        if let Element::VoltageSource { name, dc, .. } = element
            && name == "VIN"
        {
            *dc = vin;
        }
    }
    circuit
}

/// The inverter output at `vin`, from a DC operating point.
fn output_at(circuit: &Circuit, vin: f64) -> f64 {
    set_input(circuit.clone(), vin)
        .operating_point()
        .unwrap()
        .voltage("out")
        .unwrap()
}

/// Switching threshold `VM`: the input voltage where `Vout = Vin`.
///
/// A coarse `dc_sweep` brackets the crossing (the transfer curve is
/// monotone), then bisection on `operating_point` refines it to a
/// deterministic 2^-32 of the supply.
fn switching_threshold(circuit: &Circuit, supply: f64) -> f64 {
    let points = circuit
        .dc_sweep("VIN", 0.0, supply, supply / 100.0)
        .unwrap();
    let mut bracket = None;
    let mut previous: Option<(f64, f64)> = None;
    for (vin, solution) in &points {
        let difference = solution.voltage("out").unwrap() - vin;
        if let Some((v0, d0)) = previous
            && d0 > 0.0
            && difference <= 0.0
        {
            bracket = Some((v0, *vin));
            break;
        }
        previous = Some((*vin, difference));
    }
    let (mut low, mut high) = bracket.expect("the inverter output never crosses the input");
    for _ in 0..32 {
        let middle = 0.5 * (low + high);
        if output_at(circuit, middle) - middle > 0.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
    0.5 * (low + high)
}

/// Synthetic corner set for the reference experiment (not PDK data): FF is the
/// fast corner (lower n-channel VTH0, higher supply) and SS the slow corner.
fn corners() -> Vec<Corner> {
    let corner = |name: &str, supply: f64, vth0: f64| Corner {
        name: name.to_string(),
        temperature_celsius: 27.0,
        supply_source: None,
        supply_volts: supply,
        model_overrides: BTreeMap::from([("VTH0".to_string(), vth0)]),
    };
    vec![
        corner("TT", 3.3, 0.5),
        corner("FF", 3.4, 0.3),
        corner("SS", 3.2, 0.7),
    ]
}

#[test]
fn corner_sweep_orders_the_inverter_threshold() {
    let measured = run_corners(&corners(), |corner| {
        let vth0 = *corner
            .model_overrides
            .get("VTH0")
            .ok_or_else(|| format!("corner '{}' has no VTH0 override", corner.name))?;
        // The override is a BSIM4-subset parameter; the Level-1 reference
        // engine consumes its VTH0 as the zero-bias threshold.
        let card = Bsim4Subset {
            vth0,
            ..Bsim4Subset::default()
        };
        let circuit = inverter(corner.supply_volts, card.vth0, VTH_P);
        Ok(switching_threshold(&circuit, corner.supply_volts))
    });

    assert_eq!(
        vec!["TT", "FF", "SS"],
        measured
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
    );
    let (tt, ff, ss) = (measured[0].1, measured[1].1, measured[2].1);
    assert!(ff < tt && tt < ss, "expected FF {ff} < TT {tt} < SS {ss}");

    // The extracted threshold sits on the inverter's own transfer curve.
    let circuit = inverter(3.3, 0.5, VTH_P);
    let output = output_at(&circuit, tt);
    assert!(
        (output - tt).abs() < 1e-6,
        "operating point {output} at switching threshold {tt}"
    );
}

/// Runs one Monte Carlo experiment and summarises the switching threshold.
fn threshold_summary(experiment: &MonteCarlo) -> Summary {
    let thresholds: Vec<f64> = experiment
        .samples()
        .iter()
        .map(|sample| {
            let circuit = inverter(3.3, sample["VTH0"], VTH_P);
            switching_threshold(&circuit, 3.3)
        })
        .collect();
    Summary::from_measurements(&thresholds).unwrap()
}

#[test]
fn monte_carlo_of_vth0_is_reproducible_and_ordered() {
    let experiment = MonteCarlo {
        seed: 0x5EED,
        samples: 40,
        variations: vec![Variation {
            parameter: "VTH0".to_string(),
            distribution: Distribution::Normal {
                mean: 0.5,
                stddev: 0.02,
            },
        }],
    };
    let first = threshold_summary(&experiment);
    let second = threshold_summary(&experiment);

    assert_eq!(40, first.count);
    assert_eq!(first, second, "the same seed must reproduce the summary");
    assert!(
        first.p05 <= first.p50 && first.p50 <= first.p95,
        "percentiles must be ordered: {:?}",
        (first.p05, first.p50, first.p95)
    );
    // VTH0 varies by a few sigma around 0.5 V, so VM stays near VDD / 2.
    assert!(
        first.min > 1.5 && first.max < 1.8,
        "unexpected threshold range {}..{}",
        first.min,
        first.max
    );

    let different_seed = MonteCarlo {
        seed: 0x5EEE,
        ..experiment
    };
    assert_ne!(first, threshold_summary(&different_seed));
}
