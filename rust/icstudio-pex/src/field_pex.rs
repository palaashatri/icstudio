//! 3D finite-difference (finite-volume) electrostatic capacitance extraction.
//!
//! Conductors are zero-thick rectangular plates at exact z heights inside a
//! layered dielectric stack. The domain is a tensor product of x and y lines
//! (the shared [`Mesh`] mesher over the conductor bounding rectangle) with z
//! lines from the dielectric stack boundaries, a capped per-layer refinement,
//! and every conductor height. All conductor edges and dielectric interfaces
//! are exact grid lines.
//!
//! The solve is the finite-volume form of `div(eps grad V) = 0`: the flux over
//! a face is the face permittivity times its area over the node distance. For
//! each conductor in turn it is held at 1 V while every other conductor, the
//! bottom plane, and the far top plane are grounded (Dirichlet); the four side
//! planes are Neumann (natural), so the domain may hug the conductors. The
//! sparse system is solved with conjugate gradients and a Jacobi
//! preconditioner, with an explicit tolerance and iteration cap.
//!
//! The capacitance matrix is the discrete energy (equivalently charge) inner
//! product `C_ij = eps0 * integral(eps_r grad(phi_i) . grad(phi_j)) dV`, where
//! `phi_i` is the solution with conductor `i` driven. Each edge contributes
//! `coeff * (phi_i[a] - phi_i[b]) * (phi_j[a] - phi_j[b])`, which is the
//! charge-based Maxwell convention: positive diagonal, non-positive
//! off-diagonals, and row sums equal to the capacitance to ground. Only pairs
//! `i <= j` are evaluated and mirrored because the integral is symmetric in
//! `i, j`; the result is then validated for symmetry, a positive diagonal, a
//! positive capacitance to ground, and positive definiteness.
//!
//! Bounded approximations, documented rather than silently assumed:
//!
//! - the first-order finite-volume stencil over axis-aligned boxes: paths and
//!   polygons are reduced to bounding rectangles by the caller's flattening,
//!   and conductors are zero-thick plates;
//! - permittivity is piecewise constant per layer. Faces parallel to the stack
//!   (x and y edges) take the permittivity of the layer containing the edge's
//!   z line; faces normal to the stack (z edges) take the layer containing the
//!   interval midpoint. Every layer boundary is a z line, so no face straddles
//!   two layers and no harmonic averaging is needed; an interface belongs to
//!   the layer above it, like the 2.5D solver. The control volume around an
//!   interface node straddles the boundary, so its lateral faces use the upper
//!   layer's permittivity - a first-order assignment whose error vanishes
//!   under refinement;
//! - the far top plane is grounded at the stack top, so it should be placed
//!   well away from the conductors;
//! - the mesh is capped at [`MAX_FIELD_CELLS`] cells because a 3D
//!   preconditioned solve is far heavier than a 2.5D cross-section.

use std::collections::BTreeSet;

use icstudio_project::Rect;

use crate::PexError;
use crate::electrostatic::{
    CapacitanceMatrix, Conductor, DEFAULT_MAX_ITERATIONS, DEFAULT_TOLERANCE, DielectricLayer, EPS0,
    permittivity_at,
};
use crate::linalg::conjugate_gradient_jacobi;
use crate::mesh::Mesh;

/// Maximum number of cells (hexahedra) in one 3D field mesh.
///
/// The 3D conjugate-gradient solve is far heavier than the 2.5D cross-section,
/// so this cap is tighter than the tensor mesher's [`crate::MAX_CELLS`].
pub const MAX_FIELD_CELLS: usize = 250_000;

/// Maximum number of z intervals refined inside one dielectric layer.
const MAX_LAYER_INTERVALS: usize = 64;

/// Mesh and solver controls for one 3D field extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldOptions {
    /// Target mesh spacing along x, y, and z (mesh units, strictly positive).
    pub spacing: (i64, i64, i64),
    /// Physical size of one mesh unit, in metres.
    pub unit_in_meters: f64,
    /// Relative residual tolerance of every conjugate-gradient solve.
    pub tolerance: f64,
    /// Iteration cap of every conjugate-gradient solve.
    pub max_iterations: usize,
}

impl Default for FieldOptions {
    fn default() -> Self {
        FieldOptions {
            spacing: (1, 1, 1),
            unit_in_meters: 1e-6,
            tolerance: DEFAULT_TOLERANCE,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

/// Result of one 3D field extraction.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldExtraction {
    /// Symmetrised Maxwell capacitance matrix in farads.
    pub capacitance: CapacitanceMatrix,
    /// Number of tensor-mesh nodes.
    pub mesh_nodes: usize,
    /// Number of tensor-mesh cells.
    pub mesh_cells: usize,
    /// Largest conjugate-gradient iteration count over the driven solves.
    pub iterations: usize,
    /// Largest relative residual over the driven solves.
    pub residual: f64,
}

/// Extracts the capacitance matrix of `conductors` in a layered dielectric
/// with the 3D finite-volume field solver.
///
/// `bounds` is the x-y extent of the domain (sides Neumann); the dielectric
/// stack defines the z extent, with the bottom and top planes grounded. Every
/// conductor plate must lie strictly inside the stack and inside `bounds`.
/// See the module documentation for the discretisation and the bounded
/// approximations.
pub fn extract_field(
    bounds: Rect,
    layers: &[DielectricLayer],
    conductors: &[Conductor],
    options: &FieldOptions,
) -> Result<FieldExtraction, PexError> {
    bounds.validate()?;
    if bounds.min_x >= bounds.max_x || bounds.min_y >= bounds.max_y {
        return Err(PexError(format!(
            "field domain [{},{}]..[{},{}] is empty",
            bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y
        )));
    }
    if options.spacing.0 <= 0 || options.spacing.1 <= 0 || options.spacing.2 <= 0 {
        return Err(PexError(format!(
            "mesh spacing must be positive, found {} x {} x {}",
            options.spacing.0, options.spacing.1, options.spacing.2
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
    let stack = checked_stack(layers)?;
    let z_bottom = stack.first().expect("validated non-empty").z_bottom;
    let z_top = stack.last().expect("validated non-empty").z_top;
    if conductors.is_empty() {
        return Err(PexError(
            "field extraction needs at least one conductor".to_string(),
        ));
    }
    let mut names = BTreeSet::new();
    for conductor in conductors {
        conductor.rect.validate()?;
        if !names.insert(conductor.name.clone()) {
            return Err(PexError(format!(
                "duplicate conductor name '{}'",
                conductor.name
            )));
        }
        if conductor.rect.min_x >= conductor.rect.max_x
            || conductor.rect.min_y >= conductor.rect.max_y
        {
            return Err(PexError(format!(
                "conductor '{}' has no area",
                conductor.name
            )));
        }
        if conductor.rect.min_x < bounds.min_x
            || conductor.rect.max_x > bounds.max_x
            || conductor.rect.min_y < bounds.min_y
            || conductor.rect.max_y > bounds.max_y
        {
            return Err(PexError(format!(
                "conductor '{}' rect [{},{}..{},{}] leaves the domain [{},{}..{},{}]",
                conductor.name,
                conductor.rect.min_x,
                conductor.rect.min_y,
                conductor.rect.max_x,
                conductor.rect.max_y,
                bounds.min_x,
                bounds.min_y,
                bounds.max_x,
                bounds.max_y
            )));
        }
        if conductor.z <= z_bottom || conductor.z >= z_top {
            return Err(PexError(format!(
                "conductor '{}' z = {} must be strictly inside the stack ({}, {})",
                conductor.name, conductor.z, z_bottom, z_top
            )));
        }
    }
    // Two plates on the same plane may share grid nodes only when they are
    // disjoint; overlapping (or touching) footprints make the node ownership
    // ambiguous.
    for first in 0..conductors.len() {
        for second in first + 1..conductors.len() {
            if conductors[first].z != conductors[second].z {
                continue;
            }
            let a = conductors[first].rect;
            let b = conductors[second].rect;
            if a.min_x <= b.max_x && b.min_x <= a.max_x && a.min_y <= b.max_y && b.min_y <= a.max_y
            {
                return Err(PexError(format!(
                    "conductors '{}' and '{}' overlap at z = {}",
                    conductors[first].name, conductors[second].name, conductors[first].z
                )));
            }
        }
    }

    let mut mesh = Mesh::uniform(bounds, options.spacing.0, options.spacing.1)?;
    let refine = options.spacing.0.min(options.spacing.1).max(1);
    for conductor in conductors {
        mesh.refine(conductor.rect, refine)?;
    }
    let heights: BTreeSet<i64> = conductors.iter().map(|conductor| conductor.z).collect();
    let zs = z_lines(&stack, options.spacing.2, &heights);
    let system = FieldSystem::new(&mesh, &stack, zs, conductors)?;

    let dimension = conductors.len();
    let mut potentials = Vec::with_capacity(dimension);
    let mut iterations = 0;
    let mut residual = 0.0f64;
    for (driven, conductor) in conductors.iter().enumerate() {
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
                "field solve for conductor '{}' did not converge in {} iterations \
                 (relative residual {})",
                conductor.name, outcome.iterations, outcome.residual
            )));
        }
        iterations = iterations.max(outcome.iterations);
        residual = residual.max(outcome.residual);
        potentials.push(system.voltage(driven, &outcome.solution));
    }

    // C_ij = eps0 * integral(eps_r grad(phi_i) . grad(phi_j)) dV. The pair
    // integral is symmetric in i and j, so only i <= j is evaluated and
    // mirrored; the mean below is then a no-op that documents the convention.
    let mut values = vec![vec![0.0; dimension]; dimension];
    for i in 0..dimension {
        for j in i..dimension {
            let integral = system.energy_integral(&potentials[i], &potentials[j]);
            let value = EPS0 * options.unit_in_meters * integral;
            values[i][j] = value;
            values[j][i] = value;
        }
    }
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
    if !capacitance.is_symmetric(1e-12) {
        return Err(PexError(
            "extracted capacitance matrix is not symmetric".to_string(),
        ));
    }
    for (index, row) in capacitance.values.iter().enumerate() {
        if row[index] <= 0.0 {
            return Err(PexError(format!(
                "conductor '{}' has a non-positive self capacitance",
                capacitance.conductors[index]
            )));
        }
    }
    for (index, ground) in capacitance.to_ground().iter().enumerate() {
        if *ground <= 0.0 {
            return Err(PexError(format!(
                "conductor '{}' has a non-positive capacitance to ground",
                capacitance.conductors[index]
            )));
        }
    }
    if !capacitance.is_positive_definite(0.0) {
        return Err(PexError(
            "extracted capacitance matrix is not positive definite".to_string(),
        ));
    }
    Ok(FieldExtraction {
        capacitance,
        mesh_nodes: system.node_count(),
        mesh_cells: system.cell_count(),
        iterations,
        residual,
    })
}

/// Sorts the stack and checks that it is contiguous with valid permittivities.
fn checked_stack(layers: &[DielectricLayer]) -> Result<Vec<DielectricLayer>, PexError> {
    if layers.is_empty() {
        return Err(PexError(
            "field extraction needs at least one dielectric layer".to_string(),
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

/// Vertical grid lines: every layer boundary, a capped refinement per layer,
/// and every conductor height.
fn z_lines(layers: &[DielectricLayer], spacing: i64, heights: &BTreeSet<i64>) -> Vec<i64> {
    let spacing = spacing.max(1) as f64;
    let mut lines = BTreeSet::new();
    for layer in layers {
        lines.insert(layer.z_bottom);
        lines.insert(layer.z_top);
        let thickness = i128::from(layer.z_top) - i128::from(layer.z_bottom);
        let requested = (thickness as f64 / spacing).ceil();
        let intervals = (requested.max(1.0) as i128).min(MAX_LAYER_INTERVALS as i128);
        for step in 1..intervals {
            lines.insert((i128::from(layer.z_bottom) + thickness * step / intervals) as i64);
        }
    }
    lines.extend(heights.iter().copied());
    lines.into_iter().collect()
}

/// Half-open control-volume extents around each grid line.
fn control_extents(lines: &[i64]) -> Vec<f64> {
    let last = lines.len() - 1;
    (0..lines.len())
        .map(|index| {
            let low = if index == 0 {
                lines[0]
            } else {
                lines[index - 1]
            };
            let high = if index == last {
                lines[last]
            } else {
                lines[index + 1]
            };
            (i128::from(high) - i128::from(low)) as f64 / 2.0
        })
        .collect()
}

/// Reciprocal distance of each interval.
fn inverse_spans(lines: &[i64]) -> Vec<f64> {
    lines
        .windows(2)
        .map(|pair| 1.0 / (i128::from(pair[1]) - i128::from(pair[0])) as f64)
        .collect()
}

/// Finite-volume discretisation of the 3D domain with the free-node system
/// assembled once and a different right-hand side per driven conductor.
struct FieldSystem {
    nx: usize,
    ny: usize,
    nz: usize,
    /// Control-volume extents.
    dx: Vec<f64>,
    dy: Vec<f64>,
    dz: Vec<f64>,
    /// Reciprocal node distances.
    inv_x: Vec<f64>,
    inv_y: Vec<f64>,
    inv_z: Vec<f64>,
    /// Permittivity of each z line, used by x/y edges.
    eps_node: Vec<f64>,
    /// Permittivity of each z interval midpoint, used by z edges.
    eps_face: Vec<f64>,
    /// Conductor owning each node, if any.
    conductor_of: Vec<Option<usize>>,
    /// Free-node index of each node (`None` for Dirichlet nodes).
    free_index: Vec<Option<usize>>,
    /// Main diagonal of the free-node system.
    diagonal: Vec<f64>,
}

impl FieldSystem {
    fn new(
        mesh: &Mesh,
        layers: &[DielectricLayer],
        zs: Vec<i64>,
        conductors: &[Conductor],
    ) -> Result<Self, PexError> {
        let xs = mesh.x_coords().to_vec();
        let ys = mesh.y_coords().to_vec();
        let nx = xs.len();
        let ny = ys.len();
        let nz = zs.len();
        if nx < 2 || ny < 2 || nz < 2 {
            return Err(PexError(
                "3D field mesh needs at least two lines per axis".to_string(),
            ));
        }
        let plane = nx
            .checked_mul(ny)
            .ok_or_else(|| PexError("3D field mesh size overflows".to_string()))?;
        let node_count = plane
            .checked_mul(nz)
            .ok_or_else(|| PexError("3D field mesh size overflows".to_string()))?;
        let cells = (nx - 1) as u128 * (ny - 1) as u128 * (nz - 1) as u128;
        if cells > MAX_FIELD_CELLS as u128 {
            return Err(PexError(format!(
                "3D field mesh has {cells} cells; the cap is {MAX_FIELD_CELLS}"
            )));
        }
        let dx = control_extents(&xs);
        let dy = control_extents(&ys);
        let dz = control_extents(&zs);
        let inv_x = inverse_spans(&xs);
        let inv_y = inverse_spans(&ys);
        let inv_z = inverse_spans(&zs);
        let eps_node: Vec<f64> = zs
            .iter()
            .map(|z| permittivity_at(layers, *z as f64))
            .collect();
        let eps_face: Vec<f64> = (0..nz - 1)
            .map(|k| permittivity_at(layers, (zs[k] as f64 + zs[k + 1] as f64) / 2.0))
            .collect();

        let mut conductor_of: Vec<Option<usize>> = vec![None; node_count];
        for (index, conductor) in conductors.iter().enumerate() {
            let k = zs.iter().position(|z| *z == conductor.z).ok_or_else(|| {
                PexError(format!(
                    "conductor '{}' height {} is not a mesh line",
                    conductor.name, conductor.z
                ))
            })?;
            let mut count = 0;
            for (j, y) in ys.iter().enumerate() {
                if *y < conductor.rect.min_y || *y > conductor.rect.max_y {
                    continue;
                }
                for (i, x) in xs.iter().enumerate() {
                    if *x < conductor.rect.min_x || *x > conductor.rect.max_x {
                        continue;
                    }
                    let node = k * plane + j * nx + i;
                    if let Some(other) = conductor_of[node] {
                        return Err(PexError(format!(
                            "conductors '{}' and '{}' share the node ({}, {}, {})",
                            conductors[other].name, conductor.name, x, y, conductor.z
                        )));
                    }
                    conductor_of[node] = Some(index);
                    count += 1;
                }
            }
            if count == 0 {
                return Err(PexError(format!(
                    "conductor '{}' has no mesh nodes",
                    conductor.name
                )));
            }
        }

        let mut free_index = vec![None; node_count];
        let mut free_count = 0;
        for node in 0..node_count {
            let k = node / plane;
            // The bottom and far top planes are the grounded Dirichlet
            // boundaries; the sides are Neumann and need no nodes.
            if conductor_of[node].is_none() && k != 0 && k + 1 != nz {
                free_index[node] = Some(free_count);
                free_count += 1;
            }
        }
        if free_count == 0 {
            return Err(PexError("3D field domain has no free nodes".to_string()));
        }

        let mut system = FieldSystem {
            nx,
            ny,
            nz,
            dx,
            dy,
            dz,
            inv_x,
            inv_y,
            inv_z,
            eps_node,
            eps_face,
            conductor_of,
            free_index,
            diagonal: Vec::new(),
        };
        let mut diagonal = vec![0.0; free_count];
        system.for_each_edge(|a, b, coefficient| {
            if let Some(free) = system.free_index[a] {
                diagonal[free] += coefficient;
            }
            if let Some(free) = system.free_index[b] {
                diagonal[free] += coefficient;
            }
        });
        system.diagonal = diagonal;
        Ok(system)
    }

    fn node_count(&self) -> usize {
        self.free_index.len()
    }

    fn cell_count(&self) -> usize {
        (self.nx - 1) * (self.ny - 1) * (self.nz - 1)
    }

    /// Permittivity of the face between `i` and `i + 1`: the layer containing
    /// the edge's z line.
    fn x_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.eps_node[k] * self.dy[j] * self.dz[k] * self.inv_x[i]
    }

    /// Permittivity of the face between `j` and `j + 1`: the layer containing
    /// the edge's z line.
    fn y_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.eps_node[k] * self.dx[i] * self.dz[k] * self.inv_y[j]
    }

    /// Permittivity of the face between `k` and `k + 1`: the layer containing
    /// the interval midpoint.
    fn z_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.eps_face[k] * self.dx[i] * self.dy[j] * self.inv_z[k]
    }

    /// Visits every mesh edge once with its finite-volume coefficient.
    fn for_each_edge(&self, mut visit: impl FnMut(usize, usize, f64)) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        let plane = nx * ny;
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    let node = k * plane + j * nx + i;
                    if i + 1 < nx {
                        visit(node, node + 1, self.x_edge(i, j, k));
                    }
                    if j + 1 < ny {
                        visit(node, node + nx, self.y_edge(i, j, k));
                    }
                    if k + 1 < nz {
                        visit(node, node + plane, self.z_edge(i, j, k));
                    }
                }
            }
        }
    }

    /// `A x` for the free-node system.
    fn apply(&self, x: &[f64], out: &mut [f64]) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        let plane = nx * ny;
        for node in 0..self.free_index.len() {
            let Some(free) = self.free_index[node] else {
                continue;
            };
            let k = node / plane;
            let rem = node % plane;
            let j = rem / nx;
            let i = rem % nx;
            let mut value = self.diagonal[free] * x[free];
            if i > 0
                && let Some(other) = self.free_index[node - 1]
            {
                value -= self.x_edge(i - 1, j, k) * x[other];
            }
            if i + 1 < nx
                && let Some(other) = self.free_index[node + 1]
            {
                value -= self.x_edge(i, j, k) * x[other];
            }
            if j > 0
                && let Some(other) = self.free_index[node - nx]
            {
                value -= self.y_edge(i, j - 1, k) * x[other];
            }
            if j + 1 < ny
                && let Some(other) = self.free_index[node + nx]
            {
                value -= self.y_edge(i, j, k) * x[other];
            }
            if k > 0
                && let Some(other) = self.free_index[node - plane]
            {
                value -= self.z_edge(i, j, k - 1) * x[other];
            }
            if k + 1 < nz
                && let Some(other) = self.free_index[node + plane]
            {
                value -= self.z_edge(i, j, k) * x[other];
            }
            out[free] = value;
        }
    }

    /// Right-hand side `b` for the driven conductor at 1 V: every other
    /// Dirichlet node is grounded, so only driven-conductor neighbours
    /// contribute.
    fn right_hand_side(&self, driven: usize) -> Vec<f64> {
        let mut rhs = vec![0.0; self.diagonal.len()];
        self.for_each_edge(|a, b, coefficient| {
            if self.conductor_of[a] == Some(driven)
                && let Some(free) = self.free_index[b]
            {
                rhs[free] += coefficient;
            }
            if self.conductor_of[b] == Some(driven)
                && let Some(free) = self.free_index[a]
            {
                rhs[free] += coefficient;
            }
        });
        rhs
    }

    /// Full node voltages for one driven conductor.
    fn voltage(&self, driven: usize, solution: &[f64]) -> Vec<f64> {
        (0..self.free_index.len())
            .map(|node| match self.free_index[node] {
                Some(free) => solution[free],
                None if self.conductor_of[node] == Some(driven) => 1.0,
                None => 0.0,
            })
            .collect()
    }

    /// `integral(eps_r grad(first) . grad(second)) dV` in mesh units.
    fn energy_integral(&self, first: &[f64], second: &[f64]) -> f64 {
        let mut sum = 0.0;
        self.for_each_edge(|a, b, coefficient| {
            sum += coefficient * (first[a] - first[b]) * (second[a] - second[b]);
        });
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
        Rect::new(min_x, min_y, max_x, max_y).unwrap()
    }

    fn layer(z_bottom: i64, z_top: i64, epsilon: f64) -> DielectricLayer {
        DielectricLayer {
            z_bottom,
            z_top,
            relative_permittivity: epsilon,
        }
    }

    fn conductor(name: &str, rect: Rect, z: i64) -> Conductor {
        Conductor {
            name: name.to_string(),
            rect,
            z,
        }
    }

    fn extract(
        conductors: &[Conductor],
        spacing: (i64, i64, i64),
    ) -> Result<FieldExtraction, PexError> {
        extract_field(
            rect(0, 0, 40, 40),
            &[layer(0, 200, 1.0)],
            conductors,
            &FieldOptions {
                spacing,
                ..FieldOptions::default()
            },
        )
    }

    #[test]
    fn z_lines_include_boundaries_heights_and_refinement() {
        let layers = [layer(0, 20, 2.0), layer(20, 30, 1.0)];
        let heights: BTreeSet<i64> = [15].into_iter().collect();
        let lines = z_lines(&layers, 8, &heights);
        assert_eq!(lines.first(), Some(&0));
        assert_eq!(lines.last(), Some(&30));
        assert!(lines.contains(&20));
        assert!(lines.contains(&15));
        assert!(lines.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn stacks_must_be_contiguous_and_valid() {
        assert!(checked_stack(&[]).is_err());
        assert!(checked_stack(&[layer(0, 10, 1.0)]).is_ok());
        // Gap, overlap, empty layer, invalid permittivity.
        assert!(checked_stack(&[layer(0, 4, 1.0), layer(6, 10, 1.0)]).is_err());
        assert!(checked_stack(&[layer(0, 6, 1.0), layer(4, 10, 1.0)]).is_err());
        assert!(checked_stack(&[layer(5, 5, 1.0)]).is_err());
        assert!(checked_stack(&[layer(0, 5, 0.0)]).is_err());
        assert!(checked_stack(&[layer(0, 5, f64::NAN)]).is_err());
        // Order is irrelevant: the stack is sorted.
        assert!(checked_stack(&[layer(5, 10, 1.0), layer(0, 5, 2.0)]).is_ok());
    }

    #[test]
    fn wire_like_conductors_extract_a_valid_matrix() {
        let conductors = [
            conductor("a", rect(5, 5, 15, 10), 50),
            conductor("b", rect(25, 5, 35, 10), 50),
        ];
        let extraction = extract(&conductors, (4, 4, 4)).unwrap();
        assert_eq!(extraction.capacitance.dimension(), 2);
        assert!(extraction.capacitance.is_symmetric(0.0));
        assert!(extraction.capacitance.is_positive_definite(0.0));
        assert!(extraction.capacitance.mutual(0, 0) > 0.0);
        assert!(extraction.capacitance.mutual(0, 1) < 0.0);
        assert_eq!(
            extraction.capacitance.mutual(0, 1),
            extraction.capacitance.mutual(1, 0)
        );
        assert!(extraction.mesh_nodes > 0);
        assert!(extraction.mesh_cells > 0);
        assert!(extraction.iterations > 0);
        assert!(extraction.residual <= DEFAULT_TOLERANCE);
    }

    #[test]
    fn the_cell_cap_is_enforced() {
        // 200 x 200 lateral cells over 64 z intervals: 2.56M cells, far over
        // the 3D cap, while the tensor mesher's 2D cap is not reached.
        let error = extract_field(
            rect(0, 0, 200, 200),
            &[layer(0, 200, 1.0)],
            &[conductor("plate", rect(0, 0, 200, 200), 100)],
            &FieldOptions {
                spacing: (1, 1, 1),
                ..FieldOptions::default()
            },
        )
        .unwrap_err();
        assert!(error.0.contains("cap"), "{error}");
    }

    #[test]
    fn invalid_conductors_are_rejected() {
        // Empty footprint.
        assert!(extract(&[conductor("a", rect(5, 5, 5, 10), 50)], (4, 4, 4)).is_err());
        // Outside the domain.
        assert!(extract(&[conductor("a", rect(-1, 5, 10, 10), 50)], (4, 4, 4)).is_err());
        // On the grounded boundaries.
        assert!(extract(&[conductor("a", rect(5, 5, 10, 10), 0)], (4, 4, 4)).is_err());
        assert!(extract(&[conductor("a", rect(5, 5, 10, 10), 200)], (4, 4, 4)).is_err());
        // Duplicate names and overlapping coplanar plates.
        assert!(
            extract(
                &[
                    conductor("a", rect(0, 0, 10, 10), 50),
                    conductor("a", rect(20, 0, 30, 10), 60)
                ],
                (4, 4, 4)
            )
            .is_err()
        );
        assert!(
            extract(
                &[
                    conductor("a", rect(0, 0, 10, 10), 50),
                    conductor("b", rect(5, 5, 15, 15), 50)
                ],
                (4, 4, 4)
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_options_are_rejected() {
        let conductors = [conductor("a", rect(5, 5, 10, 10), 50)];
        assert!(extract(&conductors, (0, 4, 4)).is_err());
        assert!(extract(&conductors, (4, -1, 4)).is_err());
        assert!(extract(&conductors, (4, 4, 0)).is_err());
        let layers = [layer(0, 200, 1.0)];
        let options = FieldOptions {
            unit_in_meters: 0.0,
            ..FieldOptions::default()
        };
        assert!(extract_field(rect(0, 0, 40, 40), &layers, &conductors, &options).is_err());
        let options = FieldOptions {
            tolerance: 0.0,
            ..FieldOptions::default()
        };
        assert!(extract_field(rect(0, 0, 40, 40), &layers, &conductors, &options).is_err());
        let options = FieldOptions {
            max_iterations: 0,
            ..FieldOptions::default()
        };
        assert!(extract_field(rect(0, 0, 40, 40), &layers, &conductors, &options).is_err());
    }
}
