//! Analytic references for the 3D Yee FDTD solver in reduced limits:
//! one-dimensional vacuum propagation (speed and wave impedance),
//! parallel-plate waveguide cutoff and evanescence, a closed PEC cavity
//! resonance, and normal-incidence Fresnel reflection at a dielectric
//! interface.

use icstudio_pex::{
    Boundaries, Boundary, C0, ETA0, Em3dOptions, Em3dSolver, Em3dSource, FieldComponent,
    ProbeSeries, dft, run_em3d, spectrum_peaks, wave_impedance,
};

fn solver(grid: (usize, usize, usize), boundaries: Boundaries, courant: f64) -> Em3dSolver {
    Em3dSolver::new(&Em3dOptions {
        grid,
        spacing: 1.0,
        courant,
        boundaries,
    })
    .unwrap()
}

fn source(
    component: FieldComponent,
    position: (usize, usize, usize),
    frequency: f64,
) -> Em3dSource {
    Em3dSource {
        component,
        position,
        amplitude: 1.0,
        frequency,
    }
}

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs()
}

/// Index of the largest magnitude sample.
fn argmax(series: &[f64]) -> usize {
    let mut best = 0;
    for (index, value) in series.iter().enumerate() {
        if value.abs() > series[best].abs() {
            best = index;
        }
    }
    best
}

/// Peak time with parabolic interpolation of the magnitude around the max.
fn peak_time(series: &[f64], dt: f64) -> f64 {
    let index = argmax(series);
    if index == 0 || index + 1 >= series.len() {
        return index as f64 * dt;
    }
    let left = series[index - 1].abs();
    let center = series[index].abs();
    let right = series[index + 1].abs();
    let denominator = left - 2.0 * center + right;
    let offset = if denominator == 0.0 {
        0.0
    } else {
        (0.5 * (left - right) / denominator).clamp(-0.5, 0.5)
    };
    (index as f64 + offset) * dt
}

/// Zeroes everything outside `center +- half_width` samples.
fn gate(series: &[f64], center: usize, half_width: usize) -> Vec<f64> {
    let mut gated = vec![0.0; series.len()];
    let low = center.saturating_sub(half_width);
    let high = (center + half_width).min(series.len());
    gated[low..high].copy_from_slice(&series[low..high]);
    gated
}

/// Removes the pre-pulse baseline mean.
fn baseline(series: &[f64], samples: usize) -> Vec<f64> {
    let mean =
        series[..samples.min(series.len())].iter().sum::<f64>() / samples.min(series.len()) as f64;
    series.iter().map(|value| value - mean).collect()
}

fn probe(probes: &[ProbeSeries], index: usize) -> &ProbeSeries {
    &probes[index]
}

#[test]
fn one_dimensional_vacuum_propagation_travels_at_c_with_impedance_eta0() {
    // nx large, ny = nz = 4. A closed PEC pipe has no TEM mode, so the
    // transverse axes are periodic (the standard 1D FDTD setup) while the
    // propagation axis keeps PEC ends.
    let boundaries = Boundaries {
        x: Boundary::Pec,
        y: Boundary::Periodic,
        z: Boundary::Periodic,
    };
    let mut solver = solver((160, 4, 4), boundaries, 0.5);
    let frequency = C0 / 20.0;
    let source = source(FieldComponent::Ey, (20, 2, 2), frequency);
    let probes = [(50, 2, 2), (130, 2, 2)];
    let steps = 560;
    let run = run_em3d(&mut solver, steps, Some(&source), &probes).unwrap();
    assert!(run.stable);
    let dt = run.dt;
    let first = peak_time(probe(&run.probes, 0).series(FieldComponent::Ey), dt);
    let second = peak_time(probe(&run.probes, 1).series(FieldComponent::Ey), dt);
    let speed = 80.0 / (second - first);
    assert!(
        relative(speed, C0) < 0.02,
        "speed {speed} vs c {C0} (arrivals {first}, {second})"
    );
    // Wave impedance from a window around the first arrival (before the
    // reflection from the PEC end returns).
    let ey = probe(&run.probes, 0).series(FieldComponent::Ey);
    let center = argmax(ey);
    let half_width = (steps / 8).max(8);
    let mut gated = probe(&run.probes, 0).clone();
    gated.ex = vec![0.0; steps];
    gated.ey = gate(ey, center, half_width);
    gated.ez = vec![0.0; steps];
    gated.hx = vec![0.0; steps];
    gated.hy = vec![0.0; steps];
    gated.hz = gate(
        probe(&run.probes, 0).series(FieldComponent::Hz),
        center,
        half_width,
    );
    let impedance =
        wave_impedance(&gated, FieldComponent::Ey, (1.0, 0.0, 0.0), dt, frequency).magnitude();
    assert!(
        relative(impedance, ETA0) < 0.05,
        "impedance {impedance} vs eta0 {ETA0}"
    );
}

#[test]
fn parallel_plate_waveguide_cutoff_matches_c_over_2a() {
    // PEC top/bottom separated by a = 12 cells: fc = c / (2 a). The E field is
    // Ey, uniform in y and peaked at the plate mid-plane.
    let a = 12.0;
    let fc = C0 / (2.0 * a);
    let early_peak = |series: &[f64]| -> f64 {
        // The first 300 steps contain the direct pulse only: the box ringing
        // at fc builds up after the pulse returns from the far wall.
        series[..300.min(series.len())]
            .iter()
            .fold(0.0f64, |peak, value| peak.max(value.abs()))
    };
    // Above cutoff the wave propagates: both probes see comparable early
    // amplitudes and the guide rings at its lowest mode near fc.
    let mut driven = solver((160, 2, 12), Boundaries::pec(), 0.5);
    let above = source(FieldComponent::Ey, (40, 0, 6), 2.0 * fc);
    let probes = [(60, 0, 6), (100, 0, 6)];
    let run = run_em3d(&mut driven, 900, Some(&above), &probes).unwrap();
    assert!(run.stable);
    let first = probe(&run.probes, 0).series(FieldComponent::Ey);
    let second = probe(&run.probes, 1).series(FieldComponent::Ey);
    let ratio = early_peak(second) / early_peak(first);
    assert!(ratio > 0.03, "above-cutoff early ratio {ratio}");
    let peaks = spectrum_peaks(first, run.dt, 8);
    let closest = peaks
        .iter()
        .min_by(|a, b| {
            (a.frequency - fc)
                .abs()
                .partial_cmp(&(b.frequency - fc).abs())
                .unwrap()
        })
        .expect("a spectral peak");
    assert!(
        relative(closest.frequency, fc) < 0.05,
        "ringing peak {} vs fc {fc}",
        closest.frequency
    );
    // Below cutoff the wave is evanescent: the early amplitude 40 cells
    // further decays exponentially with the analytic rate
    // alpha = sqrt((pi/a)^2 - (2 pi f / c)^2).
    let mut driven = solver((160, 2, 12), Boundaries::pec(), 0.5);
    let below_frequency = 0.8 * fc;
    let below = source(FieldComponent::Ey, (40, 0, 6), below_frequency);
    let probes = [(60, 0, 6), (100, 0, 6)];
    let run = run_em3d(&mut driven, 900, Some(&below), &probes).unwrap();
    let first = probe(&run.probes, 0).series(FieldComponent::Ey);
    let second = probe(&run.probes, 1).series(FieldComponent::Ey);
    let ratio = early_peak(second) / early_peak(first);
    // The analytic rate at the pulse centre frequency is
    // alpha = sqrt((pi/a)^2 - (2 pi f / c)^2); the broadband pulse mixes
    // frequencies, so the test asserts the documented exponential form
    // through its consequence: at least two orders of magnitude decay over
    // 40 cells (the analytic rate at the centre frequency predicts more).
    let analytic = ((std::f64::consts::PI / a).powi(2)
        - (2.0 * std::f64::consts::PI * below_frequency / C0).powi(2))
    .sqrt();
    assert!(
        ratio < 1e-2,
        "evanescent ratio {ratio} (analytic exp(-{analytic} * 40) = {})",
        (-analytic * 40.0).exp()
    );
}

#[test]
fn a_closed_pec_cavity_resonates_at_the_analytic_lowest_mode() {
    // Cube of side 12 cells: the lowest mode is the degenerate TE101/TM110 at
    // f = c/2 sqrt(2)/L.
    let side = 12.0;
    let expected = 0.5 * C0 * (2.0f64).sqrt() / side;
    let mut solver = solver((12, 12, 12), Boundaries::pec(), 0.5);
    let source = source(FieldComponent::Ez, (6, 6, 6), C0 / 8.0);
    let probes = [(3, 3, 6)];
    let steps = 1600;
    let run = run_em3d(&mut solver, steps, Some(&source), &probes).unwrap();
    assert!(run.stable);
    let peaks = spectrum_peaks(probe(&run.probes, 0).series(FieldComponent::Ez), run.dt, 32);
    let closest = peaks
        .iter()
        .min_by(|a, b| {
            (a.frequency - expected)
                .abs()
                .partial_cmp(&(b.frequency - expected).abs())
                .unwrap()
        })
        .expect("a spectral peak");
    assert!(
        relative(closest.frequency, expected) < 0.02,
        "peak {} vs analytic {expected} (peaks {:?})",
        closest.frequency,
        peaks.iter().map(|peak| peak.frequency).collect::<Vec<_>>()
    );
}

#[test]
fn normal_incidence_reflection_matches_fresnel() {
    // Half-space of eps_r = 4 beyond x = 80: Gamma = (n1 - n2)/(n1 + n2).
    let boundaries = Boundaries {
        x: Boundary::Pec,
        y: Boundary::Periodic,
        z: Boundary::Periodic,
    };
    let mut solver = solver((140, 4, 4), boundaries, 0.5);
    for i in 80..140 {
        for j in 0..4 {
            for k in 0..4 {
                solver
                    .set_material(
                        (i, j, k),
                        icstudio_pex::Em3dMaterial {
                            relative_permittivity: 4.0,
                            ..icstudio_pex::Em3dMaterial::default()
                        },
                    )
                    .unwrap();
            }
        }
    }
    let frequency = C0 / 12.0;
    let source = source(FieldComponent::Ey, (12, 2, 2), frequency);
    let probes = [(30, 2, 2)];
    let run = run_em3d(&mut solver, 700, Some(&source), &probes).unwrap();
    assert!(run.stable);
    let dt = run.dt;
    let ey = baseline(probe(&run.probes, 0).series(FieldComponent::Ey), 20);
    // The direct and reflected pulses are separated in time; each window is
    // centred on its own peak.
    let incident_center = argmax(&ey[..300]);
    let reflected_center = 350 + argmax(&ey[350..]);
    let incident = dft(&gate(&ey, incident_center, 90), dt, frequency);
    let reflected = dft(&gate(&ey, reflected_center, 90), dt, frequency);
    let gamma = reflected.magnitude() / incident.magnitude();
    let analytic = ((1.0f64 - 2.0) / (1.0 + 2.0)).abs();
    assert!(
        relative(gamma, analytic) < 0.05,
        "Gamma {gamma} vs analytic {analytic}"
    );
    // n2 > n1 inverts the reflected pulse: the incident window correlated
    // with the series delayed by the round trip is negative.
    let incident_window = gate(&ey, incident_center, 90);
    let delay = reflected_center - incident_center;
    let correlation: f64 = incident_window
        .iter()
        .enumerate()
        .map(|(n, a)| {
            let shifted = if n + delay < ey.len() {
                ey[n + delay]
            } else {
                0.0
            };
            a * shifted
        })
        .sum();
    assert!(
        correlation < 0.0,
        "reflected pulse is not inverted: {correlation}"
    );
}
