use import_tracker::domain::model::ObjectId;
use import_tracker::domain::normalize::flexible_id;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct WireRepo {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub full_name: String,
    pub html_url: Option<String>,
    pub description: Option<String>,
    #[serde(default = "yes")]
    pub has_issues: bool,
}
fn yes() -> bool {
    true
}
#[derive(Deserialize)]
pub(super) struct Login {
    pub login: String,
}
#[derive(Deserialize)]
pub(super) struct Label {
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Milestone {
    pub title: String,
    pub due_on: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct SubIssues {
    pub total: u64,
}
#[derive(Deserialize)]
pub(super) struct IssueType {
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct WireIssue {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    pub state: String,
    pub state_reason: Option<String>,
    #[serde(default)]
    pub labels: Vec<Label>,
    #[serde(default)]
    pub assignees: Vec<Login>,
    pub milestone: Option<Milestone>,
    pub html_url: String,
    pub sub_issues_summary: Option<SubIssues>,
    #[serde(rename = "type")]
    pub kind: Option<IssueType>,
}
#[derive(Deserialize)]
pub(super) struct IdOnly {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
}
#[derive(Deserialize)]
pub(super) struct WireComment {
    #[serde(deserialize_with = "flexible_id")]
    pub id: ObjectId,
    pub body: Option<String>,
    pub user: Option<Login>,
    pub created_at: Option<String>,
    pub issue_url: String,
}
