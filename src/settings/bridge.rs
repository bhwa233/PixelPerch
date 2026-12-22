//! Settings owned by the island. Only the managed child inherits these pipes.
use super::{apps, calendars, edit::*, model::*, protocol::*};
use crate::{
    ai,
    calendar::feeds,
    config,
    events::{AppEvent, EventSender},
    i18n::tr,
    update,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use windows::Win32::Foundation::HWND;

pub fn serve(reader: impl Read, mut writer: impl Write, tx: EventSender) {
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = String::new();
        if !matches!(reader.by_ref().take(65536).read_line(&mut line), Ok(n) if n > 0) {
            break;
        }
        let Some(payload) = line.strip_prefix("perch:") else {
            continue;
        };
        let Ok(request) = serde_json::from_str(payload) else {
            break;
        };
        let (send, recv) = std::sync::mpsc::channel();
        tx.send(AppEvent::Settings(request, send));
        let Ok(response) = recv.recv() else { break };
        let Ok(mut frame) = serde_json::to_vec(&response) else {
            break;
        };
        frame.push(b'\n');
        if writer.write_all(&frame).is_err() || writer.flush().is_err() {
            break;
        }
    }
}

pub fn respond(req: Request, hwnd: HWND) -> Response {
    match catalog(&req, hwnd) {
        Ok(rows) => Response {
            rows,
            busy: crate::backup::state() == crate::backup::State::Choosing
                || apps::looking()
                || feeds::check() == feeds::Check::Checking
                || update::status().busy(),
            ..Default::default()
        },
        Err(error) => Response {
            error: Some(error),
            ..Default::default()
        },
    }
}

fn catalog(req: &Request, hwnd: HWND) -> Result<Vec<Setting>, String> {
    let cfg = config::parse(&std::fs::read_to_string(config::config_path()).unwrap_or_default())
        .map_err(|e| e.to_string())?;
    catalog_from(req, hwnd, cfg)
}

fn catalog_from(req: &Request, hwnd: HWND, cfg: config::Config) -> Result<Vec<Setting>, String> {
    let mut rows = Vec::new();
    let id = req.id.as_str();
    let value = &req.value;
    let flag = || value.as_bool().ok_or("Expected a switch");
    let text = || value.as_str().ok_or("Expected a selection");
    let add_app = |app| -> Result<(), String> {
        let list = apps::apps_after_adding(&cfg, app).ok_or(tr("It is in the AI tab already."))?;
        save_key("ai", "apps", &ai::apps_toml(&list))?;
        Ok(())
    };
    for page in pages() {
        for r in page.rows {
            let mut item = Setting {
                section: page.title.into(),
                title: tr(&r.label).into(),
                description: tr(&r.desc).into(),
                keywords: format!("{} {} {}", tr(page.title), r.label, r.desc),
                id: String::new(),
                kind: Kind::Info,
                value: Value::Null,
                options: vec![],
                default: None,
                enabled: true,
            };
            match r.control {
                Control::Toggle { table, key, get } => {
                    item.id = format!("pp.{table}.{key}");
                    item.kind = Kind::Toggle;
                    item.value = json!(get(&cfg));
                    if id == item.id {
                        save_key(table, key, &flag()?.to_string())?;
                    }
                }
                Control::Panel(name) => {
                    item.id = format!("pp.panel.{name}");
                    item.kind = Kind::Toggle;
                    item.value = json!(cfg.panels.iter().any(|p| p == name));
                    if id == item.id {
                        let list = toggle_panel(&cfg.panels, name, flag()?);
                        if list.is_empty() {
                            return Err("Keep at least one tab enabled".into());
                        }
                        save_keys(
                            "",
                            &[
                                ("panels", &toml_array(&list)),
                                ("panels_version", &config::PANELS_VERSION.to_string()),
                            ],
                        )?;
                    }
                }
                Control::Choice {
                    table,
                    key,
                    get,
                    options,
                } => {
                    item.id = format!("pp.{table}.{key}");
                    item.kind = Kind::Choice;
                    item.value = json!(get(&cfg));
                    item.options = options
                        .iter()
                        .map(|(v, l)| (tr(l).to_owned(), json!(v)))
                        .collect();
                    if id == item.id && item.options.iter().any(|(_, v)| v == value) {
                        save_key(table, key, &toml_string(text()?))?;
                    }
                }
                Control::Slider {
                    table,
                    key,
                    min,
                    max,
                    step,
                    unit,
                    get,
                } => {
                    item.id = format!("pp.{table}.{key}");
                    item.keywords.push_str(" @slider");
                    item.kind = Kind::Choice;
                    item.value = json!(slider_toml(get(&cfg), step));
                    item.options = (0..=((max - min) / step).round() as usize)
                        .map(|i| {
                            let n = slider_toml(min + i as f32 * step, step);
                            (format!("{n}{unit}"), json!(n))
                        })
                        .collect();
                    if id == item.id && item.options.iter().any(|(_, v)| v == value) {
                        save_key(table, key, text()?)?;
                    }
                }
                Control::Fixed(keys) => {
                    item.id = format!("pp.fixed.{}", r.label);
                    item.value = json!(keys);
                }
                Control::Language | Control::Themes | Control::Player => {
                    let (table, key, selected, options) = match r.control {
                        Control::Language => (
                            "general",
                            "language",
                            chosen_language(&cfg.general.language).to_owned(),
                            languages()
                                .into_iter()
                                .map(|(v, l)| (tr(l).to_owned(), json!(v)))
                                .collect(),
                        ),
                        Control::Themes => (
                            "",
                            "theme",
                            cfg.theme.clone(),
                            cfg.theme_names()
                                .into_iter()
                                .map(|n| (n.to_string(), json!(n)))
                                .collect(),
                        ),
                        _ => (
                            "music",
                            "player",
                            cfg.music.player.clone(),
                            std::iter::once((tr("Auto").to_owned(), json!("")))
                                .chain(
                                    apps::players(&cfg)
                                        .into_iter()
                                        .map(|n| (n.clone(), json!(n))),
                                )
                                .collect(),
                        ),
                    };
                    item.id = if table.is_empty() {
                        format!("pp.{key}")
                    } else {
                        format!("pp.{table}.{key}")
                    };
                    item.kind = Kind::Choice;
                    item.value = json!(selected);
                    item.options = options;
                    if id == item.id && item.options.iter().any(|(_, v)| v == value) {
                        let updated = save_key(table, key, &toml_string(text()?))?;
                        crate::i18n::apply(&updated.general.language);
                    }
                }
                Control::Muted | Control::Skipped => {
                    let (table, key, list) = if matches!(r.control, Control::Muted) {
                        ("notifications", "muted_apps", &cfg.notifications.muted_apps)
                    } else {
                        ("clipboard", "skip_apps", &cfg.clipboard.skip_apps)
                    };
                    for app in list {
                        let mut entry = item.clone();
                        entry.id = format!("pp.{table}.{key}.{app}");
                        entry.title = format!("{} · {app}", item.title);
                        entry.kind = Kind::Toggle;
                        entry.value = json!(true);
                        if id == entry.id {
                            save_key(
                                table,
                                key,
                                &toml_array(
                                    &list
                                        .iter()
                                        .filter(|n| *n != app)
                                        .cloned()
                                        .collect::<Vec<_>>(),
                                ),
                            )?;
                        }
                        rows.push(entry);
                    }
                    if !list.is_empty() {
                        continue;
                    }
                    item.id = format!("pp.empty.{key}");
                    item.value = json!("—");
                }
                Control::AiAssistants => {
                    for link in &ai::LINKS {
                        item.id = format!("pp.ai.show.{}", link.id);
                        item.title = link.name.into();
                        item.kind = Kind::Toggle;
                        item.value = json!(!ai::is_hidden(&cfg.ai, link.id));
                        if id == item.id
                            && let Some(list) = apps::hidden_after(&cfg, link.id, flag()?)
                        {
                            save_key("ai", "hidden", &toml_array(&list))?;
                        }
                        rows.push(item.clone());
                    }
                    for (i, a) in cfg.ai.apps.iter().enumerate() {
                        item.id = format!("pp.remove.ai.{i}");
                        item.title = a.name.clone();
                        item.kind = Kind::Action;
                        if id == item.id {
                            let mut list = cfg.ai.apps.clone();
                            list.remove(i);
                            save_key("ai", "apps", &ai::apps_toml(&list))?;
                        }
                        rows.push(item.clone());
                    }
                    continue;
                }
                Control::AiAdd => {
                    if id == "pp.scan" {
                        apps::look_again();
                    }
                    item.id = "pp.scan".into();
                    item.kind = Kind::Action;
                    rows.push(item.clone());
                    for a in apps::found(&cfg).unwrap_or_default() {
                        item.id = format!("pp.add.{}", a.target);
                        item.title = a.name.clone();
                        if id == item.id {
                            add_app(a)?;
                        }
                        rows.push(item.clone());
                    }
                    item.id = "pp.ai.paste".into();
                    item.title = tr("Paste link").into();
                    if id == item.id {
                        add_app(
                            ai::from_paste(
                                &crate::shell_util::clip::read_text(hwnd).unwrap_or_default(),
                            )
                            .ok_or(tr("The clipboard has no link or program path."))?,
                        )?;
                    }
                }
                Control::Calendars => {
                    item.kind = Kind::Action;
                    for (i, provider) in calendars::PROVIDERS.iter().enumerate() {
                        item.id = format!("pp.provider.{i}");
                        item.title = provider.name.into();
                        item.description = provider
                            .steps
                            .iter()
                            .map(|s| tr(s))
                            .collect::<Vec<_>>()
                            .join(" ");
                        if id == item.id {
                            crate::controls::system::open(provider.page);
                        }
                        rows.push(item.clone());
                    }
                    for (i, f) in feeds::feeds().iter().enumerate() {
                        item.id = format!("pp.remove.feed.{i}");
                        item.title = f.name.clone();
                        item.description = String::new();
                        if id == item.id {
                            feeds::remove(i);
                        }
                        rows.push(item.clone());
                    }
                    item.id = "pp.calendar.paste".into();
                    item.title = tr("Paste link").into();
                    if id == item.id {
                        feeds::add(&crate::shell_util::clip::read_text(hwnd).unwrap_or_default());
                    }
                    item.description = calendars::words(&feeds::check()).0;
                }
                Control::Backup => {
                    use crate::backup::{self, State};
                    match id {
                        "pp.backup.export" => backup::export(),
                        "pp.backup.choose" => backup::choose(),
                        "pp.backup.cancel" => backup::forget(),
                        "pp.backup.restore" if backup::restore() => update::ask_restart(),
                        _ => {}
                    }
                    let state = backup::state();
                    let actions = if state == State::Ready {
                        [("pp.backup.restore", "Restore and restart"), ("pp.backup.cancel", "Cancel")]
                    } else {
                        [("pp.backup.export", "Export"), ("pp.backup.choose", "Restore")]
                    };
                    for (key, label) in actions {
                        item.id = key.into();
                        item.kind = Kind::Action;
                        item.enabled = state != State::Choosing;
                        item.title = format!("{} · {}", tr("Backup"), tr(label));
                        item.description = super::window::backup_words(&state).unwrap_or_default().into();
                        rows.push(item.clone());
                    }
                    continue;
                }
                Control::DataFolder => {
                    for (key, title, path) in [
                        ("pp.folder", tr("Open data folder"), config::data_dir()),
                        ("pp.config", tr("Open config file"), config::config_path()),
                    ] {
                        item.id = key.into();
                        item.kind = Kind::Action;
                        item.title = title.into();
                        item.description = path.display().to_string();
                        if id == item.id {
                            crate::controls::system::open(&item.description);
                        }
                        rows.push(item.clone());
                    }
                    continue;
                }
                Control::Updates => {
                    let status = update::status();
                    let (words, label, hit) = super::window::update_words(&status);
                    item.kind = Kind::Action;
                    item.enabled =
                        !matches!(status, update::Status::Verifying | update::Status::Looking);
                    item.id = match hit {
                        super::window::Hit::InstallUpdate => "pp.install",
                        super::window::Hit::PauseUpdate => "pp.pause",
                        _ => "pp.check",
                    }
                    .into();
                    item.description = format!(
                        "PixelPerch {} · {}",
                        update::VERSION,
                        words.unwrap_or_default()
                    );
                    item.title = label.into();
                    let can_cancel = matches!(
                        status,
                        update::Status::Downloading { .. }
                            | update::Status::Retrying(..)
                            | update::Status::Paused(_)
                            | update::Status::Failed(_, 1..)
                    );
                    let failed = matches!(status, update::Status::Failed(..));
                    item.value = json!({"cancel":can_cancel,"failed":failed,"percent":match &status {
                        update::Status::Downloading{bytes,total,..}=>Some(100*bytes/total),
                        _=>None,
                    }});
                    if id == "pp.cancel-update" && can_cancel {
                        update::interrupt(true);
                    }
                    if id == "pp.manual-update" && failed {
                        crate::controls::system::open(
                            "https://github.com/bhwa233/PixelPerch/releases/latest/download/PixelPerch-Setup.exe",
                        );
                    }
                    if item.enabled && id == item.id {
                        match id {
                            "pp.install" => update::ask_install(),
                            "pp.pause" => update::interrupt(false),
                            _ => update::check_now(),
                        }
                    }
                }
                Control::Remote(_) => continue,
            }
            rows.push(item);
        }
    }
    if !id.is_empty() {
        return catalog(&Request::default(), hwnd);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_settings_have_unique_targets_and_preserve_choices() {
        let rows = catalog_from(
            &Request::default(),
            HWND::default(),
            config::Config::default(),
        )
        .unwrap();
        let mut seen = std::collections::HashSet::new();
        for r in &rows {
            assert!(seen.insert(r.id.as_str()), "duplicate {}", r.id);
            if r.kind == Kind::Choice {
                assert!(!r.options.is_empty(), "{}", r.id);
            }
        }
        assert!(
            seen.contains("pp.taskbar.enabled")
                && seen.contains("pp.theme")
                && seen.contains("pp.general.language")
        );
    }
}
