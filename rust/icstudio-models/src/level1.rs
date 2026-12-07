//! Level-1 (Shichman-Hodges) MOSFET model card.
//!
//! The card is plain data: the native SPICE engine in `icstudio-spice`
//! evaluates it and re-exports these types from its crate root, so existing
//! `icstudio_spice::MosfetModel` paths keep working.

/// MOSFET polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosfetKind {
    Nmos,
    Pmos,
}

/// Level-1 (Shichman-Hodges) MOSFET model card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosfetModel {
    pub kind: MosfetKind,
    /// Zero-bias threshold magnitude (positive for both polarities).
    pub vto: f64,
    /// Transconductance parameter `KP` in A/V^2.
    pub kp: f64,
    /// Channel-length modulation.
    pub lambda: f64,
    /// Body-effect coefficient.
    pub gamma: f64,
    /// Surface potential.
    pub phi: f64,
}

impl MosfetModel {
    pub fn nmos(vto: f64, kp: f64) -> Self {
        MosfetModel {
            kind: MosfetKind::Nmos,
            vto,
            kp,
            lambda: 0.0,
            gamma: 0.0,
            phi: 0.6,
        }
    }

    pub fn pmos(vto: f64, kp: f64) -> Self {
        MosfetModel {
            kind: MosfetKind::Pmos,
            vto,
            kp,
            lambda: 0.0,
            gamma: 0.0,
            phi: 0.6,
        }
    }

    /// True when every field is finite and the card is physically usable.
    pub fn is_valid(&self) -> bool {
        self.vto.is_finite()
            && self.kp.is_finite()
            && self.kp >= 0.0
            && self.lambda.is_finite()
            && self.gamma.is_finite()
            && self.phi.is_finite()
            && self.phi > 0.0
    }
}
