//! Compact MOS device models for the ICStudio reference engine.
//!
//! [`Bsim4Subset`] is a small, documented *subset* of the concepts found in the
//! BSIM4 family of compact models. It is **not** BSIM4-conformant: it has no
//! short-channel threshold roll-off, no quantisation or poly-depletion terms,
//! and no gate tunnelling. Polarity is carried by [`Bsim4Subset::kind`]
//! (reusing [`MosfetKind`], exactly as [`MosfetModel`] does): a p-channel
//! card evaluates the n-channel equations on the mirrored biases
//! `(Vsg, Vsd, Vsb)` and negates the currents and terminal charges, so every
//! consumer of [`Bsim4Subset::drain_current`] /
//! [`Bsim4Subset::terminal_currents`] / [`Bsim4Subset::terminal_charges`]
//! (which take the physical differences `Vg-Vs`, `Vd-Vs`, `Vb-Vs`) sees the
//! p-channel device without any caller-side mirroring. `vth0` is the
//! threshold *magnitude* (positive for both polarities, the Level-1
//! convention; the text parser accepts the conventional negative PMOS
//! spelling and stores its magnitude). Its
//! transient behaviour uses the same documented charge-conservative terminal
//! charges as the Level-1 card (subset `Cox` and threshold, Ward-Dutton
//! partition, optional overlaps/junctions; see [`MosfetModel`]), not BSIM4's
//! charge model: in particular there is no weak-inversion charge. It exists so the reference
//! experiment engine has a modern-style MOS card with DIBL, body effect,
//! subthreshold conduction, velocity saturation, channel-length modulation,
//! temperature dependence, mobility degradation, and series resistance,
//! implemented from public literature. Geometry/binning declarations
//! (`BINUNIT`, `LMIN`/`LMAX`/`WMIN`/`WMAX`/`PMIN`/`PMAX`, and the
//! `VTH0`/`K1`/`U0` binning coefficients) are stored fields only: the
//! range and unit declaration are inert, zero coefficients are inert,
//! and a nonzero coefficient is refused by name at bind time via
//! [`Bsim4Subset::binning_refusal`] because the evaluator implements
//! no binning interpolation for them.
//!
//! # Device-model packages
//!
//! [`DeviceModelPackage`] groups named [`DeviceModel`] cards (Level-1,
//! BSIM4 subset, or Shockley diode) for the native SPICE engine and the
//! MCP `simulate` tool.
//! [`DeviceModelPackage::open_demo_level1`] and
//! [`DeviceModelPackage::open_demo_bsim4`] are clean-room demo packages marked
//! unqualified.
//!
//! # Equation families
//!
//! The drain current is one continuous expression assembled from three
//! standard compact-model ideas (all in SI units internally):
//!
//! 1. **Threshold with body effect and DIBL** (short-channel threshold shift):
//!
//!    `Vth = VTH0 + K1 (sqrt(PHI - Vbs) - sqrt(PHI)) - ETA0 Vds`
//!
//!    `K1` is the body-effect coefficient, `ETA0` the drain-induced barrier
//!    lowering (DIBL) coefficient, and `PHI` the surface potential. Reverse
//!    body bias (`Vbs < 0`) raises the threshold; a larger drain voltage
//!    lowers it.
//!
//! 2. **Smooth effective overdrive** interpolating weak and strong inversion:
//!
//!    `Vgsteff = 2 n Vt ln(1 + exp((Vgs - Vth) / (2 n Vt)))`, `n = NFACTOR`.
//!
//!    In weak inversion `Vgsteff ~ 2 n Vt exp((Vgs - Vth)/(2 n Vt))`, so the
//!    current follows `exp((Vgs - Vth)/(n Vt))`: a subthreshold swing of
//!    `n Vt ln(10)` volts per decade. In strong inversion `Vgsteff ~ Vgs - Vth`.
//!    The interpolation is infinitely differentiable in `Vgs`.
//!
//! 3. **Drift current with velocity saturation and channel-length
//!    modulation**:
//!
//!    `Id = beta Vgsteff^2 / (2 (1 + Vgsteff / (Esat L))) * f(Vds / Vdsat) * (1 + LAMBDA Vds)`
//!
//!    with `beta = U0 Cox W / L`, `Cox = eps_ox / TOXE`, `Esat = 2 VSAT / U0`,
//!    `Vdsat = Vgsteff Esat L / (Vgsteff + Esat L)` and
//!    `f(x) = x (2 - x)` for `x <= 1`, `1` otherwise. `f` is the classic
//!    linear-to-saturation interpolation; it is continuous with a continuous
//!    first derivative at `x = 1`. `LAMBDA` adds the saturation-region output
//!    conductance.
//!
//! 4. **Temperature dependence** (linear threshold shift, power-law mobility),
//!    with `TNOM = 300.15 K` ([`NOMINAL_TEMPERATURE_K`]):
//!
//!    `Vth(T) = Vth(TNOM) + KT1 (T - TNOM)`, `mu(T) = U0 (T / TNOM)^UTE`.
//!
//!    `KT1` is in V/K (negative lowers the threshold as the device heats, the
//!    silicon trend) and `UTE` is the mobility temperature exponent (negative
//!    lowers the mobility). Both factors are exactly one at `T = TNOM`, so a
//!    card at the nominal temperature is unchanged by these parameters.
//!
//! 5. **Mobility degradation** from a `UA`-style coefficient:
//!
//!    `mu_eff = mu(T) / (1 + UA Vgsteff / TOXE)`, `UA` in m/V.
//!
//!    The gate field pulls the carrier sheet against the oxide, so the
//!    effective mobility falls as the overdrive rises; `UA = 0` disables it.
//!
//! 6. **Series resistance** `RDS` (ohms, drain plus source): the terminal
//!    current solves the implicit relation
//!
//!    `Id = I_int(Vgs - Id RDS / 2, Vds - Id RDS, Vbs - Id RDS / 2)`
//!
//!    by bisection (the intrinsic current is monotone in `Id`, so the root is
//!    unique). The source end rises by half the drop, which reduces both the
//!    gate overdrive and the intrinsic drain-source voltage.
//!
//! 7. **Output resistance**: in saturation with `ETA0 = 0` and `RDS = 0` the
//!    channel-length-modulation factor gives `gds = LAMBDA Id / (1 + LAMBDA
//!    Vds)`, so `ro = 1 / gds = (1 + LAMBDA Vds) / (LAMBDA Id)`, the textbook
//!    saturation output resistance.
//!
//! The model is symmetric under drain/source exchange: for `Vds < 0` the
//! roles are swapped (`Vgs' = Vgs - Vds`, `Vds' = -Vds`, `Vbs' = Vbs - Vds`)
//! and the current is negated, as in the reference SPICE engine.
//!
//! # Derivatives
//!
//! `gm`, `gds`, and `gmb` are central finite differences of the drain
//! current with the documented relative step [`DERIVATIVE_RELATIVE_STEP`] and
//! voltage floor [`DERIVATIVE_STEP_FLOOR`]: `h(v) = 1e-6 * max(|v|, 0.1 V)`.
//! This is deliberate for the reference engine; the equation has kinks only
//! in the second derivative at the saturation voltage.
//!
//! # References
//!
//! - BSIM4 MOSFET Model User's Manual, UC Berkeley BSIM Group (public):
//!   <https://bsim.berkeley.edu/models/bsim4/> -- parameter names and the
//!   *concepts* of VTH0/K1/ETA0/NFACTOR/U0/VSAT/LAMBDA/TOXE. No BSIM4 code or
//!   model card data is used.
//! - S. M. Sze and K. K. Ng, *Physics of Semiconductor Devices*, 3rd ed.
//!   (Wiley, 2007): subthreshold swing, body effect, DIBL.
//! - Y. Tsividis, *Operation and Modeling of the MOS Transistor*, 3rd ed.
//!   (Oxford University Press, 2011): regions of operation, velocity
//!   saturation, channel-length modulation.
//! - C. C. Enz, F. Krummenacher, and E. A. Vittoz, "An analytical MOS
//!   transistor model valid in all regions of operation and dedicated to
//!   low-voltage and low-current applications", *Analog Integrated Circuits
//!   and Signal Processing* 8 (1995): smooth weak-to-strong inversion
//!   interpolation.

mod device_pcell;
mod level1;
mod package;
mod pcell;

pub use device_pcell::{
    CapacitorPcell, LayerPair, MAX_FINGERS, MAX_SEGMENTS, MosPcell, MosPolarity, PcellLayers,
    PcellRegistry, ResistorPcell, layout_digest,
};
pub use level1::{
    DEMO_CGDO, DEMO_CGSO, DEMO_CJ, DEMO_JUNCTION_LENGTH, DEMO_OXIDE_THICKNESS, DEMO_PB,
    JUNCTION_GRADE_MJ, MosfetCharges, MosfetKind, MosfetModel,
};
pub use package::{DeviceModel, DeviceModelPackage, DiodeModel};
pub use pcell::{
    PackageFile, PackageManager, PackageManifest, PcellAbi, PcellCache, PcellError, PcellKey,
};

/// Validation error for a device-model card or package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceModelError(pub String);

impl std::fmt::Display for DeviceModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeviceModelError {}

fn invalid_error(message: impl Into<String>) -> DeviceModelError {
    DeviceModelError(message.into())
}

/// Boltzmann constant in J/K (exact SI definition).
pub const BOLTZMANN_CONSTANT: f64 = 1.380_649e-23;
/// Elementary charge in C (exact SI definition).
pub const ELECTRON_CHARGE: f64 = 1.602_176_634e-19;
/// Vacuum permittivity in F/m.
pub const VACUUM_PERMITTIVITY: f64 = 8.854_187_812_8e-12;
/// Relative permittivity of silicon dioxide.
pub const OXIDE_RELATIVE_PERMITTIVITY: f64 = 3.9;
/// Nominal temperature of the reference engine in K (27 degrees Celsius).
pub const NOMINAL_TEMPERATURE_K: f64 = 300.15;

/// Relative step of the central finite-difference derivatives.
pub const DERIVATIVE_RELATIVE_STEP: f64 = 1.0e-6;
/// Voltage floor (V) below which the derivative step stops shrinking.
pub const DERIVATIVE_STEP_FLOOR: f64 = 0.1;

/// Floor on `PHI - Vbs` (V) so the body-effect square root stays finite.
const BODY_ARGUMENT_FLOOR: f64 = 1.0e-3;
/// Floor on the saturation voltage (V) so the shaping ratio stays finite.
const VDSAT_FLOOR: f64 = 1.0e-12;

/// Linear-region current and its derivatives at one bias point, in A, A/V,
/// A/V, and A/V.
///
/// `id` is the drain-to-source current (positive for an n-channel device);
/// `gm = dId/dVgs`, `gds = dId/dVds`, `gmb = dId/dVbs`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosCurrents {
    pub id: f64,
    pub gm: f64,
    pub gds: f64,
    pub gmb: f64,
}

/// A documented BSIM4-class subset model card for a MOSFET of either
/// polarity ([`Bsim4Subset::kind`]).
///
/// Every parameter is public and uses BSIM4 naming where the concept matches.
/// Lengths are in m, `U0` in cm^2/(V s) (as in BSIM4), `VSAT` in m/s, and
/// `LAMBDA` in 1/V.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bsim4Subset {
    /// Device polarity, mirroring [`MosfetModel::kind`]: `Nmos` evaluates
    /// the equations directly; `Pmos` evaluates them on the mirrored
    /// biases `(Vsg, Vsd, Vsb)` with currents and charges negated (see
    /// [`Bsim4Subset::drain_current`] / [`Bsim4Subset::terminal_charges`]).
    /// The default is [`MosfetKind::Nmos`], so every pre-existing card
    /// (built by value, by [`Bsim4Subset::default`], or with a `..Default`
    /// spread) keeps its exact historical evaluation.
    pub kind: MosfetKind,
    /// Zero-bias, long-channel threshold *magnitude* at `Vbs = 0` and
    /// `Vds = 0` (V), positive for both polarities (the Level-1 `vto`
    /// convention). A programmatic PMOS card therefore sets the same
    /// positive magnitude an NMOS card would; the BSIM4 text parser
    /// accepts the conventional negative PMOS `VTH0` spelling and stores
    /// its magnitude.
    pub vth0: f64,
    /// Body-effect coefficient (V^0.5).
    pub k1: f64,
    /// DIBL coefficient (V/V).
    pub eta0: f64,
    /// Subthreshold swing factor; swing is `NFACTOR * Vt * ln(10)`.
    pub nfactor: f64,
    /// Low-field mobility in cm^2/(V s) (converted to m^2/(V s) internally).
    pub u0: f64,
    /// Saturation velocity in m/s.
    pub vsat: f64,
    /// Channel-length modulation coefficient (1/V).
    pub lambda: f64,
    /// Gate width in m.
    pub width: f64,
    /// Gate length in m.
    pub length: f64,
    /// Electrical gate-oxide thickness in m (used as `Cox = eps_ox / TOXE`).
    pub toxe: f64,
    /// Surface potential at strong inversion in V (BSIM4's `PHI` concept).
    pub phi: f64,
    /// Device temperature in K.
    pub temperature_k: f64,
    /// Linear threshold-temperature coefficient in V/K (BSIM4's `KT1`
    /// concept): `Vth(T) = Vth(TNOM) + KT1 (T - TNOM)`.
    pub kt1: f64,
    /// Mobility temperature exponent (BSIM4's `UTE` concept):
    /// `mu(T) = U0 (T / TNOM)^UTE`.
    pub ute: f64,
    /// Mobility degradation coefficient in m/V (BSIM4's `UA` concept):
    /// `mu_eff = mu(T) / (1 + UA Vgsteff / TOXE)`.
    pub ua: f64,
    /// Series resistance in ohms shared by the drain and source (the `RDS`
    /// concept): the terminal current solves
    /// `Id = I_int(Vgs - Id RDS/2, Vds - Id RDS, Vbs - Id RDS/2)`.
    pub rds: f64,
    /// Gate-source overlap capacitance per unit width (F/m); zero leaves
    /// only the intrinsic `Cox·W·L` gate charge in
    /// [`Bsim4Subset::terminal_charges`].
    pub cgso: f64,
    /// Gate-drain overlap capacitance per unit width (F/m).
    pub cgdo: f64,
    /// Zero-bias junction capacitance per unit junction area (F/m²);
    /// each junction area is `width · junction_length`.
    pub cj: f64,
    /// Junction built-in potential (V); grading coefficient is the
    /// documented constant [`JUNCTION_GRADE_MJ`].
    pub pb: f64,
    /// Junction length per terminal (m) defining each junction area.
    pub junction_length: f64,
    /// Per-device flicker coefficient override (`KF`): `None` falls
    /// back to the analysis-global KF independently of `flicker_af`;
    /// `Some(0.0)` disables this device's flicker. There is no BSIM4
    /// text parser in this slice: the fields are programmatic only.
    pub flicker_kf: Option<f64>,
    /// Per-device flicker exponent override (`AF`): `None` falls back
    /// to the analysis-global AF independently of `flicker_kf`.
    pub flicker_af: Option<f64>,
    /// Declared BSIM4 binning-unit selector (`BINUNIT`), stored verbatim
    /// as written (`1.0` or `2.0` when present; `None` when absent).
    /// The subset applies *no* unit conversion from this declaration:
    /// geometry bounds below are stored in subset units (m) exactly as
    /// written, and every nonzero binning coefficient below is refused
    /// at bind time regardless of the declared unit (see
    /// [`Bsim4Subset::binning_refusal`]), so the declared value never
    /// changes an evaluation. (Public BSIM3/BSIM4 manuals describe
    /// `BINUNIT=1` as microns in the binning equation and other values
    /// as metres, while real Sky130 cards carry `BINUNIT=2` together
    /// with metre-scale bounds -- one more reason this subset stores
    /// the declaration and converts nothing instead of asserting a
    /// conversion the card evidence contradicts.)
    pub binunit: Option<f64>,
    /// Minimum channel length of the declared bin range (`LMIN`), in m
    /// as written; `None` when absent. Stored and validated only: alone
    /// it is inert (the evaluator never reads it), and with zero binning
    /// coefficients a card binds for an instance outside the declared
    /// range exactly as a card with no range would.
    pub lmin: Option<f64>,
    /// Maximum channel length of the declared bin range (`LMAX`), in m
    /// as written; inert alone, like [`Bsim4Subset::lmin`].
    pub lmax: Option<f64>,
    /// Minimum channel width of the declared bin range (`WMIN`), in m
    /// as written; inert alone, like [`Bsim4Subset::lmin`].
    pub wmin: Option<f64>,
    /// Maximum channel width of the declared bin range (`WMAX`), in m
    /// as written; inert alone, like [`Bsim4Subset::lmin`].
    pub wmax: Option<f64>,
    /// Minimum perimeter of the declared range (`PMIN`) as written;
    /// inert alone, like [`Bsim4Subset::lmin`].
    pub pmin: Option<f64>,
    /// Maximum perimeter of the declared range (`PMAX`) as written;
    /// inert alone, like [`Bsim4Subset::lmin`].
    pub pmax: Option<f64>,
    /// `VTH0` length-binning coefficient (`LVTH0`), stored verbatim.
    /// Zero (the default) is inert; any nonzero value makes
    /// [`Bsim4Subset::binning_refusal`] name this parameter and the
    /// binder refuse the card instead of silently dropping it.
    pub lvth0: f64,
    /// `VTH0` width-binning coefficient (`WVTH0`); see
    /// [`Bsim4Subset::lvth0`].
    pub wvth0: f64,
    /// `VTH0` length-by-width binning coefficient (`PVTH0`); see
    /// [`Bsim4Subset::lvth0`].
    pub pvth0: f64,
    /// `K1` length-binning coefficient (`LK1`); see
    /// [`Bsim4Subset::lvth0`].
    pub lk1: f64,
    /// `K1` width-binning coefficient (`WK1`); see
    /// [`Bsim4Subset::lvth0`].
    pub wk1: f64,
    /// `K1` length-by-width binning coefficient (`PK1`); see
    /// [`Bsim4Subset::lvth0`].
    pub pk1: f64,
    /// `U0` length-binning coefficient (`LU0`); see
    /// [`Bsim4Subset::lvth0`].
    pub lu0: f64,
    /// `U0` width-binning coefficient (`WU0`); see
    /// [`Bsim4Subset::lvth0`].
    pub wu0: f64,
    /// `U0` length-by-width binning coefficient (`PU0`); see
    /// [`Bsim4Subset::lvth0`].
    pub pu0: f64,
}

impl Default for Bsim4Subset {
    fn default() -> Self {
        Bsim4Subset {
            kind: MosfetKind::Nmos,
            vth0: 0.5,
            k1: 0.5,
            eta0: 0.05,
            nfactor: 1.3,
            u0: 400.0,
            vsat: 1.0e5,
            lambda: 0.02,
            width: 1.0e-6,
            length: 1.0e-6,
            toxe: 2.0e-9,
            phi: 0.6,
            temperature_k: NOMINAL_TEMPERATURE_K,
            kt1: -1.0e-3,
            ute: -1.5,
            ua: 0.0,
            rds: 0.0,
            cgso: 0.0,
            cgdo: 0.0,
            cj: 0.0,
            pb: DEMO_PB,
            junction_length: DEMO_JUNCTION_LENGTH,
            flicker_kf: None,
            flicker_af: None,
            binunit: None,
            lmin: None,
            lmax: None,
            wmin: None,
            wmax: None,
            pmin: None,
            pmax: None,
            lvth0: 0.0,
            wvth0: 0.0,
            pvth0: 0.0,
            lk1: 0.0,
            wk1: 0.0,
            pk1: 0.0,
            lu0: 0.0,
            wu0: 0.0,
            pu0: 0.0,
        }
    }
}

impl Bsim4Subset {
    /// Thermal voltage `k T / q` at the card temperature (V).
    pub fn thermal_voltage(&self) -> f64 {
        BOLTZMANN_CONSTANT * self.temperature_k / ELECTRON_CHARGE
    }

    /// Oxide capacitance per area `eps_ox / TOXE` in F/m^2.
    pub fn oxide_capacitance(&self) -> f64 {
        OXIDE_RELATIVE_PERMITTIVITY * VACUUM_PERMITTIVITY / self.toxe
    }

    /// Ideal subthreshold swing `NFACTOR * Vt * ln(10)` in V per decade.
    pub fn subthreshold_swing(&self) -> f64 {
        self.nfactor * self.thermal_voltage() * std::f64::consts::LN_10
    }

    /// Checks that the card is finite and physically usable: positive
    /// dimensions, oxide thickness, mobility, surface potential and
    /// temperature, and a non-negative saturation velocity, DIBL, and
    /// channel-length modulation.
    pub fn validate(&self) -> Result<(), DeviceModelError> {
        let finite = [
            ("VTH0", self.vth0),
            ("K1", self.k1),
            ("ETA0", self.eta0),
            ("NFACTOR", self.nfactor),
            ("U0", self.u0),
            ("VSAT", self.vsat),
            ("LAMBDA", self.lambda),
            ("W", self.width),
            ("L", self.length),
            ("TOXE", self.toxe),
            ("PHI", self.phi),
            ("TEMP", self.temperature_k),
            ("KT1", self.kt1),
            ("UTE", self.ute),
            ("UA", self.ua),
            ("RDS", self.rds),
            ("CGSO", self.cgso),
            ("CGDO", self.cgdo),
            ("CJ", self.cj),
            ("PB", self.pb),
            ("JUNCTION_LENGTH", self.junction_length),
        ];
        for (name, value) in finite {
            if !value.is_finite() {
                return Err(invalid_error(format!("BSIM4 subset {name} is not finite")));
            }
        }
        for (name, value) in [
            ("W", self.width),
            ("L", self.length),
            ("TOXE", self.toxe),
            ("U0", self.u0),
            ("NFACTOR", self.nfactor),
            ("TEMP", self.temperature_k),
        ] {
            if value <= 0.0 {
                return Err(invalid_error(format!(
                    "BSIM4 subset {name} must be positive, got {value}"
                )));
            }
        }
        if self.phi < 0.0 {
            return Err(invalid_error("BSIM4 subset PHI must not be negative"));
        }
        if self.vsat < 0.0 || self.lambda < 0.0 || self.eta0 < 0.0 {
            return Err(invalid_error(
                "BSIM4 subset VSAT, LAMBDA, and ETA0 must not be negative",
            ));
        }
        if self.ua < 0.0 || self.rds < 0.0 {
            return Err(invalid_error(
                "BSIM4 subset UA and RDS must not be negative",
            ));
        }
        if self.cgso < 0.0 || self.cgdo < 0.0 || self.cj < 0.0 || self.junction_length < 0.0 {
            return Err(invalid_error(
                "BSIM4 subset CGSO, CGDO, CJ, and junction length must not be negative",
            ));
        }
        if self.pb <= 0.0 {
            return Err(invalid_error("BSIM4 subset PB must be positive"));
        }
        if let Some(kf) = self.flicker_kf
            && (!kf.is_finite() || kf < 0.0)
        {
            return Err(invalid_error(format!(
                "BSIM4 subset KF must be finite and non-negative, got {kf}"
            )));
        }
        if let Some(af) = self.flicker_af
            && !af.is_finite()
        {
            return Err(invalid_error(format!(
                "BSIM4 subset AF must be finite, got {af}"
            )));
        }
        // Binning-unit declaration: only the two subset spellings are
        // stored (see the `binunit` field); validation rejects any
        // other declared value rather than storing a mode the subset
        // does not name.
        if let Some(binunit) = self.binunit
            && binunit != 1.0
            && binunit != 2.0
        {
            return Err(invalid_error(format!(
                "BSIM4 subset BINUNIT must be 1 or 2 when declared, got {binunit}"
            )));
        }
        // Declared geometry range: finite and non-negative, with each
        // declared minimum not above its declared maximum. The range
        // is inert in evaluation (see the range fields); this only
        // rejects a self-contradictory declaration.
        for (name, value) in [
            ("LMIN", self.lmin),
            ("LMAX", self.lmax),
            ("WMIN", self.wmin),
            ("WMAX", self.wmax),
            ("PMIN", self.pmin),
            ("PMAX", self.pmax),
        ] {
            if let Some(value) = value
                && (!value.is_finite() || value < 0.0)
            {
                return Err(invalid_error(format!(
                    "BSIM4 subset {name} must be finite and non-negative, got {value}"
                )));
            }
        }
        for (name, minimum, maximum) in [
            ("L", self.lmin, self.lmax),
            ("W", self.wmin, self.wmax),
            ("P", self.pmin, self.pmax),
        ] {
            if let (Some(minimum), Some(maximum)) = (minimum, maximum)
                && minimum > maximum
            {
                return Err(invalid_error(format!(
                    "BSIM4 subset {name}MIN ({minimum}) must not exceed {name}MAX ({maximum})"
                )));
            }
        }
        // Binning coefficients: finite (any sign/value is *stored*;
        // nonzero values are refused by the binder, not here, so a
        // parsed card can carry them into that named refusal).
        for (name, value) in [
            ("LVTH0", self.lvth0),
            ("WVTH0", self.wvth0),
            ("PVTH0", self.pvth0),
            ("LK1", self.lk1),
            ("WK1", self.wk1),
            ("PK1", self.pk1),
            ("LU0", self.lu0),
            ("WU0", self.wu0),
            ("PU0", self.pu0),
        ] {
            if !value.is_finite() {
                return Err(invalid_error(format!("BSIM4 subset {name} is not finite")));
            }
        }
        Ok(())
    }

    /// The first nonzero binning coefficient of the `VTH0`/`K1`/`U0`
    /// families, as `(parameter name, value)`, in the documented order
    /// `LVTH0 WVTH0 PVTH0 LK1 WK1 PK1 LU0 WU0 PU0`; `None` when every
    /// coefficient is zero or absent-the-default.
    ///
    /// The subset evaluator implements no geometry-dependent binning
    /// interpolation, so it reads none of these fields: a zero
    /// coefficient is inert and a card whose coefficients are all zero
    /// evaluates bit-identically to the otherwise-equal card without
    /// the binning fields. A nonzero coefficient, by contrast, would
    /// change the effective `VTH0`/`K1`/`U0` at some instance geometry
    /// in a full BSIM4 evaluation, so binders must refuse the card by
    /// the name returned here instead of silently dropping the
    /// coefficient (see `bind_package_mosfet` in `icstudio-spice`).
    /// The refusal is unit-independent -- a nonzero coefficient is
    /// refused for every declared `BINUNIT` -- so no binning-unit
    /// conversion is ever applied.
    pub fn binning_refusal(&self) -> Option<(&'static str, f64)> {
        [
            ("LVTH0", self.lvth0),
            ("WVTH0", self.wvth0),
            ("PVTH0", self.pvth0),
            ("LK1", self.lk1),
            ("WK1", self.wk1),
            ("PK1", self.pk1),
            ("LU0", self.lu0),
            ("WU0", self.wu0),
            ("PU0", self.pu0),
        ]
        .into_iter()
        .find(|(_, value)| *value != 0.0)
    }

    /// Threshold magnitude at forward-frame `(Vds, Vbs)` including body
    /// effect, DIBL, and the linear temperature shift (V).
    ///
    /// The arguments are forward-frame voltages for both polarities: a
    /// p-channel caller passes `(Vsd, Vsb)` here. This is the magnitude
    /// the mirrored evaluation thresholds against, and it is
    /// `kind`-independent by construction (`vth0` is stored as a magnitude).
    ///
    /// `Vth = VTH0 + KT1 (T - TNOM) + K1 (sqrt(PHI - Vbs) - sqrt(PHI)) - ETA0 Vds`.
    /// `PHI - Vbs` is floored at 1 mV so a strong forward body bias stays
    /// finite instead of producing a complex square root.
    pub fn threshold_voltage(&self, vds: f64, vbs: f64) -> f64 {
        let phi = self.phi.max(0.0);
        let argument = (phi - vbs).max(BODY_ARGUMENT_FLOOR);
        let temperature_shift = self.kt1 * (self.temperature_k - NOMINAL_TEMPERATURE_K);
        self.vth0 + temperature_shift + self.k1 * (argument.sqrt() - phi.sqrt()) - self.eta0 * vds
    }

    /// Effective carrier mobility in m^2/(V s) at a given `Vgsteff`.
    ///
    /// `mu_eff = U0 (T / TNOM)^UTE / (1 + UA Vgsteff / TOXE)`, with `U0`
    /// converted from BSIM4's cm^2/(V s) to SI. The temperature factor is the
    /// documented power law and the second factor the `UA`-style mobility
    /// degradation; both are exactly one at `T = TNOM`, `UA = 0`.
    pub fn effective_mobility(&self, vgsteff: f64) -> f64 {
        let temperature_ratio = (self.temperature_k / NOMINAL_TEMPERATURE_K).max(1.0e-6);
        let mobility_temperature = self.u0 * temperature_ratio.powf(self.ute);
        let degradation = 1.0 + self.ua.max(0.0) * vgsteff.max(0.0) / self.toxe.max(1.0e-30);
        (mobility_temperature * 1.0e-4).max(0.0) / degradation.max(1.0e-3)
    }

    /// Drain-to-source current in A for the physical differences
    /// `(Vgs, Vds, Vbs) = (Vg-Vs, Vd-Vs, Vb-Vs)`.
    ///
    /// For an n-channel card this is the historical evaluation: forward
    /// frame for `Vds >= 0`, and for negative `Vds` drain and source swap
    /// with the result negated. For a p-channel card ([`MosfetKind::Pmos`])
    /// the n-channel equations are evaluated on the mirrored biases
    /// `(Vsg, Vsd, Vsb)` and the current is negated -- the same mirror the
    /// Level-1 engine applies (`mosfet_operating_point_at_temperature` in
    /// `icstudio-spice`), here inside the card so that *every* consumer
    /// (operating-point/AC stamps via `terminal_currents`, harmonic
    /// balance, noise) sees the p-channel device identically. Hence, for
    /// cards equal except `kind`, `Pmos` current at physical biases
    /// `(-Vgs, -Vds, -Vbs)` is exactly `-Nmos` current at `(Vgs, Vds, Vbs)`
    /// (sign flips are exact in IEEE-754).
    pub fn drain_current(&self, vgs: f64, vds: f64, vbs: f64) -> f64 {
        match self.kind {
            MosfetKind::Nmos => self.nmos_drain_current(vgs, vds, vbs),
            MosfetKind::Pmos => -self.nmos_drain_current(-vgs, -vds, -vbs),
        }
    }

    /// The n-channel evaluation behind [`Self::drain_current`], in the
    /// forward frame: for `Vds >= 0` the forward current, for negative
    /// `Vds` the drain/source swap with negation. `kind` plays no part
    /// here; the PMOS mirror negates its inputs before calling this, and
    /// the series-resistance solve forces an n-channel copy here (see
    /// [`Self::with_series_resistance`]) so neither path double-mirrors.
    fn nmos_drain_current(&self, vgs: f64, vds: f64, vbs: f64) -> f64 {
        if vds >= 0.0 {
            self.forward_current(vgs, vds, vbs)
        } else {
            -self.forward_current(vgs - vds, -vds, vbs - vds)
        }
    }

    /// Small-signal terminal currents at the physical differences
    /// `(Vgs, Vds, Vbs)`.
    ///
    /// The derivatives are central finite differences of [`Self::drain_current`]
    /// with `h(v) = DERIVATIVE_RELATIVE_STEP * max(|v|, DERIVATIVE_STEP_FLOOR)`.
    /// For a PMOS card the mirror inside `drain_current` makes `id` the
    /// negated forward current while `gm`/`gds`/`gmb` keep the forward
    /// values: each derivative differentiates a negated current with
    /// respect to a negated bias, and the two signs cancel -- so these
    /// are already the physical derivatives `dId/dVg`, `dId/dVd`,
    /// `dId/dVb`, exactly as the Level-1 operating point returns them
    /// (`polarity * id` with the derivatives unnegated).
    pub fn terminal_currents(&self, vgs: f64, vds: f64, vbs: f64) -> MosCurrents {
        let id = self.drain_current(vgs, vds, vbs);
        let step = |v: f64| DERIVATIVE_RELATIVE_STEP * v.abs().max(DERIVATIVE_STEP_FLOOR);
        let (hg, hd, hb) = (step(vgs), step(vds), step(vbs));
        let gm = (self.drain_current(vgs + hg, vds, vbs) - self.drain_current(vgs - hg, vds, vbs))
            / (2.0 * hg);
        let gds = (self.drain_current(vgs, vds + hd, vbs) - self.drain_current(vgs, vds - hd, vbs))
            / (2.0 * hd);
        let gmb = (self.drain_current(vgs, vds, vbs + hb) - self.drain_current(vgs, vds, vbs - hb))
            / (2.0 * hb);
        MosCurrents { id, gm, gds, gmb }
    }

    /// Terminal charges (C) and capacitance matrix (F) at the physical
    /// differences `(Vgs, Vds, Vbs)`.
    ///
    /// This is the documented Level-1-style charge model (see
    /// [`MosfetModel::terminal_charges`]) evaluated with this subset's
    /// `Cox = eps_ox / TOXE`, its threshold (including DIBL and body
    /// effect, after any drain/source swap for `Vds < 0`), and its
    /// optional `CGSO`/`CGDO`/`CJ` parameters — not BSIM4's charge
    /// partitioning. The intrinsic charge is strong-inversion only, so it
    /// is zero below the subset threshold even though the subset conducts
    /// a smooth subthreshold current there. Width/length are the card's.
    ///
    /// For a PMOS card the forward charges are evaluated on the mirrored
    /// biases `(Vsg, Vsd, Vsb)` and every terminal charge is negated,
    /// replicating the Level-1 charge mirror (`physical_charges` in
    /// `icstudio-spice`): the capacitance matrix is returned unchanged,
    /// because mirroring both the charges and the voltages cancels
    /// (sign squared). Charge conservation `Qd+Qg+Qs+Qb = 0` therefore
    /// holds identically for both polarities, and a PMOS card's charges
    /// at physical `(-Vgs, -Vds, -Vbs)` are exactly the negated charges
    /// of the otherwise-equal NMOS card at `(Vgs, Vds, Vbs)`.
    pub fn terminal_charges(&self, vgs: f64, vds: f64, vbs: f64) -> MosfetCharges {
        let parameters = level1::ChargeParameters {
            cox: self.oxide_capacitance(),
            cgso: self.cgso,
            cgdo: self.cgdo,
            cj: self.cj,
            pb: self.pb,
            junction_length: self.junction_length,
        };
        let vth_of = |vds: f64, vbs: f64| self.threshold_voltage(vds, vbs);
        match self.kind {
            MosfetKind::Nmos => level1::terminal_charges_forward(
                vgs,
                vds,
                vbs,
                self.width,
                self.length,
                &parameters,
                &vth_of,
            ),
            MosfetKind::Pmos => {
                let forward = level1::terminal_charges_forward(
                    -vgs,
                    -vds,
                    -vbs,
                    self.width,
                    self.length,
                    &parameters,
                    &vth_of,
                );
                MosfetCharges {
                    qd: -forward.qd,
                    qg: -forward.qg,
                    qs: -forward.qs,
                    qb: -forward.qb,
                    capacitance: forward.capacitance,
                }
            }
        }
    }

    /// The forward-frame (Vds >= 0) drain current.
    fn forward_current(&self, vgs: f64, vds: f64, vbs: f64) -> f64 {
        debug_assert!(vds >= 0.0);
        let vt = self.thermal_voltage();
        let n = self.nfactor.max(1.0e-3);
        let two_n_vt = 2.0 * n * vt;
        let vth = self.threshold_voltage(vds, vbs);
        let vgsteff = two_n_vt * softplus((vgs - vth) / two_n_vt);
        if vgsteff <= 0.0 {
            return 0.0;
        }
        let intrinsic = self.intrinsic_current(vgsteff, vds);
        self.with_series_resistance(vgs, vds, vbs, intrinsic)
    }

    /// Drain-source voltage (V) at which the channel saturates, for the
    /// n-channel forward frame (`vds >= 0`, PMOS biases already mirrored).
    pub fn saturation_voltage(&self, vgs: f64, vds: f64, vbs: f64) -> f64 {
        let two_n_vt = 2.0 * self.nfactor.max(1.0e-3) * self.thermal_voltage();
        let vgsteff = two_n_vt * softplus((vgs - self.threshold_voltage(vds, vbs)) / two_n_vt);
        self.saturation_at(vgsteff, self.effective_mobility(vgsteff).max(1.0e-12))
    }

    fn saturation_at(&self, vgsteff: f64, mobility: f64) -> f64 {
        let esat_length = self.esat_length(mobility);
        (vgsteff * esat_length / (vgsteff + esat_length)).max(VDSAT_FLOOR)
    }

    /// Velocity-saturation field times channel length (V).
    fn esat_length(&self, mobility: f64) -> f64 {
        ((2.0 * self.vsat / mobility) * self.length).max(VDSAT_FLOOR)
    }

    /// Current of the intrinsic channel at a given effective overdrive and
    /// drain-source voltage (A): the drift expression with the effective
    /// mobility, velocity saturation, and channel-length modulation.
    fn intrinsic_current(&self, vgsteff: f64, vds: f64) -> f64 {
        let mobility = self.effective_mobility(vgsteff).max(1.0e-12);
        let beta = mobility * self.oxide_capacitance() * self.width / self.length;
        let esat_length = self.esat_length(mobility);
        let vdsat = self.saturation_at(vgsteff, mobility);
        let ratio = vds / vdsat;
        let shaping = if ratio >= 1.0 {
            1.0
        } else {
            ratio * (2.0 - ratio)
        };
        let saturation = 0.5 * beta * vgsteff * vgsteff / (1.0 + vgsteff / esat_length);
        saturation * shaping * (1.0 + self.lambda * vds)
    }

    /// Applies the series resistance to the intrinsic current by solving
    /// `Id = I_int(Vgs - Id RDS/2, Vds - Id RDS, Vbs - Id RDS/2)` by bisection.
    ///
    /// The bracket is `[0, I_int(Vgs, Vds, Vbs)]`: the intrinsic current falls
    /// as the internal biases fall, so the residual is monotone and the root
    /// is unique. `RDS = 0` returns the intrinsic current unchanged. The inner
    /// evaluation uses a copy of the card with `RDS = 0`, so the solve does
    /// not recurse.
    fn with_series_resistance(&self, vgs: f64, vds: f64, vbs: f64, intrinsic: f64) -> f64 {
        if self.rds <= 0.0 || intrinsic <= 0.0 {
            return intrinsic;
        }
        let resistance = self.rds;
        // Forced n-channel: this solve runs in the forward frame (the
        // PMOS mirror negated its inputs before `forward_current`), so a
        // PMOS copy would mirror a second time inside the residual. For
        // an NMOS card the forced copy is identical, bit for bit.
        let internal = Bsim4Subset {
            kind: MosfetKind::Nmos,
            rds: 0.0,
            ..*self
        };
        let residual = |current: f64| {
            internal.drain_current(
                vgs - 0.5 * current * resistance,
                vds - current * resistance,
                vbs - 0.5 * current * resistance,
            ) - current
        };
        let mut low = 0.0;
        let mut high = intrinsic;
        for _ in 0..80 {
            let middle = 0.5 * (low + high);
            if residual(middle) > 0.0 {
                low = middle;
            } else {
                high = middle;
            }
            if high - low <= 1.0e-15 * high.max(1.0e-30) {
                break;
            }
        }
        0.5 * (low + high)
    }
}

/// Numerically stable `ln(1 + exp(x))`.
fn softplus(x: f64) -> f64 {
    if x > 0.0 {
        x + (-x).exp().ln_1p()
    } else {
        x.exp().ln_1p()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64, relative: f64, label: &str) {
        let tolerance = relative * expected.abs().max(1e-12);
        assert!(
            (actual - expected).abs() <= tolerance,
            "{label}: expected {expected}, got {actual}"
        );
    }

    #[test]
    fn threshold_is_vth0_at_zero_bias() {
        let model = Bsim4Subset::default();
        close(
            model.threshold_voltage(0.0, 0.0),
            model.vth0,
            1e-12,
            "zero-bias threshold",
        );
    }

    #[test]
    fn subthreshold_slope_matches_nfactor_vt_ln10() {
        let model = Bsim4Subset::default();
        let vth = model.threshold_voltage(0.5, 0.0);
        // Two points deep in weak inversion, 100 mV apart.
        let low = model.drain_current(vth - 0.35, 0.5, 0.0);
        let high = model.drain_current(vth - 0.25, 0.5, 0.0);
        assert!(low > 0.0 && high > low);
        let swing = 0.1 / (high / low).log10();
        close(
            swing,
            model.subthreshold_swing(),
            0.02,
            "subthreshold swing",
        );
    }

    #[test]
    fn dibl_lowers_the_threshold_and_raises_weak_inversion_current() {
        let model = Bsim4Subset::default();
        let low_vds = model.threshold_voltage(0.05, 0.0);
        let high_vds = model.threshold_voltage(1.0, 0.0);
        assert!(
            high_vds < low_vds,
            "DIBL must lower Vth: {high_vds} vs {low_vds}"
        );
        close(low_vds - high_vds, model.eta0 * 0.95, 1e-12, "DIBL shift");
        let vgs = low_vds - 0.2;
        assert!(
            model.drain_current(vgs, 1.0, 0.0) > model.drain_current(vgs, 0.05, 0.0),
            "DIBL must raise the weak-inversion current"
        );
    }

    #[test]
    fn reverse_body_bias_raises_the_threshold() {
        let model = Bsim4Subset::default();
        let zero = model.threshold_voltage(0.0, 0.0);
        let reverse = model.threshold_voltage(0.0, -1.0);
        let forward = model.threshold_voltage(0.0, 0.3);
        assert!(reverse > zero, "reverse Vbs must raise Vth");
        assert!(forward < zero, "forward Vbs must lower Vth");
        let expected = model.vth0 + model.k1 * ((model.phi + 1.0).sqrt() - model.phi.sqrt());
        close(reverse, expected, 1e-12, "body effect");
    }

    #[test]
    fn drain_current_saturates_with_vds() {
        // Without CLM or DIBL the current is exactly flat in saturation.
        let model = Bsim4Subset {
            lambda: 0.0,
            eta0: 0.0,
            ..Bsim4Subset::default()
        };
        let id1 = model.drain_current(1.0, 1.0, 0.0);
        let id2 = model.drain_current(1.0, 2.0, 0.0);
        assert!(id1 > 0.0);
        close(id2, id1, 1e-12, "saturation without CLM");

        let with_clm = Bsim4Subset {
            eta0: 0.0,
            ..Bsim4Subset::default()
        };
        let currents = with_clm.terminal_currents(1.0, 2.0, 0.0);
        let id = with_clm.drain_current(1.0, 2.0, 0.0);
        close(
            currents.gds,
            with_clm.lambda * id / (1.0 + with_clm.lambda * 2.0),
            1e-4,
            "CLM output conductance",
        );
    }

    #[test]
    fn current_is_continuous_across_the_weak_strong_transition() {
        let model = Bsim4Subset::default();
        let vth = model.threshold_voltage(0.8, -0.1);
        let delta = 1.0e-9;
        let below = model.drain_current(vth - delta, 0.8, -0.1);
        let above = model.drain_current(vth + delta, 0.8, -0.1);
        let jump = (above - below).abs() / above.abs().max(below.abs());
        assert!(
            jump < 1e-6,
            "relative jump {jump} at the inversion transition"
        );
        // Continuity across every linear-to-saturation boundary on a sweep
        // (Vds = 0 is the swap boundary, where the current itself is zero and
        // a relative jump is undefined; it is covered by the symmetry test).
        for step in 1..=20 {
            let vds = step as f64 * 0.05;
            let below = model.drain_current(1.0, (vds - delta).max(0.0), 0.0);
            let above = model.drain_current(1.0, vds + delta, 0.0);
            let jump = (above - below).abs() / above.abs().max(below.abs()).max(1e-30);
            assert!(jump < 1e-6, "relative jump {jump} near Vds = {vds}");
        }
    }

    #[test]
    fn current_scales_with_width_over_length() {
        // In the square-law limit (VSAT = 0) Id is exactly proportional to W/L.
        let base = Bsim4Subset {
            vsat: 0.0,
            ..Bsim4Subset::default()
        };
        let narrow = Bsim4Subset {
            width: 2.0e-6,
            ..base
        };
        let short = Bsim4Subset {
            length: 5.0e-7,
            ..base
        };
        let reference = base.drain_current(0.8, 0.4, -0.2);
        close(
            narrow.drain_current(0.8, 0.4, -0.2),
            2.0 * reference,
            1e-12,
            "width scaling",
        );
        close(
            short.drain_current(0.8, 0.4, -0.2),
            2.0 * reference,
            1e-12,
            "length scaling",
        );
    }

    #[test]
    fn derivatives_match_an_independent_finite_difference() {
        let model = Bsim4Subset::default();
        let (vgs, vds, vbs) = (1.0, 0.8, -0.2);
        let currents = model.terminal_currents(vgs, vds, vbs);
        // A different, larger step exercises the same limit independently.
        let h = 1.0e-3;
        let gm = (model.drain_current(vgs + h, vds, vbs) - model.drain_current(vgs - h, vds, vbs))
            / (2.0 * h);
        let gds = (model.drain_current(vgs, vds + h, vbs) - model.drain_current(vgs, vds - h, vbs))
            / (2.0 * h);
        let gmb = (model.drain_current(vgs, vds, vbs + h) - model.drain_current(vgs, vds, vbs - h))
            / (2.0 * h);
        close(currents.gm, gm, 1e-4, "gm");
        close(currents.gds, gds, 1e-4, "gds");
        close(currents.gmb, gmb, 1e-4, "gmb");
        close(currents.id, model.drain_current(vgs, vds, vbs), 1e-12, "id");
    }

    #[test]
    fn terminal_charges_conserve_and_follow_the_subset_threshold() {
        // Defaults: overlaps/junction off, so below threshold every charge
        // is zero; above it the intrinsic Cox·W·L charge appears and the
        // four terminal charges still sum to zero.
        let model = Bsim4Subset::default();
        let vth = model.threshold_voltage(0.0, 0.0);
        let cutoff = model.terminal_charges(vth - 0.3, 0.0, 0.0);
        assert_eq!(
            (cutoff.qd, cutoff.qg, cutoff.qs, cutoff.qb),
            (0.0, 0.0, 0.0, 0.0),
            "strong-inversion charge only: {cutoff:?}"
        );
        let mut previous_qg = f64::NEG_INFINITY;
        for step in 0..=20 {
            let vgs = vth + step as f64 * 0.05;
            let charges = model.terminal_charges(vgs, 0.4, -0.1);
            let total = charges.qd + charges.qg + charges.qs + charges.qb;
            assert!(
                total.abs() <= 1e-12 * charges.qg.abs().max(1e-18),
                "charge not conserved at Vgs={vgs}: sum {total} ({charges:?})"
            );
            assert!(
                charges.qg >= previous_qg - 1e-30,
                "Qg monotone in Vgs at {vgs}: {} -> {}",
                previous_qg,
                charges.qg
            );
            previous_qg = charges.qg;
        }
        assert!(previous_qg > 0.0, "on device must carry gate charge");
        // Optional overlap/junction parameters add their charges.
        let dressed = Bsim4Subset {
            cgso: DEMO_CGSO,
            cgdo: DEMO_CGDO,
            cj: DEMO_CJ,
            ..model
        };
        dressed.validate().unwrap();
        let charges = dressed.terminal_charges(vth - 0.3, 0.5, -0.5);
        assert!(charges.qb != 0.0, "junction charge under reverse bias");
        let total = charges.qd + charges.qg + charges.qs + charges.qb;
        assert!(total.abs() <= 1e-12 * charges.qg.abs().max(1e-18));
    }

    #[test]
    fn negative_vds_is_symmetric() {
        let model = Bsim4Subset::default();
        let forward = model.drain_current(1.0, 0.4, -0.1);
        let reversed = model.drain_current(1.0, -0.4, -0.1);
        let swapped = model.drain_current(1.4, 0.4, 0.3);
        close(reversed, -swapped, 1e-12, "drain/source swap");
        assert!(forward > 0.0);
    }

    #[test]
    fn pmos_mirror_is_exact_negation_of_nmos() {
        // Same card except `kind`, dressed so every term participates:
        // series resistance (the PMOS residual must not double-mirror),
        // overlaps and junctions (charge mirror), DIBL/body/CLM active.
        let nmos = Bsim4Subset {
            rds: 25.0,
            cgso: DEMO_CGSO,
            cgdo: DEMO_CGDO,
            cj: DEMO_CJ,
            ..Bsim4Subset::default()
        };
        assert_eq!(nmos.kind, MosfetKind::Nmos);
        let pmos = Bsim4Subset {
            kind: MosfetKind::Pmos,
            ..nmos
        };
        pmos.validate().unwrap();
        for (vgs, vds, vbs) in [
            (1.2, 0.9, 0.0),
            (0.9, 0.3, -0.4),
            (0.2, 1.5, -0.2),
            (1.4, -0.5, -0.5),
            (0.0, 0.0, 0.0),
        ] {
            let n = nmos.terminal_currents(vgs, vds, vbs);
            let p = pmos.terminal_currents(-vgs, -vds, -vbs);
            // Sign flips are exact in IEEE-754 and the derivative steps
            // depend only on magnitudes, so the mirror is bit-exact:
            // id negated, gm/gds/gmb (double negation) unchanged.
            assert_eq!(p.id, -n.id, "id mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(p.gm, n.gm, "gm mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(p.gds, n.gds, "gds mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(p.gmb, n.gmb, "gmb mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(
                n.gm.signum(),
                p.gm.signum(),
                "gm sign at ({vgs}, {vds}, {vbs})"
            );

            let nc = nmos.terminal_charges(vgs, vds, vbs);
            let pc = pmos.terminal_charges(-vgs, -vds, -vbs);
            assert_eq!(pc.qd, -nc.qd, "qd mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(pc.qg, -nc.qg, "qg mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(pc.qs, -nc.qs, "qs mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(pc.qb, -nc.qb, "qb mirror at ({vgs}, {vds}, {vbs})");
            assert_eq!(pc.capacitance, nc.capacitance, "capacitance mirror");
            let total = pc.qd + pc.qg + pc.qs + pc.qb;
            assert!(
                total.abs() <= 1e-12 * pc.qg.abs().max(1e-18),
                "PMOS charge not conserved at ({vgs}, {vds}, {vbs}): {total} ({pc:?})"
            );
        }
        // The historical NMOS evaluation is untouched by the mirror.
        let plain = Bsim4Subset::default();
        assert_eq!(plain.kind, MosfetKind::Nmos);
        assert!(plain.drain_current(1.0, 0.4, -0.1) > 0.0);
    }

    #[test]
    fn flicker_override_defaults_and_validation() {
        let plain = Bsim4Subset::default();
        assert_eq!(plain.flicker_kf, None);
        assert_eq!(plain.flicker_af, None);
        plain.validate().unwrap();
        let off = Bsim4Subset {
            flicker_kf: Some(0.0),
            flicker_af: Some(-1.0),
            ..plain
        };
        off.validate().unwrap();
        let error = Bsim4Subset {
            flicker_kf: Some(-1.0),
            ..plain
        }
        .validate()
        .unwrap_err();
        assert!(
            error.0.contains("KF must be finite and non-negative"),
            "{error}"
        );
        for bad in [
            Bsim4Subset {
                flicker_kf: Some(f64::NAN),
                ..plain
            },
            Bsim4Subset {
                flicker_af: Some(f64::INFINITY),
                ..plain
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn binning_defaults_are_inert_and_nonzero_names_first_coefficient() {
        let plain = Bsim4Subset::default();
        assert_eq!(plain.binunit, None);
        assert_eq!(
            (
                plain.lmin, plain.lmax, plain.wmin, plain.wmax, plain.pmin, plain.pmax
            ),
            (None, None, None, None, None, None)
        );
        assert_eq!(plain.binning_refusal(), None);
        plain.validate().unwrap();

        // A declared range/unit with every coefficient zero is inert:
        // the evaluation is bit-identical to the default card.
        let declared = Bsim4Subset {
            binunit: Some(2.0),
            lmin: Some(8.0e-6),
            lmax: Some(2.02e-5),
            wmin: Some(7.0e-6),
            wmax: Some(1.01e-3),
            ..plain
        };
        declared.validate().unwrap();
        assert_eq!(declared.binning_refusal(), None);
        assert_eq!(
            declared.drain_current(1.0, 0.8, -0.1),
            plain.drain_current(1.0, 0.8, -0.1)
        );
        assert_eq!(
            declared.terminal_charges(1.0, 0.8, -0.1),
            plain.terminal_charges(1.0, 0.8, -0.1)
        );

        // Nonzero coefficients are stored (validate passes) and named
        // in documented family order, first nonzero wins.
        let binned = Bsim4Subset {
            wvth0: 1.0e-7,
            lvth0: -2.0e-7,
            pu0: 3.0e-14,
            ..plain
        };
        binned.validate().unwrap();
        assert_eq!(binned.binning_refusal(), Some(("LVTH0", -2.0e-7)));
        let u0_only = Bsim4Subset {
            pu0: 3.0e-14,
            ..plain
        };
        assert_eq!(u0_only.binning_refusal(), Some(("PU0", 3.0e-14)));

        // Declaration validation names the offending parameter.
        for (card, name) in [
            (
                Bsim4Subset {
                    binunit: Some(3.0),
                    ..plain
                },
                "BINUNIT",
            ),
            (
                Bsim4Subset {
                    lmin: Some(-1.0e-6),
                    ..plain
                },
                "LMIN",
            ),
            (
                Bsim4Subset {
                    lmin: Some(2.0e-5),
                    lmax: Some(8.0e-6),
                    ..plain
                },
                "LMIN",
            ),
            (
                Bsim4Subset {
                    lk1: f64::NAN,
                    ..plain
                },
                "LK1",
            ),
        ] {
            let error = card.validate().unwrap_err();
            assert!(error.0.contains(name), "{name}: {error}");
        }
    }
}
