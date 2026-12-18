//! The screenshot panel serializes sessions. Take the child out of the idle
//! slot for a session and return it only after its editor has been cleared.
use async_process::{Child, Command, windows::CommandExt};
use futures_lite::{AsyncReadExt, AsyncWriteExt, future::or};
use gpui_kit::{App, AppContext, Global, Task};
use std::{
    io,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

pub(super) fn program() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name("NativeCapture")
        .join("ScreenCapture.exe"))
}

#[derive(Clone, Default)]
pub struct Pool(Arc<Mutex<Option<Child>>>);

struct Supervisor {
    pool: Pool,
    _task: Task<()>,
}
impl Global for Supervisor {}

pub fn checkout(cx: &App) -> Option<Pool> {
    cx.try_global::<Supervisor>().map(|s| s.pool.clone())
}

async fn expect(child: &mut Child, code: u8, seconds: u64) -> io::Result<()> {
    let mut byte = [0];
    or(
        async {
            child.stdout.as_mut().unwrap().read_exact(&mut byte).await?;
            if byte[0] == code {
                Ok(())
            } else {
                Err(io::Error::other("unexpected capture response"))
            }
        },
        async {
            async_io::Timer::after(Duration::from_secs(seconds)).await;
            Err(io::ErrorKind::TimedOut.into())
        },
    )
    .await
}

async fn spawn() -> io::Result<Child> {
    let path = program()?;
    let mut child = Command::new(&path)
        .current_dir(path.parent().unwrap())
        .creation_flags(0x08000000) /* CREATE_NO_WINDOW */
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .arg("--resident")
        .spawn()?;
    expect(&mut child, b'R', 15).await?;
    Ok(child)
}

pub fn configure(enabled: bool, cx: &mut App) {
    if enabled == cx.has_global::<Supervisor>() {
        return;
    }
    if !enabled {
        cx.remove_global::<Supervisor>();
        return;
    }
    let pool = Pool::default();
    let slot = Arc::downgrade(&pool.0);
    let task = cx.background_spawn(async move {
        let mut failures = 0;
        while let Some(idle) = slot.upgrade() {
            // An active session also holds a reference. Never start another
            // worker during editing or while a pin is being acknowledged.
            if Arc::strong_count(&idle) == 2 {
                let needed = {
                    let mut guard = idle.lock().unwrap();
                    if guard
                        .as_mut()
                        .is_some_and(|child| !matches!(child.try_status(), Ok(None)))
                    {
                        guard.take();
                    }
                    guard.is_none()
                };
                if needed {
                    match spawn().await {
                        Ok(child) => {
                            *idle.lock().unwrap() = Some(child);
                            failures = 0;
                        }
                        Err(_) => failures += 1,
                    }
                }
            }
            drop(idle);
            async_io::Timer::after(Duration::from_secs(if failures >= 3 { 60 } else { 3 })).await;
        }
    });
    cx.set_global(Supervisor { pool, _task: task });
}

impl Pool {
    pub(super) async fn begin(self, args: &[String]) -> Option<(Child, Self)> {
        let mut child = self.0.lock().unwrap().take()?;
        let mut bytes = serde_json::to_vec(args).ok()?;
        bytes.push(b'\n');
        let input = child.stdin.as_mut()?;
        input.write_all(&bytes).await.ok()?;
        input.flush().await.ok()?;
        expect(&mut child, b'S', 10).await.ok()?;
        Some((child, self))
    }
    pub(super) fn put_back(self, child: Child) {
        *self.0.lock().unwrap() = Some(child);
    }
}
