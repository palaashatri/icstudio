//! Native design-rule checking over the hierarchical layout model.
//!
//! A deck is a tab-separated text file (`<TAB>` marks a tab):
//!
//! ```text
//! ICSTUDIO_DRC<TAB>1
//! layer<TAB>M1<TAB>1<TAB>0
//! rule<TAB>M1.WIDTH<TAB>min_width<TAB>M1<TAB>10
//! rule<TAB>M1.SPACE<TAB>min_spacing<TAB>M1<TAB>M1<TAB>10
//! rule<TAB>M1.ENCLOSE<TAB>enclosure<TAB>M2<TAB>M1<TAB>10
//! rule<TAB>M1.SPACE_TABLE.0.1<TAB>spacing_table<TAB>M1<TAB>M1<TAB>0<TAB>3000<TAB>280
//! rule<TAB>M1.MINAREA<TAB>min_area<TAB>M1<TAB>14400
//! derive<TAB>GATE<TAB>and<TAB>POLY<TAB>DIFF
//! derive<TAB>WIDE<TAB>size<TAB>M1<TAB>-50
//! rule<TAB>NO.BARE.DIFF<TAB>empty<TAB>BARE
//! ```
//!
//! The engine flattens the hierarchy into absolute shapes, applying every
//! instance transform, and checks minimum width, edge-to-edge spacing, and
//! enclosure. Rectangles, polygons and paths are checked exactly: polygons
//! through the exact integer polygon kernel of `icstudio-geometry`, paths
//! through their exact stroked footprint (segment quads plus square caps), not
//! their bounding box. This is a bounded reference implementation, not a
//! foundry-grade DRC; the documented bounds live in the `engine` module.
//!
//! No proprietary rule decks or foundry material are used; rules are generic
//! geometric checks over public GDSII concepts.

mod deck;
mod derived;
mod engine;
mod report;

/// Revision of the engine's rule semantics. It is part of every DRC run id, so
/// a rerun after the checks change does not overwrite an earlier report.
pub const ENGINE_REVISION: &str = "drc-engine-2";

pub use deck::{DERIVED_LAYER, Derivation, DeriveOp, LayerSpec, Rule, RuleDeck, RuleKind};
pub use engine::run;
pub use report::{DrcReport, Violation};

use icstudio_project::LayoutError;

/// Error raised by deck compilation or rule evaluation.
///
/// Deck errors carry the 1-based source line, e.g. `line 3: unknown layer 'M9'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrcError(pub String);

impl DrcError {
    pub(crate) fn line(line: usize, message: impl Into<String>) -> Self {
        DrcError(format!("line {line}: {}", message.into()))
    }
}

impl std::fmt::Display for DrcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DrcError {}

impl From<LayoutError> for DrcError {
    fn from(error: LayoutError) -> Self {
        DrcError(format!("invalid layout: {}", error.0))
    }
}

impl From<icstudio_geometry::GeometryError> for DrcError {
    fn from(error: icstudio_geometry::GeometryError) -> Self {
        DrcError(format!("exact geometry: {error}"))
    }
}
