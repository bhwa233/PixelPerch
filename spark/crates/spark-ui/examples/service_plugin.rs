use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn send(out: &mut impl Write, frame: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &frame)?;
    writeln!(out)?;
    out.flush()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::stdout().lock();
    let mut presses = 0_u64;
    let mut registration = String::from("pending");
    for line in io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&line?)?;
        let method = frame["method"].as_str();
        let id = &frame["id"];
        let result = match method {
            Some("pane/initialize") => {
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":id,
                    "result":{"id":"service-fixture", "protocol":1}}),
                )?;
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":"register-fixture",
                    "method":"host/hotkey/register",
                    "params":{"id":"fixture", "key":"Ctrl+Alt+Shift+F10"}}),
                )?;
                let probe = std::path::Path::new("host-fixture-requests.json");
                if probe.try_exists()? {
                    let requests: Vec<Value> = serde_json::from_slice(&std::fs::read(probe)?)?;
                    for request in requests {
                        send(&mut out, request)?;
                    }
                }
                if std::path::Path::new("stall-input").exists() {
                    std::thread::park();
                }
                continue;
            }
            Some("pane/hotkey") if frame["params"]["id"] == "fixture" => {
                presses += 1;
                std::fs::write("presses.txt", presses.to_string())?;
                if std::path::Path::new("auto-unregister").exists() {
                    send(
                        &mut out,
                        json!({"jsonrpc":"2.0", "id":"unregister-fixture",
                            "method":"host/hotkey/unregister", "params":{"id":"fixture"}}),
                    )?;
                }
                continue;
            }
            Some("fixture/wait") => {
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"$/progress","params":{"id":id,"delta":"First"}}),
                )?;
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":"wait-started", "method":"fixture/waiting", "params":{}}),
                )?;
                continue;
            }
            Some("$/cancelRequest") => {
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"$/progress","params":{"id":frame["params"]["id"],"delta":"Too late"}}),
                )?;
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":frame["params"]["id"], "error":{"code":-32800, "message":"Cancelled"}}),
                )?;
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":"wait-cancelled", "method":"fixture/cancelled", "params":{}}),
                )?;
                continue;
            }
            None if id == "wait-started" || id == "wait-cancelled" => continue,
            None if matches!(id.as_str(), Some(id) if id.starts_with("fixture-")) => {
                let path = format!("{}.json", id.as_str().expect("fixture request ID"));
                std::fs::write(path, serde_json::to_vec(&frame)?)?;
                continue;
            }
            Some("view/open") => json!({"title":"Service panel", "blocks":[
                {"kind":"text", "text":format!("Registration: {registration}; presses: {presses}")},
                {"kind":"action", "id":"unregister", "label":"Unregister"}
            ]}),
            Some("view/action") if frame["params"]["id"] == "unregister" => {
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":"unregister-fixture",
                    "method":"host/hotkey/unregister", "params":{"id":"fixture"}}),
                )?;
                json!({"effect":{"kind":"message", "text":"Unregister requested"}})
            }
            Some("pane/shutdown") => {
                std::fs::write("shutdown.txt", "saved")?;
                if std::path::Path::new("fail-shutdown").exists() {
                    return Err("Fixture shutdown failed".into());
                }
                break;
            }
            None if id == "register-fixture" => {
                registration = if frame.get("error").is_some() {
                    "failed"
                } else {
                    "registered"
                }
                .into();
                std::fs::write("registration.txt", &registration)?;
                if std::path::Path::new("exit-after-registration").exists()
                    && !std::path::Path::new("exit-recorded").exists()
                {
                    std::fs::write("exit-recorded", "exited")?;
                    return Err("Fixture exited after registering".into());
                }
                continue;
            }
            None if id == "unregister-fixture" => {
                registration = if frame.get("error").is_some() {
                    "failed"
                } else {
                    "unregistered"
                }
                .into();
                std::fs::write("registration.txt", &registration)?;
                continue;
            }
            _ => {
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0", "id":id,
                    "error":{"code":-32601, "message":"Unknown method"}}),
                )?;
                continue;
            }
        };
        send(&mut out, json!({"jsonrpc":"2.0", "id":id, "result":result}))?;
    }
    Ok(())
}
