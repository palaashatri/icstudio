//! ICStudio workbench shell on Rust + gpui + gpui-kit.
//!
//! `project` reads the shared on-disk project model read-only; `workbench` is a
//! gpui-kit presentation layer. Neither owns authoritative engineering state.

pub mod project;
pub mod workbench;

pub use project::{ProjectSnapshot, ProjectStore};
pub use workbench::Workbench;
