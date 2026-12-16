use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::PathBuf;

pub(super) const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, Deserialize)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub detail: Option<String>,
    pub icon: Option<PathBuf>,
    pub preview: Option<String>,
    #[serde(default)]
    pub actions: Vec<HitAction>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HitAction {
    pub id: String,
    pub label: String,
    pub attachment: Option<AttachmentKind>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentKind {
    Text,
    Files,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LauncherAttachment {
    Text { text: String },
    Files { paths: Vec<PathBuf> },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Effect {
    Message { text: String },
    Copy { text: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewKind {
    Panel,
    Settings,
    Card,
}

#[derive(Debug, Deserialize)]
pub struct ViewDocument {
    pub title: String,
    pub blocks: Vec<ViewBlock>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ViewBlock {
    Text { text: String },
    Action { id: String, label: String },
}

#[derive(Debug, Deserialize)]
pub struct ViewUpdate {
    pub document: Option<ViewDocument>,
    pub effect: Option<Effect>,
}

pub(super) trait Request: Serialize {
    const METHOD: &'static str;
    type Response: DeserializeOwned;
}

#[derive(Serialize)]
pub(super) struct Search<'a> {
    pub query: &'a str,
}

impl Request for Search<'_> {
    const METHOD: &'static str = "launcher/search";
    type Response = Vec<Hit>;
}

#[derive(Serialize)]
pub(super) struct Action<'a> {
    pub id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<LauncherAttachment>,
}

impl Request for Action<'_> {
    const METHOD: &'static str = "launcher/action";
    type Response = Effect;
}

#[derive(Serialize)]
pub(super) struct OpenView<'a> {
    pub kind: ViewKind,
    pub view: &'a str,
}

impl Request for OpenView<'_> {
    const METHOD: &'static str = "view/open";
    type Response = ViewDocument;
}

#[derive(Serialize)]
pub(super) struct ViewAction<'a> {
    pub kind: ViewKind,
    pub view: &'a str,
    pub id: &'a str,
}

impl Request for ViewAction<'_> {
    const METHOD: &'static str = "view/action";
    type Response = ViewUpdate;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    #[test]
    fn search_decodes_action_labels_and_attachment_types() {
        let hit: Hit = serde_json::from_value(json!({
            "id": "echo", "title": "Echo", "detail": "Reference plugin",
            "actions": [
                {"id": "inspect", "label": "Inspect result"},
                {"id": "text", "label": "Inspect attached text", "attachment": "text"},
                {"id": "files", "label": "Inspect attached files", "attachment": "files"}
            ]
        }))
        .unwrap();
        assert_eq!(hit.detail.as_deref(), Some("Reference plugin"));
        assert_eq!(hit.actions.len(), 3);
        assert_eq!(hit.actions[0].id, "inspect");
        assert_eq!(hit.actions[0].label, "Inspect result");
        assert!(hit.actions[0].attachment.is_none());
        assert!(matches!(
            hit.actions[1].attachment,
            Some(AttachmentKind::Text)
        ));
        assert!(matches!(
            hit.actions[2].attachment,
            Some(AttachmentKind::Files)
        ));
    }

    #[test]
    fn view_update_decodes_content_and_actions() {
        let update: ViewUpdate = serde_json::from_value(json!({
            "document": {"title": "Echo", "blocks": [
                {"kind": "text", "text": "Reference plugin"},
                {"kind": "action", "id": "confirm", "label": "Confirm"}
            ]}
        }))
        .unwrap();
        let document = update.document.unwrap();
        assert!(matches!(
            document.blocks.as_slice(),
            [ViewBlock::Text { text }, ViewBlock::Action { id, label }]
                if text == "Reference plugin" && id == "confirm" && label == "Confirm"
        ));
    }

    #[test]
    fn launcher_action_omits_absent_fields_and_preserves_attachments() {
        let mut request = Action {
            id: "echo",
            action: None,
            attachment: None,
        };
        assert_eq!(to_value(&request).unwrap(), json!({"id":"echo"}));
        request.action = Some("text");
        request.attachment = Some(LauncherAttachment::Text {
            text: "hello".into(),
        });
        assert_eq!(
            to_value(request).unwrap(),
            json!({
                "id":"echo", "action":"text", "attachment":{"kind":"text", "text":"hello"}
            })
        );
    }

    #[test]
    fn view_requests_use_declared_kind_and_view() {
        let view = OpenView {
            kind: ViewKind::Settings,
            view: "preferences",
        };
        assert_eq!(
            to_value(view).unwrap(),
            json!({"kind":"settings", "view":"preferences"})
        );
        let action = ViewAction {
            kind: ViewKind::Card,
            view: "clock",
            id: "reset",
        };
        assert_eq!(
            to_value(action).unwrap(),
            json!({"kind":"card", "view":"clock", "id":"reset"})
        );
    }
}
