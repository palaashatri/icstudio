//! Deterministic summary statistics of a measurement vector.
//!
//! Percentiles use the **nearest-rank** definition, documented here so results
//! are reproducible: sort the values ascending, let `rank = ceil(p/100 * n)`
//! clamped to `1..=n` (1-based), and take the value at that rank. For example,
//! `p05` of 100 values is the 5th smallest value and `p50` is the 50th smallest
//! (not the average of the 50th and 51st).
//!
//! `stddev` is the sample standard deviation with the `n - 1` (Bessel)
//! denominator; a single measurement has `stddev = 0`. An empty or non-finite
//! input is an error.

/// Summary of one measurement vector.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub count: usize,
    pub mean: f64,
    pub stddev: f64,
    pub min: f64,
    pub max: f64,
    pub p05: f64,
    pub p50: f64,
    pub p95: f64,
}

impl Summary {
    /// Summarises `values`; rejects an empty vector or a non-finite value.
    pub fn from_measurements(values: &[f64]) -> Result<Summary, String> {
        if values.is_empty() {
            return Err("summary needs at least one measurement".to_string());
        }
        if let Some(bad) = values.iter().find(|value| !value.is_finite()) {
            return Err(format!("measurement must be finite, got {bad}"));
        }
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let count = sorted.len();
        let mean = sorted.iter().sum::<f64>() / count as f64;
        let stddev = if count > 1 {
            let squared = sorted
                .iter()
                .map(|value| (value - mean) * (value - mean))
                .sum::<f64>();
            (squared / (count - 1) as f64).sqrt()
        } else {
            0.0
        };
        Ok(Summary {
            count,
            mean,
            stddev,
            min: sorted[0],
            max: sorted[count - 1],
            p05: nearest_rank(&sorted, 5.0),
            p50: nearest_rank(&sorted, 50.0),
            p95: nearest_rank(&sorted, 95.0),
        })
    }
}

/// Nearest-rank percentile of an ascending slice.
fn nearest_rank(sorted: &[f64], percentile: f64) -> f64 {
    let count = sorted.len();
    let rank = ((percentile / 100.0) * count as f64).ceil() as usize;
    sorted[rank.clamp(1, count) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn percentiles_on_a_known_vector_are_nearest_rank() {
        let values: Vec<f64> = (1..=100).map(|value| value as f64).collect();
        let summary = Summary::from_measurements(&values).unwrap();
        assert_eq!(100, summary.count);
        assert_eq!(1.0, summary.min);
        assert_eq!(100.0, summary.max);
        close(summary.mean, 50.5, 1e-12);
        // Sample standard deviation of 1..=100: sqrt(n (n + 1) / 12).
        close(summary.stddev, (100.0 * 101.0 / 12.0f64).sqrt(), 1e-12);
        // ceil(0.05 * 100) = 5, ceil(0.5 * 100) = 50, ceil(0.95 * 100) = 95.
        assert_eq!(5.0, summary.p05);
        assert_eq!(50.0, summary.p50);
        assert_eq!(95.0, summary.p95);
    }

    #[test]
    fn nearest_rank_rounds_up_and_clamps() {
        // n = 10: p05 -> ceil(0.5) = 1, p50 -> 5, p95 -> ceil(9.5) = 10.
        let values: Vec<f64> = (1..=10).map(|value| value as f64).collect();
        let summary = Summary::from_measurements(&values).unwrap();
        assert_eq!(1.0, summary.p05);
        assert_eq!(5.0, summary.p50);
        assert_eq!(10.0, summary.p95);
    }

    #[test]
    fn odd_and_even_sized_vectors_use_the_same_rule() {
        let odd = Summary::from_measurements(&[3.0, 1.0, 2.0, 5.0, 4.0]).unwrap();
        assert_eq!(3.0, odd.p50);
        assert_eq!(3.0, odd.mean);
        let even = Summary::from_measurements(&[4.0, 1.0, 3.0, 2.0]).unwrap();
        // Nearest rank for p50 of 4 values is rank 2: the second smallest.
        assert_eq!(2.0, even.p50);
        close(even.mean, 2.5, 1e-12);
    }

    #[test]
    fn a_single_measurement_has_zero_stddev() {
        let summary = Summary::from_measurements(&[7.0]).unwrap();
        assert_eq!(1, summary.count);
        assert_eq!(7.0, summary.mean);
        assert_eq!(0.0, summary.stddev);
        assert_eq!(7.0, summary.p05);
        assert_eq!(7.0, summary.p50);
        assert_eq!(7.0, summary.p95);
    }

    #[test]
    fn empty_or_non_finite_input_is_rejected() {
        assert!(Summary::from_measurements(&[]).is_err());
        assert!(Summary::from_measurements(&[1.0, f64::NAN]).is_err());
        assert!(Summary::from_measurements(&[f64::INFINITY]).is_err());
    }

    #[test]
    fn the_input_is_not_reordered() {
        let values = vec![3.0, 1.0, 2.0];
        let _ = Summary::from_measurements(&values).unwrap();
        assert_eq!(vec![3.0, 1.0, 2.0], values);
    }
}
