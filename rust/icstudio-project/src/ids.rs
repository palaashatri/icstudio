//! `Project.FORMAT_VERSION` + `ProjectIds` deterministic identity derivation.

use crate::ObjectId;

/// `Project.FORMAT_VERSION`.
pub const PROJECT_FORMAT_VERSION: u32 = 1;

const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const HIGH_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const LOW_OFFSET: u64 = 0x8422_2325_cbf2_9ce4;

/// `ProjectIds`.
pub struct ProjectIds;

impl ProjectIds {
    /// `ProjectIds.derive(parent, path)`: `hash(parent.toHex() + ":" + path)`.
    pub fn derive(parent: ObjectId, path: &str) -> ObjectId {
        Self::hash(&format!("{}:{}", parent.to_hex(), path))
    }

    /// `ProjectIds.hash`: two FNV-1a-64 passes with different offset basis, UTF-8.
    pub fn hash(value: &str) -> ObjectId {
        let bytes = value.as_bytes();
        ObjectId::new(fnv1a64(bytes, HIGH_OFFSET), fnv1a64(bytes, LOW_OFFSET))
    }
}

fn fnv1a64(bytes: &[u8], offset: u64) -> u64 {
    let mut hash = offset;
    for &byte in bytes {
        hash ^= byte as u64; // Byte.toUnsignedLong
        hash = hash.wrapping_mul(FNV_PRIME); // Java long wraps
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_matches_reference_offset_behaviour() {
        // FNV-1a 64 of "" with offset basis returns offset; sanity on known vector:
        // FNV-1a-64("a") with standard offset 0xcbf29ce484222325 == 0xaf63dc4c8601ec8c
        let h = fnv1a64(b"a", HIGH_OFFSET);
        assert_eq!(h, 0xaf63_dc4c_8601_ec8c);
    }
}
