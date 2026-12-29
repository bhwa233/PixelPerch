#![windows_subsystem = "windows"]

mod app;
mod clipboard;
mod clipboard_merge;
mod clipboard_panel;
mod data_transfer;
mod desktop_cards;
mod translation_panel;
mod translation;
mod file_panel;
mod field_style;
mod files;
mod i18n;
mod launcher;
mod notes;
mod notes_panel;
mod ocr;
mod ocr_history;
mod ocr_preview;
mod platform;
mod plugins;
mod screenshot_panel;
mod screenshots;
mod settings;
mod storage;
mod sync;
mod sync_crypto;
mod ui;
mod updates;
mod win_v;

fn main() {
    let mut hidden = false;
    let mut managed = false;
    let mut parent_pid: Option<u32> = None;
    let mut window_probe = false;
    let mut pending_restore = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--managed-by-spark" || arg == "--managed-by-pixelperch" {
            managed = true;
            hidden = true;
            continue;
        }
        if arg == "--parent-pid" {
            parent_pid = args.next().and_then(|v| v.to_str()?.parse::<u32>().ok());
            continue;
        }
        if arg == "--apply-backup" {
            let Some(path) = args.next().map(std::path::PathBuf::from) else {
                return;
            };
            let Some(parent) = args
                .next()
                .and_then(|arg| arg.to_str()?.parse::<u32>().ok())
            else {
                return;
            };
            let Some(created) = args
                .next()
                .and_then(|arg| arg.to_str()?.parse::<u64>().ok())
            else {
                platform::show_startup_message(
                    "Backup restart is missing the parent process creation time".into(),
                );
                return;
            };
            pending_restore = Some((path, parent, created));
        }
        if arg == "--restore-winv" {
            let result = (|| {
                let data_dir = crate::storage::data_directory()?;
                let _instance = platform::host::SingleInstance::acquire(&data_dir)?
                    .ok_or_else(|| std::io::Error::other("Quit spark before restoring Win+V"))?;
                win_v::configure(&data_dir, win_v::Action::Disable)
            })();
            if let Err(error) = result {
                eprintln!("{error}");
                std::process::exit(1);
            }
            return;
        }
        hidden |= arg == "--autostart";
        window_probe |= arg == "--window-probe";
    }
    if let Some((_, parent, created)) = &pending_restore
        && let Err(error) = platform::host::wait_for_exit(*parent, *created)
    {
        platform::show_startup_message(format!("Could not wait for spark to exit: {error}"));
        return;
    }
    match crate::storage::data_directory() {
        Ok(data_dir) => {
            platform::host::install_crash_hook(data_dir.clone());
            let _instance = if !window_probe {
                match platform::host::SingleInstance::acquire(&data_dir) {
                    Ok(Some(guard)) => Some(guard),
                    Ok(None) => return,
                    Err(error) => {
                        platform::show_startup_message(format!(
                            "Could not lock spark data: {error}"
                        ));
                        return;
                    }
                }
            } else {
                None
            };
            let mut restore_notice = match data_transfer::recover_interrupted_import(&data_dir) {
                Ok(notice) => notice,
                Err(error) => {
                    platform::show_startup_message(format!(
                        "Could not recover the interrupted backup restore: {error}"
                    ));
                    return;
                }
            };
            if let Some((path, _, _)) = pending_restore {
                restore_notice = Some(match data_transfer::apply_staged_import(&data_dir, &path) {
                    Ok(summary) => format!(
                        "Restored {} file(s) ({} bytes)",
                        summary.files, summary.bytes
                    ),
                    Err(error) => match data_transfer::import_recovery_pending(&data_dir) {
                        Ok(false) => format!("Could not restore backup: {error}"),
                        Ok(true) | Err(_) => {
                            platform::show_startup_message(format!(
                                "Backup recovery is pending: {error}"
                            ));
                            return;
                        }
                    },
                });
            }
            if let Some(restore) = app::run(hidden, window_probe, managed, parent_pid, restore_notice) {
                let restart = std::env::current_exe().and_then(|exe| {
                    let created = platform::host::current_process_creation()?;
                    let path = restore.keep()?;
                    let mut command = std::process::Command::new(exe);
                    command
                        .arg("--apply-backup")
                        .arg(&path)
                        .arg(std::process::id().to_string())
                        .arg(created.to_string());
                    if managed {
                        command.arg("--managed-by-spark");
                        if let Some(pid) = parent_pid {
                            command.arg("--parent-pid").arg(pid.to_string());
                        }
                    }
                    if window_probe {
                        command.arg("--window-probe");
                    }
                    if let Err(error) = command.spawn() {
                        std::fs::remove_file(path)?;
                        return Err(error);
                    }
                    Ok(())
                });
                if let Err(error) = restart {
                    platform::show_startup_message(format!("Could not restart spark: {error}"));
                }
            }
            drop(_instance);
        }
        Err(error) => platform::show_startup_message(format!(
            "Could not open spark data directory: {error}"
        )),
    }
}
