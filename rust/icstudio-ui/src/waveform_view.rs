//! Pure waveform view model over exact result signals.
//!
//! Visibility, selection, per-signal statistics, and normalized plotting are
//! all computed here with no gpui types, so the model is fully unit-testable;
//! the workbench only paints what it describes.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_results::{ResultSet, Signal};
use icstudio_waveform::value_at;

use crate::waveform_measure::MeasurementTemplate;

/// Inset kept between the plotted data and the edge of the plot rectangle.
pub const PLOT_PADDING: f32 = 8.0;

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

    /// Points per visible signal normalized to `[0,1]` on both axes over the
    /// union of the visible ranges, in mathematical orientation (`min` is 0,
    /// `max` is 1). Degenerate ranges map to 0.5.
    pub fn normalized(&self) -> BTreeMap<String, Vec<WaveformPoint>> {
        let mut plotted = BTreeMap::new();
        let (Some((x_min, x_max)), Some((y_min, y_max))) = (self.x_range(), self.y_range()) else {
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
        plotted
    }

    /// Points per visible signal laid out inside a `width` x `height` plot
    /// rectangle with [`PLOT_PADDING`] on every side. The y axis is inverted
    /// for screen coordinates, so the maximum value sits at the top.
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
}
