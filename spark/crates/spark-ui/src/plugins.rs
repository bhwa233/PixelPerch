use manifest::Manifest;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[cfg(test)]
mod api;
mod manifest;
#[cfg(test)]
mod runtime;
#[cfg(test)]
mod session;
#[cfg(test)]
pub(crate) use runtime::{enable, install};

pub(crate) const SYNC_ENTITY: &str = "plugin";

#[derive(Clone)]
pub struct Plugin {
    pub manifest: Manifest,
    #[cfg(test)]
    directory: PathBuf,
    granted: bool,
    #[cfg(test)]
    digest: Vec<u8>,
}

impl Plugin {
    pub fn enabled(&self) -> bool {
        self.granted
    }

    pub(crate) fn sync_fields(&self) -> impl Iterator<Item = String> + '_ {
        self.manifest
            .sync_settings
            .iter()
            .filter(|_| self.permits("sync.settings") && self.permits("config.write"))
            .map(|key| self.sync_field(key))
    }

    fn sync_field(&self, key: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(self.manifest.id.as_bytes());
        hash.update([0]);
        hash.update(key.as_bytes());
        // The sync Worker accepts only ASCII letters for setting fields.
        hash.finalize()
            .into_iter()
            .flat_map(|byte| {
                [
                    char::from(b'a' + (byte >> 4)),
                    char::from(b'a' + (byte & 15)),
                ]
            })
            .collect()
    }

    fn permits(&self, permission: &str) -> bool {
        self.manifest
            .permissions
            .iter()
            .any(|item| item == permission)
    }
}

pub fn list(data: &Path) -> crate::storage::Result<Vec<Plugin>> {
    let root = data.join("plugins");
    let items = match fs::read_dir(&root) {
        Ok(items) => items,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut installed = Vec::new();
    for item in items {
        let item = item?;
        if item.file_type()?.is_dir() && item.path().join("manifest.json").try_exists()? {
            let plugin = read_plugin(&item.path())?;
            if item.file_name() == plugin.manifest.id.as_str() {
                installed.push(plugin);
            }
        }
    }
    installed.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    Ok(installed)
}

fn read_plugin(directory: &Path) -> crate::storage::Result<Plugin> {
    let bytes = fs::read(directory.join("manifest.json"))?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if manifest.id.is_empty()
        || !manifest
            .id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
        || manifest.name.trim().is_empty()
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid plugin ID or name").into());
    }
    semver::Version::parse(&manifest.version)?;
    let requirement = semver::VersionReq::parse(&manifest.host)?;
    if !requirement.matches(&semver::Version::parse(env!("CARGO_PKG_VERSION"))?) {
        return Err(
            io::Error::other(format!("{} requires Pane {}", manifest.name, manifest.host)).into(),
        );
    }
    entry(directory, &manifest.entry)?;
    if !manifest.sync_settings.is_empty()
        && (!manifest
            .permissions
            .iter()
            .any(|permission| permission == "sync.settings")
            || manifest
                .sync_settings
                .iter()
                .any(|key| key.trim().is_empty()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Plugin sync settings require sync.settings permission and non-empty keys",
        )
        .into());
    }
    if !manifest.hotkeys.is_empty()
        && !manifest
            .permissions
            .iter()
            .any(|permission| permission == "hotkey.register")
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Plugin hotkeys require the hotkey.register permission",
        )
        .into());
    }
    for binding in &manifest.hotkeys {
        if crate::settings::HotkeySpec::parse(&binding.key).is_none()
            || !manifest.extensions.panels.contains(&binding.panel)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Plugin hotkey must name a valid key and declared panel",
            )
            .into());
        }
    }
    let extensions = &manifest.extensions;
    if extensions
        .tray_panels
        .iter()
        .chain(extensions.tab_panels.values())
        .any(|panel| !extensions.panels.contains(panel))
        || extensions
            .tab_panels
            .keys()
            .any(|query| query.is_empty() || query.trim() != query)
        || extensions
            .settings
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Plugin tray and Tab entries must name declared panels. Tab queries and settings names must be non-empty.",
        )
        .into());
    }
    let digest = Sha256::digest(bytes).to_vec();
    let granted = match fs::read(directory.join(".pane-enabled")) {
        Ok(saved) => saved == digest,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    Ok(Plugin {
        manifest,
        #[cfg(test)]
        directory: fs::canonicalize(directory)?,
        #[cfg(test)]
        digest,
        granted,
    })
}

fn entry(directory: &Path, program: &Path) -> io::Result<PathBuf> {
    if program
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
        || !program
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Plugin entry must be a relative .exe path",
        ));
    }
    let directory = fs::canonicalize(directory)?;
    let path = fs::canonicalize(directory.join(program))?;
    if !path.starts_with(&directory) || !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Plugin executable must be inside its directory",
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::api::{Effect, LauncherAttachment, ViewKind};
    use super::runtime::{install_zip, uninstall};
    use super::*;

    fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let nb = name.as_bytes();
            let len = data.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(data);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn install_zip_extracts_valid_plugin_and_rejects_traversal() {
        let work = tempfile::tempdir().unwrap();
        let data = work.path().join("data");
        let ok_zip = work.path().join("sample.zip");
        let manifest = br#"{
            "id": "demo-zip",
            "name": "Demo Zip",
            "version": "1.0.0",
            "host": ">=0.1.0",
            "entry": "plugin.exe",
            "runtime": "stdio",
            "extensions": { "launcher": ["demo"] },
            "permissions": []
        }"#;
        fs::write(
            &ok_zip,
            make_stored_zip(&[
                ("sample/manifest.json", manifest),
                ("sample/plugin.exe", b"stub-exe"),
            ]),
        )
        .unwrap();
        install_zip(&data, &ok_zip).unwrap();
        let installed = list(&data).unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].manifest.id, "demo-zip");
        assert!(!installed[0].enabled());

        let bad_zip = work.path().join("traversal.zip");
        fs::write(&bad_zip, make_stored_zip(&[("../escape.txt", b"nope")])).unwrap();
        assert!(install_zip(&data, &bad_zip).is_err());
    }

    #[test]
    #[ignore = "requires the built reference plugin executable and manifest"]
    fn reference_process_requires_enable_and_enforces_host_permissions() {
        let fixture =
            std::env::var_os("PANE_TEST_REFERENCE_PLUGIN").expect("PANE_TEST_REFERENCE_PLUGIN");
        let source = Path::new(&fixture);
        let data = tempfile::tempdir().unwrap();
        install(data.path(), source).unwrap();
        let plugin = list(data.path()).unwrap().pop().unwrap();
        assert!(!plugin.enabled());
        assert!(futures_lite::future::block_on(plugin.search("echo Pane")).is_err());
        enable(&plugin, true).unwrap();
        let enabled = list(data.path()).unwrap().pop().unwrap();
        let (_session, _events) = enabled.start_session().unwrap();
        assert!(enabled.check_authorized("hotkey.register").is_ok());
        assert!(enabled.matches("echo Pane"));
        assert!(!enabled.matches("echoes"));
        let hits = futures_lite::future::block_on(enabled.search("echo Pane")).unwrap();
        assert_eq!(hits[0].title, "Pane");
        let effect =
            futures_lite::future::block_on(enabled.execute(&hits[0].id, None, None)).unwrap();
        assert!(matches!(effect, Effect::Copy { text } if text == "Pane"));
        assert_eq!(hits[0].preview.as_deref(), Some("Preview for Pane"));
        let effect = futures_lite::future::block_on(enabled.execute(
            &hits[0].id,
            Some("text"),
            Some(LauncherAttachment::Text {
                text: "two lines\nnot the query".into(),
            }),
        ))
        .unwrap();
        assert!(
            matches!(effect, Effect::Message { text } if text == "Text: two lines\nnot the query")
        );
        let file_paths = vec![
            PathBuf::from(r"C:\Fixture\Second file.txt"),
            PathBuf::from(r"C:\Fixture\First file.txt"),
        ];
        let effect = futures_lite::future::block_on(enabled.execute(
            &hits[0].id,
            Some("files"),
            Some(LauncherAttachment::Files { paths: file_paths }),
        ))
        .unwrap();
        assert!(
            matches!(effect, Effect::Message { text } if text == r"Files: C:\Fixture\Second file.txt | C:\Fixture\First file.txt")
        );
        for (kind, title) in [
            (ViewKind::Panel, "Echo panel"),
            (ViewKind::Card, "Echo card"),
        ] {
            let document = futures_lite::future::block_on(enabled.view(kind, title)).unwrap();
            assert_eq!(document.title, title);
            let action =
                futures_lite::future::block_on(enabled.view_action(kind, title, "confirm"))
                    .unwrap();
            assert!(matches!(action.effect, Some(Effect::Message { text }) if text == "Confirmed"));
        }

        let mut changed = enabled.manifest.clone();
        changed.permissions.clear();
        fs::write(
            enabled.directory.join("manifest.json"),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        assert!(futures_lite::future::block_on(enabled.execute("stale", None, None)).is_err());
        assert!(enabled.check_authorized("hotkey.register").is_err());
        assert!(list(data.path()).is_err());
        changed.hotkeys.clear();
        fs::write(
            enabled.directory.join("manifest.json"),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        enabled.stop_session().unwrap();
        let changed = list(data.path()).unwrap().pop().unwrap();
        assert!(!changed.enabled());
        enable(&changed, true).unwrap();
        let unprivileged = list(data.path()).unwrap().pop().unwrap();
        let (_session, _events) = unprivileged.start_session().unwrap();
        assert!(unprivileged.check_authorized("hotkey.register").is_err());
        assert!(!unprivileged.allows_view(ViewKind::Card, "Echo card"));
        let missing_attachment = futures_lite::future::block_on(unprivileged.execute(
            "deny",
            Some("text"),
            Some(LauncherAttachment::Text {
                text: "private".into(),
            }),
        ))
        .unwrap_err();
        assert!(missing_attachment.to_string().contains("permission"));
        let reason =
            futures_lite::future::block_on(unprivileged.execute("deny", None, None)).unwrap_err();
        assert!(reason.to_string().contains("clipboard.write"));
        enable(&unprivileged, false).unwrap();
        assert!(futures_lite::future::block_on(unprivileged.search("echo disabled")).is_err());
        uninstall(&unprivileged).unwrap();
        assert!(list(data.path()).unwrap().is_empty());
    }
}
