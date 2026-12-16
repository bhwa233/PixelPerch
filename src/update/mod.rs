//! Updates from `bhwa233/PixelPerch` releases on GitHub: looked for every ten
//! minutes, fetched, verified against `SHA256SUMS.txt` over HTTPS, and applied
//! when the user says so. The copy from the Microsoft Store does none of this.

pub mod offer;

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::config::data_dir;
use crate::events::{AppEvent, EventSender};
use crate::i18n::tr;
use crate::log;
use crate::net::{self, Net};
use crate::setup::install;
use crate::store::STORE;
use crate::window::tray::TrayCommand;
use offer::{Found, Offer};

pub const VERSION: &str = env!("PIXELPERCH_VERSION");
pub const PAGE: &str = "https://github.com/bhwa233/PixelPerch";
pub const SPONSOR: &str = "https://github.com/bhwa233/PixelPerch";
/// Where the GitHub Releases feed is read from. Set while building to test
/// updates against a local feed.
const FEED_OVERRIDE: Option<&str> = option_env!("PIXELPERCH_FEED");
const RELEASES_API: &str = "https://api.github.com/repos/bhwa233/PixelPerch/releases?per_page=30";
const RELEASES_DOWNLOAD: &str = "https://github.com/bhwa233/PixelPerch/releases/download/";
const PACKAGE: &str = "spark.zip";
const MAX_SUMS_BYTES: u32 = 256 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EVERY: Duration = Duration::from_secs(10 * 60);
/// After signing in, the network takes a moment.
const FIRST: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Unknown,
    Looking,
    Latest,
    /// Fetched and verified; it can be put in place.
    Ready(Offer),
    Trouble,
}

thread_local! {
    /// The looking thread, and whether it looks by itself.
    static THREAD: RefCell<Option<(bool, Sender<()>)>> = const { RefCell::new(None) };
    static TO_APP: RefCell<Option<EventSender>> = const { RefCell::new(None) };
    static STATUS: RefCell<Status> = const { RefCell::new(Status::Unknown) };
}

fn folder() -> PathBuf {
    data_dir().join("update")
}

fn temp_update_dir() -> PathBuf {
    std::env::temp_dir().join("pixelperch-update")
}

/// UI thread: starts looking, or only when asked to (`by_itself` off).
pub fn sync(by_itself: bool, tx: &EventSender) {
    if STORE {
        return;
    }
    TO_APP.set(Some(tx.clone()));
    THREAD.with_borrow_mut(|t| {
        if t.as_ref().is_some_and(|(b, _)| *b == by_itself) {
            return;
        }
        let (ask, asked) = channel();
        let tx = tx.clone();
        net::spawn("update", move || run(&tx, &asked, by_itself));
        // The one before ends as its sender goes.
        *t = Some((by_itself, ask));
    });
}

/// Where things stand, for the Settings window.
pub fn status() -> Status {
    STATUS.with_borrow(Clone::clone)
}

/// The user wants to know now.
pub fn check_now() {
    if STORE {
        return crate::controls::system::open("ms-windows-store://downloadsandupdates");
    }
    let sent = THREAD.with_borrow(|t| t.as_ref().is_some_and(|(_, ask)| ask.send(()).is_ok()));
    if sent && !matches!(status(), Status::Ready(_)) {
        STATUS.set(Status::Looking);
    }
}

/// From the Settings window: the app is to do it.
pub fn ask_install() {
    TO_APP.with_borrow(|t| {
        if let Some(tx) = t {
            tx.send(AppEvent::Run(TrayCommand::Update));
        }
    });
}

/// News from the thread. True: an update has just become ready.
pub fn note(now: Status) -> bool {
    let was = STATUS.replace(now.clone());
    matches!(now, Status::Ready(_)) && was != now
}

/// What to say after looking: a fetched update stays there without a network.
fn after(found: Option<Status>, ready: &Option<Offer>) -> Status {
    match (found, ready) {
        (Some(s @ Status::Ready(_)), _) => s,
        (_, Some(o)) => Status::Ready(o.clone()),
        (Some(s), None) => s,
        (None, None) => Status::Trouble,
    }
}

fn run(tx: &EventSender, asked: &Receiver<()>, by_itself: bool) {
    let mut ready: Option<Offer> = None;
    let mut wait = FIRST;
    loop {
        let next = if by_itself { asked.recv_timeout(wait) } else { asked.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        if next == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        wait = EVERY;
        let found = look(&ready).inspect_err(|e| log::debug(&format!("update: {e}"))).ok();
        let now = after(found, &ready);
        if let Status::Ready(o) = &now {
            ready = Some(o.clone());
        }
        tx.send(AppEvent::Update(now));
    }
}

/// The staged package that lies there, if it still matches `offer`.
fn fetched(offer: &Offer) -> Option<Vec<u8>> {
    std::fs::read(folder().join(PACKAGE)).ok().filter(|f| offer.matches(f))
}

/// Looks at the GitHub releases, verifies `SHA256SUMS.txt`, and fetches `spark.zip` if newer.
fn look(ready: &Option<Offer>) -> Result<Status, String> {
    let net = Net::new().map_err(|e| e.to_string())?;
    let api_url = FEED_OVERRIDE.unwrap_or(RELEASES_API);
    let download_base = if FEED_OVERRIDE.is_some() { None } else { Some(RELEASES_DOWNLOAD) };
    let json = net.json(api_url).map_err(|e| e.to_string())?.ok_or("no release to be found")?;
    let mut offer = match offer::select(json, offer::current(), download_base) {
        Found::Latest => return Ok(Status::Latest),
        Found::Refused => return Err("the release feed could not be read".into()),
        Found::Newer(o) => o,
    };
    let sums_bytes = net
        .bytes_up_to(&offer.checksums_url, MAX_SUMS_BYTES)
        .map_err(|e| e.to_string())?
        .ok_or("the release has no SHA256SUMS.txt")?;
    let sums_text = String::from_utf8(sums_bytes).map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_string())?;
    offer.sha256 = offer::parse_sha256_sum(&sums_text, &offer.asset_name).ok_or("SHA256SUMS.txt has no matching entry")?;
    if ready.as_ref() == Some(&offer) && fetched(&offer).is_some() {
        return Ok(Status::Ready(offer));
    }
    let file = net
        .bytes_up_to(&offer.asset_url, offer::MAX_SIZE as u32)
        .map_err(|e| e.to_string())?
        .ok_or("the release package could not be downloaded")?;
    if !offer.matches(&file) {
        return Err("the downloaded package failed SHA-256 verification".into());
    }
    std::fs::create_dir_all(folder())
        .and_then(|_| std::fs::write(folder().join(PACKAGE), file))
        .map_err(|e| e.to_string())?;
    Ok(Status::Ready(offer))
}

const APPLY_UPDATE_SCRIPT: &str = r#"param(
    [Parameter(Mandatory)][int]$ParentPid,
    [Parameter(Mandatory)][string]$ZipPath,
    [Parameter(Mandatory)][string]$TargetDir,
    [Parameter(Mandatory)][string]$ExePath
)
$ErrorActionPreference = 'Stop'
try { Wait-Process -Id $ParentPid -Timeout 30 -ErrorAction SilentlyContinue } catch {}
Start-Sleep -Milliseconds 300
$extract = Join-Path (Split-Path $ZipPath) ('extract-' + [guid]::NewGuid().ToString('N'))
try {
    Expand-Archive -LiteralPath $ZipPath -DestinationPath $extract -Force
    $entries = @(Get-ChildItem -LiteralPath $extract -Force)
    $source = $extract
    if ($entries.Count -eq 1 -and $entries[0].PSIsContainer -and (Test-Path (Join-Path $entries[0].FullName 'pixelperch.exe'))) {
        $source = $entries[0].FullName
    }
    foreach ($item in Get-ChildItem -LiteralPath $source -Force) {
        if ($item.Name -ieq 'data') { continue }
        Copy-Item -LiteralPath $item.FullName -Destination $TargetDir -Recurse -Force
    }
} finally {
    Remove-Item -LiteralPath $extract -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $ZipPath -Force -ErrorAction SilentlyContinue
}
Start-Process -FilePath $ExePath
"#;

/// Launches the background PowerShell updater script that waits for PixelPerch
/// (and its Job-Object-owned `spark-ui.exe`) to exit, extracts `spark.zip` over
/// the installation folder while preserving `data\`, and restarts PixelPerch.
pub fn install() -> Result<(), String> {
    let Status::Ready(offer) = status() else { return Err(tr("There is no update").into()) };
    // Verify again right before applying.
    let Some(file) = fetched(&offer) else {
        check_now();
        return Err(tr("The update is being fetched again").into());
    };
    let stage = temp_update_dir();
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let zip = stage.join(PACKAGE);
    let script = stage.join("apply-update.ps1");
    std::fs::write(&zip, file).map_err(|e| e.to_string())?;
    std::fs::write(&script, APPLY_UPDATE_SCRIPT).map_err(|e| e.to_string())?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?;
    let from = folder().join("from.txt");
    let _ = std::fs::write(&from, VERSION);

    let pid = std::process::id().to_string();
    Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script)
        .args(["-ParentPid", &pid, "-ZipPath"])
        .arg(&zip)
        .arg("-TargetDir")
        .arg(dir)
        .arg("-ExePath")
        .arg(&exe)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&from);
        })
}

#[derive(Debug, PartialEq)]
pub enum Finished {
    /// This is the new version.
    New,
    /// The old one had to be started again.
    Not,
}

fn how_it_went(from: &str) -> Finished {
    if from.trim() == VERSION { Finished::Not } else { Finished::New }
}

/// At the start: tidies up after an update; None: there was none.
pub fn finish() -> Option<Finished> {
    if STORE {
        return None;
    }
    if let Some(app) = data_dir().parent() {
        install::tidy(app);
    }
    let dir = folder();
    let from = std::fs::read_to_string(dir.join("from.txt")).ok()?;
    net::spawn("update-tidy", move || {
        // The updater script that started us is about to end.
        let stage = temp_update_dir();
        for _ in 0..20 {
            let stage_gone = !stage.exists() || std::fs::remove_dir_all(&stage).is_ok();
            let dir_gone = !dir.exists() || std::fs::remove_dir_all(&dir).is_ok();
            if stage_gone && dir_gone {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        log::debug("update: its folder is still in use");
    });
    Some(how_it_went(&from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Offer {
        offer::sample_offer(b"spark-package-bytes")
    }

    #[test]
    fn a_fetched_update_stays_without_a_network() {
        let o = offer();
        assert_eq!(after(None, &None), Status::Trouble);
        assert_eq!(after(None, &Some(o.clone())), Status::Ready(o.clone()));
        assert_eq!(after(Some(Status::Latest), &None), Status::Latest);
        assert_eq!(after(Some(Status::Ready(o.clone())), &None), Status::Ready(o));
    }

    #[test]
    fn the_same_version_again_means_it_didnt_work() {
        assert_eq!(how_it_went(concat!(env!("PIXELPERCH_VERSION"), "\r\n")), Finished::Not);
        assert_eq!(how_it_went("2026.1.1.1"), Finished::New);
    }

    #[test]
    fn an_update_is_news_once() {
        let o = offer();
        assert!(!note(Status::Latest));
        assert!(note(Status::Ready(o.clone())));
        assert!(!note(Status::Ready(o)));
    }
}
