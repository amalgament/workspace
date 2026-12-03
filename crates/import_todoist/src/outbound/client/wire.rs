use import_tracker::domain::model::ObjectId;
use import_tracker::domain::normalize::{flexible_id, flexible_id_opt};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct Page {
    #[serde(default)]
    pub results: Vec<Value>,
    pub next_cursor: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Project {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
    pub description: Option<String>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub parent_id: Option<ObjectId>,
    #[serde(default)]
    pub is_shared: bool,
}
#[derive(Deserialize)]
pub(super) struct Collaborator {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Section {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Due {
    pub date: String,
}
#[derive(Deserialize)]
pub(super) struct Task {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub content: String,
    pub description: Option<String>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub project_id: Option<ObjectId>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub section_id: Option<ObjectId>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub parent_id: Option<ObjectId>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default = "lowest")]
    pub priority: u8,
    pub due: Option<Due>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub responsible_uid: Option<ObjectId>,
    pub note_count: Option<u32>,
}
fn lowest() -> u8 {
    1
}
#[derive(Deserialize)]
pub(super) struct Note {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub content: String,
    pub posted_at: Option<String>,
    #[serde(default, deserialize_with = "flexible_id_opt")]
    pub posted_uid: Option<ObjectId>,
}
