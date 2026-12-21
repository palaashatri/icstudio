//! Waveform calculator over exact result signals (M2/M4).
//!
//! Deterministic numeric operations on [`Signal`] sample vectors: validation,
//! differentiation, integration, statistics, interpolation, level crossings,
//! propagation delay, resampling and windowing. No `unsafe`.
//!
//! Axis units are not part of the M1 result model, so derived signals record
//! the operation in their name (`d(name)/dx`, `int(name)dx`) and append `/x`
//! or `*x` to the value unit.

pub use icstudio_results::Signal;

/// Waveform calculator error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveformError(pub String);

impl std::fmt::Display for WaveformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WaveformError {}

fn invalid(message: impl Into<String>) -> WaveformError {
    WaveformError(message.into())
}

fn derived_unit(unit: &str, suffix: &str) -> String {
    if unit.is_empty() {
        String::new()
    } else {
        format!("{unit}{suffix}")
    }
}

fn validate_axis(context: &str, axis: &[f64]) -> Result<(), WaveformError> {
    if axis.is_empty() {
        return Err(invalid(format!("{context} is empty")));
    }
    if let Some(point) = axis.iter().find(|point| !point.is_finite()) {
        return Err(invalid(format!(
            "{context} contains a non-finite value ({point})"
        )));
    }
    for window in axis.windows(2) {
        if window[0] > window[1] {
            return Err(invalid(format!(
                "{context} is not monotonically nondecreasing"
            )));
        }
    }
    Ok(())
}

/// Validate a signal before waveform math.
///
/// Requires matching axis/value lengths, at least one sample, and a finite,
/// monotonically nondecreasing axis. Repeated axis points are accepted (they
/// form zero-width segments); operations that cannot tolerate them, such as
/// [`derivative`], reject them with their own error.
pub fn validate(signal: &Signal) -> Result<(), WaveformError> {
    if signal.axis.len() != signal.values.len() {
        return Err(invalid(format!(
            "signal '{}' axis/value length mismatch: {} versus {}",
            signal.name,
            signal.axis.len(),
            signal.values.len()
        )));
    }
    validate_axis(&format!("signal '{}' axis", signal.name), &signal.axis)
}

/// Differentiate a signal with respect to its axis.
///
/// Uses one-sided differences at the two ends and central differences in the
/// interior. The axis must be strictly increasing: at a repeated axis point
/// the slope is undefined, so it is rejected. The result keeps the source axis
/// and is named `d(name)/dx` with unit `unit/x` (axis units are not modeled).
pub fn derivative(signal: &Signal) -> Result<Signal, WaveformError> {
    validate(signal)?;
    let axis = &signal.axis;
    let samples = &signal.values;
    let count = axis.len();
    if count < 2 {
        return Err(invalid(format!(
            "signal '{}' needs at least two samples for a derivative",
            signal.name
        )));
    }
    for (index, pair) in axis.windows(2).enumerate() {
        if pair[0] == pair[1] {
            return Err(invalid(format!(
                "signal '{}' has a repeated axis point at index {index}: the derivative is undefined",
                signal.name
            )));
        }
    }
    let mut slopes = Vec::with_capacity(count);
    slopes.push((samples[1] - samples[0]) / (axis[1] - axis[0]));
    for (axis_window, sample_window) in axis.windows(3).zip(samples.windows(3)) {
        slopes.push((sample_window[2] - sample_window[0]) / (axis_window[2] - axis_window[0]));
    }
    slopes.push((samples[count - 1] - samples[count - 2]) / (axis[count - 1] - axis[count - 2]));
    Ok(Signal {
        name: format!("d({})/dx", signal.name),
        unit: derived_unit(&signal.unit, "/x"),
        axis: axis.clone(),
        values: slopes,
    })
}

/// Cumulative trapezoidal integral of a signal over its axis.
///
/// The first sample is `0`; each later sample adds the trapezoid area of the
/// preceding segment, so a constant signal integrates to
/// `value * (x_end - x_start)` up to floating-point rounding. Zero-width
/// segments contribute nothing. The result keeps the source axis and is named
/// `int(name)dx` with unit `unit*x`.
pub fn integral(signal: &Signal) -> Result<Signal, WaveformError> {
    validate(signal)?;
    let mut values = Vec::with_capacity(signal.values.len());
    let mut total = 0.0;
    values.push(0.0);
    for (axis_window, sample_window) in signal.axis.windows(2).zip(signal.values.windows(2)) {
        total += 0.5 * (sample_window[0] + sample_window[1]) * (axis_window[1] - axis_window[0]);
        values.push(total);
    }
    Ok(Signal {
        name: format!("int({})dx", signal.name),
        unit: derived_unit(&signal.unit, "*x"),
        axis: signal.axis.clone(),
        values,
    })
}

fn span(signal: &Signal) -> Result<f64, WaveformError> {
    let span = signal.axis[signal.axis.len() - 1] - signal.axis[0];
    if span <= 0.0 {
        return Err(invalid(format!(
            "signal '{}' has zero axis span; the weighted statistic is undefined",
            signal.name
        )));
    }
    Ok(span)
}

fn trapezoid(signal: &Signal) -> f64 {
    let mut total = 0.0;
    for (axis_window, sample_window) in signal.axis.windows(2).zip(signal.values.windows(2)) {
        total += 0.5 * (sample_window[0] + sample_window[1]) * (axis_window[1] - axis_window[0]);
    }
    total
}

/// Time-weighted mean over the axis span, using the trapezoidal rule.
///
/// Requires at least two distinct axis points. NaN samples propagate.
pub fn mean(signal: &Signal) -> Result<f64, WaveformError> {
    validate(signal)?;
    Ok(trapezoid(signal) / span(signal)?)
}

/// Time-weighted root mean square over the axis span: `sqrt(integral(v^2)/span)`.
///
/// For a sine of amplitude `A` over whole periods this is `A/sqrt(2)`.
/// Requires at least two distinct axis points.
pub fn rms(signal: &Signal) -> Result<f64, WaveformError> {
    validate(signal)?;
    let span = span(signal)?;
    let mut energy = 0.0;
    for (axis_window, sample_window) in signal.axis.windows(2).zip(signal.values.windows(2)) {
        let (v0, v1) = (sample_window[0], sample_window[1]);
        energy += 0.5 * (v0 * v0 + v1 * v1) * (axis_window[1] - axis_window[0]);
    }
    Ok((energy / span).sqrt())
}

/// Smallest sample value. NaN samples are ignored unless every sample is NaN.
pub fn minimum(signal: &Signal) -> Result<f64, WaveformError> {
    validate(signal)?;
    Ok(signal.values.iter().copied().fold(f64::INFINITY, f64::min))
}

/// Largest sample value. NaN samples are ignored unless every sample is NaN.
pub fn maximum(signal: &Signal) -> Result<f64, WaveformError> {
    validate(signal)?;
    Ok(signal
        .values
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max))
}

/// Difference between the largest and smallest sample value.
pub fn peak_to_peak(signal: &Signal) -> Result<f64, WaveformError> {
    Ok(maximum(signal)? - minimum(signal)?)
}

/// Linearly interpolate the signal at `x`, clamping outside the axis range.
///
/// At a repeated axis point the last sample of the run wins (a right-continuous
/// staircase convention). A NaN query is rejected.
pub fn value_at(signal: &Signal, x: f64) -> Result<f64, WaveformError> {
    validate(signal)?;
    if x.is_nan() {
        return Err(invalid("interpolation point is NaN"));
    }
    let last_index = signal.axis.len() - 1;
    if x <= signal.axis[0] {
        return Ok(signal.values[0]);
    }
    if x >= signal.axis[last_index] {
        return Ok(signal.values[last_index]);
    }
    let upper = signal.axis.partition_point(|point| *point <= x);
    let lower = upper - 1;
    let fraction = (x - signal.axis[lower]) / (signal.axis[upper] - signal.axis[lower]);
    Ok(signal.values[lower] + fraction * (signal.values[upper] - signal.values[lower]))
}

/// Axis positions where the signal crosses `level`, in increasing order.
///
/// A crossing is reported when a segment moves from one strict side of the
/// level onto or across it (`v0 < level <= v1` or `v0 > level >= v1`), so a
/// sample that lands exactly on the level is reported once. A signal that
/// starts exactly on the level reports its first axis point. Touching the level
/// and returning counts as one crossing. NaN samples never cross; a NaN level
/// is rejected.
pub fn crossings(signal: &Signal, level: f64) -> Result<Vec<f64>, WaveformError> {
    validate(signal)?;
    if level.is_nan() {
        return Err(invalid("crossing level is NaN"));
    }
    let mut positions = Vec::new();
    if signal.values[0] == level {
        positions.push(signal.axis[0]);
    }
    for (axis_window, sample_window) in signal.axis.windows(2).zip(signal.values.windows(2)) {
        let (x0, x1) = (axis_window[0], axis_window[1]);
        let (v0, v1) = (sample_window[0], sample_window[1]);
        let upward = v0 < level && v1 >= level;
        let downward = v0 > level && v1 <= level;
        if !(upward || downward) {
            continue;
        }
        let position = if v1 == level {
            x1
        } else if x1 == x0 {
            x0
        } else {
            x0 + (level - v0) * (x1 - x0) / (v1 - v0)
        };
        positions.push(position);
    }
    Ok(positions)
}

fn first_crossing(signal: &Signal, level: f64) -> Result<f64, WaveformError> {
    crossings(signal, level)?.first().copied().ok_or_else(|| {
        invalid(format!(
            "signal '{}' never crosses level {level}",
            signal.name
        ))
    })
}

/// Propagation delay between two signals at `level`.
///
/// Takes the first crossing of each signal and returns `second - first`, so a
/// signal that crosses later yields a positive delay. Errors when either
/// signal never crosses the level.
pub fn delay(first: &Signal, second: &Signal, level: f64) -> Result<f64, WaveformError> {
    let first_position = first_crossing(first, level)?;
    let second_position = first_crossing(second, level)?;
    Ok(second_position - first_position)
}

/// Resample the signal onto `new_axis` by linear interpolation.
///
/// `new_axis` must be non-empty, finite and monotonically nondecreasing so the
/// result is a valid signal. Points outside the source range clamp to the
/// nearest endpoint value. Name and unit are preserved.
pub fn resample(signal: &Signal, new_axis: &[f64]) -> Result<Signal, WaveformError> {
    validate(signal)?;
    validate_axis("resample axis", new_axis)?;
    let mut values = Vec::with_capacity(new_axis.len());
    for &x in new_axis {
        values.push(value_at(signal, x)?);
    }
    Ok(Signal {
        name: signal.name.clone(),
        unit: signal.unit.clone(),
        axis: new_axis.to_vec(),
        values,
    })
}

/// Restrict a signal to the axis interval `[start, stop]`.
///
/// The bounds are clamped to the source range and interpolated boundary
/// samples are added, so the result axis spans exactly the intersection. Errors
/// when the bounds are not finite, `start > stop`, or the window misses the
/// axis. Name and unit are preserved.
pub fn window(signal: &Signal, start: f64, stop: f64) -> Result<Signal, WaveformError> {
    validate(signal)?;
    if !start.is_finite() || !stop.is_finite() {
        return Err(invalid("window bounds must be finite"));
    }
    if start > stop {
        return Err(invalid(format!(
            "window start {start} is after stop {stop}"
        )));
    }
    let first = signal.axis[0];
    let last = signal.axis[signal.axis.len() - 1];
    let lower = start.max(first);
    let upper = stop.min(last);
    if lower > upper {
        return Err(invalid(format!(
            "window [{start}, {stop}] does not intersect the signal axis"
        )));
    }
    let mut axis = vec![lower];
    let mut values = vec![value_at(signal, lower)?];
    for (&x, &value) in signal.axis.iter().zip(&signal.values) {
        if x > lower && x < upper {
            axis.push(x);
            values.push(value);
        }
    }
    if upper > lower {
        axis.push(upper);
        values.push(value_at(signal, upper)?);
    }
    Ok(Signal {
        name: signal.name.clone(),
        unit: signal.unit.clone(),
        axis,
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sine(amplitude: f64, phase: f64, samples: usize) -> Signal {
        let axis: Vec<f64> = (0..samples)
            .map(|index| 2.0 * PI * index as f64 / (samples - 1) as f64)
            .collect();
        let values = axis.iter().map(|x| amplitude * (x + phase).sin()).collect();
        Signal {
            name: "sin".into(),
            unit: "V".into(),
            axis,
            values,
        }
    }

    fn ramp() -> Signal {
        Signal {
            name: "ramp".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 2.0],
            values: vec![0.0, 10.0, 20.0],
        }
    }

    #[test]
    fn validate_accepts_monotonic_signals_and_repeated_points() {
        validate(&ramp()).unwrap();
        let staircase = Signal {
            name: "stair".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 1.0, 2.0],
            values: vec![0.0, 10.0, 20.0, 30.0],
        };
        validate(&staircase).unwrap();
    }

    #[test]
    fn validate_rejects_mismatched_lengths() {
        let signal = Signal {
            name: "bad".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0],
            values: vec![0.0],
        };
        let error = validate(&signal).unwrap_err();
        assert_eq!(
            error.0,
            "signal 'bad' axis/value length mismatch: 2 versus 1"
        );
    }

    #[test]
    fn validate_rejects_empty_backward_and_nan_axes() {
        let empty = Signal {
            name: "empty".into(),
            unit: "V".into(),
            axis: vec![],
            values: vec![],
        };
        assert!(validate(&empty).is_err());
        let backward = Signal {
            name: "back".into(),
            unit: "V".into(),
            axis: vec![0.0, 2.0, 1.0],
            values: vec![0.0, 1.0, 2.0],
        };
        assert!(validate(&backward).is_err());
        let nan_axis = Signal {
            name: "nan".into(),
            unit: "V".into(),
            axis: vec![0.0, f64::NAN],
            values: vec![0.0, 1.0],
        };
        assert!(validate(&nan_axis).is_err());
    }

    #[test]
    fn derivative_of_sine_matches_cosine() {
        let signal = sine(1.0, 0.0, 2001);
        let result = derivative(&signal).unwrap();
        assert_eq!(result.axis, signal.axis);
        let step = 2.0 * PI / 2000.0;
        let last = result.values.len() - 1;
        for (index, (&x, &slope)) in result.axis.iter().zip(&result.values).enumerate() {
            let tolerance = if index == 0 || index == last {
                step
            } else {
                step * step
            };
            assert!(
                (slope - x.cos()).abs() < tolerance,
                "index {index}: slope {slope} vs cos {expected}",
                expected = x.cos()
            );
        }
    }

    #[test]
    fn derivative_rejects_repeated_axis_points_and_short_signals() {
        let repeated = Signal {
            name: "stair".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 1.0],
            values: vec![0.0, 1.0, 2.0],
        };
        assert!(derivative(&repeated).is_err());
        let single = Signal {
            name: "one".into(),
            unit: "V".into(),
            axis: vec![0.0],
            values: vec![1.0],
        };
        assert!(derivative(&single).is_err());
    }

    #[test]
    fn integral_of_sine_matches_analytic() {
        let signal = sine(1.0, 0.0, 2001);
        let result = integral(&signal).unwrap();
        assert_eq!(result.values[0], 0.0);
        for (&x, &area) in result.axis.iter().zip(&result.values) {
            let expected = 1.0 - x.cos();
            assert!(
                (area - expected).abs() < 1e-4,
                "at {x}: {area} vs {expected}"
            );
        }
    }

    #[test]
    fn integral_of_a_constant_is_exact() {
        let signal = Signal {
            name: "flat".into(),
            unit: "V".into(),
            axis: vec![0.0, 0.25, 0.5, 1.0],
            values: vec![2.5; 4],
        };
        let result = integral(&signal).unwrap();
        assert_eq!(result.values, vec![0.0, 0.625, 1.25, 2.5]);
        assert_eq!(result.values[3], 2.5 * (1.0 - 0.0));
    }

    #[test]
    fn crossings_of_sine_are_near_zero_pi_two_pi() {
        let mut signal = sine(1.0, 0.0, 2001);
        // sin(2*pi) in binary64 is a tiny negative residue, so the piecewise
        // linear samples never actually cross zero at the closing boundary.
        // Pin the period boundaries to the analytic zeros to sample the full
        // [0, 2*pi] period with exact endpoints.
        signal.values[0] = 0.0;
        let last = signal.values.len() - 1;
        signal.values[last] = 0.0;
        let positions = crossings(&signal, 0.0).unwrap();
        assert_eq!(positions.len(), 3);
        assert!(positions[0].abs() < 1e-12);
        assert!((positions[1] - PI).abs() < 1e-9);
        assert!((positions[2] - 2.0 * PI).abs() < 1e-9);
    }

    #[test]
    fn crossings_handle_exact_level_touches_and_direction() {
        let starts_on_level = Signal {
            name: "start".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0],
            values: vec![0.0, 1.0],
        };
        assert_eq!(crossings(&starts_on_level, 0.0).unwrap(), vec![0.0]);

        let touch = Signal {
            name: "touch".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 2.0],
            values: vec![1.0, 0.0, 1.0],
        };
        assert_eq!(crossings(&touch, 0.0).unwrap(), vec![1.0]);

        let falling = Signal {
            name: "fall".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0],
            values: vec![2.0, -2.0],
        };
        assert_eq!(crossings(&falling, 0.0).unwrap(), vec![0.5]);
    }

    #[test]
    fn value_at_interpolates_clamps_and_prefers_last_duplicate() {
        let signal = ramp();
        assert_eq!(value_at(&signal, 0.5).unwrap(), 5.0);
        assert_eq!(value_at(&signal, 1.0).unwrap(), 10.0);
        assert_eq!(value_at(&signal, 1.25).unwrap(), 12.5);
        assert_eq!(value_at(&signal, -2.0).unwrap(), 0.0);
        assert_eq!(value_at(&signal, 9.0).unwrap(), 20.0);
        let staircase = Signal {
            name: "stair".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 1.0, 2.0],
            values: vec![0.0, 10.0, 20.0, 30.0],
        };
        assert_eq!(value_at(&staircase, 1.0).unwrap(), 20.0);
    }

    #[test]
    fn delay_between_shifted_sines_is_the_shift() {
        let first = sine(1.0, 0.0, 2001);
        let second = sine(1.0, -0.5, 2001);
        let measured = delay(&first, &second, 0.0).unwrap();
        assert!((measured - 0.5).abs() < 1e-5, "delay {measured}");
    }

    #[test]
    fn delay_errors_when_a_signal_never_crosses() {
        let positive = Signal {
            name: "positive".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0],
            values: vec![1.0, 2.0],
        };
        let first = sine(1.0, 0.0, 101);
        assert!(delay(&first, &positive, 0.0).is_err());
        assert!(delay(&positive, &first, 0.0).is_err());
    }

    #[test]
    fn rms_of_sine_is_amplitude_over_sqrt_two() {
        let signal = sine(3.0, 0.0, 2001);
        let expected = 3.0 / 2.0_f64.sqrt();
        let measured = rms(&signal).unwrap();
        assert!(
            (measured - expected).abs() < 1e-6,
            "{measured} vs {expected}"
        );
    }

    #[test]
    fn mean_of_sine_over_a_period_is_zero() {
        let signal = sine(2.0, 0.0, 2001);
        assert!(mean(&signal).unwrap().abs() < 1e-6);
    }

    #[test]
    fn minimum_maximum_and_peak_to_peak() {
        let signal = Signal {
            name: "mixed".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 2.0, 3.0],
            values: vec![1.0, -2.0, 4.0, 0.0],
        };
        assert_eq!(minimum(&signal).unwrap(), -2.0);
        assert_eq!(maximum(&signal).unwrap(), 4.0);
        assert_eq!(peak_to_peak(&signal).unwrap(), 6.0);
    }

    #[test]
    fn weighted_statistics_reject_zero_span() {
        let signal = Signal {
            name: "flat".into(),
            unit: "V".into(),
            axis: vec![1.0, 1.0],
            values: vec![1.0, 2.0],
        };
        assert!(mean(&signal).is_err());
        assert!(rms(&signal).is_err());
    }

    #[test]
    fn resample_interpolates_and_clamps() {
        let result = resample(&ramp(), &[0.25, 0.5, 1.5, 5.0]).unwrap();
        assert_eq!(result.axis, vec![0.25, 0.5, 1.5, 5.0]);
        assert_eq!(result.values, vec![2.5, 5.0, 15.0, 20.0]);
        assert!(resample(&ramp(), &[1.0, 0.0]).is_err());
        assert!(resample(&ramp(), &[]).is_err());
    }

    #[test]
    fn window_clips_and_interpolates_boundaries() {
        let signal = Signal {
            name: "w".into(),
            unit: "V".into(),
            axis: vec![0.0, 1.0, 2.0, 3.0],
            values: vec![0.0, 1.0, 2.0, 3.0],
        };
        let clipped = window(&signal, -1.0, 1.5).unwrap();
        assert_eq!(clipped.axis, vec![0.0, 1.0, 1.5]);
        assert_eq!(clipped.values, vec![0.0, 1.0, 1.5]);
        let inner = window(&signal, 0.5, 2.5).unwrap();
        assert_eq!(inner.axis, vec![0.5, 1.0, 2.0, 2.5]);
        assert_eq!(inner.values, vec![0.5, 1.0, 2.0, 2.5]);
        let point = window(&signal, 1.0, 1.0).unwrap();
        assert_eq!(point.axis, vec![1.0]);
        assert_eq!(point.values, vec![1.0]);
    }

    #[test]
    fn window_rejects_reversed_or_disjoint_intervals() {
        let signal = ramp();
        assert!(window(&signal, 2.0, 1.0).is_err());
        assert!(window(&signal, 5.0, 6.0).is_err());
        assert!(window(&signal, f64::NAN, 1.0).is_err());
    }
}
