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

/// One compact model card selectable by a netlist model name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeviceModel {
    /// Level-1 (Shichman-Hodges) MOSFET card.
    Level1(MosfetModel),
    /// Documented BSIM4-class subset card (n-channel).
    Bsim4(Bsim4Subset),
}

impl DeviceModel {
    /// Stable lower-case family name used in messages.
    pub fn family(&self) -> &'static str {
        match self {
            DeviceModel::Level1(_) => "level1",
            DeviceModel::Bsim4(_) => "bsim4",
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

    /// Clean-room demo Level-1 package with one n- and one p-channel card.
    ///
    /// This is a structural demonstration set, not a foundry-qualified PDK
    /// model: the card values are round numbers chosen for the reference
    /// engine, and `qualified` is false. Both cards carry the documented
    /// demo capacitances ([`MosfetModel::with_demo_capacitances`]), so a
    /// transient simulation through this package has intrinsic gate/junction
    /// delay even without an explicit load capacitor.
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
            ]),
        }
    }

    /// Clean-room demo BSIM4-subset package.
    ///
    /// The [`Bsim4Subset`] describes an n-channel device only (see the
    /// `icstudio-models` crate docs), so this package declares a single
    /// `nmos` model. A p-channel instance is rejected by name instead of being
    /// silently evaluated with the wrong polarity. The card is a structural
    /// demonstration set, not a foundry-qualified model, and `qualified` is
    /// false.
    pub fn open_demo_bsim4() -> Self {
        DeviceModelPackage {
            name: "open_demo_bsim4".to_string(),
            qualified: false,
            models: BTreeMap::from([(
                "nmos".to_string(),
                DeviceModel::Bsim4(Bsim4Subset {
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
                }),
            )]),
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
        assert_eq!(bsim4.models.len(), 1);
        assert!(matches!(bsim4.device("nmos"), Some(DeviceModel::Bsim4(_))));
        assert!(bsim4.device("pmos").is_none());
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
}
