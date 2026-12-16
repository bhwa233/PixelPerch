use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

type Reply = async_channel::Sender<Result<Value, String>>;

enum Message {
    Call(
        u64,
        String,
        Value,
        Reply,
        Option<async_channel::Sender<String>>,
    ),
    Notify(String, Value),
    Reply(Value, Result<Value, String>),
    Frame(Result<String, String>),
    Cancel(u64),
    Shutdown(async_channel::Sender<Result<(), String>>),
    Stop(async_channel::Sender<Result<(), String>>),
    Exited(Result<(), String>),
    Eof,
}

#[derive(Clone)]
pub struct Session {
    sender: mpsc::Sender<Message>,
    next_id: Arc<AtomicU64>,
}

pub enum Event {
    Request {
        method: String,
        params: Value,
        reply: Responder,
    },
    Closed {
        reason: String,
        expected: bool,
    },
}

pub struct Responder {
    sender: mpsc::Sender<Message>,
    id: Value,
}

struct Cancellation {
    sender: mpsc::Sender<Message>,
    id: u64,
    pending: bool,
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        if self.pending {
            let _ = self.sender.send(Message::Cancel(self.id));
        }
    }
}

impl Responder {
    pub fn send(self, result: Result<Value, String>) {
        let _ = self.sender.send(Message::Reply(self.id, result));
    }
}

impl Session {
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.next_id, &other.next_id)
    }
    pub fn start(
        program: &Path,
        directory: &Path,
        plugin: &str,
        permissions: &[String],
        events: async_channel::Sender<Event>,
    ) -> io::Result<Self> {
        let mut child = Command::new(program)
            .current_dir(directory)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let (sender, receiver) = mpsc::channel();
        let monitor = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, child.id()) };
        if monitor.is_null() {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let monitor = monitor as usize;
        let exited = sender.clone();
        thread::spawn(move || {
            let handle = monitor as windows_sys::Win32::Foundation::HANDLE;
            let result = if unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error().to_string())
            };
            unsafe { CloseHandle(handle) };
            let _ = exited.send(Message::Exited(result));
        });
        let (writer, outgoing) = mpsc::channel::<Value>();
        let writer_errors = sender.clone();
        thread::spawn(move || {
            while let Ok(frame) = outgoing.recv() {
                if let Err(error) = write_frame(&mut input, &frame) {
                    let _ = writer_errors.send(Message::Frame(Err(error.to_string())));
                    break;
                }
            }
        });
        let reader = sender.clone();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let line = line.map_err(|error| error.to_string());
                if reader.send(Message::Frame(line)).is_err() {
                    return;
                }
            }
            let _ = reader.send(Message::Eof);
        });
        let actor = sender.clone();
        let plugin = plugin.to_owned();
        let permissions = permissions.to_vec();
        thread::spawn(move || {
            let mut pending = HashMap::new();
            let mut cancelled = HashSet::new();
            let mut reason = String::from("Plugin stopped");
            let mut stopped = Vec::new();
            let mut shutting_down = false;
            let mut force = true;
            let mut force_requested = false;
            let mut ready = false;
            let mut queued = Vec::new();
            let initialize = json!({"jsonrpc":"2.0", "id":1, "method":"pane/initialize", "params":{
                "protocol":super::api::PROTOCOL, "hostVersion":env!("CARGO_PKG_VERSION"),
                "plugin":plugin, "permissions":permissions,
            }});
            if let Err(error) = writer.send(initialize) {
                reason = error.to_string();
            } else {
                'session: while let Ok(message) = receiver.recv() {
                    let frame = match message {
                        Message::Call(id, method, params, reply, progress) => {
                            if shutting_down {
                                let _ = reply.send_blocking(Err("Plugin is stopping".into()));
                                continue;
                            }
                            pending.insert(id, (reply, progress));
                            Some(
                                json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}),
                            )
                        }
                        Message::Notify(method, params) => {
                            Some(json!({"jsonrpc":"2.0", "method":method, "params":params}))
                        }
                        Message::Reply(id, result) => Some(match result {
                            Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
                            Err(message) => {
                                json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32000, "message":message}})
                            }
                        }),
                        Message::Cancel(id) => {
                            if pending.remove(&id).is_some() {
                                cancelled.insert(id);
                                Some(
                                    json!({"jsonrpc":"2.0", "method":"$/cancelRequest", "params":{"id":id}}),
                                )
                            } else {
                                None
                            }
                        }
                        Message::Frame(line) => {
                            let frame: Value = match line.and_then(|line| {
                                serde_json::from_str::<Value>(&line).map_err(|e| e.to_string())
                            }) {
                                Ok(frame) if frame.is_object() && frame["jsonrpc"] == "2.0" => {
                                    frame
                                }
                                Ok(_) => {
                                    reason = "Invalid plugin RPC frame".into();
                                    break;
                                }
                                Err(error) => {
                                    reason = error;
                                    break;
                                }
                            };
                            if !ready {
                                if frame["id"] != 1
                                    || frame["result"]["id"] != plugin
                                    || frame["result"]["protocol"] != super::api::PROTOCOL
                                {
                                    reason = "Plugin handshake does not match the manifest".into();
                                    break;
                                }
                                ready = true;
                                for frame in queued.drain(..) {
                                    if let Err(error) = writer.send(frame) {
                                        reason = error.to_string();
                                        break 'session;
                                    }
                                }
                                continue;
                            }
                            if frame["method"] == "$/progress" && frame.get("id").is_none() {
                                let params = &frame["params"];
                                let (Some(id), Some(delta)) =
                                    (params["id"].as_u64(), params["delta"].as_str())
                                else {
                                    reason = "Invalid plugin progress notification".into();
                                    break;
                                };
                                if let Some((_, Some(progress))) = pending.get(&id) {
                                    let _ = progress.try_send(delta.to_owned());
                                }
                            } else if let Some(method) = frame["method"].as_str() {
                                if let Some(id) = frame.get("id") {
                                    let event = Event::Request {
                                        method: method.to_owned(),
                                        params: frame["params"].clone(),
                                        reply: Responder {
                                            sender: actor.clone(),
                                            id: id.clone(),
                                        },
                                    };
                                    if events.send_blocking(event).is_err() {
                                        reason = "Plugin host stopped".into();
                                        break;
                                    }
                                }
                            } else if let Some(id) = frame["id"].as_u64() {
                                if let Some((reply, _)) = pending.remove(&id) {
                                    let result = if let Some(error) = frame.get("error") {
                                        Err(error["message"]
                                            .as_str()
                                            .map(str::to_owned)
                                            .unwrap_or_else(|| error.to_string()))
                                    } else if let Some(result) = frame.get("result") {
                                        Ok(result.clone())
                                    } else {
                                        Err("Missing plugin result".into())
                                    };
                                    let _ = reply.send_blocking(result);
                                } else if !cancelled.remove(&id) {
                                    reason = "Unexpected plugin response ID".into();
                                    break;
                                }
                            } else {
                                reason = "Invalid plugin response ID".into();
                                break;
                            }
                            None
                        }
                        Message::Eof => {
                            if shutting_down {
                                continue;
                            }
                            reason = "Plugin closed its RPC output".into();
                            break;
                        }
                        Message::Exited(result) => {
                            if let Err(error) = result {
                                reason = error;
                            } else {
                                if !shutting_down {
                                    reason = "Plugin exited unexpectedly".into();
                                }
                                force = false;
                            }
                            break;
                        }
                        Message::Shutdown(reply) => {
                            stopped.push(reply);
                            if !shutting_down {
                                shutting_down = true;
                                if let Err(error) =
                                    writer.send(json!({"jsonrpc":"2.0", "method":"pane/shutdown"}))
                                {
                                    reason = error.to_string();
                                    break;
                                }
                            }
                            None
                        }
                        Message::Stop(reply) => {
                            stopped.push(reply);
                            shutting_down = true;
                            force_requested = true;
                            break;
                        }
                    };
                    if let Some(frame) = frame {
                        if !ready {
                            queued.push(frame);
                        } else if let Err(error) = writer.send(frame) {
                            reason = error.to_string();
                            break;
                        }
                    }
                }
            }
            let mut shutdown = if !force {
                child.wait().and_then(|status| {
                    if status.success() {
                        Ok(())
                    } else {
                        Err(io::Error::other(format!("Plugin exited with {status}")))
                    }
                })
            } else {
                match child.try_wait() {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) => match child.kill() {
                        Ok(()) => child.wait().map(|_| ()),
                        Err(error) => match child.try_wait() {
                            Ok(Some(_)) => Ok(()),
                            Ok(None) => Err(error),
                            Err(wait_error) => Err(wait_error),
                        },
                    },
                    Err(error) => Err(error),
                }
            }
            .map_err(|error| error.to_string());
            if shutting_down && force && !force_requested && shutdown.is_ok() {
                shutdown = Err(reason.clone());
            }
            for (_, (reply, _)) in pending {
                let _ = reply.send_blocking(Err(reason.clone()));
            }
            let _ = events.send_blocking(Event::Closed {
                reason,
                expected: shutting_down,
            });
            for reply in stopped {
                let _ = reply.send_blocking(shutdown.clone());
            }
        });
        Ok(Self {
            sender,
            next_id: Arc::new(AtomicU64::new(2)),
        })
    }

    pub async fn call(
        &self,
        method: &str,
        params: Value,
        progress: Option<async_channel::Sender<String>>,
    ) -> Result<Value, String> {
        let (reply, result) = async_channel::bounded(1);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sender
            .send(Message::Call(
                id,
                method.to_owned(),
                params,
                reply,
                progress,
            ))
            .map_err(|_| "Plugin session closed".to_owned())?;
        let mut cancellation = Cancellation {
            sender: self.sender.clone(),
            id,
            pending: true,
        };
        let response = result
            .recv()
            .await
            .map_err(|_| "Plugin session closed".to_owned())?;
        cancellation.pending = false;
        response
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.sender
            .send(Message::Notify(method.to_owned(), params))
            .map_err(|_| "Plugin session closed".to_owned())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let (reply, done) = async_channel::bounded(1);
        self.sender
            .send(Message::Stop(reply))
            .map_err(|_| "Plugin session closed".to_owned())?;
        done.recv()
            .await
            .map_err(|_| "Plugin session closed".to_owned())?
    }

    #[cfg(test)]
    pub async fn shutdown(&self) -> Result<(), String> {
        self.request_shutdown()?
            .recv()
            .await
            .map_err(|_| "Plugin session closed".to_owned())?
    }

    pub fn request_shutdown(&self) -> Result<async_channel::Receiver<Result<(), String>>, String> {
        let (reply, done) = async_channel::bounded(1);
        self.sender
            .send(Message::Shutdown(reply))
            .map_err(|_| "Plugin session closed".to_owned())?;
        Ok(done)
    }
}

fn write_frame(input: &mut impl Write, frame: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *input, frame).map_err(io::Error::other)?;
    writeln!(input)?;
    input.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the built service fixture executable"]
    fn process_exchanges_requests_and_retains_state_until_stopped() {
        let source =
            std::path::PathBuf::from(std::env::var_os("PANE_TEST_SERVICE_PLUGIN").unwrap());
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("service_plugin.exe");
        std::fs::copy(source, &program).unwrap();
        let (events, incoming) = async_channel::unbounded();
        let session = Session::start(
            &program,
            program.parent().unwrap(),
            "service-fixture",
            &["hotkey.register".into()],
            events,
        )
        .unwrap();
        futures_lite::future::block_on(async {
            let Event::Request {
                method,
                params,
                reply,
            } = incoming.recv().await.unwrap()
            else {
                panic!("expected registration")
            };
            assert_eq!(method, "host/hotkey/register");
            assert_eq!(params["id"], "fixture");
            reply.send(Ok(json!(true)));
            session
                .notify("pane/hotkey", json!({"id":"fixture"}))
                .unwrap();
            let view = session
                .call("view/open", json!({"view":"Service panel"}), None)
                .await
                .unwrap();
            assert_eq!(
                view["blocks"][0]["text"],
                "Registration: registered; presses: 1"
            );
            let action = session.call("view/action", json!({"id":"unregister"}), None);
            let (action, event) = futures_lite::future::zip(action, incoming.recv()).await;
            let Event::Request { method, reply, .. } = event.unwrap() else {
                panic!("expected unregistration")
            };
            assert_eq!(method, "host/hotkey/unregister");
            reply.send(Ok(json!(true)));
            assert_eq!(action.unwrap()["effect"]["kind"], "message");
            session.shutdown().await.unwrap();
            assert_eq!(
                std::fs::read_to_string(directory.path().join("shutdown.txt")).unwrap(),
                "saved"
            );
            std::fs::remove_file(&program).unwrap();
            let Event::Closed { reason, expected } = incoming.recv().await.unwrap() else {
                panic!("expected close")
            };
            assert_eq!(reason, "Plugin stopped");
            assert!(expected);
        });
    }

    #[test]
    #[ignore = "requires the built service fixture executable"]
    fn rejects_mismatched_handshake_before_dispatching_plugin_requests() {
        let program =
            std::path::PathBuf::from(std::env::var_os("PANE_TEST_SERVICE_PLUGIN").unwrap());
        let (events, incoming) = async_channel::unbounded();
        let session =
            Session::start(&program, program.parent().unwrap(), "wrong-id", &[], events).unwrap();
        futures_lite::future::block_on(async {
            let Event::Closed { reason, expected } = incoming.recv().await.unwrap() else {
                panic!("request dispatched before handshake validation")
            };
            assert!(reason.contains("handshake"));
            assert!(!expected);
            assert!(session.call("view/open", json!({}), None).await.is_err());
        });
    }

    #[test]
    #[ignore = "requires the built service fixture executable"]
    fn stops_even_when_plugin_does_not_read_its_input() {
        let source =
            std::path::PathBuf::from(std::env::var_os("PANE_TEST_SERVICE_PLUGIN").unwrap());
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("service_plugin.exe");
        std::fs::copy(source, &program).unwrap();
        std::fs::write(directory.path().join("stall-input"), "").unwrap();
        let (events, incoming) = async_channel::unbounded();
        let session = Session::start(
            &program,
            directory.path(),
            "service-fixture",
            &["hotkey.register".into()],
            events,
        )
        .unwrap();
        futures_lite::future::block_on(async {
            let Event::Request { .. } = incoming.recv().await.unwrap() else {
                panic!("expected registration")
            };
            session
                .notify("pane/test", json!({"data":"x".repeat(1024 * 1024)}))
                .unwrap();
            let mut graceful = Box::pin(session.shutdown());
            assert!(
                futures_lite::future::poll_once(graceful.as_mut())
                    .await
                    .is_none()
            );
            session.stop().await.unwrap();
            graceful.await.unwrap();
            std::fs::remove_file(&program).unwrap();
        });
    }

    #[test]
    #[ignore = "requires the built service fixture executable"]
    fn reports_failure_when_plugin_exits_with_an_error_during_shutdown() {
        let source =
            std::path::PathBuf::from(std::env::var_os("PANE_TEST_SERVICE_PLUGIN").unwrap());
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("service_plugin.exe");
        std::fs::copy(source, &program).unwrap();
        std::fs::write(directory.path().join("fail-shutdown"), "").unwrap();
        let (events, incoming) = async_channel::unbounded();
        let session = Session::start(
            &program,
            directory.path(),
            "service-fixture",
            &["hotkey.register".into()],
            events,
        )
        .unwrap();
        futures_lite::future::block_on(async {
            let Event::Request { reply, .. } = incoming.recv().await.unwrap() else {
                panic!("expected registration")
            };
            reply.send(Ok(json!(true)));
            assert!(session.shutdown().await.is_err());
        });
    }

    #[test]
    #[ignore = "requires the built service fixture executable"]
    fn cancelling_a_call_notifies_the_plugin_and_keeps_the_session_usable() {
        let program =
            std::path::PathBuf::from(std::env::var_os("PANE_TEST_SERVICE_PLUGIN").unwrap());
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("service_plugin.exe");
        std::fs::copy(program, &executable).unwrap();
        let (events, incoming) = async_channel::unbounded();
        let session = Session::start(
            &executable,
            directory.path(),
            "service-fixture",
            &["hotkey.register".into()],
            events,
        )
        .unwrap();
        futures_lite::future::block_on(async {
            let Event::Request { reply, .. } = incoming.recv().await.unwrap() else {
                panic!("expected registration")
            };
            reply.send(Ok(json!(true)));
            let (progress, received) = async_channel::unbounded();
            let event = futures_lite::future::race(
                async {
                    session
                        .call("fixture/wait", json!({}), Some(progress))
                        .await
                        .unwrap();
                    panic!("request unexpectedly completed")
                },
                async { incoming.recv().await.unwrap() },
            )
            .await;
            let Event::Request { method, reply, .. } = event else {
                panic!("expected waiting event")
            };
            assert_eq!(method, "fixture/waiting");
            reply.send(Ok(json!(true)));
            let Event::Request { method, reply, .. } = incoming.recv().await.unwrap() else {
                panic!("expected cancellation event")
            };
            assert_eq!(method, "fixture/cancelled");
            reply.send(Ok(json!(true)));
            assert_eq!(received.recv().await.unwrap(), "First");
            assert!(received.recv().await.is_err());
            let view = session
                .call("view/open", json!({"view":"Service panel"}), None)
                .await
                .unwrap();
            assert_eq!(view["title"], "Service panel");
            session.stop().await.unwrap();
        });
    }
}
