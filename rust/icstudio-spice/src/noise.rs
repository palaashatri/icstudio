//! Small-signal noise analysis at the DC operating point.
//!
//! Every noise source is an independent current source in parallel with the
//! device it belongs to. The circuit is linearised at the operating point into
//! the same complex MNA matrix as the AC analysis, and for each source the
//! engine solves once with a unit current excitation to obtain that source's
//! complex transfer impedance `Z_i(f)` from the source terminals to the
//! output node. Because the sources are independent, their output-referred
//! power densities add:
//!
//! `S_out(f) = sum_i |Z_i(f)|^2 S_i(f)`  (V^2/Hz)
//!
//! # Noise sources
//!
//! Only resistors, MOSFETs, and Shockley diodes contribute in this
//! reference implementation; ideal sources, capacitors, inductors, and
//! Verilog-A instances are noiseless.
//!
//! - **Resistor thermal noise** (Nyquist): a current source across the
//!   resistor with `S = 4 k T / R` (A^2/Hz).
//! - **MOSFET drain thermal noise**: a current source from drain to source
//!   with `S = 4 k T gamma gm` (A^2/Hz). `gamma` is the long-channel
//!   white-noise coefficient, [`DEFAULT_GAMMA`] = 2/3.
//! - **MOSFET flicker (1/f) noise**: `S = KF |Id|^AF / (f Cox L^2)`
//!   (A^2/Hz), where `Id` is the drain current at the operating point, `Cox`
//!   the oxide capacitance per area, and `L` the gate length. `KF` and `AF`
//!   are public model parameters of [`NoiseParameters`]; the defaults are
//!   [`DEFAULT_FLICKER_KF`] and [`DEFAULT_FLICKER_AF`]. For a Level-1 device
//!   `Cox` is [`NoiseParameters::oxide_capacitance`] (the Level-1 card has no
//!   oxide thickness), while a [`crate::Element::Bsim4Mosfet`] uses its own
//!   `TOXE` and `L`. A MOSFET card may override `KF`/`AF` per device
//!   (`flicker_kf`/`flicker_af`): each `Some` field replaces the global
//!   value independently, `None` falls back to the global, and
//!   `Some(0.0)` disables that device's flicker (see
//!   [`effective_noise_parameters`]); gamma and Level-1 `Cox` stay global.
//! - **Diode shot and thermal noise**: a current source from anode to
//!   cathode with the white density
//!   `S = 2 q |Id| + 4 k T gd` (A^2/Hz; `q` is [`ELECTRON_CHARGE`]),
//!   where `Id` and `gd` are the diode current and conductance at the
//!   operating point from the at-temperature evaluator (see
//!   `diode_noise_psd` for the derivation and the conductance-source
//!   decision). There is no diode flicker term: diode 1/f noise is not
//!   modeled anywhere in this engine, so the flicker density is zero.
//!
//! The absolute drain current is used, so the equations apply to both
//! polarities. The absolute diode current is used for the same reason.
//!
//! # Temperature
//!
//! The Level-1 OP-noise evaluation (the `gm` and `Id` behind both the
//! thermal and flicker terms) now runs at the noise-effective device
//! temperature: the circuit temperature when one is set
//! ([`Circuit::set_temperature_k`]), otherwise
//! [`NoiseParameters::temperature_k`]. That is the same resolution
//! the diode prefactor below uses, and on the [`Circuit::noise`]
//! default path -- which sets the parameter temperature from the
//! circuit temperature -- it coincides with the circuit-effective
//! temperature the OP/AC stamps evaluate at, so the noise `gm` is the
//! stamped `gm` at the corner. (Previously the Level-1 arm called
//! the nominal-temperature evaluator while the stamps and the `4 k T`
//! prefactors followed the effective temperature, so a `kt1`/`ute`
//! card's noise `gm`/`Id` ignored the corner entirely.) The BSIM4
//! arm already evaluated through its temperature-adjusted card
//! (circuit temperature when set, otherwise the card's own
//! `temperature_k`, exactly as the stamps do) and is unchanged. A
//! Level-1 card with `kt1 = ute = 0` evaluates bit-identically at
//! every temperature (both temperature factors are exactly neutral),
//! so zero-coefficient cards -- and every pre-existing noise golden
//! on such cards -- are unchanged.
//!
//! # Input-referred noise
//!
//! `S_in(f) = S_out(f) / |A(f)|^2`, where `A` is the gain from the named
//! independent source (driven with unit amplitude, volts for a voltage source
//! and amperes for a current source) to the output node.
//!
//! # Integration
//!
//! Band powers are integrated with the trapezoidal rule in log frequency:
//! `integral S df = integral S f d(ln f)`, so a `1/f` spectrum integrates
//! exactly and a flat spectrum converges as the log-spaced points are refined.
//! A single frequency point has zero bandwidth and integrates to zero.
//!
//! # Parameter bounds (flicker)
//!
//! `AF < 0` with `KF > 0` is refused by name at OP-noise entry
//! ([`Circuit::noise_with_parameters`], which [`Circuit::noise`]
//! delegates to with the defaults): the flicker numerator
//! `KF |Id|^AF / (Cox L^2)` is multiplied by `1/f`, and with
//! `AF < 0`, `|Id|^AF` is singular at `Id = 0` (`0` to a negative
//! power is infinite), giving an infinite density at every sweep
//! frequency `f > 0` for an off device and a finite but unbounded,
//! `Id`-inverted numerator as `Id -> 0` for a conducting one. The
//! sweep itself never includes `f = 0` (`ac_frequencies` requires
//! `0 < start`), so `f = 0` is not the mechanism. `AF = 0` with
//! `KF > 0` stays admitted (the numerator is `KF / (Cox L^2)`
//! regardless of `Id`, still shaped by `1/f`). `KF == 0` with any
//! finite `AF` stays admitted and unchanged: [`flicker_density`]
//! returns exactly `0.0` before any `powf`, the exact legacy
//! flicker-off behaviour. The periodic-noise path applies the
//! mirror rejection in [`crate::PnoiseOptions::validate`].
//!
//! With per-device card overrides the bound is on each device's
//! *effective* pair: a card-carrying device with effective
//! `KF > 0` and `AF < 0` is refused by name (device and effective
//! values) at OP-noise entry and at periodic-noise trajectory
//! entry; a `None`-card device (and a circuit with no card
//! overrides at all) keeps the legacy global refusal above
//! byte-identically (see `validate_op_flicker_for_circuit`). A
//! device whose effective `KF` is `0` (for example card
//! `KF = Some(0.0)`) is admitted with any finite effective `AF`.

use crate::{
    Circuit, Complex, Element, SimError, ac_frequencies, bsim4_operating_point,
    diode_current_at_temperature, invalid, linalg::solve_complex,
    mosfet_operating_point_at_temperature, validate_diode_card,
};
use icstudio_models::{
    BOLTZMANN_CONSTANT, ELECTRON_CHARGE, NOMINAL_TEMPERATURE_K, OXIDE_RELATIVE_PERMITTIVITY,
    VACUUM_PERMITTIVITY,
};

/// Default long-channel white-noise coefficient `gamma` (dimensionless).
pub const DEFAULT_GAMMA: f64 = 2.0 / 3.0;
/// Default flicker-noise coefficient `KF` in `A^(2-AF) F`.
///
/// A representative reference value, not process data: with `AF = 1` and the
/// default 2 nm oxide it puts the 1/f corner of a typical reference MOSFET in
/// the low-kilohertz range.
pub const DEFAULT_FLICKER_KF: f64 = 1.0e-25;
/// Default flicker-noise current exponent `AF` (dimensionless).
pub const DEFAULT_FLICKER_AF: f64 = 1.0;
/// Default oxide thickness behind [`NoiseParameters::oxide_capacitance`] (m).
pub const DEFAULT_OXIDE_THICKNESS: f64 = 2.0e-9;

/// Parameters of the noise-source models.
///
/// The defaults describe the reference engine at [`NOMINAL_TEMPERATURE_K`];
/// they are public reference numbers, not foundry data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseParameters {
    /// Device temperature in K.
    pub temperature_k: f64,
    /// MOSFET white-noise coefficient `gamma` (see [`DEFAULT_GAMMA`]).
    pub gamma: f64,
    /// Flicker-noise coefficient `KF` (see [`DEFAULT_FLICKER_KF`]).
    pub flicker_kf: f64,
    /// Flicker-noise current exponent `AF` (see [`DEFAULT_FLICKER_AF`]).
    pub flicker_af: f64,
    /// Oxide capacitance per area (F/m^2) used for Level-1 flicker noise.
    pub oxide_capacitance: f64,
}

impl Default for NoiseParameters {
    fn default() -> Self {
        NoiseParameters {
            temperature_k: NOMINAL_TEMPERATURE_K,
            gamma: DEFAULT_GAMMA,
            flicker_kf: DEFAULT_FLICKER_KF,
            flicker_af: DEFAULT_FLICKER_AF,
            oxide_capacitance: OXIDE_RELATIVE_PERMITTIVITY * VACUUM_PERMITTIVITY
                / DEFAULT_OXIDE_THICKNESS,
        }
    }
}

impl NoiseParameters {
    /// Checks that every parameter is finite and physical: positive
    /// temperature and oxide capacitance, non-negative `gamma` and `KF`.
    ///
    /// This shared validator deliberately admits any finite `AF`:
    /// the `AF < 0` with `KF > 0` combination is refused per
    /// analysis -- at OP-noise entry in [`Circuit::noise_with_parameters`]
    /// and in periodic noise by [`crate::PnoiseOptions::validate`] --
    /// so each analysis names its own convention in its refusal
    /// (module docs, "Parameter bounds").
    pub fn validate(&self) -> Result<(), SimError> {
        if !self.temperature_k.is_finite() || self.temperature_k <= 0.0 {
            return Err(invalid("noise temperature must be finite and positive"));
        }
        if !self.gamma.is_finite() || self.gamma < 0.0 {
            return Err(invalid("noise gamma must be finite and non-negative"));
        }
        if !self.flicker_kf.is_finite() || self.flicker_kf < 0.0 {
            return Err(invalid("noise KF must be finite and non-negative"));
        }
        if !self.flicker_af.is_finite() {
            return Err(invalid("noise AF must be finite"));
        }
        if !self.oxide_capacitance.is_finite() || self.oxide_capacitance <= 0.0 {
            return Err(invalid(
                "noise oxide capacitance must be finite and positive",
            ));
        }
        Ok(())
    }
}

/// OP-noise flicker bound (module docs, "Parameter bounds").
///
/// With `KF > 0` and `AF < 0` the flicker numerator
/// `KF |Id|^AF / (Cox L^2)` is singular at `Id = 0`: `0` to a
/// negative power is infinite, so an off device stamps an infinite
/// flicker density at every `f > 0`, and a conducting device gets a
/// finite numerator that grows without bound (and inverts in `Id`)
/// as `Id -> 0`. Refused here, once, at OP-noise entry -- the
/// mirror of the periodic-noise guard in
/// [`crate::PnoiseOptions::validate`], placed after the shared
/// [`NoiseParameters::validate`] so each analysis names its own
/// convention. `KF == 0` keeps any finite `AF` admitted (the exact
/// legacy flicker-off behaviour: [`flicker_density`] returns `0.0`
/// before any `powf`), and `AF = 0` with `KF > 0` is admitted.
fn validate_op_flicker(parameters: &NoiseParameters) -> Result<(), SimError> {
    if parameters.flicker_kf > 0.0 && parameters.flicker_af < 0.0 {
        return Err(invalid(format!(
            "OP noise flicker AF is negative ({}) with KF > 0 ({}): the flicker \
             numerator KF*|Id|^AF is singular at Id = 0 at the operating \
             point; refusing AF < 0 with KF > 0 in OP noise (set KF = 0 for \
             the flicker-off legacy behaviour, or use AF >= 0)",
            parameters.flicker_af, parameters.flicker_kf
        )));
    }
    Ok(())
}

/// Per-device effective noise parameters: a copy of the global
/// `parameters` with the card's flicker fields substituted wherever
/// they are `Some` (each field independently; `None` keeps the
/// global value, and every other field -- gamma, temperature,
/// oxide capacitance -- stays global). When both card fields are
/// `None` the result is a value-identical copy of the globals, so
/// the no-card path through [`flicker_density`] performs the exact
/// same operations on the exact same values (bit-identical legacy
/// densities). This is the single substitution funnel for both the
/// OP-noise arms below and the periodic-noise intensity seam in
/// `hb.rs`.
pub(crate) fn effective_noise_parameters(
    parameters: &NoiseParameters,
    flicker_kf: Option<f64>,
    flicker_af: Option<f64>,
) -> NoiseParameters {
    let mut effective = *parameters;
    if let Some(kf) = flicker_kf {
        effective.flicker_kf = kf;
    }
    if let Some(af) = flicker_af {
        effective.flicker_af = af;
    }
    effective
}

/// The per-device flicker card of a MOSFET element: instance name
/// plus the card's `(flicker_kf, flicker_af)` overrides, for both
/// Level-1 and BSIM4-subset devices. `None` for every non-MOSFET
/// element (resistor/diode flicker stays zero, stipulated).
pub(crate) fn element_flicker_card(element: &Element) -> Option<(&str, Option<f64>, Option<f64>)> {
    match element {
        Element::Mosfet { name, model, .. } => {
            Some((name.as_str(), model.flicker_kf, model.flicker_af))
        }
        Element::Bsim4Mosfet { name, card, .. } => {
            Some((name.as_str(), card.flicker_kf, card.flicker_af))
        }
        _ => None,
    }
}

/// Whether any MOSFET in `circuit` has an effective flicker
/// coefficient above zero under `parameters` (card `Some` fields
/// substituted via [`effective_noise_parameters`]). PNoise class
/// metadata keys off this circuit scan rather than the global
/// coefficient alone, so a card `KF > 0` re-enables that circuit's
/// flicker class metadata even under a global `KF = 0`.
pub(crate) fn any_effective_flicker(circuit: &Circuit, parameters: &NoiseParameters) -> bool {
    circuit.elements().iter().any(|element| {
        element_flicker_card(element).is_some_and(|(_, kf, af)| {
            effective_noise_parameters(parameters, kf, af).flicker_kf > 0.0
        })
    })
}

/// OP-noise flicker bound over a circuit (module docs, "Parameter
/// bounds"): each MOSFET's effective pair is checked. A
/// card-carrying device with effective `KF > 0` and `AF < 0` is
/// refused by name with the device and its effective values; a
/// `None`-card device falls through to the legacy global guard
/// [`validate_op_flicker`] unchanged (byte-identical wording), as
/// does a circuit with no card overrides anywhere (including a
/// resistor-only circuit, which keeps the pre-existing entry
/// refusal). A circuit whose card-carrying devices are all
/// effective-safe is admitted even when the global pair alone
/// would be refused, because every device stamps through its
/// effective pair only.
fn validate_op_flicker_for_circuit(
    circuit: &Circuit,
    parameters: &NoiseParameters,
) -> Result<(), SimError> {
    let mut has_card_override = false;
    for element in circuit.elements() {
        let Some((name, kf, af)) = element_flicker_card(element) else {
            continue;
        };
        if kf.is_some() || af.is_some() {
            has_card_override = true;
        }
        let effective = effective_noise_parameters(parameters, kf, af);
        if effective.flicker_kf > 0.0 && effective.flicker_af < 0.0 {
            if kf.is_none() && af.is_none() {
                return validate_op_flicker(parameters);
            }
            return Err(invalid(format!(
                "OP noise flicker AF is negative ({}) for device '{name}' with \
                 effective KF > 0 ({}): the flicker numerator KF*|Id|^AF is \
                 singular at Id = 0 at the operating point; refusing AF < 0 \
                 with effective KF > 0 in OP noise for device '{name}' (set \
                 the device flicker KF to 0, or use an effective AF >= 0)",
                effective.flicker_af, effective.flicker_kf
            )));
        }
    }
    if !has_card_override {
        return validate_op_flicker(parameters);
    }
    Ok(())
}

/// Output-referred and input-referred noise over a frequency sweep.
///
/// Densities are one-sided power spectral densities; `output_density` is in
/// V^2/Hz at the output node and `input_referred` is the same noise referred
/// to the named input source (V^2/Hz for a voltage source, A^2/Hz for a
/// current source). The integrated fields are the band powers (V^2 or the
/// input quantity squared).
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseResult {
    /// Sweep frequencies in Hz, log-spaced with both endpoints exact.
    pub frequencies: Vec<f64>,
    /// Output noise density in V^2/Hz at each frequency.
    pub output_density: Vec<f64>,
    /// Input-referred noise density at each frequency.
    pub input_referred: Vec<f64>,
    /// Integral of `output_density` over the sweep band (V^2).
    pub integrated_output_variance: f64,
    /// Integral of `input_referred` over the sweep band.
    pub integrated_input_variance: f64,
}

/// One independent noise current source between two nodes.
///
/// Its power density is `white + flicker / f` in A^2/Hz. Resistors and
/// diodes are pure white; MOSFETs carry both terms.
struct NoiseSource {
    from: usize,
    to: usize,
    white: f64,
    flicker: f64,
}

impl NoiseSource {
    fn density(&self, frequency: f64) -> f64 {
        self.white + self.flicker / frequency
    }

    /// Unit current from `from` to `to` on the MNA right-hand side.
    fn stamp(&self, rhs: &mut [Complex]) {
        let one = Complex::real(1.0);
        if self.from > 0 && self.from < rhs.len() + 1 {
            rhs[self.from - 1] = rhs[self.from - 1] + one;
        }
        if self.to > 0 && self.to < rhs.len() + 1 {
            rhs[self.to - 1] = rhs[self.to - 1] - one;
        }
    }
}

impl Circuit {
    /// Noise analysis from `start_frequency` to `stop_frequency` (Hz),
    /// referred to `input_source`, with the default [`NoiseParameters`].
    ///
    /// The output is the small-signal voltage at `output_node`; `points`
    /// frequencies are spaced logarithmically (SPICE `dec` semantics), as in
    /// [`Circuit::ac_results`]. The default parameters take their
    /// temperature from the circuit temperature when one is set
    /// ([`Circuit::set_temperature_k`]), so the `4 k T` thermal terms follow
    /// the same corner as the operating point; with no circuit temperature
    /// they use the nominal 300.15 K, as before.
    pub fn noise(
        &self,
        output_node: &str,
        input_source: &str,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
    ) -> Result<NoiseResult, SimError> {
        let parameters = NoiseParameters {
            temperature_k: self.effective_temperature_k(),
            ..NoiseParameters::default()
        };
        self.noise_with_parameters(
            output_node,
            input_source,
            start_frequency,
            stop_frequency,
            points,
            &parameters,
        )
    }

    /// Noise analysis with explicit noise-model parameters.
    ///
    /// Validates `parameters` (shared [`NoiseParameters::validate`],
    /// then the OP flicker bound over each device's effective pair:
    /// `AF < 0` with effective `KF > 0` is refused by name -- the
    /// legacy global wording for `None`-card circuits, a
    /// device-named refusal for card-carrying devices) before any
    /// sweep or operating-point work.
    pub fn noise_with_parameters(
        &self,
        output_node: &str,
        input_source: &str,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
        parameters: &NoiseParameters,
    ) -> Result<NoiseResult, SimError> {
        parameters.validate()?;
        validate_op_flicker_for_circuit(self, parameters)?;
        let frequencies = ac_frequencies(start_frequency, stop_frequency, points)?;
        let output = self
            .node_names()
            .iter()
            .position(|name| name == output_node)
            .ok_or_else(|| invalid(format!("unknown node '{output_node}'")))?;
        let operating_point = self.operating_point()?;
        let sources = self.noise_sources(&operating_point, parameters)?;
        // The input is driven at unit amplitude; its stored AC phasor is not
        // used, so a source left at zero still defines the transfer function.
        let gain_rhs = self.driven_rhs(input_source, Complex::real(1.0))?;
        let size = self.unknowns();

        let mut output_density = Vec::with_capacity(frequencies.len());
        let mut input_referred = Vec::with_capacity(frequencies.len());
        for &frequency in &frequencies {
            let matrix = self.complex_matrix(frequency, &operating_point)?;
            let gain = node_value(&solve_complex(&matrix, &gain_rhs)?, output);
            let gain_squared = gain.abs_squared();
            if gain_squared <= 0.0 || !gain_squared.is_finite() {
                return Err(invalid(format!(
                    "input source '{input_source}' has zero gain to output node '{output_node}'"
                )));
            }
            let mut density = 0.0;
            for source in &sources {
                let mut rhs = vec![Complex::ZERO; size];
                source.stamp(&mut rhs);
                let solution = solve_complex(&matrix, &rhs)?;
                let transfer = node_value(&solution, output);
                density += transfer.abs_squared() * source.density(frequency);
            }
            output_density.push(density);
            input_referred.push(density / gain_squared);
        }
        Ok(NoiseResult {
            integrated_output_variance: integrate(&frequencies, &output_density),
            integrated_input_variance: integrate(&frequencies, &input_referred),
            frequencies,
            output_density,
            input_referred,
        })
    }

    /// Every noise current source of the circuit at the operating point.
    ///
    /// Refuses an invalid diode card by name from the diode arm
    /// (before its evaluator call), mirroring the operating-point/AC
    /// stamp guard in `lib.rs`.
    fn noise_sources(
        &self,
        point: &crate::Solution,
        parameters: &NoiseParameters,
    ) -> Result<Vec<NoiseSource>, SimError> {
        let four_kt = 4.0 * BOLTZMANN_CONSTANT * parameters.temperature_k;
        // Noise-effective device temperature for the device
        // evaluations below: the circuit temperature when one is set
        // (the corner the OP/AC stamps use), otherwise the explicit
        // noise temperature. Via `Circuit::noise` the parameter
        // temperature is already the circuit-effective temperature,
        // so the two resolutions coincide on the default path. The
        // `4 k T` prefactor above still follows
        // `parameters.temperature_k`, like every arm's prefactor.
        let noise_temperature_k = self.temperature_k().unwrap_or(parameters.temperature_k);
        let mut sources = Vec::new();
        for element in self.elements() {
            match element {
                Element::Resistor {
                    a, b, resistance, ..
                } => sources.push(NoiseSource {
                    from: *a,
                    to: *b,
                    white: four_kt / resistance,
                    flicker: 0.0,
                }),
                Element::Mosfet {
                    drain,
                    gate,
                    source,
                    bulk,
                    width,
                    length,
                    model,
                    ..
                } => {
                    // At the noise-effective temperature (module
                    // docs, "Temperature"), not the nominal form:
                    // the `kt1` threshold shift and `ute` mobility
                    // factor then move `gm`/`Id` with the corner,
                    // exactly as the OP/AC stamps evaluate them.
                    let device = mosfet_operating_point_at_temperature(
                        point.voltage_at(*drain),
                        point.voltage_at(*gate),
                        point.voltage_at(*source),
                        point.voltage_at(*bulk),
                        *width,
                        *length,
                        model,
                        noise_temperature_k,
                    );
                    let effective =
                        effective_noise_parameters(parameters, model.flicker_kf, model.flicker_af);
                    sources.push(NoiseSource {
                        from: *drain,
                        to: *source,
                        white: four_kt * parameters.gamma * device.gm,
                        flicker: flicker_density(
                            &effective,
                            device.current,
                            effective.oxide_capacitance,
                            *length,
                        ),
                    });
                }
                Element::Bsim4Mosfet {
                    drain,
                    gate,
                    source,
                    bulk,
                    card,
                    ..
                } => {
                    let card = self.bsim4_card_at_temperature(card);
                    let device = bsim4_operating_point(
                        point.voltage_at(*drain),
                        point.voltage_at(*gate),
                        point.voltage_at(*source),
                        point.voltage_at(*bulk),
                        &card,
                    );
                    let effective =
                        effective_noise_parameters(parameters, card.flicker_kf, card.flicker_af);
                    sources.push(NoiseSource {
                        from: *drain,
                        to: *source,
                        white: four_kt * parameters.gamma * device.gm,
                        flicker: flicker_density(
                            &effective,
                            device.current,
                            card.oxide_capacitance(),
                            card.length,
                        ),
                    });
                }
                Element::Diode {
                    name,
                    anode,
                    cathode,
                    model,
                } => {
                    // Solve-entry card guard, before the evaluator:
                    // an unchecked hand-built card must never reach
                    // `diode_current_at_temperature` through this arm
                    // (its exponential clamp panics on the NaN
                    // critical voltage from a non-positive
                    // emission/saturation current), independently of
                    // the guarded operating-point solve that precedes
                    // this arm. Mirrors the stamp guard in `lib.rs`.
                    validate_diode_card(name, model)?;
                    let vd = point.voltage_at(*anode) - point.voltage_at(*cathode);
                    // At-temperature evaluator at the circuit-effective
                    // temperature: the same temperature (and the same
                    // returned conductance) the AC stamp uses, exactly
                    // as the BSIM4 arm above uses its temperature-
                    // adjusted card. The `4 k T` prefactor inside
                    // `diode_noise_psd` now follows the same
                    // noise-effective temperature as the Level-1 arm
                    // (`noise_temperature_k`: circuit temperature when
                    // set, otherwise `parameters.temperature_k`), so
                    // evaluator and prefactor coincide whenever a
                    // circuit temperature is set and on the default
                    // `noise()` path (which sets the parameter
                    // temperature from the circuit temperature). With
                    // no circuit temperature and an explicit parameter
                    // temperature the evaluator stays at the stamp
                    // (nominal) temperature while the prefactor follows
                    // the parameter temperature, like the `4 k T`
                    // prefactors of every other arm.
                    let (current, conductance) =
                        diode_current_at_temperature(vd, model, self.effective_temperature_k());
                    sources.push(NoiseSource {
                        from: *anode,
                        to: *cathode,
                        white: diode_noise_psd(current, conductance, noise_temperature_k),
                        flicker: 0.0,
                    });
                }
                _ => {}
            }
        }
        Ok(sources)
    }
}

/// One-sided white-noise current PSD (A^2/Hz) of a Shockley diode at
/// bias current `current_a` (A, anode-to-cathode sign) and conductance
/// `conductance_s` (S):
///
/// `S = 2 q |Id| + 4 k T gd`
///
/// Derivation (textbook diode noise, clean-room public knowledge; this
/// is the single formula shared by the OP [`Circuit::noise`] diode arm
/// and the periodic-noise intensity seam, so the two cannot drift):
///
/// - **Shot term `2 q |Id|`**: charge crossing the junction is
///   discrete; full shot noise (Fano factor 1, no suppression or
///   excess generation-recombination model -- the card carries no such
///   parameters) has the one-sided PSD `2 q |I|` for a Poisson carrier
///   stream of mean current `|Id|`. The absolute value covers reverse
///   bias, where `|Id|` saturates near the (temperature-scaled)
///   saturation current and this term is the reverse-bias noise floor.
/// - **Thermal term `4 k T gd`**: Johnson-Nyquist noise of the diode's
///   incremental conductance `gd` (a resistance `1/gd`). At equilibrium
///   (`Id = 0`) the shot term vanishes and `S = 4 k T g0` with
///   `g0 = Is / (N Vt)` from the evaluator derivative at zero bias --
///   exactly the fluctuation-dissipation requirement for a conductance
///   `g0` at temperature `T`, so there is no double counting at
///   equilibrium. The two contributions are modeled as uncorrelated
///   and their PSDs add.
/// - **No flicker term**: diode 1/f noise is excluded everywhere (the
///   callers stamp `flicker = 0` / no flicker field).
///
/// Conductance source (decision): `gd` is the conductance *returned by
/// the diode evaluator* ([`diode_current_at_temperature`]), the same
/// value the AC stamp linearises with. Below the evaluator's critical
/// voltage `vcrit` the returned conductance is the exact analytic
/// derivative `Is/vt * exp(v/vt)` of the returned current (measured
/// against central finite differences of the evaluator formula for
/// this change: agreement to finite-difference precision throughout
/// the uncapped region, e.g. rel. diff ~3e-10 at 0.3-0.7 V for the
/// default card), so there the choice is unambiguous. Above `vcrit` the
/// evaluator caps the exponential for Newton bounding: the capped
/// current's true derivative is zero, but the returned conductance
/// stays at the cap value `1/sqrt(2)` S and that returned value is
/// what the AC matrix stamps -- using the true derivative there would
/// pair a transfer computed with the stamped conductance against a
/// noise source claiming zero thermal conductance. (The HB Newton
/// Jacobian deliberately uses zero in the cap because a Jacobian must
/// be the derivative of the residual actually evaluated; that is a
/// solver quantity, not the small-signal stamp.) The cap region is a
/// model artifact beyond `vcrit`; the noise there follows the
/// stamp-conductance convention above and the analytic gates keep
/// `vd < vcrit`. `temperature_k` is the temperature of the `4 k T`
/// prefactor supplied by the caller (OP noise: the noise-effective
/// temperature, circuit temperature when set otherwise the
/// `NoiseParameters` temperature; periodic noise: the HB-context
/// temperature, which is also the evaluator temperature there).
/// `q` is [`ELECTRON_CHARGE`]
/// (1.602176634e-19 C, exact SI, from `icstudio-models`).
pub(crate) fn diode_noise_psd(current_a: f64, conductance_s: f64, temperature_k: f64) -> f64 {
    2.0 * ELECTRON_CHARGE * current_a.abs()
        + 4.0 * BOLTZMANN_CONSTANT * temperature_k * conductance_s
}

/// Flicker-noise current density numerator `KF |Id|^AF / (Cox L^2)` (A^2).
///
/// The returned value is multiplied by `1/f` at each frequency in the
/// OP model. The periodic-noise seam
/// ([`crate::hb::sample_noise_intensities`]) reuses this exact
/// numerator as the per-sample modulation intensity `s(t)` of the
/// POST flicker convention (the `a(t) = sqrt(s(t))` stream DFT'd in
/// [`crate::pnoise`]), so the OP and periodic-noise flicker numerators
/// cannot drift. Returns exactly `0.0` when `KF == 0` (including at
/// `Id == 0`, where a negative `AF` would otherwise be singular).
/// The effective `KF > 0` with `AF < 0` combination never reaches
/// here from either analysis: OP noise refuses it in
/// [`validate_op_flicker_for_circuit`] (legacy global wording for
/// `None`-card devices, device-named for card-carrying ones) and
/// periodic noise via [`crate::PnoiseOptions::validate`] plus its
/// per-device trajectory-entry scan. Callers pass the per-device
/// effective parameters from [`effective_noise_parameters`].
pub(crate) fn flicker_density(
    parameters: &NoiseParameters,
    drain_current: f64,
    oxide_capacitance: f64,
    length: f64,
) -> f64 {
    if parameters.flicker_kf == 0.0 {
        return 0.0;
    }
    parameters.flicker_kf * drain_current.abs().powf(parameters.flicker_af)
        / (oxide_capacitance * length * length)
}

fn node_value(solution: &[Complex], node: usize) -> Complex {
    if node == 0 {
        Complex::ZERO
    } else {
        solution.get(node - 1).copied().unwrap_or(Complex::ZERO)
    }
}

/// Trapezoidal integration of a density over log-spaced frequencies:
/// `integral S df = integral S f d(ln f)`.
fn integrate(frequencies: &[f64], density: &[f64]) -> f64 {
    let mut total = 0.0;
    for index in 1..frequencies.len().min(density.len()) {
        let (f0, f1) = (frequencies[index - 1], frequencies[index]);
        if f1 > f0 {
            total += 0.5 * (density[index - 1] * f0 + density[index] * f1) * (f1 / f0).ln();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_flicker_bound_rejects_negative_af_with_positive_kf_by_name() {
        let parameters = NoiseParameters {
            flicker_kf: 1.0e-25,
            flicker_af: -1.0,
            ..NoiseParameters::default()
        };
        // The shared validator admits any finite AF (per-analysis
        // guards name their own convention); the OP guard refuses.
        parameters
            .validate()
            .expect("shared validator admits finite AF");
        let error = validate_op_flicker(&parameters).expect_err("AF<0 with KF>0 refused");
        let message = error.to_string();
        assert!(
            message.contains("OP noise flicker AF is negative (-1)"),
            "{message}"
        );
        assert!(message.contains("KF*|Id|^AF"), "{message}");
        assert!(message.contains("Id = 0"), "{message}");
        assert!(message.contains("set KF = 0"), "{message}");
        assert!(message.contains("AF >= 0"), "{message}");
    }

    #[test]
    fn op_flicker_bound_admits_kf_zero_and_af_zero() {
        let off = NoiseParameters {
            flicker_kf: 0.0,
            flicker_af: -1.0,
            ..NoiseParameters::default()
        };
        validate_op_flicker(&off).expect("AF<0 with KF=0 admitted (legacy flicker-off)");
        let flat = NoiseParameters {
            flicker_kf: 1.0e-25,
            flicker_af: 0.0,
            ..NoiseParameters::default()
        };
        validate_op_flicker(&flat).expect("AF=0 with KF>0 admitted");
        validate_op_flicker(&NoiseParameters::default()).expect("defaults admitted");
    }
}
