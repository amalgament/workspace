use import_tracker::domain::model::ObjectId;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct Teams {
    #[serde(default)]
    pub teams: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct WireUser {
    #[serde(deserialize_with = "import_tracker::domain::normalize::flexible_id")]
    pub id: ObjectId,
    pub username: Option<String>,
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct TeamMember {
    pub user: WireUser,
}
#[derive(Deserialize)]
pub(super) struct Team {
    #[serde(deserialize_with = "import_tracker::domain::normalize::flexible_id")]
    pub id: ObjectId,
    #[serde(default)]
    pub members: Vec<TeamMember>,
}
#[derive(Deserialize)]
pub(super) struct Spaces {
    #[serde(default)]
    pub spaces: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct Named {
    pub id: ObjectId,
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct List {
    pub id: ObjectId,
    pub name: String,
    pub content: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Folder {
    pub name: String,
    #[serde(default)]
    pub lists: Vec<List>,
}
#[derive(Deserialize)]
pub(super) struct Folders {
    #[serde(default)]
    pub folders: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct Lists {
    #[serde(default)]
    pub lists: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct Tasks {
    #[serde(default)]
    pub tasks: Vec<Value>,
    pub last_page: Option<bool>,
}
#[derive(Deserialize)]
pub(super) struct Status {
    pub status: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Priority {
    pub priority: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Assignee {
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Tag {
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Task {
    pub id: ObjectId,
    pub custom_id: Option<String>,
    pub name: String,
    pub markdown_description: Option<String>,
    pub text_content: Option<String>,
    pub description: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
    #[serde(default)]
    pub assignees: Vec<Assignee>,
    pub due_date: Option<String>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    pub parent: Option<ObjectId>,
    pub url: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Comments {
    #[serde(default)]
    pub comments: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct Author {
    pub username: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct WireComment {
    #[serde(deserialize_with = "import_tracker::domain::normalize::flexible_id")]
    pub id: ObjectId,
    pub comment_text: Option<String>,
    pub user: Option<Author>,
    pub date: Option<String>,
}
