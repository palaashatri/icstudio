//! Analytic reliability tests over the public `icstudio-pex` surface: the
//! HCI/BTI power laws, Arrhenius and voltage ratios, lifetime monotonicity,
//! hand-computed single points, mission-profile superposition, coupling from
//! thermal and EM/IR results, and parameter validation.

use icstudio_pex::{
    Branch, BtiModel, DeviceKind, DeviceStress, EmirResult, HciModel, Node,
    REFERENCE_CHANNEL_CONDUCTANCE_S, ReliabilityParameters, ReliabilitySolver, ThermalGrid,
    ThermalResult, from_thermal_and_emir, temperature_at,
};

/// Boltzmann constant in eV/K (CODATA 2018), repeated here so the expected
/// values do not come from the implementation.
const KB: f64 = 8.617_333_262_145e-5;

fn hci_model() -> HciModel {
    HciModel {
        coefficient: 2.0,
        current_exponent_m: 2.0,
        activation_ev: 0.5,
        time_exponent_n: 0.5,
    }
}

fn bti_model() -> BtiModel {
    BtiModel {
        coefficient_nbti: 1.0e-3,
        coefficient_pbti: 5.0e-4,
        voltage_exponent_gamma: 2.0,
        activation_ev: 0.1,
        time_exponent_n: 0.25,
        recovery_fraction: 0.5,
    }
}

fn solver() -> ReliabilitySolver {
    ReliabilitySolver::new(hci_model(), bti_model())
}

fn stress() -> DeviceStress {
    DeviceStress::new("d0", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 350.0).with_current(4e-4)
}

fn params() -> ReliabilityParameters {
    ReliabilityParameters {
        temperature_k: 350.0,
        vgs_v: 1.2,
        vds_v: 0.9,
        stress_time_s: 1000.0,
        device_width_m: 1e-6,
        vth_limit_mv: 50.0,
    }
}

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs().max(1e-300)
}

#[test]
fn degradation_scales_with_the_time_exponent() {
    let short = solver().degrade(&stress(), 100.0, 50.0).unwrap();
    let long = solver().degrade(&stress(), 400.0, 50.0).unwrap();
    // Four times the time: 4^n for each mechanism.
    assert!(
        relative(
            long.delta_vth_hci_mv / short.delta_vth_hci_mv,
            4f64.powf(0.5)
        ) < 1e-12
    );
    assert!(
        relative(
            long.delta_vth_bti_mv / short.delta_vth_bti_mv,
            4f64.powf(0.25)
        ) < 1e-12
    );
    assert!(
        relative(
            long.delta_vth_total_mv / short.delta_vth_total_mv,
            4f64.powf(0.5)
        ) < 0.01
    );
}

#[test]
fn temperature_follows_the_arrhenius_ratio() {
    let cold = DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 300.0).with_current(4e-4);
    let hot = DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 400.0).with_current(4e-4);
    let cold = solver().degrade(&cold, 1000.0, 50.0).unwrap();
    let hot = solver().degrade(&hot, 1000.0, 50.0).unwrap();
    let hci_ratio = hot.delta_vth_hci_mv / cold.delta_vth_hci_mv;
    let bti_ratio = hot.delta_vth_bti_mv / cold.delta_vth_bti_mv;
    assert!(relative(hci_ratio, (0.5 / KB * (1.0 / 300.0 - 1.0 / 400.0)).exp()) < 1e-12);
    assert!(relative(bti_ratio, (0.1 / KB * (1.0 / 300.0 - 1.0 / 400.0)).exp()) < 1e-12);
    // Hotter is always worse.
    assert!(hot.delta_vth_total_mv > cold.delta_vth_total_mv);
}

#[test]
fn bti_scales_with_the_voltage_exponent() {
    let low = DeviceStress::new("d", DeviceKind::Nmos, 0.5, 0.1, 1e-6, 350.0);
    let high = DeviceStress::new("d", DeviceKind::Nmos, 1.0, 0.1, 1e-6, 350.0);
    // threshold 0.5 V: overdrive 0 -> the low point uses |0.5 - 0.5|... use 0
    // threshold explicitly through the solver's threshold field.
    let mut solver = solver();
    solver.threshold_v = 0.0;
    let low = solver.degrade(&low, 1000.0, 50.0).unwrap();
    let high = solver.degrade(&high, 1000.0, 50.0).unwrap();
    assert!(relative(high.delta_vth_bti_mv / low.delta_vth_bti_mv, 2f64.powf(2.0)) < 1e-12);
}

#[test]
fn pmos_uses_the_nbti_coefficient() {
    let nmos = DeviceStress::new("n", DeviceKind::Nmos, 1.2, 0.1, 1e-6, 350.0);
    let pmos = DeviceStress::new("p", DeviceKind::Pmos, 1.2, 0.1, 1e-6, 350.0);
    let nmos = solver().degrade(&nmos, 1000.0, 50.0).unwrap();
    let pmos = solver().degrade(&pmos, 1000.0, 50.0).unwrap();
    assert!(relative(pmos.delta_vth_bti_mv / nmos.delta_vth_bti_mv, 2.0) < 1e-12);
}

#[test]
fn lifetime_decreases_with_temperature_and_current() {
    let cold = solver()
        .degrade(
            &DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 300.0).with_current(1e-4),
            1000.0,
            50.0,
        )
        .unwrap();
    let hot = solver()
        .degrade(
            &DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 400.0).with_current(1e-4),
            1000.0,
            50.0,
        )
        .unwrap();
    assert!(hot.lifetime_s < cold.lifetime_s, "{hot:?} vs {cold:?}");

    let low = solver()
        .degrade(
            &DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 350.0).with_current(1e-5),
            1000.0,
            50.0,
        )
        .unwrap();
    let high = solver()
        .degrade(
            &DeviceStress::new("d", DeviceKind::Nmos, 1.2, 0.9, 2e-6, 350.0).with_current(1e-3),
            1000.0,
            50.0,
        )
        .unwrap();
    assert!(high.lifetime_s < low.lifetime_s, "{high:?} vs {low:?}");
    assert!(high.delta_vth_hci_mv > low.delta_vth_hci_mv);
    // The lifetime is the closed form (limit / rate)^(1/n) of the earlier
    // mechanism.
    let rate = hci_model().rate(1e-3, 2e-6, 350.0).unwrap();
    let expected = (0.05 / rate).powf(1.0 / 0.5);
    assert!(relative(high.lifetime_s, expected) < 1e-12);
}

#[test]
fn single_point_matches_the_hand_computed_values() {
    let report = solver().degrade(&stress(), 1000.0, 50.0).unwrap();
    // dVth = 2 * (4e-4 / 2e-6)^2 * exp(-0.5 / (kB * 350)) * 1000^0.5 V.
    assert!(relative(report.delta_vth_hci_mv, 159.737_493_356_234_4) < 1e-12);
    // dVth = 5e-4 * 0.7^2 * exp(-0.1 / (kB * 350)) * 1000^0.25 * 0.5 V.
    assert!(relative(report.delta_vth_bti_mv, 0.025_014_939_929_874_445) < 1e-12);
    assert!(
        relative(report.delta_vth_total_mv, 159.762_508_296_164_3) < 1e-12,
        "{report:?}"
    );
    assert!(relative(report.lifetime_s, 97.977_483_018_417_1) < 1e-12);
}

#[test]
fn a_constant_profile_equals_the_closed_form() {
    let params = params();
    // Seven equal segments, 600 s each: 4200 s at one condition.
    let profile: Vec<(f64, f64, f64, f64)> = (1..=7)
        .map(|index| (index as f64 * 600.0, 350.0, 1.2, 0.9))
        .collect();
    let integrated = solver().integrate_profile(&profile, &params).unwrap();
    let device = DeviceStress::new(
        "profile",
        DeviceKind::Nmos,
        params.vgs_v,
        params.vds_v,
        params.device_width_m,
        params.temperature_k,
    );
    let closed = solver()
        .degrade(&device, 4200.0, params.vth_limit_mv)
        .unwrap();
    assert_eq!(integrated.devices.len(), 1);
    let report = &integrated.devices[0];
    assert!(relative(report.delta_vth_hci_mv, closed.delta_vth_hci_mv) < 1e-9);
    assert!(relative(report.delta_vth_bti_mv, closed.delta_vth_bti_mv) < 1e-9);
    // The accumulated HCI damage already exceeds the 50 mV limit, so no
    // lifetime remains.
    assert_eq!(report.lifetime_s, 0.0);

    // A short constant profile leaves the remaining lifetime at the closed
    // form minus the elapsed time.
    let short: Vec<(f64, f64, f64, f64)> = (1..=7)
        .map(|index| (index as f64 * 1e-3 / 7.0, 350.0, 1.2, 0.9))
        .collect();
    let integrated = solver().integrate_profile(&short, &params).unwrap();
    let closed = solver()
        .degrade(&device, 1e-3, params.vth_limit_mv)
        .unwrap();
    assert!(
        relative(integrated.devices[0].lifetime_s + 1e-3, closed.lifetime_s) < 1e-9,
        "{:?} vs {closed:?}",
        integrated.devices[0]
    );
}

#[test]
fn profile_damage_is_monotonic_in_each_segment_severity() {
    let params = params();
    let base_profile: Vec<(f64, f64, f64, f64)> = vec![
        (600.0, 350.0, 1.2, 0.9),
        (1200.0, 350.0, 1.2, 0.9),
        (1800.0, 350.0, 1.2, 0.9),
    ];
    let base = solver()
        .integrate_profile(&base_profile, &params)
        .unwrap()
        .devices[0]
        .clone();

    let mut hotter_profile = base_profile.clone();
    hotter_profile[1].1 = 400.0;
    let hotter = solver()
        .integrate_profile(&hotter_profile, &params)
        .unwrap()
        .devices[0]
        .clone();
    assert!(hotter.delta_vth_hci_mv > base.delta_vth_hci_mv);
    assert!(hotter.delta_vth_bti_mv > base.delta_vth_bti_mv);
    assert!(hotter.lifetime_s <= base.lifetime_s);

    let mut current_profile = hotter_profile.clone();
    current_profile[1].3 = 1.5;
    let more_current = solver()
        .integrate_profile(&current_profile, &params)
        .unwrap()
        .devices[0]
        .clone();
    assert!(more_current.delta_vth_hci_mv > hotter.delta_vth_hci_mv);
    // BTI does not depend on the drain bias.
    assert!(relative(more_current.delta_vth_bti_mv, hotter.delta_vth_bti_mv) < 1e-12);
}

#[test]
fn the_reference_current_convention_is_documented_and_used() {
    let device = DeviceStress::new("d", DeviceKind::Nmos, 1.8, 1.8, 1e-6, 300.0);
    assert_eq!(device.current_a, None);
    assert!(
        relative(
            device.drain_current_a(),
            1.8 * REFERENCE_CHANNEL_CONDUCTANCE_S
        ) < 1e-15
    );
    let explicit = device.clone().with_current(2e-3);
    assert_eq!(explicit.drain_current_a(), 2e-3);
}

#[test]
fn emir_branches_couple_to_stress_points_at_the_local_temperature() {
    // 2 x 2 x 2 thermal grid with node temperatures 300..370 in z-major order.
    let thermal = ThermalResult {
        temperatures: (0..8).map(|index| 300.0 + 10.0 * index as f64).collect(),
        grid: ThermalGrid {
            xs: vec![0, 10],
            ys: vec![0, 10],
            zs: vec![0, 5],
        },
        max_temperature: 370.0,
        min_temperature: 300.0,
        max_rise: 70.0,
        iterations: 1,
        residual: 0.0,
    };
    // The branch runs from (0, 0) to (10, 10): the midpoint (5, 5) lies in
    // column (0, 0), whose hottest node is 340 K.
    let emir = EmirResult {
        net: "N$0".to_string(),
        nodes: vec![
            Node {
                x: 0,
                y: 0,
                cell_path: "TOP".to_string(),
                voltage: 1.8,
                ir_drop: 0.0,
            },
            Node {
                x: 10,
                y: 10,
                cell_path: "TOP".to_string(),
                voltage: 1.7,
                ir_drop: 0.1,
            },
        ],
        branches: vec![Branch {
            from: 0,
            to: 1,
            resistance: 100.0,
            current_a: 1e-3,
            width_m: 5e-7,
            current_density_a_per_m2: 4e9,
            em_ratio: 0.4,
        }],
        max_ir_drop_v: 0.1,
        worst_em_ratio: 0.4,
        power_dissipated_w: 1e-4,
        iterations: 1,
        residual: 0.0,
    };
    let stresses = from_thermal_and_emir(&thermal, &emir);
    assert_eq!(stresses.len(), 1);
    let device = &stresses[0];
    assert_eq!(device.name, "N$0:0-1");
    assert_eq!(device.kind, DeviceKind::Nmos);
    assert_eq!(device.current_a, Some(1e-3));
    assert!((device.width_m - 5e-7).abs() < 1e-18);
    // |I| * R = 0.1 V drives both terminals (no gate bias is available).
    assert!((device.vgs - 0.1).abs() < 1e-12);
    assert!((device.vds - 0.1).abs() < 1e-12);
    assert_eq!(device.temperature_k, 340.0);
    // Points outside the grid fall back to the field maximum.
    assert_eq!(temperature_at(&thermal, 100, 100), 370.0);
    assert_eq!(temperature_at(&thermal, 0, 0), 340.0);
}

#[test]
fn invalid_parameters_are_rejected() {
    // HCI model fields.
    for mutate in [
        (|model: &mut HciModel| model.coefficient = 0.0) as fn(&mut HciModel),
        |model: &mut HciModel| model.coefficient = f64::NAN,
        |model: &mut HciModel| model.current_exponent_m = 0.0,
        |model: &mut HciModel| model.activation_ev = -1.0,
        |model: &mut HciModel| model.time_exponent_n = 0.0,
    ] {
        let mut model = hci_model();
        mutate(&mut model);
        assert!(model.validate().is_err(), "{model:?}");
    }
    // BTI model fields.
    for mutate in [
        (|model: &mut BtiModel| model.coefficient_nbti = 0.0) as fn(&mut BtiModel),
        |model: &mut BtiModel| model.coefficient_pbti = f64::NAN,
        |model: &mut BtiModel| model.voltage_exponent_gamma = 0.0,
        |model: &mut BtiModel| model.activation_ev = -1.0,
        |model: &mut BtiModel| model.time_exponent_n = 0.0,
        |model: &mut BtiModel| model.recovery_fraction = 1.0,
        |model: &mut BtiModel| model.recovery_fraction = -0.1,
    ] {
        let mut model = bti_model();
        mutate(&mut model);
        assert!(model.validate().is_err(), "{model:?}");
    }
    // Reliability parameters.
    for mutate in [
        (|params: &mut ReliabilityParameters| params.temperature_k = 0.0)
            as fn(&mut ReliabilityParameters),
        |params: &mut ReliabilityParameters| params.vgs_v = f64::NAN,
        |params: &mut ReliabilityParameters| params.vds_v = -1.0,
        |params: &mut ReliabilityParameters| params.stress_time_s = -1.0,
        |params: &mut ReliabilityParameters| params.device_width_m = 0.0,
        |params: &mut ReliabilityParameters| params.vth_limit_mv = 0.0,
    ] {
        let mut parameters = params();
        mutate(&mut parameters);
        assert!(parameters.validate().is_err(), "{parameters:?}");
    }
    // Degradation arguments.
    assert!(solver().degrade(&stress(), -1.0, 50.0).is_err());
    assert!(solver().degrade(&stress(), 1.0, 0.0).is_err());
    assert!(hci_model().rate(-1.0, 1e-6, 300.0).is_err());
    assert!(hci_model().rate(1e-3, 0.0, 300.0).is_err());
    assert!(hci_model().rate(1e-3, 1e-6, 0.0).is_err());
    let mut bad = stress();
    bad.width_m = 0.0;
    assert!(bad.validate().is_err());
    bad = stress();
    bad.name.clear();
    assert!(bad.validate().is_err());
    bad = stress();
    bad.current_a = Some(-1.0);
    assert!(bad.validate().is_err());
    // Mission profiles.
    assert!(solver().integrate_profile(&[], &params()).is_err());
    let repeated = [(600.0, 350.0, 1.2, 0.9), (600.0, 350.0, 1.2, 0.9)];
    assert!(solver().integrate_profile(&repeated, &params()).is_err());
    let cold = [(600.0, 0.0, 1.2, 0.9)];
    assert!(solver().integrate_profile(&cold, &params()).is_err());
    let negative = [(600.0, 350.0, 1.2, -0.5)];
    assert!(solver().integrate_profile(&negative, &params()).is_err());
}

#[test]
fn result_aggregation_reports_the_worst_device() {
    let stresses = vec![
        DeviceStress::new("mild", DeviceKind::Nmos, 1.2, 0.5, 1e-6, 320.0).with_current(1e-6),
        DeviceStress::new("severe", DeviceKind::Pmos, 1.8, 1.5, 5e-7, 400.0).with_current(5e-3),
        DeviceStress::new("middle", DeviceKind::Nmos, 1.5, 0.9, 1e-6, 350.0).with_current(1e-4),
    ];
    let result = solver().solve(&stresses, 1000.0, 50.0).unwrap();
    assert_eq!(result.devices.len(), 3);
    assert_eq!(result.worst_device.as_deref(), Some("severe"));
    assert!(
        result
            .devices
            .iter()
            .all(|device| device.lifetime_s >= result.worst_lifetime_s)
    );
    assert_eq!(result.max_temperature_k, 400.0);
    let json = result.to_json();
    assert!(json.contains("\"worstDevice\":\"severe\""));
    assert!(json.contains("\"deltaVthHciMv\""));
    // No devices: no worst device and an infinite lifetime.
    let empty = solver().solve(&[], 1000.0, 50.0).unwrap();
    assert!(empty.worst_device.is_none());
    assert!(empty.worst_lifetime_s.is_infinite());
    assert!(empty.to_json().contains("\"worstLifetimeS\":null"));
}
