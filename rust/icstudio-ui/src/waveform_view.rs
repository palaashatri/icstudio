//! Pure waveform view model over exact result signals.
//!
//! Visibility, selection, per-signal statistics, and normalized plotting are
//! all computed here with no gpui types, so the model is fully unit-testable;
//! the workbench only paints what it describes.
//!
//! ## Derived (expression) signals
//!
//! [`WaveformView::add_expression`] evaluates an expression with
//! [`crate::waveform_expr::evaluate_expression`] and stores the result as a
//! session-only *virtual* signal alongside the wrapped [`ResultSet`]
//! (see [`DerivedSignal`]). Derived signals are listed, toggleable,
//! selectable, plottable, and usable by cursors, measurements, the eye
//! fold, the phase fold, and histograms exactly like stored signals — but they live only
//! in this view: they are **not** written into the result set or the
//! result store ([`WaveformView::results`] always returns the stored set
//! alone, so exports and the result store never see them). The
//! expression text leaves this view only through the workbench's GUI
//! workspace session ([`crate::workspace::StoredWaveformExpression`]):
//! the workbench persists the stack in the workspace session file and
//! re-registers it over the next open result set (expressions whose
//! operands are absent there are skipped). Adding the same expression again
//! re-evaluates and replaces the previous derived signal of that name; an
//! expression whose text collides with a *stored* signal name is kept under
//! a uniquified `#2`, `#3`, … name so the stored signal is never shadowed.
//! Derived values are materialized snapshots: removing an operand derived
//! signal afterwards does not re-evaluate dependents.
//!
//! ## Family (multiple-run overlay) plots
//!
//! [`WaveformView::add_family_run`] collects additional result runs
//! ([`FamilyRun`]) alongside the primary result set the view wraps, and
//! [`WaveformView::family_series`] returns, per signal, one trace per
//! *visible* family run containing that signal: values normalized over the
//! union min/max of that signal across all visible family runs (overlay
//! semantics, so runs with different ranges share one scale) and resampled
//! onto the primary run's axis by linear interpolation with clamping
//! outside each run's own axis range. Family state is session-only view
//! state, like derived signals: it is never written into the primary
//! result set or the result store. Only the run *ids* leave this view,
//! through the workbench's GUI workspace session (see the module docs
//! above): the workbench remembers them in the workspace session file
//! and reloads each run from the result store on restore, skipping
//! ids whose run no longer exists. Persisted GUI experiment runs
//! (operating-point corners/Monte Carlo/yield sweeps and the
//! optimize/sensitivity persisted re-runs) join the family through
//! this same [`WaveformView::add_family_run`] add — auto-collected by
//! the workbench when an experiment run persists, with duplicates,
//! unloadable ids, and runs beyond the cap skipped silently there
//! (the restore precedent), while the interactive "Add to family"
//! surfaces those failures as errors. Family rendering is Overlay+Linear
//! only — with Strips layout, log scale, or the eye, phase, histogram, or
//! Smith overlays active, the plot falls back to the primary run alone
//! (see [`WaveformView::in_family_mode`]); cursors and measurements always
//! operate on the primary run regardless.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_results::{ResultSet, Signal};
use icstudio_waveform::{WaveformError, value_at};

use crate::waveform_measure::{MeasurementTemplate, directional_crossing};

pub use crate::waveform_expr::evaluate_expression;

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

/// Maximum number of reference cycles folded into one phase plot.
///
/// [`phase_series`] (and [`WaveformView::phase_series`]) reuses the eye caps:
/// at most this many per-reference-cycle series are returned, counting from
/// the first rising mid-level crossing of the reference; later cycles of a
/// longer capture are omitted, not folded in.
pub const MAX_PHASE_CYCLES: usize = MAX_EYE_PERIODS;

/// Maximum number of points folded into one phase plot, across all cycles.
///
/// Reuses [`MAX_EYE_POINTS`]: [`phase_series`] stops adding points once this
/// cap is reached (the cycle in progress is returned truncated and later
/// cycles are omitted), so a dense capture cannot produce an unbounded plot.
pub const MAX_PHASE_POINTS: usize = MAX_EYE_POINTS;

/// Largest explicit histogram bin count accepted by [`histogram`].
pub const MAX_HISTOGRAM_BINS: usize = 4096;

/// Upper clamp of the default histogram bin count (see [`histogram`]).
pub const MAX_DEFAULT_HISTOGRAM_BINS: usize = 128;

/// Normalized constant-resistance values `r` whose circles the Smith grid
/// draws (load/normalized impedance `z = r`, a real number; see
/// [`smith_grid`]).
pub const SMITH_RESISTANCES: [f64; 4] = [0.5, 1.0, 2.0, 5.0];

/// Normalized constant-reactance values `x` whose arcs the Smith grid draws
/// (load/normalized impedance `z = 1 + jx`; see [`smith_grid`]).
pub const SMITH_REACTANCES: [f64; 6] = [-2.0, -1.0, -0.5, 0.5, 1.0, 2.0];

/// Maximum number of runs collected in one waveform family.
///
/// [`WaveformView::add_family_run`] accepts at most this many family runs
/// (a snapshot of the primary run added under its own manifest id counts
/// as one); further adds are rejected with an error and no state change,
/// so a family overlay stays bounded however many runs a sweep produces.
pub const MAX_FAMILY_RUNS: usize = 16;

/// Angular steps per full Smith-grid circle (the unit circle and each
/// constant-resistance circle); constant-reactance arcs use half as many
/// steps over their shorter sweep. See [`smith_grid`].
pub const SMITH_GRID_STEPS: usize = 48;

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

/// Reflection-coefficient points of one Smith pair, in sample (frequency)
/// order, with the samples that could not be plotted counted.
///
/// Produced by [`WaveformView::smith_points_detailed`]; [`WaveformView::
/// smith_points`] returns just `points`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmithPoints {
    /// Pair base name (the shared prefix of `<base>.re` and `<base>.im`).
    pub base: String,
    /// `(Re Γ, Im Γ)` per usable sample, in sample order: the reflection
    /// coefficient plotted directly in the unit-disk plane, with every
    /// point of magnitude greater than 1 clipped radially onto the unit
    /// circle (its direction is preserved, its magnitude becomes 1).
    pub points: Vec<(f64, f64)>,
    /// Samples skipped because either partner sample was not finite
    /// (NaN or infinite); they produce no point.
    pub skipped_non_finite: usize,
    /// Samples whose magnitude exceeded 1 and were clipped radially to
    /// the unit circle (see `points`).
    pub clipped: usize,
}

/// The active phase fold: the fixed plotted signal, its fixed reference,
/// and the per-reference-cycle `(phase, normalized)` series of
/// [`phase_series`]. Produced by [`WaveformView::active_phase_series`].
#[derive(Debug, Clone, PartialEq)]
pub struct ActivePhaseSeries {
    /// Plotted signal fixed when phase mode was entered.
    pub signal: String,
    /// Reference signal fixed when phase mode was entered (may be the
    /// same signal as `signal`).
    pub reference: String,
    /// One series per reference cycle, in cycle order.
    pub series: Vec<Vec<(f64, f64)>>,
}

/// One constant-resistance circle of the Smith grid, as a polyline.
///
/// For normalized resistance `r` (load impedance `z = r`, with the
/// reflection coefficient `Γ = (z - 1) / (z + 1)`) the locus is the circle
/// with center (`r / (r + 1)`, 0) and radius `1 / (r + 1)`: `r = 1` is the
/// circle centered (0.5, 0) with radius 0.5. The whole circle lies inside
/// the unit disk, touching it at Γ = 1 (the open circuit).
#[derive(Debug, Clone, PartialEq)]
pub struct SmithCircle {
    /// Circle center in unit-disk coordinates.
    pub center: (f64, f64),
    /// Circle radius; `center.0 + radius` is 1 for every resistance.
    pub radius: f64,
    /// Label such as `r=1`.
    pub label: String,
    /// Closed polyline (first point repeated at the end) in unit-disk
    /// coordinates, sweeping one full turn in [`SMITH_GRID_STEPS`] steps.
    pub points: Vec<(f64, f64)>,
}

/// One constant-reactance arc of the Smith grid, as a polyline.
///
/// For normalized reactance `x` (load impedance `z = 1 + jx`) the full
/// locus is the circle with center (1, `1 / x`) and radius `1 / |x|`; only
/// the arc inside the unit disk is drawn: from Γ at `r = 0`,
/// `((x^2 - 1) / (x^2 + 1), 2x / (x^2 + 1))`, which lies on the unit
/// circle, to Γ = 1 (the open circuit) at `r -> infinity`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmithArc {
    /// Center of the full locus circle in unit-disk coordinates.
    pub center: (f64, f64),
    /// Radius of the full locus circle.
    pub radius: f64,
    /// Normalized reactance `x` this arc belongs to.
    pub reactance: f64,
    /// Label such as `x=-0.5`.
    pub label: String,
    /// Polyline in unit-disk coordinates between the two endpoints above,
    /// sweeping the minor arc between them in `SMITH_GRID_STEPS / 2` steps.
    pub points: Vec<(f64, f64)>,
}

/// The Smith-chart grid in unit-disk coordinates: the unit circle, the
/// constant-resistance circles of [`SMITH_RESISTANCES`], and the
/// constant-reactance arcs of [`SMITH_REACTANCES`]. Produced by the free
/// function [`smith_grid`] (and [`WaveformView::smith_grid`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SmithGrid {
    /// Closed unit-circle polyline in [`SMITH_GRID_STEPS`] steps.
    pub unit_circle: Vec<(f64, f64)>,
    /// Constant-resistance circles, in [`SMITH_RESISTANCES`] order.
    pub circles: Vec<SmithCircle>,
    /// Constant-reactance arcs, in [`SMITH_REACTANCES`] order.
    pub arcs: Vec<SmithArc>,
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

/// One session-only derived signal: the expression that produced it and
/// its materialized samples.
///
/// Stored alongside (never inside) the [`ResultSet`] the view wraps; see
/// the module docs for the persistence boundary (the workbench, not
/// this view, persists the expression text in the GUI workspace
/// session).
#[derive(Debug, Clone)]
pub struct DerivedSignal {
    /// The trimmed expression text that was evaluated.
    pub expression: String,
    /// The materialized result; `signal.name` is its key in the view
    /// (the expression text, uniquified with `#2`… on a stored-name
    /// collision).
    pub signal: Signal,
}

/// One additional result run collected for a family (multiple-run overlay)
/// plot: a caller-chosen id plus the run's own result set.
///
/// The id is the key the workbench lists, toggles, and removes by. The
/// workbench's "Add to family" button uses the result set's manifest run
/// id as the family id; pure callers may use any non-empty id. Family runs
/// are session-only view state held alongside the primary result set —
/// they and their result sets are never written into the primary set or
/// the result store (only their ids are remembered by the workbench in
/// the GUI workspace session, for reload on restore). Per-run visibility
/// is view state ([`WaveformView::toggle_family_run`]), not part of this
/// struct, so a run stays exactly `{ id, results }`.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyRun {
    /// Caller-chosen run id (unique within the family).
    pub id: String,
    /// The run's result set, overlaid by [`WaveformView::family_series`].
    pub results: ResultSet,
}

/// Visibility, selection, cursor, and plotting state over one result set.
#[derive(Debug, Clone)]
pub struct WaveformView {
    results: ResultSet,
    /// Session-only derived signals by name, alongside `results`.
    derived: BTreeMap<String, DerivedSignal>,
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
    /// Phase-axis overlay on/off. Kept separate from `scale`/`layout`/`eye`
    /// so toggling phase mode off restores the previous rendering exactly.
    phase: bool,
    /// Plotted signal fixed when phase mode was entered (the selected
    /// visible signal, else the first visible one).
    phase_signal: Option<String>,
    /// Reference signal fixed when phase mode was entered (the first
    /// visible signal; may be the same signal as `phase_signal`).
    phase_reference: Option<String>,
    /// Histogram overlay on/off. Kept separate from `scale`/`layout`/`eye`
    /// so toggling the histogram off restores the previous rendering
    /// (including an active eye diagram) exactly.
    histogram: bool,
    /// Signal fixed as the histogram target when histogram mode was entered.
    histogram_signal: Option<String>,
    /// Smith-chart mode on/off. Kept separate from `scale`/`layout`/`eye`/
    /// `histogram` so toggling Smith mode off restores the previous
    /// rendering exactly.
    smith: bool,
    /// Additional runs collected for family overlay plots, in insertion
    /// order, alongside (never inside) the primary `results`.
    families: Vec<FamilyRun>,
    /// Family run ids currently hidden (per-run show/hide toggles).
    hidden_family_runs: BTreeSet<String>,
    /// Pair base fixed as the Smith target when Smith mode was entered.
    smith_base: Option<String>,
}

impl WaveformView {
    /// Wraps a result set; every signal starts visible and nothing is selected.
    /// Both cursors start shared at the middle of the visible X range.
    pub fn new(results: ResultSet) -> Self {
        let mut view = WaveformView {
            results,
            derived: BTreeMap::new(),
            hidden: BTreeSet::new(),
            selected: None,
            cursors: CursorPair::default(),
            measurement: MeasurementSelection::default(),
            scale: ScaleMode::default(),
            layout: LayoutMode::default(),
            eye: false,
            eye_signal: None,
            phase: false,
            phase_signal: None,
            phase_reference: None,
            histogram: false,
            histogram_signal: None,
            smith: false,
            smith_base: None,
            families: Vec::new(),
            hidden_family_runs: BTreeSet::new(),
        };
        if let Some((min, max)) = view.x_range() {
            view.cursors.set_x(CursorId::A, min + 0.5 * (max - min));
        }
        view
    }

    /// The wrapped result set.
    ///
    /// Derived (expression) signals are deliberately not part of it: they
    /// are session-only virtual signals held alongside the result set in
    /// this view, so they never reach the result store or the exports that
    /// serialize [`Self::results`] (only their expression texts are
    /// remembered by the workbench in the GUI workspace session).
    pub fn results(&self) -> &ResultSet {
        &self.results
    }

    /// Whether `name` is a stored or a derived signal of this view.
    fn contains_signal(&self, name: &str) -> bool {
        self.results.signals().contains_key(name) || self.derived.contains_key(name)
    }

    /// Every signal name, sorted: stored signals merged with the derived
    /// ones (both maps are ordered; the merge is sorted as a whole).
    pub fn signals(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .results
            .signals()
            .keys()
            .chain(self.derived.keys())
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Visible signal names, sorted.
    pub fn visible(&self) -> Vec<&str> {
        self.signals()
            .into_iter()
            .filter(|name| self.is_visible(name))
            .collect()
    }

    /// Whether `name` exists (stored or derived) and has not been toggled off.
    pub fn is_visible(&self, name: &str) -> bool {
        self.contains_signal(name) && !self.hidden.contains(name)
    }

    /// Flips the visibility of a known signal; unknown names are a no-op.
    pub fn toggle(&mut self, name: &str) {
        if !self.contains_signal(name) {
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

    /// Hides every signal, derived ones included.
    pub fn hide_all(&mut self) {
        self.hidden = self.signals().into_iter().map(str::to_string).collect();
    }

    /// Shows only `name`; unknown names are a no-op.
    pub fn show_only(&mut self, name: &str) {
        if !self.contains_signal(name) {
            return;
        }
        self.hidden = self
            .signals()
            .into_iter()
            .filter(|candidate| *candidate != name)
            .map(str::to_string)
            .collect();
    }

    /// The selected signal, if any.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Selects a known signal (stored or derived); unknown names are ignored.
    pub fn select(&mut self, name: &str) {
        if self.contains_signal(name) {
            self.selected = Some(name.to_string());
        }
    }

    /// One signal by name: a derived signal when `name` is derived, else
    /// the stored signal of that name (the two name spaces are disjoint —
    /// see [`Self::add_expression`]).
    pub fn signal(&self, name: &str) -> Option<&Signal> {
        self.derived
            .get(name)
            .map(|derived| &derived.signal)
            .or_else(|| self.results.signals().get(name))
    }

    /// Whether `name` is a session-only derived signal of this view.
    pub fn is_derived(&self, name: &str) -> bool {
        self.derived.contains_key(name)
    }

    /// Derived signal names, sorted. Empty until an expression is added.
    pub fn derived_signals(&self) -> Vec<&str> {
        self.derived.keys().map(String::as_str).collect()
    }

    /// Every derived signal by name (`expression` text plus samples).
    pub fn derived(&self) -> &BTreeMap<String, DerivedSignal> {
        &self.derived
    }

    /// The expression that produced the derived signal `name`, if any.
    pub fn derived_expression(&self, name: &str) -> Option<&str> {
        self.derived
            .get(name)
            .map(|derived| derived.expression.as_str())
    }

    /// Evaluates `expression` over every signal of this view (stored and
    /// already-derived alike) and adds the result as a session-only derived
    /// signal, visible and selected; returns its name.
    ///
    /// The derived name is the trimmed expression text. Adding the same
    /// expression again re-evaluates and replaces that derived signal. When
    /// the text collides with a *stored* signal name the derived signal is
    /// kept under a uniquified `name#2`, `name#3`, … name instead, so stored
    /// signals are never shadowed or mutated. On error (parse error, unknown
    /// signal, axis mismatch — see [`evaluate_expression`]) the view is left
    /// completely unchanged and the error is returned. The derived signal
    /// is not written into [`Self::results`] or the result store; the
    /// expression text is persisted only by the workbench in the GUI
    /// workspace session (module docs).
    pub fn add_expression(&mut self, expression: &str) -> Result<String, WaveformError> {
        let trimmed = expression.trim();
        if trimmed.is_empty() {
            return Err(WaveformError(
                "parse error at byte 0: empty expression".to_string(),
            ));
        }
        let mut available: BTreeMap<String, &Signal> = self
            .results
            .signals()
            .iter()
            .map(|(name, signal)| (name.clone(), signal))
            .collect();
        for (name, derived) in &self.derived {
            available.insert(name.clone(), &derived.signal);
        }
        // Evaluate before mutating anything: an error leaves the view as-is.
        let mut evaluated = evaluate_expression(expression, &available)?;
        let base_name = evaluated.name.clone();
        // Re-adding the same expression text replaces the derived signal it
        // produced before, even when that signal was uniquified against a
        // stored name (so its key differs from the expression text).
        let existing = self
            .derived
            .iter()
            .find(|(_, derived)| derived.expression == trimmed)
            .map(|(name, _)| name.clone());
        let name = if let Some(existing) = existing {
            existing
        } else if self.derived.contains_key(&base_name) {
            base_name
        } else if self.results.signals().contains_key(&base_name) {
            let mut suffix = 2u32;
            loop {
                let candidate = format!("{base_name}#{suffix}");
                if !self.contains_signal(&candidate) {
                    break candidate;
                }
                suffix += 1;
            }
        } else {
            base_name
        };
        evaluated.name = name.clone();
        self.derived.insert(
            name.clone(),
            DerivedSignal {
                expression: trimmed.to_string(),
                signal: evaluated,
            },
        );
        self.hidden.remove(&name);
        self.selected = Some(name.clone());
        Ok(name)
    }

    /// Alias of [`Self::add_expression`].
    pub fn add_derived(&mut self, expression: &str) -> Result<String, WaveformError> {
        self.add_expression(expression)
    }

    /// Removes the derived signal `name`; returns whether one was removed.
    ///
    /// Stored signals cannot be removed this way. Removing the selected,
    /// eye, phase (plotted or reference), histogram, or Smith target clears
    /// that state (the overlay mode itself is left, rather than pointing at
    /// a vanished signal). Derived signals built from the removed one keep
    /// their materialized samples:
    /// they are snapshots, not live formulas.
    pub fn remove_derived(&mut self, name: &str) -> bool {
        if self.derived.remove(name).is_none() {
            return false;
        }
        self.hidden.remove(name);
        if self.selected.as_deref() == Some(name) {
            self.selected = None;
        }
        if self.eye_signal.as_deref() == Some(name) {
            self.eye = false;
            self.eye_signal = None;
        }
        if self.phase_signal.as_deref() == Some(name)
            || self.phase_reference.as_deref() == Some(name)
        {
            self.phase = false;
            self.phase_signal = None;
            self.phase_reference = None;
        }
        if self.histogram_signal.as_deref() == Some(name) {
            self.histogram = false;
            self.histogram_signal = None;
        }
        if let Some(base) = self.smith_base.as_deref()
            && (name == base || name == format!("{base}.re") || name == format!("{base}.im"))
        {
            self.smith = false;
            self.smith_base = None;
        }
        true
    }

    // -- Family (multiple-run overlay) plots ------------------------------

    /// Adds `results` to the family overlay under `id`, visible by default.
    ///
    /// At most [`MAX_FAMILY_RUNS`] family runs are collected. A duplicate
    /// `id` (an existing family entry with the same id) or an empty id is
    /// rejected, as is an add beyond the cap; on any error the family is
    /// left completely unchanged. The primary run's own manifest id is
    /// *not* a duplicate: the workbench "Add to family" button adds a
    /// snapshot of the currently open (primary) result set under that id
    /// so the primary participates in the overlay when another run is
    /// added after it. Family runs are session-only view state: they are
    /// never written into [`Self::results`], the result store, or any
    /// export (only their ids are remembered by the workbench in the GUI
    /// workspace session), and cursors and measurements keep operating on
    /// the primary run alone.
    pub fn add_family_run(
        &mut self,
        id: impl Into<String>,
        results: ResultSet,
    ) -> Result<(), WaveformError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(WaveformError("family run id must not be empty".to_string()));
        }
        if self.families.iter().any(|run| run.id == id) {
            return Err(WaveformError(format!(
                "duplicate family run id '{id}': a run with this id is already in the family"
            )));
        }
        if self.families.len() >= MAX_FAMILY_RUNS {
            return Err(WaveformError(format!(
                "too many family runs: the family is capped at {MAX_FAMILY_RUNS} runs"
            )));
        }
        self.families.push(FamilyRun { id, results });
        Ok(())
    }

    /// Removes the family run `id`; returns whether one was removed.
    ///
    /// Also forgets the run's hidden state, so re-adding the same id later
    /// starts visible. Removing the entry that matches the primary run's
    /// manifest id (the snapshot the "Add to family" button adds for the
    /// currently open result set) removes only that snapshot — the
    /// primary run itself remains the base trace — and when no second
    /// visible family run remains the overlay falls back to single-run
    /// mode (the primary plot alone; see [`Self::in_family_mode`]).
    /// Unknown ids are a no-op.
    pub fn remove_family_run(&mut self, id: &str) -> bool {
        let Some(index) = self.families.iter().position(|run| run.id == id) else {
            return false;
        };
        self.families.remove(index);
        self.hidden_family_runs.remove(id);
        true
    }

    /// Every family run, in insertion order (the order they were added,
    /// not sorted by id). Hidden runs are included; use
    /// [`Self::visible_family_runs`] for the shown subset.
    pub fn family_runs(&self) -> &[FamilyRun] {
        &self.families
    }

    /// The family run `id`, if one is collected.
    pub fn family_run(&self, id: &str) -> Option<&FamilyRun> {
        self.families.iter().find(|run| run.id == id)
    }

    /// Whether the family run `id` exists and is not hidden. Unknown ids
    /// report `false`.
    pub fn is_family_run_visible(&self, id: &str) -> bool {
        self.family_run(id).is_some() && !self.hidden_family_runs.contains(id)
    }

    /// Shows or hides the family run `id`; returns whether such a run
    /// exists. Unknown ids change nothing. Hiding a run only affects
    /// family overlay rendering: signal visibility, cursors, and
    /// measurements (all primary-run state) are untouched.
    pub fn set_family_run_visible(&mut self, id: &str, visible: bool) -> bool {
        if self.family_run(id).is_none() {
            return false;
        }
        if visible {
            self.hidden_family_runs.remove(id);
        } else {
            self.hidden_family_runs.insert(id.to_string());
        }
        true
    }

    /// Flips the visibility of the family run `id` and returns its new
    /// visibility (`false` for an unknown id, which changes nothing).
    pub fn toggle_family_run(&mut self, id: &str) -> bool {
        if self.family_run(id).is_none() {
            return false;
        }
        let visible = !self.hidden_family_runs.contains(id);
        self.set_family_run_visible(id, !visible);
        !visible
    }

    /// Visible family runs, in insertion order.
    pub fn visible_family_runs(&self) -> Vec<&FamilyRun> {
        self.families
            .iter()
            .filter(|run| !self.hidden_family_runs.contains(&run.id))
            .collect()
    }

    /// Whether family overlay rendering is active: at least two visible
    /// family runs collected, in Overlay layout with Linear scale, and no
    /// eye, phase, histogram, or Smith overlay on.
    ///
    /// Family mode is Overlay+Linear only. With Strips layout, the log
    /// (dB) scale, or any overlay mode active this returns `false` and
    /// the plot falls back to the primary run alone (the family runs stay
    /// collected and resume overlaying when the other mode is left).
    /// Cursors and measurements always operate on the primary run, in
    /// family mode included.
    pub fn in_family_mode(&self) -> bool {
        self.layout == LayoutMode::Overlay
            && self.scale == ScaleMode::Linear
            && !self.eye
            && !self.phase
            && !self.histogram
            && !self.smith
            && self.visible_family_runs().len() >= 2
    }

    /// Alias of [`Self::in_family_mode`].
    pub fn family_mode_active(&self) -> bool {
        self.in_family_mode()
    }

    /// Family traces of `signal`: one `(run_id, points)` series per
    /// visible family run containing a signal of that name, in family
    /// insertion order.
    ///
    /// Each point is `(x, normalized_y)`: `x` is a sample of the primary
    /// run's axis for that signal (the resampling axis — when the primary
    /// has no signal of that name, the first visible containing family
    /// run's axis is used instead), and `normalized_y` is the linearly
    /// interpolated value at `x` normalized over the union min/max of the
    /// signal across all visible family runs containing it (finite
    /// samples only; a degenerate union maps to 0.5, as [`normalize`]
    /// does). Interpolation clamps outside each run's own axis range to
    /// its endpoint values, mirroring
    /// [`icstudio_waveform::value_at`]. Runs without the signal, runs
    /// whose signal has no samples, and hidden runs are skipped; an
    /// unknown signal (or an empty resampling axis) yields an empty vec.
    ///
    /// The primary run is not itself a series here: it participates in
    /// the overlay through its own snapshot when one is in the family
    /// (the workbench "Add to family" button adds exactly that), and its
    /// normal trace is painted by the primary plot otherwise. Callers
    /// paint these series only in [`Self::in_family_mode`]; in every other
    /// mode rendering falls back to the primary run alone.
    pub fn family_series(&self, signal: &str) -> Vec<(String, Vec<(f64, f64)>)> {
        let mut containing: Vec<&FamilyRun> = Vec::new();
        for run in self.visible_family_runs() {
            match run.results.signals().get(signal) {
                Some(stored) if !stored.axis.is_empty() => containing.push(run),
                _ => continue,
            }
        }
        if containing.is_empty() {
            return Vec::new();
        }
        // Resampling axis: the primary run's axis for this signal when it
        // has one (stored or derived), else the first containing run's.
        let base_axis: &[f64] = match self.signal(signal) {
            Some(primary) if !primary.axis.is_empty() => &primary.axis,
            _ => &containing[0].results.signals()[signal].axis,
        };
        if base_axis.is_empty() {
            return Vec::new();
        }
        // Union value range across every visible run containing the signal.
        let mut union: Option<(f64, f64)> = None;
        for run in &containing {
            let stored = &run.results.signals()[signal];
            if let Some((low, high)) = finite_range(stored) {
                union = Some(match union {
                    Some((min, max)) => (min.min(low), high.max(max)),
                    None => (low, high),
                });
            }
        }
        let (y_min, y_max) = union.unwrap_or((0.0, 0.0));
        containing
            .iter()
            .map(|run| {
                let stored = &run.results.signals()[signal];
                let points = base_axis
                    .iter()
                    .map(|&x| (x, normalize(interpolated_value(stored, x), y_min, y_max)))
                    .collect();
                (run.id.clone(), points)
            })
            .collect()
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
                (name, decimate(mapped))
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

    // -- Phase-axis fold ----------------------------------------------------

    /// Whether phase mode is on. Phase mode is a display overlay separate
    /// from the scale, layout, and eye modes: turning it off restores
    /// whichever rendering was active before it exactly. Cursors and
    /// measurements are unaffected (cursors are merely hidden and inert
    /// while it is on, exactly as in eye mode; see
    /// [`Self::cursors_hidden`]).
    ///
    /// Plot precedence when several overlays are on at once, highest
    /// first: histogram, then Smith, then phase, then eye, then the normal
    /// traces. The overlays underneath are left untouched and resume
    /// unchanged when the winning overlay is toggled off.
    pub fn in_phase_mode(&self) -> bool {
        self.phase
    }

    /// Plotted signal fixed as the phase target when phase mode was
    /// entered, if any.
    ///
    /// The plotted signal is the primary signal at entry (the selected
    /// signal when visible, else the first visible one) and stays fixed
    /// while phase mode is on, even if the selection or visibility changes
    /// afterwards.
    pub fn phase_signal(&self) -> Option<&str> {
        self.phase_signal.as_deref()
    }

    /// Reference signal fixed when phase mode was entered, if any.
    ///
    /// The reference is the first visible signal at entry and stays fixed
    /// while phase mode is on, even if the selection or visibility changes
    /// afterwards. It may be the same signal as [`Self::phase_signal`]
    /// (when the plotted signal is the first visible one, or is the only
    /// visible one); then the phase fold reduces to an eye-like fold of
    /// that signal (see [`phase_series`]).
    pub fn phase_reference(&self) -> Option<&str> {
        self.phase_reference.as_deref()
    }

    /// Enters or leaves phase mode, returning the new state.
    ///
    /// Entering fixes the plotted signal (the selected visible signal, else
    /// the first visible) and the reference (the first visible signal,
    /// which may be the same signal) and validates the fold first: with no
    /// visible signal, a mismatched axis between the two, or a reference
    /// that is not periodic enough for [`Self::phase_series`], the named
    /// error is returned and phase mode stays off, so the previous plot
    /// mode is untouched. Leaving phase mode always succeeds and restores
    /// the previous scale/layout rendering (and any underlying eye,
    /// Smith, or histogram overlay) exactly.
    ///
    /// While phase mode is on it takes precedence in the plot over an
    /// active eye diagram, but not over Smith or histogram mode (see
    /// [`Self::in_phase_mode`] for the full order); neither underlying
    /// mode is disturbed.
    pub fn set_phase_mode(&mut self, on: bool) -> Result<bool, WaveformError> {
        if on == self.phase {
            return Ok(self.phase);
        }
        if !on {
            self.phase = false;
            self.phase_signal = None;
            self.phase_reference = None;
            return Ok(false);
        }
        let Some(plotted) = self.primary_signal_name() else {
            return Err(WaveformError(
                "no visible signal for a phase plot".to_string(),
            ));
        };
        let Some(reference) = self.visible().into_iter().next().map(str::to_string) else {
            return Err(WaveformError(
                "no visible signal for a phase plot".to_string(),
            ));
        };
        // Validate (and discard) the fold: entering phase mode must not
        // paint a phase plot for a reference that turns out not to be
        // periodic, or for a pair that does not share an axis.
        self.phase_series(&plotted, &reference)?;
        self.phase_signal = Some(plotted);
        self.phase_reference = Some(reference);
        self.phase = true;
        Ok(true)
    }

    /// Flips phase mode; see [`Self::set_phase_mode`].
    pub fn toggle_phase_mode(&mut self) -> Result<bool, WaveformError> {
        self.set_phase_mode(!self.phase)
    }

    /// Per-reference-cycle phase traces of `signal` against `reference`:
    /// one series per reference cycle, each a list of
    /// `(phase, normalized_value)` points in plot space.
    ///
    /// Mirrors [`Self::eye_series`] for the named view signals; see the
    /// free function [`phase_series`] for the folding, axis, period, and
    /// cap rules. Unknown names are named errors.
    pub fn phase_series(
        &self,
        signal: &str,
        reference: &str,
    ) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
        self.phase_series_capped(signal, reference, MAX_PHASE_CYCLES, MAX_PHASE_POINTS)
    }

    /// [`Self::phase_series`] with explicit caps, so tests can exercise
    /// the truncation policy without building huge fixtures.
    fn phase_series_capped(
        &self,
        signal: &str,
        reference: &str,
        max_cycles: usize,
        max_points: usize,
    ) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
        let Some(plotted) = self.signal(signal) else {
            return Err(WaveformError(format!(
                "signal '{signal}' not found for a phase plot (reference '{reference}')"
            )));
        };
        let Some(reference_signal) = self.signal(reference) else {
            return Err(WaveformError(format!(
                "reference signal '{reference}' not found for a phase plot of signal '{signal}'"
            )));
        };
        phase_series_capped(plotted, reference_signal, max_cycles, max_points)
    }

    /// The active phase fold (see [`ActivePhaseSeries`]) with the default
    /// caps, or `None` when phase mode is off (or its fixed targets no
    /// longer yield a fold).
    pub fn active_phase_series(&self) -> Option<ActivePhaseSeries> {
        if !self.phase {
            return None;
        }
        let signal = self.phase_signal.as_deref()?;
        let reference = self.phase_reference.as_deref()?;
        let series = self.phase_series(signal, reference).ok()?;
        Some(ActivePhaseSeries {
            signal: signal.to_string(),
            reference: reference.to_string(),
            series,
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

    /// Whether the cursors are hidden: in eye, phase, histogram, or Smith
    /// mode. Hidden cursors keep their positions and become visible again
    /// exactly when the overlay mode is left.
    pub fn cursors_hidden(&self) -> bool {
        self.eye || self.phase || self.histogram || self.smith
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

    // -- Smith chart --------------------------------------------------------

    /// Whether Smith-chart mode is on. Smith mode is a display overlay
    /// separate from the scale, layout, eye, and histogram modes: turning
    /// it off restores whichever of those was active before exactly, and
    /// cursors and measurements are unaffected (cursors are merely hidden
    /// and inert while it is on, exactly as in eye, phase, and histogram modes).
    pub fn in_smith_mode(&self) -> bool {
        self.smith
    }

    /// Pair base fixed as the Smith target when Smith mode was entered.
    ///
    /// The target is chosen at entry (see [`Self::set_smith_mode`]) and
    /// stays fixed while Smith mode is on, even if the selection or
    /// visibility changes afterwards.
    pub fn smith_base(&self) -> Option<&str> {
        self.smith_base.as_deref()
    }

    /// [`Self::smith_base`] under the name the eye/histogram targets use.
    pub fn smith_signal(&self) -> Option<&str> {
        self.smith_base()
    }

    /// Bases of every complete complex pair among the view's signals
    /// (stored or derived), sorted.
    ///
    /// A complex quantity is stored as two signals named `<base>.re` and
    /// `<base>.im`; a base is listed only when both partners are present
    /// (visibility does not matter here). A lone `.re` or `.im` partner
    /// is not a pair.
    pub fn smith_pairs(&self) -> Vec<String> {
        let names = self.signals();
        let mut pairs: Vec<String> = names
            .iter()
            .filter_map(|name| name.strip_suffix(".re"))
            .filter(|base| names.iter().any(|name| *name == format!("{base}.im")))
            .map(str::to_string)
            .collect();
        pairs.sort();
        pairs
    }

    /// Reflection-coefficient points of the pair named by `base`, as
    /// `(Re Γ, Im Γ)` in sample (frequency) order.
    ///
    /// `base` is the shared prefix of the `<base>.re` / `<base>.im`
    /// signals; a trailing `.re` or `.im` on `base` itself is stripped.
    /// Points are plotted directly in the unit-disk plane, with samples
    /// of magnitude greater than 1 clipped radially to the unit circle
    /// and samples with a non-finite partner skipped; use
    /// [`Self::smith_points_detailed`] for those counts. Missing
    /// partners and mismatched lengths/axes are named errors.
    pub fn smith_points(&self, base: &str) -> Result<Vec<(f64, f64)>, WaveformError> {
        Ok(self.smith_points_detailed(base)?.points)
    }

    /// [`Self::smith_points`] with the skipped-non-finite and clipped
    /// sample counts (see [`SmithPoints`]).
    ///
    /// The two partners must share the same axis: equal lengths and
    /// elementwise-equal axis samples (exact `f64` equality, `-0.0 == 0.0`
    /// included). A partner without its counterpart, a length mismatch,
    /// or an axis mismatch is a named error mentioning both signals.
    pub fn smith_points_detailed(&self, base: &str) -> Result<SmithPoints, WaveformError> {
        let base = smith_base_name(base);
        let re_name = format!("{base}.re");
        let im_name = format!("{base}.im");
        let re = self.signal(&re_name);
        let im = self.signal(&im_name);
        let (re, im) = match (re, im) {
            (Some(re), Some(im)) => (re, im),
            (None, None) => {
                return Err(WaveformError(format!(
                    "no Smith pair for base '{base}': neither '{re_name}' nor '{im_name}' is present"
                )));
            }
            (Some(_), None) => {
                return Err(WaveformError(format!(
                    "Smith pair '{base}' is incomplete: missing partner '{im_name}'"
                )));
            }
            (None, Some(_)) => {
                return Err(WaveformError(format!(
                    "Smith pair '{base}' is incomplete: missing partner '{re_name}'"
                )));
            }
        };
        if re.values.len() != im.values.len() {
            return Err(WaveformError(format!(
                "Smith pair '{base}' signals '{re_name}' and '{im_name}' have mismatched lengths: {} versus {} samples",
                re.values.len(),
                im.values.len()
            )));
        }
        if re.axis.len() != im.axis.len() {
            return Err(WaveformError(format!(
                "Smith pair '{base}' signals '{re_name}' and '{im_name}' have mismatched axes: {} versus {} samples",
                re.axis.len(),
                im.axis.len()
            )));
        }
        if re.axis.iter().zip(im.axis.iter()).any(|(a, b)| a != b) {
            return Err(WaveformError(format!(
                "Smith pair '{base}' signals '{re_name}' and '{im_name}' have mismatched axes"
            )));
        }
        let mut points = Vec::with_capacity(re.values.len());
        let mut skipped_non_finite = 0usize;
        let mut clipped = 0usize;
        for (real, imag) in re.values.iter().zip(im.values.iter()) {
            if !real.is_finite() || !imag.is_finite() {
                skipped_non_finite += 1;
                continue;
            }
            let magnitude = real.hypot(*imag);
            if magnitude > 1.0 {
                clipped += 1;
                points.push((real / magnitude, imag / magnitude));
            } else {
                points.push((*real, *imag));
            }
        }
        Ok(SmithPoints {
            base: base.to_string(),
            points,
            skipped_non_finite,
            clipped,
        })
    }

    /// [`smith_grid`] as a method, for callers holding a view.
    pub fn smith_grid(&self) -> SmithGrid {
        crate::waveform_view::smith_grid()
    }

    /// Enters or leaves Smith mode, returning the new state.
    ///
    /// Entering picks the pair to plot, in order: the selected visible
    /// signal's pair (a selected `<base>.re`/`<base>.im` or `<base>`
    /// itself), else the first pair (sorted) whose partners are both
    /// visible, else the first complete pair. It then validates that
    /// pair with [`Self::smith_points_detailed`]: with no complete pair,
    /// mismatched partners, or no finite sample at all, the error is
    /// returned and Smith mode stays off, so the previous plot mode is
    /// untouched. Leaving Smith mode always succeeds and restores the
    /// previous rendering.
    ///
    /// While Smith mode is on it takes precedence in the plot over an
    /// active eye diagram, and a histogram (which takes precedence over
    /// both) hides it until the histogram is left; neither underlying
    /// mode is disturbed.
    pub fn set_smith_mode(&mut self, on: bool) -> Result<bool, WaveformError> {
        if on == self.smith {
            return Ok(self.smith);
        }
        if !on {
            self.smith = false;
            self.smith_base = None;
            return Ok(false);
        }
        let Some(base) = self.primary_smith_base() else {
            return Err(WaveformError(
                "no complete Smith pair for a Smith chart: need signals named \
                 '<base>.re' and '<base>.im'"
                    .to_string(),
            ));
        };
        let detailed = self.smith_points_detailed(&base)?;
        if detailed.points.is_empty() {
            return Err(WaveformError(format!(
                "Smith pair '{base}' has no finite samples for a Smith chart"
            )));
        }
        self.smith_base = Some(base);
        self.smith = true;
        Ok(true)
    }

    /// Flips Smith mode; see [`Self::set_smith_mode`].
    pub fn toggle_smith_mode(&mut self) -> Result<bool, WaveformError> {
        self.set_smith_mode(!self.smith)
    }

    /// Pair base chosen by [`Self::set_smith_mode`] when entering.
    fn primary_smith_base(&self) -> Option<String> {
        let pairs = self.smith_pairs();
        if pairs.is_empty() {
            return None;
        }
        if let Some(selected) = self
            .selected()
            .filter(|name| self.is_visible(name))
            .map(smith_base_name)
            .filter(|base| pairs.iter().any(|pair| pair == base))
        {
            return Some(selected.to_string());
        }
        if let Some(pair) = pairs.iter().find(|base| {
            self.is_visible(&format!("{base}.re")) && self.is_visible(&format!("{base}.im"))
        }) {
            return Some(pair.clone());
        }
        pairs.into_iter().next()
    }

    /// The active Smith pair as `(base, points)`, or `None` when Smith
    /// mode is off (or its fixed target no longer yields points).
    pub fn active_smith_points(&self) -> Option<(String, SmithPoints)> {
        if !self.smith {
            return None;
        }
        let base = self.smith_base.as_deref()?;
        let detailed = self.smith_points_detailed(base).ok()?;
        Some((base.to_string(), detailed))
    }

    /// Alias of [`Self::active_smith_points`].
    pub fn active_smith(&self) -> Option<(String, SmithPoints)> {
        self.active_smith_points()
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

/// Base name of a Smith partner (or base) signal name: strips one trailing
/// `.re`/`.im`; any other name is its own base.
fn smith_base_name(name: &str) -> &str {
    name.strip_suffix(".re")
        .or_else(|| name.strip_suffix(".im"))
        .unwrap_or(name)
}

/// The Smith-chart grid as polylines in unit-disk coordinates; see
/// [`SmithGrid`], [`SmithCircle`], and [`SmithArc`] for the formulas.
///
/// With the reflection coefficient `Γ = (z - 1) / (z + 1)` of a normalized
/// load `z`: constant resistance `z = r` gives the circle centered
/// (`r / (r + 1)`, 0) with radius `1 / (r + 1)` (so `r = 1` is center
/// (0.5, 0), radius 0.5), and constant reactance `z = 1 + jx` gives the
/// circle centered (1, `1 / x`) with radius `1 / |x|`, of which only the
/// arc inside the unit disk — from `((x^2 - 1) / (x^2 + 1),
/// 2x / (x^2 + 1))` at `r = 0` to (1, 0) at `r -> infinity` — is drawn,
/// swept the short way between its endpoint angles about that center.
pub fn smith_grid() -> SmithGrid {
    use std::f64::consts::{PI, TAU};

    let ring = |steps: usize, center: (f64, f64), radius: f64| -> Vec<(f64, f64)> {
        (0..=steps)
            .map(|step| {
                let angle = TAU * step as f64 / steps as f64;
                (
                    center.0 + radius * angle.cos(),
                    center.1 + radius * angle.sin(),
                )
            })
            .collect()
    };
    let unit_circle = ring(SMITH_GRID_STEPS, (0.0, 0.0), 1.0);
    let circles = SMITH_RESISTANCES
        .into_iter()
        .map(|r| {
            let center = (r / (r + 1.0), 0.0);
            let radius = 1.0 / (r + 1.0);
            SmithCircle {
                center,
                radius,
                label: format!("r={r}"),
                points: ring(SMITH_GRID_STEPS, center, radius),
            }
        })
        .collect();
    let arc_steps = (SMITH_GRID_STEPS / 2).max(1);
    let arcs = SMITH_REACTANCES
        .into_iter()
        .map(|x| {
            let center = (1.0, 1.0 / x);
            let radius = 1.0 / x.abs();
            let start = ((x * x - 1.0) / (x * x + 1.0), 2.0 * x / (x * x + 1.0));
            let angle_of = |point: (f64, f64)| (point.1 - center.1).atan2(point.0 - center.0);
            let start_angle = angle_of(start);
            // Signed sweep from the start endpoint to Γ = 1, normalized to
            // (-π, π]: the minor arc, which is the part inside the disk.
            let mut sweep = (angle_of((1.0, 0.0)) - start_angle).rem_euclid(TAU);
            if sweep > PI {
                sweep -= TAU;
            }
            let points = (0..=arc_steps)
                .map(|step| {
                    let angle = start_angle + sweep * step as f64 / arc_steps as f64;
                    (
                        center.0 + radius * angle.cos(),
                        center.1 + radius * angle.sin(),
                    )
                })
                .collect();
            SmithArc {
                center,
                radius,
                reactance: x,
                label: format!("x={x}"),
                points,
            }
        })
        .collect();
    SmithGrid {
        unit_circle,
        circles,
        arcs,
    }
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

/// Folds `signal` against `reference` into one `(phase, normalized)` series
/// per reference cycle: the phase-axis analogue of
/// [`WaveformView::eye_series`], but with the horizontal axis warped by the
/// reference itself instead of by a fixed mean period.
///
/// Both signals must share an *identical* axis (equal lengths and
/// elementwise-equal axis samples, exact `f64` equality); a mismatch is a
/// named error mentioning both signals. The reference period is estimated
/// exactly as in eye mode, from rising crossings of the reference's mid
/// level `(min + max) / 2` with the same linearly interpolated crossing
/// logic as the frequency measurement
/// ([`crate::waveform_measure::directional_crossing`], via
/// `directional_crossing`); at least 2 periods (3 rising crossings) are
/// required, else a named error mentioning the reference (and the plotted
/// signal) is returned.
///
/// For a sample at axis position `t` inside reference cycle `k`, bounded by
/// consecutive rising crossings `c[k]` and `c[k + 1]`, the phase is the
/// linear interpolation
///
/// `phase = (t - c[k]) / (c[k + 1] - c[k])`,
///
/// i.e. phase `0` at `c[k]` and `1` at `c[k + 1]`, linearly interpolated
/// between consecutive reference rising crossings. Each cycle therefore
/// spans exactly `[0, 1]` however long it lasted: unlike the eye fold,
/// which lays every period on the fixed mean-period grid
/// `first + k * period`, a cycle whose crossings are farther apart (or
/// closer) is stretched (or compressed) to the full phase range. Samples
/// before the first rising crossing and after the last one belong to no
/// bounded cycle and are omitted. Every cycle gets a linearly interpolated
/// boundary point at its start (phase 0) and end (phase 1) from the plotted
/// signal, so cycles are separate series and never join across a boundary.
///
/// The plotted value is linear-only, exactly as in eye mode: the signal's
/// samples are normalized over the signal's own finite `min..max` to
/// `[0, 1]`, regardless of any scale mode. A signal with no finite samples,
/// or no value span, is a named error, as is a reference with no finite
/// samples or no value span.
///
/// When `signal` and `reference` are the same signal the fold reduces to
/// an eye-like fold of that signal — with each cycle bounded by its own
/// actual crossings rather than by the mean-period grid, which coincides
/// with [`WaveformView::eye_series`] for a perfectly periodic capture.
///
/// At most [`MAX_PHASE_CYCLES`] cycles and [`MAX_PHASE_POINTS`] points are
/// returned (the eye caps, reused); see those constants for the truncation
/// policy. [`WaveformView::phase_series`] is the named-signal form of this
/// function.
pub fn phase_series(
    signal: &Signal,
    reference: &Signal,
) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
    phase_series_capped(signal, reference, MAX_PHASE_CYCLES, MAX_PHASE_POINTS)
}

/// [`phase_series`] with explicit caps, so tests can exercise the
/// truncation policy without building huge fixtures.
fn phase_series_capped(
    signal: &Signal,
    reference: &Signal,
    max_cycles: usize,
    max_points: usize,
) -> Result<Vec<Vec<(f64, f64)>>, WaveformError> {
    icstudio_waveform::validate(signal)?;
    icstudio_waveform::validate(reference)?;
    if signal.axis.len() != reference.axis.len() {
        return Err(WaveformError(format!(
            "phase plot signals '{}' and '{}' have mismatched axes: {} versus {} samples",
            signal.name,
            reference.name,
            signal.axis.len(),
            reference.axis.len()
        )));
    }
    if signal
        .axis
        .iter()
        .zip(reference.axis.iter())
        .any(|(a, b)| a != b)
    {
        return Err(WaveformError(format!(
            "phase plot signals '{}' and '{}' have mismatched axes",
            signal.name, reference.name
        )));
    }
    let Some((ref_min, ref_max)) = finite_range(reference) else {
        return Err(WaveformError(format!(
            "reference signal '{}' has no finite samples for a phase plot of signal '{}'",
            reference.name, signal.name
        )));
    };
    if ref_max <= ref_min {
        return Err(WaveformError(format!(
            "reference signal '{}' has no value span for a phase plot of signal '{}'",
            reference.name, signal.name
        )));
    }
    let mid = ref_min + 0.5 * (ref_max - ref_min);
    let mut crossings = Vec::new();
    let mut after = f64::NEG_INFINITY;
    while let Some(position) = directional_crossing(reference, mid, true, after) {
        crossings.push(position);
        after = position;
    }
    if crossings.len() < 3 {
        return Err(WaveformError(format!(
            "reference signal '{}' is not periodic enough for a phase plot of signal '{}': \
             need at least 2 periods (3 rising crossings of mid level {mid}), \
             found {} rising crossing(s)",
            reference.name,
            signal.name,
            crossings.len()
        )));
    }
    for pair in crossings.windows(2) {
        let span = pair[1] - pair[0];
        if !span.is_finite() || span <= 0.0 {
            return Err(WaveformError(format!(
                "reference signal '{}' rising crossings do not define positive periods \
                 for a phase plot of signal '{}'",
                reference.name, signal.name
            )));
        }
    }
    let Some((min, max)) = finite_range(signal) else {
        return Err(WaveformError(format!(
            "signal '{}' has no finite samples for a phase plot (reference '{}')",
            signal.name, reference.name
        )));
    };
    if max <= min {
        return Err(WaveformError(format!(
            "signal '{}' has no value span for a phase plot (reference '{}')",
            signal.name, reference.name
        )));
    }
    Ok(fold_phase_cycles(
        signal, &crossings, min, max, max_cycles, max_points,
    ))
}

/// Folds `signal` into per-cycle `(phase, normalized)` series on the
/// consecutive-crossing grid `crossings[k]..crossings[k + 1]` (see
/// [`phase_series`] for the phase formula).
///
/// Each cycle gets a linearly interpolated boundary point at its start
/// (phase 0) and end (phase 1); interior samples keep their linearly
/// interpolated phase within the cycle. Cycles are collected until
/// `max_cycles` cycles or `max_points` total points are reached, whichever
/// comes first; a cycle cut short by the point cap is returned truncated.
fn fold_phase_cycles(
    signal: &Signal,
    crossings: &[f64],
    min: f64,
    max: f64,
    max_cycles: usize,
    max_points: usize,
) -> Vec<Vec<(f64, f64)>> {
    let axis = &signal.axis;
    let values = &signal.values;
    let mut cycles = Vec::new();
    let mut total = 0usize;
    for pair in crossings.windows(2).take(max_cycles) {
        let (start, end) = (pair[0], pair[1]);
        let span = end - start;
        let mut points = Vec::new();
        let mut capped = !push_phase_point(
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
                let phase = (axis[index] - start) / span;
                if !push_phase_point(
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
        if !capped {
            capped = !push_phase_point(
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

/// Pushes one normalized phase point unless the total cap is already
/// reached; returns whether the point was added.
fn push_phase_point(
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

/// Maps `value` into `[0,1]` over `[min, max]`: `min` becomes 0, `max` becomes
/// 1. A degenerate range or a non-finite input maps to 0.5.
pub fn normalize(value: f64, min: f64, max: f64) -> f64 {
    if !value.is_finite() || !min.is_finite() || !max.is_finite() || max <= min {
        return 0.5;
    }
    ((value - min) / (max - min)).clamp(0.0, 1.0)
}

/// High-contrast trace palette tuned for light backgrounds (`>= 4.5:1` contrast).
pub const TRACE_COLORS_LIGHT: [u32; 8] = [
    0x1D4ED8, // cobalt blue
    0xB91C1C, // crimson red
    0x15803D, // forest green
    0xB45309, // deep amber
    0x6D28D9, // royal violet
    0x0E7490, // deep teal
    0xBE185D, // magenta
    0x334155, // charcoal slate
];

/// High-contrast trace palette tuned for dark backgrounds (`>= 4.5:1` contrast).
pub const TRACE_COLORS_DARK: [u32; 8] = [
    0x60A5FA, // sky blue
    0xF87171, // coral red
    0x4ADE80, // mint green
    0xFBBF24, // warm gold
    0xC084FC, // soft violet
    0x22D3EE, // bright cyan
    0xF472B6, // rose pink
    0xE2E8F0, // silver
];

/// Width in pixels of one column of [`decimate`].
const DECIMATION_COLUMN: f32 = 2.0;
/// Traces no longer than this are painted sample for sample.
const DECIMATION_THRESHOLD: usize = 2048;

/// Reduces a long trace to the first, lowest, highest and last point of each
/// pixel column, in sample order. The painted shape is the same, and a run
/// with millions of samples no longer builds millions of elements.
pub fn decimate(points: Vec<WaveformPoint>) -> Vec<WaveformPoint> {
    if points.len() <= DECIMATION_THRESHOLD {
        return points;
    }
    let column = |point: &WaveformPoint| (point.x / DECIMATION_COLUMN).floor();
    points
        .chunk_by(|a, b| column(a) == column(b))
        .flat_map(|chunk| {
            let (mut low, mut high) = (0, 0);
            for (index, point) in chunk.iter().enumerate() {
                if point.y < chunk[low].y {
                    low = index;
                }
                if point.y > chunk[high].y {
                    high = index;
                }
            }
            let mut kept = [0, low, high, chunk.len() - 1];
            kept.sort_unstable();
            kept.iter()
                .enumerate()
                .filter(|&(at, index)| at == 0 || kept[at - 1] != *index)
                .map(|(_, &index)| chunk[index])
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Returns the deterministic crisp trace color for `index` in light or dark mode.
pub fn trace_color(index: usize, dark: bool) -> u32 {
    let palette = if dark {
        &TRACE_COLORS_DARK
    } else {
        &TRACE_COLORS_LIGHT
    };
    palette[index % palette.len()]
}

fn srgb_channel_luminance(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(rgb: u32) -> f64 {
    let r = srgb_channel_luminance(((rgb >> 16) & 0xFF) as u8);
    let g = srgb_channel_luminance(((rgb >> 8) & 0xFF) as u8);
    let b = srgb_channel_luminance((rgb & 0xFF) as u8);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Computes the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two `0xRRGGBB` colors.
pub fn contrast_ratio(fg_rgb: u32, bg_rgb: u32) -> f32 {
    let l1 = relative_luminance(fg_rgb);
    let l2 = relative_luminance(bg_rgb);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    ((hi + 0.05) / (lo + 0.05)) as f32
}

const SI_PREFIXES: [(f64, &str); 10] = [
    (1e12, "T"),
    (1e9, "G"),
    (1e6, "M"),
    (1e3, "k"),
    (1.0, ""),
    (1e-3, "m"),
    (1e-6, "u"),
    (1e-9, "n"),
    (1e-12, "p"),
    (1e-15, "f"),
];

fn trim_decimal(raw: String) -> String {
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formats `value` with SI engineering prefixes (`fs`..`THz`, `uV`/`mV`/`V`, `Hz`/`kHz`/`MHz`).
pub fn format_eng(value: f64, unit: &str) -> String {
    if !value.is_finite() {
        return "--".to_string();
    }
    let clean = if value.abs() < 1e-18 { 0.0 } else { value };
    let unit = unit.trim();
    if unit.eq_ignore_ascii_case("dB") {
        let num = trim_decimal(format!("{clean:.2}"));
        return format!("{num} dB");
    }
    if clean == 0.0 {
        return if unit.is_empty() {
            "0".to_string()
        } else {
            format!("0 {unit}")
        };
    }

    let abs = clean.abs();
    if !(1e-15..1e15).contains(&abs) {
        let num = format!("{clean:.3e}");
        return if unit.is_empty() {
            num
        } else {
            format!("{num} {unit}")
        };
    }

    let mut idx = SI_PREFIXES
        .iter()
        .position(|(scale, _)| abs >= *scale * 0.999_999)
        .unwrap_or(SI_PREFIXES.len() - 1);
    let mut scaled = clean / SI_PREFIXES[idx].0;
    if scaled.abs() >= 999.95 && idx > 0 {
        idx -= 1;
        scaled = clean / SI_PREFIXES[idx].0;
    }

    let decimals = if scaled.abs() >= 100.0 {
        1
    } else if scaled.abs() >= 10.0 {
        2
    } else {
        3
    };
    let num = trim_decimal(format!("{scaled:.decimals$}"));
    let prefix = SI_PREFIXES[idx].1;
    if unit.is_empty() && prefix.is_empty() {
        num
    } else {
        format!("{num} {prefix}{unit}")
    }
}

/// One labeled major axis tick in engineering and normalized `[0, 1]` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisTick {
    /// Engineering value at the tick.
    pub value: f64,
    /// Formatted engineering label (for example `"2.5 ns"` or `"500 mV"`).
    pub label: String,
    /// Normalized position along the axis (`0.0..=1.0`).
    pub position_norm: f32,
}

/// One horizontal or vertical plot gridline at pixel coordinate `coord`.
#[derive(Debug, Clone, PartialEq)]
pub struct GridLine {
    /// Pixel coordinate along the orthogonal plot axis (`x` for vertical gridlines, `y` for horizontal).
    pub coord: f32,
    /// True for labeled major divisions, false for subtle minor subdivisions.
    pub major: bool,
    /// Engineering value represented by this gridline.
    pub value: f64,
    /// Engineering-unit label (non-empty for major gridlines).
    pub label: String,
}

/// Horizontal gridlines and labels belonging to a single strip band in [`LayoutMode::Strips`].
#[derive(Debug, Clone, PartialEq)]
pub struct StripTicks {
    /// Signal displayed in the strip band.
    pub signal: String,
    /// Axis unit for the strip (`"dB"` in log mode or signal unit in linear mode).
    pub unit: String,
    /// Top pixel coordinate of the strip band.
    pub y_top: f32,
    /// Bottom pixel coordinate of the strip band.
    pub y_bottom: f32,
    /// Y major gridlines for this strip.
    pub y_lines: Vec<GridLine>,
}

/// Major/minor gridlines and engineering axis ticks for a [`WaveformView`] canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveformGrid {
    /// Vertical major & minor gridlines sorted from left to right.
    pub x_lines: Vec<GridLine>,
    /// Horizontal major & minor gridlines sorted from top to bottom.
    pub y_lines: Vec<GridLine>,
    /// Per-strip Y ticks when [`LayoutMode::Strips`] is active.
    pub strips: Vec<StripTicks>,
    /// Inferred horizontal axis unit (e.g. `"s"`, `"Hz"`, `"V"`, or `""`).
    pub x_unit: String,
    /// Primary vertical axis unit (e.g. `"V"`, `"dB"`, or `""`).
    pub y_unit: String,
}

/// Generates clean 1-2-2.5-5 engineering ticks across `min..=max`.
pub fn nice_ticks(min: f64, max: f64, target_major: usize, unit: &str) -> Vec<AxisTick> {
    if !min.is_finite() || !max.is_finite() {
        return Vec::new();
    }
    let count = target_major.max(2);
    if (max - min).abs() <= 1e-18 {
        return vec![AxisTick {
            value: min,
            label: format_eng(min, unit),
            position_norm: 0.5,
        }];
    }
    let span = max - min;
    let rough = span / (count as f64 - 1.0);
    let exp = rough.abs().log10().floor();
    let mag = 10_f64.powf(exp);
    let frac = rough / mag;
    let nice_mult = if frac <= 1.25 {
        1.0
    } else if frac <= 2.25 {
        2.0
    } else if frac <= 3.5 {
        2.5
    } else if frac <= 6.5 {
        5.0
    } else {
        10.0
    };
    let step = nice_mult * mag;
    let first = (min / step).ceil() as i64;
    let last = (max / step).floor() as i64;
    let mut ticks = Vec::new();
    for k in first..=last.min(first + 32) {
        let raw = k as f64 * step;
        let value = if raw.abs() < step * 1e-9 { 0.0 } else { raw };
        let norm = normalize(value, min, max) as f32;
        ticks.push(AxisTick {
            value,
            label: format_eng(value, unit),
            position_norm: norm,
        });
    }
    if ticks.is_empty() {
        ticks.push(AxisTick {
            value: min,
            label: format_eng(min, unit),
            position_norm: 0.0,
        });
        ticks.push(AxisTick {
            value: max,
            label: format_eng(max, unit),
            position_norm: 1.0,
        });
    }
    ticks
}

fn push_axis_gridlines(
    major_ticks: &[AxisTick],
    out: &mut Vec<GridLine>,
    to_coord: impl Fn(f32) -> f32,
) {
    for (idx, tick) in major_ticks.iter().enumerate() {
        out.push(GridLine {
            coord: to_coord(tick.position_norm),
            major: true,
            value: tick.value,
            label: tick.label.clone(),
        });
        if let Some(next) = major_ticks.get(idx + 1) {
            let mid_norm = 0.5 * (tick.position_norm + next.position_norm);
            let mid_value = 0.5 * (tick.value + next.value);
            out.push(GridLine {
                coord: to_coord(mid_norm),
                major: false,
                value: mid_value,
                label: String::new(),
            });
        }
    }
}

/// Formatted cursor delta readout for one visible signal.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorSignalDelta {
    /// Signal name.
    pub signal: String,
    /// Signal unit (for example `"V"` or `"A"`).
    pub unit: String,
    /// Sampled value at cursor A.
    pub value_a: Option<f64>,
    /// Sampled value at cursor B.
    pub value_b: Option<f64>,
    /// `value_b - value_a`.
    pub dy: Option<f64>,
    /// `(value_b - value_a) / (x_b - x_a)` when cursors do not share an X coordinate.
    pub slope: Option<f64>,
    /// Formatted value at cursor A.
    pub a_text: String,
    /// Formatted value at cursor B.
    pub b_text: String,
    /// Formatted `dY` string.
    pub dy_text: String,
    /// Formatted `dY/dX` slope string.
    pub slope_text: String,
}

/// Complete ViVA-style A/B cursor readout including `dX`, `dY`, and `1/dX`.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorSummary {
    /// X coordinate of cursor A.
    pub x_a: f64,
    /// X coordinate of cursor B.
    pub x_b: f64,
    /// `x_b - x_a`.
    pub dx: f64,
    /// `1.0 / (x_b - x_a)` when `|dx| > 0`, otherwise `None`.
    pub inv_dx: Option<f64>,
    /// Horizontal axis unit (`"s"`, `"Hz"`, `"V"`, or `""`).
    pub x_unit: String,
    /// Formatted cursor A X coordinate.
    pub x_a_text: String,
    /// Formatted cursor B X coordinate.
    pub x_b_text: String,
    /// Formatted `dX` readout.
    pub dx_text: String,
    /// Formatted `1/dX` readout (in `"Hz"` when X is `"s"`, `"s"` when X is `"Hz"`).
    pub inv_dx_text: String,
    /// Per-signal `dY` and slope readouts.
    pub signals: Vec<CursorSignalDelta>,
}

impl WaveformView {
    /// Infers the horizontal axis unit from the primary run manifest analysis kind.
    pub fn x_axis_unit(&self) -> &'static str {
        let analysis = self.results().manifest().analysis.to_ascii_lowercase();
        if analysis.contains("ac")
            || analysis.contains("noise")
            || analysis.contains("sp")
            || analysis.contains("xf")
        {
            "Hz"
        } else if analysis.contains("tran") || analysis.contains("pss") || analysis.contains("hb") {
            "s"
        } else if analysis.contains("dc") {
            "V"
        } else {
            ""
        }
    }

    /// Returns the primary vertical axis unit (`"dB"` in log scale, or shared signal unit).
    pub fn y_axis_unit(&self) -> String {
        if self.scale_mode() == ScaleMode::LogDb {
            return "dB".to_string();
        }
        let mut shared: Option<String> = None;
        for name in self.visible() {
            if let Some(sig) = self.signal(name)
                && !sig.unit.trim().is_empty()
            {
                match &shared {
                    None => shared = Some(sig.unit.trim().to_string()),
                    Some(prev) if prev != sig.unit.trim() => return String::new(),
                    Some(_) => {}
                }
            }
        }
        shared.unwrap_or_default()
    }

    /// Computes major/minor gridlines and engineering axis ticks for `(width, height)`.
    pub fn grid(&self, width: f32, height: f32, target_major: usize) -> WaveformGrid {
        let inner_width = (width - 2.0 * PLOT_PADDING).max(0.0);
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        let x_unit = self.x_axis_unit().to_string();
        let y_unit = self.y_axis_unit();

        let mut x_lines = Vec::new();
        if let Some((x_min, x_max)) = self.x_range() {
            let ticks = nice_ticks(x_min, x_max, target_major.max(3), &x_unit);
            push_axis_gridlines(&ticks, &mut x_lines, |norm| {
                PLOT_PADDING + norm * inner_width
            });
        }

        let mut y_lines = Vec::new();
        let mut strips = Vec::new();
        match self.layout_mode() {
            LayoutMode::Overlay => {
                let y_range = match self.scale_mode() {
                    ScaleMode::Linear => self.y_range(),
                    ScaleMode::LogDb => Some((LOG_DB_FLOOR, 0.0)),
                };
                if let Some((y_min, y_max)) = y_range {
                    let ticks = nice_ticks(y_min, y_max, target_major.max(3), &y_unit);
                    push_axis_gridlines(&ticks, &mut y_lines, |norm| {
                        PLOT_PADDING + (1.0 - norm) * inner_height
                    });
                    y_lines.sort_by(|a, b| a.coord.total_cmp(&b.coord));
                }
            }
            LayoutMode::Strips => {
                for strip in self.strip_ranges() {
                    let unit = if self.scale_mode() == ScaleMode::LogDb {
                        "dB".to_string()
                    } else {
                        self.signal(&strip.signal)
                            .map(|s| s.unit.trim().to_string())
                            .unwrap_or_default()
                    };
                    let band_top = PLOT_PADDING + (1.0 - strip.y_max as f32) * inner_height;
                    let band_bottom = PLOT_PADDING + (1.0 - strip.y_min as f32) * inner_height;
                    let band_height = (band_bottom - band_top).max(0.0);
                    let ticks = nice_ticks(strip.value_min, strip.value_max, 3, &unit);
                    let mut band_lines = Vec::new();
                    push_axis_gridlines(&ticks, &mut band_lines, |norm| {
                        band_bottom - norm * band_height
                    });
                    y_lines.extend(band_lines.iter().cloned());
                    strips.push(StripTicks {
                        signal: strip.signal,
                        unit,
                        y_top: band_top,
                        y_bottom: band_bottom,
                        y_lines: band_lines,
                    });
                }
                y_lines.sort_by(|a, b| a.coord.total_cmp(&b.coord));
            }
        }

        WaveformGrid {
            x_lines,
            y_lines,
            strips,
            x_unit,
            y_unit,
        }
    }

    /// Computes formatted ViVA A/B cursor delta readouts (`dX`, `dY`, and `1/dX`).
    pub fn cursor_summary(&self) -> CursorSummary {
        let x_unit = self.x_axis_unit().to_string();
        let x_a = self.cursors().a();
        let x_b = self.cursors().b();
        let dx = x_b - x_a;
        let inv_dx = if dx.abs() > 1e-18 {
            Some(1.0 / dx)
        } else {
            None
        };
        let inv_unit = if x_unit == "s" {
            "Hz".to_string()
        } else if x_unit == "Hz" {
            "s".to_string()
        } else if !x_unit.is_empty() {
            format!("1/{x_unit}")
        } else {
            String::new()
        };

        let signals = self
            .cursor_readout()
            .into_iter()
            .map(|row| {
                let slope_unit = match (row.unit.trim(), x_unit.as_str()) {
                    ("", _) | (_, "") => String::new(),
                    (yu, xu) => format!("{yu}/{xu}"),
                };
                CursorSignalDelta {
                    signal: row.signal,
                    a_text: row
                        .value_a
                        .map_or_else(|| "--".to_string(), |v| format_eng(v, &row.unit)),
                    b_text: row
                        .value_b
                        .map_or_else(|| "--".to_string(), |v| format_eng(v, &row.unit)),
                    dy_text: row
                        .delta
                        .map_or_else(|| "--".to_string(), |v| format_eng(v, &row.unit)),
                    slope_text: row
                        .slope
                        .map_or_else(|| "--".to_string(), |v| format_eng(v, &slope_unit)),
                    unit: row.unit,
                    value_a: row.value_a,
                    value_b: row.value_b,
                    dy: row.delta,
                    slope: row.slope,
                }
            })
            .collect();

        CursorSummary {
            x_a,
            x_b,
            dx,
            inv_dx,
            x_a_text: format_eng(x_a, &x_unit),
            x_b_text: format_eng(x_b, &x_unit),
            dx_text: format_eng(dx, &x_unit),
            inv_dx_text: inv_dx.map_or_else(|| "--".to_string(), |f| format_eng(f, &inv_unit)),
            x_unit,
            signals,
        }
    }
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

    #[test]
    fn phase_series_sine_vs_itself_peaks_at_phase_quarter() {
        let view = eye_fixture();
        let series = view.phase_series("v(clk)", "v(clk)").expect("phase series");
        assert_eq!(series.len(), 3, "series lengths: {:?}", series.len());
        // Same signal as reference: an eye-like fold, exact for this
        // perfectly periodic sine (uniform cycle lengths coincide with the
        // eye's mean-period grid).
        assert_eq!(series, view.eye_series("v(clk)").expect("eye series"));
        // The sine peak (normalized 1) sits a quarter cycle after each
        // rising crossing, at phase 0.25; the trough at phase 0.75.
        let (phase, value) = series
            .iter()
            .flatten()
            .max_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
            .expect("peak point");
        close(*value, 1.0);
        assert!((phase - 0.25).abs() < 0.01, "peak phase {phase}");
        let (phase, value) = series
            .iter()
            .flatten()
            .min_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
            .expect("trough point");
        close(*value, 0.0);
        assert!((phase - 0.75).abs() < 0.01, "trough phase {phase}");
        for cycle in &series {
            close(cycle[0].0, 0.0);
            close(cycle.last().expect("closing point").0, 1.0);
            for pair in cycle.windows(2) {
                assert!(
                    pair[0].0 <= pair[1].0 && pair[1].0 <= 1.0,
                    "phases ordered: {cycle:?}"
                );
            }
        }
    }

    #[test]
    fn phase_series_twice_reference_frequency_folds_to_two_lobes_per_cycle() {
        // Reference sine over 3 periods; plotted sine at twice the
        // reference frequency on the same axis.
        let reference = eye_sine("v(clk)", 3.0, 601);
        let mut doubled = reference.clone();
        doubled.name = "v(clk2)".to_string();
        doubled.values = reference.axis.iter().map(|x| (2.0 * x).sin()).collect();
        doubled.values[0] = 0.0;
        let last = doubled.values.len() - 1;
        doubled.values[last] = 0.0;
        let series = phase_series(&doubled, &reference).expect("phase series");
        assert_eq!(series.len(), 3);
        // sin(2x) over one reference period (x: 0..2*pi) peaks at
        // x = pi/4 and x = 5*pi/4 (phases 0.125 and 0.625) and troughs at
        // x = 3*pi/4 and 7*pi/4 (phases 0.375 and 0.875): two lobes.
        let cycle = &series[0];
        for peak_phase in [0.125, 0.625] {
            let (phase, value) = cycle
                .iter()
                .filter(|(phase, _)| (phase - peak_phase).abs() < 0.03)
                .max_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
                .expect("lobe peak");
            close(*value, 1.0);
            assert!(
                (phase - peak_phase).abs() < 0.01,
                "peak phase {phase} near {peak_phase}"
            );
        }
        for trough_phase in [0.375, 0.875] {
            let (phase, value) = cycle
                .iter()
                .filter(|(phase, _)| (phase - trough_phase).abs() < 0.03)
                .min_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"))
                .expect("lobe trough");
            close(*value, 0.0);
            assert!(
                (phase - trough_phase).abs() < 0.01,
                "trough phase {phase} near {trough_phase}"
            );
        }
    }

    #[test]
    fn phase_series_scales_each_cycle_between_its_own_crossings() {
        // Reference rising mid crossings at t = 0, 3, 5.5 (cycles of
        // length 3 then 2.5; the eye's mean period would be 2.75). The
        // plotted signal is the ramp t itself, normalized over [0, 6].
        let axis = vec![0.0, 1.0, 2.0, 3.0, 5.0, 6.0];
        let reference = Signal {
            name: "v(ref)".to_string(),
            unit: "V".to_string(),
            axis: axis.clone(),
            values: vec![0.0, 1.0, -1.0, 0.0, -1.0, 1.0],
        };
        let ramp = Signal {
            name: "v(ramp)".to_string(),
            unit: "V".to_string(),
            axis: axis.clone(),
            values: axis.clone(),
        };
        let series = phase_series(&ramp, &reference).expect("phase series");
        assert_eq!(series.len(), 2);
        // Cycle 0 (0..3): t=1 is at phase 1/3, t=2 at 2/3.
        let by_phase = |cycle: &[(f64, f64)], phase: f64| {
            cycle
                .iter()
                .find(|(p, _)| (p - phase).abs() < 1e-9)
                .copied()
                .unwrap_or_else(|| panic!("phase {phase} in {cycle:?}"))
        };
        close(by_phase(&series[0], 1.0 / 3.0).1, 1.0 / 6.0);
        close(by_phase(&series[0], 2.0 / 3.0).1, 2.0 / 6.0);
        close(by_phase(&series[0], 1.0).1, 0.5);
        // Cycle 1 (3..5.5): t=5 is at phase (5-3)/2.5 = 0.8 (not the
        // mean-period phase), and the closing boundary interpolates the
        // ramp at t=5.5 to 5.5/6.
        close(by_phase(&series[1], 0.8).1, 5.0 / 6.0);
        close(by_phase(&series[1], 1.0).1, 5.5 / 6.0);
        close(by_phase(&series[1], 0.0).1, 0.5);
    }

    #[test]
    fn phase_series_errors_name_axis_mismatch_and_nonperiodic_reference() {
        let view = eye_fixture();
        // Non-periodic reference (the ramp crosses its mid level rising
        // exactly once): named for both signals.
        let error = view.phase_series("v(clk)", "v(ramp)").unwrap_err();
        assert!(error.0.contains("'v(ramp)'"), "{error}");
        assert!(error.0.contains("'v(clk)'"), "{error}");
        assert!(error.0.contains("at least 2 periods"), "{error}");
        // Unknown names are named too.
        let error = view.phase_series("missing", "v(clk)").unwrap_err();
        assert!(error.0.contains("missing"), "{error}");
        let error = view.phase_series("v(clk)", "missing").unwrap_err();
        assert!(error.0.contains("missing"), "{error}");

        // Length-mismatched axes.
        let reference = eye_sine("v(clk)", 3.0, 601);
        let mut short = reference.clone();
        short.name = "v(short)".to_string();
        short.axis.truncate(600);
        short.values.truncate(600);
        let error = phase_series(&short, &reference).unwrap_err();
        assert!(error.0.contains("mismatched axes"), "{error}");
        assert!(error.0.contains("'v(short)'"), "{error}");
        assert!(error.0.contains("'v(clk)'"), "{error}");

        // Equal lengths, one shifted axis sample.
        let mut shifted = reference.clone();
        shifted.name = "v(shifted)".to_string();
        shifted.axis[300] += 1e-9;
        let error = phase_series(&shifted, &reference).unwrap_err();
        assert!(error.0.contains("mismatched axes"), "{error}");
        assert!(error.0.contains("'v(shifted)'"), "{error}");
        assert!(error.0.contains("'v(clk)'"), "{error}");

        // A constant plotted signal has no span to normalize over.
        let mut constant = reference.clone();
        constant.name = "v(const)".to_string();
        constant.values = vec![2.0; reference.values.len()];
        let error = phase_series(&constant, &reference).unwrap_err();
        assert!(error.0.contains("'v(const)'"), "{error}");
        assert!(error.0.contains("no value span"), "{error}");
    }

    #[test]
    fn phase_series_caps_cycles_and_points_like_eye_mode() {
        assert_eq!(MAX_PHASE_CYCLES, MAX_EYE_PERIODS);
        assert_eq!(MAX_PHASE_POINTS, MAX_EYE_POINTS);
        // 80 reference periods fold to the first 64 cycles.
        let view = WaveformView::new(results([eye_sine("v(clk)", 80.0, 641)]));
        let series = view.phase_series("v(clk)", "v(clk)").expect("capped phase");
        assert_eq!(series.len(), MAX_PHASE_CYCLES);

        // The point cap truncates the cycle in progress.
        let view = eye_fixture();
        let capped = view
            .phase_series_capped("v(clk)", "v(clk)", MAX_PHASE_CYCLES, 10)
            .expect("point-capped phase");
        let total: usize = capped.iter().map(Vec::len).sum();
        assert_eq!(total, 10);
        assert_eq!(capped.len(), 1);
    }

    #[test]
    fn phase_mode_fixes_plotted_and_reference_and_restores_the_view() {
        let mut view = eye_fixture();
        // Sorted visible order is v(clk), v(ramp): the reference is the
        // first visible signal while the plotted signal is the selected
        // one, even when they differ.
        view.select("v(ramp)");
        view.set_scale_mode(ScaleMode::LogDb);
        view.set_layout_mode(LayoutMode::Strips);
        let underlying = view.normalized();
        assert!(!view.in_phase_mode());
        assert!(!view.cursors_hidden());

        assert_eq!(view.toggle_phase_mode(), Ok(true));
        assert!(view.in_phase_mode());
        assert!(view.cursors_hidden());
        assert_eq!(view.phase_signal(), Some("v(ramp)"));
        assert_eq!(view.phase_reference(), Some("v(clk)"));
        let ActivePhaseSeries {
            signal,
            reference,
            series,
        } = view.active_phase_series().expect("active phase");
        assert_eq!((signal.as_str(), reference.as_str()), ("v(ramp)", "v(clk)"));
        assert_eq!(
            series,
            view.phase_series("v(ramp)", "v(clk)").expect("phase")
        );
        assert_eq!(series.len(), 3);

        // Changing the selection afterwards does not retarget the fold.
        view.select("v(clk)");
        assert_eq!(view.phase_signal(), Some("v(ramp)"));
        assert_eq!(view.phase_reference(), Some("v(clk)"));

        // Toggling off restores scale, layout, and rendering exactly.
        assert_eq!(view.toggle_phase_mode(), Ok(false));
        assert!(!view.in_phase_mode());
        assert!(!view.cursors_hidden());
        assert_eq!(view.phase_signal(), None);
        assert_eq!(view.phase_reference(), None);
        assert_eq!(view.active_phase_series(), None);
        assert_eq!(view.scale_mode(), ScaleMode::LogDb);
        assert_eq!(view.layout_mode(), LayoutMode::Strips);
        assert_eq!(view.normalized(), underlying);
    }

    #[test]
    fn phase_toggle_errors_keep_phase_off_and_self_reference_folds() {
        let mut view = eye_fixture();
        // Only the ramp visible: it is both plotted and reference, and it
        // is not periodic enough.
        view.show_only("v(ramp)");
        let error = view.toggle_phase_mode().unwrap_err();
        assert!(error.0.contains("'v(ramp)'"), "{error}");
        assert!(error.0.contains("not periodic enough"), "{error}");
        assert!(!view.in_phase_mode());
        assert_eq!(view.phase_signal(), None);
        assert_eq!(view.phase_reference(), None);

        // No visible signal at all is an error, not a silent no-op entry.
        view.hide_all();
        let error = view.toggle_phase_mode().unwrap_err();
        assert!(error.0.contains("no visible signal"), "{error}");
        assert!(!view.in_phase_mode());

        // A single visible periodic signal is its own reference.
        let mut view = eye_fixture();
        view.show_only("v(clk)");
        assert_eq!(view.toggle_phase_mode(), Ok(true));
        assert_eq!(view.phase_signal(), Some("v(clk)"));
        assert_eq!(view.phase_reference(), Some("v(clk)"));
        assert_eq!(view.toggle_phase_mode(), Ok(false));

        // Removing a derived plotted signal leaves phase mode, like eye.
        let mut view = eye_fixture();
        let name = view.add_expression("v(clk)*2").expect("scaled sine");
        assert_eq!(view.toggle_phase_mode(), Ok(true));
        assert_eq!(view.phase_signal(), Some(name.as_str()));
        assert_eq!(view.phase_reference(), Some("v(clk)"));
        assert!(view.remove_derived(&name));
        assert!(!view.in_phase_mode());
        assert_eq!(view.phase_signal(), None);
        assert_eq!(view.phase_reference(), None);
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

    /// One Smith partner signal on a shared frequency axis.
    fn smith_signal(name: &str, axis: &[f64], values: Vec<f64>) -> Signal {
        Signal {
            name: name.to_string(),
            unit: "1".to_string(),
            axis: axis.to_vec(),
            values,
        }
    }

    /// A complete `s11` pair plus an unrelated signal. Sample order:
    /// matched load (Γ = 0), open (Γ = 1), short (Γ = -1), an out-of-disk
    /// sample (3 + 4j, |Γ| = 5), and a non-finite sample.
    fn smith_fixture() -> WaveformView {
        let axis = [1.0e9, 2.0e9, 3.0e9, 4.0e9, 5.0e9];
        WaveformView::new(results([
            smith_signal("s11.re", &axis, vec![0.0, 1.0, -1.0, 3.0, f64::NAN]),
            smith_signal("s11.im", &axis, vec![0.0, 0.0, 0.0, 4.0, 0.0]),
            smith_signal("v(in)", &axis, vec![0.0, 1.0, 2.0, 3.0, 4.0]),
            smith_signal("s22.re", &axis, vec![0.5; 5]),
        ]))
    }

    #[test]
    fn smith_pairs_lists_only_bases_with_both_partners() {
        let view = smith_fixture();
        // s11 has both partners; the lone s22.re and v(in) are not pairs.
        assert_eq!(view.smith_pairs(), ["s11"]);
        assert!(WaveformView::new(results([])).smith_pairs().is_empty());
    }

    #[test]
    fn smith_points_plot_the_unit_disk_with_radial_clipping() {
        let view = smith_fixture();
        let detailed = view.smith_points_detailed("s11").expect("smith points");
        assert_eq!(detailed.base, "s11");
        assert_eq!(detailed.skipped_non_finite, 1);
        assert_eq!(detailed.clipped, 1);
        assert_eq!(detailed.points.len(), 4);
        // Matched load Γ = 0 at the center, open Γ = 1 at the right edge,
        // short Γ = -1 at the left edge.
        close(detailed.points[0].0, 0.0);
        close(detailed.points[0].1, 0.0);
        close(detailed.points[1].0, 1.0);
        close(detailed.points[1].1, 0.0);
        close(detailed.points[2].0, -1.0);
        close(detailed.points[2].1, 0.0);
        // |3 + 4j| = 5 clips radially to (0.6, 0.8) on the unit circle.
        close(detailed.points[3].0, 0.6);
        close(detailed.points[3].1, 0.8);
        for (re, im) in &detailed.points {
            assert!(re.hypot(*im) <= 1.0 + 1e-9, "inside the disk: {re}, {im}");
        }
        // smith_points is the same points without the counts, and a
        // partner name works as the base too.
        assert_eq!(view.smith_points("s11").expect("points"), detailed.points);
        assert_eq!(
            view.smith_points("s11.im").expect("points by partner"),
            detailed.points
        );
    }

    #[test]
    fn smith_points_errors_name_missing_partners_and_mismatches() {
        let view = smith_fixture();
        // Missing .im partner (s22.re is present alone).
        let error = view.smith_points("s22").unwrap_err();
        assert!(error.0.contains("missing partner"), "{error}");
        assert!(error.0.contains("'s22.im'"), "{error}");
        // Neither partner present.
        let error = view.smith_points("s99").unwrap_err();
        assert!(error.0.contains("neither 's99.re' nor 's99.im'"), "{error}");

        // Length mismatch between the partners.
        let axis = [1.0e9, 2.0e9, 3.0e9];
        let mismatched = WaveformView::new(results([
            smith_signal("s11.re", &axis, vec![0.0, 0.1, 0.2]),
            smith_signal("s11.im", &axis[..2], vec![0.0, 0.0]),
        ]));
        let error = mismatched.smith_points("s11").unwrap_err();
        assert!(error.0.contains("mismatched lengths"), "{error}");
        assert!(error.0.contains("'s11.re'"), "{error}");
        assert!(error.0.contains("'s11.im'"), "{error}");

        // Equal lengths but different axis samples.
        let shifted = WaveformView::new(results([
            smith_signal("s11.re", &axis, vec![0.0, 0.1, 0.2]),
            smith_signal("s11.im", &[1.0e9, 2.0e9, 4.0e9], vec![0.0, 0.0, 0.0]),
        ]));
        let error = shifted.smith_points("s11").unwrap_err();
        assert!(error.0.contains("mismatched axes"), "{error}");
        assert!(error.0.contains("'s11.im'"), "{error}");
    }

    #[test]
    fn smith_grid_r1_circle_has_center_half_and_radius_half() {
        let grid = smith_grid();
        let r1 = grid
            .circles
            .iter()
            .find(|circle| circle.label == "r=1")
            .expect("r=1 circle");
        close(r1.center.0, 0.5);
        close(r1.center.1, 0.0);
        close(r1.radius, 0.5);
        // Every required resistance is present with its analytic geometry.
        assert_eq!(grid.circles.len(), SMITH_RESISTANCES.len());
        for (circle, r) in grid.circles.iter().zip(SMITH_RESISTANCES) {
            close(circle.center.0, r / (r + 1.0));
            close(circle.center.1, 0.0);
            close(circle.radius, 1.0 / (r + 1.0));
            close(circle.center.0 + circle.radius, 1.0);
            // Closed polyline on the circle, inside the unit disk.
            assert_eq!(circle.points.len(), SMITH_GRID_STEPS + 1);
            close(circle.points[0].0, circle.points[circle.points.len() - 1].0);
            close(circle.points[0].1, circle.points[circle.points.len() - 1].1);
            for (x, y) in &circle.points {
                let distance = (x - circle.center.0).hypot(y - circle.center.1);
                close(distance, circle.radius);
                assert!(x.hypot(*y) <= 1.0 + 1e-9, "inside the disk: {x}, {y}");
            }
        }
        // The unit circle itself.
        assert_eq!(grid.unit_circle.len(), SMITH_GRID_STEPS + 1);
        for (x, y) in &grid.unit_circle {
            close(x.hypot(*y), 1.0);
        }
    }

    #[test]
    fn smith_grid_reactance_arcs_stay_inside_the_unit_disk() {
        let grid = smith_grid();
        assert_eq!(grid.arcs.len(), SMITH_REACTANCES.len());
        for arc in &grid.arcs {
            let x = arc.reactance;
            close(arc.center.0, 1.0);
            close(arc.center.1, 1.0 / x);
            close(arc.radius, 1.0 / x.abs());
            assert_eq!(arc.label, format!("x={x}"));
            // Endpoints: Γ(r = 0) on the unit circle, then Γ = 1.
            let (first, last) = (
                *arc.points.first().expect("arc start"),
                *arc.points.last().expect("arc end"),
            );
            close(first.0, (x * x - 1.0) / (x * x + 1.0));
            close(first.1, 2.0 * x / (x * x + 1.0));
            close(first.0.hypot(first.1), 1.0);
            close(last.0, 1.0);
            close(last.1, 0.0);
            for (px, py) in &arc.points {
                let distance = (px - arc.center.0).hypot(py - arc.center.1);
                close(distance, arc.radius);
                assert!(
                    px.hypot(*py) <= 1.0 + 1e-9,
                    "arc x={x} inside the disk: {px}, {py}"
                );
            }
        }
        // The method form agrees with the free function.
        assert_eq!(smith_fixture().smith_grid(), grid);
    }

    #[test]
    fn smith_mode_fixes_its_pair_hides_cursors_and_restores_the_view() {
        let mut view = smith_fixture();
        let underlying = view.normalized();
        assert!(!view.in_smith_mode());
        assert!(!view.cursors_hidden());

        // Selecting the .im partner fixes s11 as the Smith target.
        view.select("s11.im");
        assert_eq!(view.toggle_smith_mode(), Ok(true));
        assert!(view.in_smith_mode());
        assert!(view.cursors_hidden());
        assert_eq!(view.smith_base(), Some("s11"));
        assert_eq!(view.smith_signal(), Some("s11"));
        let (base, points) = view.active_smith_points().expect("active smith");
        assert_eq!(base, "s11");
        assert_eq!(points.points.len(), 4);

        // Changing the selection afterwards does not retarget the chart.
        view.select("v(in)");
        assert_eq!(view.smith_base(), Some("s11"));

        // Toggling off restores the previous rendering exactly.
        assert_eq!(view.toggle_smith_mode(), Ok(false));
        assert!(!view.in_smith_mode());
        assert_eq!(view.smith_base(), None);
        assert_eq!(view.active_smith_points(), None);
        assert!(!view.cursors_hidden());
        assert_eq!(view.normalized(), underlying);

        // No complete pair: entering fails and Smith mode stays off.
        view.hide_all();
        let mut pairless = WaveformView::new(results([smith_signal(
            "v(in)",
            &[0.0, 1.0],
            vec![0.0, 1.0],
        )]));
        let error = pairless.toggle_smith_mode().unwrap_err();
        assert!(error.0.contains("no complete Smith pair"), "{error}");
        assert!(!pairless.in_smith_mode());
        assert_eq!(pairless.smith_base(), None);
    }

    #[test]
    fn add_expression_adds_a_selected_visible_derived_signal() {
        let mut view = fixture();
        let name = view.add_expression("v(in)+v(out)").expect("add derived");
        assert_eq!(name, "v(in)+v(out)");
        assert!(view.is_derived(&name));
        assert_eq!(view.derived_signals(), [name.as_str()]);
        assert_eq!(view.derived_expression(&name), Some("v(in)+v(out)"));
        // Listed, selected, visible, and plottable like a stored signal.
        assert!(view.signals().contains(&name.as_str()));
        assert_eq!(view.selected(), Some(name.as_str()));
        assert!(view.is_visible(&name));
        assert!(view.plot_rect(100.0, 100.0).contains_key(&name));
        assert_eq!(
            view.signal(&name).expect("derived").values,
            vec![0.0, 2.0, 6.0]
        );
        // The stored result set is untouched: derived signals never enter it.
        assert_eq!(view.results().signals().len(), 2);
        assert!(!view.results().signals().contains_key(&name));
        // Statistics and cursor readouts cover the derived signal too.
        let stats = view.stats(&name).expect("derived stats");
        assert_eq!(stats.max, 6.0);
        assert!(view.cursor_readout().iter().any(|row| row.signal == name));
    }

    #[test]
    fn derived_signals_work_in_eye_histogram_and_measurements() {
        let mut view = eye_fixture();
        let name = view.add_expression("v(clk)*2").expect("scaled sine");
        // Eye fold over the derived (still periodic) signal.
        assert!(view.eye_series(&name).expect("derived eye").len() >= 2);
        assert_eq!(view.toggle_eye_mode(), Ok(true));
        assert_eq!(view.eye_signal(), Some(name.as_str()));
        assert_eq!(view.toggle_eye_mode(), Ok(false));
        // Histogram over the derived signal.
        let hist = view
            .signal_histogram(&name, None)
            .expect("derived histogram");
        assert_eq!(hist.counts.iter().sum::<u64>(), 601);
        assert_eq!(view.toggle_histogram_mode(), Ok(true));
        assert_eq!(view.histogram_signal(), Some(name.as_str()));
        assert_eq!(view.toggle_histogram_mode(), Ok(false));
        // Measurement preview targets the (auto-selected) derived signal.
        let preview = crate::waveform_measure::preview(
            &view,
            crate::waveform_measure::MeasurementTemplate::Max,
        );
        assert_eq!(preview.signal, name);
        assert!((preview.value.expect("derived max") - 2.0).abs() < 1e-6);
    }

    #[test]
    fn add_expression_errors_leave_the_view_unchanged() {
        let mut view = fixture();
        view.select("v(out)");
        let before_signals: Vec<String> =
            view.signals().iter().map(|name| name.to_string()).collect();
        let before_visible: Vec<String> =
            view.visible().iter().map(|name| name.to_string()).collect();
        for expression in ["v(in) + *", "v(in) + mystery", "  ", "v(in) +"] {
            let error = view.add_expression(expression).unwrap_err();
            assert!(!error.0.is_empty(), "{expression}");
            let signals: Vec<String> = view.signals().iter().map(|name| name.to_string()).collect();
            assert_eq!(signals, before_signals, "{expression}");
            let visible: Vec<String> = view.visible().iter().map(|name| name.to_string()).collect();
            assert_eq!(visible, before_visible, "{expression}");
            assert_eq!(view.selected(), Some("v(out)"), "{expression}");
            assert!(view.derived_signals().is_empty(), "{expression}");
        }
    }

    #[test]
    fn derived_name_collisions_uniquify_against_stored_signals() {
        let mut view = fixture();
        // The expression text is exactly a stored signal name: the derived
        // copy is uniquified rather than shadowing the stored signal.
        let name = view.add_expression("v(in)").expect("alias expression");
        assert_eq!(name, "v(in)#2");
        assert!(view.is_derived(&name));
        assert!(!view.is_derived("v(in)"));
        assert_eq!(
            view.results().signals()["v(in)"].values,
            vec![-1.0, 0.0, 3.0]
        );
        assert_eq!(
            view.signal(&name).expect("derived copy").values,
            vec![-1.0, 0.0, 3.0]
        );
        // Re-adding the same expression replaces the same derived signal.
        assert_eq!(view.add_expression("v(in)").expect("re-add"), "v(in)#2");
        assert_eq!(view.derived_signals(), ["v(in)#2"]);
    }

    #[test]
    fn remove_derived_removes_only_derived_signals() {
        let mut view = fixture();
        let name = view.add_expression("v(in)*3").expect("derived");
        assert!(view.is_visible(&name));
        // Stored signals are not removable through the derived path.
        assert!(!view.remove_derived("v(in)"));
        assert!(view.signals().contains(&"v(in)"));
        // Removing the derived signal clears selection and plotting.
        assert!(view.remove_derived(&name));
        assert!(!view.is_derived(&name));
        assert_eq!(view.selected(), None);
        assert!(!view.signals().contains(&name.as_str()));
        assert!(!view.plot_rect(100.0, 100.0).contains_key(&name));
        assert!(!view.remove_derived(&name), "second removal is a no-op");
        assert_eq!(view.results().signals().len(), 2);
    }

    #[test]
    fn derived_signals_follow_visibility_controls_and_readd_replaces() {
        let mut view = fixture();
        let name = view.add_expression("v(out)-v(in)").expect("derived");
        view.toggle(&name);
        assert!(!view.is_visible(&name));
        view.show_all();
        assert!(view.is_visible(&name));
        view.hide_all();
        assert!(view.visible().is_empty());
        view.show_only(&name);
        assert_eq!(view.visible(), [name.as_str()]);
        // Same expression again: still one derived signal, re-selected.
        assert_eq!(view.add_expression("v(out)-v(in)").expect("re-add"), name);
        assert_eq!(view.derived_signals().len(), 1);
        assert_eq!(view.selected(), Some(name.as_str()));
    }

    #[test]
    fn expressions_can_build_on_earlier_derived_signals() {
        let mut view = fixture();
        let first = view.add_expression("v(in)+v(out)").expect("first derived");
        assert_eq!(first, "v(in)+v(out)");
        // Referencing the derived name verbatim: the longest-match rule
        // resolves the whole parenthesised name where possible, and the
        // grouped form re-evaluates the same operands — either way the
        // values are the snapshot arithmetic.
        let second = view
            .add_expression("(v(in)+v(out))*2")
            .expect("second derived");
        assert_eq!(
            view.signal(&second).expect("second values").values,
            vec![0.0, 4.0, 12.0]
        );
    }

    // -- Family plots -------------------------------------------------------

    fn run_results(run_id: &str, signals: impl IntoIterator<Item = Signal>) -> ResultSet {
        let mut manifest = manifest();
        manifest.run_id = run_id.to_string();
        ResultSet::new(manifest, signals).expect("valid fixture")
    }

    fn sig(name: &str, axis: Vec<f64>, values: Vec<f64>) -> Signal {
        Signal {
            name: name.to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    /// Primary `v(out)` on axis 0,10,20 (the resampling base axis).
    fn family_primary() -> WaveformView {
        WaveformView::new(run_results(
            "run-a",
            [sig("v(out)", vec![0.0, 10.0, 20.0], vec![0.0, 5.0, 10.0])],
        ))
    }

    #[test]
    fn family_series_normalizes_over_the_union_and_resamples_onto_the_primary_axis() {
        let mut view = family_primary();
        // Run B spans 0..40 on a coarser axis; run C is constant 20 and a
        // third run has no `v(out)` at all (skipped).
        view.add_family_run(
            "run-b",
            run_results("run-b", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 40.0])]),
        )
        .expect("add run-b");
        view.add_family_run(
            "run-c",
            run_results(
                "run-c",
                [sig("v(out)", vec![0.0, 10.0, 20.0], vec![20.0, 20.0, 20.0])],
            ),
        )
        .expect("add run-c");
        view.add_family_run(
            "run-d",
            run_results("run-d", [sig("v(other)", vec![0.0, 1.0], vec![1.0, 2.0])]),
        )
        .expect("add run-d");

        let series = view.family_series("v(out)");
        let ids: Vec<&str> = series.iter().map(|(id, _)| id.as_str()).collect();
        // Insertion order; the run without the signal is skipped.
        assert_eq!(ids, ["run-b", "run-c"]);
        // Resampled onto the primary axis (0, 10, 20) by linear interpolation.
        let b_points = &series[0].1;
        assert_eq!(
            b_points.iter().map(|point| point.0).collect::<Vec<_>>(),
            vec![0.0, 10.0, 20.0]
        );
        // Union range is 0..40 across both runs: B interpolates to
        // 0, 20, 40 and normalizes to 0, 0.5, 1; C stays at 20 -> 0.5.
        assert_eq!(b_points, &vec![(0.0, 0.0), (10.0, 0.5), (20.0, 1.0)]);
        assert_eq!(series[1].1, vec![(0.0, 0.5), (10.0, 0.5), (20.0, 0.5)]);
        // Unknown signals and the empty family yield nothing.
        assert!(view.family_series("missing").is_empty());
        assert!(family_primary().family_series("v(out)").is_empty());
    }

    #[test]
    fn family_series_clamps_outside_each_runs_axis() {
        let mut view = family_primary();
        // Run B only covers 5..15: primary samples outside clamp to its
        // endpoint values (0 below 5, 10 above 15).
        view.add_family_run(
            "run-b",
            run_results("run-b", [sig("v(out)", vec![5.0, 15.0], vec![0.0, 10.0])]),
        )
        .expect("add run-b");
        view.add_family_run(
            "run-c",
            run_results("run-c", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 20.0])]),
        )
        .expect("add run-c");
        // Union is 0..20, so B's clamped values 0, 5, 10 -> 0, 0.25, 0.5.
        let series = view.family_series("v(out)");
        assert_eq!(series[0].1, vec![(0.0, 0.0), (10.0, 0.25), (20.0, 0.5)]);
    }

    #[test]
    fn family_add_rejects_duplicates_and_the_cap_without_changing_state() {
        let mut view = family_primary();
        let run_b = || run_results("run-b", [sig("v(out)", vec![0.0, 1.0], vec![0.0, 1.0])]);
        // The primary's own manifest id is allowed: it is the snapshot the
        // workbench "Add to family" button collects for the open run.
        view.add_family_run("run-a", view.results().clone())
            .expect("primary snapshot");
        view.add_family_run("run-b", run_b()).expect("add run-b");
        let error = view.add_family_run("run-b", run_b()).unwrap_err();
        assert!(
            error.0.contains("duplicate family run id 'run-b'"),
            "{error}"
        );
        assert_eq!(view.family_runs().len(), 2, "duplicate add changed state");
        // Empty ids are rejected too.
        assert!(view.add_family_run("", run_b()).is_err());
        assert_eq!(view.family_runs().len(), 2);

        // Fill to the documented cap, then one more is rejected whole.
        for index in 2..MAX_FAMILY_RUNS {
            view.add_family_run(format!("run-{index}"), run_b())
                .expect("add below cap");
        }
        assert_eq!(view.family_runs().len(), MAX_FAMILY_RUNS);
        let error = view.add_family_run("run-overflow", run_b()).unwrap_err();
        assert!(
            error.0.contains("MAX_FAMILY_RUNS") || error.0.contains("16"),
            "{error}"
        );
        assert!(error.0.contains("16"), "{error}");
        assert_eq!(view.family_runs().len(), MAX_FAMILY_RUNS);
        assert!(view.family_run("run-overflow").is_none());
    }

    #[test]
    fn family_visibility_toggles_filter_series_and_runs_keep_insertion_order() {
        let mut view = family_primary();
        view.add_family_run(
            "run-z",
            run_results("run-z", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 4.0])]),
        )
        .expect("add run-z");
        view.add_family_run(
            "run-m",
            run_results("run-m", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 8.0])]),
        )
        .expect("add run-m");
        // Insertion order, not sorted order (run-z before run-m).
        let ids: Vec<&str> = view
            .family_runs()
            .iter()
            .map(|run| run.id.as_str())
            .collect();
        assert_eq!(ids, ["run-z", "run-m"]);
        assert!(view.is_family_run_visible("run-z"));
        assert!(!view.is_family_run_visible("missing"));

        assert!(
            !view.toggle_family_run("run-z"),
            "toggle returns new visibility"
        );
        assert!(!view.is_family_run_visible("run-z"));
        let series = view.family_series("v(out)");
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].0, "run-m");
        // With run-z hidden the union is run-m alone: its max is 1.0.
        close(series[0].1[2].1, 1.0);

        assert!(view.toggle_family_run("run-z"));
        assert_eq!(view.family_series("v(out)").len(), 2);
        assert!(view.set_family_run_visible("run-m", false));
        assert_eq!(
            view.visible_family_runs()
                .iter()
                .map(|run| run.id.as_str())
                .collect::<Vec<_>>(),
            ["run-z"]
        );
        // Unknown ids are no-ops reporting false.
        assert!(!view.toggle_family_run("missing"));
        assert!(!view.set_family_run_visible("missing", true));
    }

    #[test]
    fn family_removal_of_the_primary_snapshot_falls_back_to_single_run() {
        let mut view = family_primary();
        // Snapshot of the primary (its manifest id) plus one other run:
        // two visible runs, so family mode is active.
        view.add_family_run("run-a", view.results().clone())
            .expect("primary snapshot");
        view.add_family_run(
            "run-b",
            run_results("run-b", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 9.0])]),
        )
        .expect("add run-b");
        assert!(view.in_family_mode());

        // Removing the primary's matching run leaves one visible family
        // run: single-run fallback, primary plot alone.
        assert!(view.remove_family_run("run-a"));
        assert!(!view.in_family_mode());
        assert_eq!(view.family_runs().len(), 1);
        assert!(
            !view.remove_family_run("run-a"),
            "second removal is a no-op"
        );
        assert!(!view.remove_family_run("missing"));

        // Removing the last run empties the family; a re-added id starts
        // visible (its hidden state was forgotten with the removal).
        view.set_family_run_visible("run-b", false);
        assert!(view.remove_family_run("run-b"));
        assert!(view.family_runs().is_empty());
        view.add_family_run(
            "run-b",
            run_results("run-b", [sig("v(out)", vec![0.0, 20.0], vec![0.0, 9.0])]),
        )
        .expect("re-add run-b");
        assert!(view.is_family_run_visible("run-b"));
    }

    #[test]
    fn family_mode_is_overlay_linear_only_and_falls_back_in_other_modes() {
        let mut view = family_primary();
        for id in ["run-a", "run-b"] {
            view.add_family_run(
                id,
                run_results(id, [sig("v(out)", vec![0.0, 20.0], vec![0.0, 3.0])]),
            )
            .expect("add family run");
        }
        assert!(view.in_family_mode(), "overlay + linear + 2 visible runs");

        // Strips layout falls back to the primary run.
        view.set_layout_mode(LayoutMode::Strips);
        assert!(!view.in_family_mode());
        view.set_layout_mode(LayoutMode::Overlay);
        assert!(view.in_family_mode());

        // Log scale falls back to the primary run.
        view.set_scale_mode(ScaleMode::LogDb);
        assert!(!view.in_family_mode());
        view.set_scale_mode(ScaleMode::Linear);
        assert!(view.in_family_mode());

        // Histogram overlay falls back to the primary run.
        assert_eq!(view.toggle_histogram_mode(), Ok(true));
        assert!(!view.in_family_mode());
        assert_eq!(view.toggle_histogram_mode(), Ok(false));
        assert!(view.in_family_mode());

        // One visible run is never family mode.
        view.toggle_family_run("run-b");
        assert!(!view.in_family_mode());
    }

    #[test]
    fn format_eng_renders_si_prefixes_cleanly() {
        assert_eq!(format_eng(2.5e-12, "s"), "2.5 ps");
        assert_eq!(format_eng(12.5e-9, "s"), "12.5 ns");
        assert_eq!(format_eng(1.0e-6, "s"), "1 us");
        assert_eq!(format_eng(-45.0e-3, "V"), "-45 mV");
        assert_eq!(format_eng(1.8, "V"), "1.8 V");
        assert_eq!(format_eng(500.0, "Hz"), "500 Hz");
        assert_eq!(format_eng(25.0e3, "Hz"), "25 kHz");
        assert_eq!(format_eng(120.0e6, "Hz"), "120 MHz");
        assert_eq!(format_eng(0.0, "V"), "0 V");
        assert_eq!(format_eng(-20.0, "dB"), "-20 dB");
    }

    #[test]
    fn nice_ticks_and_grid_produce_engineering_axis_labels() {
        let set = ResultSet::new(
            RunManifest {
                run_id: "tran-1".to_string(),
                project_id: "proj".to_string(),
                project_revision: 1,
                analysis: "tran".to_string(),
                input_hash: "h".to_string(),
                solver: "icstudio-spice".to_string(),
                solver_version: "0.1".to_string(),
            },
            [Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 5e-9, 10e-9],
                values: vec![0.0, 0.9, 1.8],
            }],
        )
        .expect("result set");
        let view = WaveformView::new(set);
        let grid = view.grid(800.0, 400.0, 5);
        assert_eq!(grid.x_unit, "s");
        assert_eq!(grid.y_unit, "V");
        let x_majors: Vec<&GridLine> = grid.x_lines.iter().filter(|g| g.major).collect();
        let y_majors: Vec<&GridLine> = grid.y_lines.iter().filter(|g| g.major).collect();
        assert!(x_majors.len() >= 3);
        assert!(x_majors.iter().any(|g| g.label.contains("ns")));
        assert!(y_majors.len() >= 3);
        assert!(y_majors.iter().any(|g| g.label.ends_with("V")));

        // Verify AC analysis reports Hz/kHz/MHz ticks and LogDb switches Y unit to dB.
        let mut ac_view = WaveformView::new(
            ResultSet::new(
                RunManifest {
                    run_id: "ac-1".to_string(),
                    project_id: "proj".to_string(),
                    project_revision: 1,
                    analysis: "ac".to_string(),
                    input_hash: "h".to_string(),
                    solver: "icstudio-spice".to_string(),
                    solver_version: "0.1".to_string(),
                },
                [Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![1e3, 1e6, 10e6],
                    values: vec![1.0, 0.707, 0.1],
                }],
            )
            .expect("ac set"),
        );
        ac_view.set_scale_mode(ScaleMode::LogDb);
        let ac_grid = ac_view.grid(800.0, 400.0, 5);
        assert_eq!(ac_grid.x_unit, "Hz");
        assert_eq!(ac_grid.y_unit, "dB");
        assert!(ac_grid.x_lines.iter().any(|g| g.label.contains("MHz")));
        assert!(ac_grid.y_lines.iter().any(|g| g.label.ends_with("dB")));
    }

    #[test]
    fn trace_palettes_meet_wcag_aa_contrast_for_light_and_dark() {
        for i in 0..8 {
            let light_c = contrast_ratio(trace_color(i, false), 0xFFFFFF);
            assert!(
                light_c >= 4.5,
                "light trace {i} contrast {light_c} < 4.5 on #FFFFFF"
            );
            let dark_c = contrast_ratio(trace_color(i, true), 0x11161F);
            assert!(
                dark_c >= 4.5,
                "dark trace {i} contrast {dark_c} < 4.5 on #11161F"
            );
        }
    }

    #[test]
    fn cursor_summary_computes_dx_dy_and_inverse_dx() {
        let results = ResultSet::new(
            RunManifest {
                run_id: "tran-cur".to_string(),
                project_id: "proj".to_string(),
                project_revision: 1,
                analysis: "tran".to_string(),
                input_hash: "h".to_string(),
                solver: "icstudio-spice".to_string(),
                solver_version: "0.1".to_string(),
            },
            [Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 2.5e-9, 5.0e-9],
                values: vec![0.0, 0.9, 1.8],
            }],
        )
        .expect("results");
        let mut view = WaveformView::new(results);
        if view.cursors().shared() {
            view.toggle_cursor_shared();
        }
        view.set_cursor_x(CursorId::A, 0.0);
        view.set_cursor_x(CursorId::B, 2.5e-9);
        let summary = view.cursor_summary();
        assert_eq!(summary.dx_text, "2.5 ns");
        assert_eq!(summary.inv_dx_text, "400 MHz");
        assert_eq!(summary.signals.len(), 1);
        assert_eq!(summary.signals[0].dy_text, "900 mV");
        // Verify when cursors are linked/shared, inv_dx is None and formatted as "--".
        view.toggle_cursor_shared();
        let shared_summary = view.cursor_summary();
        assert_eq!(shared_summary.inv_dx, None);
        assert_eq!(shared_summary.inv_dx_text, "--");
    }

    #[test]
    fn long_traces_keep_their_extremes_and_ends_per_column() {
        let points: Vec<WaveformPoint> = (0..200_000)
            .map(|index| WaveformPoint {
                x: index as f32 / 1000.0,
                y: match index {
                    70_123 => -5.0,
                    70_456 => 9.0,
                    _ => (index % 2) as f32,
                },
            })
            .collect();
        let kept = decimate(points.clone());
        assert!(kept.len() <= 400, "{}", kept.len());
        assert_eq!(kept.first(), points.first());
        assert_eq!(kept.last(), points.last());
        assert!(kept.iter().any(|point| point.y == -5.0));
        assert!(kept.iter().any(|point| point.y == 9.0));
        assert!(kept.windows(2).all(|pair| pair[0].x <= pair[1].x));
        assert_eq!(decimate(points[..100].to_vec()), points[..100]);
    }
}
