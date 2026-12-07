//! Steady and transient heat conduction over the layout plane.
//!
//! The domain is a [`Mesh`] in the layout plane (x-y) times a vertical grid
//! derived from a [`ThermalStack`]. The temperature field `T` solves
//!
//! `div(k grad T) = -q`
//!
//! with a finite-volume discretisation on the tensor grid: a face conductance
//! is `k * face area / node distance`, the bottom plane is a Dirichlet
//! boundary at the ambient temperature, the top plane loses heat by Robin
//! convection (`k dT/dz = h (T_ambient - T)` for the outward normal `+z`), and
//! the side boundaries are Neumann (insulated, the natural boundary).
//!
//! Working with the temperature rise `theta = T - T_ambient` makes both
//! boundaries homogeneous, so only the heat sources appear on the right-hand
//! side. The resulting system is symmetric positive definite and is solved
//! with the shared conjugate-gradient + Jacobi solver.
//!
//! Transient conduction is backward Euler with the lumped capacity matrix
//! (`C = integral rho c_p dV` over each control volume) and one
//! preconditioned conjugate-gradient solve per step, starting from ambient.
//!
//! Bounded approximations, documented rather than silently assumed:
//!
//! - the grid is a tensor product of the mesher's x/y lines and a vertical
//!   grid derived from the stack; accuracy improves with refinement but no
//!   adaptive remeshing is attempted;
//! - material properties are constant per layer (no temperature dependence,
//!   no anisotropy);
//! - a [`HeatSource`] injects its power at one z plane, distributed over the
//!   mesh nodes inside its rectangle by control-volume area (overlapping
//!   sources add);
//! - the transient keeps at most [`MAX_SAMPLED_FIELDS`] sampled temperature
//!   fields (always including the initial and final ones); the per-step
//!   scalars in `times` and `max_temperature` are complete.

use std::collections::BTreeSet;

use icstudio_project::Rect;

use crate::PexError;
use crate::electrostatic::{DEFAULT_MAX_ITERATIONS, DEFAULT_TOLERANCE};
use crate::linalg::conjugate_gradient_jacobi;
use crate::mesh::Mesh;

/// Maximum number of nodes in one thermal grid.
pub const MAX_THERMAL_NODES: usize = 1_000_000;
/// Maximum number of backward-Euler steps in one transient solve.
pub const MAX_TRANSIENT_STEPS: usize = 100_000;
/// Maximum number of sampled transient fields kept in memory.
pub const MAX_SAMPLED_FIELDS: usize = 8;
/// Maximum vertical intervals one stack layer is split into.
const MAX_LAYER_INTERVALS: usize = 64;

/// One homogeneous material layer of the vertical stack.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalLayer {
    /// Lower z coordinate (inclusive), in mesh units.
    pub z_bottom: i64,
    /// Upper z coordinate (exclusive), in mesh units.
    pub z_top: i64,
    /// Thermal conductivity `k` in W/(m K), finite and positive.
    pub conductivity_w_per_mk: f64,
    /// Volumetric heat capacity `rho c_p` in J/(m^3 K), finite and positive.
    pub volumetric_heat_capacity_j_per_m3k: f64,
}

/// The vertical material stack and its boundary conditions.
///
/// Layers are sorted by z at solve time; they must be contiguous and
/// non-overlapping so every height has exactly one material.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalStack {
    /// Material layers, in any order.
    pub layers: Vec<ThermalLayer>,
    /// Temperature of the bottom Dirichlet plane and the top convection sink,
    /// in kelvin (finite and positive).
    pub ambient_temperature: f64,
    /// Heat-transfer coefficient of the top plane in W/(m^2 K), finite and
    /// non-negative (zero insulates the top).
    pub top_convection_w_per_m2k: f64,
}

impl ThermalStack {
    /// Validates and constructs a stack.
    pub fn new(
        layers: Vec<ThermalLayer>,
        ambient_temperature: f64,
        top_convection_w_per_m2k: f64,
    ) -> Result<Self, PexError> {
        let stack = ThermalStack {
            layers,
            ambient_temperature,
            top_convection_w_per_m2k,
        };
        stack.validate()?;
        Ok(stack)
    }

    /// Checks that the layers are contiguous and non-overlapping with
    /// positive conductivity and capacity, and that the ambient temperature
    /// is positive and the convection non-negative.
    pub fn validate(&self) -> Result<(), PexError> {
        if self.layers.is_empty() {
            return Err(PexError(
                "thermal stack needs at least one layer".to_string(),
            ));
        }
        for layer in &self.layers {
            if layer.z_bottom >= layer.z_top {
                return Err(PexError(format!(
                    "thermal layer [{}, {}] is empty",
                    layer.z_bottom, layer.z_top
                )));
            }
            if !layer.conductivity_w_per_mk.is_finite() || layer.conductivity_w_per_mk <= 0.0 {
                return Err(PexError(format!(
                    "thermal layer [{}, {}] has invalid conductivity {}, expected finite and positive",
                    layer.z_bottom, layer.z_top, layer.conductivity_w_per_mk
                )));
            }
            if !layer.volumetric_heat_capacity_j_per_m3k.is_finite()
                || layer.volumetric_heat_capacity_j_per_m3k <= 0.0
            {
                return Err(PexError(format!(
                    "thermal layer [{}, {}] has invalid volumetric heat capacity {}",
                    layer.z_bottom, layer.z_top, layer.volumetric_heat_capacity_j_per_m3k
                )));
            }
        }
        if !self.ambient_temperature.is_finite() || self.ambient_temperature <= 0.0 {
            return Err(PexError(format!(
                "ambient temperature must be finite and positive, found {}",
                self.ambient_temperature
            )));
        }
        if !self.top_convection_w_per_m2k.is_finite() || self.top_convection_w_per_m2k < 0.0 {
            return Err(PexError(format!(
                "top convection must be finite and non-negative, found {}",
                self.top_convection_w_per_m2k
            )));
        }
        let mut sorted = self.layers.clone();
        sorted.sort_by_key(|layer| (layer.z_bottom, layer.z_top));
        for pair in sorted.windows(2) {
            if pair[1].z_bottom < pair[0].z_top {
                return Err(PexError(format!(
                    "thermal layers overlap at z = {}",
                    pair[1].z_bottom
                )));
            }
            if pair[1].z_bottom > pair[0].z_top {
                return Err(PexError(format!(
                    "thermal layers are not contiguous at z = {}",
                    pair[0].z_top
                )));
            }
        }
        Ok(())
    }

    /// Lowest z coordinate of the stack.
    pub fn z_bottom(&self) -> i64 {
        self.layers
            .iter()
            .map(|layer| layer.z_bottom)
            .min()
            .unwrap_or(0)
    }

    /// Highest z coordinate of the stack.
    pub fn z_top(&self) -> i64 {
        self.layers
            .iter()
            .map(|layer| layer.z_top)
            .max()
            .unwrap_or(0)
    }
}

/// One planar heat source: a rectangle at one z height dissipating `power_w`.
#[derive(Debug, Clone, PartialEq)]
pub struct HeatSource {
    /// Footprint in the layout plane (mesh units), positive area.
    pub rect: Rect,
    /// Height of the source plane, a mesh line inside the stack.
    pub z: i64,
    /// Dissipated power in watts, finite and non-negative.
    pub power_w: f64,
}

impl HeatSource {
    /// Validates and constructs a heat source.
    pub fn new(rect: Rect, z: i64, power_w: f64) -> Result<Self, PexError> {
        let source = HeatSource { rect, z, power_w };
        source.validate()?;
        Ok(source)
    }

    /// Checks the rectangle has positive area and the power is finite and
    /// non-negative.
    pub fn validate(&self) -> Result<(), PexError> {
        self.rect.validate()?;
        if self.rect.min_x >= self.rect.max_x || self.rect.min_y >= self.rect.max_y {
            return Err(PexError(format!(
                "heat source {} has no area",
                rect_text(self.rect)
            )));
        }
        if !self.power_w.is_finite() || self.power_w < 0.0 {
            return Err(PexError(format!(
                "heat source power must be finite and non-negative, found {}",
                self.power_w
            )));
        }
        Ok(())
    }
}

/// Mesh and solver controls for one thermal solve.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalSolver {
    /// Initial mesh spacing in x and y (mesh units, strictly positive); the
    /// y spacing also sets the vertical refinement of each stack layer.
    pub spacing: (i64, i64),
    /// Physical size of one mesh unit, in metres.
    pub unit_in_meters: f64,
    /// Relative residual tolerance of every conjugate-gradient solve.
    pub tolerance: f64,
    /// Iteration cap of every conjugate-gradient solve.
    pub max_iterations: usize,
}

impl Default for ThermalSolver {
    fn default() -> Self {
        ThermalSolver {
            spacing: (1, 1),
            unit_in_meters: 1e-6,
            tolerance: DEFAULT_TOLERANCE,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

/// Tensor thermal grid: sorted unique x, y, and z lines in mesh units.
///
/// Node `(i, j, k)` has the flat index `(k * ny + j) * nx + i`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalGrid {
    /// Sorted unique x lines.
    pub xs: Vec<i64>,
    /// Sorted unique y lines.
    pub ys: Vec<i64>,
    /// Sorted unique z lines.
    pub zs: Vec<i64>,
}

impl ThermalGrid {
    /// Number of x lines.
    pub fn nx(&self) -> usize {
        self.xs.len()
    }

    /// Number of y lines.
    pub fn ny(&self) -> usize {
        self.ys.len()
    }

    /// Number of z lines.
    pub fn nz(&self) -> usize {
        self.zs.len()
    }

    /// Total number of nodes.
    pub fn nodes(&self) -> usize {
        self.nx() * self.ny() * self.nz()
    }

    /// Flat index of node `(i, j, k)`.
    pub fn index(&self, i: usize, j: usize, k: usize) -> usize {
        (k * self.ny() + j) * self.nx() + i
    }

    /// Stable JSON rendering.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"xs\":[{}],\"ys\":[{}],\"zs\":[{}]}}",
            integers(&self.xs),
            integers(&self.ys),
            integers(&self.zs)
        )
    }
}

/// Result of one steady thermal solve.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalResult {
    /// Temperature at every node in kelvin (node order of [`ThermalGrid`]).
    pub temperatures: Vec<f64>,
    /// The grid the field lives on.
    pub grid: ThermalGrid,
    /// Hottest node temperature in kelvin.
    pub max_temperature: f64,
    /// Coldest node temperature in kelvin.
    pub min_temperature: f64,
    /// `max_temperature - ambient`, in kelvin.
    pub max_rise: f64,
    /// Conjugate-gradient iterations of the solve.
    pub iterations: usize,
    /// Relative residual of the solve.
    pub residual: f64,
}

impl ThermalResult {
    /// Stable JSON rendering of the full result.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"mode\":\"steady\",\"maxTemperature\":{},\"minTemperature\":{},\
\"maxRise\":{},\"iterations\":{},\"residual\":{},\"grid\":{},\"temperatures\":[{}]}}",
            self.max_temperature,
            self.min_temperature,
            self.max_rise,
            self.iterations,
            self.residual,
            self.grid.to_json(),
            numbers(&self.temperatures)
        )
    }
}

/// Result of one transient thermal solve.
#[derive(Debug, Clone, PartialEq)]
pub struct TransientThermalResult {
    /// Time of every step in seconds, starting at zero.
    pub times: Vec<f64>,
    /// Hottest node temperature at every step, in kelvin.
    pub max_temperature: Vec<f64>,
    /// Sampled temperature fields (at most [`MAX_SAMPLED_FIELDS`]).
    pub fields: Vec<Vec<f64>>,
    /// Time of each sampled field.
    pub field_times: Vec<f64>,
    /// Conjugate-gradient iterations of every step.
    pub iterations_per_step: Vec<usize>,
    /// Largest relative residual over the steps.
    pub max_residual: f64,
    /// The grid the fields live on.
    pub grid: ThermalGrid,
}

impl TransientThermalResult {
    /// Stable JSON rendering of the full result.
    pub fn to_json(&self) -> String {
        let fields = self
            .fields
            .iter()
            .map(|field| format!("[{}]", numbers(field)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"mode\":\"transient\",\"times\":[{}],\"maxTemperature\":[{}],\
\"fieldTimes\":[{}],\"fields\":[{}],\"iterationsPerStep\":[{}],\"maxResidual\":{},\"grid\":{}}}",
            numbers(&self.times),
            numbers(&self.max_temperature),
            numbers(&self.field_times),
            fields,
            self.iterations_per_step
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(","),
            self.max_residual,
            self.grid.to_json()
        )
    }
}

impl ThermalSolver {
    /// Steady conduction: `div(k grad T) = -q` with the stack boundaries.
    pub fn steady(
        &self,
        stack: &ThermalStack,
        sources: &[HeatSource],
    ) -> Result<ThermalResult, PexError> {
        let system = ThermalSystem::assemble(stack, sources, self)?;
        let rhs = system.source_vector(sources)?;
        let outcome = conjugate_gradient_jacobi(
            |x, out| system.apply(&[], x, out),
            &system.diagonal,
            &rhs,
            self.tolerance,
            self.max_iterations,
        )
        .map_err(PexError)?;
        if !outcome.converged {
            return Err(PexError(format!(
                "thermal solve did not converge in {} iterations (relative residual {})",
                outcome.iterations, outcome.residual
            )));
        }
        let temperatures = system.temperatures(&outcome.solution);
        let max_temperature = temperatures
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let min_temperature = temperatures.iter().copied().fold(f64::INFINITY, f64::min);
        Ok(ThermalResult {
            temperatures,
            grid: system.grid.clone(),
            max_temperature,
            min_temperature,
            max_rise: max_temperature - stack.ambient_temperature,
            iterations: outcome.iterations,
            residual: outcome.residual,
        })
    }

    /// Transient conduction by backward Euler from ambient, one
    /// preconditioned conjugate-gradient solve per step.
    ///
    /// The step count is `ceil(stop_time / time_step)` (capped at
    /// [`MAX_TRANSIENT_STEPS`]) and the steps are spread evenly so the last
    /// time is exactly `stop_time`.
    pub fn transient(
        &self,
        stack: &ThermalStack,
        sources: &[HeatSource],
        time_step: f64,
        stop_time: f64,
    ) -> Result<TransientThermalResult, PexError> {
        if !time_step.is_finite() || time_step <= 0.0 {
            return Err(PexError(format!(
                "time step must be finite and positive, found {time_step}"
            )));
        }
        if !stop_time.is_finite() || stop_time <= 0.0 {
            return Err(PexError(format!(
                "stop time must be finite and positive, found {stop_time}"
            )));
        }
        let requested = (stop_time / time_step).ceil();
        if !requested.is_finite() || requested > MAX_TRANSIENT_STEPS as f64 {
            return Err(PexError(format!(
                "transient solve needs {requested} steps; the cap is {MAX_TRANSIENT_STEPS}"
            )));
        }
        let steps = (requested as usize).max(1);
        let system = ThermalSystem::assemble(stack, sources, self)?;
        let source = system.source_vector(sources)?;
        let delta_time = stop_time / steps as f64;
        let capacity_over_dt: Vec<f64> = system
            .capacity_free
            .iter()
            .map(|capacity| capacity / delta_time)
            .collect();
        let diagonal: Vec<f64> = system
            .diagonal
            .iter()
            .zip(&capacity_over_dt)
            .map(|(diagonal, capacity)| diagonal + capacity)
            .collect();

        let field_indices: BTreeSet<usize> = sample_indices(steps + 1, MAX_SAMPLED_FIELDS)
            .into_iter()
            .collect();
        let mut field = vec![0.0; system.free_count];
        let mut times = Vec::with_capacity(steps + 1);
        let mut maxima = Vec::with_capacity(steps + 1);
        let mut fields = Vec::new();
        let mut field_times = Vec::new();
        let mut iterations_per_step = Vec::with_capacity(steps);
        let mut max_residual = 0.0f64;
        times.push(0.0);
        maxima.push(stack.ambient_temperature);
        if field_indices.contains(&0) {
            fields.push(system.temperatures(&field));
            field_times.push(0.0);
        }
        for step in 1..=steps {
            let rhs: Vec<f64> = capacity_over_dt
                .iter()
                .zip(&field)
                .zip(&source)
                .map(|((capacity, previous), source)| capacity * previous + source)
                .collect();
            let outcome = conjugate_gradient_jacobi(
                |x, out| system.apply(&capacity_over_dt, x, out),
                &diagonal,
                &rhs,
                self.tolerance,
                self.max_iterations,
            )
            .map_err(PexError)?;
            if !outcome.converged {
                return Err(PexError(format!(
                    "transient thermal step {step} did not converge in {} iterations \
                     (relative residual {})",
                    outcome.iterations, outcome.residual
                )));
            }
            field = outcome.solution;
            iterations_per_step.push(outcome.iterations);
            max_residual = max_residual.max(outcome.residual);
            let time = step as f64 * delta_time;
            times.push(time);
            let rise = field.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            maxima.push(stack.ambient_temperature + rise);
            if field_indices.contains(&step) {
                fields.push(system.temperatures(&field));
                field_times.push(time);
            }
        }
        Ok(TransientThermalResult {
            times,
            max_temperature: maxima,
            fields,
            field_times,
            iterations_per_step,
            max_residual,
            grid: system.grid,
        })
    }
}

/// Finite-volume discretisation of `div(k grad T) = -q` on the tensor grid.
struct ThermalSystem {
    grid: ThermalGrid,
    nx: usize,
    ny: usize,
    nz: usize,
    /// Control-volume extents.
    dx: Vec<f64>,
    dy: Vec<f64>,
    dz: Vec<f64>,
    /// Reciprocal node distances of each interval.
    inv_x: Vec<f64>,
    inv_y: Vec<f64>,
    inv_z: Vec<f64>,
    /// Conductivity of each z line (an interface belongs to the layer above).
    k_node: Vec<f64>,
    /// Conductivity at the midpoint of each z interval.
    kz_face: Vec<f64>,
    /// Physical size of one mesh unit, in metres.
    unit_in_meters: f64,
    /// Ambient temperature in kelvin.
    ambient: f64,
    /// Lumped heat capacity of every node in J/K.
    capacity_free: Vec<f64>,
    /// Free-node index of each node (`None` for bottom Dirichlet nodes).
    free_index: Vec<Option<usize>>,
    free_count: usize,
    /// Main diagonal of the free-node conductance system (with convection).
    diagonal: Vec<f64>,
    /// Convective conductance added to the top nodes, in W/K.
    robin: Vec<f64>,
}

impl ThermalSystem {
    fn assemble(
        stack: &ThermalStack,
        sources: &[HeatSource],
        options: &ThermalSolver,
    ) -> Result<Self, PexError> {
        stack.validate()?;
        if sources.is_empty() {
            return Err(PexError(
                "thermal solve needs at least one heat source".to_string(),
            ));
        }
        if options.spacing.0 <= 0 || options.spacing.1 <= 0 {
            return Err(PexError(format!(
                "mesh spacing must be positive, found {} x {}",
                options.spacing.0, options.spacing.1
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
        let mut layers = stack.layers.clone();
        layers.sort_by_key(|layer| (layer.z_bottom, layer.z_top));
        let z_bottom = layers.first().expect("validated non-empty").z_bottom;
        let z_top = layers.last().expect("validated non-empty").z_top;

        let mut heights = BTreeSet::new();
        let mut min_x = i64::MAX;
        let mut min_y = i64::MAX;
        let mut max_x = i64::MIN;
        let mut max_y = i64::MIN;
        for source in sources {
            source.validate()?;
            if source.z <= z_bottom || source.z > z_top {
                return Err(PexError(format!(
                    "heat source z = {} must be inside the stack ({}, {}]",
                    source.z, z_bottom, z_top
                )));
            }
            heights.insert(source.z);
            min_x = min_x.min(source.rect.min_x);
            min_y = min_y.min(source.rect.min_y);
            max_x = max_x.max(source.rect.max_x);
            max_y = max_y.max(source.rect.max_y);
        }
        let bounds = Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        };
        if bounds.min_x >= bounds.max_x || bounds.min_y >= bounds.max_y {
            return Err(PexError("heat sources span an empty area".to_string()));
        }

        let mut mesh = Mesh::uniform(bounds, options.spacing.0, options.spacing.1)?;
        let refine_spacing = options.spacing.0.min(options.spacing.1).max(1);
        for source in sources {
            mesh.refine(source.rect, refine_spacing)?;
        }
        let xs = mesh.x_coords().to_vec();
        let ys = mesh.y_coords().to_vec();
        let zs = z_lines(&layers, options.spacing.1, &heights);
        let nx = xs.len();
        let ny = ys.len();
        let nz = zs.len();
        let node_count = nx
            .checked_mul(ny)
            .and_then(|count| count.checked_mul(nz))
            .ok_or_else(|| PexError("thermal grid size overflows".to_string()))?;
        if node_count > MAX_THERMAL_NODES {
            return Err(PexError(format!(
                "thermal grid has {node_count} nodes; the cap is {MAX_THERMAL_NODES}"
            )));
        }
        if nz < 2 {
            return Err(PexError(
                "thermal grid needs at least two z lines".to_string(),
            ));
        }

        let dx = control_extents(&xs);
        let dy = control_extents(&ys);
        let dz = control_extents(&zs);
        let inv_x = inverse_spans(&xs);
        let inv_y = inverse_spans(&ys);
        let inv_z = inverse_spans(&zs);
        let k_node: Vec<f64> = zs.iter().map(|z| layer_at(&layers, *z as f64)).collect();
        let kz_face: Vec<f64> = (0..nz - 1)
            .map(|k| layer_at(&layers, (zs[k] as f64 + zs[k + 1] as f64) / 2.0))
            .collect();

        let mut free_index = vec![None; node_count];
        let mut free_count = 0;
        for (node, entry) in free_index.iter_mut().enumerate() {
            // The bottom plane is the Dirichlet boundary at ambient.
            if node / (nx * ny) != 0 {
                *entry = Some(free_count);
                free_count += 1;
            }
        }
        if free_count == 0 {
            return Err(PexError("thermal grid has no free nodes".to_string()));
        }

        let unit = options.unit_in_meters;
        let mut robin = vec![0.0; node_count];
        if stack.top_convection_w_per_m2k > 0.0 {
            let top = (nz - 1) * nx * ny;
            for j in 0..ny {
                for i in 0..nx {
                    robin[top + j * nx + i] =
                        stack.top_convection_w_per_m2k * unit * unit * dx[i] * dy[j];
                }
            }
        }

        let mut capacity_free = vec![0.0; free_count];
        for (node, entry) in free_index.iter().enumerate() {
            let k = node / (nx * ny);
            let rem = node % (nx * ny);
            let j = rem / nx;
            let i = rem % nx;
            let lo = if k == 0 {
                zs[0] as f64
            } else {
                (zs[k - 1] as f64 + zs[k] as f64) / 2.0
            };
            let hi = if k + 1 == nz {
                zs[nz - 1] as f64
            } else {
                (zs[k] as f64 + zs[k + 1] as f64) / 2.0
            };
            let mut integral = 0.0;
            for layer in &layers {
                let overlap = hi.min(layer.z_top as f64) - lo.max(layer.z_bottom as f64);
                if overlap > 0.0 {
                    integral += overlap * layer.volumetric_heat_capacity_j_per_m3k;
                }
            }
            let value = integral * dx[i] * dy[j] * unit * unit * unit;
            if let Some(free) = entry {
                capacity_free[*free] = value;
            }
        }

        let mut system = ThermalSystem {
            grid: ThermalGrid { xs, ys, zs },
            nx,
            ny,
            nz,
            dx,
            dy,
            dz,
            inv_x,
            inv_y,
            inv_z,
            k_node,
            kz_face,
            unit_in_meters: unit,
            ambient: stack.ambient_temperature,
            capacity_free,
            free_index,
            free_count,
            diagonal: Vec::new(),
            robin,
        };
        let mut diagonal = vec![0.0; free_count];
        for node in 0..node_count {
            let Some(free) = system.free_index[node] else {
                continue;
            };
            let k = node / (nx * ny);
            let rem = node % (nx * ny);
            let j = rem / nx;
            let i = rem % nx;
            let mut value = system.robin[node];
            if i > 0 {
                value += system.x_edge(i - 1, j, k);
            }
            if i + 1 < nx {
                value += system.x_edge(i, j, k);
            }
            if j > 0 {
                value += system.y_edge(i, j - 1, k);
            }
            if j + 1 < ny {
                value += system.y_edge(i, j, k);
            }
            if k > 0 {
                value += system.z_edge(i, j, k - 1);
            }
            if k + 1 < nz {
                value += system.z_edge(i, j, k);
            }
            diagonal[free] = value;
        }
        system.diagonal = diagonal;
        Ok(system)
    }

    /// Conductance in W/K of the x edge between `i` and `i + 1`.
    fn x_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.k_node[k] * self.unit_in_meters * self.dy[j] * self.dz[k] * self.inv_x[i]
    }

    /// Conductance in W/K of the y edge between `j` and `j + 1`.
    fn y_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.k_node[k] * self.unit_in_meters * self.dx[i] * self.dz[k] * self.inv_y[j]
    }

    /// Conductance in W/K of the z edge between `k` and `k + 1`.
    fn z_edge(&self, i: usize, j: usize, k: usize) -> f64 {
        self.kz_face[k] * self.unit_in_meters * self.dx[i] * self.dy[j] * self.inv_z[k]
    }

    /// `A x` for the free-node system, with `extra_diagonal` (per free node)
    /// added to the diagonal (the lumped capacity over the time step).
    fn apply(&self, extra_diagonal: &[f64], x: &[f64], out: &mut [f64]) {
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
            let extra = extra_diagonal.get(free).copied().unwrap_or(0.0);
            let mut value = (self.diagonal[free] + extra) * x[free];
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

    /// Right-hand side of the rise system: the source power in W.
    fn source_vector(&self, sources: &[HeatSource]) -> Result<Vec<f64>, PexError> {
        let nx = self.nx;
        let ny = self.ny;
        let mut rhs = vec![0.0; self.free_count];
        for source in sources {
            let k = self
                .grid
                .zs
                .iter()
                .position(|z| *z == source.z)
                .ok_or_else(|| {
                    PexError(format!("heat source z = {} is not a grid line", source.z))
                })?;
            let columns: Vec<usize> = (0..nx)
                .filter(|i| {
                    self.grid.xs[*i] >= source.rect.min_x && self.grid.xs[*i] <= source.rect.max_x
                })
                .collect();
            let rows: Vec<usize> = (0..ny)
                .filter(|j| {
                    self.grid.ys[*j] >= source.rect.min_y && self.grid.ys[*j] <= source.rect.max_y
                })
                .collect();
            let total: f64 = columns.iter().map(|i| self.dx[*i]).sum::<f64>()
                * rows.iter().map(|j| self.dy[*j]).sum::<f64>();
            if total <= 0.0 {
                return Err(PexError(format!(
                    "heat source {} covers no mesh nodes",
                    rect_text(source.rect)
                )));
            }
            for &i in &columns {
                for &j in &rows {
                    let node = k * nx * ny + j * nx + i;
                    if let Some(free) = self.free_index[node] {
                        rhs[free] += source.power_w * self.dx[i] * self.dy[j] / total;
                    }
                }
            }
        }
        Ok(rhs)
    }

    /// Full node temperatures from a free-node rise solution.
    fn temperatures(&self, solution: &[f64]) -> Vec<f64> {
        self.free_index
            .iter()
            .map(|entry| {
                self.ambient + entry.map_or(0.0, |free| solution.get(free).copied().unwrap_or(0.0))
            })
            .collect()
    }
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

/// Vertical grid lines: every layer boundary, a capped refinement per layer,
/// and every source height.
fn z_lines(layers: &[ThermalLayer], spacing: i64, heights: &BTreeSet<i64>) -> Vec<i64> {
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

/// Thermal conductivity at a height; an interface belongs to the layer above.
fn layer_at(layers: &[ThermalLayer], z: f64) -> f64 {
    for layer in layers {
        if z >= layer.z_bottom as f64 && z < layer.z_top as f64 {
            return layer.conductivity_w_per_mk;
        }
    }
    layers
        .last()
        .map(|layer| layer.conductivity_w_per_mk)
        .unwrap_or(1.0)
}

/// Uniform-stride sample indices: the first and last index are always
/// included and at most `maximum` indices are returned.
fn sample_indices(len: usize, maximum: usize) -> Vec<usize> {
    if len == 0 || maximum == 0 {
        return Vec::new();
    }
    if len <= maximum {
        return (0..len).collect();
    }
    if maximum == 1 {
        return vec![0];
    }
    (0..maximum)
        .map(|k| ((k * (len - 1)) as f64 / (maximum - 1) as f64).round() as usize)
        .collect()
}

fn rect_text(rect: Rect) -> String {
    format!(
        "[{},{}..{},{}]",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}

fn numbers(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| format!("{value}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn integers(values: &[i64]) -> String {
    values
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
        Rect::new(min_x, min_y, max_x, max_y).unwrap()
    }

    fn layer(z_bottom: i64, z_top: i64, k: f64, capacity: f64) -> ThermalLayer {
        ThermalLayer {
            z_bottom,
            z_top,
            conductivity_w_per_mk: k,
            volumetric_heat_capacity_j_per_m3k: capacity,
        }
    }

    #[test]
    fn stacks_must_be_contiguous_and_valid() {
        assert!(ThermalStack::new(Vec::new(), 300.0, 0.0).is_err());
        assert!(ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], 300.0, 0.0).is_ok());
        // Overlap.
        assert!(
            ThermalStack::new(
                vec![layer(0, 10, 1.0, 1.0), layer(5, 20, 1.0, 1.0)],
                300.0,
                0.0
            )
            .is_err()
        );
        // Gap.
        assert!(
            ThermalStack::new(
                vec![layer(0, 10, 1.0, 1.0), layer(11, 20, 1.0, 1.0)],
                300.0,
                0.0
            )
            .is_err()
        );
        // Empty layer, bad conductivity, bad capacity, bad ambient, bad h.
        assert!(ThermalStack::new(vec![layer(5, 5, 1.0, 1.0)], 300.0, 0.0).is_err());
        assert!(ThermalStack::new(vec![layer(0, 5, 0.0, 1.0)], 300.0, 0.0).is_err());
        assert!(ThermalStack::new(vec![layer(0, 5, 1.0, -1.0)], 300.0, 0.0).is_err());
        assert!(ThermalStack::new(vec![layer(0, 5, 1.0, 1.0)], f64::NAN, 0.0).is_err());
        assert!(ThermalStack::new(vec![layer(0, 5, 1.0, 1.0)], 300.0, -1.0).is_err());
        // Order is irrelevant: the solver sorts the layers.
        let stack = ThermalStack::new(
            vec![layer(10, 20, 2.0, 1.0), layer(0, 10, 1.0, 1.0)],
            300.0,
            0.0,
        )
        .unwrap();
        assert_eq!(stack.z_bottom(), 0);
        assert_eq!(stack.z_top(), 20);
    }

    #[test]
    fn heat_sources_reject_bad_power_and_area() {
        assert!(HeatSource::new(rect(0, 0, 10, 10), 5, 1.0).is_ok());
        assert!(HeatSource::new(rect(0, 0, 10, 10), 5, 0.0).is_ok());
        assert!(HeatSource::new(rect(0, 0, 10, 10), 5, -1.0).is_err());
        assert!(HeatSource::new(rect(0, 0, 10, 10), 5, f64::NAN).is_err());
        assert!(HeatSource::new(rect(0, 0, 10, 10), 5, f64::INFINITY).is_err());
        assert!(HeatSource::new(rect(0, 0, 0, 10), 5, 1.0).is_err());
        assert!(HeatSource::new(rect(0, 0, 10, 0), 5, 1.0).is_err());
    }

    #[test]
    fn sources_must_sit_inside_the_stack() {
        let stack = ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], 300.0, 0.0).unwrap();
        let solver = ThermalSolver::default();
        let source = HeatSource::new(rect(0, 0, 5, 5), 5, 1.0).unwrap();
        assert!(solver.steady(&stack, &[source]).is_ok());
        for z in [0, 11, -1] {
            let source = HeatSource::new(rect(0, 0, 5, 5), z, 1.0).unwrap();
            assert!(solver.steady(&stack, &[source]).is_err(), "z = {z}");
        }
        assert!(solver.steady(&stack, &[]).is_err());
    }

    #[test]
    fn control_extents_tile_the_span() {
        let lines = [0, 2, 5, 9];
        let extents = control_extents(&lines);
        assert_eq!(extents, vec![1.0, 2.5, 3.5, 2.0]);
        assert!((extents.iter().sum::<f64>() - 9.0).abs() < 1e-12);
    }

    #[test]
    fn sampling_keeps_the_endpoints_and_the_cap() {
        assert_eq!(sample_indices(0, 4), Vec::<usize>::new());
        assert_eq!(sample_indices(3, 4), vec![0, 1, 2]);
        assert_eq!(sample_indices(100, 4), vec![0, 33, 66, 99]);
        assert_eq!(sample_indices(100, 1), vec![0]);
        let sampled = sample_indices(37, 16);
        assert_eq!(sampled.len(), 16);
        assert_eq!(sampled.first(), Some(&0));
        assert_eq!(sampled.last(), Some(&36));
        assert!(sampled.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn grid_index_order_is_z_major() {
        let grid = ThermalGrid {
            xs: vec![0, 1],
            ys: vec![0, 1, 2],
            zs: vec![0, 3],
        };
        assert_eq!(grid.nodes(), 12);
        assert_eq!(grid.index(0, 0, 0), 0);
        assert_eq!(grid.index(1, 0, 0), 1);
        assert_eq!(grid.index(0, 1, 0), 2);
        assert_eq!(grid.index(0, 0, 1), 6);
        assert_eq!(grid.index(1, 2, 1), 11);
    }

    #[test]
    fn transient_parameters_are_validated() {
        let stack = ThermalStack::new(vec![layer(0, 10, 1.0, 1.0)], 300.0, 0.0).unwrap();
        let source = HeatSource::new(rect(0, 0, 5, 5), 5, 1.0).unwrap();
        let solver = ThermalSolver::default();
        assert!(
            solver
                .transient(&stack, std::slice::from_ref(&source), 0.0, 1.0)
                .is_err()
        );
        assert!(
            solver
                .transient(&stack, std::slice::from_ref(&source), 1.0, 0.0)
                .is_err()
        );
        assert!(solver.transient(&stack, &[source], 1e-9, 1.0).is_err());
    }
}
