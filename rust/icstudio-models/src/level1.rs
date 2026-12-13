//! Level-1 (Shichman-Hodges) MOSFET model card.
//!
//! The card is plain data: the native SPICE engine in `icstudio-spice`
//! evaluates it and re-exports these types from its crate root, so existing
//! `icstudio_spice::MosfetModel` paths keep working.
//!
//! # Capacitances: a charge-conservative formulation
//!
//! The card optionally carries gate and junction capacitances, expressed as
//! terminal *charges* (not Meyer capacitors): every terminal charge is a
//! single-valued function of the terminal voltages, so charge is conserved
//! exactly by construction and the Q-V relation is monotone in the gate
//! voltages. This is the charge-conservative alternative to the classic
//! Meyer capacitance model, whose piecewise capacitors are known to violate
//! charge conservation on a closed voltage cycle. The formulation here is
//! a documented simplification for the reference engine, not a foundry
//! model and not Meyer/BSIM charge partitioning in full:
//!
//! * **Intrinsic channel charge (gradual-channel integral).** With the
//!   threshold `Vth` from the same body-effect expression the Level-1
//!   current uses, the overdrive is `Vov = max(Vgs - Vth, 0)` and the
//!   channel pinches at `Vpinch = min(Vds, Vov)`. Integrating the inversion
//!   charge density `Cox (Vov - V(x))` along a channel whose potential
//!   rises linearly to the pinch point gives the total inversion charge
//!   magnitude `Qinv = Cox W L (Vov - Vpinch / 2)`: zero in cutoff,
//!   `CoxWL (Vov - Vds/2)` in the linear region and `CoxWL Vov/2` in
//!   saturation. Only strong-inversion charge is modelled; there is no
//!   separate bulk (depletion) charge term, so the gate charge is
//!   `Qg = +Qinv` and the channel charge `-Qinv` is split between the
//!   drain and source terminals.
//! * **Drain/source partition (Ward-Dutton endpoints).** The drain share is
//!   `fd = 0.5 - 0.1 (Vpinch / Vov)`: one half at `Vds = 0` (symmetric
//!   device) falling to the saturation Ward-Dutton share 0.4 at pinchoff,
//!   the source taking the remaining 0.6. Hence `Qd = -fd Qinv` and
//!   `Qs = -(1 - fd) Qinv` in the forward frame.
//! * **Gate overlaps.** `Qgs,ov = CGSO W Vgs` and `Qgd,ov = CGDO W Vgd`
//!   charge the gate plate positively and the source/drain plates
//!   negatively, in every region including cutoff.
//! * **Source/drain-bulk junctions.** Each junction is an abrupt
//!   (grading coefficient `mj = 0.5`, [`JUNCTION_GRADE_MJ`]) depletion
//!   capacitance `Cj(v) = CJ·Aj (1 - v/PB)^-1/2` at forward bias `v`,
//!   integrated to the charge `F(v) = 2 CJ Aj PB (1 - sqrt(1 - v/PB))`
//!   on the bulk plate (negatively on the junction terminal), where the
//!   junction area per terminal is `Aj = W · junction_length`. The
//!   depletion approximation is clamped at `1 - v/PB = 0.05`
//!   ([`JUNCTION_ARGUMENT_FLOOR`]): beyond that forward bias the charge
//!   continues linearly at the clamped capacitance instead of diverging
//!   at `v = PB`.
//!
//! Total charges are sums over the three mechanisms per terminal, so
//! `Qd + Qg + Qs + Qb = 0` identically, and every row/column of the
//! capacitance matrix `dQ/dV` sums to zero. The matrix is evaluated by the
//! same documented central finite differences as the BSIM4-subset
//! derivatives (`h(v) = 1e-6 * max(|v|, 0.1 V)`); the charges themselves
//! are the exact functions above. The engine stamps
//! `I_k = dQ_k/dt` by backward Euler in transient analysis and nothing in
//! operating-point/DC analysis (capacitors are open there, exactly like
//! a discrete capacitor element). AC analysis stays conductive-only for
//! these charges: in saturation `Qinv` is independent of `Vds` (Level-1
//! has no DIBL term in the charge), so `dQd/dVds ≈ 0` while the
//! Ward-Dutton partition gives `dQd/dVg = -0.2·CoxWL`, and a `jω·dQ/dV`
//! stamp would produce a nonphysical unbounded high-frequency gain
//! asymptote. That limitation is documented in the engine rather than
//! hidden; transient timing (the analyses issue #21 asks for) is
//! unaffected.
//!
//! Voltages are the **forward (n-channel) frame** `(Vgs, Vds, Vbs)`, as
//! with [`crate::Bsim4Subset`]: reverse mode (`Vds < 0`) swaps drain and
//! source inside the evaluation. A p-channel caller mirrors the bias
//! (`Vs - Vg`, `Vs - Vd`, `Vs - Vb`) and negates the charges; the SPICE
//! engine does this internally. Note the charge threshold uses the
//! forward-frame body effect `phi - Vbs`; for a p-channel card with
//! `gamma != 0` that is the mirror of the current primitive's body
//! term, so charge and conduction thresholds then differ slightly. The
//! demo cards have `gamma = 0` and are unaffected.
//!
//! # Defaults
//!
//! [`MosfetModel::nmos`] / [`MosfetModel::pmos`] are capacitance-free
//! (`cox = cgso = cgdo = cj = 0`), preserving the historical behaviour of
//! every existing circuit built from them. [`MosfetModel::with_demo_capacitances`]
//! applies the documented demo-process constants below, derived from a
//! 2 nm oxide (`Cox = eps_ox / TOX`), 0.2 fF/µm overlaps, a 1 fF/µm²
//! junction and a 1 µm junction length; the built-in
//! `open_demo_level1` package uses it. Instance charges then scale as
//! `Cox·W·L` (intrinsic), `CGSO·W`/`CGDO·W` (overlaps) and
//! `CJ·W·junction_length` (junctions) with the instance `W`/`L` in
//! metres, as bound from a netlist (`w=1u` ⇒ `1e-6`).
//!
//! # Optional temperature coefficients
//!
//! The card carries two subset temperature parameters mirroring the
//! BSIM4-subset `KT1`/`UTE` concepts in the crate root: `kt1` (V/K,
//! default 0) shifts the threshold magnitude linearly,
//! `Vth(T) = Vth(TNOM) + kt1 (T - TNOM)`, and `ute` (default 0) scales
//! the conduction `kp` by `(T / TNOM)^ute`. There is no card temperature
//! field, so `TNOM` is [`crate::NOMINAL_TEMPERATURE_K`] (300.15 K) and
//! the temperature is supplied by the evaluating engine. Both factors
//! are exactly neutral at `TNOM` or with a zero coefficient, so the
//! demo cards (explicit zeroes from the constructors) evaluate
//! bit-identically at any temperature.

use crate::{
    DERIVATIVE_RELATIVE_STEP, DERIVATIVE_STEP_FLOOR, NOMINAL_TEMPERATURE_K,
    OXIDE_RELATIVE_PERMITTIVITY, VACUUM_PERMITTIVITY,
};

/// Demo oxide thickness behind the default `Cox` (m).
pub const DEMO_OXIDE_THICKNESS: f64 = 2.0e-9;
/// Demo gate-source overlap capacitance per unit width (F/m), 0.2 fF/µm.
pub const DEMO_CGSO: f64 = 2.0e-10;
/// Demo gate-drain overlap capacitance per unit width (F/m), 0.2 fF/µm.
pub const DEMO_CGDO: f64 = 2.0e-10;
/// Demo zero-bias junction capacitance per unit area (F/m²), 1 fF/µm².
pub const DEMO_CJ: f64 = 1.0e-3;
/// Demo junction built-in potential (V).
pub const DEMO_PB: f64 = 0.8;
/// Demo junction length per terminal (m), so each junction area is
/// `W · DEMO_JUNCTION_LENGTH`.
pub const DEMO_JUNCTION_LENGTH: f64 = 1.0e-6;
/// Junction grading coefficient of the charge model (abrupt junction).
pub const JUNCTION_GRADE_MJ: f64 = 0.5;
/// Floor on `1 - v/PB` in the junction charge (dimensionless).
const JUNCTION_ARGUMENT_FLOOR: f64 = 0.05;
/// Ward-Dutton drain share at pinchoff/saturation (the rest goes to the
/// source); at `Vds = 0` the share is one half.
const DRAIN_FRACTION_PINCHED: f64 = 0.4;

/// Terminal charges (C) and the capacitance matrix `dQ_k/dV_l` (F) of a
/// MOSFET at one bias point, ordered `[drain, gate, source, bulk]` for
/// both rows (charge) and columns (voltage).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosfetCharges {
    /// Drain terminal charge (C).
    pub qd: f64,
    /// Gate terminal charge (C).
    pub qg: f64,
    /// Source terminal charge (C).
    pub qs: f64,
    /// Bulk terminal charge (C).
    pub qb: f64,
    /// Capacitance matrix `capacitance[k][l] = dQ_k/dV_l` in F, with
    /// terminal order `[drain, gate, source, bulk]`; every row and column
    /// sums to zero for a charge-conservative card.
    pub capacitance: [[f64; 4]; 4],
}

/// Capacitance parameters shared by the Level-1 card and the BSIM4 subset
/// charge evaluation. `cox` is the oxide capacitance per area (F/m²);
/// for the BSIM4 subset it is `eps_ox / TOXE` from the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChargeParameters {
    pub cox: f64,
    pub cgso: f64,
    pub cgdo: f64,
    pub cj: f64,
    pub pb: f64,
    pub junction_length: f64,
}

/// Terminal charges in the forward frame for `(Vgs, Vds, Vbs)`, width and
/// length in metres. `vth_of(vds, vbs)` supplies the threshold in the
/// (possibly drain/source-swapped) forward frame. The capacitance matrix
/// is the documented central finite difference of the charges.
pub(crate) fn terminal_charges_forward(
    vgs: f64,
    vds: f64,
    vbs: f64,
    width: f64,
    length: f64,
    parameters: &ChargeParameters,
    vth_of: &dyn Fn(f64, f64) -> f64,
) -> MosfetCharges {
    let charges = |vgs: f64, vds: f64, vbs: f64| {
        forward_charges(vgs, vds, vbs, width, length, parameters, vth_of)
    };
    let q = charges(vgs, vds, vbs);
    let biases = [vgs, vds, vbs];
    // dq[k][i] is dQ_k/d(bias_i) for bias order (Vgs, Vds, Vbs).
    let mut dq = [[0.0; 3]; 4];
    for (index, bias) in biases.iter().enumerate() {
        let step = DERIVATIVE_RELATIVE_STEP * bias.abs().max(DERIVATIVE_STEP_FLOOR);
        let mut raised = biases;
        raised[index] += step;
        let mut lowered = biases;
        lowered[index] -= step;
        let plus = charges(raised[0], raised[1], raised[2]);
        let minus = charges(lowered[0], lowered[1], lowered[2]);
        for terminal in 0..4 {
            dq[terminal][index] = (plus[terminal] - minus[terminal]) / (2.0 * step);
        }
    }
    // Convert derivatives w.r.t. (Vgs, Vds, Vbs) to derivatives w.r.t. the
    // absolute terminal voltages (Vd, Vg, Vs, Vb): d/dVg = d/dVgs,
    // d/dVd = d/dVds, d/dVb = d/dVbs, and d/dVs is minus their sum (a
    // common voltage shift leaves every difference unchanged).
    let mut capacitance = [[0.0; 4]; 4];
    for terminal in 0..4 {
        capacitance[terminal][0] = dq[terminal][1];
        capacitance[terminal][1] = dq[terminal][0];
        capacitance[terminal][2] = -(dq[terminal][0] + dq[terminal][1] + dq[terminal][2]);
        capacitance[terminal][3] = dq[terminal][2];
    }
    MosfetCharges {
        qd: q[0],
        qg: q[1],
        qs: q[2],
        qb: q[3],
        capacitance,
    }
}

/// The charge functions of the module documentation, in `[d, g, s, b]`
/// order for the terminals as given (drain/source swapped when `Vds < 0`).
fn forward_charges(
    vgs: f64,
    vds: f64,
    vbs: f64,
    width: f64,
    length: f64,
    parameters: &ChargeParameters,
    vth_of: &dyn Fn(f64, f64) -> f64,
) -> [f64; 4] {
    let swapped = vds < 0.0;
    let (vgs, vds, vbs) = if swapped {
        (vgs - vds, -vds, vbs - vds)
    } else {
        (vgs, vds, vbs)
    };
    let overdrive = (vgs - vth_of(vds, vbs)).max(0.0);
    let pinch = vds.min(overdrive);
    let qinv = parameters.cox * width * length * (overdrive - 0.5 * pinch);
    let drain_fraction = if overdrive > 0.0 {
        0.5 - (0.5 - DRAIN_FRACTION_PINCHED) * (pinch / overdrive)
    } else {
        0.5
    };
    let gate_source_overlap = parameters.cgso * width * vgs;
    let gate_drain_overlap = parameters.cgdo * width * (vgs - vds);
    let junction = parameters.cj * width * parameters.junction_length;
    let source_junction = junction_charge(vbs, junction, parameters.pb);
    let drain_junction = junction_charge(vbs - vds, junction, parameters.pb);
    let charges = [
        -drain_fraction * qinv - gate_drain_overlap - drain_junction,
        qinv + gate_source_overlap + gate_drain_overlap,
        -(1.0 - drain_fraction) * qinv - gate_source_overlap - source_junction,
        source_junction + drain_junction,
    ];
    if swapped {
        [charges[2], charges[1], charges[0], charges[3]]
    } else {
        charges
    }
}

/// Junction charge on the bulk plate `F(v)` at forward bias `v` (the
/// integral of the abrupt-junction capacitance documented above), in C.
/// `cj_area` is `CJ` times the junction area (F at zero bias) and `pb`
/// the built-in potential (V).
fn junction_charge(v: f64, cj_area: f64, pb: f64) -> f64 {
    if cj_area == 0.0 || pb <= 0.0 {
        return 0.0;
    }
    // Grading coefficient is the documented constant 0.5, so the integral
    // is 2·CJ·PB·(1 - sqrt(1 - v/PB)); written via the constant so the
    // exponent 1 - mj stays visible in one place.
    let exponent = 1.0 - JUNCTION_GRADE_MJ;
    let scale = cj_area * pb / exponent;
    let clamp_voltage = pb * (1.0 - JUNCTION_ARGUMENT_FLOOR);
    if v <= clamp_voltage {
        scale * (1.0 - (1.0 - v / pb).powf(exponent))
    } else {
        let clamped = scale * (1.0 - JUNCTION_ARGUMENT_FLOOR.powf(exponent));
        let capacitance = cj_area * JUNCTION_ARGUMENT_FLOOR.powf(-JUNCTION_GRADE_MJ);
        clamped + capacitance * (v - clamp_voltage)
    }
}

/// MOSFET polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosfetKind {
    Nmos,
    Pmos,
}

/// Level-1 (Shichman-Hodges) MOSFET model card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosfetModel {
    pub kind: MosfetKind,
    /// Zero-bias threshold magnitude (positive for both polarities).
    pub vto: f64,
    /// Transconductance parameter `KP` in A/V^2.
    pub kp: f64,
    /// Channel-length modulation.
    pub lambda: f64,
    /// Body-effect coefficient.
    pub gamma: f64,
    /// Surface potential.
    pub phi: f64,
    /// Oxide capacitance per unit area `Cox` in F/m² for the intrinsic
    /// gate charge (`Cox·W·L` per instance). Zero disables that charge.
    pub cox: f64,
    /// Gate-source overlap capacitance per unit width `CGSO` in F/m
    /// (instance value `CGSO·W`).
    pub cgso: f64,
    /// Gate-drain overlap capacitance per unit width `CGDO` in F/m
    /// (instance value `CGDO·W`).
    pub cgdo: f64,
    /// Zero-bias source/drain-bulk junction capacitance per unit junction
    /// area `CJ` in F/m²; each junction area is `W · junction_length`.
    pub cj: f64,
    /// Junction built-in potential `PB` in V (grading coefficient 0.5).
    pub pb: f64,
    /// Junction length per terminal in m, defining the junction area
    /// `W · junction_length` used with `cj`.
    pub junction_length: f64,
    /// Linear threshold-temperature coefficient in V/K (the BSIM-subset
    /// `KT1` concept documented on [`crate::Bsim4Subset`]):
    /// `Vth(T) = Vth(TNOM) + kt1 (T - TNOM)`, applied to the threshold
    /// *magnitude* `vto` (positive for both polarities, so a p-channel
    /// card's user sets the sign on the magnitude). The level-1 card has
    /// no temperature field of its own, so `TNOM` here is
    /// [`NOMINAL_TEMPERATURE_K`] (300.15 K); the shipped demo cards carry
    /// `kt1 = 0.0`, which disables the shift entirely.
    pub kt1: f64,
    /// Mobility temperature exponent (the BSIM-subset `UTE` concept):
    /// the conduction `kp` scales as `kp (T / TNOM)^ute` with
    /// [`NOMINAL_TEMPERATURE_K`] as `TNOM`. `ute = 0.0` (the demo
    /// default) disables it. It does not scale the charge parameters
    /// (`cox`/overlaps/junctions), which are temperature-independent.
    pub ute: f64,
    /// Per-device flicker coefficient override (`KF`): `None` falls
    /// back to the analysis-global KF independently of `flicker_af`;
    /// `Some(0.0)` disables this device's flicker. Level-1 flicker
    /// `Cox` stays global (see `icstudio-spice` noise documentation).
    pub flicker_kf: Option<f64>,
    /// Per-device flicker exponent override (`AF`): `None` falls back
    /// to the analysis-global AF independently of `flicker_kf`.
    pub flicker_af: Option<f64>,
}

impl MosfetModel {
    /// A capacitance-free card: all charge parameters are zero except
    /// `pb`/`junction_length`, which carry the demo defaults so that
    /// setting `cj` alone is enough to enable well-formed junctions.
    pub fn nmos(vto: f64, kp: f64) -> Self {
        MosfetModel {
            kind: MosfetKind::Nmos,
            vto,
            kp,
            lambda: 0.0,
            gamma: 0.0,
            phi: 0.6,
            cox: 0.0,
            cgso: 0.0,
            cgdo: 0.0,
            cj: 0.0,
            pb: DEMO_PB,
            junction_length: DEMO_JUNCTION_LENGTH,
            kt1: 0.0,
            ute: 0.0,
            flicker_kf: None,
            flicker_af: None,
        }
    }

    /// See [`MosfetModel::nmos`].
    pub fn pmos(vto: f64, kp: f64) -> Self {
        MosfetModel {
            kind: MosfetKind::Pmos,
            vto,
            kp,
            lambda: 0.0,
            gamma: 0.0,
            phi: 0.6,
            cox: 0.0,
            cgso: 0.0,
            cgdo: 0.0,
            cj: 0.0,
            pb: DEMO_PB,
            junction_length: DEMO_JUNCTION_LENGTH,
            kt1: 0.0,
            ute: 0.0,
            flicker_kf: None,
            flicker_af: None,
        }
    }

    /// Applies the documented demo-process capacitance constants (see the
    /// module documentation): a 2 nm oxide, 0.2 fF/µm overlaps, a
    /// 1 fF/µm² junction, `PB = 0.8 V` and a 1 µm junction length. The
    /// `open_demo_level1` package is built with this helper.
    pub fn with_demo_capacitances(mut self) -> Self {
        self.cox = OXIDE_RELATIVE_PERMITTIVITY * VACUUM_PERMITTIVITY / DEMO_OXIDE_THICKNESS;
        self.cgso = DEMO_CGSO;
        self.cgdo = DEMO_CGDO;
        self.cj = DEMO_CJ;
        self.pb = DEMO_PB;
        self.junction_length = DEMO_JUNCTION_LENGTH;
        self
    }

    /// True when any charge parameter is enabled.
    pub fn has_capacitances(&self) -> bool {
        self.cox > 0.0 || self.cgso > 0.0 || self.cgdo > 0.0 || self.cj > 0.0
    }

    /// Threshold-magnitude shift `kt1 (T - TNOM)` in V at `temperature_k`
    /// (K), with `TNOM = `[`NOMINAL_TEMPERATURE_K`]. Exactly `0.0` when
    /// `kt1 = 0.0` or `T = TNOM`, so a default card (or a nominal
    /// evaluation) is bit-identical to the pre-temperature card.
    pub fn threshold_temperature_shift(&self, temperature_k: f64) -> f64 {
        if self.kt1 == 0.0 || temperature_k == NOMINAL_TEMPERATURE_K {
            0.0
        } else {
            self.kt1 * (temperature_k - NOMINAL_TEMPERATURE_K)
        }
    }

    /// Mobility (conduction-`kp`) temperature factor `(T / TNOM)^ute` at
    /// `temperature_k` (K). Exactly `1.0` when `ute = 0.0` or `T = TNOM`;
    /// the ratio is floored at `1e-6` (mirroring the BSIM4-subset
    /// `effective_mobility`) so a non-positive temperature cannot produce
    /// a NaN through a fractional power.
    pub fn mobility_temperature_factor(&self, temperature_k: f64) -> f64 {
        if self.ute == 0.0 || temperature_k == NOMINAL_TEMPERATURE_K {
            1.0
        } else {
            (temperature_k / NOMINAL_TEMPERATURE_K)
                .max(1.0e-6)
                .powf(self.ute)
        }
    }

    /// Conduction transconductance parameter at `temperature_k` (K):
    /// `kp` scaled by [`Self::mobility_temperature_factor`]. Bit-identical
    /// to `kp` whenever the factor is exactly one.
    pub fn kp_at_temperature(&self, temperature_k: f64) -> f64 {
        let factor = self.mobility_temperature_factor(temperature_k);
        if factor == 1.0 {
            self.kp
        } else {
            self.kp * factor
        }
    }

    /// Terminal charges (C) and capacitance matrix (F) in the forward
    /// frame for `(Vgs, Vds, Vbs)` at instance width/length in metres;
    /// see the module documentation for the formulation and the frame
    /// convention (the card `kind` does not change the forward frame).
    /// Evaluated at the nominal temperature, exactly as before optional
    /// temperature coefficients existed.
    pub fn terminal_charges(
        &self,
        vgs: f64,
        vds: f64,
        vbs: f64,
        width: f64,
        length: f64,
    ) -> MosfetCharges {
        self.terminal_charges_at_temperature(vgs, vds, vbs, width, length, NOMINAL_TEMPERATURE_K)
    }

    /// [`Self::terminal_charges`] at device temperature `temperature_k`
    /// (K): the charge threshold carries the `kt1` shift
    /// ([`Self::threshold_temperature_shift`]); `ute` scales only the
    /// conduction `kp`, never the charges, so it does not enter here.
    /// At `TNOM`, or with `kt1 = 0.0`, the result is bit-identical to
    /// [`Self::terminal_charges`].
    pub fn terminal_charges_at_temperature(
        &self,
        vgs: f64,
        vds: f64,
        vbs: f64,
        width: f64,
        length: f64,
        temperature_k: f64,
    ) -> MosfetCharges {
        let parameters = ChargeParameters {
            cox: self.cox,
            cgso: self.cgso,
            cgdo: self.cgdo,
            cj: self.cj,
            pb: self.pb,
            junction_length: self.junction_length,
        };
        let shift = self.threshold_temperature_shift(temperature_k);
        let vth_of = |_vds: f64, vbs: f64| {
            self.vto
                + shift
                + if self.gamma == 0.0 {
                    0.0
                } else {
                    self.gamma * ((self.phi - vbs).max(0.0).sqrt() - self.phi.max(0.0).sqrt())
                }
        };
        terminal_charges_forward(vgs, vds, vbs, width, length, &parameters, &vth_of)
    }

    /// True when every field is finite and the card is physically usable.
    pub fn is_valid(&self) -> bool {
        self.vto.is_finite()
            && self.kp.is_finite()
            && self.kp >= 0.0
            && self.lambda.is_finite()
            && self.lambda >= 0.0
            && self.gamma.is_finite()
            && self.gamma >= 0.0
            && self.phi.is_finite()
            && self.phi > 0.0
            && self.cox.is_finite()
            && self.cox >= 0.0
            && self.cgso.is_finite()
            && self.cgso >= 0.0
            && self.cgdo.is_finite()
            && self.cgdo >= 0.0
            && self.cj.is_finite()
            && self.cj >= 0.0
            && self.pb.is_finite()
            && self.pb > 0.0
            && self.junction_length.is_finite()
            && self.junction_length >= 0.0
            && self.kt1.is_finite()
            && self.ute.is_finite()
            && self
                .flicker_kf
                .is_none_or(|value| value.is_finite() && value >= 0.0)
            && self.flicker_af.is_none_or(|value| value.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo(kind: MosfetKind) -> MosfetModel {
        let card = match kind {
            MosfetKind::Nmos => MosfetModel::nmos(0.4, 2.0e-3),
            MosfetKind::Pmos => MosfetModel::pmos(0.4, 1.0e-3),
        };
        card.with_demo_capacitances()
    }

    #[test]
    fn constructors_are_capacitance_free_and_demo_values_are_documented() {
        let bare = MosfetModel::nmos(0.4, 1.0e-3);
        assert!(!bare.has_capacitances());
        assert_eq!(bare.cox, 0.0);
        assert_eq!(bare.cgso, 0.0);
        assert_eq!(bare.cgdo, 0.0);
        assert_eq!(bare.cj, 0.0);
        let charges = bare.terminal_charges(1.8, 0.9, 0.0, 1.0e-6, 1.0e-6);
        assert_eq!(
            (charges.qd, charges.qg, charges.qs, charges.qb),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert!(charges.capacitance.iter().flatten().all(|c| *c == 0.0));

        let card = demo(MosfetKind::Nmos);
        let expected_cox = OXIDE_RELATIVE_PERMITTIVITY * VACUUM_PERMITTIVITY / DEMO_OXIDE_THICKNESS;
        assert_eq!(card.cox, expected_cox);
        assert_eq!(card.cgso, DEMO_CGSO);
        assert_eq!(card.cgdo, DEMO_CGDO);
        assert_eq!(card.cj, DEMO_CJ);
        assert_eq!(card.pb, DEMO_PB);
        assert_eq!(card.junction_length, DEMO_JUNCTION_LENGTH);
        assert!(card.has_capacitances() && card.is_valid());

        let invalid = MosfetModel {
            cj: -1.0,
            ..MosfetModel::nmos(0.4, 1.0e-3)
        };
        assert!(!invalid.is_valid(), "negative CJ must be rejected");
        let invalid = MosfetModel {
            pb: 0.0,
            ..MosfetModel::nmos(0.4, 1.0e-3)
        };
        assert!(!invalid.is_valid(), "PB must be positive");
    }

    #[test]
    fn charges_conserve_and_gate_charge_is_monotone_in_vgs() {
        let card = demo(MosfetKind::Nmos);
        for vds in [0.0, 0.3, 1.8] {
            let mut previous_qg = f64::NEG_INFINITY;
            for step in -5..=25 {
                let vgs = step as f64 * 0.1;
                let charges = card.terminal_charges(vgs, vds, -0.2, 2.0e-6, 1.0e-6);
                let total = charges.qd + charges.qg + charges.qs + charges.qb;
                assert!(
                    total.abs() <= 1e-12 * charges.qg.abs().max(1.0e-18).max(total.abs()),
                    "charge not conserved at vgs={vgs} vds={vds}: sum {total}"
                );
                assert!(
                    charges.qg >= previous_qg - 1e-30,
                    "Qg must not fall as Vgs rises: {vgs} Vds={vds}: {} -> {}",
                    previous_qg,
                    charges.qg
                );
                previous_qg = charges.qg;
                // Capacitance rows and columns sum to zero (the charges
                // depend only on voltage differences and sum to zero).
                for row in charges.capacitance {
                    let sum: f64 = row.iter().sum();
                    assert!(sum.abs() < 1e-18, "capacitance row sum {sum}");
                }
                for column in 0..4 {
                    let sum: f64 = charges.capacitance.iter().map(|row| row[column]).sum();
                    assert!(sum.abs() < 1e-18, "capacitance column sum {sum}");
                }
            }
        }
    }

    #[test]
    fn intrinsic_charge_vanishes_in_cutoff_and_scales_with_geometry() {
        let card = demo(MosfetKind::Nmos);
        // Below threshold at Vds = Vbs = 0 only the overlaps remain: with
        // them also zeroed, every charge is exactly zero in cutoff.
        let intrinsic_only = MosfetModel {
            cgso: 0.0,
            cgdo: 0.0,
            cj: 0.0,
            ..card
        };
        let cutoff = intrinsic_only.terminal_charges(0.2, 0.0, 0.0, 1.0e-6, 1.0e-6);
        assert_eq!(
            (cutoff.qd, cutoff.qg, cutoff.qs, cutoff.qb),
            (0.0, 0.0, 0.0, 0.0)
        );
        // In saturation Qg = Cox·W·L·Vov/2 exactly (Vth = 0.4 at Vbs = 0).
        let on = intrinsic_only.terminal_charges(1.4, 1.8, 0.0, 2.0e-6, 1.0e-6);
        let expected = card.cox * 2.0e-6 * 1.0e-6 * 0.5;
        assert!(
            (on.qg - expected).abs() <= 1e-12 * expected,
            "saturation Qg: {} vs {expected}",
            on.qg
        );
        let wider = intrinsic_only.terminal_charges(1.4, 1.8, 0.0, 4.0e-6, 1.0e-6);
        assert!((wider.qg - 2.0 * on.qg).abs() <= 1e-18, "Qg scales with W");
        let longer = intrinsic_only.terminal_charges(1.4, 1.8, 0.0, 2.0e-6, 2.0e-6);
        assert!((longer.qg - 2.0 * on.qg).abs() <= 1e-18, "Qg scales with L");
        // Reverse mode swaps drain and source charges.
        let forward = card.terminal_charges(1.4, 0.5, 0.0, 1.0e-6, 1.0e-6);
        let reverse = card.terminal_charges(0.9, -0.5, -0.5, 1.0e-6, 1.0e-6);
        assert!(
            (reverse.qd - forward.qs).abs() < 1e-24 && (reverse.qs - forward.qd).abs() < 1e-24,
            "reverse Vds must swap Qd/Qs: {reverse:?} vs {forward:?}"
        );
    }

    #[test]
    fn junction_charge_grows_with_reverse_bias_magnitude() {
        // At Vgs = Vds = 0 the gate overlaps vanish; the bulk junction
        // charge is F(Vbs) + F(Vbs) for the two junctions, which must be
        // negative under reverse bias (Vbs < 0) and increase (toward
        // zero and beyond) as Vbs rises: Qb is monotone in Vbs.
        let card = demo(MosfetKind::Nmos);
        let mut previous = f64::NEG_INFINITY;
        for step in -20..=10 {
            let vbs = step as f64 * 0.1;
            let charges = card.terminal_charges(0.0, 0.0, vbs, 1.0e-6, 1.0e-6);
            assert!(
                charges.qb >= previous - 1e-30,
                "Qb monotone in Vbs at {vbs}"
            );
            previous = charges.qb;
        }
        let reverse = card.terminal_charges(0.0, 0.0, -1.0, 1.0e-6, 1.0e-6);
        assert!(reverse.qb < 0.0, "reverse-biased junctions: {}", reverse.qb);
        // The clamped-forward branch stays finite far beyond PB.
        let forward = card.terminal_charges(0.0, 0.0, 5.0, 1.0e-6, 1.0e-6);
        assert!(forward.qb.is_finite() && forward.qb > 0.0);
    }

    #[test]
    fn temperature_defaults_are_exactly_the_historical_card() {
        // Demo constructors carry explicit zero coefficients...
        for card in [
            MosfetModel::nmos(0.4, 2.0e-3),
            MosfetModel::pmos(0.4, 1.0e-3),
            MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances(),
        ] {
            assert_eq!(card.kt1, 0.0);
            assert_eq!(card.ute, 0.0);
            assert_eq!(card.threshold_temperature_shift(350.0), 0.0);
            assert_eq!(card.mobility_temperature_factor(350.0), 1.0);
            assert_eq!(card.kp_at_temperature(350.0), card.kp);
            // ...so charges at any temperature are bit-identical.
            assert_eq!(
                card.terminal_charges_at_temperature(1.4, 0.9, -0.2, 2.0e-6, 1.0e-6, 350.0),
                card.terminal_charges(1.4, 0.9, -0.2, 2.0e-6, 1.0e-6)
            );
        }
        // Even a card with coefficients set is unchanged at TNOM, and a
        // non-finite coefficient is rejected.
        let dressed = MosfetModel {
            kt1: -1.0e-3,
            ute: -1.5,
            ..MosfetModel::nmos(0.4, 1.0e-3).with_demo_capacitances()
        };
        assert!(dressed.is_valid());
        assert_eq!(
            dressed.terminal_charges_at_temperature(
                1.4,
                0.9,
                -0.2,
                2.0e-6,
                1.0e-6,
                NOMINAL_TEMPERATURE_K
            ),
            dressed.terminal_charges(1.4, 0.9, -0.2, 2.0e-6, 1.0e-6)
        );
        assert_eq!(
            dressed.mobility_temperature_factor(NOMINAL_TEMPERATURE_K),
            1.0
        );
        assert!(
            !MosfetModel {
                kt1: f64::NAN,
                ..dressed
            }
            .is_valid()
        );
        assert!(
            !MosfetModel {
                ute: f64::INFINITY,
                ..dressed
            }
            .is_valid()
        );
    }

    #[test]
    fn kt1_shifts_the_charge_threshold_and_ute_scales_only_kp() {
        let card = MosfetModel {
            kt1: -1.0e-3,
            ute: -1.5,
            ..MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances()
        };
        // +98 K from nominal: shift is KT1 * 98 K = -98 mV exactly as the
        // documented linear law gives (computed here from the card).
        let hot_k = NOMINAL_TEMPERATURE_K + 98.0;
        let shift = card.threshold_temperature_shift(hot_k);
        assert!((shift - (-1.0e-3 * 98.0)).abs() <= 1e-15, "shift {shift}");
        // A lowered threshold raises the intrinsic gate charge at fixed
        // bias (more overdrive), by the Cox·W·L·|shift|/2 saturation
        // amount (Vgs = 1.4, Vds = 1.8 is saturation for both thresholds).
        let nominal = card.terminal_charges(1.4, 1.8, 0.0, 2.0e-6, 1.0e-6);
        let hot = card.terminal_charges_at_temperature(1.4, 1.8, 0.0, 2.0e-6, 1.0e-6, hot_k);
        let expected_qg_increase = card.cox * 2.0e-6 * 1.0e-6 * (-shift) / 2.0;
        assert!(
            hot.qg > nominal.qg,
            "hot Qg {} must exceed nominal {}",
            hot.qg,
            nominal.qg
        );
        assert!(
            (hot.qg - nominal.qg - expected_qg_increase).abs() <= 1e-12 * expected_qg_increase,
            "Qg increase {} vs {expected_qg_increase}",
            hot.qg - nominal.qg
        );
        // UTE: kp scales by (T/TNOM)^UTE, and never touches the charges.
        let factor = (hot_k / NOMINAL_TEMPERATURE_K).powf(-1.5);
        assert!(
            (card.mobility_temperature_factor(hot_k) - factor).abs() <= 1e-12 * factor,
            "mobility factor {} vs {factor}",
            card.mobility_temperature_factor(hot_k)
        );
        assert!(
            (card.kp_at_temperature(hot_k) - card.kp * factor).abs() <= 1e-12 * card.kp * factor
        );
        let ute_only = MosfetModel { kt1: 0.0, ..card };
        assert_eq!(
            ute_only.terminal_charges_at_temperature(1.4, 1.8, 0.0, 2.0e-6, 1.0e-6, hot_k),
            ute_only.terminal_charges(1.4, 1.8, 0.0, 2.0e-6, 1.0e-6),
            "UTE must not change terminal charges"
        );
    }

    #[test]
    fn flicker_override_defaults_and_validation() {
        let plain = MosfetModel::nmos(0.4, 1.0e-3);
        assert_eq!(plain.flicker_kf, None);
        assert_eq!(plain.flicker_af, None);
        assert!(plain.is_valid());
        let off = MosfetModel {
            flicker_kf: Some(0.0),
            ..plain
        };
        assert!(off.is_valid(), "Some(0.0) disables device flicker");
        let negative_af = MosfetModel {
            flicker_af: Some(-1.0),
            ..plain
        };
        assert!(
            negative_af.is_valid(),
            "negative AF is guarded per analysis"
        );
        for bad in [
            MosfetModel {
                flicker_kf: Some(-1.0),
                ..plain
            },
            MosfetModel {
                flicker_kf: Some(f64::NAN),
                ..plain
            },
            MosfetModel {
                flicker_kf: Some(f64::INFINITY),
                ..plain
            },
            MosfetModel {
                flicker_af: Some(f64::NAN),
                ..plain
            },
            MosfetModel {
                flicker_af: Some(f64::INFINITY),
                ..plain
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }
}
