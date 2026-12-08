//! Photonics parity checks: the symmetric-slab single-mode cutoff at
//! `V = pi/2` and the microring free spectral range against the analytic
//! `lambda^2 / (n_g L)`.

use std::f64::consts::PI;

use crate::Check;
use crate::checks::guard;
use icstudio_pex::{Microring, Polarization, slab_modes};

/// At `V = pi/2` the symmetric slab is exactly at the second-mode cutoff, so
/// exactly the fundamental is guided and its reported V is `pi/2`.
pub fn slab_cutoff_v_pi_over_2() -> Check {
    const ENGINE: &str = "photonics";
    const NAME: &str = "slab_cutoff_v_pi_over_2";
    guard(ENGINE, NAME, || {
        let wavelength: f64 = 1.0;
        let n_core: f64 = 2.0;
        let n_clad: f64 = 1.0;
        // V = (pi t / lambda) sqrt(n_core^2 - n_clad^2) = pi/2.
        let thickness = wavelength / (2.0 * (n_core * n_core - n_clad * n_clad).sqrt());
        let modes = slab_modes(
            n_core,
            (n_clad, n_clad),
            thickness,
            wavelength,
            Polarization::Te,
        );
        let fundamental = modes
            .first()
            .map(|mode| mode.normalized_frequency_v)
            .unwrap_or(0.0);
        // At the exact cutoff a higher mode sits on the cladding index; any
        // mode meaningfully above it would be genuinely guided and break the
        // single-mode condition.
        let beyond_cutoff = modes
            .iter()
            .skip(1)
            .all(|mode| mode.effective_index - n_clad <= 1e-9);
        Ok(Check::custom(
            ENGINE,
            NAME,
            PI / 2.0,
            fundamental,
            1e-12,
            (fundamental - PI / 2.0).abs() < 1e-12 && beyond_cutoff,
            &format!(
                "symmetric slab at the analytic cutoff: {} mode(s), effective indices [{}]",
                modes.len(),
                modes
                    .iter()
                    .map(|mode| crate::number(mode.effective_index))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ))
    })
}

/// Adjacent ring resonances are spaced by the free spectral range to first
/// order: the exact order spacing differs from `lambda^2 / (n_g L)` by about
/// `1/m`.
pub fn ring_free_spectral_range() -> Check {
    const ENGINE: &str = "photonics";
    const NAME: &str = "ring_free_spectral_range";
    guard(ENGINE, NAME, || {
        let ring = Microring::new(100e-6, 4.0, 3.0, 0.2).map_err(|error| error.0)?;
        let wavelength = 1.55e-6;
        let fsr = ring.fsr_m(wavelength).map_err(|error| error.0)?;
        let resonances = ring
            .resonance_wavelengths(wavelength, 2)
            .map_err(|error| error.0)?;
        if resonances.len() != 2 {
            return Err("the ring must return two resonances".to_string());
        }
        let spacing = resonances[1] - resonances[0];
        Ok(Check::relative(
            ENGINE,
            NAME,
            fsr,
            spacing,
            1e-3,
            "spacing of adjacent exact resonance orders against lambda^2 / (n_g 2 pi R)",
        ))
    })
}
