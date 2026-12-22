use crate::{
    platform::win_v::{self, Registry},
    storage,
};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Copy)]
pub enum Action {
    Refresh,
    Enable,
    Disable,
    SystemHistory(bool),
    Restart,
}

impl Action {
    pub fn for_clipboard_module(self, enabled: bool) -> Self {
        if enabled || matches!(self, Self::Restart) {
            self
        } else {
            Self::Disable
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct State {
    pub enabled: bool,
    pub restoring: bool,
    pub system_history_disabled: bool,
}

#[derive(Deserialize, Serialize)]
struct Journal {
    restoring: bool,
    original_hotkeys: Option<String>,
    applied_hotkeys: Option<String>,
    original_history: Option<OriginalHistory>,
    previous_shell: Option<u32>,
    hotkey_restore: Option<HotkeyRestore>,
}

#[derive(Deserialize, Serialize)]
struct OriginalHistory {
    value: Option<u32>,
}

#[derive(Deserialize, Serialize)]
struct HotkeyRestore {
    from: Option<String>,
    to: Option<String>,
}

pub fn configure(data: &Path, action: Action) -> io::Result<State> {
    let registry = Registry::default();
    let path = data.join("win-v.json");
    let mut state = change(&path, &registry, action, win_v::shell_pid())?;
    if matches!(action, Action::Restart) && (state.enabled || state.restoring) {
        win_v::restart_explorer()?;
        state = change(&path, &registry, Action::Refresh, win_v::shell_pid())?;
    }
    Ok(state)
}

fn change(
    path: &Path,
    registry: &Registry,
    action: Action,
    shell: Option<u32>,
) -> io::Result<State> {
    let previous = match fs::read(path) {
        Ok(bytes) => Some(serde_json::from_slice::<Journal>(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut journal = match previous {
        Some(journal) => journal,
        None if matches!(action, Action::Enable) => {
            let original_hotkeys = registry.hotkeys()?;
            let original = original_hotkeys.as_deref().unwrap_or("");
            let applied_hotkeys = (!original
                .chars()
                .any(|letter| letter.eq_ignore_ascii_case(&'V')))
            .then(|| format!("{original}V"));
            let journal = Journal {
                restoring: false,
                original_hotkeys,
                applied_hotkeys,
                original_history: None,
                previous_shell: None,
                hotkey_restore: None,
            };
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            save(path, &journal)?;
            journal
        }
        None => return Ok(State::default()),
    };

    if matches!(action, Action::Disable) && !journal.restoring {
        journal.restoring = true;
        journal.previous_shell = shell.filter(|_| journal.applied_hotkeys.is_some());
        save(path, &journal)?;
    }
    if journal.restoring {
        if let Some(applied) = journal.applied_hotkeys.as_deref() {
            if journal.hotkey_restore.is_none() {
                let current = registry.hotkeys()?;
                let mut restored = current.clone();
                if current.as_deref() == Some(applied) {
                    restored = journal.original_hotkeys.clone();
                } else if let Some(value) = restored.as_mut()
                    && let Some(index) = value.rfind('V')
                {
                    value.remove(index);
                }
                journal.hotkey_restore = Some(HotkeyRestore {
                    from: current,
                    to: restored,
                });
                save(path, &journal)?;
            }
            if let Some(restore) = &journal.hotkey_restore
                && restore.from != restore.to
                && registry.hotkeys()? == restore.from
            {
                // A missing taskbar does not prove Explorer has exited.
                journal.previous_shell = shell.or(journal.previous_shell);
                save(path, &journal)?;
                // Compare with the journaled value so a crash cannot remove a second V.
                registry.set_hotkeys(restore.to.as_deref())?;
            }
            journal.applied_hotkeys = None;
            journal.hotkey_restore = None;
            save(path, &journal)?;
        }
        if let Some(original) = &journal.original_history {
            if registry.history()? == Some(0) {
                registry.set_history(original.value)?;
            }
            journal.original_history = None;
            save(path, &journal)?;
        }
        let waiting_for_shell = journal.previous_shell.is_some()
            && !shell.is_some_and(|shell| Some(shell) != journal.previous_shell);
        if !waiting_for_shell {
            storage::remove_file(path)?;
        }
        return Ok(State {
            restoring: waiting_for_shell,
            ..State::default()
        });
    }

    if let Some(applied) = journal.applied_hotkeys.as_deref()
        && registry.hotkeys()? == journal.original_hotkeys
    {
        registry.set_hotkeys(Some(applied))?;
    }
    if let Action::SystemHistory(disable) = action {
        if disable && journal.original_history.is_none() {
            journal.original_history = Some(OriginalHistory {
                value: registry.history()?,
            });
            save(path, &journal)?;
        } else if !disable && let Some(original) = &journal.original_history {
            if registry.history()? == Some(0) {
                registry.set_history(original.value)?;
            }
            journal.original_history = None;
            save(path, &journal)?;
        }
    }
    if let Some(original) = &journal.original_history
        && registry.history()? == original.value
    {
        registry.set_history(Some(0))?;
    }
    Ok(State {
        enabled: true,
        restoring: false,
        system_history_disabled: journal.original_history.is_some()
            && registry.history()? == Some(0),
    })
}

fn save(path: &Path, journal: &Journal) -> io::Result<()> {
    storage::write_atomic(path, &serde_json::to_vec(journal)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW},
        core::PCWSTR,
    };

    #[test]
    fn restoration_resumes_and_preserves_later_registry_changes() {
        struct Key(Vec<u16>);
        impl Drop for Key {
            fn drop(&mut self) {
                unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr()) };
            }
        }
        let isolated = Key(
            format!("Software\\PaneRust-WinV-Test-{}", uuid::Uuid::new_v4())
                .encode_utf16()
                .chain([0])
                .collect(),
        );
        let key: PCWSTR = isolated.0.as_ptr();
        let registry = Registry {
            advanced: key,
            clipboard: key,
        };
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("win-v.json");
        registry.set_hotkeys(Some("X")).unwrap();
        assert!(
            change(&file, &registry, Action::Enable, Some(100))
                .unwrap()
                .enabled
        );
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XV"));
        change(&file, &registry, Action::SystemHistory(true), Some(100)).unwrap();
        assert_eq!(registry.history().unwrap(), Some(0));
        registry.set_hotkeys(Some("XVVZ")).unwrap();
        let mut journal: Journal = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        journal.restoring = true;
        journal.previous_shell = Some(100);
        journal.hotkey_restore = Some(HotkeyRestore {
            from: Some("XVVZ".into()),
            to: Some("XVZ".into()),
        });
        save(&file, &journal).unwrap();
        registry.set_hotkeys(Some("XVZ")).unwrap();
        assert!(
            change(&file, &registry, Action::Refresh, Some(100))
                .unwrap()
                .restoring
        );
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XVZ"));
        assert_eq!(registry.history().unwrap(), None);
        assert!(
            !change(&file, &registry, Action::Refresh, Some(101))
                .unwrap()
                .restoring
        );
        assert!(!file.exists());

        registry.set_hotkeys(Some("XZ")).unwrap();
        registry.set_history(Some(1)).unwrap();
        assert!(
            change(
                &file,
                &registry,
                Action::Enable.for_clipboard_module(true),
                Some(101)
            )
            .unwrap()
            .enabled
        );
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XZV"));
        change(&file, &registry, Action::SystemHistory(true), Some(101)).unwrap();
        assert_eq!(registry.history().unwrap(), Some(0));
        let state = change(
            &file,
            &registry,
            Action::Refresh.for_clipboard_module(false),
            Some(101),
        )
        .unwrap();
        assert!(!state.enabled && state.restoring);
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XZ"));
        assert_eq!(registry.history().unwrap(), Some(1));
        let state = change(
            &file,
            &registry,
            Action::Enable.for_clipboard_module(false),
            Some(102),
        )
        .unwrap();
        assert!(!state.enabled && !state.restoring);
        assert!(!file.exists());

        // Explorer restarted after the restore was journaled but before the registry write.
        change(&file, &registry, Action::Enable, Some(102)).unwrap();
        let mut journal: Journal = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        journal.restoring = true;
        journal.previous_shell = Some(102);
        journal.hotkey_restore = Some(HotkeyRestore {
            from: Some("XZV".into()),
            to: Some("XZ".into()),
        });
        save(&file, &journal).unwrap();
        let state = change(&file, &registry, Action::Refresh, Some(103)).unwrap();
        assert!(!state.enabled && state.restoring);
        assert!(file.exists());
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XZ"));
        assert!(
            change(&file, &registry, Action::Refresh, Some(103))
                .unwrap()
                .restoring
        );
        assert!(
            !change(&file, &registry, Action::Refresh, Some(104))
                .unwrap()
                .restoring
        );
        assert!(!file.exists());

        change(&file, &registry, Action::Enable, Some(104)).unwrap();
        let mut journal: Journal = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        journal.restoring = true;
        journal.previous_shell = Some(104);
        save(&file, &journal).unwrap();
        assert!(
            change(&file, &registry, Action::Refresh, None)
                .unwrap()
                .restoring
        );
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XZ"));
        assert!(
            change(&file, &registry, Action::Refresh, Some(104))
                .unwrap()
                .restoring
        );
        assert!(
            !change(&file, &registry, Action::Refresh, Some(105))
                .unwrap()
                .restoring
        );
        assert!(!file.exists());

        registry.set_hotkeys(Some("XVZ")).unwrap();
        registry.set_history(Some(1)).unwrap();
        change(&file, &registry, Action::Enable, Some(104)).unwrap();
        change(&file, &registry, Action::SystemHistory(true), Some(104)).unwrap();
        let state = change(&file, &registry, Action::Disable, Some(104)).unwrap();
        assert!(!state.enabled);
        assert_eq!(registry.hotkeys().unwrap().as_deref(), Some("XVZ"));
        assert_eq!(registry.history().unwrap(), Some(1));
        assert!(!state.restoring);
        assert!(!file.exists());
    }
}
