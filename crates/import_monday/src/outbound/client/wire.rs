use import_tracker::domain::model::ObjectId;
use import_tracker::domain::normalize::flexible_id;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct Users {
    #[serde(default)]
    pub users: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct WireUser {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
    pub email: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Boards {
    #[serde(default)]
    pub boards: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct Board {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
    pub description: Option<String>,
    pub url: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}
#[derive(Deserialize, Default)]
pub(super) struct ItemsPage {
    pub cursor: Option<String>,
    #[serde(default)]
    pub items: Vec<Value>,
}
#[derive(Deserialize)]
pub(super) struct ItemsBoard {
    #[serde(default)]
    pub items_page: ItemsPage,
}
#[derive(Deserialize)]
pub(super) struct ItemsBoards {
    #[serde(default)]
    pub boards: Vec<ItemsBoard>,
}
#[derive(Deserialize)]
pub(super) struct NextItems {
    #[serde(default)]
    pub next_items_page: ItemsPage,
}
#[derive(Deserialize)]
pub(super) struct GroupTitle {
    pub title: String,
}
#[derive(Deserialize)]
pub(super) struct ColumnTitle {
    pub title: String,
}
#[derive(Deserialize)]
pub(super) struct ColumnValue {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: Option<String>,
    pub value: Option<String>,
    pub column: Option<ColumnTitle>,
}
#[derive(Deserialize)]
pub(super) struct Creator {
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Update {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub text_body: Option<String>,
    pub created_at: Option<String>,
    pub creator: Option<Creator>,
}
#[derive(Deserialize)]
pub(super) struct Item {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub name: String,
    pub url: Option<String>,
    pub state: Option<String>,
    pub group: Option<GroupTitle>,
    #[serde(default)]
    pub column_values: Vec<ColumnValue>,
    #[serde(default)]
    pub updates: Vec<Update>,
    pub subitems: Option<Vec<Value>>,
}
