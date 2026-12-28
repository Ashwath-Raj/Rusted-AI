//! FIPS 180-4 SHA-256 digest and [`ContentHash`] representation.
//! The workspace, guest transport and model verifier share the pinned sha2 crate.
use sha2::Digest;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read};

/// Prefix used for all SHA-256 content digests in workspace manifests.
pub const SHA256_PREFIX: &str = "sha256:";

/// Lowercase 64-character hex SHA-256 digest prefixed with `sha256:`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ContentHash(String);

impl ContentHash {
    /// Computes the SHA-256 [`ContentHash`] of an in-memory byte slice.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        Self::from_digest(hasher.finalize())
    }

    /// Computes the SHA-256 [`ContentHash`] by streaming from `reader`.
    pub fn from_reader<R: Read>(reader: &mut R) -> io::Result<Self> {
        let mut hasher = Sha256::new();
        let mut buf = [0_u8; 16 * 1024];
        loop {
            let read = reader.read(&mut buf)?;
            if read == 0 {
                break;
            }
            if let Some(chunk) = buf.get(..read) {
                hasher.update(chunk);
            }
        }
        Ok(Self::from_digest(hasher.finalize()))
    }

    /// Formats a raw 32-byte SHA-256 digest as `sha256:<64-hex>`.
    #[must_use]
    pub fn from_digest(digest: [u8; 32]) -> Self {
        let mut out = String::with_capacity(SHA256_PREFIX.len() + 64);
        out.push_str(SHA256_PREFIX);
        for byte in digest {
            let hi = usize::from(byte >> 4);
            let lo = usize::from(byte & 0x0f);
            out.push(HEX_LOWER[hi]);
            out.push(HEX_LOWER[lo]);
        }
        Self(out)
    }

    /// Parses and validates a `sha256:<64-lowercase-hex>` string.
    pub fn parse(raw: impl Into<String>) -> Result<Self, ContentHashError> {
        let value = raw.into();
        Self::try_from(value)
    }

    /// Returns the digest string (`sha256:<64-hex>`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<ContentHash> for String {
    fn from(value: ContentHash) -> Self {
        value.0
    }
}

impl TryFrom<String> for ContentHash {
    type Error = ContentHashError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let Some(hex_part) = value.strip_prefix(SHA256_PREFIX) else {
            return Err(ContentHashError::InvalidFormat(value));
        };
        if hex_part.len() != 64
            || !hex_part
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ContentHashError::InvalidFormat(value));
        }
        Ok(Self(value))
    }
}

/// Validation error returned when parsing a [`ContentHash`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContentHashError {
    /// Input did not match `sha256:<64-lowercase-hex>`.
    #[error("invalid content hash '{0}': expected 'sha256:<64-lowercase-hex>'")]
    InvalidFormat(String),
}

const HEX_LOWER: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
];

/// Incremental SHA-256 with a const constructor for existing broker clients.
#[derive(Debug, Clone, Default)]
pub struct Sha256(Option<sha2::Sha256>);

impl Sha256 {
    /// Start an empty digest without allocating.
    #[must_use]
    pub const fn new() -> Self {
        Self(None)
    }

    /// Add bytes to the running digest.
    pub fn update(&mut self, data: &[u8]) {
        self.0.get_or_insert_with(sha2::Sha256::new).update(data);
    }

    /// Finish and return the raw digest.
    #[must_use]
    pub fn finalize(self) -> [u8; 32] {
        self.0.unwrap_or_default().finalize().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_empty_vector() {
        let hash = ContentHash::from_bytes(b"");
        assert_eq!(
            hash.as_str(),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn sha256_abc_vector() {
        let hash = ContentHash::from_bytes(b"abc");
        assert_eq!(
            hash.as_str(),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_multi_block_vector() {
        let hash =
            ContentHash::from_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            hash.as_str(),
            "sha256:248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
