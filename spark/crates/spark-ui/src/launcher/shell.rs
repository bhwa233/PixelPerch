use super::{Identity, Shortcut};
use std::{
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_Link_Arguments, PKEY_Link_TargetParsingPath,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, IShellLinkW,
            SHCreateItemFromParsingName, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
            SLGP_RAWPATH, ShellLink,
        },
    },
    core::{Interface, PCWSTR, PWSTR, w},
};

pub(super) fn initialized<T>(action: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(io::Error::other)?;
    let result = action();
    unsafe { CoUninitialize() };
    result
}

pub(super) fn apps_folder() -> windows::core::Result<Vec<Shortcut>> {
    let folder: IShellItem = unsafe { SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)? };
    let list: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems)? };
    let mut apps = Vec::new();
    loop {
        let mut slot = [None];
        unsafe { list.Next(&mut slot, None)? };
        let Some(item) = slot[0].take() else { break };
        let props = item.cast::<IShellItem2>()?;
        let name = string(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY)? });
        let parsing = string(unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)? });
        let id = property(&props, &PKEY_AppUserModel_ID);
        let target = property(&props, &PKEY_Link_TargetParsingPath);
        let arguments = property(&props, &PKEY_Link_Arguments).unwrap_or_default();
        let packaged = id.as_deref().filter(|id| id.contains('!'));
        let path = if let Some(id) = &id {
            PathBuf::from(format!("shell:AppsFolder\\{id}"))
        } else {
            PathBuf::from(&parsing)
        };
        if name.is_empty() || path.as_os_str().is_empty() {
            continue;
        }
        let identity = if let Some(id) = packaged {
            Identity::Packaged(id.to_lowercase())
        } else if let Some(target) = target.filter(|target| Path::new(target).is_absolute()) {
            Identity::File(target.to_lowercase(), arguments, String::new())
        } else {
            Identity::Shortcut(path.to_string_lossy().to_lowercase())
        };
        apps.push(Shortcut::new(name, path, identity));
    }
    Ok(apps)
}

pub(super) fn shortcut_identity(path: &Path) -> Option<Identity> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let pcwstr = PCWSTR(wide.as_ptr());
    let props: Option<IShellItem2> = unsafe { SHCreateItemFromParsingName(pcwstr, None) }.ok();
    if let Some(id) = props
        .as_ref()
        .and_then(|props| property(props, &PKEY_AppUserModel_ID))
        && id.contains('!')
    {
        return Some(Identity::Packaged(id.to_lowercase()));
    }
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let data = link.cast::<IPersistFile>().ok()?;
    unsafe { data.Load(pcwstr, STGM_READ) }.ok()?;
    // Reuse the existing native launcher's Windows path and argument buffer sizes.
    let mut buffer = vec![0_u16; 32_768];
    unsafe { link.GetPath(&mut buffer, null_mut(), SLGP_RAWPATH.0 as u32) }.ok()?;
    let target = wide_buffer(&buffer);
    if !Path::new(&target).is_absolute() {
        return None;
    }
    buffer.fill(0);
    unsafe { link.GetArguments(&mut buffer) }.ok()?;
    let arguments = wide_buffer(&buffer);
    buffer.fill(0);
    unsafe { link.GetWorkingDirectory(&mut buffer) }.ok()?;
    Some(Identity::File(
        target.to_lowercase(),
        arguments,
        wide_buffer(&buffer).to_lowercase(),
    ))
}

fn wide_buffer(buffer: &[u16]) -> String {
    String::from_utf16_lossy(buffer.split(|&unit| unit == 0).next().unwrap_or_default())
}

fn property(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    unsafe { item.GetString(key) }
        .ok()
        .map(string)
        .filter(|value| !value.is_empty())
}

fn string(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    let result = unsafe { String::from_utf16_lossy(value.as_wide()) };
    unsafe { CoTaskMemFree(Some(value.0.cast())) };
    result
}
