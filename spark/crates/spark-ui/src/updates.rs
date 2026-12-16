use crate::{platform::http, storage};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub const CURRENT_VERSION: &str = env!("SPARK233_RELEASE_VERSION");
pub const DISPLAY_VERSION: &str = if cfg!(debug_assertions) {
    concat!(env!("SPARK233_RELEASE_VERSION"), " (Debug)")
} else {
    CURRENT_VERSION
};
const DEFAULT_RELEASE_API: &str = "https://api.github.com/repos/bhwa233/spark233/releases";
const RELEASES: &str = "https://github.com/bhwa233/spark233/releases";
const RELEASE_TAG_PREFIX: &str = "spark233-v";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub notes: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    pub html_url: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

fn update_url(raw: &str) -> crate::storage::Result<url::Url> {
    let url = url::Url::parse(raw)?;
    // Only the in-process test server uses cleartext HTTP. Production updates
    // and release metadata require authenticated transport.
    let fixture = cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
    if (url.scheme() != "https" && !fixture)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(
            io::Error::other("Updates require an HTTPS URL without embedded credentials").into(),
        );
    }
    Ok(url)
}

pub async fn check_latest(mirror_url: &str) -> crate::storage::Result<Option<ReleaseInfo>> {
    let mirror = mirror_url.trim();
    let current = parse_version(CURRENT_VERSION)?;
    let mut latest: Option<((Version, u64), ReleaseInfo)> = None;
    // GitHub caps per_page at 100. Read subsequent pages to include every Rust release.
    const PAGE_SIZE: usize = 100;
    for page in 1.. {
        let url = if mirror.is_empty() {
            url::Url::parse(&format!(
                "{DEFAULT_RELEASE_API}?per_page={PAGE_SIZE}&page={page}"
            ))?
        } else {
            update_url(mirror)?
        };
        let mut response = http::request(
            &url,
            "GET",
            &[
                ("Accept", "application/vnd.github+json"),
                ("User-Agent", "spark233"),
            ],
            Vec::new(),
            None,
        )
        .await?;
        if !(200..300).contains(&response.status) {
            return Err(io::Error::other(format!(
                "Update server returned HTTP {}",
                response.status
            ))
            .into());
        }
        let body = response.read_all().await?;
        let releases: Vec<GithubRelease> = if mirror.is_empty() {
            serde_json::from_slice(&body)?
        } else {
            vec![serde_json::from_slice(&body)?]
        };
        let last_page = releases.len() < PAGE_SIZE;
        for release in releases {
            if release.draft
                || release.prerelease
                || !release.tag_name.starts_with(RELEASE_TAG_PREFIX)
            {
                continue;
            }
            let Some(remote) = stable_release_version(&release.tag_name) else {
                continue;
            };
            if remote <= current
                || latest
                    .as_ref()
                    .is_some_and(|(version, _)| remote <= *version)
            {
                continue;
            }
            let version = version_text(&release.tag_name);
            let setup = format!("spark233-setup-{version}.exe");
            let asset = release
                .assets
                .iter()
                .find(|asset| asset.name.eq_ignore_ascii_case(&setup))
                .or_else(|| {
                    release
                        .assets
                        .iter()
                        .find(|asset| asset.name.eq_ignore_ascii_case("spark233-setup.exe"))
                })
                .or_else(|| {
                    if mirror.is_empty() {
                        None
                    } else {
                        release
                            .assets
                            .iter()
                            .find(|asset| asset.name.eq_ignore_ascii_case("spark233.exe"))
                    }
                });
            if let Some(asset) = asset {
                update_url(&asset.browser_download_url)?;
            }
            // A mirror can distribute the binary, but it must not choose the
            // digest used to authorize it or the page opened by the Shell.
            let checksums = format!("{RELEASES}/download/{}/SHA256SUMS.txt", release.tag_name);
            let info = ReleaseInfo {
                version: version.to_owned(),
                notes: release.body,
                asset_name: asset.map(|asset| asset.name.clone()),
                asset_url: asset.map(|asset| asset.browser_download_url.clone()),
                checksums_url: Some(checksums),
                html_url: format!("{RELEASES}/tag/{}", release.tag_name),
            };
            latest = Some((remote, info));
        }
        if last_page {
            break;
        }
    }
    Ok(latest.map(|(_, info)| info))
}

fn stable_release_version(tag: &str) -> Option<(Version, u64)> {
    let text = tag.strip_prefix(RELEASE_TAG_PREFIX)?;
    let (version, revision) = parse_version(text).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    // The release script omits the first revision and uses .2, .3, ... thereafter.
    let canonical = if revision > 1 {
        format!("{version}.{revision}")
    } else {
        version.to_string()
    };
    (text == canonical).then_some((version, revision))
}

fn is_setup(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "spark233-setup.exe" || (name.starts_with("spark233-setup-") && name.ends_with(".exe"))
}

fn version_text(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix(RELEASE_TAG_PREFIX)
        .unwrap_or(tag)
        .trim_start_matches(['v', 'V'])
}

fn parse_version(tag: &str) -> crate::storage::Result<(Version, u64)> {
    let text = version_text(tag);
    if !text.contains(['-', '+']) && text.split('.').count() == 4 {
        let (date, revision) = text.rsplit_once('.').unwrap();
        return Ok((Version::parse(date)?, revision.parse()?));
    }
    Ok((Version::parse(text)?, 1))
}

fn verify_sha256_sums(sums_text: &str, filename: &str, bytes: &[u8]) -> bool {
    let expected = sums_text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        name.eq_ignore_ascii_case(filename)
            .then(|| hash.to_ascii_lowercase())
    });
    let Some(expected) = expected else {
        return false;
    };
    let digest = Sha256::digest(bytes);
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    actual == expected
}

async fn download_bytes(url_str: &str) -> crate::storage::Result<Vec<u8>> {
    let url = update_url(url_str)?;
    let mut response = http::download(&url, "spark233").await?;
    if !(200..300).contains(&response.status) {
        return Err(io::Error::other(format!(
            "Download returned HTTP {} for {url_str}",
            response.status
        ))
        .into());
    }
    let expected = response.content_length()?;
    let body = response.read_all().await?;
    // WinHTTP can return EOF on a connection closed before the advertised length.
    if expected.is_some_and(|expected| (body.len() as u64) < expected) {
        return Err(io::Error::other("The update download ended early").into());
    }
    Ok(body)
}

pub async fn download_and_stage_update(
    info: &ReleaseInfo,
    data_dir: &Path,
) -> crate::storage::Result<PathBuf> {
    let asset_url = info
        .asset_url
        .as_deref()
        .ok_or_else(|| io::Error::other("Release has no downloadable Windows asset"))?;
    let checksums_url = info.checksums_url.as_deref().ok_or_else(|| {
        io::Error::other("Release is missing SHA256SUMS.txt; refusing unverified install")
    })?;
    let raw_name = info
        .asset_name
        .as_deref()
        .or_else(|| asset_url.rsplit('/').next())
        .unwrap_or("spark233.exe");
    let filename = Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid update asset filename"))?;

    let sums_bytes = download_bytes(checksums_url).await?;
    let sums_text = String::from_utf8(sums_bytes)?;
    let asset_bytes = download_bytes(asset_url).await?;
    if !verify_sha256_sums(&sums_text, filename, &asset_bytes) {
        return Err(io::Error::other(format!("SHA-256 verification failed for {filename}")).into());
    }

    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir)?;
    let staged = updates_dir.join(filename);
    storage::write_atomic(&staged, &asset_bytes)?;

    Ok(staged)
}

pub fn launch_staged_update(staged_path: &Path, data_dir: &Path) -> crate::storage::Result<()> {
    let current = std::env::current_exe()?;
    let pid = std::process::id();
    if staged_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_setup)
    {
        Command::new(staged_path)
            .arg("--update")
            .arg(pid.to_string())
            .arg(&current)
            .current_dir(std::env::temp_dir())
            .spawn()?;
        return Ok(());
    }
    let script_path = data_dir.join("updates").join("apply-update.ps1");
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         try {{ Wait-Process -Id {pid} -ErrorAction SilentlyContinue }} catch {{}}\r\n\
         Copy-Item -LiteralPath '{}' -Destination '{}' -Force\r\n\
         Start-Process -FilePath '{}'\r\n",
        esc(staged_path),
        esc(&current),
        esc(&current)
    );
    storage::write_atomic(&script_path, script.as_bytes())?;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn update_sources_require_https_and_stable_project_tags() {
        for raw in [
            "http://mirror.example/update",
            "file:///C:/release",
            "https://user@mirror.example/",
        ] {
            assert!(update_url(raw).is_err(), "{raw}");
        }
        assert!(update_url("https://mirror.example/release").is_ok());
        for tag in [
            "v2026.12.13",
            "spark233-v2026.12.13.1",
            "spark233-v2026.12.13-rc.1",
            "spark233-v2026.12.13+test",
            "spark233-vv2026.12.13",
            "spark233-v2026.12.13.02",
        ] {
            assert!(stable_release_version(tag).is_none(), "{tag}");
        }
        assert_eq!(
            stable_release_version("spark233-v2026.12.13.10"),
            Some((Version::new(2026, 12, 13), 10))
        );
    }

    #[test]
    fn verifies_sha256_sums_and_versions() {
        assert!(parse_version("v1.2.0").unwrap() > parse_version("0.1.0").unwrap());
        assert_eq!(
            parse_version("spark233-v1.2.0").unwrap(),
            (Version::new(1, 2, 0), 1)
        );
        let ordered = [
            "0.1.0",
            "spark233-v2026.12.12",
            "2026.12.12.2",
            "2026.12.12.3",
            "2026.12.12.9",
            "2026.12.12.10",
            "2026.12.13",
        ];
        for pair in ordered.windows(2) {
            assert!(parse_version(pair[0]).unwrap() < parse_version(pair[1]).unwrap());
        }
        let bytes = b"pane-binary-fixture";
        let digest = Sha256::digest(bytes);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let sums = format!("{hex}  spark233.exe\n");
        assert!(verify_sha256_sums(&sums, "spark233.exe", bytes));
        assert!(!verify_sha256_sums(&sums, "other.exe", bytes));
    }

    #[test]
    fn downloads_and_verifies_release_asset_from_loopback() {
        let payload = b"pane-update-payload-v2".to_vec();
        let good_hex: String = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let (date, revision) = parse_version(CURRENT_VERSION).unwrap();
        let next = format!("{date}.{}", revision + 1);
        let installer = format!("spark233-setup-{next}.exe");
        let good_sums = format!("{good_hex}  {installer}\n");
        let bad_sums = format!("{:064}  {installer}\n", 0);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_srv = payload.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body: Vec<u8> = match path {
                    "/release" => serde_json::json!({
                        "tag_name": format!("spark233-v{next}"),
                        "assets": [
                            { "name": "spark233.exe", "browser_download_url": format!("http://{addr}/spark233.exe") },
                            { "name": installer, "browser_download_url": format!("http://{addr}/{installer}") },
                            { "name": "SHA256SUMS.txt", "browser_download_url": format!("http://{addr}/good-sums.txt") }
                        ]
                    })
                    .to_string()
                    .into_bytes(),
                    path if path == format!("/{installer}") => payload_srv.clone(),
                    "/good-sums.txt" => good_sums.as_bytes().to_vec(),
                    "/bad-sums.txt" => bad_sums.as_bytes().to_vec(),
                    _ => Vec::new(),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let mut good_info =
            futures_lite::future::block_on(check_latest(&format!("http://{addr}/release")))
                .unwrap()
                .unwrap();
        assert_eq!(
            good_info.html_url,
            format!("{RELEASES}/tag/spark233-v{}", good_info.version)
        );
        assert_eq!(
            good_info.checksums_url,
            Some(format!(
                "{RELEASES}/download/spark233-v{}/SHA256SUMS.txt",
                good_info.version
            ))
        );
        good_info.checksums_url = Some(format!("http://{addr}/good-sums.txt"));
        let staged =
            futures_lite::future::block_on(download_and_stage_update(&good_info, dir.path()))
                .unwrap();
        assert_eq!(fs::read(&staged).unwrap(), payload);

        let bad_info = ReleaseInfo {
            checksums_url: Some(format!("http://{addr}/bad-sums.txt")),
            ..good_info
        };
        assert!(
            futures_lite::future::block_on(download_and_stage_update(&bad_info, dir.path()))
                .is_err()
        );
        assert_eq!(fs::read(staged).unwrap(), payload);
        handle.join().unwrap();
    }
}
