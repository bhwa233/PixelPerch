//! Download a signed installer offer. Only an explicit click starts setup.

pub mod offer;

use std::cell::RefCell;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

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
const MANIFEST: &str = "https://github.com/bhwa233/PixelPerch/releases/latest/download/update.json";
const PACKAGE: &str = "PixelPerch-Setup.exe";
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// After signing in, the network takes a moment.
const FIRST: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Unknown,
    Looking,
    Downloading { version: String, bytes: u32, total: u32 },
    Retrying(u8),
    Verifying,
    Invalid,
    Latest,
    /// Fetched and verified; it can be put in place.
    Ready(Offer),
    Trouble,
}

impl Status {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Looking | Self::Downloading { .. } | Self::Retrying(_) | Self::Verifying)
    }
}

#[derive(PartialEq)]
enum Request { Check, Auto(bool) }

thread_local! {
    /// The looking thread, and whether it looks by itself.
    static THREAD: RefCell<Option<(bool, Sender<Request>)>> = const { RefCell::new(None) };
    static TO_APP: RefCell<Option<EventSender>> = const { RefCell::new(None) };
    static STATUS: RefCell<Status> = const { RefCell::new(Status::Unknown) };
}

fn folder() -> PathBuf {
    data_dir().join("update")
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
        if let Some((auto, ask)) = t {
            if ask.send(Request::Auto(by_itself)).is_ok() {
                *auto = by_itself;
                return;
            }
        }
        let (ask, asked) = channel();
        let tx = tx.clone();
        net::spawn("update", move || run(&tx, &asked, by_itself));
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
    if status().busy() { return; }
    let sent = THREAD.with_borrow(|t| t.as_ref().is_some_and(|(_, ask)| ask.send(Request::Check).is_ok()));
    STATUS.set(if sent { Status::Looking } else { Status::Trouble });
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

fn run(tx: &EventSender, asked: &Receiver<Request>, mut by_itself: bool) {
    let mut ready: Option<Offer> = None;
    let mut wait = FIRST;
    loop {
        let next = if by_itself { asked.recv_timeout(wait) } else { asked.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        if next == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        if let Ok(Request::Auto(auto)) = next {
            by_itself = auto;
            wait = FIRST;
            continue;
        }
        wait = EVERY;
        ready = ready.filter(|o| fetched(o).is_some());
        let quiet = ready.is_some() && next == Err(RecvTimeoutError::Timeout);
        let report = |s| if !quiet { tx.send(AppEvent::Update(s)); };
        report(Status::Looking);
        let found = look(&ready, report).inspect_err(|e| log::debug(&format!("update: {e}"))).ok();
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

fn retry<T>(mut attempt: impl FnMut() -> Result<T, String>, report: &impl Fn(Status), delay: Duration) -> Result<T, String> {
    for n in 1..=2 {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(e) => log::debug(&format!("update: {e}")),
        }
        report(Status::Retrying(n));
        std::thread::sleep(delay * u32::from(n));
    }
    attempt()
}

fn download(url: &str, offer: Option<&Offer>, report: &impl Fn(Status)) -> Result<Vec<u8>, String> {
    let limit = offer.map_or(16384, |o| o.size as u32);
    retry(|| {
        let mut last = Instant::now();
        let progress = |bytes| match offer {
            Some(o) => report(Status::Downloading { version: o.version.clone(), bytes, total: limit }),
            None => report(Status::Looking),
        };
        progress(0);
        let end = last + Duration::from_secs(if offer.is_some() { 600 } else { 45 });
        Net::new().and_then(|net| net.download(url, limit, Some(end), |bytes| {
            if offer.is_some() && last.elapsed() >= Duration::from_millis(250) {
                progress(bytes);
                last = Instant::now();
            }
        })).map_err(|e| e.to_string())?
            .filter(|data| !data.is_empty() && (offer.is_none() || data.len() == limit as usize))
            .ok_or_else(|| "missing or incomplete update".into())
    }, report, Duration::from_secs(1))
}

fn look(ready: &Option<Offer>, report: impl Fn(Status)) -> Result<Status, String> {
    let manifest = download(FEED_OVERRIDE.unwrap_or(MANIFEST), None, &report)?;
    let json = serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    let offer = match offer::read(json, offer::current()) {
        Found::Latest => return Ok(Status::Latest),
        Found::Refused => return Ok(Status::Invalid),
        Found::Newer(o) => o,
    };
    if ready.as_ref().is_some_and(|old| offer::version_of(&old.version) > offer::version_of(&offer.version)) {
        return Ok(Status::Ready(ready.clone().unwrap()));
    }
    if fetched(&offer).is_none() {
        let url = format!("{PAGE}/releases/download/v{}/{PACKAGE}", offer.version);
        let file = download(&url, Some(&offer), &report)?;
        report(Status::Verifying);
        if !offer.matches(&file) { return Ok(Status::Invalid); }
        let dir = folder();
        let temp = dir.join("installer.part");
        std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&temp, file))
            .and_then(|_| std::fs::rename(temp, dir.join(PACKAGE)))
            .map_err(|e| e.to_string())?;
    }
    Ok(Status::Ready(offer))
}

pub fn install() -> Result<(), String> {
    use std::io::Read;
    let Status::Ready(offer) = status() else { return Err(tr("There is no update").into()) };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?;
    let path = folder().join(PACKAGE);
    // Deny writes and replacement between verification and CreateProcess.
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).map_err(|e| {
        check_now();
        e.to_string()
    })?;
    let mut bytes = Vec::new();
    (&mut file).take(offer::MAX_SIZE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if !offer.matches(&bytes) {
        check_now();
        return Err(tr("The update is being fetched again").into());
    }
    let from = folder().join("from.txt");
    std::fs::write(&from, VERSION).map_err(|e| e.to_string())?;
    let mut target = std::ffi::OsString::from("/DIR=");
    target.push(dir);
    Command::new(&path)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1", "/SP-"])
        .arg(target)
        .spawn().map(|_| ()).map_err(|e| e.to_string())
        .inspect_err(|_| { let _ = std::fs::remove_file(&from); })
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
        let _ = std::fs::remove_file(dir.join("from.txt"));
        for _ in 0..40 {
            if std::fs::remove_file(dir.join(PACKAGE)).is_ok() || !dir.join(PACKAGE).exists() { return; }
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
    fn retries_stop_after_two_and_can_recover() {
        let states = RefCell::new(Vec::new());
        let report = |s| states.borrow_mut().push(s);
        let mut count = 0;
        let result = retry(|| {
            count += 1;
            Err::<(), _>("offline".into())
        }, &report, Duration::ZERO);
        assert!(result.is_err());
        assert_eq!(count, 3);
        assert_eq!(*states.borrow(), [Status::Retrying(1), Status::Retrying(2)]);
        let mut replies = [Err("disconnect".into()), Ok(42)].into_iter();
        assert_eq!(retry(|| replies.next().unwrap(), &report, Duration::ZERO), Ok(42));
    }

    #[test]
    fn repeated_clicks_do_not_queue_downloads() {
        if STORE { return; }
        let (send, recv) = channel();
        THREAD.set(Some((false, send)));
        check_now();
        assert!(matches!(recv.try_recv(), Ok(Request::Check)));
        for state in [Status::Looking, Status::Retrying(1), Status::Downloading {
            version: "test".into(), bytes: 10, total: 20,
        }, Status::Verifying] {
            note(state);
            check_now();
            assert!(recv.try_recv().is_err());
        }
        note(Status::Trouble);
        check_now();
        assert!(matches!(recv.try_recv(), Ok(Request::Check)));
        THREAD.set(None);
        STATUS.set(Status::Unknown);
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
