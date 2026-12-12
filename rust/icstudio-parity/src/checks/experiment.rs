//! Experiment parity check: the frozen Monte Carlo sampler reproduces a seed
//! exactly and stays seed-sensitive.

use crate::Check;
use icstudio_experiment::{Distribution, MONTE_CARLO_ALGORITHM_VERSION, MonteCarlo, Variation};

fn experiment(seed: u64) -> MonteCarlo {
    MonteCarlo {
        seed,
        samples: 64,
        variations: vec![Variation {
            parameter: "VTH0".to_string(),
            distribution: Distribution::Normal {
                mean: 0.5,
                stddev: 0.02,
            },
        }],
    }
}

pub fn monte_carlo_reproducibility() -> Check {
    const ENGINE: &str = "experiment";
    const NAME: &str = "monte_carlo_reproducibility";
    let first = experiment(1234).samples();
    let second = experiment(1234).samples();
    let differing = first.iter().zip(&second).filter(|(a, b)| a != b).count();
    let other_seed = experiment(1235).samples();
    let seed_sensitive = other_seed != first;
    Check::custom(
        ENGINE,
        NAME,
        0.0,
        differing as f64,
        0.0,
        differing == 0 && seed_sensitive,
        &format!(
            "same seed reproduces all {} samples under {MONTE_CARLO_ALGORITHM_VERSION}; a neighbouring seed differs ({seed_sensitive})",
            first.len()
        ),
    )
}
