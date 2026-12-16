use crate::clipboard::{self, Content, History};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;

pub fn merge(history: &History, selection: &[i64]) -> crate::storage::Result<Option<i64>> {
    if selection.len() < 2 {
        return Err(io::Error::other("Select at least two entries").into());
    }
    let selected = selection
        .iter()
        .map(|&id| history.content(id, false))
        .collect::<crate::storage::Result<Vec<_>>>()?;
    let content = if selected
        .iter()
        .any(|item| matches!(item, Content::Files { .. }))
    {
        merge_files(selected)?
    } else {
        merge_text_and_images(selected)
    };
    history.record(&content, None, clipboard::RecordMode::SeparateText)
}

fn merge_files(selected: Vec<Content>) -> crate::storage::Result<Content> {
    let mut seen = HashSet::new();
    let mut display = Vec::new();
    let mut paths = Vec::new();
    for item in selected {
        let Content::Files { paths: source, .. } = item else {
            return Err(
                io::Error::other("File lists can only be merged with other file lists").into(),
            );
        };
        let source: Vec<_> = source
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        for path in source
            .split(|&unit| unit == 0)
            .take_while(|path| !path.is_empty())
        {
            let os_path = OsString::from_wide(path);
            let path_ref = Path::new(&os_path);
            if !path_ref.is_absolute() || !path_ref.try_exists()? {
                return Err(io::Error::other(format!(
                    "The file is unavailable: {}",
                    path_ref.display()
                ))
                .into());
            }
            let label = os_path.to_string_lossy().into_owned();
            if seen.insert(label.to_lowercase()) {
                paths.extend(path.iter().copied().chain([0]).flat_map(u16::to_le_bytes));
                display.push(label);
            }
        }
    }
    paths.extend(0u16.to_le_bytes());
    Ok(Content::Files {
        display: display.join("\r\n"),
        paths,
    })
}

fn merge_text_and_images(selected: Vec<Content>) -> Content {
    let images = selected
        .iter()
        .any(|item| matches!(item, Content::Image(_)));
    let mut lines = Vec::with_capacity(selected.len());
    let mut fragment = String::new();
    for item in selected {
        match item {
            Content::Text { plain, .. } => {
                if images {
                    // Only text nodes are interpolated here. The HTML structure is static.
                    fragment.push_str("<p>");
                    for (index, line) in clipboard::normalize_text(&plain).split('\n').enumerate() {
                        if index != 0 {
                            fragment.push_str("<br>");
                        }
                        for character in line.chars() {
                            match character {
                                '&' => fragment.push_str("&amp;"),
                                '<' => fragment.push_str("&lt;"),
                                '>' => fragment.push_str("&gt;"),
                                other => fragment.push(other),
                            }
                        }
                    }
                    fragment.push_str("</p>");
                }
                lines.push(plain);
            }
            Content::Image(png) => {
                fragment.push_str("<p><img src=\"data:image/png;base64,");
                STANDARD.encode_string(png, &mut fragment);
                fragment.push_str("\" alt=\"\"></p>");
                lines.push("[Image]".to_owned());
            }
            Content::Files { .. } => unreachable!("file selection is handled separately"),
        }
    }
    let html = images.then(|| {
        const PREFIX: &str = "<html><body><!--StartFragment-->";
        const SUFFIX: &str = "<!--EndFragment--></body></html>";
        let header = |start: usize, end: usize, first: usize, last: usize| {
            format!("Version:1.0\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{first:010}\r\nEndFragment:{last:010}\r\n")
        };
        let start = header(0, 0, 0, 0).len();
        let first = start + PREFIX.len();
        let last = first + fragment.len();
        format!("{}{PREFIX}{fragment}{SUFFIX}\0", header(start, last + SUFFIX.len(), first, last)).into_bytes()
    });
    Content::Text {
        plain: lines.join("\r\n"),
        html,
        rtf: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    #[test]
    fn native_html_offsets_count_utf8_bytes() {
        let Content::Text {
            plain,
            html: Some(html),
            ..
        } = merge_text_and_images(vec![
            Content::Text {
                plain: "\u{4e2d} <&>\nSecond".to_owned(),
                html: None,
                rtf: None,
            },
            Content::Image(vec![1, 2, 3]),
        ])
        else {
            panic!("image merge should provide plain text and HTML");
        };
        let text = std::str::from_utf8(&html).unwrap();
        let (header, _) = text.split_once("<html>").unwrap();
        let offset = |key| {
            header
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| *name == key)
                .unwrap()
                .1
                .parse::<usize>()
                .unwrap()
        };
        let fragment = &text[offset("StartFragment")..offset("EndFragment")];
        assert!(fragment.starts_with("<p>\u{4e2d} &lt;&amp;&gt;<br>Second</p>"));
        assert!(fragment.contains("<img src=\"data:image/png;base64,AQID\""));
        assert_eq!(&html[offset("EndHTML")..], &[0]);
        assert_eq!(plain, "\u{4e2d} <&>\nSecond\r\n[Image]");
    }

    #[test]
    fn file_lists_preserve_order_and_reject_missing_files() {
        let directory = tempfile::tempdir().unwrap();
        let a = directory.path().join("A.txt");
        let b = directory.path().join("B.txt");
        let c = directory.path().join("C.txt");
        for path in [&a, &b, &c] {
            std::fs::File::create(path).unwrap();
        }
        let files = |paths: &[&Path]| Content::Files {
            display: String::new(),
            paths: paths
                .iter()
                .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
        };
        let Content::Files { paths, .. } =
            merge_files(vec![files(&[&b, &a]), files(&[&a, &c])]).unwrap()
        else {
            panic!("file merge should produce file paths");
        };
        let Content::Files {
            paths: expected, ..
        } = files(&[&b, &a, &c])
        else {
            unreachable!();
        };
        assert_eq!(paths, expected);
        assert!(
            merge_files(vec![
                files(&[&a]),
                files(&[&directory.path().join("missing.txt")])
            ])
            .is_err()
        );
    }
}
