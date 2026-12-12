//! ngspice-`meas`-style measurement templates over the waveform cursors.
//!
//! Every template is a pure function of the visible signals and the A/B
//! cursors, so the inspector preview updates live as the cursors move.
//!
//! The measured window is `[min(A, B), max(A, B)]` clamped to the signal axis.
//! When the cursors coincide (shared mode) the whole trace is measured, which
//! is also what ngspice does without `FROM`/`TO`. Values come from
//! [`icstudio_waveform`] wherever the calculator has the operation
//! ([`icstudio_waveform::maximum`], [`minimum`], [`peak_to_peak`], [`mean`],
//! [`rms`], [`delay`], [`window`]); the edge and frequency templates use local
//! linear interpolation between samples, documented per template in
//! [`MeasurementTemplate::description`].
//!
//! The result axis unit is not part of the M1 result model, so X-axis results
//! report unit `x` and frequency reports `1/x`.

use icstudio_results::Signal;
use icstudio_waveform;

use crate::waveform_view::WaveformView;

/// One supported measurement template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasurementTemplate {
    /// Largest sample in the window.
    Max,
    /// Smallest sample in the window.
    Min,
    /// Peak-to-peak span in the window.
    PeakToPeak,
    /// Time-weighted mean over the window.
    Average,
    /// Time-weighted root mean square over the window.
    Rms,
    /// 10% to 90% rising edge time.
    RiseTime,
    /// 90% to 10% falling edge time.
    FallTime,
    /// Propagation delay between two signals at a level.
    Delay,
    /// Frequency from rising mid-level crossings.
    Frequency,
}

impl MeasurementTemplate {
    /// Templates in picker order.
    pub const ALL: [MeasurementTemplate; 9] = [
        MeasurementTemplate::Max,
        MeasurementTemplate::Min,
        MeasurementTemplate::PeakToPeak,
        MeasurementTemplate::Average,
        MeasurementTemplate::Rms,
        MeasurementTemplate::RiseTime,
        MeasurementTemplate::FallTime,
        MeasurementTemplate::Delay,
        MeasurementTemplate::Frequency,
    ];

    /// Stable template name, also used in element ids and provenance.
    pub fn name(self) -> &'static str {
        match self {
            MeasurementTemplate::Max => "max",
            MeasurementTemplate::Min => "min",
            MeasurementTemplate::PeakToPeak => "pp",
            MeasurementTemplate::Average => "avg",
            MeasurementTemplate::Rms => "rms",
            MeasurementTemplate::RiseTime => "rise_time",
            MeasurementTemplate::FallTime => "fall_time",
            MeasurementTemplate::Delay => "delay",
            MeasurementTemplate::Frequency => "frequency",
        }
    }

    /// Documented formula and the inputs it uses.
    pub fn description(self) -> &'static str {
        match self {
            MeasurementTemplate::Max => {
                "max: largest sample in the window (icstudio_waveform::maximum)"
            }
            MeasurementTemplate::Min => {
                "min: smallest sample in the window (icstudio_waveform::minimum)"
            }
            MeasurementTemplate::PeakToPeak => {
                "pp: max - min in the window (icstudio_waveform::peak_to_peak)"
            }
            MeasurementTemplate::Average => {
                "avg: integral(v dx) / (x_end - x_start) over the window \
                 (icstudio_waveform::mean); arithmetic sample mean when the window has zero span"
            }
            MeasurementTemplate::Rms => {
                "rms: sqrt(integral(v^2 dx) / (x_end - x_start)) over the window \
                 (icstudio_waveform::rms); sqrt(sample mean of v^2) when the window has zero span"
            }
            MeasurementTemplate::RiseTime => {
                "rise_time: 10% to 90% of the window min..max: first rising low crossing \
                 to the next rising high crossing, linearly interpolated between samples"
            }
            MeasurementTemplate::FallTime => {
                "fall_time: 90% to 10%: first falling high crossing to the next falling \
                 low crossing, linearly interpolated between samples"
            }
            MeasurementTemplate::Delay => {
                "delay: target first crossing - trigger first crossing at \
                 level = min + level * (max - min) of the trigger window \
                 (icstudio_waveform::delay)"
            }
            MeasurementTemplate::Frequency => {
                "frequency: 1 / mean period between rising mid-level crossings, \
                 mid = min + (max - min)/2"
            }
        }
    }

    /// Whether the result is an X-axis quantity (time for transient data).
    pub fn is_time(self) -> bool {
        matches!(
            self,
            MeasurementTemplate::RiseTime
                | MeasurementTemplate::FallTime
                | MeasurementTemplate::Delay
        )
    }
}

/// Live preview of one template.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasurementPreview {
    /// Template that produced the preview.
    pub template: MeasurementTemplate,
    /// Primary signal the template measured.
    pub signal: String,
    /// Target signal of a delay measurement.
    pub second_signal: Option<String>,
    /// Measured value, `None` when the template could not be evaluated.
    pub value: Option<f64>,
    /// Unit of the value: the signal unit, `x` for time, `1/x` for frequency.
    pub unit: String,
    /// Template, signals, and cursor/sample inputs the value used.
    pub provenance: String,
    /// Why no value was produced, when one was not.
    pub error: Option<String>,
}

/// Evaluates `template` over the visible signals and the current cursors.
pub fn preview(view: &WaveformView, template: MeasurementTemplate) -> MeasurementPreview {
    let Some(name) = primary_signal_name(view) else {
        return MeasurementPreview {
            template,
            signal: "none".to_string(),
            second_signal: None,
            value: None,
            unit: String::new(),
            provenance: format!("{}: no visible signal", template.name()),
            error: Some("no visible signal to measure".to_string()),
        };
    };
    let signal = view.signal(name).expect("a visible signal exists");
    let (windowed, window_text) = window_for(view, signal);
    let mut provenance = format!("{} · {name} · {window_text}", template.name());
    let mut second_signal: Option<String> = None;
    let (value, unit, error) = match template {
        MeasurementTemplate::Max => {
            outcome(icstudio_waveform::maximum(&windowed), signal.unit.as_str())
        }
        MeasurementTemplate::Min => {
            outcome(icstudio_waveform::minimum(&windowed), signal.unit.as_str())
        }
        MeasurementTemplate::PeakToPeak => outcome(
            icstudio_waveform::peak_to_peak(&windowed),
            signal.unit.as_str(),
        ),
        MeasurementTemplate::Average => match icstudio_waveform::mean(&windowed) {
            Ok(value) => (Some(value), signal.unit.clone(), None),
            Err(error) => (
                arithmetic_mean(&windowed),
                signal.unit.clone(),
                Some(format!(
                    "{}; fell back to the arithmetic sample mean",
                    error.0
                )),
            ),
        },
        MeasurementTemplate::Rms => match icstudio_waveform::rms(&windowed) {
            Ok(value) => (Some(value), signal.unit.clone(), None),
            Err(error) => (
                root_mean_square(&windowed),
                signal.unit.clone(),
                Some(format!(
                    "{}; fell back to sqrt(sample mean of v^2)",
                    error.0
                )),
            ),
        },
        MeasurementTemplate::RiseTime | MeasurementTemplate::FallTime => {
            let rising = template == MeasurementTemplate::RiseTime;
            edge_time(&windowed, rising, &mut provenance)
        }
        MeasurementTemplate::Delay => {
            let level = view.measurement().level;
            match secondary_signal_name(view, name) {
                Some(target_name) => {
                    second_signal = Some(target_name.to_string());
                    let target = view.signal(target_name).expect("a visible signal exists");
                    let (target_windowed, target_text) = window_for(view, target);
                    provenance.push_str(&format!(" · target {target_name} · {target_text}"));
                    match (
                        icstudio_waveform::minimum(&windowed),
                        icstudio_waveform::maximum(&windowed),
                    ) {
                        (Ok(min), Ok(max)) if max > min => {
                            let absolute = min + level * (max - min);
                            provenance
                                .push_str(&format!(" · level {absolute} ({:.0}%)", level * 100.0));
                            outcome(
                                icstudio_waveform::delay(&windowed, &target_windowed, absolute),
                                "x",
                            )
                        }
                        _ => (
                            None,
                            "x".to_string(),
                            Some("trigger window has no value span".to_string()),
                        ),
                    }
                }
                None => (
                    None,
                    "x".to_string(),
                    Some("delay needs two visible signals".to_string()),
                ),
            }
        }
        MeasurementTemplate::Frequency => {
            let mid = match (
                icstudio_waveform::minimum(&windowed),
                icstudio_waveform::maximum(&windowed),
            ) {
                (Ok(min), Ok(max)) if max > min => min + 0.5 * (max - min),
                _ => {
                    return MeasurementPreview {
                        template,
                        signal: name.to_string(),
                        second_signal,
                        value: None,
                        unit: "1/x".to_string(),
                        provenance,
                        error: Some("window has no value span".to_string()),
                    };
                }
            };
            provenance.push_str(&format!(" · mid level {mid}"));
            let mut crossings = Vec::new();
            let mut after = f64::NEG_INFINITY;
            while let Some(position) = directional_crossing(&windowed, mid, true, after) {
                crossings.push(position);
                after = position;
            }
            if crossings.len() < 2 {
                (
                    None,
                    "1/x".to_string(),
                    Some("fewer than two rising mid-level crossings".to_string()),
                )
            } else {
                let period =
                    (crossings[crossings.len() - 1] - crossings[0]) / (crossings.len() - 1) as f64;
                if period > 0.0 {
                    (Some(1.0 / period), "1/x".to_string(), None)
                } else {
                    (
                        None,
                        "1/x".to_string(),
                        Some("rising crossings coincide".to_string()),
                    )
                }
            }
        }
    };
    MeasurementPreview {
        template,
        signal: name.to_string(),
        second_signal,
        value,
        unit,
        provenance,
        error,
    }
}

/// Wraps one calculator result as `(value, unit, error)`.
fn outcome(
    result: Result<f64, icstudio_waveform::WaveformError>,
    unit: &str,
) -> (Option<f64>, String, Option<String>) {
    match result {
        Ok(value) => (Some(value), unit.to_string(), None),
        Err(error) => (None, unit.to_string(), Some(error.0)),
    }
}

/// Primary signal: the selected one when visible, else the first visible.
fn primary_signal_name(view: &WaveformView) -> Option<&str> {
    if let Some(selected) = view.selected().filter(|name| view.is_visible(name)) {
        return Some(selected);
    }
    view.visible().first().copied()
}

/// First visible signal that is not the primary one.
fn secondary_signal_name<'a>(view: &'a WaveformView, primary: &str) -> Option<&'a str> {
    view.visible()
        .into_iter()
        .find(|candidate| *candidate != primary)
}

/// Restricts `signal` to the cursor window and describes the inputs used.
///
/// Coincident cursors (shared mode) select the whole trace. A window that does
/// not intersect the axis also falls back to the whole trace, with the reason
/// recorded in the text.
fn window_for(view: &WaveformView, signal: &Signal) -> (Signal, String) {
    let a = view.cursors().a();
    let b = view.cursors().b();
    if a != b {
        let (low, high) = if a < b { (a, b) } else { (b, a) };
        match icstudio_waveform::window(signal, low, high) {
            Ok(windowed) => {
                let samples = windowed.values.len();
                return (
                    windowed,
                    format!("window [{low}, {high}] from cursors A={a}, B={b} ({samples} samples)"),
                );
            }
            Err(error) => {
                return (
                    signal.clone(),
                    format!(
                        "whole trace (cursors A={a}, B={b} miss the axis: {})",
                        error.0
                    ),
                );
            }
        }
    }
    let range = match (signal.axis.first(), signal.axis.last()) {
        (Some(first), Some(last)) => format!("[{first}, {last}]"),
        _ => "empty".to_string(),
    };
    (
        signal.clone(),
        format!(
            "whole trace {range} from cursors A=B={a} ({} samples)",
            signal.values.len()
        ),
    )
}

/// First crossing of `level` in the wanted direction strictly after `after`,
/// linearly interpolated between samples.
///
/// A segment ending exactly on the level reports its end sample, matching
/// [`icstudio_waveform::crossings`]; a signal that starts on the level and
/// departs in the wanted direction reports its first sample.
///
/// Visible within the crate so the eye-diagram fold in
/// [`crate::waveform_view`] estimates its period from exactly the same
/// rising-crossing logic as the frequency template.
pub(crate) fn directional_crossing(
    signal: &Signal,
    level: f64,
    rising: bool,
    after: f64,
) -> Option<f64> {
    let (axis, values) = (&signal.axis, &signal.values);
    if axis.len() < 2 {
        return None;
    }
    if axis[0] > after && values[0] == level {
        let departs = if rising {
            values[1] > level
        } else {
            values[1] < level
        };
        if departs {
            return Some(axis[0]);
        }
    }
    for index in 0..axis.len() - 1 {
        let (x0, x1) = (axis[index], axis[index + 1]);
        let (v0, v1) = (values[index], values[index + 1]);
        let crossed = if rising {
            v0 < level && v1 >= level
        } else {
            v0 > level && v1 <= level
        };
        if !crossed {
            continue;
        }
        let position = if v1 == level {
            x1
        } else if x1 == x0 {
            x0
        } else {
            x0 + (level - v0) * (x1 - x0) / (v1 - v0)
        };
        if position > after {
            return Some(position);
        }
    }
    None
}

/// 10%/90% (rising) or 90%/10% (falling) edge time by linear interpolation.
fn edge_time(
    signal: &Signal,
    rising: bool,
    provenance: &mut String,
) -> (Option<f64>, String, Option<String>) {
    let unit = "x".to_string();
    let (Ok(min), Ok(max)) = (
        icstudio_waveform::minimum(signal),
        icstudio_waveform::maximum(signal),
    ) else {
        return (None, unit, Some("window has no finite samples".to_string()));
    };
    if max <= min {
        return (None, unit, Some("window has no value span".to_string()));
    }
    let span = max - min;
    let low = min + 0.1 * span;
    let high = min + 0.9 * span;
    provenance.push_str(&format!(" · low {low} (10%) · high {high} (90%)"));
    // The edge ends at the first crossing into the final level; its start is
    // the last crossing of the initial level before that, so an edge clipped
    // by the window start is reported as missing rather than measured wrong.
    let (start_level, end_level) = if rising { (low, high) } else { (high, low) };
    let Some(end) = directional_crossing(signal, end_level, rising, f64::NEG_INFINITY) else {
        return (
            None,
            unit,
            Some(format!(
                "no {} crossing of {end_level}",
                if rising { "rising" } else { "falling" }
            )),
        );
    };
    match last_crossing_before(signal, start_level, rising, end) {
        Some(start) => (Some(end - start), unit, None),
        None => (
            None,
            unit,
            Some(format!(
                "no {} crossing of {start_level} before {end}",
                if rising { "rising" } else { "falling" }
            )),
        ),
    }
}

/// Last crossing of `level` in the wanted direction strictly before `before`.
fn last_crossing_before(signal: &Signal, level: f64, rising: bool, before: f64) -> Option<f64> {
    let (axis, values) = (&signal.axis, &signal.values);
    if axis.len() < 2 {
        return None;
    }
    let mut found = None;
    if values[0] == level {
        let departs = if rising {
            values[1] > level
        } else {
            values[1] < level
        };
        if departs && axis[0] < before {
            found = Some(axis[0]);
        }
    }
    for index in 0..axis.len() - 1 {
        let (x0, x1) = (axis[index], axis[index + 1]);
        let (v0, v1) = (values[index], values[index + 1]);
        let crossed = if rising {
            v0 < level && v1 >= level
        } else {
            v0 > level && v1 <= level
        };
        if !crossed {
            continue;
        }
        let position = if v1 == level {
            x1
        } else if x1 == x0 {
            x0
        } else {
            x0 + (level - v0) * (x1 - x0) / (v1 - v0)
        };
        if position >= before {
            break;
        }
        found = Some(position);
    }
    found
}

/// Arithmetic mean of the samples (documented fallback of `avg`).
fn arithmetic_mean(signal: &Signal) -> Option<f64> {
    if signal.values.is_empty() {
        return None;
    }
    Some(signal.values.iter().sum::<f64>() / signal.values.len() as f64)
}

/// Root mean square of the samples (documented fallback of `rms`).
fn root_mean_square(signal: &Signal) -> Option<f64> {
    if signal.values.is_empty() {
        return None;
    }
    Some(
        (signal.values.iter().map(|value| value * value).sum::<f64>() / signal.values.len() as f64)
            .sqrt(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_results::{ResultSet, RunManifest, Signal};
    use std::f64::consts::PI;

    use crate::waveform_view::CursorId;

    fn manifest() -> RunManifest {
        RunManifest {
            run_id: "measure-1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 1,
            analysis: "transient".to_string(),
            input_hash: "measure".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        }
    }

    fn view(signals: impl IntoIterator<Item = Signal>) -> WaveformView {
        WaveformView::new(ResultSet::new(manifest(), signals).expect("valid fixture"))
    }

    /// One sine period over `[0, 2*pi]`.
    fn sine(name: &str, phase: f64, samples: usize) -> Signal {
        let axis: Vec<f64> = (0..samples)
            .map(|index| 2.0 * PI * index as f64 / (samples - 1) as f64)
            .collect();
        let values: Vec<f64> = axis.iter().map(|x| (x + phase).sin()).collect();
        Signal {
            name: name.to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    /// RC step `1 - exp(-t)` over ten time constants.
    fn rc(samples: usize) -> Signal {
        let axis: Vec<f64> = (0..samples)
            .map(|index| 10.0 * index as f64 / (samples - 1) as f64)
            .collect();
        let values = axis.iter().map(|t| 1.0 - (-t).exp()).collect();
        Signal {
            name: "v(out)".to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    fn value(view: &WaveformView, template: MeasurementTemplate) -> f64 {
        let preview = preview(view, template);
        preview
            .value
            .unwrap_or_else(|| panic!("{}: {:?}", template.name(), preview.error))
    }

    #[test]
    fn templates_are_unique_and_documented() {
        let names: std::collections::BTreeSet<&str> = MeasurementTemplate::ALL
            .iter()
            .map(|template| template.name())
            .collect();
        assert_eq!(names.len(), MeasurementTemplate::ALL.len());
        for template in MeasurementTemplate::ALL {
            assert!(!template.description().is_empty(), "{template:?}");
        }
    }

    #[test]
    fn max_min_pp_avg_rms_of_a_sine_match_analytic() {
        let view = view([sine("v(in)", 0.0, 2001)]);
        assert!((value(&view, MeasurementTemplate::Max) - 1.0).abs() < 1e-5);
        assert!((value(&view, MeasurementTemplate::Min) + 1.0).abs() < 1e-5);
        assert!((value(&view, MeasurementTemplate::PeakToPeak) - 2.0).abs() < 1e-5);
        assert!(value(&view, MeasurementTemplate::Average).abs() < 1e-6);
        let expected_rms = std::f64::consts::FRAC_1_SQRT_2;
        assert!((value(&view, MeasurementTemplate::Rms) - expected_rms).abs() < 1e-6);
    }

    #[test]
    fn rise_and_fall_time_of_a_sine_match_analytic() {
        // -cos starts at the minimum, so both edges are fully inside the window.
        let view = view([sine("v(in)", -PI / 2.0, 2001)]);
        let expected = 2.0 * 0.8f64.asin();
        assert!((value(&view, MeasurementTemplate::RiseTime) - expected).abs() < 1e-3);
        assert!((value(&view, MeasurementTemplate::FallTime) - expected).abs() < 1e-3);
    }

    #[test]
    fn rise_time_of_an_rc_step_matches_ln9() {
        let view = view([rc(1001)]);
        assert!((value(&view, MeasurementTemplate::RiseTime) - 9f64.ln()).abs() < 1e-3);
    }

    #[test]
    fn frequency_of_a_sine_matches_analytic() {
        // Pin the period boundaries to exact zeros so both rising crossings of
        // the mid level exist in the sampled data.
        let mut signal = sine("v(in)", 0.0, 2001);
        signal.values[0] = 0.0;
        let last = signal.values.len() - 1;
        signal.values[last] = 0.0;
        let view = view([signal]);
        assert!((value(&view, MeasurementTemplate::Frequency) - 0.5 / PI).abs() < 1e-9);
    }

    #[test]
    fn delay_between_shifted_sines_is_the_shift() {
        let view = view([sine("v(in)", 0.0, 2001), sine("v(out)", -0.5, 2001)]);
        let preview = preview(&view, MeasurementTemplate::Delay);
        assert_eq!(preview.signal, "v(in)");
        assert_eq!(preview.second_signal.as_deref(), Some("v(out)"));
        let delay = preview.value.expect("delay");
        assert!((delay - 0.5).abs() < 1e-4, "{delay}");
    }

    #[test]
    fn cursor_window_restricts_the_measurement() {
        let mut view = view([sine("v(in)", 0.0, 2001)]);
        // A window over the first quarter period has half the peak-to-peak.
        view.toggle_cursor_shared();
        view.set_cursor_x(CursorId::A, 0.0);
        view.set_cursor_x(CursorId::B, PI / 2.0);
        let peak_to_peak = value(&view, MeasurementTemplate::PeakToPeak);
        assert!((peak_to_peak - 1.0).abs() < 1e-3, "{peak_to_peak}");
        let preview = preview(&view, MeasurementTemplate::PeakToPeak);
        assert!(
            preview.provenance.contains("window"),
            "{}",
            preview.provenance
        );
        assert!(
            preview.provenance.contains("cursors A=0"),
            "{}",
            preview.provenance
        );
    }

    #[test]
    fn measurements_are_unaffected_by_strip_and_log_modes() {
        use crate::waveform_view::{LayoutMode, ScaleMode};

        let mut view = view([sine("v(in)", 0.0, 2001)]);
        let before = preview(&view, MeasurementTemplate::PeakToPeak);
        assert!((before.value.expect("pp") - 2.0).abs() < 1e-5);

        view.set_layout_mode(LayoutMode::Strips);
        view.set_scale_mode(ScaleMode::LogDb);
        // Measurements run on raw samples, so the preview is identical.
        assert_eq!(preview(&view, MeasurementTemplate::PeakToPeak), before);
        let max = preview(&view, MeasurementTemplate::Max);
        assert!((max.value.expect("max") - 1.0).abs() < 1e-5);
        assert_eq!(max.unit, "V");
    }

    #[test]
    fn no_visible_signal_reports_an_error() {
        let view = view([]);
        let preview = preview(&view, MeasurementTemplate::Max);
        assert_eq!(preview.signal, "none");
        assert!(preview.value.is_none());
        assert!(preview.error.is_some());
    }

    #[test]
    fn delay_with_one_signal_reports_an_error() {
        let view = view([sine("v(in)", 0.0, 101)]);
        let preview = preview(&view, MeasurementTemplate::Delay);
        assert!(preview.value.is_none());
        assert_eq!(
            preview.error.as_deref(),
            Some("delay needs two visible signals")
        );
    }
}
