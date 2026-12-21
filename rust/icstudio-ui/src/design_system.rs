//! ICStudio design system: the single source of every visual token.
//!
//! This module owns all colours, spacing, radii, type sizes/weights, and
//! layout metrics used by the workbench. UI code references semantic tokens
//! (`theme.panel`, `space.md`, `metrics.row_height`) instead of literals, so
//! the visual language can be reviewed and changed in one place.
//!
//! ICStudio owns its visual identity (ADR-0002): the palette and layout are
//! original work, informed only by public EDA conventions (row-dense trees,
//! layer-coloured canvases, a persistent inspector column), not by any
//! proprietary tool's look.
//!
//! Colours are stored as `0xRRGGBB` integers so they can be `const`; convert
//! them at the paint site with [`ink`] (opaque) or [`wash`] (alpha).

use std::cell::Cell;

use gpui_kit::Rgba;

// ---------------------------------------------------------------------------
// Colour helpers
// ---------------------------------------------------------------------------

/// Opaque colour of a `0xRRGGBB` token.
pub fn ink(token: u32) -> Rgba {
    gpui_kit::rgb(token)
}

/// Translucent `0xRRGGBB` token with an explicit alpha byte.
pub fn wash(token: u32, alpha: u8) -> Rgba {
    gpui_kit::rgba((token << 8) | u32::from(alpha))
}

/// Alpha bytes for translucent token washes.
pub mod alpha {
    /// 8%: the faintest wash (error banner, marquee).
    pub const FAINT: u8 = 0x14;
    /// 13%: a light tint (polygon fills).
    pub const LIGHT: u8 = 0x22;
    /// 20%: a probe tint.
    pub const TINT: u8 = 0x33;
    /// 25%: the modal scrim.
    pub const SCRIM: u8 = 0x40;
    /// 40%: a solid wash (rectangle fills, selected markers).
    pub const WASH: u8 = 0x66;
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Active colour theme mode of the workbench shell and canvases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Deep slate dark EDA theme (default).
    #[default]
    Dark,
    /// High-contrast daytime light EDA theme.
    Light,
}

impl ThemeMode {
    /// Human-readable name of this mode.
    pub const fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    /// Compact button label shown in the title bar toggle.
    pub const fn toggle_label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    /// Switch to the opposite theme mode.
    pub const fn toggled(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        }
    }
}

/// Semantic colour roles of a workbench theme.
///
/// Roles, not shades: `panel` is "chrome behind content", `canvas` is "where
/// engineering data is drawn", `selection` is "the fill of a selected row",
/// and so on. A theme maps every role to a concrete colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Window background behind every region.
    pub surface: u32,
    /// Chrome panels: sidebar, inspector, title and status bars.
    pub panel: u32,
    /// A raised panel on top of `panel` (tabs, toolbar, cards).
    pub panel_raised: u32,
    /// The engineering canvas behind schematic, layout, and waveform data.
    pub canvas: u32,
    /// Hairline borders between regions.
    pub border: u32,
    /// Borders of interactive controls and emphasised dividers.
    pub border_strong: u32,
    /// Primary text.
    pub text: u32,
    /// Secondary text: metadata, units, hints.
    pub muted: u32,
    /// Tertiary text: placeholders and disabled labels.
    pub faint: u32,
    /// Interactive accent (buttons, focused controls, links).
    pub accent: u32,
    /// Accent under the pointer or pressed.
    pub accent_hover: u32,
    /// A low-emphasis accent wash behind selected rows and chips.
    pub accent_soft: u32,
    /// Text drawn on top of `accent`.
    pub on_accent: u32,
    /// Pass/success state (LVS clean, connected net).
    pub success: u32,
    /// Caution state (pending probe, warn markers).
    pub warning: u32,
    /// Error state (DRC markers, failed edits).
    pub error: u32,
    /// Fill of a selected row or object.
    pub selection: u32,
    /// Outline of a selected object on a canvas.
    pub selection_border: u32,
    /// Row hover fill.
    pub hover: u32,
    /// Minor engineering-grid line.
    pub grid_minor: u32,
    /// Major engineering-grid line.
    pub grid_major: u32,
    /// Schematic wire stroke.
    pub wire: u32,
    /// Schematic pin dot and terminal accent.
    pub pin: u32,
    /// Schematic instance body.
    pub device_fill: u32,
    /// Cross-probe highlight.
    pub probe: u32,
    /// Cross-probe wash behind a highlighted object.
    pub probe_soft: u32,
    /// DRC marker outline.
    pub marker: u32,
    /// Blocking severity above a plain error.
    pub critical: u32,
    /// Scrim behind modal overlays (help sheet).
    pub scrim: u32,
}

/// The ICStudio dark EDA palette.
pub const DARK_PALETTE: Palette = Palette {
    surface: 0x0B0F17,
    panel: 0x171C26,
    panel_raised: 0x1E2532,
    canvas: 0x11161F,
    border: 0x2B3547,
    border_strong: 0x3E4C66,
    text: 0xE6EDF7,
    muted: 0x94A3B8,
    faint: 0x64748B,
    accent: 0x3B82F6,
    accent_hover: 0x60A5FA,
    accent_soft: 0x1E3A5F,
    on_accent: 0xF8FAFC,
    success: 0x22C55E,
    warning: 0xF59E0B,
    error: 0xF87171,
    selection: 0x1D3557,
    selection_border: 0x38BDF8,
    hover: 0x242D3D,
    grid_minor: 0x19202D,
    grid_major: 0x232D3F,
    wire: 0x9DB0C8,
    pin: 0x38BDF8,
    device_fill: 0x161D29,
    probe: 0xFBBF24,
    probe_soft: 0x3D2E0F,
    marker: 0xEF4444,
    critical: 0xDC2626,
    scrim: 0x05080F,
};

/// The ICStudio light palette (refined crisp contrast and subtle chrome).
pub const LIGHT_PALETTE: Palette = Palette {
    surface: 0xE9EDF3,
    panel: 0xF6F8FB,
    panel_raised: 0xFFFFFF,
    canvas: 0xFFFFFF,
    border: 0xD5DCE6,
    border_strong: 0xAEB8C7,
    text: 0x141B24,
    muted: 0x556173,
    faint: 0x8A95A5,
    accent: 0x2563EB,
    accent_hover: 0x1D4ED8,
    accent_soft: 0xE0ECFF,
    on_accent: 0xFFFFFF,
    success: 0x15803D,
    warning: 0xB45309,
    error: 0xC62828,
    selection: 0xDBEAFE,
    selection_border: 0x2563EB,
    hover: 0xEBF0F7,
    grid_minor: 0xEFF2F7,
    grid_major: 0xDFE5EE,
    wire: 0x475569,
    pin: 0x2563EB,
    device_fill: 0xFFFFFF,
    probe: 0xF59E0B,
    probe_soft: 0xFEF3C7,
    marker: 0xDC2626,
    critical: 0x991B1B,
    scrim: 0x0B1220,
};

// ---------------------------------------------------------------------------
// Spacing, radii, typography, metrics
// ---------------------------------------------------------------------------

/// The 4/8 spacing scale (in logical pixels).
///
/// `unit` is the base step; every other field is a multiple of it except
/// `hairline` (1px rules) and `half` (2px optical adjustments).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    /// Base step of the scale.
    pub unit: f32,
    /// No space, for explicit resets.
    pub zero: f32,
    /// 1px: rules and separators.
    pub hairline: f32,
    /// 2px: half-step optical adjustment.
    pub half: f32,
    /// 4px.
    pub xs: f32,
    /// 6px.
    pub sm: f32,
    /// 8px.
    pub md: f32,
    /// 12px.
    pub lg: f32,
    /// 16px.
    pub xl: f32,
    /// 24px.
    pub xxl: f32,
    /// 32px.
    pub xxxl: f32,
}

/// The ICStudio spacing scale.
pub const SPACING: Spacing = Spacing {
    unit: 4.0,
    zero: 0.0,
    hairline: 1.0,
    half: 2.0,
    xs: 4.0,
    sm: 6.0,
    md: 8.0,
    lg: 12.0,
    xl: 16.0,
    xxl: 24.0,
    xxxl: 32.0,
};

/// Corner radii.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    /// Square corners.
    pub none: f32,
    /// 3px: chips and swatches.
    pub sm: f32,
    /// 4px: rows, inputs, buttons.
    pub md: f32,
    /// 6px: cards and panels.
    pub lg: f32,
    /// 8px: dialogs.
    pub xl: f32,
    /// Fully round.
    pub full: f32,
}

/// The ICStudio radii.
pub const RADII: Radii = Radii {
    none: 0.0,
    sm: 3.0,
    md: 4.0,
    lg: 6.0,
    xl: 8.0,
    full: 999.0,
};

/// Type sizes (logical pixels) and weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Typography {
    /// 10px: dense metadata and badges.
    pub caption: f32,
    /// 11px: field labels and tree metadata.
    pub label: f32,
    /// 12px: default UI text.
    pub body: f32,
    /// 13px: panel and row titles.
    pub title: f32,
    /// 15px: section headings.
    pub heading: f32,
    /// 18px: empty-state and dialog titles.
    pub display: f32,
    /// Weight 400.
    pub weight_normal: f32,
    /// Weight 500.
    pub weight_medium: f32,
    /// Weight 600.
    pub weight_semibold: f32,
    /// Weight 700.
    pub weight_bold: f32,
}

/// The ICStudio type scale.
pub const TYPOGRAPHY: Typography = Typography {
    caption: 10.0,
    label: 11.0,
    body: 12.0,
    title: 13.0,
    heading: 15.0,
    display: 18.0,
    weight_normal: 400.0,
    weight_medium: 500.0,
    weight_semibold: 600.0,
    weight_bold: 700.0,
};

/// Structural metrics of the workbench shell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// Height of the title bar.
    pub title_bar_height: f32,
    /// Height of the menu strip.
    pub menu_bar_height: f32,
    /// Height of the action toolbar.
    pub toolbar_height: f32,
    /// Height of the center document tab bar.
    pub doc_tab_bar_height: f32,
    /// Height of the status bar.
    pub status_bar_height: f32,
    /// Height of the bottom dock when it holds panels.
    pub bottom_dock_height: f32,
    /// Width of the left sidebar.
    pub sidebar_width: f32,
    /// Width of the right inspector.
    pub inspector_width: f32,
    /// Height of one sidebar tab.
    pub tab_height: f32,
    /// Height of a standard tree/list row.
    pub row_height: f32,
    /// Height of a dense metadata row.
    pub row_height_compact: f32,
    /// Height of one toolbar control, shared by mode chips and buttons.
    pub toolbar_control_height: f32,
    /// Height of an inspector section header.
    pub section_header_height: f32,
    /// Height of a text input.
    pub field_height: f32,
    /// Width of the layout canvas viewport.
    pub canvas_width: f32,
    /// Height of the layout canvas viewport.
    pub canvas_height: f32,
    /// Margin kept around fitted layout content.
    pub canvas_padding: f32,
    /// Width of the waveform plot.
    pub waveform_width: f32,
    /// Height of the waveform plot.
    pub waveform_height: f32,
    /// Minor engineering-grid step in canvas pixels at 100% zoom.
    pub grid_step: f32,
    /// Every Nth grid line is a major line.
    pub grid_major_every: u32,
    /// Standard stroke width.
    pub stroke: f32,
    /// Emphasised stroke width.
    pub stroke_strong: f32,
    /// Side of a square icon glyph.
    pub icon: f32,
    /// Width of the help overlay.
    pub dialog_width: f32,
    /// Square side of a device-palette button.
    pub palette_button: f32,
    /// Width of the waveform signal column.
    pub signal_column: f32,
    /// Height of a toolbar separator.
    pub toolbar_separator: f32,
    /// Width reserved for a right-side pin annotation.
    pub pin_annotation_width: f32,
    /// Width of one top-level menu button.
    pub menu_item_width: f32,
}

/// The ICStudio structural metrics.
pub const METRICS: Metrics = Metrics {
    title_bar_height: 32.0,
    menu_bar_height: 26.0,
    toolbar_height: 38.0,
    doc_tab_bar_height: 32.0,
    status_bar_height: 26.0,
    bottom_dock_height: 180.0,
    sidebar_width: 252.0,
    inspector_width: 288.0,
    tab_height: 28.0,
    row_height: 22.0,
    row_height_compact: 20.0,
    // Matches the gpui-kit default button height (h_8) so mode chips and
    // action buttons share one baseline in the toolbar.
    toolbar_control_height: 32.0,
    section_header_height: 24.0,
    field_height: 26.0,
    canvas_width: 520.0,
    canvas_height: 360.0,
    canvas_padding: 12.0,
    waveform_width: 520.0,
    waveform_height: 320.0,
    grid_step: 8.0,
    grid_major_every: 5,
    stroke: 1.0,
    stroke_strong: 2.0,
    icon: 12.0,
    dialog_width: 460.0,
    palette_button: 34.0,
    signal_column: 220.0,
    toolbar_separator: 20.0,
    pin_annotation_width: 64.0,
    menu_item_width: 52.0,
};

/// Zoom limits and steps shared by the canvas viewports.
pub mod zoom {
    /// Smallest allowed zoom factor.
    pub const MIN: f32 = 0.25;
    /// Largest allowed zoom factor.
    pub const MAX: f32 = 4.0;
    /// Multiplicative step of one zoom-in or zoom-out.
    pub const STEP: f32 = 1.25;
    /// Canvas pixels moved by one pan key press.
    pub const PAN: f32 = 24.0;
}

/// Deterministic per-layer identity palette, cycled by `(layer, datatype)`.
///
/// The draw-list snapshots and the layout canvas share it, so a layer keeps
/// one colour across the golden QA contract and the live workbench.
pub const LAYER_COLORS: [u32; 8] = [
    0x2563EB, 0xDC2626, 0x16A34A, 0xD97706, 0x7C3AED, 0x0891B2, 0xDB2777, 0x65A30D,
];

/// High-contrast per-layer palette for the dark EDA canvas.
pub const DARK_LAYER_COLORS: [u32; 8] = [
    0x60A5FA, 0xF87171, 0x4ADE80, 0xFBBF24, 0xA78BFA, 0x22D3EE, 0xF472B6, 0xA3E635,
];

/// Layer colour cycle for the given theme mode.
pub const fn layer_colors(mode: ThemeMode) -> &'static [u32; 8] {
    match mode {
        ThemeMode::Dark => &DARK_LAYER_COLORS,
        ThemeMode::Light => &LAYER_COLORS,
    }
}

/// Eight net-highlight group colours, indexed by group number.
///
/// Chosen to stay distinguishable on the light canvas and from the layer
/// palette: blue, red, green, amber, violet, cyan, pink, lime.
pub const HIGHLIGHT_COLORS: [u32; 8] = [
    0x1D4ED8, 0xDC2626, 0x15803D, 0xB45309, 0x6D28D9, 0x0E7490, 0xBE185D, 0x4D7C0F,
];

/// High-contrast net-highlight group colours on the dark EDA canvas.
pub const DARK_HIGHLIGHT_COLORS: [u32; 8] = [
    0x38BDF8, 0xFB7185, 0x34D399, 0xF59E0B, 0xC084FC, 0x2DD4BF, 0xF472B6, 0xBEF264,
];

/// Net-highlight colour cycle for the given theme mode.
pub const fn highlight_colors(mode: ThemeMode) -> &'static [u32; 8] {
    match mode {
        ThemeMode::Dark => &DARK_HIGHLIGHT_COLORS,
        ThemeMode::Light => &HIGHLIGHT_COLORS,
    }
}

/// Opacity levels for de-emphasised geometry.
pub mod opacity {
    /// Fully opaque.
    pub const FULL: f32 = 1.0;
    /// Unrelated objects while a highlight is active.
    pub const DIM: f32 = 0.32;
    /// Secondary text that must stay readable.
    pub const MUTED: f32 = 0.65;
}

/// Waveform trace colours, cycled deterministically per visible signal.
///
/// The same six hues as the deterministic draw-list palette, so a signal's
/// identity colour matches between the plot and the golden snapshots.
pub const WAVEFORM_COLORS: [u32; 6] = [0x2563EB, 0xDC2626, 0x16A34A, 0xD97706, 0x7C3AED, 0x0891B2];

/// High-contrast waveform trace colours on the dark EDA canvas.
pub const DARK_WAVEFORM_COLORS: [u32; 6] =
    [0x38BDF8, 0xF87171, 0x4ADE80, 0xFBBF24, 0xC084FC, 0x22D3EE];

/// Waveform trace colour cycle for the given theme mode.
pub const fn waveform_colors(mode: ThemeMode) -> &'static [u32; 6] {
    match mode {
        ThemeMode::Dark => &DARK_WAVEFORM_COLORS,
        ThemeMode::Light => &WAVEFORM_COLORS,
    }
}

/// Database units moved by one arrow-key nudge of a layout shape.
pub const NUDGE_DBU: i64 = 10;

/// Mouse drawing-tool defaults for the layout canvas, in database units.
///
/// Every vertex placed by a draw tool is snapped to a multiple of
/// [`draw::SNAP_DBU`]; the path tool falls back to
/// [`draw::DEFAULT_PATH_WIDTH_DBU`] when its width field is empty, and the
/// via tool places a centred square of side [`draw::VIA_SIZE_DBU`].
pub mod draw {
    /// Snap step applied to every drawn point, in database units.
    pub const SNAP_DBU: i64 = 50;
    /// Path width used when the path-width field is empty, in database units.
    pub const DEFAULT_PATH_WIDTH_DBU: i64 = 20;
    /// Side of the square rectangle placed by the via tool, in database units.
    pub const VIA_SIZE_DBU: i64 = 100;
}

/// Window sizes used by headless tests, kept beside the layout metrics they
/// have to fit.
pub mod window {
    /// Smallest shell: title, canvas placeholder, status bar.
    pub const COMPACT: (f32, f32) = (800.0, 600.0);
    /// Canvas plus one editing pane.
    pub const MEDIUM: (f32, f32) = (1200.0, 800.0);
    /// Waveform plot plus signal list.
    pub const WIDE: (f32, f32) = (1400.0, 900.0);
    /// Full editor: canvas, inspector forms (including the layout
    /// stretch/chop/merge controls), and status bar.
    pub const EDITOR: (f32, f32) = (1400.0, 1100.0);
}

/// A complete theme: every token family the workbench consumes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    /// Semantic colours.
    pub palette: Palette,
    /// Spacing scale.
    pub spacing: Spacing,
    /// Corner radii.
    pub radii: Radii,
    /// Type scale.
    pub typography: Typography,
    /// Structural metrics.
    pub metrics: Metrics,
}

impl Theme {
    /// The ICStudio dark theme.
    pub const fn dark() -> Self {
        Theme {
            palette: DARK_PALETTE,
            spacing: SPACING,
            radii: RADII,
            typography: TYPOGRAPHY,
            metrics: METRICS,
        }
    }

    /// The ICStudio light theme.
    pub const fn light() -> Self {
        Theme {
            palette: LIGHT_PALETTE,
            spacing: SPACING,
            radii: RADII,
            typography: TYPOGRAPHY,
            metrics: METRICS,
        }
    }

    /// Theme matching `mode`.
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }
}

/// The default dark theme.
pub const DARK_THEME: Theme = Theme::dark();

/// The ICStudio light theme.
pub const LIGHT_THEME: Theme = Theme::light();

/// Palette matching `mode`.
pub const fn palette_for(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => DARK_PALETTE,
        ThemeMode::Light => LIGHT_PALETTE,
    }
}

thread_local! {
    static ACTIVE_THEME_MODE: Cell<ThemeMode> = const { Cell::new(ThemeMode::Dark) };
}

/// Active theme mode for the current UI thread.
pub fn active_theme_mode() -> ThemeMode {
    ACTIVE_THEME_MODE.with(Cell::get)
}

/// Update the active theme mode for the current UI thread.
pub fn set_active_theme_mode(mode: ThemeMode) {
    ACTIVE_THEME_MODE.with(|slot| slot.set(mode));
}

/// Active palette for the current UI thread.
pub fn active_palette() -> Palette {
    palette_for(active_theme_mode())
}

/// Active complete theme for the current UI thread.
pub fn active_theme() -> Theme {
    Theme::for_mode(active_theme_mode())
}

/// Background of the engineering canvas region for `mode`.
pub fn canvas_background_for(mode: ThemeMode) -> Rgba {
    ink(palette_for(mode).canvas)
}

/// Background of the engineering canvas region.
///
/// The workbench paints the canvas through this accessor, so a headless test
/// can assert the region resolves to the canvas role (gpui-kit snapshots
/// semantics, not pixels).
pub fn canvas_background() -> Rgba {
    ink(active_palette().canvas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_scale_is_built_on_a_four_pixel_unit() {
        for step in [
            SPACING.xs,
            SPACING.md,
            SPACING.lg,
            SPACING.xl,
            SPACING.xxl,
            SPACING.xxxl,
        ] {
            assert_eq!(step % SPACING.unit, 0.0, "{step} is not a multiple of 4");
        }
        const {
            assert!(SPACING.hairline < SPACING.half);
            assert!(SPACING.half < SPACING.xs);
        }
    }

    #[test]
    fn light_theme_exposes_every_semantic_colour() {
        let theme = Theme::light();
        let roles = [
            theme.palette.surface,
            theme.palette.panel,
            theme.palette.canvas,
            theme.palette.border,
            theme.palette.text,
            theme.palette.muted,
            theme.palette.accent,
            theme.palette.success,
            theme.palette.warning,
            theme.palette.error,
            theme.palette.selection,
        ];
        // Opaque (alpha byte is implicit at paint time) and mutually distinct:
        // a role accidentally mapped to another role's colour is a design bug.
        for (index, role) in roles.iter().enumerate() {
            assert!(role >> 24 == 0, "token {role:#08x} is not 0xRRGGBB");
            for other in &roles[index + 1..] {
                assert_ne!(role, other, "two semantic roles share a colour");
            }
        }
    }

    #[test]
    fn dark_theme_exposes_every_semantic_colour() {
        let theme = Theme::dark();
        let roles = [
            theme.palette.surface,
            theme.palette.panel,
            theme.palette.canvas,
            theme.palette.border,
            theme.palette.text,
            theme.palette.muted,
            theme.palette.accent,
            theme.palette.success,
            theme.palette.warning,
            theme.palette.error,
            theme.palette.selection,
        ];
        for (index, role) in roles.iter().enumerate() {
            assert!(role >> 24 == 0, "token {role:#08x} is not 0xRRGGBB");
            for other in &roles[index + 1..] {
                assert_ne!(role, other, "two semantic roles share a colour");
            }
        }
    }

    #[test]
    fn theme_mode_updates_canvas_background() {
        let previous = active_theme_mode();
        set_active_theme_mode(ThemeMode::Dark);
        assert_eq!(canvas_background(), ink(DARK_PALETTE.canvas));
        set_active_theme_mode(ThemeMode::Light);
        assert_eq!(canvas_background(), ink(LIGHT_PALETTE.canvas));
        set_active_theme_mode(previous);
    }

    #[test]
    fn ink_is_opaque_and_wash_carries_alpha() {
        assert_eq!(ink(0x2563EB).a, 1.0);
        assert_eq!(wash(0x2563EB, 0x66).a, 0x66 as f32 / 255.0);
    }
}
