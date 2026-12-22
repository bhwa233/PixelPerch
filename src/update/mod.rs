//! Download a signed installer offer. Only an explicit click starts setup.

pub mod offer;
mod transfer;
use std::sync::atomic::Ordering;
use transfer::{CANCEL, PAUSE, STOP};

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
pub const CHANNEL: &str = "https://www.youtube.com/@Rover_Op";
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
    Downloading {
        version: String,
        bytes: u64,
        total: u64,
        speed: u64,
    },
    Retrying(u8, String, u64, u64),
    Paused(u64),
    Failed(String, u64),
    Verifying,
    Latest,
    /// Fetched and verified; it can be put in place.
    Ready(Offer),
    Trouble,
}

impl Status {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Self::Looking | Self::Downloading { .. } | Self::Retrying(..) | Self::Verifying
        )
    }
}

#[derive(PartialEq)]
enum Request {
    Check,
    Auto(bool),
    Discard,
}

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
    if status().busy() {
        return;
    }
    let sent = THREAD.with_borrow(|t| t.as_ref().is_some_and(|(_, ask)| ask.send(Request::Check).is_ok()));
    STATUS.set(if sent { Status::Looking } else { Status::Trouble });
}

pub fn interrupt(cancel: bool) {
    match status() {
        Status::Downloading { .. } | Status::Retrying(..) | Status::Looking => {
            STOP.store(if cancel { CANCEL } else { PAUSE }, Ordering::Release);
        }
        Status::Paused(_) | Status::Failed(..) if cancel => {
            if THREAD.with_borrow(|t| t.as_ref().is_some_and(|(_, ask)| ask.send(Request::Discard).is_ok())) {
                STATUS.set(Status::Unknown);
            }
        }
        _ => {}
    }
}

/// From the Settings window: the app is to do it.
pub fn ask_restart() {
    ask(TrayCommand::Restart);
}

pub fn ask_install() {
    ask(TrayCommand::Update);
}

fn ask(what: TrayCommand) {
    TO_APP.with_borrow(|t| {
        if let Some(tx) = t {
            tx.send(AppEvent::Run(what));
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
    let dir = folder();
    let mut paused = dir.join("paused").exists();
    if paused {
        tx.send(AppEvent::Update(Status::Paused(transfer::saved(&dir))));
    }
    let mut wait = FIRST;
    loop {
        let next = if by_itself && !paused {
            asked.recv_timeout(wait)
        } else {
            asked.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if next == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        if let Ok(Request::Auto(auto)) = next {
            by_itself = auto;
            wait = FIRST;
            continue;
        }
        wait = EVERY;
        if next == Ok(Request::Discard) {
            paused = false;
            if let Err(e) = transfer::clear(&dir) {
                tx.send(AppEvent::Update(Status::Failed(e.to_string(), transfer::saved(&dir))));
            }
            continue;
        }
        if paused {
            let _ = std::fs::remove_file(dir.join("paused"));
            paused = false;
        }
        STOP.store(0, Ordering::Release);
        ready = ready.filter(|o| fetched(o).is_some());
        let quiet = ready.is_some() && next == Err(RecvTimeoutError::Timeout);
        let report = |s| {
            if !quiet {
                tx.send(AppEvent::Update(s));
            }
        };
        let result = look(&ready, report, &dir);
        let stop = STOP.swap(0, Ordering::AcqRel);
        let found = Some(match result {
            Ok(status) => status,
            Err(_) if stop == PAUSE => {
                paused = true;
                match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("paused"), b"")) {
                    Ok(()) => Status::Paused(transfer::saved(&dir)),
                    Err(e) => Status::Failed(format!("{} · {e}", tr("Local file error")), transfer::saved(&dir)),
                }
            }
            Err(_) if stop == CANCEL => match transfer::clear(&dir) {
                Ok(()) => Status::Unknown,
                Err(e) => Status::Failed(e.to_string(), transfer::saved(&dir)),
            },
            Err(error) => {
                transfer::record(&dir, &error);
                Status::Failed(error, transfer::saved(&dir))
            }
        });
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

fn look(ready: &Option<Offer>, report: impl Fn(Status), dir: &std::path::Path) -> Result<Status, String> {
    let manifest = transfer::manifest(&report, dir)?;
    let json = serde_json::from_slice(&manifest).map_err(|e| format!("update.json · {e}"))?;
    let offer = match offer::read(json, offer::current()) {
        Found::Latest => {
            let _ = transfer::clear(dir);
            return Ok(Status::Latest);
        }
        Found::Refused => return Err(format!("update.json · ECDSA · {}", tr("Update verification failed"))),
        Found::Newer(o) => o,
    };
    if ready
        .as_ref()
        .is_some_and(|old| offer::version_of(&old.version) > offer::version_of(&offer.version))
    {
        return Ok(Status::Ready(ready.clone().unwrap()));
    }
    if fetched(&offer).is_none() {
        let url = format!("{PAGE}/releases/download/v{}/{PACKAGE}", offer.version);
        transfer::package(dir, &offer, &url, &report)?;
    }
    Ok(Status::Ready(offer))
}

pub fn install() -> Result<(), String> {
    use std::io::Read;
    let Status::Ready(offer) = status() else {
        return Err(tr("There is no update").into());
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?;
    let path = folder().join(PACKAGE);
    // Deny writes and replacement between verification and CreateProcess.
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).map_err(|e| {
        check_now();
        e.to_string()
    })?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(offer::MAX_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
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
        let _ = std::fs::remove_file(dir.join("from.txt"));
        for _ in 0..40 {
            if std::fs::remove_file(dir.join(PACKAGE)).is_ok() || !dir.join(PACKAGE).exists() {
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
    fn retries_stop_after_three_and_can_recover() {
        let dir = std::env::temp_dir().join(format!("perch-retry-{}", std::process::id()));
        let states = RefCell::new(Vec::new());
        let report = |s| states.borrow_mut().push(s);
        let mut count = 0;
        let result = transfer::retry(
            || {
                count += 1;
                Err::<(), _>("offline".into())
            },
            &report,
            Duration::ZERO,
            "test",
            &dir,
        );
        assert!(result.is_err());
        assert_eq!(count, 4);
        assert_eq!(states.borrow().len(), 3);
        let mut replies = [Err("disconnect".into()), Ok(42)].into_iter();
        assert_eq!(
            transfer::retry(|| replies.next().unwrap(), &report, Duration::ZERO, "test", &dir),
            Ok(42)
        );
        let _ = std::fs::remove_file(dir.join("update.log"));
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn repeated_clicks_do_not_queue_downloads() {
        if STORE {
            return;
        }
        let (send, recv) = channel();
        THREAD.set(Some((false, send)));
        check_now();
        assert!(matches!(recv.try_recv(), Ok(Request::Check)));
        for state in [
            Status::Looking,
            Status::Retrying(1, String::new(), 0, 1),
            Status::Downloading {
                version: "test".into(),
                bytes: 10,
                total: 20,
                speed: 0,
            },
            Status::Verifying,
        ] {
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
