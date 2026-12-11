//! Corner sweeps: one named operating condition with model-parameter overrides.
//!
//! Corners are evaluated in input order and never reordered. A failing corner
//! does not abort the sweep: [`run_corners`] reports it as `NaN` in its slot,
//! and [`run_corners_checked`] keeps the error message per corner.

use std::collections::BTreeMap;

/// One named corner: temperature, supply, and model-card overrides.
///
/// `model_overrides` maps a parameter name (for example `"VTH0"`) to its value
/// in the corner. A `BTreeMap` keeps iteration deterministic.
#[derive(Debug, Clone, PartialEq)]
pub struct Corner {
    pub name: String,
    pub temperature_celsius: f64,
    /// Name of the voltage-source element whose DC value this corner
    /// overrides (its bound circuit value, applied after binding), or
    /// `None` for no supply override. The override is explicit and names
    /// exactly one source: a supply enters a simulation only as a
    /// voltage-source element's own value, and there is no rail concept
    /// for the engine to guess at.
    pub supply_source: Option<String>,
    /// Supply voltage in volts, consumed only when [`Corner::supply_source`]
    /// names a source: that source's DC becomes this value for the corner
    /// run (any finite sign; an explicit `0.0` is a real 0 V rail). When
    /// `supply_source` is `None` this is carried metadata (the historical
    /// `0.0` default): it has no electrical effect and folds nothing into
    /// the run identity. The named source's AC phasor is untouched, and a
    /// named waveform source (pulse/sine/PWL) is a named refusal, never a
    /// silent half-override.
    pub supply_volts: f64,
    pub model_overrides: BTreeMap<String, f64>,
}

/// Measures every corner and returns `(name, value)` in input order.
///
/// A corner whose measurement fails is reported as `f64::NAN`; the remaining
/// corners are still evaluated. Use [`run_corners_checked`] when the error
/// message matters.
pub fn run_corners(
    corners: &[Corner],
    measure: impl Fn(&Corner) -> Result<f64, String>,
) -> Vec<(String, f64)> {
    corners
        .iter()
        .map(|corner| match measure(corner) {
            Ok(value) => (corner.name.clone(), value),
            Err(_) => (corner.name.clone(), f64::NAN),
        })
        .collect()
}

/// Measures every corner and keeps each `Result`, in input order.
pub fn run_corners_checked(
    corners: &[Corner],
    measure: impl Fn(&Corner) -> Result<f64, String>,
) -> Vec<(String, Result<f64, String>)> {
    corners
        .iter()
        .map(|corner| (corner.name.clone(), measure(corner)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corner(name: &str, supply: f64) -> Corner {
        Corner {
            name: name.to_string(),
            temperature_celsius: 27.0,
            supply_source: None,
            supply_volts: supply,
            model_overrides: BTreeMap::from([("VTH0".to_string(), 0.5)]),
        }
    }

    #[test]
    fn corners_keep_the_input_order() {
        let corners = vec![corner("SS", 3.0), corner("TT", 3.3), corner("FF", 3.6)];
        let measured = run_corners(&corners, |corner| Ok(corner.supply_volts * 2.0));
        assert_eq!(
            vec![
                ("SS".to_string(), 6.0),
                ("TT".to_string(), 6.6),
                ("FF".to_string(), 7.2)
            ],
            measured
        );
    }

    #[test]
    fn a_failing_corner_is_isolated() {
        let corners = vec![corner("TT", 3.3), corner("broken", 0.0), corner("FF", 3.6)];
        let measured = run_corners(&corners, |corner| {
            if corner.supply_volts <= 0.0 {
                Err("supply must be positive".to_string())
            } else {
                Ok(corner.supply_volts)
            }
        });
        assert_eq!(3, measured.len());
        assert_eq!("TT", measured[0].0);
        assert_eq!(3.3, measured[0].1);
        assert_eq!("broken", measured[1].0);
        assert!(measured[1].1.is_nan());
        assert_eq!("FF", measured[2].0);
        assert_eq!(3.6, measured[2].1);

        let checked = run_corners_checked(&corners, |corner| {
            if corner.supply_volts <= 0.0 {
                Err("supply must be positive".to_string())
            } else {
                Ok(corner.supply_volts)
            }
        });
        assert_eq!(Err("supply must be positive".to_string()), checked[1].1);
    }

    #[test]
    fn the_measure_sees_every_corner_field() {
        let corners = vec![corner("TT", 3.3)];
        let measured = run_corners(&corners, |corner| {
            Ok(corner.temperature_celsius + corner.supply_volts + corner.model_overrides["VTH0"])
        });
        assert_eq!(27.0 + 3.3 + 0.5, measured[0].1);
    }

    #[test]
    fn a_named_supply_source_is_carried_with_its_volts() {
        // `None` (the helper above) is the no-override default; naming a
        // source makes `supply_volts` the override for that source only.
        let corner = Corner {
            name: "low".to_string(),
            temperature_celsius: 27.0,
            supply_source: Some("VDD".to_string()),
            supply_volts: 0.9,
            model_overrides: BTreeMap::new(),
        };
        assert_eq!(corner.supply_source.as_deref(), Some("VDD"));
        assert_eq!(corner.supply_volts, 0.9);
        let measured = run_corners(&[corner], |corner| {
            Ok(match &corner.supply_source {
                Some(source) if source == "VDD" => corner.supply_volts,
                _ => f64::NAN,
            })
        });
        assert_eq!(vec![("low".to_string(), 0.9)], measured);
    }

    #[test]
    fn duplicate_corner_names_are_not_deduplicated() {
        let corners = vec![corner("TT", 1.0), corner("TT", 2.0)];
        let measured = run_corners(&corners, |corner| Ok(corner.supply_volts));
        assert_eq!(
            vec![("TT".to_string(), 1.0), ("TT".to_string(), 2.0)],
            measured
        );
    }
}
