use crate::{screenshots::PinBounds, storage};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};
use windows_sys::Win32::Foundation::RECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteVisibility {
    Visible,
    Hidden,
    Fullscreen,
}

impl NoteVisibility {
    pub(crate) fn resolve(hidden: bool, fullscreen: bool) -> Self {
        if hidden {
            Self::Hidden
        } else if fullscreen {
            Self::Fullscreen
        } else {
            Self::Visible
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardKind {
    Note { id: i64 },
    Screenshot { id: String },
    Plugin { plugin_id: String, view_id: String },
}

impl CardKind {
    pub fn key(&self) -> String {
        match self {
            Self::Note { id } => format!("note:{id}"),
            Self::Screenshot { id } => format!("screenshot:{id}"),
            Self::Plugin { plugin_id, view_id } => format!("plugin:{plugin_id}:{view_id}"),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Note { .. } => crate::i18n::tr("便签","Note"),
            Self::Screenshot { .. } => crate::i18n::tr("截图","Screenshot"),
            Self::Plugin { .. } => crate::i18n::tr("插件","Plugin"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardEntry {
    pub kind: CardKind,
    pub title: String,
    pub bounds: PinBounds,
    #[serde(default = "default_true")]
    pub topmost: bool,
    #[serde(default)]
    pub folded: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopCardsState {
    pub hidden: bool,
    pub yield_fullscreen: bool,
    pub cards: BTreeMap<String, CardEntry>,
}

impl Default for DesktopCardsState {
    fn default() -> Self {
        Self {
            hidden: false,
            yield_fullscreen: true,
            cards: BTreeMap::new(),
        }
    }
}

impl DesktopCardsState {
    pub fn read(data: &Path) -> crate::storage::Result<Self> {
        match fs::read(data.join("desktop-cards.json")) {
            Ok(bytes) => {
                let mut layout: serde_json::Value = serde_json::from_slice(&bytes)?;
                if let Some(cards) = layout
                    .get_mut("cards")
                    .and_then(|value| value.as_object_mut())
                {
                    cards.remove("traffic");
                }
                Ok(serde_json::from_value(layout)?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, data: &Path) -> crate::storage::Result<()> {
        fs::create_dir_all(data)?;
        storage::write_atomic(
            &data.join("desktop-cards.json"),
            &serde_json::to_vec_pretty(self)?,
        )?;
        Ok(())
    }

    pub fn upsert(&mut self, entry: CardEntry) {
        self.cards.insert(entry.kind.key(), entry);
    }

    pub fn remove(&mut self, key: &str) -> bool {
        self.cards.remove(key).is_some()
    }

    /// Shifts all stored card bounds as a cohesive group into the given monitor work area,
    /// clamping each card inside the work area so off-screen/disconnected displays recover cleanly.
    pub fn move_group_to_work_area(&mut self, work: RECT) {
        if self.cards.is_empty() {
            return;
        }
        let min_x = self
            .cards
            .values()
            .map(|c| c.bounds.x)
            .min()
            .unwrap_or(work.left);
        let min_y = self
            .cards
            .values()
            .map(|c| c.bounds.y)
            .min()
            .unwrap_or(work.top);
        let dx = (work.left + 16) - min_x;
        let dy = (work.top + 16) - min_y;
        let work_w = (work.right - work.left).max(160);
        let work_h = (work.bottom - work.top).max(120);
        for card in self.cards.values_mut() {
            let w = card.bounds.width.min(work_w);
            let h = card.bounds.height.min(work_h);
            let x = (card.bounds.x + dx).clamp(work.left, work.right - w);
            let y = (card.bounds.y + dy).clamp(work.top, work.bottom - h);
            card.bounds = PinBounds {
                x,
                y,
                width: w,
                height: h,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_layout_initializes_but_damaged_layout_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop-cards.json");
        assert!(
            DesktopCardsState::read(dir.path())
                .unwrap()
                .cards
                .is_empty()
        );
        let damaged = br#"{"cards":{"unfinished":"#;
        fs::write(&path, damaged).unwrap();
        assert!(DesktopCardsState::read(dir.path()).is_err());
        assert_eq!(fs::read(path).unwrap(), damaged);
    }

    #[test]
    fn fullscreen_does_not_override_user_visibility() {
        use NoteVisibility::*;
        assert_eq!(NoteVisibility::resolve(false, false), Visible);
        assert_eq!(NoteVisibility::resolve(false, true), Fullscreen);
        assert_eq!(NoteVisibility::resolve(true, true), Hidden);
        assert_eq!(NoteVisibility::resolve(true, false), Hidden);
    }

    #[test]
    fn desktop_cards_layout_persists_and_clamps_to_monitor() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = DesktopCardsState::default();
        state.upsert(CardEntry {
            kind: CardKind::Note { id: 1 },
            title: "Plan".to_owned(),
            bounds: PinBounds {
                x: -2000,
                y: -500,
                width: 300,
                height: 200,
            },
            topmost: true,
            folded: false,
        });
        state.upsert(CardEntry {
            kind: CardKind::Screenshot {
                id: "sample".into(),
            },
            title: "Screenshot".to_owned(),
            bounds: PinBounds {
                x: -1600,
                y: -500,
                width: 305,
                height: 146,
            },
            topmost: true,
            folded: false,
        });
        state.move_group_to_work_area(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
        state.save(dir.path()).unwrap();

        let mut layout = serde_json::to_value(&state).unwrap();
        layout["cards"]["traffic"] = layout["cards"]["note:1"].clone();
        layout["cards"]["traffic"]["kind"] = serde_json::json!({"kind": "traffic"});
        fs::write(dir.path().join("desktop-cards.json"), layout.to_string()).unwrap();
        let loaded = DesktopCardsState::read(dir.path()).unwrap();
        assert_eq!(loaded, state);
        for card in loaded.cards.values() {
            assert!(card.bounds.x >= 0 && card.bounds.x + card.bounds.width <= 1920);
            assert!(card.bounds.y >= 0 && card.bounds.y + card.bounds.height <= 1040);
        }
    }
}
