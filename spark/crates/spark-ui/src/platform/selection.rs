use std::path::PathBuf;

pub(crate) fn selection_open_target(text: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Component, Prefix};
    use std::ptr::null_mut;
    use url::Url;
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;

    if text.contains([
        '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}', '\0',
    ]) {
        return None;
    }
    let text = text.trim();
    let text = [('"', '"'), ('\'', '\''), ('<', '>')]
        .into_iter()
        .find_map(|(left, right)| text.strip_prefix(left)?.strip_suffix(right))
        .unwrap_or(text);
    let starts_with_www = text
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."));
    let has_web_scheme = text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if starts_with_www || has_web_scheme {
        if text.chars().any(char::is_whitespace) {
            return None;
        }
        let address = if starts_with_www {
            format!("https://{text}")
        } else {
            text.to_owned()
        };
        let url = Url::parse(&address).ok()?;
        return url.has_host().then(|| PathBuf::from(url.as_str()));
    }
    let path = if let Ok(url) = Url::parse(text)
        && url.scheme() == "file"
    {
        url.to_file_path().ok()?
    } else if text.contains('%') {
        let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
        let length = unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), null_mut(), 0) };
        let mut expanded = vec![0u16; length as usize];
        let written =
            unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), expanded.as_mut_ptr(), length) };
        if written == 0 || written > length {
            return None;
        }
        PathBuf::from(OsString::from_wide(&expanded[..written as usize - 1]))
    } else {
        PathBuf::from(text)
    };
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return None;
    };
    (matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _))
        && path.is_absolute()
        && !components.any(|part| part.as_os_str().to_string_lossy().contains(':'))
        && path.exists())
    .then_some(path)
}

pub fn file_text(paths: &[PathBuf], names: bool) -> String {
    paths
        .iter()
        .map(|path| {
            let name = if names {
                path.file_name().unwrap_or(path.as_os_str())
            } else {
                path.as_os_str()
            };
            name.to_string_lossy()
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}
