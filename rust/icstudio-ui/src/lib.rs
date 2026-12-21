//! ICStudio workbench shell on Rust + gpui + gpui-kit.
//!
//! `project` reads the shared on-disk project model read-only; `workbench` is a
//! gpui-kit presentation layer. Neither owns authoritative engineering state.

pub mod console_log;
pub mod cross_probe;
pub mod design_system;
pub mod draw_list;
pub mod layout_edit;
pub mod layout_scene;
pub mod markers;
pub mod placement;
pub mod project;
pub mod review;
pub mod schematic_scene;
pub mod staged;
pub mod symbol_scene;
pub mod waveform_expr;
pub mod waveform_measure;
pub mod waveform_view;
pub mod workbench;
pub mod workspace;

pub use cross_probe::{
    instance_labels, matching_instances, matching_shapes, schematic_instances_for_layout_shape,
    schematic_instances_for_shape, shape_labels,
};
pub use draw_list::{
    DrawList, DrawPrimitive, check_golden, layer_color_with_display, layer_display_name,
    layer_display_name_with_lef, layout_draw_list, layout_draw_list_with_display,
    layout_draw_list_with_flight_lines, layout_draw_list_with_flight_lines_and_display,
    lef_layer_names_exact_pairs, schematic_draw_list, synthesized_display_name,
    synthesized_display_resources, synthesized_display_resources_for_pairs,
};
pub use layout_edit::{LayoutOperation, apply_layout_operation};
pub use layout_scene::{FlightLine, LayoutScene, ShapeKey, ShapeRef};
pub use project::{ProjectSnapshot, ProjectStore};
pub use schematic_scene::SchematicScene;
pub use symbol_scene::{ScenePin, SceneShape, SymbolElement, SymbolScene};
pub use waveform_expr::evaluate_expression;
pub use waveform_measure::{
    MeasurementPreview, MeasurementTemplate, preview as measurement_preview,
};
pub use waveform_view::{
    CursorId, CursorPair, CursorReadout, CursorSnap, DerivedSignal, FamilyRun, Histogram,
    LayoutMode, MAX_FAMILY_RUNS, MeasurementSelection, ScaleMode, SignalStats, StripRange,
    WaveformPoint, WaveformView, histogram,
};
pub use workbench::{DrcReportError, Workbench};
