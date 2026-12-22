use crate::launcher::{
    self as launcher, LauncherState, Shortcut,
    commands::{self, SystemCommand},
    state::{QuickLinkHit, WebSearchHit},
};
use crate::notes;
use std::path::PathBuf;

#[derive(Clone)]
pub(crate) enum Row {
    Calculator(String),
    Terminal(String),
    QuickLink(QuickLinkHit),
    WebSearch(WebSearchHit),
    WebSuggestion {
        engine: String,
        query: String,
        url: String,
    },
    System(&'static SystemCommand),
    Note {
        id: i64,
        title: String,
        preview: String,
    },
    App {
        index: usize,
        id: String,
    },
    File(crate::files::Hit),
    MoreFiles(i32),
    Image(ImageAction),
    AttachedFile(FileAttachmentAction),
    TextTarget(TextTargetAction),
    TextAttachment(TextAction),
    QueryAction(QueryAction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryAction {
    DesktopNote,
    SaveNote,
    Dictionary,
    WebSearch,
}

impl QueryAction {
    pub(crate) fn title(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::DesktopNote => tr("新建桌面便签", "New desktop note"),
            Self::SaveNote => tr("保存为便签", "Save as note"),
            Self::Dictionary => tr("翻译", "Translate"),
            Self::WebSearch => tr("网页搜索", "Web search"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ImageAction {
    Save,
    Copy,
}

impl ImageAction {
    pub(crate) fn title(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Save => tr("另存为…", "Save as…"),
            Self::Copy => tr("复制图片", "Copy image"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FileAttachmentAction {
    Open,
    Reveal,
    CopyPaths,
}

impl FileAttachmentAction {
    pub(crate) fn title(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Open => tr("打开", "Open"),
            Self::Reveal => tr("打开所在文件夹", "Open containing folder"),
            Self::CopyPaths => tr("复制路径", "Copy path"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TextTargetAction {
    Open,
    Reveal,
}

impl TextTargetAction {
    pub(crate) fn title(self, target: &TextTarget) -> String {
        use crate::i18n::tr;
        match self {
            Self::Open => target.path.to_string_lossy().into_owned(),
            Self::Reveal => tr("在资源管理器中显示", "Show in File Explorer").to_owned(),
        }
    }
}

pub(crate) struct TextTarget {
    pub(crate) path: PathBuf,
    pub(crate) kind: TextTargetKind,
}

pub(crate) enum TextTargetKind {
    Web,
    Folder,
    File,
}

#[derive(Clone, Copy)]
pub(crate) enum TextAction {
    Translate,
    Web,
    Files,
    SaveNote,
    DesktopNote,
}

impl TextAction {
    pub(crate) fn title(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Translate => QueryAction::Dictionary.title(),
            Self::Web => tr("网页搜索", "Web search"),
            Self::Files => tr("搜索文件", "Search files"),
            Self::SaveNote => tr("保存为便签", "Save as note"),
            Self::DesktopNote => tr("新建桌面便签", "New desktop note"),
        }
    }
}

pub(crate) struct TextAttachment {
    pub(crate) text: String,
    pub(crate) notes_enabled: bool,
}

pub(crate) struct Query<'a> {
    pub query: &'a str,
    pub state: &'a LauncherState,
    pub shortcuts: &'a [Shortcut],
    pub has_image: bool,
    pub has_files: bool,
    pub text_target: Option<&'a TextTarget>,
    pub attached_text: Option<&'a TextAttachment>,
    pub note_hits: &'a [(i64, String, String)],
    pub file_preview: Option<&'a crate::files::Page>,
    pub web_suggestions: &'a [String],
    pub notes_enabled: bool,
}

impl Query<'_> {
    pub(crate) fn search_files(&self) -> bool {
        let trimmed = self.query.trim();
        !trimmed.starts_with('>') && self.state.match_web_search(trimmed).is_none()
    }

    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let trimmed = self.query.trim();
        if self.has_image {
            let query = trimmed.to_lowercase();
            return [ImageAction::Save, ImageAction::Copy]
                .into_iter()
                .filter(|action| action.title().to_lowercase().contains(&query))
                .map(Row::Image)
                .collect();
        }
        if self.has_files {
            let query = trimmed.to_lowercase();
            rows.extend(
                [
                    FileAttachmentAction::Open,
                    FileAttachmentAction::Reveal,
                    FileAttachmentAction::CopyPaths,
                ]
                .into_iter()
                .filter(|action| action.title().to_lowercase().contains(&query))
                .map(Row::AttachedFile),
            );
            return rows;
        }
        if let Some(target) = self.text_target {
            let query = trimmed.to_lowercase();
            rows.extend(
                [TextTargetAction::Open, TextTargetAction::Reveal]
                    .into_iter()
                    .filter(|action| {
                        matches!(action, TextTargetAction::Open)
                            || matches!(target.kind, TextTargetKind::File)
                    })
                    .filter(|action| action.title(target).to_lowercase().contains(&query))
                    .map(Row::TextTarget),
            );
        }
        if let Some(attachment) = self.attached_text {
            let query = trimmed.to_lowercase();
            rows.extend(
                [
                    (TextAction::Translate, !attachment.text.trim().is_empty()),
                    (TextAction::Web, true),
                    (TextAction::Files, true),
                    (TextAction::SaveNote, attachment.notes_enabled),
                    (TextAction::DesktopNote, attachment.notes_enabled),
                ]
                .into_iter()
                .filter(|(action, enabled)| {
                    *enabled && action.title().to_lowercase().contains(&query)
                })
                .map(|(action, _)| Row::TextAttachment(action)),
            );
            return rows;
        }
        let is_calc = launcher::calculate(trimmed).is_some();
        if let Some(value) = launcher::calculate(trimmed) {
            rows.push(Row::Calculator(value));
        }
        let is_terminal = trimmed.starts_with('>');
        if let Some(cmd) = trimmed.strip_prefix('>').map(str::trim) {
            if !cmd.is_empty() {
                rows.push(Row::Terminal(cmd.to_owned()));
            }
            for hist in &self.state.terminal_history {
                if cmd.is_empty() || hist.to_lowercase().contains(&cmd.to_lowercase()) {
                    rows.push(Row::Terminal(hist.clone()));
                }
            }
        }
        for hit in self.state.match_quick_links(trimmed) {
            rows.push(Row::QuickLink(hit));
        }
        let has_explicit_web = if let Some(web) = self.state.match_web_search(trimmed) {
            rows.push(Row::WebSearch(web));
            true
        } else {
            false
        };
        for cmd in commands::match_system_commands(trimmed) {
            rows.push(Row::System(cmd));
        }
        for index in launcher::search_with_state(self.shortcuts, trimmed, self.state) {
            rows.push(Row::App {
                index,
                id: self.shortcuts[index].id(),
            });
        }
        for (id, title, preview) in self.note_hits {
            rows.push(Row::Note {
                id: *id,
                title: title.clone(),
                preview: preview.clone(),
            });
        }
        if let Some(page) = self.file_preview {
            // The original launcher shows three file rows before its View all entry.
            const INLINE_FILES: usize = 3;
            rows.extend(page.hits.iter().take(INLINE_FILES).cloned().map(Row::File));
            if page.total > INLINE_FILES as i32 {
                rows.push(Row::MoreFiles(page.total));
            }
        }
        for suggestion in self.web_suggestions {
            if let Some(hit) = self.state.default_web_search(suggestion) {
                rows.push(Row::WebSuggestion {
                    engine: hit.engine,
                    query: hit.query,
                    url: hit.url,
                });
            }
        }
        if !trimmed.is_empty() && !is_terminal && !is_calc {
            rows.push(Row::QueryAction(QueryAction::Dictionary));
            if self.notes_enabled {
                rows.push(Row::QueryAction(QueryAction::DesktopNote));
                rows.push(Row::QueryAction(QueryAction::SaveNote));
            }
            if !has_explicit_web && self.state.default_web_search(trimmed).is_some() {
                rows.push(Row::QueryAction(QueryAction::WebSearch));
            }
        }
        rows
    }
}

pub(crate) fn selection_after_results(
    previous: &[Row],
    selected: Option<usize>,
    rows: &[Row],
) -> Option<usize> {
    let first = (!rows.is_empty()).then_some(0);
    let Some(index) = selected else { return first };
    let position = match previous.get(index)? {
        Row::App { id, .. } => rows
            .iter()
            .position(|row| matches!(row, Row::App { id: next, .. } if next == id)),
        Row::Note { id, .. } => rows
            .iter()
            .position(|row| matches!(row, Row::Note { id: next, .. } if next == id)),
        Row::File(hit) => rows
            .iter()
            .position(|row| matches!(row, Row::File(next) if next.path == hit.path)),
        Row::MoreFiles(_) => rows.iter().position(|row| matches!(row, Row::MoreFiles(_))),
        Row::WebSuggestion { url, .. } => rows
            .iter()
            .position(|row| matches!(row, Row::WebSuggestion { url: next, .. } if next == url)),
        Row::QueryAction(action) => rows
            .iter()
            .position(|row| matches!(row, Row::QueryAction(next) if next == action)),
        _ => (index < rows.len()).then_some(index),
    };
    position.or(first)
}

pub(crate) fn search_notes(trimmed: &str) -> crate::storage::Result<Vec<(i64, String, String)>> {
    let db = notes::open(&crate::storage::data_directory()?.join("notes.sqlite3"))?;
    let needle = trimmed.to_lowercase();
    Ok(notes::list(&db, false)?
        .into_iter()
        .filter(|note| {
            note.draft.title.to_lowercase().contains(&needle)
                || note.draft.body.to_lowercase().contains(&needle)
        })
        .take(5)
        .map(|note| {
            let preview = note.draft.body.lines().next().unwrap_or("").to_owned();
            (note.id, note.draft.title, preview)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_results_keep_the_selected_action() {
        let suggestion = Row::WebSuggestion {
            engine: "Search".into(),
            query: "example".into(),
            url: "https://example.org".into(),
        };
        let previous = [Row::MoreFiles(5), suggestion.clone()];
        let rows = [
            Row::Note {
                id: 1,
                title: "Example".into(),
                preview: String::new(),
            },
            Row::MoreFiles(5),
            suggestion,
        ];
        assert_eq!(selection_after_results(&previous, Some(0), &rows), Some(1));
        assert_eq!(selection_after_results(&previous, Some(1), &rows), Some(2));
        assert_eq!(selection_after_results(&[], None, &rows), Some(0));
        assert_eq!(selection_after_results(&previous, Some(1), &[]), None);
    }

    #[test]
    fn catalog_reordering_keeps_the_selected_application_identity() {
        let old = [
            Row::App {
                index: 0,
                id: "app-a".into(),
            },
            Row::App {
                index: 1,
                id: "app-b".into(),
            },
        ];
        let new = [
            Row::Note {
                id: 42,
                title: "Note".into(),
                preview: String::new(),
            },
            Row::App {
                index: 0,
                id: "app-b".into(),
            },
            Row::App {
                index: 1,
                id: "app-a".into(),
            },
        ];
        assert_eq!(selection_after_results(&old, Some(0), &new), Some(2));
        assert_eq!(selection_after_results(&old, Some(1), &new), Some(1));
    }

    #[test]
    fn attachments_take_precedence_over_search_results() {
        let state = LauncherState::default();
        let hits = [(1, "Note".to_owned(), String::new())];
        let mut query = Query {
            query: "",
            state: &state,
            shortcuts: &[],
            has_image: true,
            has_files: true,
            text_target: None,
            attached_text: None,
            note_hits: &hits,
            file_preview: None,
            web_suggestions: &[],
            notes_enabled: true,
        };
        assert!(matches!(
            query.rows().as_slice(),
            [Row::Image(ImageAction::Save), Row::Image(ImageAction::Copy)]
        ));
        query.has_image = false;
        assert!(matches!(
            query.rows().as_slice(),
            [
                Row::AttachedFile(_),
                Row::AttachedFile(_),
                Row::AttachedFile(_)
            ]
        ));
        query.has_files = false;
        query.query = " > echo ";
        assert!(!query.search_files());
        let rows = query.rows();
        assert!(matches!(rows.first(), Some(Row::Terminal(command)) if command == "echo"));
        assert!(matches!(rows.last(), Some(Row::Note { id: 1, .. })));
    }

    #[test]
    fn ordinary_queries_append_note_dictionary_and_web_quick_actions() {
        let state = LauncherState::default();
        let make = |q| Query {
            query: q,
            state: &state,
            shortcuts: &[],
            has_image: false,
            has_files: false,
            text_target: None,
            attached_text: None,
            note_hits: &[],
            file_preview: None,
            web_suggestions: &[],
            notes_enabled: true,
        };
        // Unmatched text defaults to translation.
        let rows = make("阿萨德阿萨德").rows();
        assert!(matches!(
            rows.as_slice(),
            [
                Row::QueryAction(QueryAction::Dictionary),
                Row::QueryAction(QueryAction::DesktopNote),
                Row::QueryAction(QueryAction::SaveNote),
                Row::QueryAction(QueryAction::WebSearch),
            ]
        ));
        let attachment = TextAttachment {
            text: "Hello world".into(),
            notes_enabled: false,
        };
        let mut attached = make("");
        attached.attached_text = Some(&attachment);
        assert!(matches!(
            attached.rows().first(),
            Some(Row::TextAttachment(TextAction::Translate))
        ));
        // Empty, terminal, and pure calculator queries do not add quick actions.
        assert!(make("").rows().is_empty());
        assert!(
            make("1+2")
                .rows()
                .iter()
                .all(|r| !matches!(r, Row::QueryAction(_)))
        );
        assert!(
            make("> dir")
                .rows()
                .iter()
                .all(|r| !matches!(r, Row::QueryAction(_)))
        );
    }
}
