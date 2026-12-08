//! 3D Yee-grid finite-difference time-domain (FDTD) reference solver.
//!
//! The domain is a uniform box of `nx x ny x nz` cubic cells of side `h`
//! (metres). All six field components live on the standard staggered Yee grid:
//!
//! - `Ex` at `((i+1/2)h, j h, k h)`, `Ey` at `(i h, (j+1/2)h, k h)`, `Ez` at
//!   `(i h, j h, (k+1/2)h)`,
//! - `Hx` at `(i h, (j+1/2)h, (k+1/2)h)`, `Hy` at `((i+1/2)h, j h, (k+1/2)h)`,
//!   `Hz` at `((i+1/2)h, (j+1/2)h, k h)`.
//!
//! # Time step and update ordering
//!
//! The 3D Courant limit for cubic cells is `dt_max = h / (c0 sqrt(3))`; the
//! solver runs at `dt = S dt_max` with the Courant factor `S` in `(0, 1]`
//! (default [`DEFAULT_COURANT`] = 0.5). One step is the usual leapfrog pair:
//!
//! 1. update every `H` from the current `E` (Faraday's law),
//! 2. update every `E` from the new `H` (Ampere's law, with the loss term),
//! 3. apply the soft source to one `E` component,
//! 4. record the probes.
//!
//! `E` and `H` are therefore half a time step apart. The `E` update uses the
//! averaged-loss coefficients `Ca = (1 - s)/(1 + s)`,
//! `Cb = dt / (eps h (1 + s))` with `s = sigma dt / (2 eps)`, and the `H`
//! update uses `dt / (mu h)`; `eps = eps0 eps_r` and `mu = mu0 mu_r` are taken
//! per cell.
//!
//! # Boundaries
//!
//! Each axis is [`Boundary::Pec`] (default) or [`Boundary::Periodic`]. On a
//! PEC face the tangential `E` is pinned to zero (the classic perfect
//! conductor condition); on a periodic axis the fields wrap around. A closed
//! PEC box has no TEM mode, so the 1D and interface validation tests use
//! periodic transverse boundaries (the standard 1D FDTD setup) while the
//! waveguide and cavity tests use PEC on every face.
//!
//! # Materials
//!
//! Relative permittivity, relative permeability, and conductivity are stored
//! per cell ([`Em3dMaterial`], vacuum by default). Each `E`/`H` component is
//! assigned the material of the cell that contains it (the staggered
//! component sits half a cell from the node, so indices on the far face clamp
//! to the last cell): a first-order sampling whose error vanishes under
//! refinement. The CFL bound above uses the vacuum speed of light; materials
//! with `eps_r >= 1` and `mu_r >= 1` only tighten it, so the bound remains
//! conservative.
//!
//! # Sources, probes, and post-processing
//!
//! A soft point source adds a Gaussian pulse
//! `A exp(-((t - t0)/tau)^2)` with `tau = 1/(2 f)` and `t0 = 4 tau` to one `E`
//! component ([`Em3dSource`]). A probe records the six Yee components of its
//! cell every step ([`ProbeSeries`]); the components are half a cell apart, a
//! first-order point sampling.
//!
//! [`dft`] computes unnormalised one-sided DFT bins (ratios cancel the
//! normalisation). [`wave_impedance`] evaluates
//!
//! `Z(f) = -E_t(f) / H_t(f)`
//!
//! where `E_t` is the probe's `E` component and `H_t` is the transverse `H`
//! component along `E_t x n`, with `n` the dominant source-to-probe direction.
//! With that convention a wave travelling from the source towards the probe
//! reads `Z = +eta` (`eta0 = 376.73 ohm` in vacuum) and a wave travelling the
//! other way reads `Z = -eta`. [`spectrum_peaks`] finds the local maxima of
//! the probe magnitude spectrum with parabolic interpolation.
//!
//! # Bounded approximations
//!
//! - uniform cubic cells, first-order Yee discretisation (second-order
//!   accurate), no sub-cell material averaging;
//! - vacuum CFL bound; dispersive or gain media are not modelled;
//! - probes are point samples of staggered components;
//! - the Gaussian pulse has a DC component, so a static field remains in a
//!   closed box after the pulse; AC analysis at non-zero frequencies is
//!   unaffected;
//! - the peak spectrum is evaluated on the natural DFT grid of the recorded
//!   window (one bin per `1/(n dt)`), interpolated parabolically;
//! - the grid is capped at [`MAX_EM3D_CELLS`].

#![allow(clippy::needless_range_loop)]

use std::f64::consts::PI;

use crate::PexError;
use crate::electrostatic::EPS0;

/// Speed of light in vacuum, m/s (exact SI value).
pub const C0: f64 = 299_792_458.0;
/// Vacuum permeability, H/m.
pub const MU0: f64 = 4.0e-7 * PI;
/// Vacuum wave impedance `sqrt(mu0/eps0)`, ohm (376.73).
pub const ETA0: f64 = MU0 * C0;
/// Default Courant factor (fraction of the 3D CFL limit).
pub const DEFAULT_COURANT: f64 = 0.5;
/// Maximum number of Yee cells in one solver instance.
pub const MAX_EM3D_CELLS: usize = 250_000;

/// One of the six Yee field components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldComponent {
    Ex,
    Ey,
    Ez,
    Hx,
    Hy,
    Hz,
}

impl FieldComponent {
    /// All six components in Yee order.
    pub const ALL: [FieldComponent; 6] = [
        FieldComponent::Ex,
        FieldComponent::Ey,
        FieldComponent::Ez,
        FieldComponent::Hx,
        FieldComponent::Hy,
        FieldComponent::Hz,
    ];

    /// Lower-case name (`"ex"`, ..., `"hz"`).
    pub fn name(self) -> &'static str {
        match self {
            FieldComponent::Ex => "ex",
            FieldComponent::Ey => "ey",
            FieldComponent::Ez => "ez",
            FieldComponent::Hx => "hx",
            FieldComponent::Hy => "hy",
            FieldComponent::Hz => "hz",
        }
    }

    /// Parses a lower-case component name.
    pub fn parse(name: &str) -> Option<Self> {
        FieldComponent::ALL
            .into_iter()
            .find(|component| component.name() == name)
    }

    /// Whether this is an electric component.
    pub fn is_electric(self) -> bool {
        matches!(
            self,
            FieldComponent::Ex | FieldComponent::Ey | FieldComponent::Ez
        )
    }

    fn axis(self) -> (f64, f64, f64) {
        match self {
            FieldComponent::Ex | FieldComponent::Hx => (1.0, 0.0, 0.0),
            FieldComponent::Ey | FieldComponent::Hy => (0.0, 1.0, 0.0),
            FieldComponent::Ez | FieldComponent::Hz => (0.0, 0.0, 1.0),
        }
    }
}

/// Material of one Yee cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Em3dMaterial {
    /// Relative permittivity (finite, positive).
    pub relative_permittivity: f64,
    /// Relative permeability (finite, positive).
    pub relative_permeability: f64,
    /// Electric conductivity in S/m (non-negative; zero is lossless).
    pub conductivity: f64,
}

impl Default for Em3dMaterial {
    fn default() -> Self {
        Em3dMaterial {
            relative_permittivity: 1.0,
            relative_permeability: 1.0,
            conductivity: 0.0,
        }
    }
}

/// Boundary condition of both faces of one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    /// Perfect electric conductor: tangential `E` is zero on the face.
    Pec,
    /// Periodic wrap-around.
    Periodic,
}

/// Boundary condition per axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boundaries {
    pub x: Boundary,
    pub y: Boundary,
    pub z: Boundary,
}

impl Default for Boundaries {
    fn default() -> Self {
        Boundaries {
            x: Boundary::Pec,
            y: Boundary::Pec,
            z: Boundary::Pec,
        }
    }
}

impl Boundaries {
    /// PEC on every face (a closed box).
    pub fn pec() -> Self {
        Boundaries::default()
    }
}

/// Grid, spacing, Courant factor, and boundaries of one solver.
#[derive(Debug, Clone, PartialEq)]
pub struct Em3dOptions {
    /// Number of Yee cells along x, y, and z (each at least two).
    pub grid: (usize, usize, usize),
    /// Cubic cell side in metres (finite, positive).
    pub spacing: f64,
    /// Courant factor: fraction of the 3D CFL limit, in `(0, 1]`.
    pub courant: f64,
    /// Boundary condition of each axis.
    pub boundaries: Boundaries,
}

impl Default for Em3dOptions {
    fn default() -> Self {
        Em3dOptions {
            grid: (8, 8, 8),
            spacing: 1.0,
            courant: DEFAULT_COURANT,
            boundaries: Boundaries::pec(),
        }
    }
}

/// Precomputed `+1`/`-1` neighbour indices of one axis.
///
/// `n` maps are used by components with `n` samples along the axis and `n1`
/// by components with `n + 1` samples. For PEC axes the maps clamp at the
/// ends, but the update loops never read a clamped entry (the pinned layers
/// are excluded); for periodic axes they wrap around.
#[derive(Debug, Clone)]
struct AxisMap {
    minus_n: Vec<usize>,
    plus_n1: Vec<usize>,
}

impl AxisMap {
    fn new(cells: usize, boundary: Boundary) -> Self {
        let periodic = boundary == Boundary::Periodic;
        let wrap = |samples: usize, offset: isize| -> Vec<usize> {
            (0..samples)
                .map(|index| {
                    if periodic {
                        (index as isize + offset).rem_euclid(samples as isize) as usize
                    } else if offset < 0 {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(samples - 1)
                    }
                })
                .collect()
        };
        AxisMap {
            minus_n: wrap(cells, -1),
            plus_n1: wrap(cells + 1, 1),
        }
    }
}

#[derive(Debug, Clone)]
struct Maps {
    x: AxisMap,
    y: AxisMap,
    z: AxisMap,
}

/// One bounded 3D FDTD solver over a uniform Yee grid.
#[derive(Debug, Clone)]
pub struct Em3dSolver {
    nx: usize,
    ny: usize,
    nz: usize,
    spacing: f64,
    dt: f64,
    dt_max: f64,
    courant: f64,
    boundaries: Boundaries,
    ex: Vec<f64>,
    ey: Vec<f64>,
    ez: Vec<f64>,
    hx: Vec<f64>,
    hy: Vec<f64>,
    hz: Vec<f64>,
    /// `(1 - s)/(1 + s)` per cell.
    e_decay: Vec<f64>,
    /// `dt/(eps h (1 + s))` per cell.
    e_gain: Vec<f64>,
    /// `dt/(mu h)` per cell.
    h_gain: Vec<f64>,
    mu_r: Vec<f64>,
    eps_r: Vec<f64>,
    maps: Maps,
    /// `sum mu_r H(t+1/2) H(t-1/2)` of the last half step, for the exactly
    /// conserved leapfrog energy.
    h_product: f64,
}

impl Em3dSolver {
    /// Builds a vacuum solver over the requested grid.
    pub fn new(options: &Em3dOptions) -> Result<Self, PexError> {
        let (nx, ny, nz) = options.grid;
        if nx < 2 || ny < 2 || nz < 2 {
            return Err(PexError(format!(
                "FDTD grid must have at least two cells per axis, found {nx} x {ny} x {nz}"
            )));
        }
        let cells = nx as u128 * ny as u128 * nz as u128;
        if cells > MAX_EM3D_CELLS as u128 {
            return Err(PexError(format!(
                "FDTD grid has {cells} cells; the cap is {MAX_EM3D_CELLS}"
            )));
        }
        if !options.spacing.is_finite() || options.spacing <= 0.0 {
            return Err(PexError(format!(
                "FDTD spacing must be finite and positive, found {}",
                options.spacing
            )));
        }
        if !options.courant.is_finite() || options.courant <= 0.0 || options.courant > 1.0 {
            return Err(PexError(format!(
                "Courant factor must be in (0, 1] (fraction of the 3D CFL limit), found {}",
                options.courant
            )));
        }
        let dt_max = options.spacing / (C0 * 3.0f64.sqrt());
        let dt = options.courant * dt_max;
        let cell_count = nx * ny * nz;
        let material = Em3dMaterial::default();
        let eps_r = vec![material.relative_permittivity; cell_count];
        let mu_r = vec![material.relative_permeability; cell_count];
        let e_decay = vec![1.0; cell_count];
        let e_gain = vec![dt / (EPS0 * options.spacing); cell_count];
        let h_gain = vec![dt / (MU0 * options.spacing); cell_count];
        Ok(Em3dSolver {
            nx,
            ny,
            nz,
            spacing: options.spacing,
            dt,
            dt_max,
            courant: options.courant,
            boundaries: options.boundaries,
            ex: vec![0.0; nx * (ny + 1) * (nz + 1)],
            ey: vec![0.0; (nx + 1) * ny * (nz + 1)],
            ez: vec![0.0; (nx + 1) * (ny + 1) * nz],
            hx: vec![0.0; (nx + 1) * ny * nz],
            hy: vec![0.0; nx * (ny + 1) * nz],
            hz: vec![0.0; nx * ny * (nz + 1)],
            e_decay,
            e_gain,
            h_gain,
            mu_r,
            eps_r,
            maps: Maps {
                x: AxisMap::new(nx, options.boundaries.x),
                y: AxisMap::new(ny, options.boundaries.y),
                z: AxisMap::new(nz, options.boundaries.z),
            },
            h_product: 0.0,
        })
    }

    /// Number of Yee cells along each axis.
    pub fn grid(&self) -> (usize, usize, usize) {
        (self.nx, self.ny, self.nz)
    }

    /// Cell side in metres.
    pub fn spacing(&self) -> f64 {
        self.spacing
    }

    /// The time step actually used, in seconds.
    pub fn dt(&self) -> f64 {
        self.dt
    }

    /// The 3D CFL limit `h / (c0 sqrt(3))`, in seconds.
    pub fn dt_max(&self) -> f64 {
        self.dt_max
    }

    /// Courant factor (fraction of the CFL limit).
    pub fn courant(&self) -> f64 {
        self.courant
    }

    /// Boundary conditions per axis.
    pub fn boundaries(&self) -> Boundaries {
        self.boundaries
    }

    /// Sets the material of one cell and refreshes its update coefficients.
    pub fn set_material(
        &mut self,
        cell: (usize, usize, usize),
        material: Em3dMaterial,
    ) -> Result<(), PexError> {
        let (i, j, k) = cell;
        if i >= self.nx || j >= self.ny || k >= self.nz {
            return Err(PexError(format!(
                "cell ({i}, {j}, {k}) is outside the {} x {} x {} grid",
                self.nx, self.ny, self.nz
            )));
        }
        if !material.relative_permittivity.is_finite() || material.relative_permittivity <= 0.0 {
            return Err(PexError(format!(
                "relative permittivity must be finite and positive, found {}",
                material.relative_permittivity
            )));
        }
        if !material.relative_permeability.is_finite() || material.relative_permeability <= 0.0 {
            return Err(PexError(format!(
                "relative permeability must be finite and positive, found {}",
                material.relative_permeability
            )));
        }
        if !material.conductivity.is_finite() || material.conductivity < 0.0 {
            return Err(PexError(format!(
                "conductivity must be finite and non-negative, found {}",
                material.conductivity
            )));
        }
        let index = i + self.nx * (j + self.ny * k);
        let eps = EPS0 * material.relative_permittivity;
        let loss = material.conductivity * self.dt / (2.0 * eps);
        self.eps_r[index] = material.relative_permittivity;
        self.mu_r[index] = material.relative_permeability;
        self.e_decay[index] = (1.0 - loss) / (1.0 + loss);
        self.e_gain[index] = self.dt / (eps * self.spacing) / (1.0 + loss);
        self.h_gain[index] = self.dt / (MU0 * material.relative_permeability * self.spacing);
        Ok(())
    }

    /// Advances the fields by one time step (H then E).
    pub fn step(&mut self) {
        self.update_h();
        self.copy_h_planes();
        self.update_e();
        self.copy_e_planes();
    }

    /// The exactly conserved leapfrog energy of the current state.
    ///
    /// `U = (h^3/2) [eps0 sum eps_r E^2 + mu0 sum mu_r H(t+1/2) H(t-1/2)]`:
    /// the staggered product makes the leapfrog map exactly conservative in
    /// the lossless, source-free case (up to floating-point roundoff).
    pub fn energy(&self) -> f64 {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        let mut e_sum = 0.0;
        for k in 0..=nz {
            for j in 0..=ny {
                for i in 0..nx {
                    let cell = i + nx * (j.min(ny - 1) + ny * k.min(nz - 1));
                    e_sum += self.eps_r[cell] * self.ex[i + nx * (j + (ny + 1) * k)].powi(2);
                }
            }
        }
        for k in 0..=nz {
            for j in 0..ny {
                for i in 0..=nx {
                    let cell = i.min(nx - 1) + nx * (j + ny * k.min(nz - 1));
                    e_sum += self.eps_r[cell] * self.ey[i + (nx + 1) * (j + ny * k)].powi(2);
                }
            }
        }
        for k in 0..nz {
            for j in 0..=ny {
                for i in 0..=nx {
                    let cell = i.min(nx - 1) + nx * (j.min(ny - 1) + ny * k);
                    e_sum += self.eps_r[cell] * self.ez[i + (nx + 1) * (j + (ny + 1) * k)].powi(2);
                }
            }
        }
        0.5 * self.spacing.powi(3) * (EPS0 * e_sum + MU0 * self.h_product)
    }

    /// Adds `value` to one `E` component at a Yee location.
    ///
    /// `position` is a cell index for `E` components that are interior in
    /// every axis; components living on a face accept the boundary index too
    /// (e.g. `Ex` accepts `j = ny`).
    pub fn add_source(
        &mut self,
        component: FieldComponent,
        position: (usize, usize, usize),
        value: f64,
    ) {
        let (i, j, k) = position;
        let (nx, ny, nz) = (self.nx, self.ny, self.nz);
        match component {
            FieldComponent::Ex if i < nx && j <= ny && k <= nz => {
                self.ex[i + nx * (j + (ny + 1) * k)] += value;
            }
            FieldComponent::Ey if i <= nx && j < ny && k <= nz => {
                self.ey[i + (nx + 1) * (j + ny * k)] += value;
            }
            FieldComponent::Ez if i <= nx && j <= ny && k < nz => {
                self.ez[i + (nx + 1) * (j + (ny + 1) * k)] += value;
            }
            _ => {}
        }
    }

    /// Samples one component at a Yee location (zero when out of range).
    pub fn sample(&self, component: FieldComponent, position: (usize, usize, usize)) -> f64 {
        let (i, j, k) = position;
        let (nx, ny, nz) = (self.nx, self.ny, self.nz);
        match component {
            FieldComponent::Ex if i < nx && j <= ny && k <= nz => {
                self.ex[i + nx * (j + (ny + 1) * k)]
            }
            FieldComponent::Ey if i <= nx && j < ny && k <= nz => {
                self.ey[i + (nx + 1) * (j + ny * k)]
            }
            FieldComponent::Ez if i <= nx && j <= ny && k < nz => {
                self.ez[i + (nx + 1) * (j + (ny + 1) * k)]
            }
            FieldComponent::Hx if i <= nx && j < ny && k < nz => {
                self.hx[i + (nx + 1) * (j + ny * k)]
            }
            FieldComponent::Hy if i < nx && j <= ny && k < nz => {
                self.hy[i + nx * (j + (ny + 1) * k)]
            }
            FieldComponent::Hz if i < nx && j < ny && k <= nz => self.hz[i + nx * (j + ny * k)],
            _ => 0.0,
        }
    }

    /// The largest magnitude over all six components (a divergence probe).
    pub fn peak_field(&self) -> f64 {
        self.ex
            .iter()
            .chain(&self.ey)
            .chain(&self.ez)
            .chain(&self.hx)
            .chain(&self.hy)
            .chain(&self.hz)
            .fold(0.0f64, |peak, value| peak.max(value.abs()))
    }

    fn update_h(&mut self) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        let mut h_product = 0.0;
        {
            let Self {
                ez,
                ey,
                hx,
                h_gain,
                mu_r,
                maps,
                ..
            } = self;
            for k in 0..nz {
                for j in 0..ny {
                    for i in 0..=nx {
                        let cell = i.min(nx - 1) + nx * (j + ny * k);
                        let index = i + (nx + 1) * (j + ny * k);
                        let ez_a = ez[i + (nx + 1) * (maps.y.plus_n1[j] + (ny + 1) * k)];
                        let ez_b = ez[i + (nx + 1) * (j + (ny + 1) * k)];
                        let ey_a = ey[i + (nx + 1) * (j + ny * maps.z.plus_n1[k])];
                        let ey_b = ey[i + (nx + 1) * (j + ny * k)];
                        let old = hx[index];
                        let new = old - h_gain[cell] * ((ez_a - ez_b) - (ey_a - ey_b));
                        hx[index] = new;
                        h_product += mu_r[cell] * new * old;
                    }
                }
            }
        }
        {
            let Self {
                ex,
                ez,
                hy,
                h_gain,
                mu_r,
                maps,
                ..
            } = self;
            for k in 0..nz {
                for j in 0..=ny {
                    for i in 0..nx {
                        let cell = i + nx * (j.min(ny - 1) + ny * k);
                        let index = i + nx * (j + (ny + 1) * k);
                        let ex_a = ex[i + nx * (j + (ny + 1) * maps.z.plus_n1[k])];
                        let ex_b = ex[i + nx * (j + (ny + 1) * k)];
                        let ez_a = ez[maps.x.plus_n1[i] + (nx + 1) * (j + (ny + 1) * k)];
                        let ez_b = ez[i + (nx + 1) * (j + (ny + 1) * k)];
                        let old = hy[index];
                        let new = old - h_gain[cell] * ((ex_a - ex_b) - (ez_a - ez_b));
                        hy[index] = new;
                        h_product += mu_r[cell] * new * old;
                    }
                }
            }
        }
        {
            let Self {
                ex,
                ey,
                hz,
                h_gain,
                mu_r,
                maps,
                ..
            } = self;
            for k in 0..=nz {
                for j in 0..ny {
                    for i in 0..nx {
                        let cell = i + nx * (j + ny * k.min(nz - 1));
                        let index = i + nx * (j + ny * k);
                        let ey_a = ey[maps.x.plus_n1[i] + (nx + 1) * (j + ny * k)];
                        let ey_b = ey[i + (nx + 1) * (j + ny * k)];
                        let ex_a = ex[i + nx * (maps.y.plus_n1[j] + (ny + 1) * k)];
                        let ex_b = ex[i + nx * (j + (ny + 1) * k)];
                        let old = hz[index];
                        let new = old - h_gain[cell] * ((ey_a - ey_b) - (ex_a - ex_b));
                        hz[index] = new;
                        h_product += mu_r[cell] * new * old;
                    }
                }
            }
        }
        self.h_product = h_product;
    }

    fn update_e(&mut self) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        let x0 = self.axis_start(self.boundaries.x);
        let y0 = self.axis_start(self.boundaries.y);
        let z0 = self.axis_start(self.boundaries.z);
        {
            let Self {
                ex,
                hy,
                hz,
                e_decay,
                e_gain,
                maps,
                ..
            } = self;
            for k in z0..nz {
                for j in y0..ny {
                    for i in 0..nx {
                        let cell = i + nx * (j + ny * k);
                        let index = i + nx * (j + (ny + 1) * k);
                        let hz_a = hz[i + nx * (j + ny * k)];
                        let hz_b = hz[i + nx * (maps.y.minus_n[j] + ny * k)];
                        let hy_a = hy[i + nx * (j + (ny + 1) * k)];
                        let hy_b = hy[i + nx * (j + (ny + 1) * maps.z.minus_n[k])];
                        ex[index] = e_decay[cell] * ex[index]
                            + e_gain[cell] * ((hz_a - hz_b) - (hy_a - hy_b));
                    }
                }
            }
        }
        {
            let Self {
                ey,
                hx,
                hz,
                e_decay,
                e_gain,
                maps,
                ..
            } = self;
            for k in z0..nz {
                for j in 0..ny {
                    for i in x0..nx {
                        let cell = i + nx * (j + ny * k);
                        let index = i + (nx + 1) * (j + ny * k);
                        let hx_a = hx[i + (nx + 1) * (j + ny * k)];
                        let hx_b = hx[i + (nx + 1) * (j + ny * maps.z.minus_n[k])];
                        let hz_a = hz[i + nx * (j + ny * k)];
                        let hz_b = hz[maps.x.minus_n[i] + nx * (j + ny * k)];
                        ey[index] = e_decay[cell] * ey[index]
                            + e_gain[cell] * ((hx_a - hx_b) - (hz_a - hz_b));
                    }
                }
            }
        }
        {
            let Self {
                ez,
                hx,
                hy,
                e_decay,
                e_gain,
                maps,
                ..
            } = self;
            for k in 0..nz {
                for j in y0..ny {
                    for i in x0..nx {
                        let cell = i + nx * (j + ny * k);
                        let index = i + (nx + 1) * (j + (ny + 1) * k);
                        let hy_a = hy[i + nx * (j + (ny + 1) * k)];
                        let hy_b = hy[maps.x.minus_n[i] + nx * (j + (ny + 1) * k)];
                        let hx_a = hx[i + (nx + 1) * (j + ny * k)];
                        let hx_b = hx[i + (nx + 1) * (maps.y.minus_n[j] + ny * k)];
                        ez[index] = e_decay[cell] * ez[index]
                            + e_gain[cell] * ((hy_a - hy_b) - (hx_a - hx_b));
                    }
                }
            }
        }
    }

    fn axis_start(&self, boundary: Boundary) -> usize {
        match boundary {
            Boundary::Pec => 1,
            Boundary::Periodic => 0,
        }
    }

    /// Copies the `j = 0` plane of every E component with `ny + 1` samples
    /// onto `j = ny` when y is periodic (and likewise for x and z).
    fn copy_e_planes(&mut self) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        if self.boundaries.y == Boundary::Periodic {
            for k in 0..=nz {
                for i in 0..nx {
                    self.ex[i + nx * ny + nx * (ny + 1) * k] = self.ex[i + nx * (ny + 1) * k];
                }
            }
            for k in 0..nz {
                for i in 0..=nx {
                    self.ez[i + (nx + 1) * ny + (nx + 1) * (ny + 1) * k] =
                        self.ez[i + (nx + 1) * (ny + 1) * k];
                }
            }
        }
        if self.boundaries.z == Boundary::Periodic {
            for j in 0..=ny {
                for i in 0..nx {
                    self.ex[i + nx * j + nx * (ny + 1) * nz] = self.ex[i + nx * j];
                }
            }
            for j in 0..ny {
                for i in 0..=nx {
                    self.ey[i + (nx + 1) * j + (nx + 1) * ny * nz] = self.ey[i + (nx + 1) * j];
                }
            }
        }
        if self.boundaries.x == Boundary::Periodic {
            for k in 0..=nz {
                for j in 0..ny {
                    self.ey[nx + (nx + 1) * (j + ny * k)] = self.ey[(nx + 1) * (j + ny * k)];
                }
            }
            for k in 0..nz {
                for j in 0..=ny {
                    self.ez[nx + (nx + 1) * (j + (ny + 1) * k)] =
                        self.ez[(nx + 1) * (j + (ny + 1) * k)];
                }
            }
        }
    }

    fn copy_h_planes(&mut self) {
        let nx = self.nx;
        let ny = self.ny;
        let nz = self.nz;
        if self.boundaries.x == Boundary::Periodic {
            for k in 0..nz {
                for j in 0..ny {
                    self.hx[nx + (nx + 1) * (j + ny * k)] = self.hx[(nx + 1) * (j + ny * k)];
                }
            }
        }
        if self.boundaries.y == Boundary::Periodic {
            for k in 0..nz {
                for i in 0..nx {
                    self.hy[i + nx * ny + nx * (ny + 1) * k] = self.hy[i + nx * (ny + 1) * k];
                }
            }
        }
        if self.boundaries.z == Boundary::Periodic {
            for j in 0..ny {
                for i in 0..nx {
                    self.hz[i + nx * j + nx * ny * nz] = self.hz[i + nx * j];
                }
            }
        }
    }
}

/// A soft Gaussian-pulse point source on one `E` component.
#[derive(Debug, Clone, PartialEq)]
pub struct Em3dSource {
    /// Driven electric component.
    pub component: FieldComponent,
    /// Yee location of the source.
    pub position: (usize, usize, usize),
    /// Peak amplitude in V/m.
    pub amplitude: f64,
    /// Centre frequency of the Gaussian envelope in Hz (finite, positive).
    pub frequency: f64,
}

impl Em3dSource {
    /// The pulse value at time `t` seconds:
    /// `A exp(-((t - 4 tau)/tau)^2)` with `tau = 1/(2 f)`.
    pub fn value(&self, t: f64) -> f64 {
        let tau = 1.0 / (2.0 * self.frequency);
        let t0 = 4.0 * tau;
        let phase = (t - t0) / tau;
        self.amplitude * (-(phase * phase)).exp()
    }

    /// Time after which the pulse magnitude is below `exp(-16)` of its peak.
    pub fn end_time(&self) -> f64 {
        8.0 / (2.0 * self.frequency)
    }
}

/// The six recorded component series of one probe.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeSeries {
    /// Probe cell.
    pub position: (usize, usize, usize),
    pub ex: Vec<f64>,
    pub ey: Vec<f64>,
    pub ez: Vec<f64>,
    pub hx: Vec<f64>,
    pub hy: Vec<f64>,
    pub hz: Vec<f64>,
}

impl ProbeSeries {
    fn new(position: (usize, usize, usize), steps: usize) -> Self {
        ProbeSeries {
            position,
            ex: Vec::with_capacity(steps),
            ey: Vec::with_capacity(steps),
            ez: Vec::with_capacity(steps),
            hx: Vec::with_capacity(steps),
            hy: Vec::with_capacity(steps),
            hz: Vec::with_capacity(steps),
        }
    }

    fn record(&mut self, solver: &Em3dSolver) {
        for component in FieldComponent::ALL {
            let value = solver.sample(component, self.position);
            self.series_mut(component).push(value);
        }
    }

    /// The recorded series of one component.
    pub fn series(&self, component: FieldComponent) -> &[f64] {
        match component {
            FieldComponent::Ex => &self.ex,
            FieldComponent::Ey => &self.ey,
            FieldComponent::Ez => &self.ez,
            FieldComponent::Hx => &self.hx,
            FieldComponent::Hy => &self.hy,
            FieldComponent::Hz => &self.hz,
        }
    }

    fn series_mut(&mut self, component: FieldComponent) -> &mut Vec<f64> {
        match component {
            FieldComponent::Ex => &mut self.ex,
            FieldComponent::Ey => &mut self.ey,
            FieldComponent::Ez => &mut self.ez,
            FieldComponent::Hx => &mut self.hx,
            FieldComponent::Hy => &mut self.hy,
            FieldComponent::Hz => &mut self.hz,
        }
    }

    /// Number of recorded steps.
    pub fn len(&self) -> usize {
        self.ex.len()
    }

    /// Whether nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.ex.is_empty()
    }
}

/// Result of one bounded FDTD run.
#[derive(Debug, Clone, PartialEq)]
pub struct Em3dRun {
    pub dt: f64,
    pub courant: f64,
    pub steps: usize,
    pub probes: Vec<ProbeSeries>,
    /// Energy after the first step.
    pub energy_initial: f64,
    /// Energy after the last step.
    pub energy_final: f64,
    /// Whether every recorded value and the final energy stayed finite.
    pub stable: bool,
}

/// Runs `steps` leapfrog steps with an optional soft source and the given
/// probes, recording every step.
///
/// `energy_initial` is measured after the first step (a run starts at rest)
/// and `energy_final` after the last one; `stable` is false when any recorded
/// value or the final energy is not finite.
pub fn run(
    solver: &mut Em3dSolver,
    steps: usize,
    source: Option<&Em3dSource>,
    probes: &[(usize, usize, usize)],
) -> Result<Em3dRun, PexError> {
    if steps == 0 {
        return Err(PexError("FDTD run needs at least one step".to_string()));
    }
    let (nx, ny, nz) = solver.grid();
    for &(i, j, k) in probes {
        if i >= nx || j >= ny || k >= nz {
            return Err(PexError(format!(
                "probe ({i}, {j}, {k}) is outside the {nx} x {ny} x {nz} grid"
            )));
        }
    }
    if let Some(source) = source {
        let (i, j, k) = source.position;
        if i >= nx || j >= ny || k >= nz {
            return Err(PexError(format!(
                "source ({i}, {j}, {k}) is outside the {nx} x {ny} x {nz} grid"
            )));
        }
        if !source.component.is_electric() {
            return Err(PexError(
                "soft source must drive an electric component".to_string(),
            ));
        }
        if !source.frequency.is_finite() || source.frequency <= 0.0 {
            return Err(PexError(format!(
                "source frequency must be finite and positive, found {}",
                source.frequency
            )));
        }
        if !source.amplitude.is_finite() {
            return Err(PexError(format!(
                "source amplitude must be finite, found {}",
                source.amplitude
            )));
        }
    }
    let dt = solver.dt();
    let mut series: Vec<ProbeSeries> = probes
        .iter()
        .map(|&position| ProbeSeries::new(position, steps))
        .collect();
    let mut energy_initial = 0.0;
    for step in 0..steps {
        solver.step();
        if let Some(source) = source {
            solver.add_source(
                source.component,
                source.position,
                source.value((step as f64 + 1.0) * dt),
            );
        }
        for probe in &mut series {
            probe.record(solver);
        }
        if step == 0 {
            energy_initial = solver.energy();
        }
    }
    let energy_final = solver.energy();
    let stable = energy_final.is_finite()
        && energy_initial.is_finite()
        && series.iter().all(|probe| {
            FieldComponent::ALL.into_iter().all(|component| {
                probe
                    .series(component)
                    .iter()
                    .all(|value| value.is_finite())
            })
        });
    Ok(Em3dRun {
        dt,
        courant: solver.courant(),
        steps,
        probes: series,
        energy_initial,
        energy_final,
        stable,
    })
}

/// One complex DFT bin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Amplitude {
    pub re: f64,
    pub im: f64,
}

impl Amplitude {
    /// Bin magnitude.
    pub fn magnitude(self) -> f64 {
        self.re.hypot(self.im)
    }

    /// Bin phase in degrees.
    pub fn phase_degrees(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }
}

/// Unnormalised one-sided DFT bin of a real series at `frequency`:
/// `sum_n x[n] exp(-i 2 pi f n dt)`.
pub fn dft(series: &[f64], dt: f64, frequency: f64) -> Amplitude {
    let step = 2.0 * PI * frequency * dt;
    let mut re = 0.0;
    let mut im = 0.0;
    for (n, value) in series.iter().enumerate() {
        let phase = step * n as f64;
        re += value * phase.cos();
        im -= value * phase.sin();
    }
    Amplitude { re, im }
}

/// The transverse `H` component along `E x n` and its sign.
///
/// Returns `(component, sign)` with `H_t = sign * H_component`; `n` is
/// rounded to its dominant axis.
fn transverse_h(e: FieldComponent, direction: (f64, f64, f64)) -> (FieldComponent, f64) {
    let axis = |value: (f64, f64, f64)| {
        let (x, y, z) = (value.0.abs(), value.1.abs(), value.2.abs());
        if x >= y && x >= z {
            0
        } else if y >= z {
            1
        } else {
            2
        }
    };
    let n = axis(direction);
    // Unit vectors of the Cartesian axes.
    let units = [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)];
    let e_axis = e.axis();
    let (ax, ay, az) = e_axis;
    let (bx, by, bz) = units[n];
    // E x n.
    let cross = (ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx);
    let h_axis = axis(cross);
    let sign = if cross.0 + cross.1 + cross.2 < 0.0 {
        -1.0
    } else {
        1.0
    };
    let component = match h_axis {
        0 => FieldComponent::Hx,
        1 => FieldComponent::Hy,
        _ => FieldComponent::Hz,
    };
    (component, sign)
}

/// Wave impedance `Z = -E_t/H_t` of one probe at `frequency`.
///
/// `e` is the probe's electric component and `direction` the source-to-probe
/// direction; `H_t` is the transverse magnetic component along `E x n`. With
/// this convention a wave travelling from the source towards the probe reads
/// `Z = +eta` (see the module documentation).
pub fn wave_impedance(
    probe: &ProbeSeries,
    e: FieldComponent,
    direction: (f64, f64, f64),
    dt: f64,
    frequency: f64,
) -> Amplitude {
    let (h, sign) = transverse_h(e, direction);
    let e_bin = dft(probe.series(e), dt, frequency);
    let h_bin = dft(probe.series(h), dt, frequency);
    // Z = -E_t / H_t = -E_t / (sign H) = -(1/sign) E_t / H.
    let denominator = h_bin.re * h_bin.re + h_bin.im * h_bin.im;
    if denominator == 0.0 {
        return Amplitude { re: 0.0, im: 0.0 };
    }
    let scale = -1.0 / sign;
    Amplitude {
        re: scale * (e_bin.re * h_bin.re + e_bin.im * h_bin.im) / denominator,
        im: scale * (e_bin.im * h_bin.re - e_bin.re * h_bin.im) / denominator,
    }
}

/// One local maximum of a magnitude spectrum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectralPeak {
    /// Interpolated bin frequency in Hz.
    pub frequency: f64,
    /// Magnitude at the centre bin.
    pub magnitude: f64,
}

/// Local maxima of the one-sided magnitude spectrum of `series`, strongest
/// first, with parabolic interpolation of the peak frequency.
///
/// The spectrum is evaluated on a four-times zero-padded DFT grid of the
/// window (spectral interpolation of the same `df = 1/(n dt)` resolution) up
/// to Nyquist; at most `max_peaks` maxima are returned.
pub fn spectrum_peaks(series: &[f64], dt: f64, max_peaks: usize) -> Vec<SpectralPeak> {
    const OVERSAMPLE: usize = 4;
    let n = series.len();
    if n < 4 || max_peaks == 0 || !dt.is_finite() || dt <= 0.0 {
        return Vec::new();
    }
    let df = 1.0 / (n as f64 * dt * OVERSAMPLE as f64);
    let bins = (n / 2) * OVERSAMPLE;
    // One bin per rotation recurrence: the phase step is
    // exp(-i 2 pi bin / (n OVERSAMPLE)), so each bin needs one trig pair and
    // n complex multiply-adds instead of n trig pairs.
    let magnitudes: Vec<f64> = (1..bins)
        .map(|bin| {
            let angle = 2.0 * PI * bin as f64 / (n * OVERSAMPLE) as f64;
            let (step_re, step_im) = (angle.cos(), -angle.sin());
            let (mut re, mut im) = (1.0, 0.0);
            let mut sum_re = 0.0;
            let mut sum_im = 0.0;
            for value in series {
                sum_re += value * re;
                sum_im += value * im;
                let next_re = re * step_re - im * step_im;
                im = re * step_im + im * step_re;
                re = next_re;
            }
            sum_re.hypot(sum_im)
        })
        .collect();
    let mut peaks = Vec::new();
    for index in 1..magnitudes.len().saturating_sub(1) {
        let (left, center, right) = (
            magnitudes[index - 1],
            magnitudes[index],
            magnitudes[index + 1],
        );
        if center <= left || center < right {
            continue;
        }
        let denominator = left - 2.0 * center + right;
        let offset = if denominator == 0.0 {
            0.0
        } else {
            (0.5 * (left - right) / denominator).clamp(-0.5, 0.5)
        };
        // magnitudes[index] is DFT bin (index + 1).
        let frequency = (index as f64 + 1.0 + offset) * df;
        peaks.push(SpectralPeak {
            frequency,
            magnitude: center,
        });
    }
    peaks.sort_by(|a, b| {
        b.magnitude
            .partial_cmp(&a.magnitude)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    peaks.truncate(max_peaks);
    peaks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solver(grid: (usize, usize, usize), courant: f64) -> Em3dSolver {
        Em3dSolver::new(&Em3dOptions {
            grid,
            spacing: 1.0,
            courant,
            boundaries: Boundaries::pec(),
        })
        .unwrap()
    }

    #[test]
    fn the_cfl_limit_is_enforced() {
        let options = |courant| Em3dOptions {
            grid: (4, 4, 4),
            spacing: 1.0,
            courant,
            boundaries: Boundaries::pec(),
        };
        assert!(Em3dSolver::new(&options(0.5)).is_ok());
        assert!(Em3dSolver::new(&options(1.0)).is_ok());
        assert!(Em3dSolver::new(&options(1.01)).is_err());
        assert!(Em3dSolver::new(&options(0.0)).is_err());
        assert!(Em3dSolver::new(&options(-0.5)).is_err());
        assert!(Em3dSolver::new(&options(f64::NAN)).is_err());
        let valid = Em3dSolver::new(&options(0.5)).unwrap();
        assert!((valid.dt() - 0.5 * valid.dt_max()).abs() < 1e-30);
        assert!((valid.dt_max() - 1.0 / (C0 * 3.0f64.sqrt())).abs() < 1e-30);
    }

    #[test]
    fn the_grid_cap_and_shape_are_enforced() {
        let options = Em3dOptions {
            grid: (100, 100, 100),
            spacing: 1.0,
            courant: 0.5,
            boundaries: Boundaries::pec(),
        };
        assert!(Em3dSolver::new(&options).unwrap_err().0.contains("cap"));
        let options = Em3dOptions {
            grid: (1, 4, 4),
            ..Em3dOptions::default()
        };
        assert!(Em3dSolver::new(&options).is_err());
        let options = Em3dOptions {
            spacing: 0.0,
            ..Em3dOptions::default()
        };
        assert!(Em3dSolver::new(&options).is_err());
    }

    #[test]
    fn a_source_charge_conserves_the_leapfrog_energy() {
        // One pulse, then no source: the discrete invariant is conserved.
        let mut solver = solver((16, 8, 8), 0.5);
        let source = Em3dSource {
            component: FieldComponent::Ez,
            position: (8, 4, 4),
            amplitude: 1.0,
            frequency: C0 / 20.0,
        };
        let steps = (source.end_time() / solver.dt()).ceil() as usize;
        for step in 0..steps {
            solver.step();
            solver.add_source(
                source.component,
                source.position,
                source.value((step as f64 + 1.0) * solver.dt()),
            );
        }
        let energy = solver.energy();
        assert!(energy > 0.0);
        for _ in 0..400 {
            solver.step();
        }
        let after = solver.energy();
        assert!(
            (after - energy).abs() <= 1e-6 * energy,
            "{energy} -> {after}"
        );
    }

    #[test]
    fn conductivity_dissipates_the_leapfrog_energy() {
        let mut solver = solver((12, 8, 8), 0.5);
        for k in 0..8 {
            for j in 0..8 {
                for i in 0..12 {
                    solver
                        .set_material(
                            (i, j, k),
                            Em3dMaterial {
                                conductivity: 1.0e-4,
                                ..Em3dMaterial::default()
                            },
                        )
                        .unwrap();
                }
            }
        }
        let source = Em3dSource {
            component: FieldComponent::Ez,
            position: (6, 4, 4),
            amplitude: 1.0,
            frequency: C0 / 20.0,
        };
        let steps = (source.end_time() / solver.dt()).ceil() as usize;
        for step in 0..steps {
            solver.step();
            solver.add_source(
                source.component,
                source.position,
                source.value((step as f64 + 1.0) * solver.dt()),
            );
        }
        let energy = solver.energy();
        for _ in 0..200 {
            solver.step();
        }
        let after = solver.energy();
        assert!(after < energy, "{after} is not below {energy}");
    }

    #[test]
    fn materials_and_probes_are_validated() {
        let mut solver = solver((8, 8, 8), 0.5);
        assert!(
            solver
                .set_material((0, 0, 0), Em3dMaterial::default())
                .is_ok()
        );
        assert!(
            solver
                .set_material((8, 0, 0), Em3dMaterial::default())
                .is_err()
        );
        let bad = Em3dMaterial {
            relative_permittivity: 0.0,
            ..Em3dMaterial::default()
        };
        assert!(solver.set_material((0, 0, 0), bad).is_err());
        let source = Em3dSource {
            component: FieldComponent::Ey,
            position: (4, 4, 4),
            amplitude: 1.0,
            frequency: 0.1,
        };
        assert!(run(&mut solver, 0, Some(&source), &[]).is_err());
        assert!(run(&mut solver, 4, Some(&source), &[(8, 0, 0)]).is_err());
        assert!(run(&mut solver, 4, Some(&source), &[]).is_ok());
    }

    #[test]
    fn dft_of_a_tone_recovers_amplitude_and_phase() {
        let dt = 1e-3;
        let frequency = 50.0;
        let series: Vec<f64> = (0..200)
            .map(|n| 2.0 * (2.0 * PI * frequency * n as f64 * dt + 0.3).cos())
            .collect();
        let bin = dft(&series, dt, frequency);
        // Unnormalised bin of A cos: A N / 2.
        let expected = 2.0 * series.len() as f64 / 2.0;
        assert!(
            (bin.magnitude() - expected).abs() < 1e-6,
            "{}",
            bin.magnitude()
        );
        assert!((bin.phase_degrees() - 0.3f64.to_degrees()).abs() < 1e-6);
        // Half a period offset is a sign flip in the complex plane.
        let shifted: Vec<f64> = series
            .iter()
            .enumerate()
            .map(|(n, _)| 2.0 * (2.0 * PI * frequency * n as f64 * dt + 0.3 + PI).cos())
            .collect();
        let shifted_bin = dft(&shifted, dt, frequency);
        assert!((shifted_bin.re + bin.re).abs() < 1e-6);
    }

    #[test]
    fn peak_detection_finds_a_tone() {
        let dt = 1e-3;
        let frequency = 50.0;
        let series: Vec<f64> = (0..400)
            .map(|n| (2.0 * PI * frequency * n as f64 * dt).sin())
            .collect();
        let peaks = spectrum_peaks(&series, dt, 4);
        assert!(!peaks.is_empty());
        assert!(
            (peaks[0].frequency - frequency).abs() < 2.0 * dt.recip() / series.len() as f64,
            "{} vs {frequency}",
            peaks[0].frequency
        );
    }
}
