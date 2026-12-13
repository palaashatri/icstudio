//! Deterministic Monte Carlo parameter sampling.
//!
//! # Algorithm version
//!
//! [`MONTE_CARLO_ALGORITHM_VERSION`] names the exact sampling procedure. It is
//! frozen: changing the PRNG, the bit extraction, the normal transform, or the
//! draw order requires a new version string, because otherwise the same seed
//! would silently produce different experiments.
//!
//! Version `splitmix64-boxmuller-v1`:
//!
//! 1. The 64-bit state starts at `seed` and advances with the splitmix64
//!    generator (Steele, Lea, and Flood, "Fast splittable pseudorandom number
//!    generators", OOPSLA 2014): increment `0x9E3779B97F4A7C15`, then mix with
//!    `0xBF58476D1CE4E5B9` / `0x94D049BB133111EB` including the final
//!    `>> 31` shift.
//! 2. A uniform float is `(((x >> 11) as f64) + 0.5) * 2^-53`: the top 53 bits,
//!    shifted by half a unit so the result is strictly inside `(0, 1)`.
//! 3. A normal is Box-Muller: `sqrt(-2 ln u1) cos(2 pi u2)` with the second
//!    deviate `sqrt(-2 ln u1) sin(2 pi u2)` cached for the next draw.
//! 4. Draws are consumed in sample order, then variation order: sample 0
//!    consumes one draw for each variation in vector order, then sample 1, and
//!    so on. Each sample is a `BTreeMap` keyed by parameter name, so output
//!    order never depends on hash iteration. Duplicate parameter names keep
//!    the last variation's value.
//!
//! Degenerate distributions are total, not errors: `Uniform { low, high }`
//! with `low > high` swaps its bounds, `Normal` with a negative standard
//! deviation uses its magnitude, and a zero standard deviation returns the
//! mean. `samples == 0` returns an empty vector. Non-finite distribution
//! parameters propagate as non-finite draws (garbage in, garbage out).

use std::collections::BTreeMap;

/// Frozen identifier of the sampling algorithm; see the module documentation.
pub const MONTE_CARLO_ALGORITHM_VERSION: &str = "splitmix64-boxmuller-v1";

/// A parameter distribution for one variation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Distribution {
    /// Uniform between `low` and `high` (bounds swapped when reversed).
    Uniform { low: f64, high: f64 },
    /// Normal with the given mean and standard deviation.
    Normal { mean: f64, stddev: f64 },
}

/// One varied parameter and its distribution.
#[derive(Debug, Clone, PartialEq)]
pub struct Variation {
    pub parameter: String,
    pub distribution: Distribution,
}

/// A deterministic Monte Carlo experiment.
#[derive(Debug, Clone, PartialEq)]
pub struct MonteCarlo {
    pub seed: u64,
    pub samples: usize,
    pub variations: Vec<Variation>,
}

impl MonteCarlo {
    /// Draws all samples deterministically (see the module documentation).
    ///
    /// The returned vector has exactly `samples` entries; each entry maps
    /// every variation's parameter name to its drawn value.
    pub fn samples(&self) -> Vec<BTreeMap<String, f64>> {
        let mut rng = SplitMix64::new(self.seed);
        let mut output = Vec::with_capacity(self.samples);
        for _ in 0..self.samples {
            let mut draw = BTreeMap::new();
            for variation in &self.variations {
                let value = match variation.distribution {
                    Distribution::Uniform { low, high } => {
                        let (low, high) = if low <= high {
                            (low, high)
                        } else {
                            (high, low)
                        };
                        low + (high - low) * rng.next_uniform()
                    }
                    Distribution::Normal { mean, stddev } => {
                        mean + stddev.abs() * rng.next_normal()
                    }
                };
                draw.insert(variation.parameter.clone(), value);
            }
            output.push(draw);
        }
        output
    }
}

/// splitmix64 with a cached Box-Muller deviate.
struct SplitMix64 {
    state: u64,
    spare_normal: Option<f64>,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        SplitMix64 {
            state: seed,
            spare_normal: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in the open interval `(0, 1)`.
    fn next_uniform(&mut self) -> f64 {
        (((self.next_u64() >> 11) as f64) + 0.5) * (1.0 / 9_007_199_254_740_992.0)
    }

    fn next_normal(&mut self) -> f64 {
        if let Some(spare) = self.spare_normal.take() {
            return spare;
        }
        let u1 = self.next_uniform();
        let u2 = self.next_uniform();
        let radius = (-2.0 * u1.ln()).sqrt();
        let angle = 2.0 * std::f64::consts::PI * u2;
        self.spare_normal = Some(radius * angle.sin());
        radius * angle.cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(seed: u64, samples: usize) -> MonteCarlo {
        MonteCarlo {
            seed,
            samples,
            variations: vec![Variation {
                parameter: "VTH0".to_string(),
                distribution: Distribution::Normal {
                    mean: 0.5,
                    stddev: 0.02,
                },
            }],
        }
    }

    #[test]
    fn the_same_seed_reproduces_the_same_samples() {
        let experiment = normal(1234, 64);
        assert_eq!(experiment.samples(), experiment.samples());
        // The algorithm version is part of the contract.
        assert_eq!("splitmix64-boxmuller-v1", MONTE_CARLO_ALGORITHM_VERSION);
    }

    #[test]
    fn different_seeds_differ() {
        assert_ne!(normal(1, 8).samples(), normal(2, 8).samples());
    }

    #[test]
    fn draws_are_independent_of_variation_name_order_in_the_map() {
        let experiment = MonteCarlo {
            seed: 99,
            samples: 16,
            variations: vec![
                Variation {
                    parameter: "B".to_string(),
                    distribution: Distribution::Uniform {
                        low: 0.0,
                        high: 1.0,
                    },
                },
                Variation {
                    parameter: "A".to_string(),
                    distribution: Distribution::Uniform {
                        low: 0.0,
                        high: 1.0,
                    },
                },
            ],
        };
        for sample in experiment.samples() {
            let keys: Vec<&str> = sample.keys().map(String::as_str).collect();
            assert_eq!(vec!["A", "B"], keys);
        }
    }

    #[test]
    fn uniform_draws_stay_inside_their_bounds() {
        let experiment = MonteCarlo {
            seed: 7,
            samples: 1000,
            variations: vec![Variation {
                parameter: "R".to_string(),
                distribution: Distribution::Uniform {
                    low: -2.0,
                    high: 3.0,
                },
            }],
        };
        let mut seen_low = false;
        let mut seen_high = false;
        for sample in experiment.samples() {
            let value = sample["R"];
            assert!((-2.0..=3.0).contains(&value), "uniform draw {value}");
            if value < 0.0 {
                seen_low = true;
            }
            if value > 2.0 {
                seen_high = true;
            }
        }
        assert!(seen_low && seen_high, "uniform draws must cover the range");
    }

    #[test]
    fn normal_draws_match_mean_and_stddev() {
        let samples = normal(42, 20_000).samples();
        let values: Vec<f64> = samples.iter().map(|sample| sample["VTH0"]).collect();
        let count = values.len() as f64;
        let mean = values.iter().sum::<f64>() / count;
        let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (count - 1.0);
        let stddev = variance.sqrt();
        assert!((mean - 0.5).abs() < 0.01, "normal mean {mean}");
        assert!((stddev - 0.02).abs() < 0.001, "normal stddev {stddev}");
    }

    #[test]
    fn degenerate_distributions_and_empty_runs_are_total() {
        let experiment = MonteCarlo {
            seed: 3,
            samples: 4,
            variations: vec![
                Variation {
                    parameter: "fixed".to_string(),
                    distribution: Distribution::Normal {
                        mean: 1.5,
                        stddev: 0.0,
                    },
                },
                Variation {
                    parameter: "reversed".to_string(),
                    distribution: Distribution::Uniform {
                        low: 2.0,
                        high: 1.0,
                    },
                },
            ],
        };
        for sample in experiment.samples() {
            assert_eq!(1.5, sample["fixed"]);
            assert!((1.0..=2.0).contains(&sample["reversed"]));
        }
        let empty = MonteCarlo {
            seed: 3,
            samples: 0,
            variations: vec![],
        };
        assert!(empty.samples().is_empty());
    }
}
