//! ClickUp API v2 reads through the connected account's proxy.
//!
//! Every list becomes a group (an initiative) titled by its space and folder,
//! tasks and subtasks become issues. The status type gives the category
//! (`closed`/`done` complete, `open` not started, a custom status by its
//! name), priority maps from ClickUp's urgent/high/normal/low, tags become
//! labels, assignees match by email and comments are kept.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError, User,
};
use import_tracker::domain::normalize::{
    COMPLETED, UNSTARTED, category_from_name, date_from_millis, decode, decode_or_warn,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const BASE: &str = "https://api.clickup.com/api/v2";
/// ClickUp's comment page size.
const COMMENT_PAGE: usize = 25;

/// The closed set of ClickUp reads. Every read is a GET; callers supply only
/// ids the API returned and page positions.
#[derive(Debug, Clone)]
pub enum ClickUpRead {
    /// Workspaces ("teams") with their members.
    Teams,
    /// A workspace's spaces.
    Spaces {
        /// Workspace.
        team: ObjectId,
    },
    /// A space's folders with their lists.
    Folders {
        /// Space.
        space: ObjectId,
    },
    /// A space's lists outside any folder.
    FolderlessLists {
        /// Space.
        space: ObjectId,
    },
    /// One page of a list's tasks, closed tasks and subtasks included.
    Tasks {
        /// List.
        list: ObjectId,
        /// Zero-based page.
        page: usize,
    },
    /// One page of a task's comments, newest first.
    Comments {
        /// Task.
        task: ObjectId,
        /// Continue before this comment (its date and id).
        before: Option<(u64, ObjectId)>,
    },
}

impl ClickUpRead {
    /// The fixed ClickUp URL for this read.
    pub fn url(&self) -> String {
        match self {
            Self::Teams => format!("{BASE}/team"),
            Self::Spaces { team } => format!("{BASE}/team/{}/space?archived=false", team.as_str()),
            Self::Folders { space } => {
                format!("{BASE}/space/{}/folder?archived=false", space.as_str())
            }
            Self::FolderlessLists { space } => {
                format!("{BASE}/space/{}/list?archived=false", space.as_str())
            }
            Self::Tasks { list, page } => format!(
                "{BASE}/list/{}/task?page={page}&subtasks=true&include_closed=true&include_markdown_description=true",
                list.as_str()
            ),
            Self::Comments { task, before } => {
                let mut url = format!("{BASE}/task/{}/comment", task.as_str());
                if let Some((date, id)) = before {
                    url.push_str(&format!("?start={date}&start_id={}", id.as_str()));
                }
                url
            }
        }
    }
}

/// ClickUp connections backed by the user's enabled `clickup` account.
pub struct ClickUpConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> ClickUpConnections<Store, Proxy> {
    /// Space calls under ClickUp's lowest plan budget (100 per minute).
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "clickup",
            Duration::from_millis(600),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for ClickUpConnections<Store, Proxy>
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
    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        read: &ClickUpRead,
    ) -> Result<T, TrackerError> {
        decode(self.0.read(Method::GET, &read.url(), None).await?)
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory::default();
        let teams: Teams = self.get(&ClickUpRead::Teams).await?;
        let mut seen_users = HashSet::new();
        let mut seen_tasks = HashSet::new();
        for raw in teams.teams {
            let Some(team) = decode_or_warn::<Team>(&mut inventory, "ClickUp workspace", raw)
            else {
                continue;
            };
            for member in team.members {
                if seen_users.insert(member.user.id.clone()) {
                    inventory.users.push(User {
                        id: member.user.id,
                        name: member.user.username.unwrap_or_default(),
                        email: member.user.email,
                    });
                }
            }
            let spaces: Spaces = self
                .get(&ClickUpRead::Spaces {
                    team: team.id.clone(),
                })
                .await?;
            for raw in spaces.spaces {
                let Some(space) = decode_or_warn::<Named>(&mut inventory, "ClickUp space", raw)
                else {
                    continue;
                };
                let mut lists = Vec::new();
                let folders: Folders = self
                    .get(&ClickUpRead::Folders {
                        space: space.id.clone(),
                    })
                    .await?;
                for raw in folders.folders {
                    if let Some(folder) =
                        decode_or_warn::<Folder>(&mut inventory, "ClickUp folder", raw)
                    {
                        for list in folder.lists {
                            lists.push((format!("{} / {}", space.name, folder.name), list));
                        }
                    }
                }
                let folderless: Lists = self
                    .get(&ClickUpRead::FolderlessLists {
                        space: space.id.clone(),
                    })
                    .await?;
                for raw in folderless.lists {
                    if let Some(list) = decode_or_warn::<List>(&mut inventory, "ClickUp list", raw)
                    {
                        lists.push((space.name.clone(), list));
                    }
                }
                for (path, list) in lists {
                    inventory.groups.push(Group {
                        id: list.id.clone(),
                        title: format!("{path} / {}", list.name),
                        kind: GroupKind::Project,
                        parent: None,
                        url: Some(format!(
                            "https://app.clickup.com/{}/v/li/{}",
                            team.id.as_str(),
                            list.id.as_str()
                        )),
                        description: list.content.filter(|content| !content.is_empty()),
                    });
                    progress(inventory.issues.len(), inventory.groups.len());
                    self.list(&list.id, &mut inventory, &mut seen_tasks, progress)
                        .await?;
                }
            }
        }
        Ok(inventory)
    }

    async fn list(
        &self,
        list: &ObjectId,
        inventory: &mut Inventory,
        seen: &mut HashSet<ObjectId>,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<(), TrackerError> {
        let mut page = 0;
        loop {
            let tasks: Tasks = self
                .get(&ClickUpRead::Tasks {
                    list: list.clone(),
                    page,
                })
                .await?;
            let count = tasks.tasks.len();
            for raw in tasks.tasks {
                let Some(task) = decode_or_warn::<Task>(inventory, "ClickUp task", raw) else {
                    continue;
                };
                // A task added to several lists appears in each; keep its home.
                if !seen.insert(task.id.clone()) {
                    continue;
                }
                let comments = self.comments(&task.id, inventory).await?;
                inventory.issues.push(issue(task, list, comments));
                progress(inventory.issues.len(), inventory.groups.len());
            }
            if tasks.last_page.unwrap_or(count == 0) {
                return Ok(());
            }
            if count == 0 {
                return Err(TrackerError::Decode(
                    "ClickUp tasks pagination made no progress".into(),
                ));
            }
            page += 1;
        }
    }

    async fn comments(
        &self,
        task: &ObjectId,
        inventory: &mut Inventory,
    ) -> Result<Vec<Comment>, TrackerError> {
        let mut comments = Vec::new();
        let mut before = None;
        let mut seen = HashSet::new();
        loop {
            let page: Comments = self
                .get(&ClickUpRead::Comments {
                    task: task.clone(),
                    before: before.clone(),
                })
                .await?;
            let count = page.comments.len();
            let mut oldest = None;
            for raw in page.comments {
                let Some(comment) =
                    decode_or_warn::<WireComment>(inventory, "ClickUp comment", raw)
                else {
                    continue;
                };
                let date = comment.date.as_deref().and_then(|d| d.parse::<u64>().ok());
                if let Some(date) = date {
                    oldest = Some((date, comment.id.clone()));
                }
                if seen.insert(comment.id.clone()) {
                    comments.push(Comment {
                        id: comment.id,
                        author: comment
                            .user
                            .and_then(|user| user.username)
                            .unwrap_or_else(|| "Unknown author".into()),
                        body: comment.comment_text.unwrap_or_default(),
                        created_at: date.and_then(|date| date_from_millis(&date.to_string())),
                    });
                }
            }
            if count < COMMENT_PAGE {
                break;
            }
            match oldest {
                Some(next) if before.as_ref() != Some(&next) => before = Some(next),
                _ => {
                    return Err(TrackerError::Decode(
                        "ClickUp comments pagination made no progress".into(),
                    ));
                }
            }
        }
        comments.reverse();
        Ok(comments)
    }
}

fn issue(task: Task, list: &ObjectId, comments: Vec<Comment>) -> Issue {
    let (status, category) = match task.status {
        Some(status) => {
            let category = match status.kind.as_deref() {
                Some("closed" | "done") => COMPLETED,
                Some("open") => UNSTARTED,
                _ => category_from_name(&status.status),
            };
            (status.status, category)
        }
        None => ("Open".into(), UNSTARTED),
    };
    let priority = task
        .priority
        .and_then(|priority| priority.priority)
        .map(|priority| match priority.to_ascii_lowercase().as_str() {
            "normal" => "Medium".to_string(),
            _ => priority,
        });
    let description = task
        .markdown_description
        .or(task.text_content)
        .or(task.description)
        .unwrap_or_default();
    Issue {
        identifier: task
            .custom_id
            .unwrap_or_else(|| task.id.as_str().to_string()),
        url: task
            .url
            .unwrap_or_else(|| format!("https://app.clickup.com/t/{}", task.id.as_str())),
        id: task.id,
        title: task.name,
        description,
        status,
        status_category: category.to_string(),
        issue_type: None,
        priority,
        assignee_email: task
            .assignees
            .into_iter()
            .find_map(|assignee| assignee.email),
        due_date: task.due_date.as_deref().and_then(date_from_millis),
        labels: task.tags.into_iter().map(|tag| tag.name).collect(),
        estimate: None,
        parent: task.parent,
        group: Some(list.clone()),
        team: None,
        cycle: None,
        comments,
    }
}
