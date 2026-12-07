//! ICStudio workbench shell on Rust + gpui + gpui-kit.
//!
//! `project` reads the shared on-disk project model read-only; `workbench` is a
//! gpui-kit presentation layer. Neither owns authoritative engineering state.

pub mod project;
pub mod schematic_scene;
pub mod waveform_view;
pub mod workbench;

pub use project::{ProjectSnapshot, ProjectStore};
pub use schematic_scene::SchematicScene;
pub use waveform_view::{SignalStats, WaveformPoint, WaveformView};
pub use workbench::Workbench;
