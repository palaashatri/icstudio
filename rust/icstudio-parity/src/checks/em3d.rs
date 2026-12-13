//! 3D EM parity check: one-dimensional vacuum propagation in the Yee FDTD
//! solver reads the vacuum wave impedance `eta0`.

use crate::Check;
use crate::checks::guard;
use icstudio_pex::{
    Boundaries, Boundary, C0, ETA0, Em3dOptions, Em3dSolver, Em3dSource, FieldComponent,
    ProbeSeries, run_em3d, wave_impedance,
};

const STEPS: usize = 300;

fn argmax(series: &[f64]) -> usize {
    let mut best = 0;
    for (index, value) in series.iter().enumerate() {
        if value.abs() > series[best].abs() {
            best = index;
        }
    }
    best
}

/// Zeroes everything outside `center +- half_width` samples.
fn gate(series: &[f64], center: usize, half_width: usize) -> Vec<f64> {
    let mut gated = vec![0.0; series.len()];
    let low = center.saturating_sub(half_width);
    let high = (center + half_width).min(series.len());
    gated[low..high].copy_from_slice(&series[low..high]);
    gated
}

/// A PEC-ended, transversely periodic 1D pipe: the TEM wave's `E/H` ratio is
/// the vacuum impedance.
pub fn one_dimensional_wave_impedance() -> Check {
    const ENGINE: &str = "em3d";
    const NAME: &str = "one_dimensional_wave_impedance";
    guard(ENGINE, NAME, || {
        let boundaries = Boundaries {
            x: Boundary::Pec,
            y: Boundary::Periodic,
            z: Boundary::Periodic,
        };
        let mut solver = Em3dSolver::new(&Em3dOptions {
            grid: (120, 4, 4),
            spacing: 1.0,
            courant: 0.5,
            boundaries,
        })
        .map_err(|error| error.0)?;
        let frequency = C0 / 20.0;
        let source = Em3dSource {
            component: FieldComponent::Ey,
            position: (20, 2, 2),
            amplitude: 1.0,
            frequency,
        };
        let run =
            run_em3d(&mut solver, STEPS, Some(&source), &[(50, 2, 2)]).map_err(|error| error.0)?;
        let probe: &ProbeSeries = &run.probes[0];
        let center = argmax(probe.series(FieldComponent::Ey));
        let half_width = (STEPS / 8).max(8);
        let mut gated = probe.clone();
        gated.ex = vec![0.0; STEPS];
        gated.ey = gate(probe.series(FieldComponent::Ey), center, half_width);
        gated.ez = vec![0.0; STEPS];
        gated.hx = vec![0.0; STEPS];
        gated.hy = vec![0.0; STEPS];
        gated.hz = gate(probe.series(FieldComponent::Hz), center, half_width);
        let impedance = wave_impedance(
            &gated,
            FieldComponent::Ey,
            (1.0, 0.0, 0.0),
            run.dt,
            frequency,
        )
        .magnitude();
        let relative = (impedance - ETA0).abs() / ETA0;
        Ok(Check::custom(
            ENGINE,
            NAME,
            ETA0,
            impedance,
            0.05,
            run.stable && relative < 0.05,
            "|E/H| of a one-dimensional TEM pulse windowed around its first arrival; criterion < 5% from eta0",
        ))
    })
}
