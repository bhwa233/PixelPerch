mod calculator;
pub mod commands;
pub mod icons;
mod name;
pub(crate) mod query;
mod shell;
pub mod state;

pub use calculator::calculate;
pub use state::LauncherState;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub struct Shortcut {
    pub name: String,
    pub path: PathBuf,
    search_name: name::Name,
    identity: Identity,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Identity {
    Packaged(String),
    File(String, String, String),
    Shortcut(String),
}

pub enum DirectoryChange {
    Add(PathBuf),
    Remove(PathBuf),
}

pub struct Catalog {
    pub apps: Vec<Shortcut>,
    pub portable_directories: Vec<PathBuf>,
    pub errors: Vec<String>,
}

impl Shortcut {
    fn new(name: String, path: PathBuf, identity: Identity) -> Self {
        Self {
            search_name: name::Name::new(&name),
            name,
            path,
            identity,
        }
    }

    pub fn id(&self) -> String {
        match &self.identity {
            Identity::Packaged(id) => format!("uwp:{id}"),
            Identity::File(path, args, dir) => format!("file:{path}|{args}|{dir}"),
            Identity::Shortcut(path) => format!("lnk:{path}"),
        }
    }
}

fn scan(directory: &Path, shortcuts: &mut Vec<Shortcut>, errors: &mut Vec<String>) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        // A new Windows profile can have no per-user Programs directory.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            errors.push(format!("{}: {error}", directory.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(format!("{}: {error}", directory.display()));
                continue;
            }
        };
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        if metadata.is_dir() {
            // Start menu junctions can point back to an ancestor. Match the
            // portable scanner's directory policy before descending.
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                scan(&path, shortcuts, errors);
            }
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && let Some(name) = path.file_stem().and_then(|stem| stem.to_str())
        {
            let identity = shell::shortcut_identity(&path)
                .unwrap_or_else(|| Identity::Shortcut(path.to_string_lossy().to_lowercase()));
            shortcuts.push(Shortcut::new(name.to_owned(), path, identity));
        }
    }
}

pub fn index(
    data_directory: &Path,
    directories: &[PathBuf],
    change: Option<DirectoryChange>,
) -> io::Result<Catalog> {
    let settings = data_directory.join("launcher-portable.json");
    let mut portable_directories: Vec<PathBuf> = match fs::read(&settings) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    if let Some(change) = change {
        match change {
            DirectoryChange::Add(path) => {
                let metadata = fs::metadata(&path)?;
                if !metadata.is_dir() || !plain(&path)? {
                    return Err(io::Error::other(
                        "Choose a local directory without symbolic links or junctions",
                    ));
                }
                if !portable_directories
                    .iter()
                    .any(|entry| entry.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                {
                    portable_directories.push(path);
                }
            }
            DirectoryChange::Remove(path) => portable_directories.retain(|entry| entry != &path),
        }
        fs::create_dir_all(data_directory)?;
        crate::storage::write_atomic(&settings, &serde_json::to_vec(&portable_directories)?)?;
    }
    shell::initialized(|| Ok(build_index(directories, portable_directories)))
}

fn build_index(directories: &[PathBuf], portable_directories: Vec<PathBuf>) -> Catalog {
    let mut shortcuts = Vec::new();
    let mut errors = Vec::new();
    for directory in directories {
        scan(directory, &mut shortcuts, &mut errors);
    }
    match shell::apps_folder() {
        Ok(apps) => shortcuts.extend(apps),
        Err(error) => errors.push(format!("Windows AppsFolder: {error}")),
    }
    for directory in &portable_directories {
        if let Err(error) = scan_portable(directory, &mut shortcuts) {
            errors.push(format!("{}: {error}", directory.display()));
        }
    }
    let mut unique = HashSet::new();
    shortcuts.retain(|entry| unique.insert(entry.identity.clone()));
    shortcuts.sort_by(|a, b| a.search_name.folded.cmp(&b.search_name.folded));
    Catalog {
        apps: shortcuts,
        portable_directories,
        errors,
    }
}

fn plain(path: &Path) -> io::Result<bool> {
    for part in path.ancestors().filter(|part| !part.as_os_str().is_empty()) {
        if part.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

fn scan_portable(directory: &Path, shortcuts: &mut Vec<Shortcut>) -> io::Result<()> {
    if !plain(directory)? {
        return Err(io::Error::other(
            "The portable directory contains a symbolic link or junction",
        ));
    }
    let mut executable = Vec::new();
    scan_portable_level(directory, &mut executable, true)?;
    executable
        .sort_by(|a, b| (&a.search_name.folded, &a.path).cmp(&(&b.search_name.folded, &b.path)));
    // The existing Pane launcher indexes up to 300 candidates from each portable folder.
    const LIMIT: usize = 300;
    let limited = executable.len() > LIMIT;
    shortcuts.extend(executable.into_iter().take(LIMIT));
    if limited {
        return Err(io::Error::other(format!(
            "Showing the first {LIMIT} portable apps"
        )));
    }
    Ok(())
}

fn scan_portable_level(
    directory: &Path,
    apps: &mut Vec<Shortcut>,
    include_children: bool,
) -> io::Result<()> {
    for item in fs::read_dir(directory)? {
        let item = item?;
        let path = item.path();
        if item.path().symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        let kind = item.file_type()?;
        if include_children && kind.is_dir() {
            scan_portable_level(&path, apps, false)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && let Some(name) = path.file_stem().and_then(|name| name.to_str())
        {
            let lower = name.to_lowercase();
            let auxiliary = [
                "setup", "install", "update", "updater", "crash", "crashpad", "helper", "reporter",
            ];
            if !auxiliary.iter().any(|item| lower.contains(item)) {
                let identity = Identity::File(
                    path.to_string_lossy().to_lowercase(),
                    String::new(),
                    String::new(),
                );
                apps.push(Shortcut::new(name.to_owned(), path, identity));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn search(shortcuts: &[Shortcut], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let mut scored = shortcuts
        .iter()
        .enumerate()
        .filter_map(|(index, app)| app.search_name.score(&query).map(|score| (index, score)))
        .collect::<Vec<_>>();
    scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    scored.into_iter().map(|(index, _)| index).collect()
}

pub fn search_with_state(shortcuts: &[Shortcut], query: &str, state: &LauncherState) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        let mut items: Vec<(usize, bool, Option<i64>)> = shortcuts
            .iter()
            .enumerate()
            .filter_map(|(index, app)| {
                let id = app.id();
                if state.hidden.contains(&id) {
                    return None;
                }
                let pinned = state.is_pinned(&id);
                let recent = state.usage.get(&id).map(|usage| usage.last_used_unix);
                (pinned || recent.is_some()).then_some((index, pinned, recent))
            })
            .collect();
        items.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        return items.into_iter().map(|(index, _, _)| index).collect();
    }
    let mut scored = shortcuts
        .iter()
        .enumerate()
        .filter_map(|(index, app)| {
            let id = app.id();
            if state.hidden.contains(&id) {
                return None;
            }
            let mut best = app.search_name.score(&query);
            if let Some(aliases) = state.aliases.get(&id) {
                for alias in aliases {
                    let alias_name = name::Name::new(alias);
                    if let Some(score) = alias_name.score(&query) {
                        best = Some(best.map_or(score, |cur| cur.max(score)));
                    }
                }
            }
            best.map(|base| (index, i32::from(base) + state.learning_bonus(&query, &id)))
        })
        .collect::<Vec<_>>();
    scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    scored.into_iter().map(|(index, _)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{Interface, PCWSTR, w},
    };

    #[test]
    #[ignore = "requires PANE_TEST_MENU with Broken.lnk, Sibling.lnk and a junction to Outside.lnk"]
    fn start_menu_scan_skips_junctions_and_keeps_sibling_shortcuts() {
        let directory = PathBuf::from(std::env::var_os("PANE_TEST_MENU").unwrap());
        let mut shortcuts = Vec::new();
        let mut errors = Vec::new();
        shell::initialized(|| {
            scan(&directory, &mut shortcuts, &mut errors);
            Ok(())
        })
        .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let mut names: Vec<_> = shortcuts.into_iter().map(|item| item.name).collect();
        names.sort();
        assert_eq!(names, ["Broken", "Sibling"]);
    }

    #[test]
    fn windows_index_keeps_distinct_shortcuts_and_restores_portable_directories() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let programs = root.join("menu");
        let portable = root.join("portable");
        let children = portable.join("tools");
        let deep = children.join("deeper");
        fs::create_dir(&programs).unwrap();
        fs::create_dir_all(&deep).unwrap();
        let command = PathBuf::from(std::env::var_os("ComSpec").unwrap());
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let target = wide(&command);
        let home = wide(root);
        let second = wide(&programs);
        shell::initialized(|| {
            for (name, args, directory) in [
                ("Fixture exact", w!("/c exit"), &home),
                ("Fixture duplicate", w!("/c exit"), &home),
                ("Fixture argument", w!("/c whoami"), &home),
                ("Fixture working directory", w!("/c exit"), &second),
            ] {
                let link: IShellLinkW =
                    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.unwrap();
                let file = link.cast::<IPersistFile>().unwrap();
                let path = wide(&programs.join(format!("{name}.lnk")));
                unsafe {
                    link.SetPath(PCWSTR(target.as_ptr())).unwrap();
                    link.SetArguments(args).unwrap();
                    link.SetWorkingDirectory(PCWSTR(directory.as_ptr()))
                        .unwrap();
                    file.Save(PCWSTR(path.as_ptr()), true).unwrap();
                }
            }
            Ok(())
        })
        .unwrap();
        for path in [
            portable.join("PortableFixture.exe"),
            children.join("ChildFixture.exe"),
            portable.join("PortableFixtureUpdater.exe"),
            deep.join("DeepFixture.exe"),
        ] {
            fs::copy(&command, path).unwrap();
        }
        let added = index(
            root,
            std::slice::from_ref(&programs),
            Some(DirectoryChange::Add(portable.clone())),
        )
        .unwrap();
        assert!(added.errors.is_empty(), "{:?}", added.errors);
        let fixtures: Vec<_> = search(&added.apps, "fixture")
            .into_iter()
            .filter(|&index| added.apps[index].path.parent() == Some(programs.as_path()))
            .collect();
        assert_eq!(fixtures.len(), 3);
        assert!(
            fixtures
                .iter()
                .any(|&index| added.apps[index].name == "Fixture argument")
        );
        assert!(
            fixtures
                .iter()
                .any(|&index| added.apps[index].name == "Fixture working directory")
        );
        assert!(
            added
                .apps
                .iter()
                .any(|app| matches!(app.identity, Identity::Packaged(_)))
        );
        assert_eq!(search(&added.apps, "PortableFixture").len(), 1);
        assert_eq!(search(&added.apps, "ChildFixture").len(), 1);
        assert!(search(&added.apps, "DeepFixture").is_empty());
        let loaded = index(root, std::slice::from_ref(&programs), None).unwrap();
        assert_eq!(
            loaded.portable_directories.as_slice(),
            std::slice::from_ref(&portable)
        );
        let removed = index(root, &[programs], Some(DirectoryChange::Remove(portable))).unwrap();
        assert!(removed.portable_directories.is_empty());
        assert!(search(&removed.apps, "PortableFixture").is_empty());
    }
}
