use super::{
    Plugin, SYNC_ENTITY, api,
    api::{Effect, Hit, LauncherAttachment, ViewDocument, ViewKind, ViewUpdate},
    entry, read_plugin, session,
};
use crate::storage;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, session::Session>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<PathBuf, session::Session>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Plugin {
    pub(crate) fn check_authorized(&self, permission: &str) -> crate::storage::Result<()> {
        let checked = read_plugin(&self.directory)?;
        if !checked.granted || checked.digest != self.digest || !checked.permits(permission) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Plugin permission is not authorized",
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn start_session(
        &self,
    ) -> crate::storage::Result<(session::Session, async_channel::Receiver<session::Event>)> {
        let checked = read_plugin(&self.directory)?;
        if !checked.granted || checked.digest != self.digest {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Plugin is not authorized",
            )
            .into());
        }
        let mut active = sessions().lock().unwrap();
        if active.contains_key(&self.directory) {
            return Err(io::Error::other("Plugin session is already running").into());
        }
        let (events, incoming) = async_channel::unbounded();
        let session = session::Session::start(
            &entry(&self.directory, &self.manifest.entry)?,
            &self.directory,
            &self.manifest.id,
            &self.manifest.permissions,
            events,
        )?;
        active.insert(self.directory.clone(), session.clone());
        Ok((session, incoming))
    }

    pub(crate) fn session_is_current(&self, candidate: &session::Session) -> bool {
        sessions()
            .lock()
            .unwrap()
            .get(&self.directory)
            .is_some_and(|current| current.same(candidate))
    }

    pub(crate) fn stop_session(&self) -> crate::storage::Result<()> {
        let session = sessions().lock().unwrap().remove(&self.directory);
        if let Some(session) = session {
            futures_lite::future::block_on(session.stop()).map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub(crate) fn config(
        &self,
        data: &Path,
        key: &str,
        value: Option<&Value>,
    ) -> crate::storage::Result<Value> {
        if self.permits("sync.settings")
            && self.manifest.sync_settings.iter().any(|item| item == key)
        {
            let field = self.sync_field(key);
            let mut store = crate::sync::SyncStore::open(data)?;
            if let Some(value) = value {
                let payload = serde_json::to_string(value)?;
                store.enqueue_record("setting", SYNC_ENTITY, &field, Some(&payload), false)?;
                return Ok(Value::Bool(true));
            }
            if let Some(payload) = store.read_plugin_setting(&field)? {
                return Ok(serde_json::from_str(&payload)?);
            }
        }

        let path = self.directory.join("host-config.json");
        let mut all = match path.symlink_metadata() {
            Ok(metadata) if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(
                    io::Error::other("Plugin configuration cannot be a symbolic link").into(),
                );
            }
            Ok(_) => serde_json::from_slice::<serde_json::Map<String, Value>>(&fs::read(&path)?)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(error) => return Err(error.into()),
        };
        if let Some(value) = value {
            all.insert(key.to_owned(), value.clone());
            storage::write_atomic(&path, &serde_json::to_vec(&all)?)?;
            Ok(Value::Bool(true))
        } else {
            Ok(all.remove(key).unwrap_or(Value::Null))
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        self.granted
            && self.manifest.extensions.launcher.iter().any(|prefix| {
                query == prefix
                    || query
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
            })
    }

    pub async fn search(&self, query: &str) -> crate::storage::Result<Vec<Hit>> {
        let mut hits = self.call(api::Search { query }).await?;
        for hit in &mut hits {
            if let Some(icon) = &mut hit.icon {
                if icon
                    .components()
                    .any(|component| !matches!(component, Component::Normal(_)))
                {
                    return Err(
                        io::Error::other("Plugin result icons must use relative paths").into(),
                    );
                }
                let path = self.directory.join(&*icon).canonicalize()?;
                if !path.starts_with(&self.directory) || !path.is_file() {
                    return Err(io::Error::other(
                        "Plugin result icon must be inside its directory",
                    )
                    .into());
                }
                *icon = path;
            }
        }
        Ok(hits)
    }

    pub async fn execute(
        &self,
        id: &str,
        action: Option<&str>,
        attachment: Option<LauncherAttachment>,
    ) -> crate::storage::Result<Effect> {
        if attachment.is_some() {
            self.check_authorized("attachments.read")?;
        }
        let effect = self
            .call(api::Action {
                id,
                action,
                attachment,
            })
            .await?;
        self.check_effect(&effect)?;
        Ok(effect)
    }

    pub fn allows_view(&self, kind: ViewKind, view: &str) -> bool {
        self.granted
            && match kind {
                ViewKind::Panel => self.manifest.extensions.panels.iter().any(|id| id == view),
                ViewKind::Settings => self.manifest.extensions.settings.as_deref() == Some(view),
                ViewKind::Card => {
                    self.permits("desktop.card")
                        && self.manifest.extensions.cards.iter().any(|id| id == view)
                }
            }
    }

    pub async fn view(&self, kind: ViewKind, view: &str) -> crate::storage::Result<ViewDocument> {
        self.check_view(kind, view)?;
        self.call(api::OpenView { kind, view }).await
    }

    pub async fn view_action(
        &self,
        kind: ViewKind,
        view: &str,
        id: &str,
    ) -> crate::storage::Result<ViewUpdate> {
        self.check_view(kind, view)?;
        let update = self.call(api::ViewAction { kind, view, id }).await?;
        if let Some(effect) = &update.effect {
            self.check_effect(effect)?;
        }
        Ok(update)
    }

    fn check_view(&self, kind: ViewKind, view: &str) -> io::Result<()> {
        if self.allows_view(kind, view) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This plugin view has not been registered and enabled",
            ))
        }
    }

    fn check_effect(&self, effect: &Effect) -> io::Result<()> {
        if matches!(effect, Effect::Copy { .. }) && !self.permits("clipboard.write") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The plugin has no clipboard.write permission",
            ));
        }
        Ok(())
    }

    async fn call<R: api::Request>(&self, request: R) -> crate::storage::Result<R::Response> {
        let checked = read_plugin(&self.directory)?;
        if !checked.granted || checked.digest != self.digest {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The plugin must be enabled again after its manifest changes",
            )
            .into());
        }
        let session = sessions()
            .lock()
            .unwrap()
            .get(&self.directory)
            .cloned()
            .ok_or_else(|| io::Error::other("Plugin session is not running"))?;
        let result = session
            .call(R::METHOD, serde_json::to_value(request)?, None)
            .await
            .map_err(io::Error::other)?;
        let checked = read_plugin(&self.directory)?;
        if !checked.granted || checked.digest != self.digest || !self.session_is_current(&session) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Plugin session is no longer authorized",
            )
            .into());
        }
        Ok(serde_json::from_value(result)?)
    }
}

pub fn install(data: &Path, source: &Path) -> crate::storage::Result<()> {
    let root = data.join("plugins");
    fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let source = source.canonicalize()?;
    if root.starts_with(&source) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a plugin outside Pane's plugin directory",
        )
        .into());
    }
    let preview = read_plugin(&source)?;
    let folder = root.join(&preview.manifest.id);
    if folder.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "That plugin is already installed",
        )
        .into());
    }
    let staged = tempfile::tempdir_in(root)?;
    copy_plugin_directory(&source, staged.path())?;
    let copied = read_plugin(staged.path())?;
    if copied.digest != preview.digest {
        return Err(io::Error::other("The plugin manifest changed during installation").into());
    }
    fs::rename(staged.path(), folder)?;
    Ok(())
}

fn safe_zip_rel_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') || name.contains(':') {
        return None;
    }
    let mut out = PathBuf::new();
    for segment in name.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => return None,
            part => out.push(part),
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn extract_zip_safe(archive_path: &Path, dest_root: &Path) -> crate::storage::Result<()> {
    use flate2::read::DeflateDecoder;
    use std::io::Read;

    let bytes = fs::read(archive_path)?;
    // Locate End of Central Directory (PK\x05\x06)
    let eocd = bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Not a valid ZIP archive"))?;
    if eocd + 22 > bytes.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Truncated ZIP archive").into());
    }
    let entries = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let mut cd = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;

    for _ in 0..entries {
        if cd + 46 > bytes.len() || &bytes[cd..cd + 4] != b"PK\x01\x02" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Corrupt ZIP central directory",
            )
            .into());
        }
        let method = u16::from_le_bytes([bytes[cd + 10], bytes[cd + 11]]);
        let comp_size = u32::from_le_bytes([
            bytes[cd + 20],
            bytes[cd + 21],
            bytes[cd + 22],
            bytes[cd + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[cd + 28], bytes[cd + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cd + 30], bytes[cd + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cd + 32], bytes[cd + 33]]) as usize;
        let local_off = u32::from_le_bytes([
            bytes[cd + 42],
            bytes[cd + 43],
            bytes[cd + 44],
            bytes[cd + 45],
        ]) as usize;
        let name_end = cd + 46 + name_len;
        if name_end > bytes.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Truncated ZIP entry").into());
        }
        let raw_name = std::str::from_utf8(&bytes[cd + 46..name_end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Non-UTF8 ZIP path"))?;
        cd = name_end + extra_len + comment_len;

        let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
        let Some(rel) = safe_zip_rel_path(raw_name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Plugin archive contains an unsafe path",
            )
            .into());
        };
        let target = dest_root.join(rel);
        if is_dir {
            fs::create_dir_all(&target)?;
            continue;
        }
        if local_off + 30 > bytes.len() || &bytes[local_off..local_off + 4] != b"PK\x03\x04" {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "Corrupt ZIP local header").into(),
            );
        }
        let l_name_len =
            u16::from_le_bytes([bytes[local_off + 26], bytes[local_off + 27]]) as usize;
        let l_extra_len =
            u16::from_le_bytes([bytes[local_off + 28], bytes[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start + comp_size;
        if data_end > bytes.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Truncated ZIP payload").into());
        }
        let slice = &bytes[data_start..data_end];
        let content = match method {
            0 => slice.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(slice);
                let mut out = Vec::new();
                dec.read_to_end(&mut out)?;
                out
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Unsupported ZIP compression method {other}"),
                )
                .into());
            }
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, content)?;
    }
    Ok(())
}

pub fn install_zip(data: &Path, archive_path: &Path) -> crate::storage::Result<()> {
    let staging = tempfile::tempdir()?;
    extract_zip_safe(archive_path, staging.path())?;
    let root = if staging.path().join("manifest.json").try_exists()? {
        staging.path().to_path_buf()
    } else {
        let mut candidates = Vec::new();
        for item in fs::read_dir(staging.path())? {
            let item = item?;
            if item.file_type()?.is_dir() && item.path().join("manifest.json").try_exists()? {
                candidates.push(item.path());
            }
        }
        if candidates.len() == 1 {
            candidates.remove(0)
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Plugin archive must contain manifest.json at root or in a single top-level folder",
            )
            .into());
        }
    };
    install(data, &root)
}

pub fn enable(plugin: &Plugin, enabled: bool) -> crate::storage::Result<()> {
    let enabled_flag = plugin.directory.join(".pane-enabled");
    if enabled {
        let current = read_plugin(&plugin.directory)?;
        if current.digest != plugin.digest {
            return Err(io::Error::other(
                "The plugin manifest changed. Review the new permissions before enabling it",
            )
            .into());
        }
        storage::write_atomic(&enabled_flag, &current.digest)?;
    } else if enabled_flag.try_exists()? {
        plugin.stop_session()?;
        fs::remove_file(enabled_flag)?;
    }
    Ok(())
}

pub fn uninstall(plugin: &Plugin) -> crate::storage::Result<()> {
    plugin.stop_session()?;
    fs::remove_dir_all(&plugin.directory)?;
    Ok(())
}

fn copy_plugin_directory(source: &Path, destination: &Path) -> io::Result<()> {
    for item in fs::read_dir(source)? {
        let item = item?;
        let path = item.path();
        let name = item.file_name();
        if name.eq_ignore_ascii_case(".pane-enabled") {
            continue;
        }
        if path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Plugin packages cannot contain symbolic links or junctions",
            ));
        }
        let output = destination.join(name);
        if item.file_type()?.is_dir() {
            fs::create_dir(&output)?;
            copy_plugin_directory(&path, &output)?;
        } else {
            fs::copy(&path, &output)?;
        }
    }
    Ok(())
}
