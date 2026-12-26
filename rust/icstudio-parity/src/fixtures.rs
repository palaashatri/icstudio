//! Shared analytic fixtures used by the parity checks and convergence
//! studies. These build circuits, layouts, and stacks with the public engine
//! types; no solver maths lives here.

use icstudio_pex::{HeatSource, ThermalLayer, ThermalSolver, ThermalStack};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};
use icstudio_spice::{Circuit, Complex};
use std::collections::BTreeMap;

/// RC low-pass driven by a unit step: `v(out) = 1 - exp(-t/tau)`.
pub(crate) fn rc_step_circuit() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit
}

/// Time constant of [`rc_step_circuit`] in seconds.
pub(crate) const RC_TAU: f64 = 1e-3;

/// Series RLC driven by a unit AC source; `Q = sqrt(L/C)/R = 10`.
pub(crate) fn rlc_circuit() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("V1", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, middle, 10.0);
    circuit.inductor("L1", middle, output, 1e-3);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit
}

/// Resonance of [`rlc_circuit`] in hertz.
pub(crate) fn rlc_resonance() -> f64 {
    1.0 / (2.0 * std::f64::consts::PI * (1e-3f64 * 1e-6).sqrt())
}

/// Quality factor of [`rlc_circuit`] at resonance.
pub(crate) fn rlc_quality() -> f64 {
    (1e-3f64 / 1e-6).sqrt() / 10.0
}

/// A rectangle shape on `layer`/`datatype` 0.
pub(crate) fn rectangle(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

/// A single-cell layout named `name` over `dbu_in_meters`.
pub(crate) fn single_cell_layout(
    name: &str,
    dbu_in_meters: f64,
    shapes: Vec<LayoutShape>,
) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters,
        top: "TOP".to_string(),
        cells,
    }
}

/// Thermal stack of [`thermal_slab_case`]: one 100-unit slab, k = 1 W/(m K).
pub(crate) fn thermal_slab_stack() -> ThermalStack {
    ThermalStack::new(
        vec![ThermalLayer {
            z_bottom: 0,
            z_top: 100,
            conductivity_w_per_mk: 1.0,
            volumetric_heat_capacity_j_per_m3k: 1.0e6,
        }],
        300.0,
        0.0,
    )
    .unwrap()
}

/// A 100 x 100 mesh-unit heat source of 1 mW at the top of the slab.
pub(crate) fn thermal_slab_sources() -> [HeatSource; 1] {
    [HeatSource::new(Rect::new(0, 0, 100, 100).unwrap(), 100, 1e-3).unwrap()]
}

/// Analytic thermal resistance of the slab: `t / (k A)` in kelvin per watt.
pub(crate) fn thermal_slab_resistance() -> f64 {
    100e-6 / (1.0 * 100e-6 * 100e-6)
}

/// Thermal solver with square mesh spacing and one micrometre units.
pub(crate) fn thermal_solver(spacing: i64) -> ThermalSolver {
    ThermalSolver {
        spacing: (spacing, spacing),
        unit_in_meters: 1e-6,
        ..ThermalSolver::default()
    }
}
