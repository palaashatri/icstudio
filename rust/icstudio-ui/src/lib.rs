//! ICStudio workbench shell on Rust + gpui + gpui-kit.
//!
//! `project` reads the shared on-disk project model read-only; `workbench` is a
//! gpui-kit presentation layer. Neither owns authoritative engineering state.

pub mod layout_edit;
pub mod layout_scene;
pub mod project;
pub mod schematic_scene;
pub mod waveform_view;
pub mod workbench;

pub use layout_edit::{LayoutOperation, apply_layout_operation};
pub use layout_scene::{LayoutScene, ShapeKey, ShapeRef};
pub use project::{ProjectSnapshot, ProjectStore};
pub use schematic_scene::SchematicScene;
pub use waveform_view::{SignalStats, WaveformPoint, WaveformView};
pub use workbench::{DrcReportError, Workbench};
