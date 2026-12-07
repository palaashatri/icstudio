//! Reliability and aging: hot-carrier injection (HCI) and bias-temperature
//! instability (BTI) stress degradation.
//!
//! Both mechanisms shift the threshold voltage by an empirical power law in
//! stress time:
//!
//! - HCI: `dVth = C * (Ids / W)^m * exp(-Ea / (kB T)) * t^n`
//! - BTI: `dVth = A * |Vgs - Vth|^gamma * exp(-Ea / (kB T)) * t^n * (1 - r)`
//!
//! where `A` is the NBTI coefficient for a PMOS device and the PBTI
//! coefficient for an NMOS device.
//!
//! Units: `dVth` is in volts, `Ids` in amperes, `W` in metres, `T` in kelvin,
//! `t` in seconds, `Ea` in electronvolts with `kB = ` [`BOLTZMANN_EV_PER_K`].
//! The HCI coefficient `C` therefore carries `V * (m/A)^m * s^-n` and each BTI
//! coefficient `V * V^-gamma * s^-n`.
//!
//! The default models are generic reference values that exercise the
//! machinery; they are not foundry data. A real flow must supply qualified
//! reliability parameters (the constitution forbids fabricating them).
//!
//! # Mission profiles
//!
//! A profile is a sequence of `(time_s, temperature_k, vgs, vds)` segments
//! where `time_s` is the cumulative end time: the first segment starts at
//! zero and segment `i` covers `(time_s[i-1], time_s[i]]`. Because the two
//! mechanisms have different time exponents, damage is accumulated per
//! mechanism with the power-law superposition
//!
//! `t_eff = (D / A)^(1/n)`, `D += A * ((t_eff + dt)^n - t_eff^n)`
//!
//! (`D` accumulated damage in volts, `A` the current rate factor in
//! `V/s^n`). For a constant profile every step reproduces the closed form
//! `D = A * t^n` exactly (up to floating-point rounding), and a more severe
//! segment never lowers the accumulated damage.
//!
//! # Bounded approximations
//!
//! - the generic engine has no device model: the HCI drain current of a
//!   stress point without an explicit current is the documented reference
//!   `Ids = vds * `[`REFERENCE_CHANNEL_CONDUCTANCE_S`], and the BTI
//!   threshold is [`DEFAULT_THRESHOLD_V`] unless the caller supplies one;
//! - BTI uses the stress-phase recovery factor `(1 - r)` only: no recovery
//!   during the idle phases of a mission profile is modelled, which is
//!   conservative;
//! - the first mechanism to reach the threshold limit sets the lifetime, so
//!   the two mechanisms are not solved as one coupled differential system;
//! - coupling from EM/IR maps each solved branch to one device and takes the
//!   thermal temperature at the branch midpoint (or the thermal maximum when
//!   the branch lies outside the thermal grid).

use crate::PexError;
use crate::emir::{BOLTZMANN_EV_PER_K, EmirResult};
use crate::thermal::ThermalResult;

/// Reference channel conductance used to derive a drain current from a bias
/// when a stress point carries no explicit current, in siemens
/// (`Ids = vds * G`).
///
/// A 1.8 V bias then drives 1.8 mA, so a 1 um-wide device sees a drain
/// current density of 1800 A/m. This is a documented bounded reference, not a
/// device model.
pub const REFERENCE_CHANNEL_CONDUCTANCE_S: f64 = 1.0e-3;

/// Gate overdrive threshold in volts used by BTI when the caller supplies
/// none: [`ReliabilityParameters`] carries no device threshold, only the
/// failure limit.
pub const DEFAULT_THRESHOLD_V: f64 = 0.5;

/// One device of a stress set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// NMOS: BTI uses the PBTI coefficient.
    Nmos,
    /// PMOS: BTI uses the NBTI coefficient.
    Pmos,
}

impl DeviceKind {
    /// Stable lowercase name.
    pub fn name(&self) -> &'static str {
        match self {
            DeviceKind::Nmos => "nmos",
            DeviceKind::Pmos => "pmos",
        }
    }
}

/// Hot-carrier injection model: `dVth = C (Ids/W)^m exp(-Ea/(kB T)) t^n`.
///
/// Defaults: `C = 1.0`, `m = 2.0`, `Ea = 0.5 eV`, `n = 0.5` (generic
/// reference values, not foundry data).
#[derive(Debug, Clone, PartialEq)]
pub struct HciModel {
    /// Coefficient `C` in `V * (m/A)^m * s^-n`, finite and positive.
    pub coefficient: f64,
    /// Current exponent `m`, finite and positive.
    pub current_exponent_m: f64,
    /// Activation energy `Ea` in electronvolts, finite and non-negative.
    pub activation_ev: f64,
    /// Time exponent `n`, finite and positive (the lifetime needs `1/n`).
    pub time_exponent_n: f64,
}

impl Default for HciModel {
    fn default() -> Self {
        HciModel {
            coefficient: 1.0,
            current_exponent_m: 2.0,
            activation_ev: 0.5,
            time_exponent_n: 0.5,
        }
    }
}

impl HciModel {
    /// Checks every model parameter is finite and in range.
    pub fn validate(&self) -> Result<(), PexError> {
        positive("HCI coefficient", self.coefficient)?;
        positive("HCI current exponent", self.current_exponent_m)?;
        non_negative("HCI activation energy", self.activation_ev)?;
        positive("HCI time exponent", self.time_exponent_n)?;
        Ok(())
    }

    /// Rate factor `A` in `V/s^n`: everything multiplying `t^n`.
    pub fn rate(
        &self,
        drain_current_a: f64,
        width_m: f64,
        temperature_k: f64,
    ) -> Result<f64, PexError> {
        self.validate()?;
        non_negative("drain current", drain_current_a)?;
        positive("device width", width_m)?;
        positive("temperature", temperature_k)?;
        let current_density = drain_current_a / width_m;
        Ok(self.coefficient
            * current_density.powf(self.current_exponent_m)
            * arrhenius(self.activation_ev, temperature_k))
    }

    /// `dVth` in volts after `time_s` seconds.
    pub fn delta_vth(
        &self,
        drain_current_a: f64,
        width_m: f64,
        temperature_k: f64,
        time_s: f64,
    ) -> Result<f64, PexError> {
        non_negative("stress time", time_s)?;
        let rate = self.rate(drain_current_a, width_m, temperature_k)?;
        Ok(rate * time_s.powf(self.time_exponent_n))
    }
}

/// Bias-temperature instability model:
/// `dVth = A |Vgs - Vth|^gamma exp(-Ea/(kB T)) t^n (1 - recovery)`.
///
/// Defaults: NBTI coefficient `1e-3`, PBTI coefficient `5e-4`,
/// `gamma = 2.0`, `Ea = 0.1 eV`, `n = 0.25`, recovery `0.5` (generic
/// reference values, not foundry data).
#[derive(Debug, Clone, PartialEq)]
pub struct BtiModel {
    /// NBTI coefficient for PMOS devices, finite and positive.
    pub coefficient_nbti: f64,
    /// PBTI coefficient for NMOS devices, finite and positive.
    pub coefficient_pbti: f64,
    /// Voltage exponent `gamma`, finite and positive.
    pub voltage_exponent_gamma: f64,
    /// Activation energy `Ea` in electronvolts, finite and non-negative.
    pub activation_ev: f64,
    /// Time exponent `n`, finite and positive.
    pub time_exponent_n: f64,
    /// Recovered fraction `r` in `[0, 1)`; the stress damage keeps `1 - r`.
    pub recovery_fraction: f64,
}

impl Default for BtiModel {
    fn default() -> Self {
        BtiModel {
            coefficient_nbti: 1.0e-3,
            coefficient_pbti: 5.0e-4,
            voltage_exponent_gamma: 2.0,
            activation_ev: 0.1,
            time_exponent_n: 0.25,
            recovery_fraction: 0.5,
        }
    }
}

impl BtiModel {
    /// Checks every model parameter is finite and in range.
    pub fn validate(&self) -> Result<(), PexError> {
        positive("NBTI coefficient", self.coefficient_nbti)?;
        positive("PBTI coefficient", self.coefficient_pbti)?;
        positive("BTI voltage exponent", self.voltage_exponent_gamma)?;
        non_negative("BTI activation energy", self.activation_ev)?;
        positive("BTI time exponent", self.time_exponent_n)?;
        if !self.recovery_fraction.is_finite()
            || self.recovery_fraction < 0.0
            || self.recovery_fraction >= 1.0
        {
            return Err(PexError(format!(
                "BTI recovery fraction must be finite and in [0, 1), found {}",
                self.recovery_fraction
            )));
        }
        Ok(())
    }

    /// Coefficient of `kind`.
    pub fn coefficient(&self, kind: DeviceKind) -> f64 {
        match kind {
            DeviceKind::Nmos => self.coefficient_pbti,
            DeviceKind::Pmos => self.coefficient_nbti,
        }
    }

    /// Rate factor `A` in `V/s^n` for one device.
    pub fn rate(
        &self,
        kind: DeviceKind,
        gate_voltage_v: f64,
        threshold_v: f64,
        temperature_k: f64,
    ) -> Result<f64, PexError> {
        self.validate()?;
        finite("gate voltage", gate_voltage_v)?;
        finite("threshold voltage", threshold_v)?;
        positive("temperature", temperature_k)?;
        let overdrive = (gate_voltage_v - threshold_v).abs();
        Ok(self.coefficient(kind)
            * overdrive.powf(self.voltage_exponent_gamma)
            * arrhenius(self.activation_ev, temperature_k)
            * (1.0 - self.recovery_fraction))
    }

    /// `dVth` in volts after `time_s` seconds.
    pub fn delta_vth(
        &self,
        kind: DeviceKind,
        gate_voltage_v: f64,
        threshold_v: f64,
        temperature_k: f64,
        time_s: f64,
    ) -> Result<f64, PexError> {
        non_negative("stress time", time_s)?;
        let rate = self.rate(kind, gate_voltage_v, threshold_v, temperature_k)?;
        Ok(rate * time_s.powf(self.time_exponent_n))
    }
}

/// One stress point of the single-device convenience path.
///
/// `temperature_k`, `vgs_v`, `vds_v`, `device_width_m`, `stress_time_s`, and
/// `vth_limit_mv` describe the device; the HCI drain current is the reference
/// `vds * G` (see [`REFERENCE_CHANNEL_CONDUCTANCE_S`]) and BTI is evaluated
/// for an NMOS device with threshold [`DEFAULT_THRESHOLD_V`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReliabilityParameters {
    /// Stress temperature in kelvin, finite and positive.
    pub temperature_k: f64,
    /// Gate voltage in volts, finite.
    pub vgs_v: f64,
    /// Drain voltage in volts, finite and non-negative.
    pub vds_v: f64,
    /// Stress time in seconds, finite and non-negative.
    pub stress_time_s: f64,
    /// Device width in metres, finite and positive.
    pub device_width_m: f64,
    /// Threshold-voltage shift that defines failure, in millivolts,
    /// finite and positive.
    pub vth_limit_mv: f64,
}

impl Default for ReliabilityParameters {
    fn default() -> Self {
        ReliabilityParameters {
            temperature_k: 300.15,
            vgs_v: 1.8,
            vds_v: 1.8,
            stress_time_s: 3600.0,
            device_width_m: 1.0e-6,
            vth_limit_mv: 50.0,
        }
    }
}

impl ReliabilityParameters {
    /// Checks every parameter is finite and in range.
    pub fn validate(&self) -> Result<(), PexError> {
        positive("temperature", self.temperature_k)?;
        finite("gate voltage", self.vgs_v)?;
        non_negative("drain voltage", self.vds_v)?;
        non_negative("stress time", self.stress_time_s)?;
        positive("device width", self.device_width_m)?;
        positive("threshold-voltage limit", self.vth_limit_mv)?;
        Ok(())
    }

    /// Reference drain current of this bias, in amperes: `vds * G`.
    pub fn drain_current_a(&self) -> f64 {
        self.vds_v * REFERENCE_CHANNEL_CONDUCTANCE_S
    }
}

/// One device under stress.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceStress {
    /// Stable device name (non-empty).
    pub name: String,
    /// NMOS or PMOS.
    pub kind: DeviceKind,
    /// Gate voltage in volts, finite.
    pub vgs: f64,
    /// Drain voltage in volts, finite and non-negative.
    pub vds: f64,
    /// Device width in metres, finite and positive.
    pub width_m: f64,
    /// Device temperature in kelvin, finite and positive.
    pub temperature_k: f64,
    /// Drain current in amperes when known (from EM/IR); `None` falls back to
    /// the documented reference `vds * G`.
    pub current_a: Option<f64>,
}

impl DeviceStress {
    /// Stress point without an explicit drain current; the reference current
    /// convention applies.
    pub fn new(
        name: impl Into<String>,
        kind: DeviceKind,
        vgs: f64,
        vds: f64,
        width_m: f64,
        temperature_k: f64,
    ) -> Self {
        DeviceStress {
            name: name.into(),
            kind,
            vgs,
            vds,
            width_m,
            temperature_k,
            current_a: None,
        }
    }

    /// The same stress point with an explicit drain current.
    pub fn with_current(mut self, current_a: f64) -> Self {
        self.current_a = Some(current_a);
        self
    }

    /// Drain current used by HCI: the explicit value, or `vds * G`.
    pub fn drain_current_a(&self) -> f64 {
        self.current_a
            .unwrap_or(self.vds * REFERENCE_CHANNEL_CONDUCTANCE_S)
    }

    /// Checks the name, biases, width, temperature, and optional current.
    pub fn validate(&self) -> Result<(), PexError> {
        if self.name.is_empty() {
            return Err(PexError("device stress needs a name".to_string()));
        }
        finite("gate voltage", self.vgs)?;
        non_negative("drain voltage", self.vds)?;
        positive("device width", self.width_m)?;
        positive("temperature", self.temperature_k)?;
        if let Some(current) = self.current_a {
            non_negative("drain current", current)?;
        }
        Ok(())
    }
}

/// Per-device aging report; every `_mv` field is a threshold-voltage shift in
/// millivolts and `lifetime_s` is the time to reach the limit in seconds
/// (`infinity` when no mechanism ages the device). For a single stress point
/// that is the closed-form lifetime from zero; for an integrated mission
/// profile it is the remaining time at the final segment's rate.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceReport {
    /// Device name.
    pub name: String,
    /// HCI contribution in millivolts.
    pub delta_vth_hci_mv: f64,
    /// BTI contribution in millivolts.
    pub delta_vth_bti_mv: f64,
    /// Sum of both contributions in millivolts.
    pub delta_vth_total_mv: f64,
    /// Time to reach the threshold limit under the current stress, in
    /// seconds (the earlier of the two mechanisms).
    pub lifetime_s: f64,
}

impl DeviceReport {
    /// Stable JSON rendering; a non-finite lifetime is `null`.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"name\":{},\"deltaVthHciMv\":{},\"deltaVthBtiMv\":{},\
\"deltaVthTotalMv\":{},\"lifetimeS\":{}}}",
            json_string(&self.name),
            self.delta_vth_hci_mv,
            self.delta_vth_bti_mv,
            self.delta_vth_total_mv,
            finite_json(self.lifetime_s)
        )
    }
}

/// Result of one reliability solve over a device set.
#[derive(Debug, Clone, PartialEq)]
pub struct ReliabilityResult {
    /// One report per device, in input order.
    pub devices: Vec<DeviceReport>,
    /// Name of the device with the shortest lifetime (ties: first name in
    /// sorted order); `None` without devices.
    pub worst_device: Option<String>,
    /// Shortest device lifetime in seconds (`infinity` without devices).
    pub worst_lifetime_s: f64,
    /// Hottest device temperature in kelvin (zero without devices).
    pub max_temperature_k: f64,
}

impl ReliabilityResult {
    /// Aggregates reports: the device with the shortest lifetime (ties: first
    /// name in sorted order) and the given maximum temperature.
    pub fn from_reports(devices: Vec<DeviceReport>, max_temperature_k: f64) -> Self {
        let worst = devices
            .iter()
            .min_by(|a, b| {
                a.lifetime_s
                    .total_cmp(&b.lifetime_s)
                    .then_with(|| a.name.cmp(&b.name))
            })
            .map(|report| (report.name.clone(), report.lifetime_s));
        ReliabilityResult {
            worst_device: worst.as_ref().map(|(name, _)| name.clone()),
            worst_lifetime_s: worst.map(|(_, lifetime)| lifetime).unwrap_or(f64::INFINITY),
            max_temperature_k,
            devices,
        }
    }

    /// Stable JSON rendering of the full result; non-finite lifetimes are
    /// `null`.
    pub fn to_json(&self) -> String {
        let devices = self
            .devices
            .iter()
            .map(DeviceReport::to_json)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"devices\":[{}],\"worstDevice\":{},\"worstLifetimeS\":{},\
\"maxTemperatureK\":{}}}",
            devices,
            match &self.worst_device {
                Some(name) => json_string(name),
                None => "null".to_string(),
            },
            finite_json(self.worst_lifetime_s),
            self.max_temperature_k
        )
    }
}

/// HCI and BTI models plus the threshold used by BTI.
#[derive(Debug, Clone, PartialEq)]
pub struct ReliabilitySolver {
    /// Hot-carrier model.
    pub hci: HciModel,
    /// Bias-temperature model.
    pub bti: BtiModel,
    /// Threshold voltage in volts entering BTI's `|Vgs - Vth|`; finite and
    /// non-negative.
    pub threshold_v: f64,
}

impl Default for ReliabilitySolver {
    fn default() -> Self {
        ReliabilitySolver {
            hci: HciModel::default(),
            bti: BtiModel::default(),
            threshold_v: DEFAULT_THRESHOLD_V,
        }
    }
}

impl ReliabilitySolver {
    /// Solver with the given models and the default threshold.
    pub fn new(hci: HciModel, bti: BtiModel) -> Self {
        ReliabilitySolver {
            hci,
            bti,
            threshold_v: DEFAULT_THRESHOLD_V,
        }
    }

    /// Checks the models and the threshold.
    pub fn validate(&self) -> Result<(), PexError> {
        self.hci.validate()?;
        self.bti.validate()?;
        non_negative("BTI threshold voltage", self.threshold_v)?;
        Ok(())
    }

    /// HCI rate factor of one stress point, in `V/s^n`.
    pub fn hci_rate(&self, stress: &DeviceStress) -> Result<f64, PexError> {
        self.hci.rate(
            stress.drain_current_a(),
            stress.width_m,
            stress.temperature_k,
        )
    }

    /// BTI rate factor of one stress point, in `V/s^n`.
    pub fn bti_rate(&self, stress: &DeviceStress) -> Result<f64, PexError> {
        self.bti.rate(
            stress.kind,
            stress.vgs,
            self.threshold_v,
            stress.temperature_k,
        )
    }

    /// Degrades one device for `time_s` and reports the shift against
    /// `vth_limit_mv`.
    pub fn degrade(
        &self,
        stress: &DeviceStress,
        time_s: f64,
        vth_limit_mv: f64,
    ) -> Result<DeviceReport, PexError> {
        self.validate()?;
        stress.validate()?;
        non_negative("stress time", time_s)?;
        positive("threshold-voltage limit", vth_limit_mv)?;
        let hci_rate = self.hci_rate(stress)?;
        let bti_rate = self.bti_rate(stress)?;
        Ok(report_of(
            stress.name.clone(),
            hci_rate,
            self.hci.time_exponent_n,
            bti_rate,
            self.bti.time_exponent_n,
            time_s,
            vth_limit_mv,
        ))
    }

    /// Degrades every stress point and aggregates the worst case.
    pub fn solve(
        &self,
        stresses: &[DeviceStress],
        time_s: f64,
        vth_limit_mv: f64,
    ) -> Result<ReliabilityResult, PexError> {
        let mut reports = Vec::with_capacity(stresses.len());
        for stress in stresses {
            reports.push(self.degrade(stress, time_s, vth_limit_mv)?);
        }
        Ok(result_of(reports, stresses.iter().map(|s| s.temperature_k)))
    }

    /// Single-point evaluation of [`ReliabilityParameters`] (NMOS, reference
    /// current, default threshold).
    pub fn evaluate(&self, params: &ReliabilityParameters) -> Result<DeviceReport, PexError> {
        params.validate()?;
        let stress = DeviceStress::new(
            "device",
            DeviceKind::Nmos,
            params.vgs_v,
            params.vds_v,
            params.device_width_m,
            params.temperature_k,
        );
        self.degrade(&stress, params.stress_time_s, params.vth_limit_mv)
    }

    /// Integrates a mission profile for one device.
    ///
    /// `profile` entries are `(time_s, temperature_k, vgs, vds)` with
    /// strictly increasing positive cumulative end times; `device` supplies
    /// the name, kind, and width; `params` supplies the threshold limit (and
    /// is validated as a whole). The profile sets temperature and bias of
    /// every segment, so the device's own bias and current are not used.
    pub fn integrate_profile_for_device(
        &self,
        profile: &[(f64, f64, f64, f64)],
        device: &DeviceStress,
        params: &ReliabilityParameters,
    ) -> Result<DeviceReport, PexError> {
        self.validate()?;
        device.validate()?;
        params.validate()?;
        if profile.is_empty() {
            return Err(PexError(
                "mission profile needs at least one segment".to_string(),
            ));
        }
        let width = device.width_m;
        let mut hci_segments = Vec::with_capacity(profile.len());
        let mut bti_segments = Vec::with_capacity(profile.len());
        let mut previous = 0.0;
        for (index, (time_s, temperature_k, vgs, vds)) in profile.iter().enumerate() {
            if !time_s.is_finite() || *time_s <= previous {
                return Err(PexError(format!(
                    "profile[{index}]: time must be finite and strictly increasing, \
                     found {time_s} after {previous}"
                )));
            }
            positive(&format!("profile[{index}]: temperature"), *temperature_k)?;
            finite(&format!("profile[{index}]: gate voltage"), *vgs)?;
            non_negative(&format!("profile[{index}]: drain voltage"), *vds)?;
            let duration = time_s - previous;
            previous = *time_s;
            let current = vds * REFERENCE_CHANNEL_CONDUCTANCE_S;
            hci_segments.push((duration, self.hci.rate(current, width, *temperature_k)?));
            bti_segments.push((
                duration,
                self.bti
                    .rate(device.kind, *vgs, self.threshold_v, *temperature_k)?,
            ));
        }
        let hci_damage = power_law_accumulate(&hci_segments, self.hci.time_exponent_n);
        let bti_damage = power_law_accumulate(&bti_segments, self.bti.time_exponent_n);
        let hci_rate = hci_segments.last().map(|(_, rate)| *rate).unwrap_or(0.0);
        let bti_rate = bti_segments.last().map(|(_, rate)| *rate).unwrap_or(0.0);
        let limit_v = params.vth_limit_mv * 1e-3;
        let lifetime =
            remaining_lifetime(limit_v, hci_damage, hci_rate, self.hci.time_exponent_n).min(
                remaining_lifetime(limit_v, bti_damage, bti_rate, self.bti.time_exponent_n),
            );
        Ok(DeviceReport {
            name: device.name.clone(),
            delta_vth_hci_mv: 1e3 * hci_damage,
            delta_vth_bti_mv: 1e3 * bti_damage,
            delta_vth_total_mv: 1e3 * (hci_damage + bti_damage),
            lifetime_s: lifetime,
        })
    }

    /// Integrates a mission profile as one NMOS device named `profile`.
    ///
    /// The profile defines the time horizon, so
    /// [`ReliabilityParameters::stress_time_s`] is not used here; width and
    /// threshold limit come from `params`.
    pub fn integrate_profile(
        &self,
        profile: &[(f64, f64, f64, f64)],
        params: &ReliabilityParameters,
    ) -> Result<ReliabilityResult, PexError> {
        params.validate()?;
        let device = DeviceStress::new(
            "profile",
            DeviceKind::Nmos,
            params.vgs_v,
            params.vds_v,
            params.device_width_m,
            params.temperature_k,
        );
        let report = self.integrate_profile_for_device(profile, &device, params)?;
        let temperatures = profile.iter().map(|segment| segment.1);
        Ok(result_of(vec![report], temperatures))
    }
}

/// Maps every solved EM/IR branch to one device stress at a uniform
/// temperature.
///
/// - name: `<net>:<from>-<to>` with the local branch node indices;
/// - kind: NMOS (the layout model carries no device recognition);
/// - `vgs = vds = |I| * R`, the branch voltage drop (EM/IR carries no gate
///   bias);
/// - width: the branch conductor width;
/// - drain current: `|I|`.
pub fn from_emir(emir: &EmirResult, temperature_k: f64) -> Result<Vec<DeviceStress>, PexError> {
    positive("temperature", temperature_k)?;
    let mut stresses = Vec::with_capacity(emir.branches.len());
    for branch in &emir.branches {
        stresses.push(branch_stress(emir, branch, temperature_k));
    }
    for stress in &stresses {
        stress.validate()?;
    }
    Ok(stresses)
}

/// Maps every solved EM/IR branch to one device stress whose temperature is
/// the thermal field at the branch midpoint (maximum over the vertical grid
/// of that column), falling back to [`ThermalResult::max_temperature`] when
/// the branch lies outside the thermal grid.
///
/// Every other field follows [`from_emir`].
pub fn from_thermal_and_emir(thermal: &ThermalResult, emir: &EmirResult) -> Vec<DeviceStress> {
    emir.branches
        .iter()
        .map(|branch| {
            let from = &emir.nodes[branch.from];
            let to = &emir.nodes[branch.to];
            let x = ((i128::from(from.x) + i128::from(to.x)) / 2) as i64;
            let y = ((i128::from(from.y) + i128::from(to.y)) / 2) as i64;
            let temperature = temperature_at(thermal, x, y);
            branch_stress(emir, branch, temperature)
        })
        .collect()
}

/// Temperature at one layout point: the maximum over z of the containing
/// grid column, or the field maximum outside the grid.
pub fn temperature_at(thermal: &ThermalResult, x: i64, y: i64) -> f64 {
    let grid = &thermal.grid;
    let (Some(&first_x), Some(&last_x)) = (grid.xs.first(), grid.xs.last()) else {
        return thermal.max_temperature;
    };
    let (Some(&first_y), Some(&last_y)) = (grid.ys.first(), grid.ys.last()) else {
        return thermal.max_temperature;
    };
    if x < first_x || x > last_x || y < first_y || y > last_y {
        return thermal.max_temperature;
    }
    let i = grid
        .xs
        .partition_point(|line| *line <= x)
        .saturating_sub(1)
        .min(grid.nx() - 1);
    let j = grid
        .ys
        .partition_point(|line| *line <= y)
        .saturating_sub(1)
        .min(grid.ny() - 1);
    (0..grid.nz())
        .map(|k| thermal.temperatures[grid.index(i, j, k)])
        .fold(f64::NEG_INFINITY, f64::max)
}

fn branch_stress(
    emir: &EmirResult,
    branch: &crate::emir::Branch,
    temperature_k: f64,
) -> DeviceStress {
    let drop = (branch.current_a * branch.resistance).abs();
    DeviceStress {
        name: format!("{}:{}-{}", emir.net, branch.from, branch.to),
        kind: DeviceKind::Nmos,
        vgs: drop,
        vds: drop,
        width_m: branch.width_m,
        temperature_k,
        current_a: Some(branch.current_a.abs()),
    }
}

/// One report from rate factors: `hci_rate`/`n_hci` and `bti_rate`/`n_bti`.
fn report_of(
    name: String,
    hci_rate: f64,
    hci_n: f64,
    bti_rate: f64,
    bti_n: f64,
    time_s: f64,
    vth_limit_mv: f64,
) -> DeviceReport {
    let hci = hci_rate * time_s.powf(hci_n);
    let bti = bti_rate * time_s.powf(bti_n);
    let limit_v = vth_limit_mv * 1e-3;
    DeviceReport {
        name,
        delta_vth_hci_mv: 1e3 * hci,
        delta_vth_bti_mv: 1e3 * bti,
        delta_vth_total_mv: 1e3 * (hci + bti),
        lifetime_s: mechanism_lifetime(limit_v, hci_rate, hci_n)
            .min(mechanism_lifetime(limit_v, bti_rate, bti_n)),
    }
}

/// Time in seconds for `rate * t^n` to reach `limit_v`.
fn mechanism_lifetime(limit_v: f64, rate: f64, n: f64) -> f64 {
    if rate <= 0.0 || !rate.is_finite() {
        f64::INFINITY
    } else {
        (limit_v / rate).powf(1.0 / n)
    }
}

/// Remaining time after `damage_v` accumulated at the final `rate`.
fn remaining_lifetime(limit_v: f64, damage_v: f64, rate: f64, n: f64) -> f64 {
    if damage_v >= limit_v {
        return 0.0;
    }
    if rate <= 0.0 || !rate.is_finite() {
        return f64::INFINITY;
    }
    let effective = if damage_v > 0.0 {
        (damage_v / rate).powf(1.0 / n)
    } else {
        0.0
    };
    ((limit_v / rate).powf(1.0 / n) - effective).max(0.0)
}

/// Power-law time superposition over `(duration, rate)` segments.
fn power_law_accumulate(segments: &[(f64, f64)], n: f64) -> f64 {
    let mut damage = 0.0;
    for (duration, rate) in segments {
        if *duration <= 0.0 || *rate <= 0.0 {
            continue;
        }
        damage = if damage > 0.0 {
            let effective = (damage / rate).powf(1.0 / n);
            rate * (effective + duration).powf(n)
        } else {
            rate * duration.powf(n)
        };
    }
    damage
}

/// Aggregates reports: worst lifetime (ties: first name in sorted order) and
/// hottest temperature.
fn result_of(
    reports: Vec<DeviceReport>,
    temperatures: impl IntoIterator<Item = f64>,
) -> ReliabilityResult {
    let max_temperature_k = temperatures
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max)
        .max(0.0);
    ReliabilityResult::from_reports(reports, max_temperature_k)
}

fn arrhenius(activation_ev: f64, temperature_k: f64) -> f64 {
    (-activation_ev / (BOLTZMANN_EV_PER_K * temperature_k)).exp()
}

fn finite(name: &str, value: f64) -> Result<(), PexError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(PexError(format!("{name} must be finite, found {value}")))
    }
}

fn positive(name: &str, value: f64) -> Result<(), PexError> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(PexError(format!(
            "{name} must be finite and positive, found {value}"
        )))
    }
}

fn non_negative(name: &str, value: f64) -> Result<(), PexError> {
    if value.is_finite() && value >= 0.0 {
        Ok(())
    } else {
        Err(PexError(format!(
            "{name} must be finite and non-negative, found {value}"
        )))
    }
}

/// JSON rendering of a number, `null` when it is not finite.
fn finite_json(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        "null".to_string()
    }
}

/// Minimal JSON string escaping for persisted reports.
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
