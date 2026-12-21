//! Analytic thermal tests over the public `icstudio-pex` surface: slab
//! resistance, series layers, a convecting box, the lumped RC transient,
//! steady-versus-transient agreement, input validation, and mesh refinement.
//!
//! The tensor grid is interface-aligned, so the one-dimensional analytic
//! cases are mesh-exact up to the conjugate-gradient tolerance; the
//! refinement test therefore documents a plateau instead of pretending to
//! show convergence it cannot show.

use icstudio_pex::{HeatSource, ThermalLayer, ThermalSolver, ThermalStack};
use icstudio_project::Rect;

fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
    Rect::new(min_x, min_y, max_x, max_y).unwrap()
}

fn layer(
    z_bottom: i64,
    z_top: i64,
    conductivity_w_per_mk: f64,
    volumetric_heat_capacity_j_per_m3k: f64,
) -> ThermalLayer {
    ThermalLayer {
        z_bottom,
        z_top,
        conductivity_w_per_mk,
        volumetric_heat_capacity_j_per_m3k,
    }
}

fn solver(spacing: i64) -> ThermalSolver {
    ThermalSolver {
        spacing: (spacing, spacing),
        unit_in_meters: 1e-6,
        ..ThermalSolver::default()
    }
}

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs()
}

/// Area of the 100 x 100 mesh-unit plate in square metres.
const AREA_M2: f64 = 100e-6 * 100e-6;

#[test]
fn slab_resistance_matches_the_analytic_value() {
    // A single slab heated uniformly at its top plane: R = t / (k A).
    let stack = ThermalStack::new(vec![layer(0, 100, 1.0, 1.0e6)], 300.0, 0.0).unwrap();
    let power = 1e-3;
    let sources = [HeatSource::new(rect(0, 0, 100, 100), 100, power).unwrap()];
    let result = solver(10).steady(&stack, &sources).unwrap();
    let resistance = 100e-6 / (1.0 * AREA_M2);
    let expected = power * resistance;
    assert!(
        relative(result.max_rise, expected) < 0.02,
        "rise {} expected {expected}",
        result.max_rise
    );
    // Every node is between ambient and the hottest source plane.
    assert!((result.min_temperature - 300.0).abs() < 1e-9);
    assert!((result.max_temperature - 300.0 - expected).abs() < 0.02 * expected);
    assert!(result.residual <= 1e-9, "{}", result.residual);
    assert!(result.iterations > 0);
    assert_eq!(result.temperatures.len(), result.grid.nodes());
}

#[test]
fn series_layers_sum_their_resistances() {
    let stack = ThermalStack::new(
        vec![layer(0, 50, 2.0, 1.0e6), layer(50, 100, 0.5, 1.0e6)],
        300.0,
        0.0,
    )
    .unwrap();
    let power = 1e-3;
    let sources = [HeatSource::new(rect(0, 0, 100, 100), 100, power).unwrap()];
    let result = solver(10).steady(&stack, &sources).unwrap();
    let resistance = 50e-6 / (2.0 * AREA_M2) + 50e-6 / (0.5 * AREA_M2);
    let expected = power * resistance;
    assert!(
        relative(result.max_rise, expected) < 0.02,
        "rise {} expected {expected}",
        result.max_rise
    );
}

#[test]
fn a_convecting_box_matches_the_parallel_resistance() {
    // Source plane at the top: heat splits between conduction to the bottom
    // Dirichlet plane and convection from the same plane.
    let convection = 1e5;
    let stack = ThermalStack::new(vec![layer(0, 100, 1.0, 1.0e6)], 300.0, convection).unwrap();
    let power = 1e-3;
    let sources = [HeatSource::new(rect(0, 0, 100, 100), 100, power).unwrap()];
    let result = solver(10).steady(&stack, &sources).unwrap();
    let conduction = 100e-6 / (1.0 * AREA_M2);
    let convection = 1.0 / (convection * AREA_M2);
    let expected = power * conduction * convection / (conduction + convection);
    assert!(
        relative(result.max_rise, expected) < 0.02,
        "rise {} expected {expected}",
        result.max_rise
    );
}

/// The lumped limit: a resistive, low-capacity base under a highly conductive,
/// high-capacity cap. The cap is isothermal at `theta(t)`, so
/// `theta = P R (1 - exp(-t / tau))` with `tau = R C`.
fn lumped_setup() -> (ThermalStack, [HeatSource; 1], f64, f64) {
    let stack = ThermalStack::new(
        vec![layer(0, 100, 10.0, 1.0), layer(100, 110, 1.0e5, 1.0e6)],
        300.0,
        0.0,
    )
    .unwrap();
    let power = 1e-3;
    let sources = [HeatSource::new(rect(0, 0, 100, 100), 110, power).unwrap()];
    let resistance = 100e-6 / (10.0 * AREA_M2);
    let capacity = 1.0e6 * (AREA_M2 * 10e-6);
    (stack, sources, resistance, capacity)
}

#[test]
fn transient_lumped_rc_follows_the_exponential() {
    let (stack, sources, resistance, capacity) = lumped_setup();
    let tau = resistance * capacity;
    let power = sources[0].power_w;
    let time_step = tau / 100.0;
    let result = solver(10)
        .transient(&stack, &sources, time_step, 4.0 * tau)
        .unwrap();
    assert_eq!(result.times.len(), result.max_temperature.len());
    assert_eq!(result.times[0], 0.0);
    assert!((result.times.last().unwrap() - 4.0 * tau).abs() < 1e-12);
    assert_eq!(result.iterations_per_step.len(), result.times.len() - 1);
    // The sampled fields are bounded, ordered, and end at the final time.
    assert!(result.fields.len() <= icstudio_pex::MAX_SAMPLED_FIELDS);
    assert_eq!(result.fields.len(), result.field_times.len());
    assert_eq!(result.field_times.last(), result.times.last());
    assert!(result.field_times.windows(2).all(|pair| pair[0] < pair[1]));
    // The lumped exponential is accurate once the fast modes have decayed.
    let mut checked = 0;
    for (time, temperature) in result.times.iter().zip(&result.max_temperature) {
        if *time < tau / 4.0 {
            continue;
        }
        let expected = power * resistance * (1.0 - (-time / tau).exp());
        let actual = temperature - 300.0;
        assert!(
            (actual - expected).abs() <= 0.05 * expected,
            "t = {time}: rise {actual} expected {expected}"
        );
        checked += 1;
    }
    assert!(checked > 100, "only {checked} points checked");
    // The steady asymptote is P R.
    let last = result.max_temperature.last().unwrap() - 300.0;
    assert!(
        relative(last, power * resistance) < 0.02,
        "final rise {last} expected {}",
        power * resistance
    );
}

#[test]
fn steady_state_of_transient_equals_the_steady_solution() {
    let (stack, sources, resistance, capacity) = lumped_setup();
    let tau = resistance * capacity;
    let steady = solver(10).steady(&stack, &sources).unwrap();
    // Backward Euler is unconditionally stable, so one step per tau is ample
    // for the asymptotic state.
    let result = solver(10)
        .transient(&stack, &sources, tau, 40.0 * tau)
        .unwrap();
    let final_field = result.fields.last().expect("final field stored");
    assert_eq!(final_field.len(), steady.temperatures.len());
    for (node, (transient, steady_value)) in
        final_field.iter().zip(&steady.temperatures).enumerate()
    {
        assert!(
            (transient - steady_value).abs() <= 0.01 * steady.max_rise,
            "node {node}: transient {transient} steady {steady_value}"
        );
    }
    let final_max = result.max_temperature.last().unwrap();
    assert!(
        relative(final_max - 300.0, steady.max_rise) < 0.01,
        "final {final_max} steady {}",
        steady.max_temperature
    );
}

#[test]
fn invalid_stacks_and_sources_are_rejected() {
    assert!(ThermalStack::new(Vec::new(), 300.0, 0.0).is_err());
    assert!(
        ThermalStack::new(
            vec![layer(0, 10, 1.0, 1.0), layer(5, 20, 1.0, 1.0)],
            300.0,
            0.0
        )
        .is_err()
    );
    assert!(ThermalStack::new(vec![layer(0, 10, -1.0, 1.0)], 300.0, 0.0).is_err());
    assert!(ThermalStack::new(vec![layer(0, 10, 1.0, 0.0)], 300.0, 0.0).is_err());
    assert!(ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], f64::NAN, 0.0).is_err());
    assert!(ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], 300.0, f64::INFINITY).is_err());
    assert!(HeatSource::new(rect(0, 0, 10, 10), 5, -1.0).is_err());
    assert!(HeatSource::new(rect(0, 0, 10, 10), 5, f64::NAN).is_err());
    assert!(HeatSource::new(rect(0, 0, 0, 10), 5, 1.0).is_err());
    let stack = ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], 300.0, 0.0).unwrap();
    let source = HeatSource::new(rect(0, 0, 5, 5), 11, 1.0).unwrap();
    assert!(solver(2).steady(&stack, &[source]).is_err());
}

#[test]
fn mesh_refinement_does_not_worsen_the_analytic_error() {
    // The slab solution is one-dimensional and the grid is interface-aligned,
    // so both meshes reproduce R = t / (k A) exactly up to the CG tolerance:
    // refinement can only tighten the residual, hence the documented plateau.
    let stack = ThermalStack::new(vec![layer(0, 100, 1.0, 1.0e6)], 300.0, 0.0).unwrap();
    let power = 1e-3;
    let sources = [HeatSource::new(rect(0, 0, 100, 100), 100, power).unwrap()];
    let expected = power * 100e-6 / (1.0 * AREA_M2);
    let coarse = relative(
        solver(20).steady(&stack, &sources).unwrap().max_rise,
        expected,
    );
    let fine = relative(
        solver(5).steady(&stack, &sources).unwrap().max_rise,
        expected,
    );
    assert!(
        fine <= coarse * 1.0001 + 1e-12,
        "fine error {fine} vs coarse error {coarse}"
    );
    assert!(fine < 0.02, "fine error {fine}");
}
