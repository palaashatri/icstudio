//! Photonic waveguide eigenmodes and compact models.
//!
//! # Slab waveguide eigenmodes
//!
//! A three-layer step-index slab: a core of thickness `t` and index `n_core`
//! between a lower and an upper cladding. For free-space wavenumber
//! `k0 = 2 pi / lambda` a guided mode has the transverse wavenumbers
//!
//! - `kappa = k0 sqrt(n_core^2 - n_eff^2)` in the core,
//! - `gamma = k0 sqrt(n_eff^2 - n_clad^2)` in each cladding,
//!
//! and the dispersion relation of mode order `m` is the standard
//! Maxwell-boundary-condition result
//!
//! `kappa t = m pi + arctan(w_lower gamma_lower / kappa) + arctan(w_upper gamma_upper / kappa)`
//!
//! with `w = 1` for TE (transverse E along the slab) and
//! `w = (n_core / n_clad)^2` for TM. At the lower bracket `n_max` (the larger
//! cladding index) the residual is positive exactly when the mode is guided;
//! it decreases strictly with `n_eff` and is negative at `n_core`, so each
//! guided order is isolated by a bracketed bisection over
//! `[n_max, n_core)`. Orders are scanned from zero and stop at the first
//! unguided one. The normalized frequency is
//! `V = (pi t / lambda) sqrt(n_core^2 - n_max^2)` -- half the usual
//! full-thickness V, so the symmetric single-mode condition is exactly
//! `V = pi/2`.
//!
//! Bounded approximations, documented rather than silently assumed:
//!
//! - step-index, lossless, isotropic slab with semi-infinite claddings and no
//!   material dispersion (the indices are supplied at the given wavelength);
//! - the mode list is capped at [`MAX_SLAB_MODES`], keeping the fundamental;
//! - bisection stops when the bracket is `1e-12 n_core` wide or after
//!   [`SLAB_BISECTION_ITERATIONS`] halvings;
//! - the confinement factor is the fraction of the principal transverse
//!   field (`E_y` for TE, `H_y` for TM) carried by the core, weighted by
//!   `1/n^2` for TM to follow the power density; it is a first-order measure
//!   of the modal overlap, not a full vectorial mode solve;
//! - invalid parameters (non-finite, non-positive thickness or wavelength,
//!   non-positive indices, or `n_core <= n_max`) return an empty list.
//!
//! # Compact models
//!
//! [`Microring`] is a two-coupler add-drop ring and [`Mzi`] is a two-arm
//! interferometer. Both use the group index as the only dispersion model
//! (`n_eff(lambda) ~ n_g`), which is the bounded approximation of the compact
//! models: exact resonance order counting at a centre wavelength, first-order
//! FSR `lambda^2 / (n_g L)`, and the Airy response of a lossy ring.

use std::f64::consts::PI;

use crate::PexError;

/// Maximum number of slab modes returned by [`slab_modes`].
pub const MAX_SLAB_MODES: usize = 64;
/// Bisection halving cap of one slab mode root find.
pub const SLAB_BISECTION_ITERATIONS: usize = 200;
/// Bisection stops once the effective-index bracket is this fraction of
/// `n_core` wide (f64 has 53 bits, so far fewer halvings are ever needed).
const SLAB_INDEX_TOLERANCE: f64 = 1e-12;

/// Polarization of a slab mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Polarization {
    /// Transverse electric: E along the slab, `w = 1` in the dispersion.
    Te,
    /// Transverse magnetic: H along the slab, `w = (n_core / n_clad)^2`.
    Tm,
}

impl Polarization {
    /// Short uppercase name (`TE` or `TM`).
    pub fn name(self) -> &'static str {
        match self {
            Polarization::Te => "TE",
            Polarization::Tm => "TM",
        }
    }
}

/// One guided slab mode.
#[derive(Debug, Clone, PartialEq)]
pub struct SlabMode {
    /// Polarization the mode was solved for.
    pub polarization: Polarization,
    /// Effective index `n_eff = beta / k0`, strictly between the larger
    /// cladding index and `n_core`.
    pub effective_index: f64,
    /// Fraction of the principal transverse field in the core, in `[0, 1]`.
    pub confinement_factor: f64,
    /// Normalized frequency `V = (pi t / lambda) sqrt(n_core^2 - n_max^2)`.
    pub normalized_frequency_v: f64,
}

/// Guided modes of a three-layer slab waveguide, sorted by descending
/// effective index (mode order zero first).
///
/// `n_clad` is `(lower, upper)`; equal entries are the symmetric slab. See
/// the module documentation for the dispersion relations, the bisection
/// bracket, the iteration caps, and the bounded approximations. Invalid
/// parameters return an empty list; a valid but weakly guiding asymmetric
/// slab can also have no guided mode.
pub fn slab_modes(
    n_core: f64,
    n_clad: (f64, f64),
    thickness: f64,
    wavelength: f64,
    polarization: Polarization,
) -> Vec<SlabMode> {
    let (n_lower, n_upper) = n_clad;
    let n_max = n_lower.max(n_upper);
    let valid = n_core.is_finite()
        && n_lower.is_finite()
        && n_upper.is_finite()
        && thickness.is_finite()
        && wavelength.is_finite()
        && n_core > n_max
        && n_lower > 0.0
        && n_upper > 0.0
        && thickness > 0.0
        && wavelength > 0.0;
    if !valid {
        return Vec::new();
    }
    let k0 = 2.0 * PI / wavelength;
    let v = PI * thickness / wavelength * (n_core * n_core - n_max * n_max).sqrt();
    let slab = Slab {
        n_core,
        n_lower,
        n_upper,
        k0,
        thickness,
    };
    let mut modes = Vec::new();
    for order in 0..MAX_SLAB_MODES {
        let Some(effective_index) = slab.bisect(order, polarization) else {
            break;
        };
        modes.push(SlabMode {
            polarization,
            effective_index,
            confinement_factor: slab.confinement(effective_index, polarization),
            normalized_frequency_v: v,
        });
    }
    modes.sort_by(|a, b| b.effective_index.total_cmp(&a.effective_index));
    modes
}

/// Validated slab parameters shared by the solver helpers.
struct Slab {
    n_core: f64,
    n_lower: f64,
    n_upper: f64,
    k0: f64,
    thickness: f64,
}

impl Slab {
    /// Root of one mode order by bisection, or `None` when it is below cutoff.
    fn bisect(&self, order: usize, polarization: Polarization) -> Option<f64> {
        let mut lo = self.n_lower.max(self.n_upper);
        let mut hi = self.n_core;
        if self.residual(lo, order, polarization) <= 0.0 {
            return None;
        }
        for _ in 0..SLAB_BISECTION_ITERATIONS {
            if hi - lo <= SLAB_INDEX_TOLERANCE * self.n_core {
                break;
            }
            let mid = 0.5 * (lo + hi);
            if self.residual(mid, order, polarization) > 0.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(0.5 * (lo + hi))
    }

    /// Residual `kappa t - m pi - arctan(w_l gamma_l / kappa) - arctan(w_u gamma_u / kappa)`,
    /// strictly decreasing in `n_eff` inside the bracket.
    fn residual(&self, n_eff: f64, order: usize, polarization: Polarization) -> f64 {
        let kappa = self.k0 * (self.n_core * self.n_core - n_eff * n_eff).max(0.0).sqrt();
        if kappa <= 0.0 {
            // The n_eff -> n_core limit: every arctangent tends to pi/2.
            return -(order as f64 + 1.0) * PI;
        }
        let gamma_lower = self.gamma(n_eff, self.n_lower);
        let gamma_upper = self.gamma(n_eff, self.n_upper);
        kappa * self.thickness
            - order as f64 * PI
            - (self.weight(polarization, self.n_lower) * gamma_lower / kappa).atan()
            - (self.weight(polarization, self.n_upper) * gamma_upper / kappa).atan()
    }

    /// Fraction of the principal transverse field in the core.
    fn confinement(&self, n_eff: f64, polarization: Polarization) -> f64 {
        let kappa = self.k0 * (self.n_core * self.n_core - n_eff * n_eff).max(0.0).sqrt();
        if kappa <= 0.0 {
            return 0.0;
        }
        let gamma_lower = self.gamma(n_eff, self.n_lower);
        let gamma_upper = self.gamma(n_eff, self.n_upper);
        // Field at the lower interface is 1; the slope ratio follows the same
        // boundary condition as the dispersion relation.
        let a = self.weight(polarization, self.n_lower) * gamma_lower / kappa;
        let (sin, cos) = (kappa * self.thickness).sin_cos();
        let field_upper = cos + a * sin;
        let core_integral = (1.0 + a * a) * self.thickness / 2.0
            + (1.0 - a * a) * (2.0 * kappa * self.thickness).sin() / (4.0 * kappa)
            + a * sin * sin / kappa;
        // Power carried by the principal field: plain L2 for TE, weighted by
        // 1/n^2 for TM (the Poynting flux of H_y).
        let (core, lower, upper) = match polarization {
            Polarization::Te => (
                core_integral,
                half_decay_power(1.0, gamma_lower),
                half_decay_power(field_upper, gamma_upper),
            ),
            Polarization::Tm => (
                core_integral / (self.n_core * self.n_core),
                half_decay_power(1.0, gamma_lower) / (self.n_lower * self.n_lower),
                half_decay_power(field_upper, gamma_upper) / (self.n_upper * self.n_upper),
            ),
        };
        let total = core + lower + upper;
        if !total.is_finite() || total <= 0.0 {
            return 0.0;
        }
        (core / total).clamp(0.0, 1.0)
    }

    /// Cladding decay constant `k0 sqrt(n_eff^2 - n_clad^2)`.
    fn gamma(&self, n_eff: f64, n_clad: f64) -> f64 {
        self.k0 * (n_eff * n_eff - n_clad * n_clad).max(0.0).sqrt()
    }

    /// Index factor of the dispersion: `1` for TE and `(n_core/n_clad)^2`
    /// for TM.
    fn weight(&self, polarization: Polarization, n_clad: f64) -> f64 {
        match polarization {
            Polarization::Te => 1.0,
            Polarization::Tm => (self.n_core / n_clad) * (self.n_core / n_clad),
        }
    }
}

/// Power of an exponentially decaying field `amplitude exp(-gamma z)`:
/// `amplitude^2 / (2 gamma)`, infinite at cutoff (gamma = 0).
fn half_decay_power(amplitude: f64, gamma: f64) -> f64 {
    if gamma > 0.0 {
        amplitude * amplitude / (2.0 * gamma)
    } else {
        f64::INFINITY
    }
}

/// Two-coupler add-drop microring (one input, through, add, and drop port).
///
/// With power cross-coupling `kappa` per coupler (self-coupling `1 - kappa`),
/// round-trip field amplitude `a = 10^(-loss L / 20)` and round-trip phase
/// `theta = 2 pi n_g L / lambda`, the Airy responses are
///
/// - through: `(1 - kappa) |1 - a e^{i theta}|^2 / |1 - a (1 - kappa) e^{i theta}|^2`
/// - drop: `kappa^2 a / |1 - a (1 - kappa) e^{i theta}|^2`
///
/// (equal couplers, loss spread evenly over the ring, add port empty). They
/// sum to one exactly for a lossless ring and fall off resonance otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct Microring {
    /// Ring radius in metres, finite and positive.
    pub radius_m: f64,
    /// Group index, finite and positive.
    pub group_index: f64,
    /// Propagation loss in dB per centimetre, finite and non-negative.
    pub loss_db_per_cm: f64,
    /// Power cross-coupling of each coupler, in `[0, 1]`.
    pub coupling_kappa: f64,
}

impl Microring {
    /// Validates and constructs a microring.
    pub fn new(
        radius_m: f64,
        group_index: f64,
        loss_db_per_cm: f64,
        coupling_kappa: f64,
    ) -> Result<Self, PexError> {
        if !radius_m.is_finite() || radius_m <= 0.0 {
            return Err(PexError(format!(
                "microring radius must be finite and positive, found {radius_m}"
            )));
        }
        if !group_index.is_finite() || group_index <= 0.0 {
            return Err(PexError(format!(
                "microring group index must be finite and positive, found {group_index}"
            )));
        }
        if !loss_db_per_cm.is_finite() || loss_db_per_cm < 0.0 {
            return Err(PexError(format!(
                "microring loss must be finite and non-negative, found {loss_db_per_cm}"
            )));
        }
        if !coupling_kappa.is_finite() || !(0.0..=1.0).contains(&coupling_kappa) {
            return Err(PexError(format!(
                "microring coupling kappa must be in [0, 1], found {coupling_kappa}"
            )));
        }
        Ok(Microring {
            radius_m,
            group_index,
            loss_db_per_cm,
            coupling_kappa,
        })
    }

    /// Ring circumference `2 pi R` in metres.
    pub fn circumference_m(&self) -> f64 {
        2.0 * PI * self.radius_m
    }

    /// Round-trip field amplitude attenuation `a = 10^(-loss L / 20)`.
    pub fn round_trip_amplitude(&self) -> f64 {
        let loss_db = self.loss_db_per_cm * self.circumference_m() * 100.0;
        10f64.powf(-loss_db / 20.0)
    }

    /// Free spectral range `lambda^2 / (n_g 2 pi R)` at `wavelength_m`.
    pub fn fsr_m(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let wavelength = checked_wavelength(wavelength_m)?;
        Ok(wavelength * wavelength / (self.group_index * self.circumference_m()))
    }

    /// Round-trip phase `2 pi n_g L / lambda` (a resonance is a multiple of
    /// `2 pi`).
    pub fn round_trip_phase(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let wavelength = checked_wavelength(wavelength_m)?;
        Ok(2.0 * PI * self.group_index * self.circumference_m() / wavelength)
    }

    /// Resonance wavelengths `lambda_m = n_g L / m` nearest to `center_m`,
    /// `count` of them sorted ascending.
    ///
    /// The order is exact for the constant-group-index model, so adjacent
    /// spacing equals the local FSR to first order rather than by
    /// construction.
    pub fn resonance_wavelengths(&self, center_m: f64, count: usize) -> Result<Vec<f64>, PexError> {
        let center = checked_wavelength(center_m)?;
        if count == 0 {
            return Ok(Vec::new());
        }
        let order = self.round_trip_phase(center)? / (2.0 * PI);
        let base = order.round() as i64;
        let mut candidates: Vec<(f64, f64)> = Vec::new();
        for offset in -(count as i64)..=(count as i64) {
            let m = base + offset;
            if m <= 0 {
                continue;
            }
            let wavelength = self.group_index * self.circumference_m() / m as f64;
            if wavelength.is_finite() && wavelength > 0.0 {
                candidates.push(((wavelength - center).abs(), wavelength));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        candidates.truncate(count);
        let mut wavelengths: Vec<f64> = candidates.into_iter().map(|(_, w)| w).collect();
        wavelengths.sort_by(f64::total_cmp);
        Ok(wavelengths)
    }

    /// Finesse `pi sqrt(rho) / (1 - rho)` with the round-trip power survival
    /// `rho = a (1 - kappa)`; infinite for a lossless uncoupled ring
    /// (`rho = 1`).
    pub fn finesse(&self) -> f64 {
        let rho = self.round_trip_amplitude() * (1.0 - self.coupling_kappa);
        if rho >= 1.0 {
            return f64::INFINITY;
        }
        PI * rho.sqrt() / (1.0 - rho)
    }

    /// Loaded quality factor `lambda * finesse / FSR` at `wavelength_m`.
    pub fn q_factor(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let wavelength = checked_wavelength(wavelength_m)?;
        Ok(wavelength * self.finesse() / self.fsr_m(wavelength)?)
    }

    /// Through-port power at `wavelength_m` (Airy formula in the type docs).
    pub fn through_power(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let (through, _) = self.airy(wavelength_m)?;
        Ok(through)
    }

    /// Drop-port power at `wavelength_m` (Airy formula in the type docs).
    pub fn drop_power(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let (_, drop) = self.airy(wavelength_m)?;
        Ok(drop)
    }

    /// `(through, drop)` powers at `wavelength_m`.
    fn airy(&self, wavelength_m: f64) -> Result<(f64, f64), PexError> {
        let phase = self.round_trip_phase(wavelength_m)?;
        let kappa = self.coupling_kappa;
        if kappa == 0.0 {
            // An uncoupled ring passes everything through.
            return Ok((1.0, 0.0));
        }
        let a = self.round_trip_amplitude();
        let self_coupling = 1.0 - kappa;
        let (sin, cos) = phase.sin_cos();
        let re = 1.0 - a * self_coupling * cos;
        let im = -a * self_coupling * sin;
        let denominator = re * re + im * im;
        let through = self_coupling * ((1.0 - a * cos) * (1.0 - a * cos) + (a * sin) * (a * sin))
            / denominator;
        let drop = kappa * kappa * a / denominator;
        Ok((through, drop))
    }
}

/// Mach-Zehnder interferometer with arm imbalance `delta_l_m`.
///
/// The phase difference is `phi = 2 pi n_g delta_l / lambda`, the bar port
/// carries `cos^2(phi / 2)` and the cross port `sin^2(phi / 2)`, so the
/// extinction points are odd multiples of `pi`. The free spectral range is
/// `lambda^2 / (n_g delta_l)`, the same first-order form as the ring.
#[derive(Debug, Clone, PartialEq)]
pub struct Mzi {
    /// Arm length imbalance in metres, finite and positive.
    pub delta_l_m: f64,
    /// Group index, finite and positive.
    pub group_index: f64,
}

impl Mzi {
    /// Validates and constructs an MZI.
    pub fn new(delta_l_m: f64, group_index: f64) -> Result<Self, PexError> {
        if !delta_l_m.is_finite() || delta_l_m <= 0.0 {
            return Err(PexError(format!(
                "MZI arm imbalance must be finite and positive, found {delta_l_m}"
            )));
        }
        if !group_index.is_finite() || group_index <= 0.0 {
            return Err(PexError(format!(
                "MZI group index must be finite and positive, found {group_index}"
            )));
        }
        Ok(Mzi {
            delta_l_m,
            group_index,
        })
    }

    /// Differential phase `2 pi n_g delta_l / lambda`.
    pub fn phase(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let wavelength = checked_wavelength(wavelength_m)?;
        Ok(2.0 * PI * self.group_index * self.delta_l_m / wavelength)
    }

    /// Bar-port power `cos^2(phi / 2)`.
    pub fn bar_power(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let half = self.phase(wavelength_m)? / 2.0;
        Ok(half.cos() * half.cos())
    }

    /// Cross-port power `sin^2(phi / 2)`.
    pub fn cross_power(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let half = self.phase(wavelength_m)? / 2.0;
        Ok(half.sin() * half.sin())
    }

    /// Free spectral range `lambda^2 / (n_g delta_l)`.
    pub fn fsr_m(&self, wavelength_m: f64) -> Result<f64, PexError> {
        let wavelength = checked_wavelength(wavelength_m)?;
        Ok(wavelength * wavelength / (self.group_index * self.delta_l_m))
    }
}

/// Rejects non-finite and non-positive wavelengths.
fn checked_wavelength(wavelength_m: f64) -> Result<f64, PexError> {
    if !wavelength_m.is_finite() || wavelength_m <= 0.0 {
        return Err(PexError(format!(
            "wavelength must be finite and positive, found {wavelength_m}"
        )));
    }
    Ok(wavelength_m)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAMBDA: f64 = 1.55e-6;
    const N_CORE: f64 = 3.48;
    const N_CLAD: f64 = 1.44;

    fn thickness_for_v(v: f64) -> f64 {
        let numerical_aperture = (N_CORE * N_CORE - N_CLAD * N_CLAD).sqrt();
        v * LAMBDA / (PI * numerical_aperture)
    }

    fn modes(v: f64, polarization: Polarization) -> Vec<SlabMode> {
        slab_modes(
            N_CORE,
            (N_CLAD, N_CLAD),
            thickness_for_v(v),
            LAMBDA,
            polarization,
        )
    }

    #[test]
    fn fundamental_mode_is_between_the_cladding_and_the_core() {
        for polarization in [Polarization::Te, Polarization::Tm] {
            let modes = modes(1.0, polarization);
            assert_eq!(modes.len(), 1);
            let fundamental = &modes[0];
            assert!(fundamental.effective_index > N_CLAD);
            assert!(fundamental.effective_index < N_CORE);
            assert!((fundamental.normalized_frequency_v - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn single_mode_cutoff_is_v_half_pi() {
        // Just below the cutoff of the second (odd) mode: one mode.
        assert_eq!(modes(PI / 2.0 - 0.01, Polarization::Te).len(), 1);
        // Just above: the second mode appears.
        assert_eq!(modes(PI / 2.0 + 0.01, Polarization::Te).len(), 2);
    }

    #[test]
    fn mode_count_matches_the_v_based_count() {
        for v in [0.5, 1.0, 2.0, 3.5, 5.0, 7.3] {
            let expected = ((2.0 * v / PI).floor() as usize) + 1;
            assert_eq!(
                modes(v, Polarization::Te).len(),
                expected,
                "V = {v} expects {expected} TE modes"
            );
            assert_eq!(
                modes(v, Polarization::Tm).len(),
                expected,
                "V = {v} expects {expected} TM modes"
            );
        }
    }

    #[test]
    fn tm_effective_index_is_below_te() {
        let te = &modes(2.0, Polarization::Te)[0];
        let tm = &modes(2.0, Polarization::Tm)[0];
        assert!(tm.effective_index < te.effective_index);
        assert!(tm.effective_index > N_CLAD);
    }

    #[test]
    fn confinement_is_bounded_and_grows_with_thickness() {
        let thin = &slab_modes(N_CORE, (N_CLAD, N_CLAD), 0.2e-6, LAMBDA, Polarization::Te)[0];
        let thick = &slab_modes(N_CORE, (N_CLAD, N_CLAD), 1.0e-6, LAMBDA, Polarization::Te)[0];
        for mode in [thin, thick] {
            assert!(mode.confinement_factor > 0.0, "{mode:?}");
            assert!(mode.confinement_factor < 1.0, "{mode:?}");
        }
        assert!(
            thick.confinement_factor > thin.confinement_factor,
            "{thick:?} vs {thin:?}"
        );
        // TM confinement is also bounded.
        let tm = &slab_modes(N_CORE, (N_CLAD, N_CLAD), 1.0e-6, LAMBDA, Polarization::Tm)[0];
        assert!(tm.confinement_factor > 0.0 && tm.confinement_factor < 1.0);
    }

    #[test]
    fn a_large_core_approaches_the_core_index() {
        let modes = slab_modes(N_CORE, (N_CLAD, N_CLAD), 20e-6, LAMBDA, Polarization::Te);
        assert!(!modes.is_empty());
        let fundamental = &modes[0];
        assert!(
            (N_CORE - fundamental.effective_index) / N_CORE < 0.01,
            "{fundamental:?}"
        );
    }

    #[test]
    fn asymmetric_claddings_bracket_the_mode() {
        let (lower, upper) = (1.44, 1.60);
        let modes = slab_modes(N_CORE, (lower, upper), 1.0e-6, LAMBDA, Polarization::Te);
        assert!(!modes.is_empty());
        for mode in &modes {
            assert!(mode.effective_index > upper.max(lower));
            assert!(mode.effective_index < N_CORE);
        }
        // Swapping the claddings changes nothing about the guided modes: the
        // dispersion only sees the pair.
        let swapped = slab_modes(N_CORE, (upper, lower), 1.0e-6, LAMBDA, Polarization::Te);
        assert_eq!(modes.len(), swapped.len());
        for (a, b) in modes.iter().zip(&swapped) {
            assert!((a.effective_index - b.effective_index).abs() < 1e-9);
            assert!((a.confinement_factor - b.confinement_factor).abs() < 1e-9);
        }
    }

    #[test]
    fn invalid_slab_parameters_return_no_modes() {
        let none = |n_core: f64, n_clad: (f64, f64), t: f64, lambda: f64| {
            slab_modes(n_core, n_clad, t, lambda, Polarization::Te)
        };
        assert!(none(N_CORE, (N_CLAD, N_CLAD), 0.0, LAMBDA).is_empty());
        assert!(none(N_CORE, (N_CLAD, N_CLAD), 1e-6, 0.0).is_empty());
        assert!(none(N_CORE, (N_CLAD, N_CLAD), 1e-6, f64::NAN).is_empty());
        assert!(none(N_CLAD, (N_CLAD, N_CLAD), 1e-6, LAMBDA).is_empty());
        assert!(none(N_CORE, (N_CORE, N_CLAD), 1e-6, LAMBDA).is_empty());
        assert!(none(N_CORE, (-1.0, N_CLAD), 1e-6, LAMBDA).is_empty());
    }

    const RADIUS: f64 = 10e-6;
    const GROUP_INDEX: f64 = 4.2;

    fn ring(loss_db_per_cm: f64, kappa: f64) -> Microring {
        Microring::new(RADIUS, GROUP_INDEX, loss_db_per_cm, kappa).unwrap()
    }

    #[test]
    fn ring_fsr_matches_the_first_order_formula() {
        let ring = ring(2.0, 0.1);
        let expected = LAMBDA * LAMBDA / (GROUP_INDEX * 2.0 * PI * RADIUS);
        let fsr = ring.fsr_m(LAMBDA).unwrap();
        assert!((fsr - expected).abs() < 1e-18, "{fsr} vs {expected}");
        // 1.55 um, n_g 4.2, R 10 um: about 9.1 nm.
        assert!((fsr - 9.104e-9).abs() < 1e-12, "{fsr}");
    }

    #[test]
    fn ring_resonance_spacing_matches_the_fsr() {
        let ring = ring(2.0, 0.1);
        let resonances = ring.resonance_wavelengths(LAMBDA, 5).unwrap();
        assert_eq!(resonances.len(), 5);
        let fsr = ring.fsr_m(LAMBDA).unwrap();
        for pair in resonances.windows(2) {
            let spacing = pair[1] - pair[0];
            // The first-order FSR is evaluated at the pair midpoint, where
            // the exact constant-index spacing agrees to second order.
            let local = ring.fsr_m(0.5 * (pair[0] + pair[1])).unwrap();
            assert!(
                (spacing - local).abs() / local < 1e-3,
                "spacing {spacing} vs local FSR {local}"
            );
            // And the centre-wavelength FSR is the same to first order: the
            // FSR varies by O(spacing / lambda) across a few resonances.
            assert!(
                (spacing - fsr).abs() / fsr < 0.05,
                "spacing {spacing} vs FSR {fsr}"
            );
        }
        // Every resonance is exactly on an integer round-trip order.
        for wavelength in &resonances {
            let order = ring.round_trip_phase(*wavelength).unwrap() / (2.0 * PI);
            assert!((order - order.round()).abs() < 1e-9, "{order}");
        }
    }

    #[test]
    fn ring_q_factor_decreases_with_loss() {
        let low_loss = ring(0.5, 0.1).q_factor(LAMBDA).unwrap();
        let high_loss = ring(5.0, 0.1).q_factor(LAMBDA).unwrap();
        assert!(low_loss > high_loss, "{low_loss} vs {high_loss}");
        assert!(high_loss > 0.0);
    }

    #[test]
    fn lossless_ring_conserves_through_plus_drop() {
        let ring = ring(0.0, 0.3);
        let fsr = ring.fsr_m(LAMBDA).unwrap();
        let mut saw_resonance = false;
        for index in 0..32 {
            let wavelength = LAMBDA - fsr / 2.0 + fsr * index as f64 / 31.0;
            let through = ring.through_power(wavelength).unwrap();
            let drop = ring.drop_power(wavelength).unwrap();
            assert!((through + drop - 1.0).abs() <= 1e-9, "{through} + {drop}");
            if drop > 0.5 {
                saw_resonance = true;
            }
        }
        assert!(saw_resonance, "the sweep crosses a resonance");
    }

    #[test]
    fn lossy_ring_loses_power() {
        let ring = ring(10.0, 0.3);
        let fsr = ring.fsr_m(LAMBDA).unwrap();
        for index in 0..16 {
            let wavelength = LAMBDA - fsr / 2.0 + fsr * index as f64 / 15.0;
            let total =
                ring.through_power(wavelength).unwrap() + ring.drop_power(wavelength).unwrap();
            assert!(total <= 1.0 + 1e-9, "{total}");
        }
    }

    #[test]
    fn mzi_extinguishes_at_odd_multiples_of_pi() {
        let delta_l = 100e-6;
        let mzi = Mzi::new(delta_l, GROUP_INDEX).unwrap();
        // phi = pi at lambda = 2 n_g delta_l.
        let wavelength = 2.0 * GROUP_INDEX * delta_l;
        assert!((mzi.phase(wavelength).unwrap() - PI).abs() < 1e-9);
        assert!(mzi.bar_power(wavelength).unwrap() < 1e-24);
        assert!((mzi.cross_power(wavelength).unwrap() - 1.0).abs() < 1e-12);
        // phi = 3 pi is the next extinction point.
        let wavelength = 2.0 * GROUP_INDEX * delta_l / 3.0;
        assert!((mzi.phase(wavelength).unwrap() - 3.0 * PI).abs() < 1e-9);
        assert!(mzi.bar_power(wavelength).unwrap() < 1e-24);
        // At even multiples the bar port is open.
        let wavelength = GROUP_INDEX * delta_l; // phi = 2 pi
        assert!(mzi.bar_power(wavelength).unwrap() > 1.0 - 1e-12);
    }

    #[test]
    fn mzi_fsr_is_one_phase_period() {
        let mzi = Mzi::new(100e-6, GROUP_INDEX).unwrap();
        let fsr = mzi.fsr_m(LAMBDA).unwrap();
        let shifted = LAMBDA + fsr;
        let phase_difference = mzi.phase(LAMBDA).unwrap() - mzi.phase(shifted).unwrap();
        // One FSR shifts the phase by one period; the first-order FSR leaves
        // a relative error of order FSR / lambda.
        assert!(
            (phase_difference - 2.0 * PI).abs() / (2.0 * PI) < 1e-2,
            "{phase_difference}"
        );
        // Bar and cross ports always conserve power.
        assert!(
            (mzi.bar_power(shifted).unwrap() + mzi.cross_power(shifted).unwrap() - 1.0).abs()
                < 1e-12
        );
    }

    #[test]
    fn invalid_compact_model_parameters_are_rejected() {
        assert!(Microring::new(0.0, GROUP_INDEX, 1.0, 0.1).is_err());
        assert!(Microring::new(-1e-6, GROUP_INDEX, 1.0, 0.1).is_err());
        assert!(Microring::new(RADIUS, 0.0, 1.0, 0.1).is_err());
        assert!(Microring::new(RADIUS, GROUP_INDEX, -1.0, 0.1).is_err());
        assert!(Microring::new(RADIUS, GROUP_INDEX, 1.0, -0.1).is_err());
        assert!(Microring::new(RADIUS, GROUP_INDEX, 1.0, 1.5).is_err());
        assert!(Microring::new(RADIUS, GROUP_INDEX, 1.0, f64::NAN).is_err());
        assert!(Microring::new(f64::NAN, GROUP_INDEX, 1.0, 0.1).is_err());
        let ring = ring(1.0, 0.1);
        assert!(ring.fsr_m(0.0).is_err());
        assert!(ring.through_power(-1.0).is_err());
        assert!(ring.resonance_wavelengths(0.0, 4).is_err());

        assert!(Mzi::new(0.0, GROUP_INDEX).is_err());
        assert!(Mzi::new(-2.0, GROUP_INDEX).is_err());
        assert!(Mzi::new(1e-4, 0.0).is_err());
        assert!(Mzi::new(1e-4, f64::INFINITY).is_err());
        let mzi = Mzi::new(1e-4, GROUP_INDEX).unwrap();
        assert!(mzi.phase(0.0).is_err());
        assert!(mzi.fsr_m(f64::NAN).is_err());
    }
}
