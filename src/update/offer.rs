//! GitHub Release selection and SHA-256 verification for updates from
//! `bhwa233/PixelPerch`. Nothing is staged unless its SHA-256 matches the
//! `SHA256SUMS.txt` published alongside the release over HTTPS.

use serde::Deserialize;
use windows::Win32::Security::Cryptography::{BCRYPT_ALG_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

/// Maximum accepted size of `spark.zip` (250 MB).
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
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// A verified offer of a newer release package.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub checksums_url: String,
    pub sha256: String,
}

/// What became of a look at the GitHub releases feed.
#[derive(Debug, PartialEq)]
pub enum Found {
    Newer(Offer),
    Latest,
    /// Malformed response or untrusted URLs.
    Refused,
}

pub fn is_allowed_url(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.contains('@') {
        return false;
    }
    if raw.starts_with("https://") {
        return true;
    }
    cfg!(test) && raw.starts_with("http://127.0.0.1")
}

fn find_package_asset<'a>(assets: &'a [GithubAsset], version: &str) -> Option<&'a GithubAsset> {
    let versioned = format!("spark-{version}.zip");
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("spark.zip"))
        .or_else(|| assets.iter().find(|a| a.name.eq_ignore_ascii_case(&versioned)))
        .or_else(|| assets.iter().find(|a| a.name.eq_ignore_ascii_case("spark-portable-x64.zip")))
}

/// Selects the highest stable release newer than `now` from a GitHub Releases API JSON response
/// (either a JSON array of releases or a single release object).
pub fn select(json: serde_json::Value, now: Version, download_base: Option<&str>) -> Found {
    let releases: Vec<GithubRelease> = if json.is_array() {
        match serde_json::from_value(json) {
            Ok(list) => list,
            Err(_) => return Found::Refused,
        }
    } else if json.is_object() {
        match serde_json::from_value(json) {
            Ok(one) => vec![one],
            Err(_) => return Found::Refused,
        }
    } else {
        return Found::Refused;
    };

    let mut best: Option<(Version, Offer)> = None;
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Some(ver) = version_of(&release.tag_name) else {
            continue;
        };
        if ver <= now || best.as_ref().is_some_and(|(v, _)| ver <= *v) {
            continue;
        }
        let version = version_text(&release.tag_name).to_owned();
        let Some(asset) = find_package_asset(&release.assets, &version) else {
            continue;
        };
        if !is_allowed_url(&asset.browser_download_url) {
            continue;
        }
        let checksums_url = match download_base {
            Some(base) => format!("{base}{}/SHA256SUMS.txt", release.tag_name),
            None => match release.assets.iter().find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt")) {
                Some(sum) if is_allowed_url(&sum.browser_download_url) => sum.browser_download_url.clone(),
                _ => continue,
            },
        };
        if !is_allowed_url(&checksums_url) {
            continue;
        }
        best = Some((
            ver,
            Offer {
                version,
                tag: release.tag_name,
                asset_name: asset.name.clone(),
                asset_url: asset.browser_download_url.clone(),
                checksums_url,
                sha256: String::new(),
            },
        ));
    }

    match best {
        Some((_, offer)) => Found::Newer(offer),
        None => Found::Latest,
    }
}

/// Extracts the expected 64-char lowercase hex SHA-256 digest for `filename` from `SHA256SUMS.txt`.
pub fn parse_sha256_sum(sums_text: &str, filename: &str) -> Option<String> {
    sums_text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if !name.eq_ignore_ascii_case(filename) {
            return None;
        }
        let hex = hash.to_ascii_lowercase();
        (hex.len() == 64 && unhex(&hex).is_some()).then_some(hex)
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().as_bytes();
    (s.len() % 2 == 0).then_some(())?;
    s.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

pub fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_ALG_HANDLE(BCRYPT_SHA256_ALG_HANDLE.0), None, data, &mut out) }.is_ok().then_some(out)
}

impl Offer {
    /// Verifies that `file` is within `MAX_SIZE` and its SHA-256 matches `self.sha256`.
    pub fn matches(&self, file: &[u8]) -> bool {
        if file.len() as u64 > MAX_SIZE || self.sha256.len() != 64 {
            return false;
        }
        let Some(expected) = unhex(&self.sha256) else { return false };
        sha256(file).is_some_and(|actual| expected.as_slice() == actual.as_slice())
    }
}

#[cfg(test)]
pub fn sample_offer(payload: &[u8]) -> Offer {
    let digest = sha256(payload).unwrap();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Offer {
        version: "2099.1.1.1".into(),
        tag: "v2099.1.1.1".into(),
        asset_name: "spark.zip".into(),
        asset_url: "https://github.com/bhwa233/PixelPerch/releases/download/v2099.1.1.1/spark.zip".into(),
        checksums_url: "https://github.com/bhwa233/PixelPerch/releases/download/v2099.1.1.1/SHA256SUMS.txt".into(),
        sha256: hex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_versions_compare_by_number() {
        let ordered = [
            "1.3.0",
            "2026.12.16",
            "v2026.12.16.1",
            "2026.12.16.2",
            "2026.12.16.10",
            "2026.12.17.1",
            "2027.1.1.1",
        ];
        for pair in ordered.windows(2) {
            assert!(version_of(pair[0]) < version_of(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        for bad in ["", "1.0", "2026.12.16.1-rc.1", "2026.12.16.01", "2026.12.16.1.2"] {
            assert!(version_of(bad).is_none(), "{bad}");
        }
        assert_ne!(current(), [0, 0, 0, 0]);
    }

    #[test]
    fn selects_highest_stable_release_with_spark_zip() {
        let json = serde_json::json!([
            {
                "tag_name": "v2026.12.16.3",
                "prerelease": true,
                "assets": [{ "name": "spark.zip", "browser_download_url": "https://github.com/bhwa233/PixelPerch/releases/download/v2026.12.16.3/spark.zip" }]
            },
            {
                "tag_name": "v2026.12.16.2",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "spark.zip", "browser_download_url": "https://github.com/bhwa233/PixelPerch/releases/download/v2026.12.16.2/spark.zip" }]
            },
            {
                "tag_name": "v2026.12.16.1",
                "assets": [{ "name": "spark.zip", "browser_download_url": "https://github.com/bhwa233/PixelPerch/releases/download/v2026.12.16.1/spark.zip" }]
            }
        ]);
        let Found::Newer(o) = select(json.clone(), [2026, 12, 16, 1], Some("https://github.com/bhwa233/PixelPerch/releases/download/")) else {
            panic!("expected newer release");
        };
        assert_eq!(o.version, "2026.12.16.2");
        assert_eq!(o.asset_name, "spark.zip");
        assert_eq!(o.checksums_url, "https://github.com/bhwa233/PixelPerch/releases/download/v2026.12.16.2/SHA256SUMS.txt");

        assert_eq!(
            select(json, [2026, 12, 16, 2], Some("https://github.com/bhwa233/PixelPerch/releases/download/")),
            Found::Latest
        );
    }

    #[test]
    fn verifies_sha256_sums_and_rejects_bad_payloads() {
        let payload = b"spark-zip-payload";
        let offer = sample_offer(payload);
        let sums = format!("{}  *spark.zip\n", offer.sha256);
        assert_eq!(parse_sha256_sum(&sums, "spark.zip").as_deref(), Some(offer.sha256.as_str()));
        assert_eq!(parse_sha256_sum(&sums, "other.zip"), None);
        assert!(offer.matches(payload));
        assert!(!offer.matches(b"tampered"));
    }

    #[test]
    fn refuses_non_https_urls() {
        assert!(!is_allowed_url("http://evil.example/spark.zip"));
        assert!(!is_allowed_url("https://user@github.com/spark.zip"));
        assert!(is_allowed_url("https://github.com/bhwa233/PixelPerch/releases/download/v2026.12.16.2/spark.zip"));
    }
}
