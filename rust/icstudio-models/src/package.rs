//! Named device-model packages: a validated set of compact model cards.
//!
//! A [`DeviceModelPackage`] is the electrical counterpart of the structural
//! `icstudio-pdk` device package: it maps the model names used by a netlist
//! (`nmos`, `pmos`, ...) to concrete [`DeviceModel`] cards that the native
//! SPICE engine can evaluate. Packages carry no foundry data.
//!
//! # Built-in packages
//!
//! [`DeviceModelPackage::open_demo_level1`] and
//! [`DeviceModelPackage::open_demo_bsim4`] are clean-room demo packages. They
//! are structural demonstration sets, **not** foundry-qualified models, and
//! both are marked `qualified = false`.

use std::collections::BTreeMap;

use crate::{Bsim4Subset, DeviceModelError, MosfetModel, invalid_error};

/// Shockley diode model card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiodeModel {
    pub saturation_current: f64,
    pub emission: f64,
    pub thermal_voltage: f64,
    /// Saturation-current temperature exponent (the SPICE `XTI`
    /// concept, in a documented subset power-law form):
    /// `Isat(T) = Isat(TNOM) (T / TNOM)^xti` with
    /// `TNOM = `[`crate::NOMINAL_TEMPERATURE_K`] (300.15 K).
    /// This subset form deliberately omits the full SPICE
    /// band-gap (`EG`) exponential factor; `xti = 0.0` (the default)
    /// disables the temperature scaling entirely. The explicit
    /// `thermal_voltage` field is *not* rescaled with temperature.
    pub xti: f64,
    /// Series resistance `RS` in ohms between the terminals and the
    /// internal junction: the terminal current solves
    /// `Id = Ishockley(Vd - Id * RS)`. `0.0` (the default) disables it
    /// and is bit-identical to the historical subset.
    pub rs: f64,
    /// Zero-bias junction capacitance `CJO` in farads. Junction charge
    /// is active iff `cjo > 0.0` (and then `pb` must be in `(0, 10]`,
    /// see [`DiodeModel::validate`]); `cjo == 0.0` ignores `pb`/`m`.
    pub cjo: f64,
    /// Junction grading coefficient `M` (dimensionless, `[0, 1]` when
    /// validated). Only read when `cjo > 0.0`.
    pub m: f64,
    /// Junction built-in potential `PB` in volts. Only read when
    /// `cjo > 0.0`; must then be in `(0, 10]`.
    pub pb: f64,
    /// Transit time `TT` in seconds (diffusion charge). `0.0` (the
    /// default) disables diffusion charge.
    pub tt: f64,
    /// Reverse-breakdown voltage `BV` in volts (magnitude). Breakdown
    /// conduction is active iff `bv > 0.0` and `ibv > 0.0`.
    pub bv: f64,
    /// Breakdown current `IBV` in amperes (magnitude at the knee
    /// `Vj = -BV`). Inert unless `bv > 0.0`.
    pub ibv: f64,
}

impl Default for DiodeModel {
    fn default() -> Self {
        DiodeModel {
            saturation_current: 1e-14,
            emission: 1.0,
            thermal_voltage: 0.025_852,
            xti: 0.0,
            rs: 0.0,
            cjo: 0.0,
            m: 0.0,
            pb: 0.0,
            tt: 0.0,
            bv: 0.0,
            ibv: 0.0,
        }
    }
}

impl DiodeModel {
    /// Saturation current at device temperature `temperature_k` (K):
    /// `Isat (T / TNOM)^xti`. Exactly `saturation_current` when
    /// `xti = 0.0` or `T = TNOM`; the ratio is floored at `1e-6` so a
    /// non-positive temperature cannot produce a NaN (circuit
    /// temperatures are validated positive before they reach here).
    pub fn saturation_current_at_temperature(&self, temperature_k: f64) -> f64 {
        if self.xti == 0.0 || temperature_k == crate::NOMINAL_TEMPERATURE_K {
            self.saturation_current
        } else {
            self.saturation_current
                * (temperature_k / crate::NOMINAL_TEMPERATURE_K)
                    .max(1.0e-6)
                    .powf(self.xti)
        }
    }

    /// Checks that the card is finite and physically usable, mirroring
    /// the diode `.model` card validation in the SPICE binder
    /// (`saturation current IS` and `emission coefficient N` finite and
    /// positive, `XTI` finite) plus the explicit `thermal_voltage`
    /// field, which no card parameter sets: finite and positive.
    pub fn validate(&self) -> Result<(), DeviceModelError> {
        if !self.saturation_current.is_finite() || self.saturation_current <= 0.0 {
            return Err(invalid_error(format!(
                "diode model saturation current IS must be finite and positive, got {}",
                self.saturation_current
            )));
        }
        if !self.emission.is_finite() || self.emission <= 0.0 {
            return Err(invalid_error(format!(
                "diode model emission coefficient N must be finite and positive, got {}",
                self.emission
            )));
        }
        if !self.thermal_voltage.is_finite() || self.thermal_voltage <= 0.0 {
            return Err(invalid_error(format!(
                "diode model thermal voltage must be finite and positive, got {}",
                self.thermal_voltage
            )));
        }
        if !self.xti.is_finite() {
            return Err(invalid_error(format!(
                "diode model XTI must be finite, got {}",
                self.xti
            )));
        }
        if !self.rs.is_finite() || self.rs < 0.0 {
            return Err(invalid_error(format!(
                "diode model series resistance RS must be finite and non-negative, got {}",
                self.rs
            )));
        }
        if !self.cjo.is_finite() || self.cjo < 0.0 {
            return Err(invalid_error(format!(
                "diode model zero-bias junction capacitance CJO must be finite and non-negative, got {}",
                self.cjo
            )));
        }
        if !self.pb.is_finite() {
            return Err(invalid_error(format!(
                "diode model built-in potential PB must be finite, got {}",
                self.pb
            )));
        }
        if self.cjo > 0.0 && !(self.pb > 0.0 && self.pb <= 10.0) {
            return Err(invalid_error(format!(
                "diode model built-in potential PB must be in (0, 10] when CJO > 0, got {}",
                self.pb
            )));
        }
        if !self.m.is_finite() || !(0.0..=1.0).contains(&self.m) {
            return Err(invalid_error(format!(
                "diode model junction grading coefficient M must be in [0, 1], got {}",
                self.m
            )));
        }
        if !self.tt.is_finite() || self.tt < 0.0 {
            return Err(invalid_error(format!(
                "diode model transit time TT must be finite and non-negative, got {}",
                self.tt
            )));
        }
        if !self.bv.is_finite() || self.bv < 0.0 {
            return Err(invalid_error(format!(
                "diode model breakdown voltage BV must be finite and non-negative, got {}",
                self.bv
            )));
        }
        if !self.ibv.is_finite() || self.ibv < 0.0 {
            return Err(invalid_error(format!(
                "diode model breakdown current IBV must be finite and non-negative, got {}",
                self.ibv
            )));
        }
        Ok(())
    }

    /// Whether the card carries any charge (`cjo > 0` junction charge
    /// or `tt > 0` diffusion charge). The default card carries none.
    pub fn has_charges(&self) -> bool {
        self.cjo > 0.0 || self.tt > 0.0
    }

    /// Whether reverse-breakdown conduction is active (`bv > 0` and
    /// `ibv > 0`; either field alone is inert).
    pub fn has_breakdown(&self) -> bool {
        self.bv > 0.0 && self.ibv > 0.0
    }
}

/// One compact model card selectable by a netlist model name.
// Cards are `Copy` values by design throughout the engine (bound
// elements, package caches), so the BSIM4 variant is not boxed despite
// the subset card's size.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeviceModel {
    /// Level-1 (Shichman-Hodges) MOSFET card.
    Level1(MosfetModel),
    /// Documented BSIM4-class subset card (either polarity, per the
    /// card's own `kind` field).
    Bsim4(Bsim4Subset),
    /// Shockley diode card.
    Diode(DiodeModel),
}

impl DeviceModel {
    /// Stable lower-case family name used in messages.
    pub fn family(&self) -> &'static str {
        match self {
            DeviceModel::Level1(_) => "level1",
            DeviceModel::Bsim4(_) => "bsim4",
            DeviceModel::Diode(_) => "diode",
        }
    }

    /// Re-checks the card's numeric fields.
    pub fn validate(&self) -> Result<(), DeviceModelError> {
        match self {
            DeviceModel::Level1(model) => {
                if model.is_valid() {
                    Ok(())
                } else {
                    Err(invalid_error(
                        "Level-1 card has a non-finite or non-physical field",
                    ))
                }
            }
            DeviceModel::Bsim4(card) => card.validate(),
            DeviceModel::Diode(card) => card.validate(),
        }
    }
}

/// A named, validated set of device model cards.
///
/// Names are the netlist model identifiers (`nmos`, `pmos`, ...) and are unique
/// by construction: [`DeviceModelPackage::new`] rejects duplicates and the
/// backing map cannot hold two entries with the same key.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceModelPackage {
    /// Package name, also the value of the MCP `modelPackage` argument.
    pub name: String,
    /// Whether the models were qualified against silicon or a foundry PDK.
    pub qualified: bool,
    /// Model name to card.
    pub models: BTreeMap<String, DeviceModel>,
}

impl DeviceModelPackage {
    /// Builds a package from named cards, rejecting an empty package name or
    /// model set, empty model names, and duplicate model names.
    pub fn new(
        name: impl Into<String>,
        qualified: bool,
        models: Vec<(String, DeviceModel)>,
    ) -> Result<Self, DeviceModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(invalid_error("device-model package name must not be empty"));
        }
        if models.is_empty() {
            return Err(invalid_error(format!(
                "device-model package '{name}' must declare at least one model"
            )));
        }
        let mut map = BTreeMap::new();
        for (model_name, model) in models {
            if model_name.trim().is_empty() {
                return Err(invalid_error(format!(
                    "device-model package '{name}' has an empty model name"
                )));
            }
            if map.insert(model_name.clone(), model).is_some() {
                return Err(invalid_error(format!(
                    "device-model package '{name}' declares model '{model_name}' twice"
                )));
            }
        }
        let package = DeviceModelPackage {
            name,
            qualified,
            models: map,
        };
        package.validate()?;
        Ok(package)
    }

    /// The card registered under `name`, if any.
    pub fn device(&self, name: &str) -> Option<&DeviceModel> {
        self.models.get(name)
    }

    /// Re-validates the package name, the non-empty model set, and every card.
    pub fn validate(&self) -> Result<(), DeviceModelError> {
        if self.name.trim().is_empty() {
            return Err(invalid_error("device-model package name must not be empty"));
        }
        if self.models.is_empty() {
            return Err(invalid_error(format!(
                "device-model package '{}' must declare at least one model",
                self.name
            )));
        }
        for (name, model) in &self.models {
            if name.trim().is_empty() {
                return Err(invalid_error(format!(
                    "device-model package '{}' has an empty model name",
                    self.name
                )));
            }
            model.validate()?;
        }
        Ok(())
    }

    /// Clean-room demo Level-1 package with one n- and one p-channel card
    /// plus the default diode card under the model name `diode`.
    ///
    /// This is a structural demonstration set, not a foundry-qualified PDK
    /// model: the card values are round numbers chosen for the reference
    /// engine, and `qualified` is false. Both MOSFET cards carry the
    /// documented demo capacitances
    /// ([`MosfetModel::with_demo_capacitances`]), so a transient simulation
    /// through this package has intrinsic gate/junction delay even without
    /// an explicit load capacitor.
    pub fn open_demo_level1() -> Self {
        DeviceModelPackage {
            name: "open_demo_level1".to_string(),
            qualified: false,
            models: BTreeMap::from([
                (
                    "nmos".to_string(),
                    DeviceModel::Level1(MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances()),
                ),
                (
                    "pmos".to_string(),
                    DeviceModel::Level1(MosfetModel::pmos(0.4, 1.0e-3).with_demo_capacitances()),
                ),
                (
                    "diode".to_string(),
                    DeviceModel::Diode(DiodeModel::default()),
                ),
            ]),
        }
    }

    /// Clean-room demo BSIM4-subset package.
    ///
    /// Declares an `nmos` and a `pmos` MOSFET model (plus the default
    /// diode card under `diode`). The PMOS card is the exact mirror of
    /// the NMOS card: every magnitude identical, only `kind` differs
    /// ([`crate::MosfetKind::Pmos`]). In particular `vth0` keeps the
    /// NMOS card's positive *magnitude* (0.45 V) rather than the
    /// conventional negative BSIM text spelling -- this card stores
    /// threshold magnitudes for both polarities (the Level-1 convention;
    /// the text parser accepts a negative PMOS `VTH0` and stores its
    /// magnitude), and the evaluator mirrors the biases for a PMOS card
    /// (see [`Bsim4Subset::drain_current`]), so the demo pair conducts
    /// identically at mirrored biases. The cards are structural
    /// demonstration sets, not foundry-qualified models, and
    /// `qualified` is false.
    pub fn open_demo_bsim4() -> Self {
        let nmos = Bsim4Subset {
            kind: crate::MosfetKind::Nmos,
            vth0: 0.45,
            k1: 0.5,
            eta0: 0.05,
            nfactor: 1.3,
            u0: 400.0,
            vsat: 1.0e5,
            lambda: 0.02,
            width: 2.0e-6,
            length: 1.0e-6,
            toxe: 2.0e-9,
            phi: 0.6,
            temperature_k: crate::NOMINAL_TEMPERATURE_K,
            kt1: -1.0e-3,
            ute: -1.5,
            ua: 0.0,
            rds: 0.0,
            // Same documented demo overlap/junction constants as
            // the Level-1 demo package; the intrinsic charge uses
            // this card's Cox from TOXE.
            cgso: crate::DEMO_CGSO,
            cgdo: crate::DEMO_CGDO,
            cj: crate::DEMO_CJ,
            pb: crate::DEMO_PB,
            junction_length: crate::DEMO_JUNCTION_LENGTH,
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
        };
        // Exact mirror: identical magnitudes, only the polarity differs.
        let pmos = Bsim4Subset {
            kind: crate::MosfetKind::Pmos,
            ..nmos
        };
        DeviceModelPackage {
            name: "open_demo_bsim4".to_string(),
            qualified: false,
            models: BTreeMap::from([
                ("nmos".to_string(), DeviceModel::Bsim4(nmos)),
                ("pmos".to_string(), DeviceModel::Bsim4(pmos)),
                (
                    "diode".to_string(),
                    DeviceModel::Diode(DiodeModel::default()),
                ),
            ]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(models: Vec<(&str, DeviceModel)>) -> Result<DeviceModelPackage, DeviceModelError> {
        DeviceModelPackage::new(
            "demo",
            false,
            models
                .into_iter()
                .map(|(name, model)| (name.to_string(), model))
                .collect(),
        )
    }

    #[test]
    fn lookup_returns_the_registered_card() {
        let package = DeviceModelPackage::open_demo_level1();
        assert!(matches!(
            package.device("nmos"),
            Some(DeviceModel::Level1(MosfetModel {
                kind: crate::MosfetKind::Nmos,
                ..
            }))
        ));
        assert!(matches!(
            package.device("pmos"),
            Some(DeviceModel::Level1(MosfetModel {
                kind: crate::MosfetKind::Pmos,
                ..
            }))
        ));
        assert!(package.device("nope").is_none());
    }

    #[test]
    fn demo_level1_cards_order_nmos_stronger_than_pmos() {
        // Electron mobility exceeds hole mobility, so kp_n > kp_p (issue #21).
        let package = DeviceModelPackage::open_demo_level1();
        let kp = |name: &str| match package.device(name) {
            Some(DeviceModel::Level1(card)) => card.kp,
            other => panic!("{name}: {other:?}"),
        };
        assert!(
            kp("nmos") > kp("pmos"),
            "nmos kp {} must exceed pmos kp {}",
            kp("nmos"),
            kp("pmos")
        );
    }

    #[test]
    fn demo_packages_carry_capacitances() {
        // Issue #21: the demo Level-1 cards must not be capacitance-free,
        // or transient timing through the demo package is meaningless.
        let package = DeviceModelPackage::open_demo_level1();
        for name in ["nmos", "pmos"] {
            match package.device(name) {
                Some(DeviceModel::Level1(card)) => assert!(
                    card.has_capacitances(),
                    "{name} demo card must carry gate/junction capacitances"
                ),
                other => panic!("{name}: {other:?}"),
            }
        }
        let bsim4 = DeviceModelPackage::open_demo_bsim4();
        match bsim4.device("nmos") {
            Some(DeviceModel::Bsim4(card)) => {
                assert!(card.cgso > 0.0 && card.cgdo > 0.0 && card.cj > 0.0);
                let charges = card.terminal_charges(1.2, 0.9, 0.0);
                assert!(charges.qg > 0.0, "demo BSIM4 card carries charge");
            }
            other => panic!("open_demo_bsim4 nmos: {other:?}"),
        }
        // The demo PMOS card is the exact mirror: at the mirrored biases
        // its charges are the negated NMOS charges (gate charge negative
        // for holes), with every magnitude (including `vth0`) identical.
        match (bsim4.device("nmos"), bsim4.device("pmos")) {
            (Some(DeviceModel::Bsim4(nmos)), Some(DeviceModel::Bsim4(pmos))) => {
                assert_eq!(nmos.kind, crate::MosfetKind::Nmos);
                assert_eq!(pmos.kind, crate::MosfetKind::Pmos);
                assert_eq!(pmos.vth0, nmos.vth0);
                let n_charges = nmos.terminal_charges(1.2, 0.9, 0.0);
                let p_charges = pmos.terminal_charges(-1.2, -0.9, 0.0);
                assert!(p_charges.qg < 0.0, "demo BSIM4 PMOS carries hole charge");
                assert_eq!(p_charges.qg, -n_charges.qg);
                assert_eq!(p_charges.qd, -n_charges.qd);
                assert_eq!(p_charges.qs, -n_charges.qs);
                assert_eq!(p_charges.qb, -n_charges.qb);
                assert_eq!(
                    pmos.drain_current(-1.2, -0.9, 0.0),
                    -nmos.drain_current(1.2, 0.9, 0.0)
                );
            }
            other => panic!("open_demo_bsim4 nmos/pmos: {other:?}"),
        }
    }

    #[test]
    fn builtin_packages_are_unqualified_and_valid() {
        for package in [
            DeviceModelPackage::open_demo_level1(),
            DeviceModelPackage::open_demo_bsim4(),
        ] {
            package.validate().unwrap();
            assert!(!package.qualified);
            assert_eq!(package.name, package.name.trim());
            assert!(!package.models.is_empty());
        }
        let bsim4 = DeviceModelPackage::open_demo_bsim4();
        assert_eq!(bsim4.models.len(), 3);
        assert!(matches!(
            bsim4.device("nmos"),
            Some(DeviceModel::Bsim4(Bsim4Subset {
                kind: crate::MosfetKind::Nmos,
                ..
            }))
        ));
        assert!(matches!(
            bsim4.device("pmos"),
            Some(DeviceModel::Bsim4(Bsim4Subset {
                kind: crate::MosfetKind::Pmos,
                ..
            }))
        ));
        // Both demo packages carry the default diode card under `diode`,
        // so a placed palette diode (model token `diode`) binds by name.
        for package in [
            DeviceModelPackage::open_demo_level1(),
            DeviceModelPackage::open_demo_bsim4(),
        ] {
            assert_eq!(
                package.device("diode"),
                Some(&DeviceModel::Diode(DiodeModel::default())),
                "{}",
                package.name
            );
        }
    }

    #[test]
    fn empty_names_and_model_sets_are_rejected() {
        assert!(DeviceModelPackage::new("", false, vec![]).is_err());
        let card = DeviceModel::Level1(MosfetModel::nmos(0.4, 1e-3));
        let error = DeviceModelPackage::new("demo", false, vec![]).unwrap_err();
        assert!(error.0.contains("at least one model"), "{}", error.0);
        let error = package(vec![("", card)]).unwrap_err();
        assert!(error.0.contains("empty model name"), "{}", error.0);
    }

    #[test]
    fn duplicate_model_names_are_rejected() {
        let card = DeviceModel::Level1(MosfetModel::nmos(0.4, 1e-3));
        let error = package(vec![("nmos", card), ("nmos", card)]).unwrap_err();
        assert!(error.0.contains("twice"), "{}", error.0);
    }

    #[test]
    fn non_physical_cards_are_rejected() {
        let card = Bsim4Subset {
            width: -1.0,
            ..Bsim4Subset::default()
        };
        let error = package(vec![("nmos", DeviceModel::Bsim4(card))]).unwrap_err();
        assert!(error.0.contains("W must be positive"), "{}", error.0);

        let card = Bsim4Subset {
            temperature_k: f64::NAN,
            ..Bsim4Subset::default()
        };
        assert!(package(vec![("nmos", DeviceModel::Bsim4(card))]).is_err());

        let level1 = DeviceModel::Level1(MosfetModel {
            kp: -1.0,
            ..MosfetModel::nmos(0.4, 1e-3)
        });
        assert!(package(vec![("nmos", level1)]).is_err());
    }

    #[test]
    fn diode_card_family_defaults_and_validation() {
        // Defaults are the historical Shockley subset values.
        let card = DiodeModel::default();
        assert_eq!(card.saturation_current, 1e-14);
        assert_eq!(card.emission, 1.0);
        assert_eq!(card.thermal_voltage, 0.025_852);
        assert_eq!(card.xti, 0.0);
        // Completeness fields default off (0.0): bit-identical legacy.
        assert_eq!(card.rs, 0.0);
        assert_eq!(card.cjo, 0.0);
        assert_eq!(card.m, 0.0);
        assert_eq!(card.pb, 0.0);
        assert_eq!(card.tt, 0.0);
        assert_eq!(card.bv, 0.0);
        assert_eq!(card.ibv, 0.0);
        assert!(!card.has_charges());
        assert!(!card.has_breakdown());
        // Charge semantics: tt alone is diffusion charge; cjo needs pb.
        assert!(DiodeModel { tt: 1e-9, ..card }.has_charges());
        assert!(
            DiodeModel {
                cjo: 1e-12,
                pb: 0.8,
                ..card
            }
            .has_charges()
        );
        assert!(
            DiodeModel {
                bv: 5.0,
                ibv: 1e-3,
                ..card
            }
            .has_breakdown()
        );
        assert!(!DiodeModel { bv: 5.0, ..card }.has_breakdown());

        let model = DeviceModel::Diode(card);
        assert_eq!(model.family(), "diode");
        model.validate().unwrap();
        card.validate().unwrap();
        package(vec![("dmod", model)]).unwrap();

        // Each field refuses by name, mirroring the diode `.model`
        // card wording for the shared IS/N/XTI checks.
        let refusals: Vec<(DiodeModel, &str)> = vec![
            (
                DiodeModel {
                    saturation_current: 0.0,
                    ..card
                },
                "saturation current IS must be finite and positive",
            ),
            (
                DiodeModel {
                    saturation_current: -1e-14,
                    ..card
                },
                "saturation current IS must be finite and positive",
            ),
            (
                DiodeModel {
                    saturation_current: f64::NAN,
                    ..card
                },
                "saturation current IS must be finite and positive",
            ),
            (
                DiodeModel {
                    emission: 0.0,
                    ..card
                },
                "emission coefficient N must be finite and positive",
            ),
            (
                DiodeModel {
                    emission: -1.0,
                    ..card
                },
                "emission coefficient N must be finite and positive",
            ),
            (
                DiodeModel {
                    emission: f64::INFINITY,
                    ..card
                },
                "emission coefficient N must be finite and positive",
            ),
            (
                DiodeModel {
                    thermal_voltage: 0.0,
                    ..card
                },
                "thermal voltage must be finite and positive",
            ),
            (
                DiodeModel {
                    thermal_voltage: -0.025_852,
                    ..card
                },
                "thermal voltage must be finite and positive",
            ),
            (
                DiodeModel {
                    thermal_voltage: f64::NAN,
                    ..card
                },
                "thermal voltage must be finite and positive",
            ),
            (
                DiodeModel {
                    xti: f64::NAN,
                    ..card
                },
                "XTI must be finite",
            ),
            (
                DiodeModel {
                    xti: f64::INFINITY,
                    ..card
                },
                "XTI must be finite",
            ),
            (
                DiodeModel { rs: -1.0, ..card },
                "series resistance RS must be finite and non-negative",
            ),
            (
                DiodeModel {
                    rs: f64::NAN,
                    ..card
                },
                "series resistance RS must be finite and non-negative",
            ),
            (
                DiodeModel {
                    cjo: -1e-12,
                    ..card
                },
                "zero-bias junction capacitance CJO must be finite and non-negative",
            ),
            (
                DiodeModel {
                    pb: f64::NAN,
                    ..card
                },
                "built-in potential PB must be finite",
            ),
            (
                DiodeModel {
                    cjo: 1e-12,
                    pb: 0.0,
                    ..card
                },
                "built-in potential PB must be in (0, 10] when CJO > 0",
            ),
            (
                DiodeModel {
                    cjo: 1e-12,
                    pb: 11.0,
                    ..card
                },
                "built-in potential PB must be in (0, 10] when CJO > 0",
            ),
            (
                DiodeModel { m: -0.1, ..card },
                "junction grading coefficient M must be in [0, 1]",
            ),
            (
                DiodeModel { m: 1.1, ..card },
                "junction grading coefficient M must be in [0, 1]",
            ),
            (
                DiodeModel { tt: -1e-9, ..card },
                "transit time TT must be finite and non-negative",
            ),
            (
                DiodeModel { bv: -5.0, ..card },
                "breakdown voltage BV must be finite and non-negative",
            ),
            (
                DiodeModel {
                    ibv: f64::INFINITY,
                    ..card
                },
                "breakdown current IBV must be finite and non-negative",
            ),
        ];
        for (bad, wording) in refusals {
            let error = DeviceModel::Diode(bad).validate().unwrap_err();
            assert!(error.0.contains(wording), "{wording}: {error}");
            assert!(package(vec![("dmod", DeviceModel::Diode(bad))]).is_err());
        }

        // A negative (but finite) XTI is physical in the subset
        // power law and stays valid.
        DiodeModel { xti: -2.0, ..card }.validate().unwrap();
        // PB range is only enforced when junction charge is active;
        // with cjo == 0 a finite PB is ignored, as are m/tt for charge.
        DiodeModel { pb: 11.0, ..card }.validate().unwrap();
        DiodeModel {
            cjo: 1e-12,
            pb: 10.0,
            m: 1.0,
            rs: 10.0,
            tt: 1e-9,
            bv: 5.0,
            ibv: 1e-3,
            ..card
        }
        .validate()
        .unwrap();
    }
}
