//! Resume only bytes belonging to the same verified release. A partial file
//! is never executable and never promoted until its entire SHA-256 matches.
use super::*;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicU8, Ordering},
};

pub(super) const PAUSE: u8 = 1;
pub(super) const CANCEL: u8 = 2;
pub(super) static STOP: AtomicU8 = AtomicU8::new(0);
pub(super) const RETRIES: u8 = 3;

fn stopped() -> bool {
    STOP.load(Ordering::Acquire) != 0
}

pub(super) fn clear(dir: &Path) -> io::Result<()> {
    for name in ["installer.part", "installer.meta", "paused"] {
        if let Err(e) = fs::remove_file(dir.join(name))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

pub(super) fn saved(dir: &Path) -> u64 {
    fs::metadata(dir.join("installer.part")).map_or(0, |m| m.len())
}

pub(super) fn record(dir: &Path, detail: &str) {
    let path = dir.join("update.log");
    let _ = fs::create_dir_all(dir);
    let truncate = path.metadata().is_ok_and(|m| m.len() > 65536);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .open(path)
    {
        let _ = writeln!(file, "{:?} {VERSION} {detail}", std::time::SystemTime::now());
    }
}

fn identity(dir: &Path, offer: &Offer) -> io::Result<u64> {
    fs::create_dir_all(dir)?;
    let meta = dir.join("installer.meta");
    let key = format!("{} {} {}", offer.version, offer.size, offer.sha256);
    if fs::read_to_string(&meta).ok().as_ref() != Some(&key) || saved(dir) > offer.size {
        clear(dir)?;
        fs::write(meta, key)?;
    }
    Ok(saved(dir))
}

fn network(error: windows::core::Error) -> String {
    let code = error.code();
    if code == windows::Win32::Foundation::ERROR_TIMEOUT.to_hresult() {
        format!("{} · 45 s · 0x{:08X}", tr("Request timed out"), code.0)
    } else {
        format!("{} · 0x{:08X}", error.message(), code.0)
    }
}

fn disk(e: io::Error) -> String {
    format!("{} · {e}", tr("Local file error"))
}

pub(super) fn retry<T>(
    mut attempt: impl FnMut() -> Result<T, String>,
    report: &impl Fn(Status),
    delay: Duration,
    stage: &str,
    dir: &Path,
) -> Result<T, String> {
    for n in 0..=RETRIES {
        if stopped() {
            return Err(String::new());
        }
        let error = match attempt() {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        if stopped() {
            return Err(String::new());
        }
        let detail = format!("{stage} · {error}");
        record(dir, &detail);
        if n == RETRIES
            || error.starts_with(tr("Local file error"))
            || error.starts_with("HTTP 4") && !error.starts_with("HTTP 408") && !error.starts_with("HTTP 429")
        {
            return Err(detail);
        }
        let until = Instant::now() + delay * (1 << n);
        let bytes = saved(dir);
        let mut last = None;
        loop {
            if stopped() {
                return Err(String::new());
            }
            let left = until.saturating_duration_since(Instant::now());
            let seconds = (left.as_secs_f64().ceil() as u64).max(1);
            if last != Some(seconds) {
                report(Status::Retrying(n + 1, detail.clone(), bytes, seconds));
                last = Some(seconds);
            }
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
    unreachable!()
}

pub(super) fn manifest(report: &impl Fn(Status), dir: &Path) -> Result<Vec<u8>, String> {
    retry(
        || {
            report(Status::Looking);
            let net = Net::new().map_err(network)?;
            let mut stream = net
                .stream(
                    FEED_OVERRIDE.unwrap_or(MANIFEST),
                    0,
                    Instant::now() + Duration::from_secs(45),
                    stopped,
                )
                .map_err(network)?;
            let code = stream.status().map_err(network)?;
            if code != 200 {
                return Err(format!("HTTP {code}"));
            }
            let mut out = Vec::new();
            loop {
                let part = stream.next(stopped).map_err(network)?;
                if part.is_empty() {
                    break;
                }
                if out.len() + part.len() > 16384 {
                    return Err("update.json > 16 KB".into());
                }
                out.extend(part);
            }
            if out.is_empty() {
                return Err("update.json · 0 B".into());
            }
            Ok(out)
        },
        report,
        Duration::from_secs(2),
        "GitHub · update.json",
        dir,
    )
}

fn attempt(dir: &Path, offer: &Offer, url: &str, report: &impl Fn(Status)) -> Result<(), String> {
    let mut offset = identity(dir, offer).map_err(disk)?;
    if offset == offer.size {
        return Ok(());
    }
    let progress = |bytes, speed| {
        report(Status::Downloading {
            version: offer.version.clone(),
            bytes,
            total: offer.size,
            speed,
        })
    };
    progress(offset, 0);
    let net = Net::new().map_err(network)?;
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut stream = net.stream(url, offset, deadline, stopped).map_err(network)?;
    let code = stream.status().map_err(network)?;
    match code {
        200 => offset = 0, // server ignored Range, truncate before the first write
        206 if stream.range().ok() == Some((offset, offer.size - 1, offer.size)) => {}
        206 | 416 => {
            clear(dir).map_err(disk)?;
            return Err(format!("Content-Range · HTTP {code}"));
        }
        _ => return Err(format!("HTTP {code}")),
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .append(offset > 0)
        .open(dir.join("installer.part"))
        .map_err(disk)?;
    let start = Instant::now();
    let mut last = start;
    let mut bytes = offset;
    while bytes < offer.size {
        let chunk = stream.next(stopped).map_err(|e| {
            if Instant::now() >= deadline {
                format!("{} · 600 s · 0x{:08X}", tr("Request timed out"), e.code().0)
            } else {
                network(e)
            }
        })?;
        if chunk.is_empty() {
            return Err(format!("{} · {bytes}/{} B", tr("Download interrupted"), offer.size));
        }
        if bytes + chunk.len() as u64 > offer.size {
            return Err("Content-Length > update.json".into());
        }
        file.write_all(&chunk).map_err(disk)?;
        bytes += chunk.len() as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            progress(bytes, ((bytes - offset) as f64 / start.elapsed().as_secs_f64()) as u64);
            last = Instant::now();
        }
    }
    file.sync_all().map_err(disk)
}

pub(super) fn package(dir: &Path, offer: &Offer, url: &str, report: &impl Fn(Status)) -> Result<(), String> {
    retry(|| attempt(dir, offer, url, report), report, Duration::from_secs(2), PACKAGE, dir)?;
    if stopped() {
        return Err(String::new());
    }
    report(Status::Verifying);
    let temp = dir.join("installer.part");
    if !offer.matches(&fs::read(&temp).map_err(disk)?) {
        clear(dir).map_err(disk)?;
        return Err(format!("{} · SHA-256", tr("Update verification failed")));
    }
    fs::rename(temp, dir.join(PACKAGE)).map_err(disk)?;
    let _ = clear(dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, net::TcpListener};

    fn scratch(name: &str) -> PathBuf {
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED)
                .ok()
                .unwrap();
        }
        let dir = std::env::temp_dir().join(format!(
            "perch-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn reply(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        (
            url,
            std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    headers.push(byte[0]);
                }
                socket.write_all(response.as_bytes()).unwrap();
                String::from_utf8(headers).unwrap().to_lowercase()
            }),
        )
    }

    #[test]
    fn interrupted_stream_resumes_only_matching_ranges() {
        let dir = scratch("range");
        let offer = offer::sample_offer(b"abcdef");
        let (url, worker) = reply("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc");
        assert!(attempt(&dir, &offer, &url, &|_| {}).is_err());
        worker.join().unwrap();
        assert_eq!(saved(&dir), 3);
        let (url, worker) =
            reply("HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nConnection: close\r\n\r\ndef");
        package(&dir, &offer, &url, &|_| {}).unwrap();
        assert!(worker.join().unwrap().contains("range: bytes=3-"));
        assert_eq!(fs::read(dir.join(PACKAGE)).unwrap(), b"abcdef");
        assert_eq!(saved(&dir), 0);
        fs::remove_file(dir.join(PACKAGE)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn full_response_replaces_partial_and_mismatches_are_discarded() {
        let dir = scratch("full");
        let offer = offer::sample_offer(b"abcdef");
        let seed = || {
            identity(&dir, &offer).unwrap();
            fs::write(dir.join("installer.part"), b"xyz").unwrap();
        };
        seed();
        let (url, worker) =
            reply("HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 2-4/6\r\nConnection: close\r\n\r\ndef");
        assert!(attempt(&dir, &offer, &url, &|_| {}).is_err());
        worker.join().unwrap();
        assert_eq!(saved(&dir), 0);
        seed();
        let (url, worker) = reply("HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef");
        package(&dir, &offer, &url, &|_| {}).unwrap();
        worker.join().unwrap();
        seed();
        assert_eq!(identity(&dir, &offer::sample_offer(b"123456")).unwrap(), 0);
        seed();
        fs::write(dir.join("installer.part"), b"123456").unwrap();
        assert!(package(&dir, &offer, &url, &|_| {}).is_err());
        assert_eq!(saved(&dir), 0);
        assert_eq!(fs::read(dir.join(PACKAGE)).unwrap(), b"abcdef");
        fs::remove_file(dir.join(PACKAGE)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    #[ignore = "live GitHub smoke test, run alone with a published signed feed"]
    fn github_resume() {
        let dir = scratch("github");
        let data = manifest(&|_| {}, &dir).unwrap();
        let Found::Newer(offer) = offer::read(serde_json::from_slice(&data).unwrap(), [0; 4]) else {
            panic!("signature")
        };
        let url = format!("{PAGE}/releases/download/v{}/{PACKAGE}", offer.version);
        let pause = |s| {
            if let Status::Downloading { bytes, .. } = s
                && bytes >= 1_000_000
            {
                STOP.store(PAUSE, Ordering::Release);
            }
        };
        assert!(package(&dir, &offer, &url, &pause).is_err());
        assert_eq!(STOP.swap(0, Ordering::AcqRel), PAUSE);
        let offset = saved(&dir);
        assert!(offset > 0 && offset < offer.size);
        println!("paused {offset}/{}", offer.size);
        let progress = |s| match s {
            Status::Retrying(_, error, ..) => println!("retry {error}"),
            Status::Downloading { bytes, .. } => assert!(bytes >= offset),
            _ => {}
        };
        package(&dir, &offer, &url, &progress).unwrap();
        assert!(offer.matches(&fs::read(dir.join(PACKAGE)).unwrap()));
        fs::remove_file(dir.join(PACKAGE)).unwrap();
        let _ = fs::remove_file(dir.join("update.log"));
        fs::remove_dir(dir).unwrap();
    }
}
