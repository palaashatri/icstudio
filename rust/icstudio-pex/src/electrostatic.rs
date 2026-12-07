//! 2.5D electrostatic capacitance extraction.
//!
//! The layout cross-section is a rectangle in the x-z plane (the y axis is
//! used as the vertical direction of the [`Rect`]). Conductors are zero-thick
//! plates at exact z heights spanning an x interval, and each conductor's
//! extent along y becomes its width into the page.
//!
//! The cross-section is discretised on a [`Mesh`] with a finite-volume form
//! of `div(eps grad V) = 0`: edge coefficients are the permittivity at the edge
//! midpoint times the control-volume face length over the node distance.
//! For each conductor in turn the conductor is held at 1 V, every other
//! conductor and the bottom boundary at 0 V (Dirichlet), the side boundaries
//! are Neumann (natural), and the far top boundary is grounded. The sparse
//! system is solved with conjugate gradients and a Jacobi preconditioner.
//!
//! The per-unit-length charge flowing into conductor `j` when `i` is driven
//! becomes `C[i][j] = -eps0 * integral(eps_r dV/dn)`, multiplied by the common
//! width into the page. This is the Maxwell convention: positive diagonal,
//! non-positive off-diagonals, and row sums are the capacitance to ground.
//! The matrix is symmetrised as `(C + C^T) / 2` after extraction because the
//! discrete charge sums of two different driven solves differ by rounding.
//!
//! Bounded approximations, documented rather than silently assumed:
//!
//! - the field is two-dimensional in the x-z cross-section extruded over one
//!   width into the page (all conductors must share that width); fringing in
//!   the extrusion direction is not modelled;
//! - only the first-order finite-volume stencil is used, so accuracy improves
//!   with mesh refinement;
//! - the top boundary is grounded at the caller's chosen height, so it should
//!   be placed well away from the conductors.

use std::collections::BTreeSet;

use icstudio_project::Rect;

use crate::PexError;
use crate::linalg::{conjugate_gradient_jacobi, is_positive_definite};
use crate::mesh::Mesh;

/// Vacuum permittivity in farads per metre (CODATA).
pub const EPS0: f64 = 8.854_187_812_8e-12;
/// Default relative residual tolerance of the conjugate-gradient solves.
pub const DEFAULT_TOLERANCE: f64 = 1e-10;
/// Default iteration cap of the conjugate-gradient solves.
pub const DEFAULT_MAX_ITERATIONS: usize = 50_000;

/// One homogeneous dielectric slab of the vertical stack.
#[derive(Debug, Clone, PartialEq)]
pub struct DielectricLayer {
    /// Lower z coordinate (inclusive), in mesh units.
    pub z_bottom: i64,
    /// Upper z coordinate (exclusive), in mesh units.
    pub z_top: i64,
    /// Relative permittivity, finite and positive.
    pub relative_permittivity: f64,
}

/// One zero-thick conductor plate.
#[derive(Debug, Clone, PartialEq)]
pub struct Conductor {
    /// Unique conductor name.
    pub name: String,
    /// Footprint: x extent is the plate span, y extent is the width into the
    /// page (mesh units).
    pub rect: Rect,
    /// Plate height in the cross-section, strictly inside the domain.
    pub z: i64,
}

/// Mesh and solver controls for one electrostatic extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct ElectrostaticOptions {
    /// Initial mesh spacing in x and z (mesh units, strictly positive).
    pub spacing: (i64, i64),
    /// Physical size of one mesh unit, in metres.
    pub unit_in_meters: f64,
    /// Relative residual tolerance of every conjugate-gradient solve.
    pub tolerance: f64,
    /// Iteration cap of every conjugate-gradient solve.
    pub max_iterations: usize,
}

impl Default for ElectrostaticOptions {
    fn default() -> Self {
        ElectrostaticOptions {
            spacing: (1, 1),
            unit_in_meters: 1e-6,
            tolerance: DEFAULT_TOLERANCE,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

/// Maxwell-style capacitance matrix of a conductor system, in farads.
///
/// `values[i][j]` is the charge coefficient of conductor `j` when conductor
/// `i` is driven at one volt: the diagonal is positive, off-diagonals are
/// non-positive, and the physical mutual capacitance is `-values[i][j]`.
#[derive(Debug, Clone, PartialEq)]
pub struct CapacitanceMatrix {
    /// Conductor names, in matrix order.
    pub conductors: Vec<String>,
    /// Square symmetric coefficient matrix in farads.
    pub values: Vec<Vec<f64>>,
}

impl CapacitanceMatrix {
    /// Validates that `values` is a finite square matrix matching `conductors`.
    pub fn new(conductors: Vec<String>, values: Vec<Vec<f64>>) -> Result<Self, PexError> {
        let dimension = conductors.len();
        if dimension == 0 {
            return Err(PexError(
                "capacitance matrix needs at least one conductor".to_string(),
            ));
        }
        if values.len() != dimension || values.iter().any(|row| row.len() != dimension) {
            return Err(PexError(format!(
                "capacitance matrix must be {dimension}x{dimension} for {dimension} conductors"
            )));
        }
        if values.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PexError(
                "capacitance matrix contains a non-finite value".to_string(),
            ));
        }
        Ok(CapacitanceMatrix { conductors, values })
    }

    /// Number of conductors.
    pub fn dimension(&self) -> usize {
        self.conductors.len()
    }

    /// Coefficient `C[i][j]` in farads (Maxwell convention).
    ///
    /// # Panics
    ///
    /// Panics when either index is out of range.
    pub fn mutual(&self, i: usize, j: usize) -> f64 {
        self.values[i][j]
    }

    /// Capacitance of each conductor to ground: the row sums of the Maxwell
    /// matrix, in farads.
    pub fn to_ground(&self) -> Vec<f64> {
        self.values.iter().map(|row| row.iter().sum()).collect()
    }

    /// Whether the matrix equals its transpose within `tolerance` (relative
    /// to the largest magnitude entry).
    pub fn is_symmetric(&self, tolerance: f64) -> bool {
        let scale = self
            .values
            .iter()
            .flatten()
            .fold(0.0_f64, |largest, value| largest.max(value.abs()))
            .max(f64::MIN_POSITIVE);
        (0..self.dimension()).all(|i| {
            (0..self.dimension())
                .all(|j| (self.values[i][j] - self.values[j][i]).abs() <= tolerance * scale)
        })
    }

    /// Whether the matrix is positive definite (Cholesky probe; symmetry is
    /// assumed and checked separately by [`Self::is_symmetric`]).
    pub fn is_positive_definite(&self, tolerance: f64) -> bool {
        is_positive_definite(&self.values, tolerance)
    }
}

/// Result of one electrostatic extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct ElectrostaticExtraction {
    /// Symmetrised Maxwell capacitance matrix.
    pub capacitance: CapacitanceMatrix,
    /// Number of mesh cells in the cross-section.
    pub mesh_cells: usize,
    /// Largest conjugate-gradient iteration count over the driven solves.
    pub iterations: usize,
    /// Largest relative residual over the driven solves.
    pub residual: f64,
}

/// Extracts the capacitance matrix of `conductors` in a layered dielectric.
///
/// Every conductor is driven in turn; see the module documentation for the
/// discretisation, the conventions, and the bounded approximations.
pub fn extract_electrostatic(
    bounds: Rect,
    layers: &[DielectricLayer],
    conductors: &[Conductor],
    options: &ElectrostaticOptions,
) -> Result<ElectrostaticExtraction, PexError> {
    bounds.validate()?;
    if bounds.min_x >= bounds.max_x || bounds.min_y >= bounds.max_y {
        return Err(PexError(format!(
            "electrostatic domain [{},{}]..[{},{}] is empty",
            bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y
        )));
    }
    if !options.unit_in_meters.is_finite() || options.unit_in_meters <= 0.0 {
        return Err(PexError(format!(
            "unit_in_meters must be finite and positive, found {}",
            options.unit_in_meters
        )));
    }
    if !options.tolerance.is_finite() || options.tolerance <= 0.0 {
        return Err(PexError(format!(
            "conjugate-gradient tolerance must be finite and positive, found {}",
            options.tolerance
        )));
    }
    if options.max_iterations == 0 {
        return Err(PexError(
            "conjugate-gradient iteration cap must be positive".to_string(),
        ));
    }
    let layers = checked_layers(bounds, layers)?;
    if conductors.is_empty() {
        return Err(PexError(
            "electrostatic extraction needs at least one conductor".to_string(),
        ));
    }
    let mut names = BTreeSet::new();
    let mut width = None;
    for conductor in conductors {
        conductor.rect.validate()?;
        if !names.insert(conductor.name.clone()) {
            return Err(PexError(format!(
                "duplicate conductor name '{}'",
                conductor.name
            )));
        }
        if conductor.rect.min_x < bounds.min_x || conductor.rect.max_x > bounds.max_x {
            return Err(PexError(format!(
                "conductor '{}' x extent [{}, {}] leaves the domain [{}, {}]",
                conductor.name,
                conductor.rect.min_x,
                conductor.rect.max_x,
                bounds.min_x,
                bounds.max_x
            )));
        }
        if conductor.z <= bounds.min_y || conductor.z >= bounds.max_y {
            return Err(PexError(format!(
                "conductor '{}' z = {} must be strictly inside the domain ({}, {})",
                conductor.name, conductor.z, bounds.min_y, bounds.max_y
            )));
        }
        let extent = conductor.rect.max_y - conductor.rect.min_y;
        if extent <= 0 {
            return Err(PexError(format!(
                "conductor '{}' has no y extent",
                conductor.name
            )));
        }
        // One cross-section is one extrusion: every conductor must have the
        // same width into the page, otherwise the Maxwell matrix would mix
        // per-unit-length coefficients from different extrusions.
        match width {
            None => width = Some(extent),
            Some(common) if extent != common => {
                return Err(PexError(format!(
                    "conductor '{}' y extent {extent} differs from the cross-section \
                     width {common}",
                    conductor.name
                )));
            }
            Some(_) => {}
        }
    }

    // Refine the mesh so every dielectric interface, conductor height, and
    // conductor x edge is an exact grid line. Degenerate strips add only the
    // requested line; existing lines are never duplicated.
    let mut mesh = Mesh::uniform(bounds, options.spacing.0, options.spacing.1)?;
    for layer in &layers {
        for z in [layer.z_bottom, layer.z_top] {
            if z > bounds.min_y && z < bounds.max_y {
                mesh.refine(
                    Rect {
                        min_x: bounds.min_x,
                        min_y: z,
                        max_x: bounds.max_x,
                        max_y: z,
                    },
                    options.spacing.0,
                )?;
            }
        }
    }
    for conductor in conductors {
        mesh.refine(
            Rect {
                min_x: conductor.rect.min_x,
                min_y: conductor.z,
                max_x: conductor.rect.max_x,
                max_y: conductor.z,
            },
            options.spacing.0,
        )?;
    }

    let system = System::new(&mesh, &layers, conductors)?;
    let widths: Vec<f64> = conductors
        .iter()
        .map(|conductor| {
            (conductor.rect.max_y - conductor.rect.min_y) as f64 * options.unit_in_meters
        })
        .collect();

    let dimension = conductors.len();
    let mut values = vec![vec![0.0; dimension]; dimension];
    let mut iterations = 0;
    let mut residual = 0.0f64;
    for driven in 0..dimension {
        let rhs = system.right_hand_side(driven);
        let outcome = conjugate_gradient_jacobi(
            |x, out| system.apply(x, out),
            &system.diagonal,
            &rhs,
            options.tolerance,
            options.max_iterations,
        )
        .map_err(PexError)?;
        if !outcome.converged {
            return Err(PexError(format!(
                "electrostatic solve for conductor '{}' did not converge in {} iterations \
                 (relative residual {})",
                conductors[driven].name, outcome.iterations, outcome.residual
            )));
        }
        iterations = iterations.max(outcome.iterations);
        residual = residual.max(outcome.residual);
        let voltage = system.voltage(driven, &outcome.solution);
        let charges = system.charges(&voltage);
        for (target, charge) in charges.iter().enumerate() {
            values[driven][target] = EPS0 * charge * widths[target];
        }
    }
    // Reciprocity holds analytically; rounding and unequal widths are why the
    // extracted matrix is symmetrised rather than trusted entry by entry.
    for i in 0..dimension {
        for j in i + 1..dimension {
            let mean = 0.5 * (values[i][j] + values[j][i]);
            values[i][j] = mean;
            values[j][i] = mean;
        }
    }
    let capacitance = CapacitanceMatrix::new(
        conductors
            .iter()
            .map(|conductor| conductor.name.clone())
            .collect(),
        values,
    )?;
    Ok(ElectrostaticExtraction {
        capacitance,
        mesh_cells: mesh.cells(),
        iterations,
        residual,
    })
}

/// Sorts the stack and checks that it is contiguous and covers the domain.
fn checked_layers(
    bounds: Rect,
    layers: &[DielectricLayer],
) -> Result<Vec<DielectricLayer>, PexError> {
    if layers.is_empty() {
        return Err(PexError(
            "electrostatic extraction needs at least one dielectric layer".to_string(),
        ));
    }
    for layer in layers {
        if layer.z_bottom >= layer.z_top {
            return Err(PexError(format!(
                "dielectric layer [{}, {}] is empty",
                layer.z_bottom, layer.z_top
            )));
        }
        if !layer.relative_permittivity.is_finite() || layer.relative_permittivity <= 0.0 {
            return Err(PexError(format!(
                "dielectric layer [{}, {}] has invalid relative permittivity {}",
                layer.z_bottom, layer.z_top, layer.relative_permittivity
            )));
        }
    }
    let mut sorted = layers.to_vec();
    sorted.sort_by_key(|layer| (layer.z_bottom, layer.z_top));
    if sorted[0].z_bottom > bounds.min_y {
        return Err(PexError(format!(
            "dielectric stack starts at z = {} above the domain bottom {}",
            sorted[0].z_bottom, bounds.min_y
        )));
    }
    let top = sorted.last().map(|layer| layer.z_top).unwrap_or(0);
    if top < bounds.max_y {
        return Err(PexError(format!(
            "dielectric stack ends at z = {top} below the domain top {}",
            bounds.max_y
        )));
    }
    for pair in sorted.windows(2) {
        if pair[1].z_bottom != pair[0].z_top {
            return Err(PexError(format!(
                "dielectric layers are not contiguous at z = {}",
                pair[0].z_top
            )));
        }
    }
    Ok(sorted)
}

/// Relative permittivity at a height: the layer containing `z`, where an
/// interface belongs to the layer above it.
pub(crate) fn permittivity_at(layers: &[DielectricLayer], z: f64) -> f64 {
    for layer in layers {
        if z >= layer.z_bottom as f64 && z < layer.z_top as f64 {
            return layer.relative_permittivity;
        }
    }
    layers
        .last()
        .map(|layer| layer.relative_permittivity)
        .unwrap_or(1.0)
}

/// Finite-volume discretisation of the cross-section with the free-node
/// system assembled once and a different right-hand side per driven conductor.
struct System {
    xs: Vec<i64>,
    ys: Vec<i64>,
    nx: usize,
    nz: usize,
    /// Permittivity of each y line, used by x-direction edges.
    eps_x: Vec<f64>,
    /// Permittivity of each y interval midpoint, used by z-direction edges.
    eps_z: Vec<f64>,
    /// Control-volume extents.
    dx: Vec<f64>,
    dz: Vec<f64>,
    /// Conductor owning each node, if any.
    conductor_of: Vec<Option<usize>>,
    /// Nodes of each conductor.
    conductor_nodes: Vec<Vec<usize>>,
    /// Free-node index of each node (`None` for Dirichlet nodes).
    free_index: Vec<Option<usize>>,
    /// Main diagonal of the free-node system.
    diagonal: Vec<f64>,
}

impl System {
    fn new(
        mesh: &Mesh,
        layers: &[DielectricLayer],
        conductors: &[Conductor],
    ) -> Result<Self, PexError> {
        let xs = mesh.x_coords().to_vec();
        let ys = mesh.y_coords().to_vec();
        let nx = xs.len();
        let nz = ys.len();
        let eps_x: Vec<f64> = ys
            .iter()
            .map(|z| permittivity_at(layers, *z as f64))
            .collect();
        let eps_z: Vec<f64> = (0..nz - 1)
            .map(|j| permittivity_at(layers, (ys[j] as f64 + ys[j + 1] as f64) / 2.0))
            .collect();
        let dx: Vec<f64> = (0..nx)
            .map(|i| {
                let left = if i == 0 { xs[0] } else { xs[i - 1] };
                let right = if i + 1 == nx { xs[nx - 1] } else { xs[i + 1] };
                (right - left) as f64 / 2.0
            })
            .collect();
        let dz: Vec<f64> = (0..nz)
            .map(|j| {
                let low = if j == 0 { ys[0] } else { ys[j - 1] };
                let high = if j + 1 == nz { ys[nz - 1] } else { ys[j + 1] };
                (high - low) as f64 / 2.0
            })
            .collect();
        let node_count = nx * nz;
        let mut conductor_of: Vec<Option<usize>> = vec![None; node_count];
        let mut conductor_nodes = vec![Vec::new(); conductors.len()];
        for (index, conductor) in conductors.iter().enumerate() {
            let j = ys.iter().position(|z| *z == conductor.z).ok_or_else(|| {
                PexError(format!(
                    "conductor '{}' height {} is not a mesh line",
                    conductor.name, conductor.z
                ))
            })?;
            for (i, x) in xs.iter().enumerate() {
                if *x < conductor.rect.min_x || *x > conductor.rect.max_x {
                    continue;
                }
                let node = j * nx + i;
                if let Some(other) = conductor_of[node] {
                    return Err(PexError(format!(
                        "conductors '{}' and '{}' share the node ({}, {})",
                        conductors[other].name, conductor.name, x, conductor.z
                    )));
                }
                conductor_of[node] = Some(index);
                conductor_nodes[index].push(node);
            }
            if conductor_nodes[index].is_empty() {
                return Err(PexError(format!(
                    "conductor '{}' has no mesh nodes",
                    conductor.name
                )));
            }
        }
        let mut free_index = vec![None; node_count];
        let mut free_count = 0;
        for node in 0..node_count {
            let j = node / nx;
            if conductor_of[node].is_none() && j != 0 && j + 1 != nz {
                free_index[node] = Some(free_count);
                free_count += 1;
            }
        }
        if free_count == 0 {
            return Err(PexError(
                "electrostatic domain has no free nodes".to_string(),
            ));
        }
        let mut system = System {
            xs,
            ys,
            nx,
            nz,
            eps_x,
            eps_z,
            dx,
            dz,
            conductor_of,
            conductor_nodes,
            free_index,
            diagonal: Vec::new(),
        };
        let mut diagonal = vec![0.0; free_count];
        for node in 0..node_count {
            let Some(free) = system.free_index[node] else {
                continue;
            };
            system.for_each_neighbor(node, |_, coefficient| diagonal[free] += coefficient);
        }
        system.diagonal = diagonal;
        Ok(system)
    }

    fn x_edge(&self, i: usize, j: usize) -> f64 {
        self.eps_x[j] * self.dz[j] / (self.xs[i + 1] - self.xs[i]) as f64
    }

    fn z_edge(&self, i: usize, j: usize) -> f64 {
        self.eps_z[j] * self.dx[i] / (self.ys[j + 1] - self.ys[j]) as f64
    }

    /// Visits every in-domain neighbour of a node with its edge coefficient.
    fn for_each_neighbor(&self, node: usize, mut visit: impl FnMut(usize, f64)) {
        let j = node / self.nx;
        let i = node % self.nx;
        if i > 0 {
            visit(node - 1, self.x_edge(i - 1, j));
        }
        if i + 1 < self.nx {
            visit(node + 1, self.x_edge(i, j));
        }
        if j > 0 {
            visit(node - self.nx, self.z_edge(i, j - 1));
        }
        if j + 1 < self.nz {
            visit(node + self.nx, self.z_edge(i, j));
        }
    }

    /// `A x` for the free-node system.
    fn apply(&self, x: &[f64], out: &mut [f64]) {
        for node in 0..self.conductor_of.len() {
            let Some(free) = self.free_index[node] else {
                continue;
            };
            let mut value = self.diagonal[free] * x[free];
            self.for_each_neighbor(node, |neighbor, coefficient| {
                if let Some(other) = self.free_index[neighbor] {
                    value -= coefficient * x[other];
                }
            });
            out[free] = value;
        }
    }

    /// Right-hand side `b` for the driven conductor at 1 V: the Dirichlet
    /// boundary is grounded, so only driven-conductor neighbours contribute.
    fn right_hand_side(&self, driven: usize) -> Vec<f64> {
        let mut rhs = vec![0.0; self.diagonal.len()];
        for node in 0..self.conductor_of.len() {
            let Some(free) = self.free_index[node] else {
                continue;
            };
            self.for_each_neighbor(node, |neighbor, coefficient| {
                if self.conductor_of[neighbor] == Some(driven) {
                    rhs[free] += coefficient;
                }
            });
        }
        rhs
    }

    /// Full node voltages for one driven conductor.
    fn voltage(&self, driven: usize, solution: &[f64]) -> Vec<f64> {
        let mut voltage = vec![0.0; self.conductor_of.len()];
        for node in 0..voltage.len() {
            if let Some(free) = self.free_index[node] {
                voltage[node] = solution[free];
            } else if self.conductor_of[node] == Some(driven) {
                voltage[node] = 1.0;
            }
        }
        voltage
    }

    /// Net flux into each conductor, per unit length along y.
    fn charges(&self, voltage: &[f64]) -> Vec<f64> {
        self.conductor_nodes
            .iter()
            .map(|nodes| {
                let mut flux = 0.0;
                for &node in nodes {
                    let value = voltage[node];
                    self.for_each_neighbor(node, |neighbor, coefficient| {
                        flux += coefficient * (value - voltage[neighbor]);
                    });
                }
                flux
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permittivity_uses_the_layer_above_an_interface() {
        let layers = [
            DielectricLayer {
                z_bottom: 0,
                z_top: 10,
                relative_permittivity: 4.0,
            },
            DielectricLayer {
                z_bottom: 10,
                z_top: 20,
                relative_permittivity: 2.0,
            },
        ];
        assert_eq!(permittivity_at(&layers, 5.0), 4.0);
        // An interface belongs to the upper layer.
        assert_eq!(permittivity_at(&layers, 10.0), 2.0);
        assert_eq!(permittivity_at(&layers, 15.0), 2.0);
        // Above the stack the top layer continues.
        assert_eq!(permittivity_at(&layers, 25.0), 2.0);
    }

    #[test]
    fn non_contiguous_stacks_are_rejected() {
        let bounds = Rect::new(0, 0, 10, 10).unwrap();
        let layers = [
            DielectricLayer {
                z_bottom: 0,
                z_top: 4,
                relative_permittivity: 1.0,
            },
            DielectricLayer {
                z_bottom: 6,
                z_top: 10,
                relative_permittivity: 1.0,
            },
        ];
        assert!(checked_layers(bounds, &layers).is_err());
    }

    #[test]
    fn capacitance_matrix_helpers_are_consistent() {
        let matrix = CapacitanceMatrix::new(
            vec!["a".to_string(), "b".to_string()],
            vec![vec![3.0, -1.0], vec![-1.0, 2.0]],
        )
        .unwrap();
        assert_eq!(matrix.dimension(), 2);
        assert_eq!(matrix.to_ground(), vec![2.0, 1.0]);
        assert_eq!(matrix.mutual(0, 1), -1.0);
        assert!(matrix.is_symmetric(0.0));
        assert!(matrix.is_positive_definite(0.0));
        let indefinite = CapacitanceMatrix::new(
            vec!["a".to_string(), "b".to_string()],
            vec![vec![1.0, 2.0], vec![2.0, 1.0]],
        )
        .unwrap();
        assert!(!indefinite.is_positive_definite(0.0));
        assert!(CapacitanceMatrix::new(vec!["a".to_string()], vec![]).is_err());
    }
}
