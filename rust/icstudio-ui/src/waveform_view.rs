//! Pure waveform view model over exact result signals.
//!
//! Visibility, selection, per-signal statistics, and normalized plotting are
//! all computed here with no gpui types, so the model is fully unit-testable;
//! the workbench only paints what it describes.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_results::{ResultSet, Signal};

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

/// Visibility, selection, and plotting state over one result set.
#[derive(Debug, Clone)]
pub struct WaveformView {
    results: ResultSet,
    hidden: BTreeSet<String>,
    selected: Option<String>,
}

impl WaveformView {
    /// Wraps a result set; every signal starts visible and nothing is selected.
    pub fn new(results: ResultSet) -> Self {
        WaveformView {
            results,
            hidden: BTreeSet::new(),
            selected: None,
        }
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
}
