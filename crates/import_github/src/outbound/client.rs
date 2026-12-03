//! GitHub REST reads of Issues through the connected account's proxy.
//!
//! Every repository with issues enabled becomes a group (an initiative) and
//! its issues (never pull requests) become issues. Open issues are not
//! started; closed ones are completed, or canceled when closed as not
//! planned or duplicate. Labels become labels, sub-issues link to their
//! parent, and comments are kept. GitHub rarely exposes emails, so assignee
//! logins and the milestone are named in the body.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError,
};
use import_tracker::domain::normalize::{
    CANCELED, COMPLETED, UNSTARTED, date_part, decode, decode_or_warn, path_segment,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde_json::Value;

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const BASE: &str = "https://api.github.com";
const PAGE: usize = 100;

/// A repository named by validated owner and name segments.
#[derive(Debug, Clone)]
pub struct Repo {
    owner: String,
    name: String,
}

impl Repo {
    /// Split and validate a `full_name` such as `octo-org/app`.
    pub fn parse(full_name: &str) -> Result<Self, TrackerError> {
        let (owner, name) = full_name
            .split_once('/')
            .ok_or_else(|| TrackerError::Decode("invalid repository name".into()))?;
        Ok(Self {
            owner: path_segment(owner)?.to_string(),
            name: path_segment(name)?.to_string(),
        })
    }

    fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// The closed set of GitHub reads. Every read is a GET; callers supply only
/// validated repository segments, issue numbers and page numbers.
#[derive(Debug, Clone)]
pub enum GitHubRead {
    /// One page of repositories the account can see.
    Repos {
        /// One-based page.
        page: usize,
    },
    /// One page of a repository's issues and pull requests, closed included.
    Issues {
        /// Repository.
        repo: Repo,
        /// One-based page.
        page: usize,
    },
    /// One page of every issue comment in a repository.
    Comments {
        /// Repository.
        repo: Repo,
        /// One-based page.
        page: usize,
    },
    /// One page of an issue's sub-issues.
    SubIssues {
        /// Repository.
        repo: Repo,
        /// Issue number.
        number: u64,
        /// One-based page.
        page: usize,
    },
}

impl GitHubRead {
    /// The fixed GitHub URL for this read.
    pub fn url(&self) -> String {
        match self {
            Self::Repos { page } => format!(
                "{BASE}/user/repos?affiliation=owner,collaborator,organization_member&sort=full_name&per_page={PAGE}&page={page}"
            ),
            Self::Issues { repo, page } => format!(
                "{BASE}/repos/{}/issues?state=all&sort=created&direction=asc&per_page={PAGE}&page={page}",
                repo.path()
            ),
            Self::Comments { repo, page } => format!(
                "{BASE}/repos/{}/issues/comments?sort=created&direction=asc&per_page={PAGE}&page={page}",
                repo.path()
            ),
            Self::SubIssues { repo, number, page } => format!(
                "{BASE}/repos/{}/issues/{number}/sub_issues?per_page={PAGE}&page={page}",
                repo.path()
            ),
        }
    }
}

/// GitHub connections backed by the user's enabled `github` account.
pub struct GitHubConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> GitHubConnections<Store, Proxy> {
    /// Space calls under GitHub's 5,000 requests an hour.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "github",
            Duration::from_millis(720),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for GitHubConnections<Store, Proxy>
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
    /// Every page of a numbered read; a short page is the last.
    async fn all(&self, read: impl Fn(usize) -> GitHubRead) -> Result<Vec<Value>, TrackerError> {
        let mut items = Vec::new();
        for page in 1.. {
            let batch: Vec<Value> =
                decode(self.0.read(Method::GET, &read(page).url(), None).await?)?;
            let count = batch.len();
            items.extend(batch);
            if count < PAGE {
                break;
            }
        }
        Ok(items)
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory::default();
        let mut parents: HashMap<ObjectId, ObjectId> = HashMap::new();
        let mut seen_repos = HashSet::new();
        for raw in self.all(|page| GitHubRead::Repos { page }).await? {
            let Some(wire) = decode_or_warn::<WireRepo>(&mut inventory, "GitHub repository", raw)
            else {
                continue;
            };
            if !wire.has_issues || !seen_repos.insert(wire.id.clone()) {
                continue;
            }
            let repo = match Repo::parse(&wire.full_name) {
                Ok(repo) => repo,
                Err(error) => {
                    inventory
                        .warnings
                        .push(format!("Skipped repository {}: {error}", wire.full_name));
                    continue;
                }
            };
            inventory.groups.push(Group {
                id: wire.id.clone(),
                title: wire.full_name.clone(),
                kind: GroupKind::Project,
                parent: None,
                url: wire.html_url.clone(),
                description: wire.description.clone().filter(|d| !d.is_empty()),
            });
            progress(inventory.issues.len(), inventory.groups.len());
            self.repo(&repo, &wire, &mut inventory, &mut parents, progress)
                .await?;
        }
        for issue in &mut inventory.issues {
            issue.parent = parents.get(&issue.id).cloned();
        }
        Ok(inventory)
    }

    async fn repo(
        &self,
        repo: &Repo,
        wire: &WireRepo,
        inventory: &mut Inventory,
        parents: &mut HashMap<ObjectId, ObjectId>,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<(), TrackerError> {
        let mut comments: HashMap<u64, Vec<Comment>> = HashMap::new();
        for raw in self
            .all(|page| GitHubRead::Comments {
                repo: repo.clone(),
                page,
            })
            .await?
        {
            let Some(comment) = decode_or_warn::<WireComment>(inventory, "GitHub comment", raw)
            else {
                continue;
            };
            let Some(number) = comment
                .issue_url
                .rsplit('/')
                .next()
                .and_then(|n| n.parse().ok())
            else {
                continue;
            };
            comments.entry(number).or_default().push(Comment {
                id: comment.id,
                author: comment
                    .user
                    .map(|user| user.login)
                    .unwrap_or_else(|| "Unknown author".into()),
                body: comment.body.unwrap_or_default(),
                created_at: comment.created_at,
            });
        }
        for raw in self
            .all(|page| GitHubRead::Issues {
                repo: repo.clone(),
                page,
            })
            .await?
        {
            if raw.get("pull_request").is_some() {
                continue;
            }
            let Some(issue) = decode_or_warn::<WireIssue>(inventory, "GitHub issue", raw) else {
                continue;
            };
            if issue
                .sub_issues_summary
                .as_ref()
                .is_some_and(|summary| summary.total > 0)
            {
                for raw in self
                    .all(|page| GitHubRead::SubIssues {
                        repo: repo.clone(),
                        number: issue.number,
                        page,
                    })
                    .await?
                {
                    if let Some(child) =
                        decode_or_warn::<IdOnly>(inventory, "GitHub sub-issue", raw)
                    {
                        parents.insert(child.id, issue.id.clone());
                    }
                }
            }
            let issue_comments = comments.remove(&issue.number).unwrap_or_default();
            inventory
                .issues
                .push(map_issue(issue, wire, issue_comments));
            progress(inventory.issues.len(), inventory.groups.len());
        }
        Ok(())
    }
}

fn map_issue(issue: WireIssue, repo: &WireRepo, comments: Vec<Comment>) -> Issue {
    let closed = issue.state == "closed";
    let (status, category) = match (closed, issue.state_reason.as_deref()) {
        (false, _) => ("Open", UNSTARTED),
        (true, Some("not_planned" | "duplicate")) => ("Closed as not planned", CANCELED),
        (true, _) => ("Closed", COMPLETED),
    };
    let mut description = issue.body.unwrap_or_default();
    let assignees: Vec<_> = issue
        .assignees
        .iter()
        .map(|user| format!("@{}", user.login))
        .collect();
    if !assignees.is_empty() {
        description.push_str(&format!("\n\nAssignees: {}", assignees.join(", ")));
    }
    if let Some(milestone) = &issue.milestone {
        description.push_str(&format!("\n\nMilestone: {}", milestone.title));
    }
    Issue {
        id: issue.id,
        identifier: format!("{}#{}", repo.full_name, issue.number),
        title: issue.title,
        description,
        status: status.into(),
        status_category: category.into(),
        issue_type: issue.kind.map(|kind| kind.name),
        priority: None,
        assignee_email: None,
        due_date: issue
            .milestone
            .and_then(|milestone| milestone.due_on)
            .as_deref()
            .and_then(date_part),
        labels: issue.labels.into_iter().map(|label| label.name).collect(),
        estimate: None,
        parent: None,
        group: Some(repo.id.clone()),
        team: None,
        cycle: None,
        url: issue.html_url,
        comments,
    }
}
