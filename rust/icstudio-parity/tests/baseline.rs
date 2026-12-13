//! Signed benchmark baseline acceptance tests: SHA-256/HMAC known answers,
//! record/parse round trip, tamper detection, missing-key behaviour, drift
//! detection, and the freshness of the recorded `.project/benchmarks` file.
//!
//! Set `ICSTUDIO_BASELINE_KEY` only when you record a signed baseline by
//! hand; the checked-in baseline is unsigned.

use std::process::Command;

use icstudio_parity::baseline::{
    self, Baseline, BaselineEntry, KEY_ENV, Signature, hex, hmac_sha256, sha256,
};
use icstudio_parity::{Audit, run_audit};

const KEY: &[u8] = b"test-baseline-key";

fn recorded() -> (Baseline, Audit) {
    let audit = run_audit();
    let baseline = Baseline::from_audit(&audit).expect("a passing run records a baseline");
    (baseline, audit)
}

#[test]
fn sha256_known_answers() {
    // FIPS 180-4 / NIST CAVS vectors.
    assert_eq!(
        hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    // A 64-byte input exercises the exact-block padding branch.
    let block = [b'a'; 64];
    assert_eq!(
        hex(&sha256(&block)),
        "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
    );
}

#[test]
fn hmac_sha256_known_answers() {
    // RFC 4231 test cases 1, 2 and 6 (the last has a key longer than a block).
    assert_eq!(
        hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    assert_eq!(
        hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert_eq!(
        hex(&hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn a_recorded_baseline_round_trips() {
    let (baseline, audit) = recorded();
    let text = baseline.render();
    let parsed = Baseline::parse(&text).expect("the rendered baseline parses");
    assert_eq!(baseline, parsed);
    assert_eq!(
        parsed.verify_signature(None).expect("unsigned verifies"),
        Signature::Unsigned
    );
    assert!(
        parsed.drift(&audit).is_empty(),
        "{:?}",
        parsed.drift(&audit)
    );
}

#[test]
fn a_signed_baseline_requires_the_same_key() {
    let (mut baseline, _) = recorded();
    baseline.sign(KEY);
    let parsed = Baseline::parse(&baseline.render()).expect("the signed baseline parses");
    assert!(parsed.signature.starts_with("hmac-sha256:"));
    assert_eq!(
        parsed
            .verify_signature(Some(KEY))
            .expect("the key verifies"),
        Signature::HmacSha256
    );
    let missing = parsed
        .verify_signature(None)
        .expect_err("a signed baseline must not verify without the key");
    assert!(missing.contains(KEY_ENV), "{missing}");
    let wrong = parsed
        .verify_signature(Some(b"another-key"))
        .expect_err("a different key must not verify");
    assert!(wrong.contains("signature mismatch"), "{wrong}");
}

#[test]
fn edits_are_detected_by_the_manifest() {
    let (baseline, _) = recorded();
    let text = baseline.render();
    assert!(text.contains("value = "), "the baseline records values");
    let tampered = text.replacen("value = ", "value = 1", 1);
    let parsed = Baseline::parse(&tampered).expect("the edited file still parses");
    let error = parsed
        .verify_manifest()
        .expect_err("an edited baseline must not verify");
    assert!(error.contains("manifest mismatch"), "{error}");
}

#[test]
fn a_forged_signature_is_detected() {
    let (mut baseline, _) = recorded();
    baseline.sign(KEY);
    let forged = baseline.render().replacen(
        &baseline.signature,
        &format!("hmac-sha256:{}", "0".repeat(64)),
        1,
    );
    let parsed = Baseline::parse(&forged).expect("the forged file still parses");
    parsed
        .verify_manifest()
        .expect("the manifest covers only the payload");
    let error = parsed
        .verify_signature(Some(KEY))
        .expect_err("a forged signature must not verify");
    assert!(error.contains("signature mismatch"), "{error}");
}

#[test]
fn drift_beyond_tolerance_is_detected() {
    let (mut baseline, audit) = recorded();
    let entry = baseline
        .checks
        .iter_mut()
        .find(|entry| entry.tolerance > 0.0)
        .expect("at least one check has a tolerance");
    let allowed = entry.tolerance * entry.value.abs().max(1.0);
    entry.value += allowed + 1.0;
    let problems = baseline.drift(&audit);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("allowed drift")),
        "{problems:?}"
    );
}

#[test]
fn a_changed_check_set_is_detected() {
    let (mut baseline, audit) = recorded();
    let removed = baseline.checks.pop().expect("the baseline has checks");
    let problems = baseline.drift(&audit);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains(&format!("{}/{}", removed.engine, removed.name))),
        "{problems:?}"
    );
    baseline.checks.push(BaselineEntry {
        engine: "ghost".to_string(),
        name: "not_in_the_registry".to_string(),
        value: 0.0,
        tolerance: 0.0,
    });
    let problems = baseline.drift(&audit);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("ghost/not_in_the_registry")),
        "{problems:?}"
    );
}

#[test]
fn the_recorded_baseline_is_fresh() {
    let path = baseline::default_baseline_path();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let recorded = Baseline::parse(&text).unwrap_or_else(|error| {
        panic!(
            "{} is invalid ({error}); rerun --record-baseline",
            path.display()
        )
    });
    recorded
        .verify_manifest()
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let audit = run_audit();
    let drift = recorded.drift(&audit);
    assert!(
        drift.is_empty(),
        "{} is stale; rerun cargo run -p icstudio-parity -- --record-baseline {}:\n{}",
        path.display(),
        baseline::BASELINE_RELATIVE_PATH,
        drift.join("\n")
    );
}

#[test]
fn the_binary_records_and_verifies_a_baseline() {
    let binary = env!("CARGO_BIN_EXE_icstudio-parity");
    let path = std::env::temp_dir().join(format!(
        "icstudio-baseline-test-{}.toml",
        std::process::id()
    ));
    let output = Command::new(binary)
        .arg("--record-baseline")
        .arg(&path)
        .output()
        .expect("the parity binary runs");
    assert!(
        output.status.success(),
        "record: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let verified = Command::new(binary)
        .arg("--verify-baseline")
        .arg(&path)
        .output()
        .expect("the parity binary runs");
    assert!(
        verified.status.success(),
        "verify: {}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert!(
        String::from_utf8_lossy(&verified.stdout).contains("signature unsigned"),
        "{}",
        String::from_utf8_lossy(&verified.stdout)
    );

    let text = std::fs::read_to_string(&path).expect("the baseline was written");
    std::fs::write(&path, text.replacen("value = ", "value = 1", 1))
        .expect("the tampered baseline is written");
    let rejected = Command::new(binary)
        .arg("--verify-baseline")
        .arg(&path)
        .output()
        .expect("the parity binary runs");
    assert!(!rejected.status.success(), "a tampered baseline must fail");
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("manifest mismatch"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let _ = std::fs::remove_file(&path);
}
