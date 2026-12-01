//! Canonical digest (numeric.json#canonical_digest): sorted-key compact JSON, sha256.
//! Relies on serde_json's default BTreeMap map (never enable `preserve_order`).
use serde::Serialize;
use sha2::{Digest, Sha256};

pub fn canonical_json(v: &serde_json::Value) -> String {
    // `Value`'s Display is infallible compact JSON with keys in BTreeMap (code point) order.
    v.to_string()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// "sha256:<hex>" of the canonical JSON form.
///
/// # Panics
/// If `v` cannot be represented as JSON (non-string map keys), which is a programming error.
pub fn canonical_digest<T: Serialize>(v: &T) -> String {
    let value = serde_json::to_value(v).expect("digest input must be JSON-representable");
    format!("sha256:{}", sha256_hex(canonical_json(&value).as_bytes()))
}
