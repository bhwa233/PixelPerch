use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut stdout = io::stdout().lock();
    let mut uppercase = false;
    for line in io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&line?)?;
        let method = frame["method"].as_str();
        let id = &frame["id"];
        let params = &frame["params"];
        let result = match method {
            Some("pane/initialize") => json!({"id": "reference", "protocol": 1}),
            Some("launcher/search") => {
                let text = params["query"].as_str().unwrap_or("");
                let text = text.strip_prefix("echo").unwrap_or(text).trim();
                let text = if uppercase {
                    text.to_uppercase()
                } else {
                    text.to_owned()
                };
                let mut hit = json!({
                    "id": text, "title": text, "detail":"Reference plugin",
                    "preview":format!("Preview for {text}"),
                    "actions":[
                        {"id":"inspect","label":"Inspect result"},
                        {"id":"text","label":"Inspect attached text","attachment":"text"},
                        {"id":"files","label":"Inspect attached files","attachment":"files"}
                    ]
                });
                if std::path::Path::new("echo.png").is_file() {
                    hit["icon"] = json!("echo.png");
                }
                json!([hit])
            }
            Some("launcher/action") => match params["action"].as_str() {
                Some("inspect") => {
                    json!({"kind":"message","text":format!("Result: {}", params["id"].as_str().unwrap_or(""))})
                }
                Some("text") => {
                    json!({"kind":"message","text":format!("Text: {}", params["attachment"]["text"].as_str().unwrap_or(""))})
                }
                Some("files") => {
                    let paths: Vec<String> =
                        serde_json::from_value(params["attachment"]["paths"].clone())?;
                    json!({"kind":"message","text":format!("Files: {}", paths.join(" | "))})
                }
                _ => json!({"kind": "copy", "text": params["id"]}),
            },
            Some("super/actions") => match params["kind"].as_str() {
                Some("text") => json!([
                    {"id": "copy-selection", "title": "Copy selected text"},
                    {"id": "stream-rewrite", "title": "Stream replacement"}
                ]),
                Some("files") => json!([{"id": "echo-files", "title": "Show selected paths"}]),
                Some("image") => json!([{"id": "echo-image", "title": "Show selected image path"}]),
                _ => json!([]),
            },
            Some("super/action") if params["id"] == "copy-selection" => {
                json!({"kind": "copy", "text": params["selection"]["text"]})
            }
            Some("super/action") if params["id"] == "stream-rewrite" => {
                serde_json::to_writer(
                    &mut stdout,
                    &json!({
                        "jsonrpc":"2.0", "method":"$/progress", "params":{"id":id,"delta":"Rewritten: "}
                    }),
                )?;
                writeln!(stdout)?;
                stdout.flush()?;
                let selection = params["selection"]["text"].as_str().unwrap_or("");
                json!({"kind":"replaceSelection","text":format!("Rewritten: {selection}")})
            }
            Some("super/action") if params["id"] == "echo-files" => {
                let paths: Vec<String> =
                    serde_json::from_value(params["selection"]["paths"].clone())?;
                json!({"kind": "message", "text": format!("Selected paths:\n{}", paths.join("\n"))})
            }
            Some("super/action") if params["id"] == "echo-image" => {
                let path: String = serde_json::from_value(params["selection"]["path"].clone())?;
                json!({"kind": "message", "text": format!("Image path: {path}")})
            }
            Some("view/open" | "view/action") if params["kind"] == "settings" => {
                if params["id"] == "toggle-uppercase" {
                    uppercase = !uppercase;
                }
                let document = json!({"title": params["view"], "blocks": [
                    {"kind": "action", "id": "toggle-uppercase", "label": if uppercase {
                        "Disable uppercase results"
                    } else {
                        "Enable uppercase results"
                    }}
                ]});
                if method == Some("view/open") {
                    document
                } else {
                    json!({"document": document})
                }
            }
            Some("view/open") => json!({"title": params["view"], "blocks": [
                {"kind": "text", "text": "Reference plugin"},
                {"kind": "action", "id": "confirm", "label": if uppercase { "CONFIRM" } else { "Confirm" }}
            ]}),
            Some("view/action") => json!({"effect": {"kind": "message", "text": "Confirmed"}}),
            Some("pane/shutdown") => break,
            _ => {
                serde_json::to_writer(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Unknown method"}
                    }),
                )?;
                writeln!(stdout)?;
                stdout.flush()?;
                continue;
            }
        };
        serde_json::to_writer(
            &mut stdout,
            &json!({"jsonrpc": "2.0", "id": id, "result": result}),
        )?;
        writeln!(stdout)?;
        stdout.flush()?;
    }
    Ok(())
}
