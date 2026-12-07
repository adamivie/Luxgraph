//! Canonical serialization (06 §16.6, rules C-1..C-9) and content digests.

use serde::Serialize;
use sha2::{Digest as _, Sha256 as Sha256Hasher};

use lux_model::doc::asset::Sha256;

/// A sha256 digest of canonical bytes (C-9). Same representation as asset hashes.
pub type Digest = Sha256;

/// Canonical serialization failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CanonError {
    /// NaN / ±Inf reached the writer (`E0803`; D4 should prevent it).
    #[error("non-finite float at {pointer}")]
    NonFinite {
        /// JSON pointer of the value.
        pointer: String,
    },
    /// serde failure.
    #[error("serialization failed: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Serialize `value` to canonical bytes: UTF-8, LF, 2-space indent, trailing newline,
/// declaration-order fields, sorted map keys, f32 printed as f32, `-0.0` → `0`, integral floats
/// as `1.0`, inline scalar arrays ≤ 120 columns (C-1..C-8).
///
/// # Errors
/// [`CanonError`].
pub fn to_canonical_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonError> {
    let _ = value;
    unimplemented!("owner: persistence agent")
}

/// `sha256(bytes)` (C-9 file digest).
#[must_use]
pub fn file_digest(bytes: &[u8]) -> Digest {
    let out = Sha256Hasher::digest(bytes);
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    Sha256(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_of_empty_is_the_sha256_constant() {
        assert_eq!(
            file_digest(b"").to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
