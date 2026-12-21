//! Compact-model parity check: the BSIM4-class subset in its long-channel
//! limit matches the Level-1 square law with `KP = U0_SI * Cox`.

use crate::Check;
use icstudio_models::Bsim4Subset;

/// A card in the square-law limit: no DIBL or body effect, no velocity
/// saturation, and a sharp weak/strong knee.
fn square_law_card() -> Bsim4Subset {
    Bsim4Subset {
        eta0: 0.0,
        k1: 0.0,
        vsat: 1.0e9,
        nfactor: 1.0,
        lambda: 0.05,
        ..Bsim4Subset::default()
    }
}

/// Worst relative deviation from the Level-1 current over a vgs/vds grid,
/// staying 0.1 V away from the linear/saturation kink.
fn square_law_max_error() -> f64 {
    let card = square_law_card();
    let beta = card.u0 * 1e-4 * card.oxide_capacitance() * card.width / card.length;
    let mut worst: f64 = 0.0;
    for vgs in [0.8, 1.0, 1.2, 1.4] {
        for vds in [0.2, 0.4, 0.6, 1.0, 1.6, 2.0] {
            let overdrive = vgs - card.vth0;
            if (vds - overdrive).abs() < 0.1 {
                continue;
            }
            let clm = 1.0 + card.lambda * vds;
            let expected = if vds < overdrive {
                beta * (overdrive * vds - 0.5 * vds * vds) * clm
            } else {
                0.5 * beta * overdrive * overdrive * clm
            };
            let actual = card.drain_current(vgs, vds, 0.0);
            worst = worst.max((actual - expected).abs() / expected);
        }
    }
    worst
}

pub fn square_law_limit() -> Check {
    Check::absolute(
        "models",
        "square_law_limit",
        0.0,
        square_law_max_error(),
        0.02,
        "max relative Id error against the Level-1 square law with KP = U0_SI * Cox",
    )
}
