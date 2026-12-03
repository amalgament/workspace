//! Asana REST v1 reads through the connected account's proxy.
//!
//! Projects become groups (initiatives), tasks and their subtasks become
//! issues, the task's section names its status unless it is completed, a
//! custom field named "Priority" gives its priority, tags become labels and
//! comment stories are kept as comments.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError, User,
};
use import_tracker::domain::normalize::{
    self, COMPLETED, category_from_name, decode, decode_or_warn, query_value,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde_json::Value;

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const BASE: &str = "https://app.asana.com/api/1.0";
const TASK_FIELDS: &str = "name,notes,completed,assignee.email,due_on,due_at,tags.name,parent.gid,permalink_url,memberships.project.gid,memberships.section.name,custom_fields.name,custom_fields.display_value,num_subtasks";

/// The closed set of Asana reads. Every read is a GET; callers supply only
/// ids the API returned and opaque page offsets.
#[derive(Debug, Clone)]
pub enum AsanaRead {
    /// Workspaces the account belongs to.
    Workspaces,
    /// One page of a workspace's members.
    Users {
        /// Workspace.
        workspace: ObjectId,
    },
    /// One page of a workspace's projects, archived included.
    Projects {
        /// Workspace.
        workspace: ObjectId,
    },
    /// One page of a project's tasks, completed included.
    ProjectTasks {
        /// Project.
        project: ObjectId,
    },
    /// One page of the account's own tasks in a workspace, so tasks in no
    /// project are not lost.
    MyTasks {
        /// Workspace.
        workspace: ObjectId,
    },
    /// One page of a task's subtasks.
    Subtasks {
        /// Parent task.
        task: ObjectId,
    },
    /// One page of a task's stories (comments and activity).
    Stories {
        /// Task.
        task: ObjectId,
    },
}

impl AsanaRead {
    /// The fixed Asana URL for this read and page.
    pub fn url(&self, offset: Option<&str>) -> String {
        let path = match self {
            Self::Workspaces => "workspaces?opt_fields=name".to_string(),
            Self::Users { workspace } => format!(
                "users?workspace={}&opt_fields=name,email",
                workspace.as_str()
            ),
            Self::Projects { workspace } => format!(
                "projects?workspace={}&opt_fields=name,notes,permalink_url,archived",
                workspace.as_str()
            ),
            Self::ProjectTasks { project } => {
                format!(
                    "tasks?project={}&opt_fields={TASK_FIELDS}",
                    project.as_str()
                )
            }
            Self::MyTasks { workspace } => format!(
                "tasks?assignee=me&workspace={}&opt_fields={TASK_FIELDS}",
                workspace.as_str()
            ),
            Self::Subtasks { task } => {
                format!("tasks/{}/subtasks?opt_fields={TASK_FIELDS}", task.as_str())
            }
            Self::Stories { task } => format!(
                "tasks/{}/stories?opt_fields=type,text,created_at,created_by.name",
                task.as_str()
            ),
        };
        let mut url = format!("{BASE}/{path}&limit=100");
        if let Some(offset) = offset {
            url.push_str(&format!("&offset={}", query_value(offset)));
        }
        url
    }
}

/// Asana connections backed by the user's enabled `asana` account.
pub struct AsanaConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> AsanaConnections<Store, Proxy> {
    /// Space calls on each account under Asana's per-minute budget.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "asana",
            Duration::from_millis(400),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for AsanaConnections<Store, Proxy>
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
    /// Every page of one read.
    async fn all(&self, read: AsanaRead) -> Result<Vec<Value>, TrackerError> {
        let mut items = Vec::new();
        let mut offset: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let page: Page = decode(
                self.0
                    .read(Method::GET, &read.url(offset.as_deref()), None)
                    .await?,
            )?;
            items.extend(page.data);
            match page.next_page.and_then(|next| next.offset) {
                Some(next) if !next.is_empty() => {
                    if !seen.insert(next.clone()) {
                        return Err(TrackerError::Decode("Asana page offset repeated".into()));
                    }
                    offset = Some(next);
                }
                _ => return Ok(items),
            }
        }
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory::default();
        let workspaces = self.all(AsanaRead::Workspaces).await?;
        let mut seen_tasks = HashSet::new();
        for raw in workspaces {
            let Some(workspace) = decode_or_warn::<Named>(&mut inventory, "Asana workspace", raw)
            else {
                continue;
            };
            self.workspace(&workspace, &mut inventory, &mut seen_tasks, progress)
                .await?;
        }
        Ok(inventory)
    }

    async fn workspace(
        &self,
        workspace: &Named,
        inventory: &mut Inventory,
        seen: &mut HashSet<ObjectId>,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<(), TrackerError> {
        // Guests and some plans cannot list members; assignee emails on the
        // tasks themselves still match teammates.
        match self
            .all(AsanaRead::Users {
                workspace: workspace.gid.clone(),
            })
            .await
        {
            Ok(users) => {
                for raw in users {
                    if let Some(user) = decode_or_warn::<WireUser>(inventory, "Asana user", raw) {
                        inventory.users.push(User {
                            id: user.gid,
                            name: user.name.unwrap_or_default(),
                            email: user.email,
                        });
                    }
                }
            }
            Err(TrackerError::Forbidden(_)) => inventory.warnings.push(format!(
                "{} does not allow listing members; assignees use the emails on each task.",
                workspace.name
            )),
            Err(error) => return Err(error),
        }
        let projects = self
            .all(AsanaRead::Projects {
                workspace: workspace.gid.clone(),
            })
            .await?;
        let mut queue = VecDeque::new();
        for raw in projects {
            let Some(project) = decode_or_warn::<WireProject>(inventory, "Asana project", raw)
            else {
                continue;
            };
            inventory.groups.push(Group {
                id: project.gid.clone(),
                title: project.name,
                kind: GroupKind::Project,
                parent: None,
                url: project.permalink_url,
                description: project.notes.filter(|notes| !notes.is_empty()),
            });
            progress(inventory.issues.len(), inventory.groups.len());
            for raw in self
                .all(AsanaRead::ProjectTasks {
                    project: project.gid.clone(),
                })
                .await?
            {
                if let Some(task) = decode_or_warn::<WireTask>(inventory, "Asana task", raw) {
                    queue.push_back((task, Some(project.gid.clone())));
                }
            }
        }
        for raw in self
            .all(AsanaRead::MyTasks {
                workspace: workspace.gid.clone(),
            })
            .await?
        {
            if let Some(task) = decode_or_warn::<WireTask>(inventory, "Asana task", raw) {
                let group = task.memberships.first().map(|m| m.project.gid.clone());
                queue.push_back((task, group));
            }
        }
        while let Some((task, group)) = queue.pop_front() {
            if !seen.insert(task.gid.clone()) {
                continue;
            }
            if task.num_subtasks > 0 {
                for raw in self
                    .all(AsanaRead::Subtasks {
                        task: task.gid.clone(),
                    })
                    .await?
                {
                    if let Some(subtask) =
                        decode_or_warn::<WireTask>(inventory, "Asana subtask", raw)
                    {
                        queue.push_back((subtask, group.clone()));
                    }
                }
            }
            let mut comments = Vec::new();
            for raw in self
                .all(AsanaRead::Stories {
                    task: task.gid.clone(),
                })
                .await?
            {
                let Some(story) = decode_or_warn::<Story>(inventory, "Asana story", raw) else {
                    continue;
                };
                if story.kind.as_deref() == Some("comment") {
                    comments.push(Comment {
                        id: story.gid,
                        author: story
                            .created_by
                            .and_then(|by| by.name)
                            .unwrap_or_else(|| "Unknown author".into()),
                        body: story.text.unwrap_or_default(),
                        created_at: story.created_at,
                    });
                }
            }
            inventory.issues.push(issue(task, group, comments));
            progress(inventory.issues.len(), inventory.groups.len());
        }
        Ok(())
    }
}

/// Map one Asana task. `group` is the project it was listed under (a task
/// can live in several; the first listing wins).
fn issue(task: WireTask, group: Option<ObjectId>, comments: Vec<Comment>) -> Issue {
    let section = group
        .as_ref()
        .and_then(|group| {
            task.memberships
                .iter()
                .find(|membership| &membership.project.gid == group)
        })
        .or(task.memberships.first())
        .and_then(|membership| membership.section.as_ref())
        .and_then(|section| section.name.clone());
    let (status, category) = if task.completed {
        ("Completed".to_string(), COMPLETED)
    } else {
        let name = section.unwrap_or_else(|| "Open".into());
        let category = category_from_name(&name);
        (name, category)
    };
    let fields: HashMap<String, String> = task
        .custom_fields
        .iter()
        .filter_map(|field| {
            Some((
                field.name.to_ascii_lowercase(),
                field.display_value.clone()?,
            ))
        })
        .collect();
    let url = task
        .permalink_url
        .clone()
        .unwrap_or_else(|| format!("https://app.asana.com/0/0/{}", task.gid.as_str()));
    let mut description = task.notes.unwrap_or_default();
    let extra: Vec<_> = task
        .custom_fields
        .iter()
        .filter(|field| !field.name.eq_ignore_ascii_case("priority"))
        .filter_map(|field| Some(format!("{}: {}", field.name, field.display_value.as_ref()?)))
        .collect();
    if !extra.is_empty() {
        description.push_str(&format!("\n\n{}", extra.join("\n")));
    }
    Issue {
        identifier: task.gid.as_str().to_string(),
        id: task.gid,
        title: task.name,
        description,
        status,
        status_category: category.to_string(),
        issue_type: None,
        priority: fields.get("priority").cloned(),
        assignee_email: task.assignee.and_then(|assignee| assignee.email),
        due_date: task
            .due_on
            .or(task.due_at.as_deref().and_then(normalize::date_part)),
        labels: task.tags.into_iter().filter_map(|tag| tag.name).collect(),
        estimate: None,
        parent: task.parent.map(|parent| parent.gid),
        group,
        team: None,
        cycle: None,
        url,
        comments,
    }
}
