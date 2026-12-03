use import_tracker::domain::model::ObjectId;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct Page {
    #[serde(default)]
    pub data: Vec<Value>,
    pub next_page: Option<NextPage>,
}
#[derive(Deserialize)]
pub(super) struct NextPage {
    pub offset: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Named {
    pub gid: ObjectId,
    #[serde(default)]
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Gid {
    pub gid: ObjectId,
}
#[derive(Deserialize)]
pub(super) struct WireUser {
    pub gid: ObjectId,
    pub name: Option<String>,
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct WireProject {
    pub gid: ObjectId,
    pub name: String,
    pub notes: Option<String>,
    pub permalink_url: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Assignee {
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Tag {
    pub name: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Section {
    pub name: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Membership {
    pub project: Gid,
    pub section: Option<Section>,
}
#[derive(Deserialize)]
pub(super) struct CustomField {
    pub name: String,
    pub display_value: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct WireTask {
    pub gid: ObjectId,
    pub name: String,
    pub notes: Option<String>,
    #[serde(default)]
    pub completed: bool,
    pub assignee: Option<Assignee>,
    pub due_on: Option<String>,
    pub due_at: Option<String>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    pub parent: Option<Gid>,
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub memberships: Vec<Membership>,
    #[serde(default)]
    pub custom_fields: Vec<CustomField>,
    #[serde(default)]
    pub num_subtasks: u32,
}
#[derive(Deserialize)]
pub(super) struct Author {
    pub name: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Story {
    pub gid: ObjectId,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub text: Option<String>,
    pub created_at: Option<String>,
    pub created_by: Option<Author>,
}
