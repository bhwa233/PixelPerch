//! What a release says about its setup file, and whether to believe it: only
//! with a signature of the project's own key (scripts/sign-update.ps1).

use serde::Deserialize;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_ECDSA_PUBLIC_P256_MAGIC, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_SHA256_ALG_HANDLE,
    BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
};

/// The key's public half: X and Y, in hex.
const KEY: &str = include_str!("../../res/update-key.txt");
/// Maximum accepted size of `the installer` (250 MB).
pub const MAX_SIZE: u64 = 250 * 1024 * 1024;

/// Numeric version tuple: `[year, month, day, revision]` (or `[major, minor, patch, 0]`).
pub type Version = [u32; 4];

/// Parses `YYYY.MM.DD.N` (e.g. `2026.12.16.1`) or 3-part `YYYY.MM.DD` (revision 0),
/// with an optional leading `v`/`V`. Rejects prereleases, build metadata, and non-numeric tags.
pub fn version_of(s: &str) -> Option<Version> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    if s.is_empty() || s.contains(['-', '+']) {
        return None;
    }
    let parts: Vec<u32> = s
        .split('.')
        .map(|p| {
            if p.is_empty() || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            p.parse().ok()
        })
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [a, b, c] => Some([*a, *b, *c, 0]),
        [a, b, c, d] => Some([*a, *b, *c, *d]),
        _ => None,
    }
}

/// Returns the canonical version string without a leading `v`/`V`.
pub fn version_text(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix('v').or_else(|| tag.strip_prefix('V')).unwrap_or(tag)
}

/// This program's own version.
pub fn current() -> Version {
    version_of(super::VERSION).unwrap_or_default()
}

#[derive(Deserialize)]
struct Raw {
    version: String,
    size: u64,
    sha256: String,
    signature: String,
}

/// A believed offer of a newer version.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: String,
    pub(super) size: u64,
    pub(super) sha256: String,
}

fn signed_text(r: &Raw) -> String {
    format!("PixelPerch update\n{}\n{}\n{}", r.version, r.size, r.sha256)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().as_bytes();
    (s.len() % 2 == 0).then_some(())?;
    s.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_ALG_HANDLE(BCRYPT_SHA256_ALG_HANDLE.0), None, data, &mut out) }.is_ok().then_some(out)
}

fn signed_by(key: &str, text: &[u8], signature: &str) -> bool {
    let (Some(point), Some(sig), Some(hash)) = (unhex(key), unhex(signature), sha256(text)) else { return false };
    if point.len() != 64 || sig.len() != 64 {
        return false;
    }
    let blob = [&BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes()[..], &32u32.to_le_bytes(), &point].concat();
    unsafe {
        let mut k = BCRYPT_KEY_HANDLE::default();
        if BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut k, &blob, 0).is_err() {
            return false;
        }
        let good = BCryptVerifySignature(k, None, &hash, &sig, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(k);
        good
    }
}

/// The offer in `json`, if it is the project's own.
fn believed(json: serde_json::Value) -> Option<Raw> {
    let r: Raw = serde_json::from_value(json).ok()?;
    (r.size > 0 && r.size <= MAX_SIZE && r.sha256.len() == 64 && unhex(&r.sha256).is_some() && signed_by(KEY, signed_text(&r).as_bytes(), &r.signature)).then_some(r)
}

/// What became of a look at the newest release.
#[derive(Debug, PartialEq)]
pub enum Found {
    Newer(Offer),
    Latest,
    /// Not signed by the project, or not an offer at all.
    Refused,
}

pub fn read(json: serde_json::Value, now: Version) -> Found {
    match believed(json) {
        None => Found::Refused,
        Some(r) => match version_of(&r.version) {
            Some(v) if v > now => Found::Newer(Offer { version: r.version, size: r.size, sha256: r.sha256 }),
            Some(_) => Found::Latest,
            None => Found::Refused,
        },
    }
}

impl Offer {
    /// `file` is the very setup file the offer is about.
    pub fn matches(&self, file: &[u8]) -> bool {
        file.len() as u64 == self.size && sha256(file).is_some_and(|h| unhex(&self.sha256).as_deref() == Some(&h[..]))
    }
}

#[cfg(test)]
pub fn sample_offer(payload: &[u8]) -> Offer {
    let digest = sha256(payload).unwrap();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Offer {
        version: "2099.1.1.1".into(),
        size: payload.len() as u64, sha256: hex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_revisions_compare_numerically() {
        assert!(version_of("2026.12.17.10") > version_of("2026.12.17.9"));
        assert!(version_of("2026.12.17.2-beta").is_none());
        assert_ne!(current(), [0; 4]);
    }

    #[test]
    fn a_signed_manifest_binds_version_size_and_bytes() {
        let json: serde_json::Value = serde_json::from_str(include_str!("fixture.json")).unwrap();
        let Found::Newer(o) = read(json.clone(), [0; 4]) else { panic!("signature rejected") };
        assert!(o.matches(b"test installer"));
        assert!(!o.matches(b"test installeR"));
        assert_eq!(read(json.clone(), version_of(&o.version).unwrap()), Found::Latest);
        for (field, value) in [("version", serde_json::json!("2099.1.1.1")), ("size", serde_json::json!(42)), ("sha256", serde_json::json!("0".repeat(64)))] {
            let mut changed = json.clone();
            changed[field] = value;
            assert_eq!(read(changed, [0; 4]), Found::Refused);
        }
    }
}
