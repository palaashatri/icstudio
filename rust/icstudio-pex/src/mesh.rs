//! Tensor-product mesher for the 2.5D electrostatic cross-section.
//!
//! A mesh is the Cartesian product of two sorted, unique coordinate lists
//! inside an exact integer bounding rectangle (database units). [`Mesh::uniform`]
//! builds a regular grid; [`Mesh::refine`] inserts extra lines inside an area
//! without duplicating existing ones. The cell count is capped at
//! [`MAX_CELLS`], so no caller can allocate an unbounded grid.

use std::collections::BTreeSet;

use icstudio_project::Rect;

use crate::PexError;

/// Maximum number of cells (quadrilaterals) in one mesh.
pub const MAX_CELLS: usize = 1_000_000;

/// Axis-aligned tensor mesh with sorted unique grid lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mesh {
    bounds: Rect,
    xs: Vec<i64>,
    ys: Vec<i64>,
}

impl Mesh {
    /// Regular mesh over `bounds` with spacing `hx` by `hy`.
    ///
    /// The last line always lands on the upper bound, so the final interval
    /// may be shorter than the spacing. Rejects non-positive spacing, empty
    /// bounds, and grids above [`MAX_CELLS`].
    pub fn uniform(bounds: Rect, hx: i64, hy: i64) -> Result<Self, PexError> {
        bounds.validate()?;
        if hx <= 0 || hy <= 0 {
            return Err(PexError(format!(
                "mesh spacing must be positive, found {hx} x {hy}"
            )));
        }
        if bounds.min_x >= bounds.max_x || bounds.min_y >= bounds.max_y {
            return Err(PexError(format!(
                "mesh bounds [{},{}]..[{},{}] are empty",
                bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y
            )));
        }
        let xs = axis(bounds.min_x, bounds.max_x, hx)?;
        let ys = axis(bounds.min_y, bounds.max_y, hy)?;
        let mesh = Mesh { bounds, xs, ys };
        mesh.check_cap()?;
        Ok(mesh)
    }

    /// Inserts grid lines at spacing `h` inside `area` (clamped to the mesh),
    /// including the area boundaries; lines outside the mesh are ignored and
    /// existing lines are never duplicated.
    ///
    /// The refined mesh is committed only when it stays within [`MAX_CELLS`].
    pub fn refine(&mut self, area: Rect, h: i64) -> Result<(), PexError> {
        area.validate()?;
        if h <= 0 {
            return Err(PexError(format!(
                "refinement spacing must be positive, found {h}"
            )));
        }
        let min_x = area.min_x.max(self.bounds.min_x);
        let max_x = area.max_x.min(self.bounds.max_x);
        let min_y = area.min_y.max(self.bounds.min_y);
        let max_y = area.max_y.min(self.bounds.max_y);
        if min_x > max_x || min_y > max_y {
            return Ok(());
        }
        let mut xs: BTreeSet<i64> = self.xs.iter().copied().collect();
        let mut ys: BTreeSet<i64> = self.ys.iter().copied().collect();
        insert_lines(&mut xs, min_x, max_x, h)?;
        insert_lines(&mut ys, min_y, max_y, h)?;
        let cells = (xs.len() - 1) as u128 * (ys.len() - 1) as u128;
        if cells > MAX_CELLS as u128 {
            return Err(PexError(format!(
                "refined mesh has {cells} cells; the cap is {MAX_CELLS}"
            )));
        }
        self.xs = xs.into_iter().collect();
        self.ys = ys.into_iter().collect();
        Ok(())
    }

    /// The bounding rectangle the mesh spans.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Sorted unique x grid lines.
    pub fn x_coords(&self) -> &[i64] {
        &self.xs
    }

    /// Sorted unique y grid lines.
    pub fn y_coords(&self) -> &[i64] {
        &self.ys
    }

    /// Number of cells (quadrilaterals).
    pub fn cells(&self) -> usize {
        (self.xs.len() - 1) * (self.ys.len() - 1)
    }

    /// Whether a point lies inside the (closed) mesh bounds.
    pub fn contains(&self, point: (i64, i64)) -> bool {
        point.0 >= self.bounds.min_x
            && point.0 <= self.bounds.max_x
            && point.1 >= self.bounds.min_y
            && point.1 <= self.bounds.max_y
    }

    fn check_cap(&self) -> Result<(), PexError> {
        let cells = (self.xs.len() - 1) as u128 * (self.ys.len() - 1) as u128;
        if cells > MAX_CELLS as u128 {
            return Err(PexError(format!(
                "mesh has {cells} cells; the cap is {MAX_CELLS}"
            )));
        }
        Ok(())
    }
}

/// Evenly spaced lines from `min` to `max`, always ending on `max`.
///
/// The interval count is checked against [`MAX_CELLS`] before anything is
/// allocated, so a tiny spacing over a huge range fails immediately.
fn axis(min: i64, max: i64, h: i64) -> Result<Vec<i64>, PexError> {
    let span = i128::from(max) - i128::from(min);
    let steps = span / i128::from(h);
    if steps > MAX_CELLS as i128 {
        return Err(PexError(format!(
            "mesh axis needs {steps} intervals; the cap is {MAX_CELLS} cells"
        )));
    }
    let mut values = Vec::with_capacity(steps as usize + 2);
    values.push(min);
    let mut value = min;
    for _ in 0..steps {
        value += h;
        if value < max {
            values.push(value);
        }
    }
    values.push(max);
    Ok(values)
}

/// Adds `min + k*h` lines up to `max` (inclusive) into a sorted set.
fn insert_lines(lines: &mut BTreeSet<i64>, min: i64, max: i64, h: i64) -> Result<(), PexError> {
    let span = i128::from(max) - i128::from(min);
    let steps = span / i128::from(h);
    if steps > MAX_CELLS as i128 {
        return Err(PexError(format!(
            "refinement needs {steps} lines; the cap is {MAX_CELLS} cells"
        )));
    }
    lines.insert(min);
    let mut value = min;
    for _ in 0..steps {
        value += h;
        lines.insert(value);
    }
    lines.insert(max);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
        Rect::new(min_x, min_y, max_x, max_y).unwrap()
    }

    #[test]
    fn uniform_mesh_has_the_known_cell_count() {
        let mesh = Mesh::uniform(rect(0, 0, 10, 10), 5, 5).unwrap();
        assert_eq!(mesh.x_coords(), &[0, 5, 10]);
        assert_eq!(mesh.y_coords(), &[0, 5, 10]);
        assert_eq!(mesh.cells(), 4);
        // The last interval can be shorter than the spacing.
        let mesh = Mesh::uniform(rect(0, 0, 10, 7), 5, 3).unwrap();
        assert_eq!(mesh.x_coords(), &[0, 5, 10]);
        assert_eq!(mesh.y_coords(), &[0, 3, 6, 7]);
        assert_eq!(mesh.cells(), 2 * 3);
    }

    #[test]
    fn refinement_adds_lines_only_inside_the_area() {
        let mut mesh = Mesh::uniform(rect(0, 0, 10, 10), 2, 2).unwrap();
        mesh.refine(rect(3, 3, 7, 7), 1).unwrap();
        assert_eq!(mesh.x_coords(), &[0, 2, 3, 4, 5, 6, 7, 8, 10]);
        // Lines outside the refined area are untouched.
        assert!(!mesh.x_coords().contains(&1));
        assert!(!mesh.x_coords().contains(&9));
        // Refining again is idempotent: no duplicate grid lines.
        mesh.refine(rect(3, 3, 7, 7), 1).unwrap();
        assert_eq!(mesh.x_coords(), &[0, 2, 3, 4, 5, 6, 7, 8, 10]);
        assert_eq!(mesh.y_coords(), &[0, 2, 3, 4, 5, 6, 7, 8, 10]);
        // Coordinates stay strictly increasing.
        assert!(mesh.x_coords().windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn refinement_outside_the_mesh_is_ignored() {
        let mut mesh = Mesh::uniform(rect(0, 0, 4, 4), 2, 2).unwrap();
        let before = mesh.clone();
        mesh.refine(rect(100, 100, 200, 200), 1).unwrap();
        assert_eq!(mesh, before);
    }

    #[test]
    fn the_cell_cap_is_enforced() {
        let error = Mesh::uniform(rect(0, 0, 1_000_000, 1_000_000), 1, 1).unwrap_err();
        assert!(error.0.contains("cap"), "{error}");
        let mut mesh = Mesh::uniform(rect(0, 0, 2000, 2000), 1000, 1000).unwrap();
        assert_eq!(mesh.cells(), 4);
        let error = mesh.refine(rect(0, 0, 2000, 2000), 1).unwrap_err();
        assert!(error.0.contains("cap"), "{error}");
        // A failed refinement leaves the mesh unchanged.
        assert_eq!(mesh.cells(), 4);
    }

    #[test]
    fn invalid_spacing_and_bounds_are_rejected() {
        assert!(Mesh::uniform(rect(0, 0, 10, 10), 0, 1).is_err());
        assert!(Mesh::uniform(rect(0, 0, 10, 10), 1, -1).is_err());
        assert!(Mesh::uniform(rect(0, 0, 0, 10), 1, 1).is_err());
        let mut mesh = Mesh::uniform(rect(0, 0, 10, 10), 2, 2).unwrap();
        assert!(mesh.refine(rect(2, 2, 8, 8), 0).is_err());
    }

    #[test]
    fn containment_uses_the_closed_bounds() {
        let mesh = Mesh::uniform(rect(0, 0, 10, 10), 5, 5).unwrap();
        assert!(mesh.contains((0, 0)));
        assert!(mesh.contains((10, 10)));
        assert!(mesh.contains((4, 6)));
        assert!(!mesh.contains((11, 5)));
        assert!(!mesh.contains((-1, 5)));
    }
}
