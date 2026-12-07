//! Platform services for the Rust ICStudio stack.
//!
//! Rust port of `dev.icstudio.platform` per ADR-0002: a strict RFC 8259 JSON
//! reader for evidence and protocol files, programme-evidence services (truth
//! score, capability report, checkpoints, resume checks) and the CycloneDX
//! dependency-licence policy. No `unsafe`.

pub mod evidence;
pub mod json;
pub mod licence;
pub mod text;

pub use evidence::{
    CAPABILITIES_PATH, CHECKPOINT_DIRECTORY, EvidenceError, MCP_LOCK_PATH, MCP_PROTOCOL_VERSION,
    ProgrammeEvidence, TRUTH_PATH,
};
pub use json::{
    JsonError, JsonObject, JsonValue, Member, Members, escape, parse, parse_top_level_members,
};
pub use licence::LicencePolicy;
pub use text::{lines, split_whitespace, trim};
