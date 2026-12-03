use import_tracker::domain::model::ObjectId;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Board {
    pub id: ObjectId,
    pub name: String,
    pub desc: Option<String>,
    pub url: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Named {
    pub id: ObjectId,
    pub name: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Member {
    pub id: ObjectId,
    pub full_name: Option<String>,
    pub username: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Label {
    pub name: Option<String>,
    pub color: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct CheckItem {
    pub name: String,
    pub state: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Checklist {
    pub name: String,
    #[serde(default)]
    pub check_items: Vec<CheckItem>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Card {
    pub id: ObjectId,
    pub name: String,
    pub desc: Option<String>,
    #[serde(default)]
    pub closed: bool,
    pub id_list: Option<ObjectId>,
    #[serde(default)]
    pub id_members: Vec<ObjectId>,
    #[serde(default)]
    pub labels: Vec<Label>,
    pub due: Option<String>,
    #[serde(default)]
    pub due_complete: bool,
    pub url: Option<String>,
    pub id_short: Option<u64>,
    #[serde(default)]
    pub checklists: Vec<Checklist>,
}
#[derive(Deserialize)]
pub(super) struct CardRef {
    pub id: ObjectId,
}
#[derive(Deserialize)]
pub(super) struct ActionData {
    pub text: Option<String>,
    pub card: Option<CardRef>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Creator {
    pub full_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Action {
    pub id: ObjectId,
    pub data: ActionData,
    pub date: Option<String>,
    pub member_creator: Option<Creator>,
}
