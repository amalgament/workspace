//! Todoist API v1 reads through the connected account's proxy.
//!
//! Projects become groups (initiatives), keeping their parent project, and
//! active tasks and subtasks become issues. A task's section names its
//! status, Todoist priority 4/3/2 maps to urgent/high/medium (1 is none),
//! labels become labels, the responsible collaborator matches by email and
//! comments are kept. Completed tasks live in Todoist's activity archive,
//! which is read only in windows of a few months, so they are not imported.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError, User,
};
use import_tracker::domain::normalize::{
    UNSTARTED, category_from_name, decode, decode_or_warn, query_value,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde_json::Value;

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const BASE: &str = "https://api.todoist.com/api/v1";

/// Told to the person in the plan's warnings.
pub const COMPLETED_WARNING: &str =
    "Todoist completed tasks are not imported; only open tasks come over.";

/// The closed set of Todoist reads. Every read is a GET; callers supply only
/// ids the API returned and opaque cursors.
#[derive(Debug, Clone)]
pub enum TodoistRead {
    /// Projects.
    Projects,
    /// Sections of every project.
    Sections,
    /// Active tasks, subtasks included.
    Tasks,
    /// A task's comments.
    Comments {
        /// Task.
        task: ObjectId,
    },
    /// A shared project's collaborators.
    Collaborators {
        /// Project.
        project: ObjectId,
    },
}

impl TodoistRead {
    /// The fixed Todoist URL for this read and page.
    pub fn url(&self, cursor: Option<&str>) -> String {
        let mut url = match self {
            Self::Projects => format!("{BASE}/projects?limit=200"),
            Self::Sections => format!("{BASE}/sections?limit=200"),
            Self::Tasks => format!("{BASE}/tasks?limit=200"),
            Self::Comments { task } => {
                format!("{BASE}/comments?task_id={}&limit=200", task.as_str())
            }
            Self::Collaborators { project } => format!(
                "{BASE}/projects/{}/collaborators?limit=200",
                project.as_str()
            ),
        };
        if let Some(cursor) = cursor {
            url.push_str(&format!("&cursor={}", query_value(cursor)));
        }
        url
    }
}

/// Todoist connections backed by the user's enabled `todoist` account.
pub struct TodoistConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TodoistConnections<Store, Proxy> {
    /// Space calls under Todoist's 1,000 requests per 15 minutes.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "todoist",
            Duration::from_millis(900),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for TodoistConnections<Store, Proxy>
{
    #[tracing::instrument(skip_all, err)]
    async fn inventory(
        &self,
        user: &MacroUserIdStr<'static>,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        Client(self.0.open(user).await?).inventory(progress).await
    }
}

struct Client<Proxy>(Session<Proxy>);

impl<Proxy: ConnectedAppProxy> Client<Proxy> {
    async fn all(&self, read: TodoistRead) -> Result<Vec<Value>, TrackerError> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let page: Page = decode(
                self.0
                    .read(Method::GET, &read.url(cursor.as_deref()), None)
                    .await?,
            )?;
            items.extend(page.results);
            match page.next_cursor.filter(|next| !next.is_empty()) {
                Some(next) => {
                    if !seen.insert(next.clone()) {
                        return Err(TrackerError::Decode("Todoist cursor repeated".into()));
                    }
                    cursor = Some(next);
                }
                None => return Ok(items),
            }
        }
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory {
            warnings: vec![COMPLETED_WARNING.into()],
            ..Inventory::default()
        };
        let mut people: HashMap<ObjectId, (String, Option<String>)> = HashMap::new();
        for raw in self.all(TodoistRead::Projects).await? {
            let Some(project) = decode_or_warn::<Project>(&mut inventory, "Todoist project", raw)
            else {
                continue;
            };
            if project.is_shared {
                for raw in self
                    .all(TodoistRead::Collaborators {
                        project: project.id.clone(),
                    })
                    .await?
                {
                    if let Some(person) =
                        decode_or_warn::<Collaborator>(&mut inventory, "Todoist collaborator", raw)
                        && !people.contains_key(&person.id)
                    {
                        inventory.users.push(User {
                            id: person.id.clone(),
                            name: person.name.clone(),
                            email: person.email.clone(),
                        });
                        people.insert(person.id, (person.name, person.email));
                    }
                }
            }
            inventory.groups.push(Group {
                url: Some(format!(
                    "https://app.todoist.com/app/project/{}",
                    project.id.as_str()
                )),
                id: project.id,
                title: project.name,
                kind: GroupKind::Project,
                parent: project.parent_id,
                description: project.description.filter(|d| !d.is_empty()),
            });
        }
        progress(0, inventory.groups.len());
        let sections: HashMap<ObjectId, String> = self
            .all(TodoistRead::Sections)
            .await?
            .into_iter()
            .filter_map(|raw| decode_or_warn::<Section>(&mut inventory, "Todoist section", raw))
            .map(|section| (section.id, section.name))
            .collect();
        for raw in self.all(TodoistRead::Tasks).await? {
            let Some(task) = decode_or_warn::<Task>(&mut inventory, "Todoist task", raw) else {
                continue;
            };
            let mut comments = Vec::new();
            if task.note_count != Some(0) {
                for raw in self
                    .all(TodoistRead::Comments {
                        task: task.id.clone(),
                    })
                    .await?
                {
                    if let Some(note) =
                        decode_or_warn::<Note>(&mut inventory, "Todoist comment", raw)
                    {
                        comments.push(Comment {
                            author: note
                                .posted_uid
                                .as_ref()
                                .and_then(|uid| people.get(uid))
                                .map(|(name, _)| name.clone())
                                .unwrap_or_else(|| "Todoist user".into()),
                            id: note.id,
                            body: note.content,
                            created_at: note.posted_at,
                        });
                    }
                }
            }
            let section = task
                .section_id
                .as_ref()
                .and_then(|section| sections.get(section))
                .cloned();
            let category = section.as_deref().map_or(UNSTARTED, category_from_name);
            inventory.issues.push(Issue {
                identifier: task.id.as_str().to_string(),
                url: format!("https://app.todoist.com/app/task/{}", task.id.as_str()),
                title: task.content,
                description: task.description.unwrap_or_default(),
                status: section.unwrap_or_else(|| "Open".into()),
                status_category: category.into(),
                issue_type: None,
                priority: match task.priority {
                    4 => Some("Urgent".into()),
                    3 => Some("High".into()),
                    2 => Some("Medium".into()),
                    _ => None,
                },
                assignee_email: task
                    .responsible_uid
                    .as_ref()
                    .and_then(|uid| people.get(uid))
                    .and_then(|(_, email)| email.clone()),
                due_date: task.due.map(|due| due.date.chars().take(10).collect()),
                labels: task.labels,
                estimate: None,
                parent: task.parent_id,
                group: task.project_id,
                team: None,
                cycle: None,
                comments,
                id: task.id,
            });
            progress(inventory.issues.len(), inventory.groups.len());
        }
        Ok(inventory)
    }
}
