//! Pure waveform view model over exact result signals.
//!
//! Visibility, selection, per-signal statistics, and normalized plotting are
//! all computed here with no gpui types, so the model is fully unit-testable;
//! the workbench only paints what it describes.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_results::{ResultSet, Signal};
use icstudio_waveform::{WaveformError, value_at};

use crate::waveform_measure::{MeasurementTemplate, directional_crossing};

/// Inset kept between the plotted data and the edge of the plot rectangle.
pub const PLOT_PADDING: f32 = 8.0;

/// Lower clamp of the log (dB) scale, in decibels.
///
/// A zero (or vanishingly small) sample maps to this floor rather than to
/// negative infinity, so an all-zero signal still plots inside the rectangle.
pub const LOG_DB_FLOOR: f64 = -80.0;

/// Per-strip padding in [`LayoutMode::Strips`], as a fraction of one strip
/// slot's height inset at each of the slot's top and bottom edges.
///
/// The overall `[0, 1]` height is divided into equal slots (one per visible
/// signal, in sorted order, first signal at the top); each slot's usable band
/// is the slot shrunk by this fraction at both edges, so neighbouring bands
/// are separated by twice the padding.
pub const STRIP_PADDING_FRACTION: f64 = 0.05;

/// Maximum number of periods folded into one eye diagram.
///
/// [`WaveformView::eye_series`] returns at most this many per-period series,
/// counting from the first rising mid-level crossing; later periods of a
/// longer capture are omitted, not folded in.
pub const MAX_EYE_PERIODS: usize = 64;

/// Maximum number of points folded into one eye diagram, across all periods.
///
/// [`WaveformView::eye_series`] stops adding points once this cap is reached
/// (the cycle in progress is returned truncated and later cycles are
/// omitted), so a dense capture cannot produce an unbounded eye.
pub const MAX_EYE_POINTS: usize = 100_000;

/// Largest explicit histogram bin count accepted by [`histogram`].
pub const MAX_HISTOGRAM_BINS: usize = 4096;

/// Upper clamp of the default histogram bin count (see [`histogram`]).
pub const MAX_DEFAULT_HISTOGRAM_BINS: usize = 128;

/// Vertical scale applied before normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScaleMode {
    /// Raw sample values over their value range (the original behaviour).
    #[default]
    Linear,
    /// `20 * log10(|v| / ref)` decibels, clamped below at [`LOG_DB_FLOOR`];
    /// `ref` is the signal's own largest absolute sample, so a peak sample
    /// sits at 0 dB and half amplitude at about -6.02 dB.
    LogDb,
}

impl ScaleMode {
    /// Visible name, also used by the mode toggles.
    pub fn label(self) -> &'static str {
        match self {
            ScaleMode::Linear => "Linear",
            ScaleMode::LogDb => "dB",
        }
    }

    /// The other scale mode.
    pub fn toggled(self) -> Self {
        match self {
            ScaleMode::Linear => ScaleMode::LogDb,
            ScaleMode::LogDb => ScaleMode::Linear,
        }
    }
}

/// How visible signals share the plot height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutMode {
    /// Every signal is normalized over the union of the visible ranges and
    /// drawn on the same axes (the original behaviour).
    #[default]
    Overlay,
    /// Each visible signal gets its own horizontal band of equal height, in
    /// sorted order (first signal at the top), normalized over that signal's
    /// own range; see [`STRIP_PADDING_FRACTION`].
    Strips,
}

impl LayoutMode {
    /// Visible name, also used by the mode toggles.
    pub fn label(self) -> &'static str {
        match self {
            LayoutMode::Overlay => "Overlay",
            LayoutMode::Strips => "Strips",
        }
    }

    /// The other layout mode.
    pub fn toggled(self) -> Self {
        match self {
            LayoutMode::Overlay => LayoutMode::Strips,
            LayoutMode::Strips => LayoutMode::Overlay,
        }
    }
}

/// One strip's band and value axis, for separator/axis-label painting.
///
/// `y_min`/`y_max` are in the same normalized mathematical space as
/// [`WaveformView::normalized`] (`0` at the bottom, `1` at the top; the
/// workbench inverts them for screen coordinates), so the strip ranges and
/// the points of that signal always agree. `value_min`/`value_max` are the
/// axis extremes the band maps to: the signal's raw min/max in linear mode,
/// or [`LOG_DB_FLOOR`]..0 dB in log mode.
#[derive(Debug, Clone, PartialEq)]
pub struct StripRange {
    /// Signal owning the strip.
    pub signal: String,
    /// Bottom of the band in normalized `[0, 1]` space.
    pub y_min: f64,
    /// Top of the band in normalized `[0, 1]` space.
    pub y_max: f64,
    /// Value (or dB) at the bottom of the band.
    pub value_min: f64,
    /// Value (or dB) at the top of the band.
    pub value_max: f64,
}

/// A point in plot-rectangle coordinates (origin at the top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveformPoint {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

/// Bounded statistics of one signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalStats {
    /// Number of stored samples.
    pub samples: usize,
    /// Smallest sample value.
    pub min: f64,
    /// Largest sample value.
    pub max: f64,
    /// Arithmetic mean.
    pub mean: f64,
    /// Root mean square.
    pub rms: f64,
}

/// Distribution of one signal's finite samples over equal-width value bins.
///
/// Produced by [`histogram`]. `edges` has one more entry than `counts`
/// (`counts[i]` counts the samples in `[edges[i], edges[i + 1])`, with the
/// maximum sample falling in the last bin), except that a constant signal
/// yields a single bin whose two edges are both that constant value.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    /// Bin edges from `min` to `max`, inclusive at both ends.
    pub edges: Vec<f64>,
    /// Sample count per bin.
    pub counts: Vec<u64>,
    /// Smallest finite sample.
    pub min: f64,
    /// Largest finite sample.
    pub max: f64,
    /// Arithmetic mean of the finite samples.
    pub mean: f64,
    /// Median of the finite samples: the middle value of the sorted finite
    /// samples, or the average of the two middle values for an even count.
    pub median: f64,
    /// Population standard deviation of the finite samples,
    /// `sqrt(sum((x - mean)^2) / n)` over the `n` finite samples (0 for a
    /// single sample or a constant signal).
    pub stddev: f64,
    /// Samples excluded because they were not finite (NaN or infinite).
    pub skipped_non_finite: u64,
}

/// Active measurement template and the level fraction its thresholds use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasurementSelection {
    /// Chosen ngspice-`meas`-style template.
    pub template: MeasurementTemplate,
    /// Fraction of the window value span, in `[0, 1]`, used for the delay and
    /// mid-level thresholds.
    pub level: f64,
}

impl Default for MeasurementSelection {
    fn default() -> Self {
        MeasurementSelection {
            template: MeasurementTemplate::Max,
            level: 0.5,
        }
    }
}

/// Visibility, selection, cursor, and plotting state over one result set.
#[derive(Debug, Clone)]
pub struct WaveformView {
    results: ResultSet,
    hidden: BTreeSet<String>,
    selected: Option<String>,
    cursors: CursorPair,
    measurement: MeasurementSelection,
    scale: ScaleMode,
    layout: LayoutMode,
    /// Eye-diagram overlay on/off. Kept separate from `scale`/`layout` so
    /// toggling eye mode off restores the previous plot mode exactly.
    eye: bool,
    /// Signal fixed as the eye target when eye mode was entered.
    eye_signal: Option<String>,
    /// Histogram overlay on/off. Kept separate from `scale`/`layout`/`eye`
    /// so toggling the histogram off restores the previous rendering
    /// (including an active eye diagram) exactly.
    histogram: bool,
    /// Signal fixed as the histogram target when histogram mode was entered.
    histogram_signal: Option<String>,
}

impl WaveformView {
    /// Wraps a result set; every signal starts visible and nothing is selected.
    /// Both cursors start shared at the middle of the visible X range.
    pub fn new(results: ResultSet) -> Self {
        let mut view = WaveformView {
            results,
            hidden: BTreeSet::new(),
            selected: None,
            cursors: CursorPair::default(),
            measurement: MeasurementSelection::default(),
            scale: ScaleMode::default(),
            layout: LayoutMode::default(),
            eye: false,
            eye_signal: None,
            histogram: false,
            histogram_signal: None,
        };
        if let Some((min, max)) = view.x_range() {
            view.cursors.set_x(CursorId::A, min + 0.5 * (max - min));
        }
        view
    }

    /// The wrapped result set.
    pub fn results(&self) -> &ResultSet {
        &self.results
    }

    /// Every signal name, sorted (the result map is ordered).
    pub fn signals(&self) -> Vec<&str> {
        self.results.signals().keys().map(String::as_str).collect()
    }

    /// Visible signal names, sorted.
    pub fn visible(&self) -> Vec<&str> {
        self.signals()
            .into_iter()
            .filter(|name| self.is_visible(name))
            .collect()
    }

    /// Whether `name` exists and has not been toggled off.
    pub fn is_visible(&self, name: &str) -> bool {
        self.results.signals().contains_key(name) && !self.hidden.contains(name)
    }

    /// Flips the visibility of a known signal; unknown names are a no-op.
    pub fn toggle(&mut self, name: &str) {
        if !self.results.signals().contains_key(name) {
            return;
        }
        if !self.hidden.remove(name) {
            self.hidden.insert(name.to_string());
        }
    }

    /// Makes every signal visible.
    pub fn show_all(&mut self) {
        self.hidden.clear();
    }

    /// Hides every signal.
    pub fn hide_all(&mut self) {
        self.hidden = self.results.signals().keys().cloned().collect();
    }

    /// Shows only `name`; unknown names are a no-op.
    pub fn show_only(&mut self, name: &str) {
        if !self.results.signals().contains_key(name) {
            return;
        }
        self.hidden = self
            .results
            .signals()
            .keys()
            .filter(|candidate| candidate.as_str() != name)
            .cloned()
            .collect();
    }

    /// The selected signal, if any.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Selects a known signal; unknown names are ignored.
    pub fn select(&mut self, name: &str) {
        if self.results.signals().contains_key(name) {
            self.selected = Some(name.to_string());
        }
    }

    /// One stored signal by name.
    pub fn signal(&self, name: &str) -> Option<&Signal> {
        self.results.signals().get(name)
    }

    /// Min/max/mean/rms over a signal's samples, or `None` for an unknown or
    /// empty signal.
    pub fn stats(&self, name: &str) -> Option<SignalStats> {
        let values = &self.signal(name)?.values;
        if values.is_empty() {
            return None;
        }
        let samples = values.len();
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut sum = 0.0;
        let mut squares = 0.0;
        for value in values {
            min = min.min(*value);
            max = max.max(*value);
            sum += value;
            squares += value * value;
        }
        Some(SignalStats {
            samples,
            min,
            max,
            mean: sum / samples as f64,
            rms: (squares / samples as f64).sqrt(),
        })
    }

    /// Union of the visible signals' axis ranges.
    pub fn x_range(&self) -> Option<(f64, f64)> {
        let mut range: Option<(f64, f64)> = None;
        for name in self.visible() {
            let Some(signal) = self.signal(name) else {
                continue;
            };
            let (Some(first), Some(last)) = (signal.axis.first(), signal.axis.last()) else {
                continue;
            };
            range = Some(match range {
                Some((low, high)) => (low.min(*first), high.max(*last)),
                None => (*first, *last),
            });
        }
        range
    }

    /// Union of the visible signals' value ranges.
    pub fn y_range(&self) -> Option<(f64, f64)> {
        let mut range: Option<(f64, f64)> = None;
        for name in self.visible() {
            let Some(signal) = self.signal(name) else {
                continue;
            };
            for value in &signal.values {
                if !value.is_finite() {
                    continue;
                }
                range = Some(match range {
                    Some((low, high)) => (low.min(*value), high.max(*value)),
                    None => (*value, *value),
                });
            }
        }
        range
    }

    /// Vertical scale mode; starts at [`ScaleMode::Linear`].
    pub fn scale_mode(&self) -> ScaleMode {
        self.scale
    }

    /// Horizontal layout mode; starts at [`LayoutMode::Overlay`].
    pub fn layout_mode(&self) -> LayoutMode {
        self.layout
    }

    /// Sets the vertical scale mode. Cursors and measurements (computed on
    /// raw data) are unaffected.
    pub fn set_scale_mode(&mut self, scale: ScaleMode) {
        self.scale = scale;
    }

    /// Sets the horizontal layout mode. Cursors and measurements (computed
    /// on raw data) are unaffected.
    pub fn set_layout_mode(&mut self, layout: LayoutMode) {
        self.layout = layout;
    }

    /// Flips between linear and log (dB) scale.
    pub fn toggle_scale_mode(&mut self) {
        self.scale = self.scale.toggled();
    }

    /// Flips between overlay and strips layout.
    pub fn toggle_layout_mode(&mut self) {
        self.layout = self.layout.toggled();
    }

    /// Largest absolute finite sample of `name`, the dB reference of that
    /// signal (its strip's reference in strips mode, its own in overlay).
    fn signal_max_abs(&self, name: &str) -> Option<f64> {
        let signal = self.signal(name)?;
        let mut reference: Option<f64> = None;
        for value in &signal.values {
            if value.is_finite() {
                let magnitude = value.abs();
                reference = Some(match reference {
                    Some(current) => current.max(magnitude),
                    None => magnitude,
                });
            }
        }
        reference
    }

    /// Decibel span actually present in `name`'s finite samples under
    /// [`to_db`] with the signal's own peak as reference: the peak itself is
    /// 0 dB and the smallest mapped sample (zero clamps to
    /// [`LOG_DB_FLOOR`]) is the low end. Returns `None` for an unknown signal
    /// or one without finite samples; an all-zero signal spans just the
    /// floor.
    pub fn db_range(&self, name: &str) -> Option<(f64, f64)> {
        let reference = self.signal_max_abs(name)?;
        if reference <= 0.0 {
            return Some((LOG_DB_FLOOR, LOG_DB_FLOOR));
        }
        let signal = self.signal(name)?;
        let mut span: Option<(f64, f64)> = None;
        for value in &signal.values {
            if !value.is_finite() {
                continue;
            }
            let db = to_db(*value, reference);
            span = Some(match span {
                Some((low, high)) => (low.min(db), high.max(db)),
                None => (db, db),
            });
        }
        span
    }

    /// [`Self::db_range`] for every visible signal that has one.
    pub fn db_ranges(&self) -> BTreeMap<String, (f64, f64)> {
        self.visible()
            .into_iter()
            .filter_map(|name| self.db_range(name).map(|range| (name.to_string(), range)))
            .collect()
    }

    /// Per-strip bands and axis ranges in strips mode, in sorted signal
    /// order (first signal at the top of the normalized space).
    ///
    /// Empty in overlay mode. Bands are equal-height slots of `[0, 1]`
    /// shrunk by [`STRIP_PADDING_FRACTION`] at each edge, hence disjoint
    /// with a padding gap between neighbours. `value_min`/`value_max` are
    /// the signal's raw extremes in linear mode and
    /// [`LOG_DB_FLOOR`]..0 dB in log mode (just the floor for an all-zero
    /// signal, whose samples all map there).
    pub fn strip_ranges(&self) -> Vec<StripRange> {
        if self.layout != LayoutMode::Strips {
            return Vec::new();
        }
        let visible = self.visible();
        let bands = strip_bands(visible.len());
        visible
            .into_iter()
            .zip(bands)
            .map(|(name, (y_min, y_max))| {
                let (value_min, value_max) = match self.scale {
                    ScaleMode::Linear => self
                        .signal(name)
                        .and_then(finite_range)
                        .unwrap_or((0.0, 0.0)),
                    ScaleMode::LogDb => match self.signal_max_abs(name) {
                        Some(reference) if reference > 0.0 => (LOG_DB_FLOOR, 0.0),
                        _ => (LOG_DB_FLOOR, LOG_DB_FLOOR),
                    },
                };
                StripRange {
                    signal: name.to_string(),
                    y_min,
                    y_max,
                    value_min,
                    value_max,
                }
            })
            .collect()
    }

    /// Points per visible signal normalized to `[0,1]` on both axes, in
    /// mathematical orientation (`min` is 0, `max` is 1).
    ///
    /// Overlay+linear (the default) is exactly the original behaviour: both
    /// axes span the union of the visible ranges and degenerate ranges map
    /// to 0.5. Overlay+log maps each sample's decibels (per-signal peak as
    /// reference, [`LOG_DB_FLOOR`]..0) onto `[0, 1]`. Strips puts each
    /// signal's points inside its own band (see [`Self::strip_ranges`]),
    /// normalized by that signal's range (or its decibels in log mode), so
    /// a small signal is full-height in its strip even when it is tiny in
    /// the overlay. Non-finite samples map to the middle of the axis/band,
    /// as [`normalize`] has always done.
    pub fn normalized(&self) -> BTreeMap<String, Vec<WaveformPoint>> {
        let mut plotted = BTreeMap::new();
        if self.layout == LayoutMode::Overlay && self.scale == ScaleMode::Linear {
            let (Some((x_min, x_max)), Some((y_min, y_max))) = (self.x_range(), self.y_range())
            else {
                return plotted;
            };
            for name in self.visible() {
                let Some(signal) = self.signal(name) else {
                    continue;
                };
                let points = signal
                    .axis
                    .iter()
                    .zip(signal.values.iter())
                    .map(|(x, y)| WaveformPoint {
                        x: normalize(*x, x_min, x_max) as f32,
                        y: normalize(*y, y_min, y_max) as f32,
                    })
                    .collect();
                plotted.insert(name.to_string(), points);
            }
            return plotted;
        }
        let Some((x_min, x_max)) = self.x_range() else {
            return plotted;
        };
        match self.layout {
            LayoutMode::Overlay => {
                // Log scale: each signal against its own peak reference.
                for name in self.visible() {
                    let Some(signal) = self.signal(name) else {
                        continue;
                    };
                    let reference = self.signal_max_abs(name).unwrap_or(0.0);
                    let points = signal
                        .axis
                        .iter()
                        .zip(signal.values.iter())
                        .map(|(x, y)| WaveformPoint {
                            x: normalize(*x, x_min, x_max) as f32,
                            y: if y.is_finite() {
                                normalize_db(to_db(*y, reference)) as f32
                            } else {
                                0.5
                            },
                        })
                        .collect();
                    plotted.insert(name.to_string(), points);
                }
            }
            LayoutMode::Strips => {
                for strip in self.strip_ranges() {
                    let Some(signal) = self.signal(&strip.signal) else {
                        continue;
                    };
                    let reference = self.signal_max_abs(&strip.signal).unwrap_or(0.0);
                    let linear = finite_range(signal);
                    let band_height = strip.y_max - strip.y_min;
                    let points = signal
                        .axis
                        .iter()
                        .zip(signal.values.iter())
                        .map(|(x, y)| {
                            let relative = match self.scale {
                                ScaleMode::Linear => match linear {
                                    Some((min, max)) => normalize(*y, min, max),
                                    None => 0.5,
                                },
                                ScaleMode::LogDb => {
                                    if y.is_finite() {
                                        normalize_db(to_db(*y, reference))
                                    } else {
                                        0.5
                                    }
                                }
                            };
                            WaveformPoint {
                                x: normalize(*x, x_min, x_max) as f32,
                                y: (strip.y_min + relative * band_height) as f32,
                            }
                        })
                        .collect();
                    plotted.insert(strip.signal, points);
                }
            }
        }
        plotted
    }

    /// Points per visible signal laid out inside a `width` x `height` plot
    /// rectangle with [`PLOT_PADDING`] on every side. The y axis is inverted
    /// for screen coordinates, so the maximum value sits at the top.
    ///
    /// [`Self::normalized`] already accounts for the scale/layout modes, so
    /// in strips mode each signal's points land inside its own horizontal
    /// band of this rectangle.
    pub fn plot_rect(&self, width: f32, height: f32) -> BTreeMap<String, Vec<WaveformPoint>> {
        let inner_width = (width - 2.0 * PLOT_PADDING).max(0.0);
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        self.normalized()
            .into_iter()
            .map(|(name, points)| {
                let mapped = points
                    .into_iter()
                    .map(|point| WaveformPoint {
                        x: PLOT_PADDING + point.x * inner_width,
                        y: PLOT_PADDING + (1.0 - point.y) * inner_height,
                    })
                    .collect();
                (name, mapped)
            })
            .collect()
    }

    // -- Eye diagram --------------------------------------------------------

    /// Whether eye mode is on. Eye mode is a display overlay separate from
    /// the scale and layout modes: turning it off restores whichever
    /// overlay/strips and linear/log combination was active before.
    pub fn in_eye_mode(&self) -> bool {
        self.eye
    }

    /// Signal fixed as the eye target when eye mode was entered, if any.
    ///
    /// The target is the primary signal at entry (the selected signal when
    /// visible, else the first visible one) and stays fixed while eye mode
    /// is on, even if the selection or visibility changes afterwards.
    pub fn eye_signal(&self) -> Option<&str> {
        self.eye_signal.as_deref()
    }

    /// Enters or leaves eye mode, returning the new state.
    ///
    /// Entering validates the primary signal first: when it is not periodic
    /// enough for [`Self::eye_series`] the error is returned and eye mode
    /// stays off, so the previous plot mode is untouched. Leaving eye mode
    /// always succeeds and restores the previous scale/layout rendering.
    pub fn set_eye_mode(&mut self, on: bool) -> Result<bool, WaveformError> {
        if on == self.eye {
            return Ok(self.eye);
        }
        if !on {
            self.eye = false;
            self.eye_signal = None;
            return Ok(false);
        }
        let Some(name) = self.primary_signal_name() else {
            return Err(WaveformError(
                "no visible signal for an eye diagram".to_string(),
            ));
        };
        // Validate (and discard) the fold: entering eye mode must not paint
        // an eye for a signal that turns out not to be periodic.
        self.eye_series(&name)?;
        self.eye_signal = Some(name);
        self.eye = true;
        Ok(true)
    }

    /// Flips eye mode; see [`Self::set_eye_mode`].
    pub fn toggle_eye_mode(&mut self) -> Result<bool, WaveformError> {
        self.set_eye_mode(!self.eye)
    }

    /// Primary signal for measurements and the eye: the selected signal when
    /// it is visible, else the first visible signal.
    fn primary_signal_name(&self) -> Option<String> {
        if let Some(selected) = self.selected().filter(|name| self.is_visible(name)) {
            return Some(selected.to_string());
        }
        self.visible().into_iter().next().map(str::to_string)
    }

    /// Period estimated for `signal`'s eye diagram: the mean spacing of its
    /// rising crossings of the mid level `(min + max) / 2`.
    ///
    /// Requires at least 2 periods, i.e. 3 rising crossings; otherwise the
    /// error names the signal. See [`Self::eye_series`] for scale handling.
    pub fn eye_period(&self, signal: &str) -> Result<f64, WaveformError> {
        Ok(self.eye_timing(signal)?.period)
    }

    /// Per-period eye traces of `signal`: one series per period, each a list
    /// of `(phase, normalized_value)` points in plot space.
    ///
    /// The period is estimated from rising crossings of the signal's mid
    /// level `(min + max) / 2` with the same linearly interpolated crossing
    /// logic as the frequency measurement
    /// ([`crate::waveform_measure`]); at least 2 periods (3 rising
    /// crossings) are required, else an error naming the signal is returned.
    /// Samples are folded by `((t - t_first_rising) mod period) / period`
    /// starting at the first rising crossing (earlier samples belong to the
    /// partial cycle before it and are omitted), with a linearly
    /// interpolated boundary point at the start (phase 0) and end (phase 1)
    /// of every period, so cycles are separate series and never join across
    /// a boundary.
    ///
    /// Eye mode is linear-only: values are normalized over the signal's own
    /// finite `min..max` to `[0, 1]` regardless of the current scale mode —
    /// with [`ScaleMode::LogDb`] active the eye falls back to this linear
    /// normalization (the scale state itself is unchanged and applies again
    /// when eye mode is left), and the layout mode is likewise ignored (the
    /// eye always spans the full plot height, never a strip band).
    ///
    /// At most [`MAX_EYE_PERIODS`] periods and [`MAX_EYE_POINTS`] points are
    /// returned; see those constants for the truncation policy.
    pub fn eye_series(&self, signal: &str) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
        self.eye_series_capped(signal, MAX_EYE_PERIODS, MAX_EYE_POINTS)
    }

    /// [`Self::eye_series`] with explicit caps, so tests can exercise the
    /// truncation policy without building huge fixtures.
    fn eye_series_capped(
        &self,
        signal: &str,
        max_periods: usize,
        max_points: usize,
    ) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
        let timing = self.eye_timing(signal)?;
        let stored = self.signal(signal).expect("eye_timing found the signal");
        Ok(fold_eye_cycles(
            stored,
            timing.first_rising,
            timing.period,
            timing.min,
            timing.max,
            max_periods,
            max_points,
        ))
    }

    /// First rising mid-level crossing, mean period, and value range of one
    /// signal, or a named error when no eye can be formed.
    fn eye_timing(&self, signal: &str) -> Result<EyeTiming, WaveformError> {
        let Some(stored) = self.signal(signal) else {
            return Err(WaveformError(format!(
                "signal '{signal}' not found for an eye diagram"
            )));
        };
        icstudio_waveform::validate(stored)?;
        let Some((min, max)) = finite_range(stored) else {
            return Err(WaveformError(format!(
                "signal '{signal}' has no finite samples for an eye diagram"
            )));
        };
        if max <= min {
            return Err(WaveformError(format!(
                "signal '{signal}' has no value span for an eye diagram"
            )));
        }
        let mid = min + 0.5 * (max - min);
        let mut crossings = Vec::new();
        let mut after = f64::NEG_INFINITY;
        while let Some(position) = directional_crossing(stored, mid, true, after) {
            crossings.push(position);
            after = position;
        }
        if crossings.len() < 3 {
            return Err(WaveformError(format!(
                "signal '{signal}' is not periodic enough for an eye diagram: \
                 need at least 2 periods (3 rising crossings of mid level {mid}), \
                 found {} rising crossing(s)",
                crossings.len()
            )));
        }
        let period = (crossings[crossings.len() - 1] - crossings[0]) / (crossings.len() - 1) as f64;
        if !period.is_finite() || period <= 0.0 {
            return Err(WaveformError(format!(
                "signal '{signal}' rising crossings do not define a positive period \
                 for an eye diagram"
            )));
        }
        Ok(EyeTiming {
            first_rising: crossings[0],
            period,
            min,
            max,
        })
    }

    // -- Histogram ----------------------------------------------------------

    /// Whether histogram mode is on. Histogram mode is a display overlay
    /// separate from the scale, layout, and eye modes: turning it off
    /// restores whichever of those was active before (an active eye
    /// diagram included) exactly, and cursors and measurements are
    /// unaffected (cursors are merely hidden and inert while it is on,
    /// exactly as in eye mode).
    pub fn in_histogram_mode(&self) -> bool {
        self.histogram
    }

    /// Signal fixed as the histogram target when histogram mode was
    /// entered, if any.
    ///
    /// The target is the primary signal at entry (the selected signal when
    /// visible, else the first visible one) and stays fixed while histogram
    /// mode is on, even if the selection or visibility changes afterwards.
    pub fn histogram_signal(&self) -> Option<&str> {
        self.histogram_signal.as_deref()
    }

    /// Whether the cursors are hidden: in eye mode or histogram mode.
    pub fn cursors_hidden(&self) -> bool {
        self.eye || self.histogram
    }

    /// Enters or leaves histogram mode, returning the new state.
    ///
    /// Entering validates the primary signal first: when it has no finite
    /// samples the error is returned and histogram mode stays off, so the
    /// previous plot mode is untouched. Leaving histogram mode always
    /// succeeds and restores the previous scale/layout/eye rendering.
    /// While histogram mode is on it takes precedence in the plot over an
    /// active eye diagram (which resumes unchanged when histogram mode is
    /// left).
    pub fn set_histogram_mode(&mut self, on: bool) -> Result<bool, WaveformError> {
        if on == self.histogram {
            return Ok(self.histogram);
        }
        if !on {
            self.histogram = false;
            self.histogram_signal = None;
            return Ok(false);
        }
        let Some(name) = self.primary_signal_name() else {
            return Err(WaveformError(
                "no visible signal for a histogram".to_string(),
            ));
        };
        // Validate (and discard) the histogram: entering histogram mode
        // must not paint bars for a signal with no finite samples.
        let signal = self.signal(&name).expect("primary signal exists");
        histogram(signal, None)?;
        self.histogram_signal = Some(name);
        self.histogram = true;
        Ok(true)
    }

    /// Flips histogram mode; see [`Self::set_histogram_mode`].
    pub fn toggle_histogram_mode(&mut self) -> Result<bool, WaveformError> {
        self.set_histogram_mode(!self.histogram)
    }

    /// [`histogram`] of the named signal, naming the signal in the error
    /// when it is unknown, mirroring [`Self::eye_series`].
    pub fn signal_histogram(
        &self,
        name: &str,
        bins: Option<usize>,
    ) -> Result<Histogram, WaveformError> {
        let Some(signal) = self.signal(name) else {
            return Err(WaveformError(format!(
                "signal '{name}' not found for a histogram"
            )));
        };
        histogram(signal, bins)
    }

    /// The active histogram as `(signal, histogram)` with the default bin
    /// count, or `None` when histogram mode is off (or its fixed target no
    /// longer yields a histogram).
    pub fn active_histogram(&self) -> Option<(String, Histogram)> {
        if !self.histogram {
            return None;
        }
        let name = self.histogram_signal.as_deref()?;
        let data = self.signal_histogram(name, None).ok()?;
        Some((name.to_string(), data))
    }

    // -- Cursors ------------------------------------------------------------

    /// A/B cursor pair of this view.
    pub fn cursors(&self) -> &CursorPair {
        &self.cursors
    }

    /// X of one cursor.
    pub fn cursor_x(&self, id: CursorId) -> f64 {
        self.cursors.x(id)
    }

    /// Makes `id` the cursor that arrow keys and drag gestures move.
    pub fn set_active_cursor(&mut self, id: CursorId) {
        self.cursors.set_active(id);
    }

    /// Links the cursors onto one X, or unlinks them.
    pub fn toggle_cursor_shared(&mut self) {
        self.cursors.toggle_shared();
    }

    /// Flips snap-to-sample and free placement.
    pub fn toggle_cursor_snap(&mut self) {
        self.cursors.toggle_snap();
    }

    /// Signal whose samples anchor snapping and arrow nudges: the selected
    /// signal when it is visible, else the first visible signal.
    pub fn snap_axis(&self) -> Option<&[f64]> {
        let name = self
            .selected()
            .filter(|name| self.is_visible(name))
            .or_else(|| self.visible().into_iter().next())?;
        Some(&self.signal(name)?.axis)
    }

    /// Moves the active cursor by `direction` steps (negative is left);
    /// `coarse` multiplies the step by ten.
    ///
    /// Snapping walks the reference samples one index at a time. Free mode
    /// moves by one local sample spacing (or 1% of the X range when there are
    /// fewer than two samples), clamped to the plotted range.
    pub fn nudge_cursor(&mut self, direction: i32, coarse: bool) {
        if direction == 0 {
            return;
        }
        let steps = direction * if coarse { 10 } else { 1 };
        let active = self.cursors.active();
        let current = self.cursors.x(active);
        let target = match self.cursors.snap() {
            CursorSnap::Sample => {
                let Some(axis) = self.snap_axis() else {
                    return;
                };
                if axis.is_empty() {
                    return;
                }
                let index = nearest_index(axis, current) as isize + steps as isize;
                let index = index.clamp(0, axis.len() as isize - 1) as usize;
                axis[index]
            }
            CursorSnap::Free => {
                let Some((min, max)) = self.x_range() else {
                    return;
                };
                let spacing = self.sample_spacing(current).unwrap_or((max - min) / 100.0);
                current + f64::from(steps) * spacing
            }
        };
        let target = self.clamp_x(target);
        self.cursors.set_x(active, target);
    }

    /// Places cursor `id` at `x` honouring the pair's snap mode (click, drag).
    pub fn place_cursor(&mut self, id: CursorId, x: f64) {
        self.place_cursor_with(id, x, self.cursors.snap());
    }

    /// Places cursor `id` at `x` with an explicit snap override, so a test or
    /// an Alt-modified drag can free one placement without changing the mode.
    pub fn place_cursor_with(&mut self, id: CursorId, x: f64, snap: CursorSnap) {
        let x = self.clamp_x(x);
        let x = match snap {
            CursorSnap::Sample => self.snap_x(x),
            CursorSnap::Free => x,
        };
        self.cursors.set_x(id, x);
    }

    /// Numeric entry: sets cursor `id` to exactly `x`, clamped to the plotted
    /// range but never snapped.
    pub fn set_cursor_x(&mut self, id: CursorId, x: f64) {
        let x = self.clamp_x(x);
        self.cursors.set_x(id, x);
    }

    /// Nearest cursor to `x` for a click: the active cursor while shared,
    /// otherwise the closer of A and B.
    pub fn nearest_cursor(&self, x: f64) -> CursorId {
        if self.cursors.shared() {
            return self.cursors.active();
        }
        if (x - self.cursors.a()).abs() <= (x - self.cursors.b()).abs() {
            CursorId::A
        } else {
            CursorId::B
        }
    }

    /// Clamps `x` to the visible X range when there is one.
    pub fn clamp_x(&self, x: f64) -> f64 {
        match self.x_range() {
            Some((min, max)) => x.clamp(min, max),
            None => x,
        }
    }

    /// Nearest reference sample to `x`, or `x` itself without a snap axis.
    pub fn snap_x(&self, x: f64) -> f64 {
        let Some(axis) = self.snap_axis() else {
            return x;
        };
        if axis.is_empty() {
            return x;
        }
        axis[nearest_index(axis, x)]
    }

    /// One sample spacing near `x` on the snap axis, skipping zero-width runs.
    pub fn sample_spacing(&self, x: f64) -> Option<f64> {
        let axis = self.snap_axis()?;
        if axis.len() < 2 {
            return None;
        }
        let upper = axis
            .partition_point(|point| *point <= x)
            .clamp(1, axis.len() - 1);
        let span = axis[upper] - axis[upper - 1];
        if span > 0.0 {
            return Some(span);
        }
        axis.windows(2)
            .map(|pair| pair[1] - pair[0])
            .find(|span| *span > 0.0)
    }

    /// Plot-rectangle horizontal coordinate of engineering `x`.
    pub fn plot_x(&self, x: f64, width: f32) -> Option<f32> {
        let (min, max) = self.x_range()?;
        let inner = (width - 2.0 * PLOT_PADDING).max(0.0);
        let fraction = if max > min {
            ((x - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.5
        };
        Some(PLOT_PADDING + fraction as f32 * inner)
    }

    /// Engineering X under plot-rectangle coordinate `px`, clamped to the
    /// plotted range.
    pub fn x_at_plot(&self, px: f32, width: f32) -> Option<f64> {
        let (min, max) = self.x_range()?;
        let inner = (width - 2.0 * PLOT_PADDING).max(0.0);
        if inner <= 0.0 {
            return Some(min);
        }
        let fraction = f64::from(((px - PLOT_PADDING) / inner).clamp(0.0, 1.0));
        Some(min + fraction * (max - min))
    }

    /// Per visible signal: the value at A, at B, their difference, and the
    /// slope `(B - A) / (x_B - x_A)` (undefined when both cursors share an X).
    ///
    /// Values come from [`icstudio_waveform::value_at`], so a cursor between
    /// samples reads the linearly interpolated value and a cursor outside the
    /// axis clamps to the endpoint; `a_interpolated`/`b_interpolated` say
    /// whether a cursor sits between that signal's samples.
    pub fn cursor_readout(&self) -> Vec<CursorReadout> {
        let x_a = self.cursors.a();
        let x_b = self.cursors.b();
        let dx = x_b - x_a;
        self.visible()
            .into_iter()
            .filter_map(|name| {
                let signal = self.signal(name)?;
                let value_a = value_at(signal, x_a).ok();
                let value_b = value_at(signal, x_b).ok();
                let delta = match (value_a, value_b) {
                    (Some(a), Some(b)) => Some(b - a),
                    _ => None,
                };
                let slope = match (delta, dx) {
                    (Some(delta), dx) if dx != 0.0 => Some(delta / dx),
                    _ => None,
                };
                Some(CursorReadout {
                    signal: name.to_string(),
                    unit: signal.unit.clone(),
                    value_a,
                    value_b,
                    delta,
                    slope,
                    a_interpolated: !on_sample(&signal.axis, x_a),
                    b_interpolated: !on_sample(&signal.axis, x_b),
                })
            })
            .collect()
    }

    // -- Measurements ------------------------------------------------------

    /// Active measurement selection.
    pub fn measurement(&self) -> MeasurementSelection {
        self.measurement
    }

    /// Chooses the measurement template.
    pub fn set_measurement_template(&mut self, template: MeasurementTemplate) {
        self.measurement.template = template;
    }

    /// Sets the level fraction in `[0, 1]` used by delay and threshold math.
    pub fn set_measurement_level(&mut self, level: f64) {
        self.measurement.level = level.clamp(0.0, 1.0);
    }
}

/// One cursor readout row: per-signal values at both cursors, their
/// difference, and the slope between them.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorReadout {
    /// Signal name.
    pub signal: String,
    /// Signal unit.
    pub unit: String,
    /// Value at cursor A, interpolated at a non-sample X.
    pub value_a: Option<f64>,
    /// Value at cursor B, interpolated at a non-sample X.
    pub value_b: Option<f64>,
    /// `value_b - value_a`.
    pub delta: Option<f64>,
    /// `delta / (x_B - x_A)`; `None` when the cursors share an X.
    pub slope: Option<f64>,
    /// Cursor A falls between this signal's samples.
    pub a_interpolated: bool,
    /// Cursor B falls between this signal's samples.
    pub b_interpolated: bool,
}

/// Which vertical cursor the keyboard and drag gestures act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorId {
    /// Cursor A.
    A,
    /// Cursor B.
    B,
}

impl CursorId {
    /// Visible label, also used in element ids.
    pub fn label(self) -> &'static str {
        match self {
            CursorId::A => "A",
            CursorId::B => "B",
        }
    }

    /// Lowercase label for element ids.
    pub fn key(self) -> &'static str {
        match self {
            CursorId::A => "a",
            CursorId::B => "b",
        }
    }
}

/// How a cursor X is resolved when it is moved by a pointer or arrow keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorSnap {
    /// Snap to the nearest sample of the reference signal (the default).
    Sample,
    /// Any X inside the plotted range.
    Free,
}

impl CursorSnap {
    /// Visible name.
    pub fn label(self) -> &'static str {
        match self {
            CursorSnap::Sample => "snap",
            CursorSnap::Free => "free",
        }
    }
}

/// A/B vertical cursor pair over one X axis.
///
/// In shared mode a single X drives both cursors (`a == b`, the default);
/// [`CursorPair::set_shared`] with `false` gives each its own X. Every write
/// goes through [`CursorPair::set_x`], which keeps that invariant.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorPair {
    a: f64,
    b: f64,
    shared: bool,
    snap: CursorSnap,
    active: CursorId,
}

impl Default for CursorPair {
    fn default() -> Self {
        CursorPair {
            a: 0.0,
            b: 0.0,
            shared: true,
            snap: CursorSnap::Sample,
            active: CursorId::A,
        }
    }
}

impl CursorPair {
    /// X of cursor A.
    pub fn a(&self) -> f64 {
        self.a
    }

    /// X of cursor B.
    pub fn b(&self) -> f64 {
        self.b
    }

    /// X of one cursor.
    pub fn x(&self, id: CursorId) -> f64 {
        match id {
            CursorId::A => self.a,
            CursorId::B => self.b,
        }
    }

    /// `B - A`.
    pub fn delta(&self) -> f64 {
        self.b - self.a
    }

    /// Cursor the keyboard and drag gestures move.
    pub fn active(&self) -> CursorId {
        self.active
    }

    /// Whether one X drives both cursors.
    pub fn shared(&self) -> bool {
        self.shared
    }

    /// How movement resolves an X.
    pub fn snap(&self) -> CursorSnap {
        self.snap
    }

    /// Makes `id` the active cursor.
    pub fn set_active(&mut self, id: CursorId) {
        self.active = id;
    }

    /// Links or unlinks the cursors; linking collapses both onto A.
    pub fn set_shared(&mut self, shared: bool) {
        self.shared = shared;
        if shared {
            self.b = self.a;
        }
    }

    /// Flips shared/independent mode.
    pub fn toggle_shared(&mut self) {
        self.set_shared(!self.shared);
    }

    /// Sets the snap mode.
    pub fn set_snap(&mut self, snap: CursorSnap) {
        self.snap = snap;
    }

    /// Flips snap/free mode.
    pub fn toggle_snap(&mut self) {
        self.set_snap(match self.snap {
            CursorSnap::Sample => CursorSnap::Free,
            CursorSnap::Free => CursorSnap::Sample,
        });
    }

    /// Moves cursor `id` to exactly `x`; in shared mode both move.
    pub fn set_x(&mut self, id: CursorId, x: f64) {
        match id {
            CursorId::A => self.a = x,
            CursorId::B => self.b = x,
        }
        if self.shared {
            self.a = x;
            self.b = x;
        }
    }
}

/// Index of the sample nearest `x`; ties pick the lower index.
fn nearest_index(axis: &[f64], x: f64) -> usize {
    let upper = axis.partition_point(|point| *point < x);
    if upper == 0 {
        return 0;
    }
    if upper >= axis.len() {
        return axis.len() - 1;
    }
    let lower = upper - 1;
    if (x - axis[lower]).abs() <= (axis[upper] - x).abs() {
        lower
    } else {
        upper
    }
}

/// Whether `x` is exactly one of `axis`'s samples.
fn on_sample(axis: &[f64], x: f64) -> bool {
    !axis.is_empty() && axis.binary_search_by(|point| point.total_cmp(&x)).is_ok()
}

/// Decibels of `value` relative to `reference`:
/// `20 * log10(|value| / reference)`, clamped below at [`LOG_DB_FLOOR`].
///
/// A sample at the reference (in magnitude) is 0 dB, half amplitude is
/// about -6.02 dB, and zero maps to the floor. A non-finite value or an
/// unusable reference (non-finite or not positive) also maps to the floor;
/// callers that distinguish non-finite samples check finiteness first, as
/// [`WaveformView::normalized`] does.
pub fn to_db(value: f64, reference: f64) -> f64 {
    if !value.is_finite() || !reference.is_finite() || reference <= 0.0 || value == 0.0 {
        return LOG_DB_FLOOR;
    }
    (20.0 * (value.abs() / reference).log10()).max(LOG_DB_FLOOR)
}

/// Maps a decibel value into `[0, 1]`: [`LOG_DB_FLOOR`] is 0, 0 dB is 1.
pub fn normalize_db(db: f64) -> f64 {
    normalize(db, LOG_DB_FLOOR, 0.0)
}

/// `(min, max)` over a signal's finite samples, or `None` when it has none.
fn finite_range(signal: &Signal) -> Option<(f64, f64)> {
    let mut range: Option<(f64, f64)> = None;
    for value in &signal.values {
        if !value.is_finite() {
            continue;
        }
        range = Some(match range {
            Some((low, high)) => (low.min(*value), high.max(*value)),
            None => (*value, *value),
        });
    }
    range
}

/// Histogram of `signal`'s sample values over equal-width bins between its
/// finite minimum and maximum.
///
/// Non-finite samples (NaN, infinities) are excluded from every statistic
/// and counted in [`Histogram::skipped_non_finite`]. An explicit `bins`
/// must be in `1..=4096` ([`MAX_HISTOGRAM_BINS`]); `Some(0)` and larger
/// counts are an error. With `None` the bin count defaults to
/// `ceil(sqrt(n))` clamped to `[1, 128]`, where `n` is the number of finite
/// samples. A constant signal yields a single bin containing every finite
/// sample (its two edges are both the constant). A signal with no finite
/// samples is an error naming the signal.
///
/// Statistics are over the finite samples only, with the definitions
/// documented on [`Histogram`]: the median is the middle sorted value (the
/// average of the two middle values for an even count) and the standard
/// deviation is the population deviation about the mean.
pub fn histogram(signal: &Signal, bins: Option<usize>) -> Result<Histogram, WaveformError> {
    if let Some(bins) = bins
        && (bins == 0 || bins > MAX_HISTOGRAM_BINS)
    {
        return Err(WaveformError(format!(
            "histogram bin count {bins} for signal '{}' is outside 1..={MAX_HISTOGRAM_BINS}",
            signal.name
        )));
    }
    let mut finite: Vec<f64> = Vec::with_capacity(signal.values.len());
    let mut skipped_non_finite: u64 = 0;
    for value in &signal.values {
        if value.is_finite() {
            finite.push(*value);
        } else {
            skipped_non_finite += 1;
        }
    }
    if finite.is_empty() {
        return Err(WaveformError(format!(
            "signal '{}' has no finite samples for a histogram",
            signal.name
        )));
    }
    let n = finite.len();
    let bin_count = match bins {
        Some(bins) => bins,
        None => ((n as f64).sqrt().ceil() as usize).clamp(1, MAX_DEFAULT_HISTOGRAM_BINS),
    };
    let mut sorted = finite.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let min = sorted[0];
    let max = sorted[n - 1];
    let mean = finite.iter().sum::<f64>() / n as f64;
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    };
    let stddev = (finite
        .iter()
        .map(|value| (value - mean) * (value - mean))
        .sum::<f64>()
        / n as f64)
        .sqrt();

    if max <= min {
        return Ok(Histogram {
            edges: vec![min, max],
            counts: vec![n as u64],
            min,
            max,
            mean,
            median,
            stddev,
            skipped_non_finite,
        });
    }
    let width = (max - min) / bin_count as f64;
    let mut edges = Vec::with_capacity(bin_count + 1);
    for index in 0..=bin_count {
        if index == bin_count {
            edges.push(max);
        } else {
            edges.push(min + width * index as f64);
        }
    }
    let mut counts = vec![0u64; bin_count];
    for value in &finite {
        let index = (((value - min) / width) as usize).min(bin_count - 1);
        counts[index] += 1;
    }
    Ok(Histogram {
        edges,
        counts,
        min,
        max,
        mean,
        median,
        stddev,
        skipped_non_finite,
    })
}

/// Equal strip bands in normalized mathematical space (`0` bottom, `1` top):
/// slot `i` (from the top) shrunk by [`STRIP_PADDING_FRACTION`] of the slot
/// height at both edges. Returns `(y_min, y_max)` per band, top band first.
fn strip_bands(count: usize) -> Vec<(f64, f64)> {
    if count == 0 {
        return Vec::new();
    }
    let slot = 1.0 / count as f64;
    let padding = STRIP_PADDING_FRACTION * slot;
    (0..count)
        .map(|index| {
            let top = 1.0 - index as f64 * slot;
            (top - slot + padding, top - padding)
        })
        .collect()
}

/// Eye-diagram timing/range inputs derived from one signal by
/// [`WaveformView::eye_timing`].
struct EyeTiming {
    /// First rising crossing of the mid level.
    first_rising: f64,
    /// Mean spacing of the rising mid-level crossings.
    period: f64,
    /// Smallest finite sample.
    min: f64,
    /// Largest finite sample.
    max: f64,
}

/// Folds `signal` into per-period `(phase, normalized)` series on the fixed
/// grid `first + k * period`, starting at the first rising crossing.
///
/// Each cycle gets a linearly interpolated boundary point at its start
/// (phase 0) and, when the data reaches it, at its end (phase 1); interior
/// samples keep their phase within the cycle. The final cycle may be
/// partial when the capture ends mid-period. Cycles are collected until
/// `max_periods` cycles or `max_points` total points are reached, whichever
/// comes first; a cycle cut short by the point cap is returned truncated.
fn fold_eye_cycles(
    signal: &Signal,
    first: f64,
    period: f64,
    min: f64,
    max: f64,
    max_periods: usize,
    max_points: usize,
) -> Vec<Vec<(f64, f64)>> {
    let axis = &signal.axis;
    let values = &signal.values;
    let Some(last_end) = axis.last().copied() else {
        return Vec::new();
    };
    let mut cycles = Vec::new();
    let mut total = 0usize;
    for cycle in 0..max_periods {
        let start = first + cycle as f64 * period;
        // A capture ending exactly on a boundary (up to float noise in the
        // estimated period) does not start a new, empty cycle.
        if last_end - start <= period * 1e-9 {
            break;
        }
        let end = start + period;
        let mut points = Vec::new();
        let mut capped = !push_eye_point(
            &mut points,
            &mut total,
            max_points,
            0.0,
            interpolated_value(signal, start),
            min,
            max,
        );
        if !capped {
            // Interior samples: strictly inside (start, end).
            let lo = axis.partition_point(|point| *point <= start);
            let hi = axis.partition_point(|point| *point < end);
            for index in lo..hi {
                let phase = (axis[index] - start) / period;
                if !push_eye_point(
                    &mut points,
                    &mut total,
                    max_points,
                    phase,
                    values[index],
                    min,
                    max,
                ) {
                    capped = true;
                    break;
                }
            }
        }
        if !capped && end <= last_end {
            capped = !push_eye_point(
                &mut points,
                &mut total,
                max_points,
                1.0,
                interpolated_value(signal, end),
                min,
                max,
            );
        }
        if !points.is_empty() {
            cycles.push(points);
        }
        if capped {
            break;
        }
    }
    cycles
}

/// Pushes one normalized eye point unless the total cap is already reached;
/// returns whether the point was added.
fn push_eye_point(
    points: &mut Vec<(f64, f64)>,
    total: &mut usize,
    max_points: usize,
    phase: f64,
    value: f64,
    min: f64,
    max: f64,
) -> bool {
    if *total >= max_points {
        return false;
    }
    points.push((phase.clamp(0.0, 1.0), normalize(value, min, max)));
    *total += 1;
    true
}

/// Linearly interpolated sample at `x`, clamped to the endpoints, mirroring
/// [`icstudio_waveform::value_at`] (at a repeated axis point the last sample
/// of the run wins) without re-validating the signal per call.
fn interpolated_value(signal: &Signal, x: f64) -> f64 {
    let (axis, values) = (&signal.axis, &signal.values);
    if axis.is_empty() {
        return f64::NAN;
    }
    if x <= axis[0] {
        return values[0];
    }
    if x >= axis[axis.len() - 1] {
        return values[values.len() - 1];
    }
    let upper = axis.partition_point(|point| *point <= x);
    let lower = upper - 1;
    let fraction = (x - axis[lower]) / (axis[upper] - axis[lower]);
    values[lower] + fraction * (values[upper] - values[lower])
}

/// Maps `value` into `[0,1]` over `[min, max]`: `min` becomes 0, `max` becomes
/// 1. A degenerate range or a non-finite input maps to 0.5.
pub fn normalize(value: f64, min: f64, max: f64) -> f64 {
    if !value.is_finite() || !min.is_finite() || !max.is_finite() || max <= min {
        return 0.5;
    }
    ((value - min) / (max - min)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_results::RunManifest;

    fn manifest() -> RunManifest {
        RunManifest {
            run_id: "wave-1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 2,
            analysis: "transient".to_string(),
            input_hash: "wave".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        }
    }

    fn results(signals: impl IntoIterator<Item = Signal>) -> ResultSet {
        ResultSet::new(manifest(), signals).expect("valid fixture")
    }

    fn fixture() -> WaveformView {
        WaveformView::new(results([
            Signal {
                name: "v(in)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![-1.0, 0.0, 3.0],
            },
            Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![1.0, 2.0, 3.0],
            },
        ]))
    }

    /// A large signal and a hundred-times smaller one, for strip/log checks.
    fn scale_fixture() -> WaveformView {
        WaveformView::new(results([
            Signal {
                name: "v(big)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![-10.0, 0.0, 10.0],
            },
            Signal {
                name: "v(small)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![-0.1, 0.0, 0.1],
            },
        ]))
    }

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }

    #[test]
    fn normalization_maps_min_to_zero_and_max_to_one() {
        assert_eq!(normalize(-2.0, -2.0, 4.0), 0.0);
        assert_eq!(normalize(4.0, -2.0, 4.0), 1.0);
        assert_eq!(normalize(1.0, -2.0, 4.0), 0.5);
        // Degenerate and non-finite ranges stay finite.
        assert_eq!(normalize(7.0, 7.0, 7.0), 0.5);
        assert_eq!(normalize(f64::NAN, 0.0, 1.0), 0.5);
        assert_eq!(normalize(0.5, 0.0, f64::INFINITY), 0.5);
    }

    #[test]
    fn plot_rect_maps_the_extremes_to_the_padded_rectangle() {
        let view = fixture();
        assert_eq!(view.x_range(), Some((0.0, 2.0)));
        // v(in) spans -1..3, the widest visible range.
        assert_eq!(view.y_range(), Some((-1.0, 3.0)));
        let plotted = view.plot_rect(208.0, 108.0);
        let input = &plotted["v(in)"];
        assert_eq!(input.len(), 3);
        assert_eq!(input[0].x, PLOT_PADDING);
        assert_eq!(input[2].x, 208.0 - PLOT_PADDING);
        // The minimum sits at the bottom of the padded rectangle, the maximum at the top.
        assert_eq!(input[0].y, 108.0 - PLOT_PADDING);
        assert_eq!(input[2].y, PLOT_PADDING);
        // 0 is a quarter of the way up the union range -1..3.
        assert_eq!(
            input[1].y,
            PLOT_PADDING + (1.0 - 0.25) * (108.0 - 2.0 * PLOT_PADDING)
        );
    }

    #[test]
    fn toggling_changes_the_point_set() {
        let mut view = fixture();
        assert_eq!(view.visible(), ["v(in)", "v(out)"]);
        assert!(view.plot_rect(100.0, 100.0).contains_key("v(in)"));
        view.toggle("v(in)");
        assert!(!view.is_visible("v(in)"));
        assert!(!view.plot_rect(100.0, 100.0).contains_key("v(in)"));
        assert!(view.plot_rect(100.0, 100.0).contains_key("v(out)"));
        view.toggle("v(in)");
        assert!(view.plot_rect(100.0, 100.0).contains_key("v(in)"));
        // Unknown signals are ignored.
        view.toggle("missing");
        assert_eq!(view.visible(), ["v(in)", "v(out)"]);
    }

    #[test]
    fn browser_controls_show_hide_and_isolate_signals() {
        let mut view = fixture();
        view.hide_all();
        assert!(view.visible().is_empty());
        assert!(view.plot_rect(100.0, 100.0).is_empty());

        view.show_all();
        assert_eq!(view.visible(), ["v(in)", "v(out)"]);

        view.show_only("v(out)");
        assert_eq!(view.visible(), ["v(out)"]);
        assert!(view.plot_rect(100.0, 100.0).contains_key("v(out)"));
        assert!(!view.plot_rect(100.0, 100.0).contains_key("v(in)"));

        // Unknown names do not change the visible set.
        view.show_only("missing");
        assert_eq!(view.visible(), ["v(out)"]);
    }

    #[test]
    fn empty_signal_set_is_safe() {
        let view = WaveformView::new(results([]));
        assert!(view.signals().is_empty());
        assert!(view.visible().is_empty());
        assert_eq!(view.x_range(), None);
        assert_eq!(view.y_range(), None);
        assert!(view.normalized().is_empty());
        assert!(view.plot_rect(320.0, 200.0).is_empty());
        assert_eq!(view.stats("missing"), None);
        assert_eq!(view.selected(), None);
    }

    #[test]
    fn empty_signal_vectors_are_safe() {
        let view = WaveformView::new(results([Signal {
            name: "v(empty)".to_string(),
            unit: "V".to_string(),
            axis: Vec::new(),
            values: Vec::new(),
        }]));
        assert_eq!(view.stats("v(empty)"), None);
        assert_eq!(view.x_range(), None);
        // With no visible samples there is nothing to normalize or plot.
        assert!(view.normalized().is_empty());
        assert!(view.plot_rect(320.0, 200.0).is_empty());
    }

    #[test]
    fn stats_match_analytic_values() {
        let view = fixture();
        let stats = view.stats("v(in)").unwrap();
        assert_eq!(stats.samples, 3);
        assert_eq!(stats.min, -1.0);
        assert_eq!(stats.max, 3.0);
        assert_eq!(stats.mean, (-1.0 + 0.0 + 3.0) / 3.0);
        assert_eq!(stats.rms, ((1.0 + 0.0 + 9.0) / 3.0f64).sqrt());
        assert_eq!(view.stats("missing"), None);
    }

    #[test]
    fn selection_is_restricted_to_known_signals() {
        let mut view = fixture();
        assert_eq!(view.selected(), None);
        view.select("v(out)");
        assert_eq!(view.selected(), Some("v(out)"));
        view.select("missing");
        assert_eq!(view.selected(), Some("v(out)"));
    }

    #[test]
    fn cursors_start_shared_at_the_middle_and_arrows_move_both() {
        let mut view = fixture();
        // Axis 0..2, so the shared cursor starts at the midpoint.
        assert!(view.cursors().shared());
        assert_eq!(view.cursor_x(CursorId::A), 1.0);
        assert_eq!(view.cursor_x(CursorId::B), 1.0);

        // Snapping walks the reference samples: 1 -> 2.
        view.nudge_cursor(1, false);
        assert_eq!(view.cursor_x(CursorId::A), 2.0);
        assert_eq!(view.cursor_x(CursorId::B), 2.0);

        // Unlinking keeps both positions but only the active cursor moves.
        view.toggle_cursor_shared();
        assert!(!view.cursors().shared());
        view.nudge_cursor(-1, false);
        assert_eq!(view.cursor_x(CursorId::A), 1.0);
        assert_eq!(view.cursor_x(CursorId::B), 2.0);

        // Moving B back leaves A alone.
        view.set_active_cursor(CursorId::B);
        view.nudge_cursor(-1, false);
        assert_eq!(view.cursor_x(CursorId::A), 1.0);
        assert_eq!(view.cursor_x(CursorId::B), 1.0);

        // Relinking collapses both onto A.
        view.toggle_cursor_shared();
        assert_eq!(view.cursor_x(CursorId::B), 1.0);
    }

    #[test]
    fn coarse_nudge_moves_ten_samples_and_clamps() {
        let axis: Vec<f64> = (0..30).map(f64::from).collect();
        let mut view = WaveformView::new(results([Signal {
            name: "ramp".to_string(),
            unit: "V".to_string(),
            values: axis.clone(),
            axis,
        }]));
        view.set_cursor_x(CursorId::A, 15.0);
        view.nudge_cursor(1, true);
        assert_eq!(view.cursor_x(CursorId::A), 25.0);
        // Clamped to the last sample.
        view.nudge_cursor(1, true);
        assert_eq!(view.cursor_x(CursorId::A), 29.0);
    }

    #[test]
    fn snap_and_free_placement_read_differently() {
        let mut view = fixture();
        assert_eq!(view.cursors().snap(), CursorSnap::Sample);
        // Exact entry is never snapped: 0.5 interpolates between -1 and 0.
        view.set_cursor_x(CursorId::A, 0.5);
        assert_eq!(view.cursor_x(CursorId::A), 0.5);
        let row = view
            .cursor_readout()
            .into_iter()
            .find(|row| row.signal == "v(in)")
            .expect("readout row");
        assert_eq!(row.value_a, Some(-0.5));
        assert!(row.a_interpolated);

        // Pointer placement snaps to the nearest sample: 0.6 -> 1.0.
        view.place_cursor(CursorId::A, 0.6);
        assert_eq!(view.cursor_x(CursorId::A), 1.0);
        let row = view
            .cursor_readout()
            .into_iter()
            .find(|row| row.signal == "v(in)")
            .expect("readout row");
        assert_eq!(row.value_a, Some(0.0));
        assert!(!row.a_interpolated);

        // Free placement keeps the pointer position.
        view.toggle_cursor_snap();
        assert_eq!(view.cursors().snap(), CursorSnap::Free);
        view.place_cursor(CursorId::A, 0.6);
        assert_eq!(view.cursor_x(CursorId::A), 0.6);
        // Free nudges move by one local sample spacing.
        view.nudge_cursor(1, false);
        assert!((view.cursor_x(CursorId::A) - 1.6).abs() < 1e-12);
    }

    #[test]
    fn exact_entry_clamps_to_the_plotted_range() {
        let mut view = fixture();
        view.set_cursor_x(CursorId::B, 1.25);
        // Shared mode moves both.
        assert_eq!(view.cursor_x(CursorId::A), 1.25);
        assert_eq!(view.cursor_x(CursorId::B), 1.25);
        view.set_cursor_x(CursorId::A, 9.0);
        assert_eq!(view.cursor_x(CursorId::A), 2.0);
        view.set_cursor_x(CursorId::A, -9.0);
        assert_eq!(view.cursor_x(CursorId::A), 0.0);
    }

    #[test]
    fn plot_mapping_round_trips_and_clamps() {
        let view = fixture();
        let width = 208.0;
        let px = view.plot_x(1.0, width).expect("mapped");
        assert_eq!(px, PLOT_PADDING + (width - 2.0 * PLOT_PADDING) / 2.0);
        assert_eq!(view.x_at_plot(px, width), Some(1.0));
        assert_eq!(view.x_at_plot(-100.0, width), Some(0.0));
        assert_eq!(view.x_at_plot(1.0e9, width), Some(2.0));
    }

    #[test]
    fn readout_reports_delta_slope_and_interpolation() {
        let mut view = fixture();
        view.toggle_cursor_shared();
        view.set_cursor_x(CursorId::A, 0.0);
        view.set_cursor_x(CursorId::B, 1.0);
        let row = view
            .cursor_readout()
            .into_iter()
            .find(|row| row.signal == "v(in)")
            .expect("readout row");
        assert_eq!(row.value_a, Some(-1.0));
        assert_eq!(row.value_b, Some(0.0));
        assert_eq!(row.delta, Some(1.0));
        assert_eq!(row.slope, Some(1.0));

        // A shared X makes the slope undefined rather than zero.
        view.toggle_cursor_shared();
        let row = view
            .cursor_readout()
            .into_iter()
            .find(|row| row.signal == "v(in)")
            .expect("readout row");
        assert_eq!(row.delta, Some(0.0));
        assert_eq!(row.slope, None);
    }

    #[test]
    fn cursor_moves_on_an_empty_signal_set_are_safe() {
        let mut view = WaveformView::new(results([]));
        view.nudge_cursor(1, false);
        assert_eq!(view.cursor_x(CursorId::A), 0.0);
        assert!(view.cursor_readout().is_empty());
        assert_eq!(view.snap_axis(), None);
        assert_eq!(view.plot_x(0.0, 100.0), None);
    }

    #[test]
    fn strips_bands_are_disjoint_ordered_and_use_per_signal_ranges() {
        let mut view = scale_fixture();
        // Overlay exposes no strips.
        assert_eq!(view.layout_mode(), LayoutMode::Overlay);
        assert!(view.strip_ranges().is_empty());

        view.set_layout_mode(LayoutMode::Strips);
        let strips = view.strip_ranges();
        assert_eq!(strips.len(), 2);
        // Sorted order, first signal at the top of the normalized space.
        assert_eq!(strips[0].signal, "v(big)");
        assert_eq!(strips[1].signal, "v(small)");
        // Disjoint, with a padding gap, inside [0, 1], of equal height.
        assert!(strips[0].y_min > strips[1].y_max, "{strips:?}");
        let gap = strips[0].y_min - strips[1].y_max;
        assert!(gap > 0.0, "bands are separated: {strips:?}");
        close(gap, 2.0 * STRIP_PADDING_FRACTION * 0.5);
        for strip in &strips {
            assert!(strip.y_min >= 0.0 && strip.y_max <= 1.0, "{strip:?}");
            assert!(strip.y_max > strip.y_min, "{strip:?}");
        }
        let height = |strip: &StripRange| strip.y_max - strip.y_min;
        close(height(&strips[0]), height(&strips[1]));
        close(
            height(&strips[0]),
            0.5 * (1.0 - 2.0 * STRIP_PADDING_FRACTION),
        );
        // Per-signal value axes, not the union range.
        assert_eq!((strips[0].value_min, strips[0].value_max), (-10.0, 10.0));
        assert_eq!((strips[1].value_min, strips[1].value_max), (-0.1, 0.1));

        // Each signal's points span exactly its own band.
        let plotted = view.normalized();
        let big = &plotted["v(big)"];
        close(f64::from(big[0].y), strips[0].y_min);
        close(f64::from(big[2].y), strips[0].y_max);
        let small = &plotted["v(small)"];
        close(f64::from(small[0].y), strips[1].y_min);
        close(f64::from(small[2].y), strips[1].y_max);
        // The small signal's zero sits mid-band.
        close(
            f64::from(small[1].y),
            0.5 * (strips[1].y_min + strips[1].y_max),
        );
        // X normalization is the shared union axis in both layouts.
        close(f64::from(small[0].x), 0.0);
        close(f64::from(small[2].x), 1.0);
    }

    #[test]
    fn small_signal_is_full_height_in_its_strip_but_tiny_in_overlay() {
        let mut view = scale_fixture();
        let overlay = view.normalized();
        let small_overlay = &overlay["v(small)"];
        let overlay_span = f64::from(small_overlay[2].y - small_overlay[0].y);
        // +/-0.1 against the union -10..10 is 1% of the overlay height.
        close(overlay_span, 0.01);

        view.set_layout_mode(LayoutMode::Strips);
        let strips = view.normalized();
        let small_strip = &strips["v(small)"];
        let strip_span = f64::from(small_strip[2].y - small_strip[0].y);
        let band = view.strip_ranges()[1].clone();
        close(strip_span, band.y_max - band.y_min);
        assert!(strip_span > 10.0 * overlay_span);

        // plot_rect keeps the bands apart on screen too (top band above).
        let plotted = view.plot_rect(208.0, 108.0);
        let big_top = plotted["v(big)"][2].y;
        let small_top = plotted["v(small)"][2].y;
        assert!(
            big_top < small_top,
            "first strip paints above: {big_top} {small_top}"
        );
    }

    #[test]
    fn log_db_maps_peak_half_and_zero() {
        // The pure conversion: peak 0 dB, half amplitude -6.02 dB, zero floor.
        close(to_db(1.0, 1.0), 0.0);
        close(to_db(-1.0, 1.0), 0.0);
        close(to_db(0.5, 1.0), -6.020599913279624);
        close(to_db(-0.5, 1.0), -6.020599913279624);
        assert_eq!(to_db(0.0, 1.0), LOG_DB_FLOOR);
        // Below the floor clamps instead of heading to -infinity.
        assert_eq!(to_db(1.0e-5, 1.0), LOG_DB_FLOOR);
        close(normalize_db(0.0), 1.0);
        close(normalize_db(LOG_DB_FLOOR), 0.0);
        close(normalize_db(-6.020599913279624), 0.9247425009);

        // A sine-like trace through the view in overlay log mode.
        let mut view = WaveformView::new(results([Signal {
            name: "v(in)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0, 1.0, 2.0, 3.0, 4.0],
            values: vec![0.0, 1.0, 0.5, 0.0, -1.0],
        }]));
        assert_eq!(view.db_range("v(in)"), Some((LOG_DB_FLOOR, 0.0)));
        assert_eq!(view.db_range("missing"), None);
        assert_eq!(view.db_ranges().get("v(in)"), Some(&(LOG_DB_FLOOR, 0.0)));

        view.set_scale_mode(ScaleMode::LogDb);
        let plotted = view.normalized();
        let points = &plotted["v(in)"];
        close(f64::from(points[0].y), 0.0); // zero -> floor
        close(f64::from(points[1].y), 1.0); // peak -> 0 dB
        close(f64::from(points[2].y), 0.9247425009); // half amplitude
        close(f64::from(points[3].y), 0.0); // zero -> floor
        close(f64::from(points[4].y), 1.0); // negative peak -> |peak| -> 0 dB
    }

    #[test]
    fn log_db_in_strips_uses_each_strips_own_reference() {
        let mut view = scale_fixture();
        view.set_layout_mode(LayoutMode::Strips);
        view.set_scale_mode(ScaleMode::LogDb);
        let strips = view.strip_ranges();
        // Axis extremes are the floor..0 dB span for every strip.
        for strip in &strips {
            assert_eq!((strip.value_min, strip.value_max), (LOG_DB_FLOOR, 0.0));
        }
        let plotted = view.normalized();
        // The small signal's own 0.1 peak is 0 dB in its strip, even though
        // it is 40 dB down against the big signal's reference.
        close(to_db(0.1, 10.0), -40.0);
        let small = &plotted["v(small)"];
        close(f64::from(small[2].y), strips[1].y_max);
        close(f64::from(small[1].y), strips[1].y_min); // zero -> strip floor
        let big = &plotted["v(big)"];
        close(f64::from(big[0].y), strips[0].y_max); // |-10| is the reference
        close(f64::from(big[1].y), strips[0].y_min);
    }

    #[test]
    fn toggling_modes_changes_points_but_restores_the_overlay_regression() {
        let mut view = fixture();
        assert_eq!(view.scale_mode(), ScaleMode::Linear);
        assert_eq!(view.layout_mode(), LayoutMode::Overlay);
        let baseline = view.normalized();
        let baseline_plot = view.plot_rect(208.0, 108.0);
        let baseline_readout = view.cursor_readout();

        view.toggle_layout_mode();
        assert_eq!(view.layout_mode(), LayoutMode::Strips);
        assert_ne!(view.normalized(), baseline);
        assert_eq!(view.cursor_readout(), baseline_readout);

        view.toggle_scale_mode();
        assert_eq!(view.scale_mode(), ScaleMode::LogDb);
        assert_ne!(view.normalized(), baseline);
        assert_eq!(view.cursor_readout(), baseline_readout);
        assert!(view.db_range("v(in)").is_some());

        // Toggling both back restores the exact original overlay+linear
        // normalization and plot rectangle.
        view.toggle_layout_mode();
        view.toggle_scale_mode();
        assert_eq!(view.scale_mode(), ScaleMode::Linear);
        assert_eq!(view.layout_mode(), LayoutMode::Overlay);
        assert_eq!(view.normalized(), baseline);
        assert_eq!(view.plot_rect(208.0, 108.0), baseline_plot);

        // Setters are idempotent and agree with the toggles.
        view.set_layout_mode(LayoutMode::Strips);
        view.set_layout_mode(LayoutMode::Strips);
        assert_eq!(view.layout_mode(), LayoutMode::Strips);
        view.set_scale_mode(ScaleMode::LogDb);
        assert_eq!(view.scale_mode(), ScaleMode::LogDb);
        view.set_layout_mode(LayoutMode::Overlay);
        view.set_scale_mode(ScaleMode::Linear);
        assert_eq!(view.normalized(), baseline);
    }

    #[test]
    fn degenerate_and_zero_signals_are_safe_in_strips_and_log() {
        let mut view = WaveformView::new(results([
            Signal {
                name: "v(const)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![2.0, 2.0, 2.0],
            },
            Signal {
                name: "v(zero)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![0.0, 0.0, 0.0],
            },
        ]));
        view.set_layout_mode(LayoutMode::Strips);
        let strips = view.strip_ranges();
        let plotted = view.normalized();
        // A constant signal sits mid-band in linear strips.
        let mid = 0.5 * (strips[0].y_min + strips[0].y_max);
        for point in &plotted["v(const)"] {
            close(f64::from(point.y), mid);
        }

        view.set_scale_mode(ScaleMode::LogDb);
        let strips = view.strip_ranges();
        assert_eq!(
            (strips[0].value_min, strips[0].value_max),
            (LOG_DB_FLOOR, 0.0)
        );
        assert_eq!(
            (strips[1].value_min, strips[1].value_max),
            (LOG_DB_FLOOR, LOG_DB_FLOOR)
        );
        assert_eq!(view.db_range("v(zero)"), Some((LOG_DB_FLOOR, LOG_DB_FLOOR)));
        let plotted = view.normalized();
        // Constant 2 is its own reference: 0 dB, the top of its band.
        for point in &plotted["v(const)"] {
            close(f64::from(point.y), strips[0].y_max);
        }
        // All-zero sits on the floor at the bottom of its band.
        for point in &plotted["v(zero)"] {
            close(f64::from(point.y), strips[1].y_min);
        }

        // Empty sets stay empty in every mode combination.
        let mut empty = WaveformView::new(results([]));
        empty.set_layout_mode(LayoutMode::Strips);
        empty.set_scale_mode(ScaleMode::LogDb);
        assert!(empty.strip_ranges().is_empty());
        assert!(empty.normalized().is_empty());
        assert!(empty.plot_rect(320.0, 200.0).is_empty());
        assert_eq!(empty.db_range("v(zero)"), None);
    }

    /// Sine over `periods` whole periods on `samples` points, endpoints
    /// pinned to the analytic zeros so every boundary crossing exists.
    fn eye_sine(name: &str, periods: f64, samples: usize) -> Signal {
        let axis: Vec<f64> = (0..samples)
            .map(|index| 2.0 * std::f64::consts::PI * periods * index as f64 / (samples - 1) as f64)
            .collect();
        let mut values: Vec<f64> = axis.iter().map(|x| x.sin()).collect();
        values[0] = 0.0;
        let last = values.len() - 1;
        values[last] = 0.0;
        Signal {
            name: name.to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    /// A periodic sine (3 periods) and a ramp sharing its axis.
    fn eye_fixture() -> WaveformView {
        let sine = eye_sine("v(clk)", 3.0, 601);
        let ramp = Signal {
            name: "v(ramp)".to_string(),
            unit: "V".to_string(),
            values: sine.axis.clone(),
            axis: sine.axis.clone(),
        };
        WaveformView::new(results([sine, ramp]))
    }

    #[test]
    fn eye_series_folds_a_sine_peak_to_phase_quarter() {
        let view = eye_fixture();
        // Period estimate: mean rising mid-level spacing is 2*pi.
        let period = view.eye_period("v(clk)").expect("periodic");
        assert!(
            (period - 2.0 * std::f64::consts::PI).abs() < 1e-6,
            "period {period}"
        );

        let series = view.eye_series("v(clk)").expect("eye series");
        assert!(!series.is_empty());
        // The sine peak (normalized 1) sits a quarter period after each
        // rising crossing, at phase 0.25.
        let (phase, value) = series
            .iter()
            .flatten()
            .max_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
            .expect("peak point");
        close(*value, 1.0);
        assert!((phase - 0.25).abs() < 0.01, "peak phase {phase}");
        // The trough sits at phase 0.75 at normalized 0.
        let (phase, value) = series
            .iter()
            .flatten()
            .min_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
            .expect("trough point");
        close(*value, 0.0);
        assert!((phase - 0.75).abs() < 0.01, "trough phase {phase}");
    }

    #[test]
    fn eye_series_periods_are_separate_series_with_boundary_points() {
        let view = eye_fixture();
        let series = view.eye_series("v(clk)").expect("eye series");
        // Three periods of data from the first rising crossing: three
        // separate cycles (the paint layer draws segments only within a
        // series, so traces never join across a period boundary).
        assert_eq!(series.len(), 3, "series lengths: {:?}", series.len());
        for cycle in &series {
            assert!(cycle.len() >= 2, "cycle has points: {cycle:?}");
            close(cycle[0].0, 0.0);
            // Phases increase monotonically within a cycle, bounded [0, 1].
            for pair in cycle.windows(2) {
                assert!(
                    pair[0].0 <= pair[1].0 && pair[1].0 <= 1.0,
                    "phases ordered: {cycle:?}"
                );
            }
        }
        // Complete cycles close at phase 1 on the mid level (normalized
        // 0.5), linearly interpolated at the boundary; the next cycle
        // restarts at phase 0 on the same level.
        for cycle in &series[..2] {
            let (phase, value) = cycle.last().expect("closing point");
            close(*phase, 1.0);
            assert!((value - 0.5).abs() < 0.01, "boundary value {value}");
            close(cycle[0].0, 0.0);
            assert!(
                (cycle[0].1 - 0.5).abs() < 0.01,
                "start value {}",
                cycle[0].1
            );
        }
    }

    #[test]
    fn eye_series_errors_name_the_signal_when_not_periodic() {
        let view = eye_fixture();
        // The ramp crosses its mid level rising exactly once.
        let error = view.eye_series("v(ramp)").unwrap_err();
        assert!(error.0.contains("v(ramp)"), "{error}");
        assert!(error.0.contains("at least 2 periods"), "{error}");
        let error = view.eye_period("v(ramp)").unwrap_err();
        assert!(error.0.contains("v(ramp)"), "{error}");

        // Unknown and constant signals are named too.
        let error = view.eye_series("missing").unwrap_err();
        assert!(error.0.contains("missing"), "{error}");
        let constant = WaveformView::new(results([Signal {
            name: "v(const)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0, 1.0, 2.0],
            values: vec![2.0, 2.0, 2.0],
        }]));
        let error = constant.eye_series("v(const)").unwrap_err();
        assert!(error.0.contains("v(const)"), "{error}");
        assert!(error.0.contains("no value span"), "{error}");
    }

    #[test]
    fn eye_mode_is_linear_only_and_toggling_off_restores_scale_and_layout() {
        let mut view = eye_fixture();
        let linear = view.eye_series("v(clk)").expect("linear eye");
        assert!(!view.in_eye_mode());

        // Log + strips underneath: the eye still folds with the linear
        // normalization (documented LogDb fallback) at full height.
        view.set_scale_mode(ScaleMode::LogDb);
        view.set_layout_mode(LayoutMode::Strips);
        let underlying = view.normalized();
        assert_eq!(view.toggle_eye_mode(), Ok(true));
        assert!(view.in_eye_mode());
        assert_eq!(view.eye_signal(), Some("v(clk)"));
        assert_eq!(
            view.eye_series("v(clk)").expect("eye under log/strips"),
            linear
        );

        // Leaving eye mode restores the previous modes exactly.
        assert_eq!(view.toggle_eye_mode(), Ok(false));
        assert!(!view.in_eye_mode());
        assert_eq!(view.eye_signal(), None);
        assert_eq!(view.scale_mode(), ScaleMode::LogDb);
        assert_eq!(view.layout_mode(), LayoutMode::Strips);
        assert_eq!(view.normalized(), underlying);
    }

    #[test]
    fn eye_toggle_uses_the_selected_signal_and_errors_keep_eye_off() {
        let mut view = eye_fixture();
        // Selected but non-periodic: error names it and eye stays off.
        view.select("v(ramp)");
        let error = view.toggle_eye_mode().unwrap_err();
        assert!(error.0.contains("v(ramp)"), "{error}");
        assert!(!view.in_eye_mode());
        assert_eq!(view.eye_signal(), None);

        // Selecting the periodic signal lets eye mode enter with it fixed
        // as the target.
        view.select("v(clk)");
        assert_eq!(view.toggle_eye_mode(), Ok(true));
        assert_eq!(view.eye_signal(), Some("v(clk)"));
        assert_eq!(view.toggle_eye_mode(), Ok(false));

        // No visible signal at all is an error, not a silent no-op entry.
        view.hide_all();
        let error = view.toggle_eye_mode().unwrap_err();
        assert!(error.0.contains("no visible signal"), "{error}");
        assert!(!view.in_eye_mode());
    }

    #[test]
    fn eye_series_caps_periods_and_points() {
        // 80 periods at 8 samples per period fold to the first 64 cycles.
        let view = WaveformView::new(results([eye_sine("v(clk)", 80.0, 641)]));
        let series = view.eye_series("v(clk)").expect("capped eye");
        assert_eq!(series.len(), MAX_EYE_PERIODS);

        // The point cap truncates the cycle in progress.
        let view = eye_fixture();
        let capped = view
            .eye_series_capped("v(clk)", MAX_EYE_PERIODS, 10)
            .expect("point-capped eye");
        let total: usize = capped.iter().map(Vec::len).sum();
        assert_eq!(total, 10);
        assert_eq!(capped.len(), 1);
    }

    /// Signal with a unit axis over `values`, for histogram fixtures.
    fn hist_signal(name: &str, values: Vec<f64>) -> Signal {
        let axis: Vec<f64> = (0..values.len()).map(|index| index as f64).collect();
        Signal {
            name: name.to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    #[test]
    fn histogram_of_a_uniform_distribution_has_equal_counts() {
        // 100 distinct integers: the default count is ceil(sqrt(100)) = 10
        // bins of width 9.9, each holding exactly 10 samples (the maximum
        // sample lands in the last bin).
        let signal = hist_signal("v(in)", (0..100).map(f64::from).collect());
        let hist = histogram(&signal, None).expect("histogram");
        assert_eq!(hist.counts, vec![10; 10]);
        assert_eq!(hist.edges.len(), 11);
        assert_eq!(hist.edges[0], 0.0);
        assert_eq!(hist.edges[10], 99.0);
        assert_eq!((hist.min, hist.max), (0.0, 99.0));
        close(hist.mean, 49.5);
        assert_eq!(hist.skipped_non_finite, 0);
    }

    #[test]
    fn histogram_of_a_constant_signal_is_a_single_bin() {
        let signal = hist_signal("v(const)", vec![2.5; 5]);
        for bins in [None, Some(1), Some(10)] {
            let hist = histogram(&signal, bins).expect("histogram");
            assert_eq!(hist.counts, vec![5], "bins {bins:?}");
            assert_eq!(hist.edges, vec![2.5, 2.5], "bins {bins:?}");
            assert_eq!(
                (hist.min, hist.max, hist.mean, hist.median),
                (2.5, 2.5, 2.5, 2.5)
            );
            assert_eq!(hist.stddev, 0.0);
        }
    }

    #[test]
    fn histogram_skips_and_counts_non_finite_samples() {
        let signal = hist_signal(
            "v(in)",
            vec![1.0, f64::NAN, 2.0, f64::INFINITY, 3.0, f64::NEG_INFINITY],
        );
        let hist = histogram(&signal, Some(3)).expect("histogram");
        assert_eq!(hist.skipped_non_finite, 3);
        assert_eq!(hist.counts.iter().sum::<u64>(), 3);
        assert_eq!(hist.counts, vec![1, 1, 1]);
        assert_eq!(
            (hist.min, hist.max, hist.mean, hist.median),
            (1.0, 3.0, 2.0, 2.0)
        );
    }

    #[test]
    fn histogram_bins_override_validation_and_default_clamp() {
        let signal = hist_signal("v(in)", (0..100).map(f64::from).collect());
        let hist = histogram(&signal, Some(4)).expect("explicit bins");
        assert_eq!(hist.counts.len(), 4);
        assert_eq!(hist.edges.len(), 5);
        assert_eq!(hist.counts.iter().sum::<u64>(), 100);
        assert_eq!(
            histogram(&signal, Some(MAX_HISTOGRAM_BINS))
                .expect("max bins")
                .counts
                .len(),
            MAX_HISTOGRAM_BINS
        );

        let zero = histogram(&signal, Some(0)).unwrap_err();
        assert!(zero.0.contains("bin count 0"), "{zero}");
        let too_many = histogram(&signal, Some(MAX_HISTOGRAM_BINS + 1)).unwrap_err();
        assert!(
            too_many.0.contains(&format!("{}", MAX_HISTOGRAM_BINS + 1)),
            "{too_many}"
        );

        // Default bins clamp to 128 on a large signal, and to 1 on a single
        // sample.
        let large = hist_signal("v(big)", (0..20_000).map(f64::from).collect());
        let hist = histogram(&large, None).expect("large histogram");
        assert_eq!(hist.counts.len(), MAX_DEFAULT_HISTOGRAM_BINS);
        assert_eq!(hist.counts.iter().sum::<u64>(), 20_000);
        let single = hist_signal("v(one)", vec![7.0]);
        assert_eq!(histogram(&single, None).expect("single").counts, vec![1]);
    }

    #[test]
    fn histogram_median_and_stddev_match_the_documented_definitions() {
        // Even count: median averages the two middle sorted values (2, 3);
        // stddev is the population deviation sqrt(5/4) about the mean 2.5.
        let signal = hist_signal("v(in)", vec![4.0, 1.0, 3.0, 2.0]);
        let hist = histogram(&signal, None).expect("histogram");
        close(hist.mean, 2.5);
        close(hist.median, 2.5);
        close(hist.stddev, (5.0f64 / 4.0).sqrt());

        // Odd count: median is the middle sorted value; stddev about the
        // mean 3 is sqrt((4 + 4 + 0) / 3).
        let signal = hist_signal("v(in)", vec![5.0, 1.0, 3.0]);
        let hist = histogram(&signal, None).expect("histogram");
        close(hist.median, 3.0);
        close(hist.stddev, (8.0f64 / 3.0).sqrt());
    }

    #[test]
    fn histogram_without_finite_samples_is_a_named_error() {
        let signal = hist_signal("v(in)", vec![f64::NAN, f64::INFINITY]);
        let error = histogram(&signal, None).unwrap_err();
        assert!(error.0.contains("v(in)"), "{error}");
        assert!(error.0.contains("no finite samples"), "{error}");
        let empty = hist_signal("v(empty)", Vec::new());
        let error = histogram(&empty, None).unwrap_err();
        assert!(error.0.contains("v(empty)"), "{error}");
    }

    #[test]
    fn histogram_mode_fixes_its_target_and_restores_eye_scale_and_layout() {
        let mut view = eye_fixture();
        view.select("v(clk)");
        view.set_scale_mode(ScaleMode::LogDb);
        view.set_layout_mode(LayoutMode::Strips);
        let underlying = view.normalized();
        assert!(!view.in_histogram_mode());
        assert!(!view.cursors_hidden());

        // Eye underneath: the histogram toggle leaves it untouched.
        assert_eq!(view.toggle_eye_mode(), Ok(true));
        assert_eq!(view.toggle_histogram_mode(), Ok(true));
        assert!(view.in_histogram_mode());
        assert!(view.in_eye_mode());
        assert!(view.cursors_hidden());
        // The selected visible signal is fixed as the target at entry.
        assert_eq!(view.histogram_signal(), Some("v(clk)"));
        let (name, hist) = view.active_histogram().expect("active histogram");
        assert_eq!(name, "v(clk)");
        assert_eq!(hist.counts.iter().sum::<u64>(), 601);

        // Changing the selection afterwards does not retarget the bars.
        view.select("v(ramp)");
        assert_eq!(view.histogram_signal(), Some("v(clk)"));

        // Toggling off restores eye, scale, and layout rendering exactly.
        assert_eq!(view.toggle_histogram_mode(), Ok(false));
        assert!(!view.in_histogram_mode());
        assert_eq!(view.histogram_signal(), None);
        assert_eq!(view.active_histogram(), None);
        assert!(view.in_eye_mode());
        assert_eq!(view.scale_mode(), ScaleMode::LogDb);
        assert_eq!(view.layout_mode(), LayoutMode::Strips);
        assert_eq!(view.normalized(), underlying);

        // No visible signal: entering fails and histogram mode stays off.
        view.hide_all();
        let error = view.toggle_histogram_mode().unwrap_err();
        assert!(error.0.contains("no visible signal"), "{error}");
        assert!(!view.in_histogram_mode());
    }
}
