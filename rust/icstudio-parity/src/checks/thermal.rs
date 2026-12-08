//! Thermal parity check: the steady rise of a uniformly heated slab against
//! the analytic thermal resistance `t / (k A)`.

use crate::Check;
use crate::checks::guard;
use crate::fixtures::{
    thermal_slab_resistance, thermal_slab_sources, thermal_slab_stack, thermal_solver,
};

pub fn slab_resistance() -> Check {
    const ENGINE: &str = "thermal";
    const NAME: &str = "slab_resistance";
    guard(ENGINE, NAME, || {
        let stack = thermal_slab_stack();
        let sources = thermal_slab_sources();
        let result = thermal_solver(10)
            .steady(&stack, &sources)
            .map_err(|error| error.0)?;
        // P = 1 mW into R = t / (k A) with t = 100 um, k = 1 W/(m K).
        let expected = sources[0].power_w * thermal_slab_resistance();
        Ok(Check::relative(
            ENGINE,
            NAME,
            expected,
            result.max_rise,
            0.02,
            "steady max temperature rise of a 1 mW source on a 100 um slab",
        ))
    })
}
