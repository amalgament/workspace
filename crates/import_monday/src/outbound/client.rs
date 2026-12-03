//! monday.com GraphQL (API v2) reads through the connected account's proxy.
//!
//! Boards become groups (initiatives), items and subitems become issues. The
//! first status column names the status, a status column titled "Priority"
//! gives the priority, the first people column gives the assignee (matched
//! by the member's email), a date column the due date and a tags column the
//! labels. Other columns with a value stay in the body, and updates are kept
//! as comments.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError, User,
};
use import_tracker::domain::normalize::{
    UNSTARTED, category_from_name, date_part, decode, decode_or_warn, graphql_data,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde_json::{Value, json};

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const URL: &str = "https://api.monday.com/v2";
const USERS_PAGE: usize = 100;
const BOARDS_PAGE: usize = 50;
const UPDATES: usize = 100;

const ITEM_FIELDS: &str = "fragment F on Item { id name url state group { title } column_values { id type text value column { title } } updates(limit: 100) { id text_body created_at creator { name } } subitems { id name url state column_values { id type text value column { title } } updates(limit: 100) { id text_body created_at creator { name } } } }";

/// The closed set of monday.com queries. The documents are fixed and
/// contain no mutation; callers supply only GraphQL variables.
#[derive(Debug, Clone)]
pub enum MondayRead {
    /// One page of account members.
    Users {
        /// One-based page.
        page: usize,
    },
    /// One page of active boards.
    Boards {
        /// One-based page.
        page: usize,
    },
    /// A board's first page of items.
    Items {
        /// Board.
        board: ObjectId,
    },
    /// The next page of a board's items.
    NextItems {
        /// Opaque cursor from the previous page.
        cursor: String,
    },
}

impl MondayRead {
    /// The fixed request body for this read.
    pub fn body(&self) -> Value {
        match self {
            Self::Users { page } => json!({
                "query": "query ($page: Int!) { users(limit: 100, page: $page) { id name email } }",
                "variables": {"page": page},
            }),
            Self::Boards { page } => json!({
                "query": "query ($page: Int!) { boards(limit: 50, page: $page) { id name description url type } }",
                "variables": {"page": page},
            }),
            Self::Items { board } => json!({
                "query": format!("query ($board: [ID!]) {{ boards(ids: $board) {{ items_page(limit: 100) {{ cursor items {{ ...F }} }} }} }} {ITEM_FIELDS}"),
                "variables": {"board": [board.as_str()]},
            }),
            Self::NextItems { cursor } => json!({
                "query": format!("query ($cursor: String!) {{ next_items_page(limit: 100, cursor: $cursor) {{ cursor items {{ ...F }} }} }} {ITEM_FIELDS}"),
                "variables": {"cursor": cursor},
            }),
        }
    }
}

/// monday.com connections backed by the user's enabled `monday` account.
pub struct MondayConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> MondayConnections<Store, Proxy> {
    /// Space calls so item pages stay inside monday.com's complexity budget.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "monday",
            Duration::from_millis(500),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for MondayConnections<Store, Proxy>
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
    async fn query(&self, read: &MondayRead) -> Result<Value, TrackerError> {
        graphql_data(self.0.read(Method::POST, URL, Some(&read.body())).await?)
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory::default();
        let mut emails = HashMap::new();
        for page in 1.. {
            let users: Users = decode(self.query(&MondayRead::Users { page }).await?)?;
            let count = users.users.len();
            for raw in users.users {
                if let Some(user) =
                    decode_or_warn::<WireUser>(&mut inventory, "monday.com user", raw)
                {
                    if let Some(email) = &user.email {
                        emails.insert(user.id.clone(), email.clone());
                    }
                    inventory.users.push(User {
                        id: user.id,
                        name: user.name,
                        email: user.email,
                    });
                }
            }
            if count < USERS_PAGE {
                break;
            }
        }
        let mut boards = Vec::new();
        for page in 1.. {
            let page: Boards = decode(self.query(&MondayRead::Boards { page }).await?)?;
            let count = page.boards.len();
            boards.extend(page.boards);
            if count < BOARDS_PAGE {
                break;
            }
        }
        let mut seen = HashSet::new();
        for raw in boards {
            let Some(board) = decode_or_warn::<Board>(&mut inventory, "monday.com board", raw)
            else {
                continue;
            };
            // Subitem boards hold subitems, which are read with their item.
            if board.kind.as_deref().is_some_and(|kind| kind != "board") {
                continue;
            }
            inventory.groups.push(Group {
                id: board.id.clone(),
                title: board.name.clone(),
                kind: GroupKind::Project,
                parent: None,
                url: board.url.clone(),
                description: board.description.clone().filter(|d| !d.is_empty()),
            });
            progress(inventory.issues.len(), inventory.groups.len());
            let first: ItemsBoards = decode(
                self.query(&MondayRead::Items {
                    board: board.id.clone(),
                })
                .await?,
            )?;
            let mut page = first
                .boards
                .into_iter()
                .next()
                .map(|board| board.items_page)
                .unwrap_or_default();
            let mut cursors = HashSet::new();
            loop {
                for raw in std::mem::take(&mut page.items) {
                    let Some(item) = decode_or_warn::<Item>(&mut inventory, "monday.com item", raw)
                    else {
                        continue;
                    };
                    let subitems = item.subitems.clone().unwrap_or_default();
                    let parent = item.id.clone();
                    if seen.insert(item.id.clone()) {
                        let issue = map_item(item, None, &board, &emails, &mut inventory);
                        inventory.issues.push(issue);
                    }
                    for raw in subitems {
                        let Some(sub) =
                            decode_or_warn::<Item>(&mut inventory, "monday.com subitem", raw)
                        else {
                            continue;
                        };
                        if seen.insert(sub.id.clone()) {
                            let issue = map_item(
                                sub,
                                Some(parent.clone()),
                                &board,
                                &emails,
                                &mut inventory,
                            );
                            inventory.issues.push(issue);
                        }
                    }
                    progress(inventory.issues.len(), inventory.groups.len());
                }
                let Some(cursor) = page.cursor.take().filter(|cursor| !cursor.is_empty()) else {
                    break;
                };
                if !cursors.insert(cursor.clone()) {
                    return Err(TrackerError::Decode("monday.com cursor repeated".into()));
                }
                let next: NextItems = decode(self.query(&MondayRead::NextItems { cursor }).await?)?;
                page = next.next_items_page;
            }
        }
        Ok(inventory)
    }
}

fn map_item(
    item: Item,
    parent: Option<ObjectId>,
    board: &Board,
    emails: &HashMap<ObjectId, String>,
    inventory: &mut Inventory,
) -> Issue {
    let mut status = None;
    let mut priority = None;
    let mut assignee = None;
    let mut due = None;
    let mut labels = Vec::new();
    let mut extra = Vec::new();
    for column in &item.column_values {
        let title = column
            .column
            .as_ref()
            .map(|column| column.title.clone())
            .unwrap_or_else(|| column.id.clone());
        let text = column.text.clone().filter(|text| !text.trim().is_empty());
        let value: Option<Value> = column
            .value
            .as_deref()
            .and_then(|value| serde_json::from_str(value).ok());
        match column.kind.as_str() {
            "status" if title.to_ascii_lowercase().contains("priority") => {
                priority = priority.or(text);
            }
            "status" if status.is_none() => status = text,
            "people" | "multiple-person" if assignee.is_none() => {
                assignee = value
                    .as_ref()
                    .and_then(|value| value.get("personsAndTeams")?.as_array().cloned())
                    .into_iter()
                    .flatten()
                    .filter(|person| person.get("kind").and_then(Value::as_str) == Some("person"))
                    .find_map(|person| {
                        let id = match person.get("id")? {
                            Value::Number(number) => number.to_string(),
                            Value::String(id) => id.clone(),
                            _ => return None,
                        };
                        emails.get(&ObjectId::parse(id).ok()?).cloned()
                    });
                if let Some(text) = text {
                    extra.push(format!("{title}: {text}"));
                }
            }
            "date" if due.is_none() => {
                due = value
                    .as_ref()
                    .and_then(|value| value.get("date")?.as_str().map(str::to_string))
                    .or(text)
                    .as_deref()
                    .and_then(date_part);
            }
            "tags" => labels.extend(
                text.iter()
                    .flat_map(|text| text.split(','))
                    .map(|tag| tag.trim().to_string())
                    .filter(|tag| !tag.is_empty()),
            ),
            _ => {
                if let Some(text) = text {
                    extra.push(format!("{title}: {text}"));
                }
            }
        }
    }
    if item.updates.len() >= UPDATES {
        inventory.warnings.push(format!(
            "{}: only the latest {UPDATES} updates were imported.",
            item.name
        ));
    }
    let mut description = String::new();
    if let Some(group) = &item.group {
        description.push_str(&format!("Group: {}", group.title));
    }
    if item.state.as_deref() == Some("archived") {
        description.push_str("\n\nArchived in monday.com.");
    }
    if !extra.is_empty() {
        description.push_str(&format!("\n\n{}", extra.join("\n")));
    }
    let category = status.as_deref().map_or(UNSTARTED, category_from_name);
    let mut comments: Vec<Comment> = item
        .updates
        .into_iter()
        .map(|update| Comment {
            id: update.id,
            author: update
                .creator
                .map(|creator| creator.name)
                .unwrap_or_else(|| "Unknown author".into()),
            body: update.text_body.unwrap_or_default(),
            created_at: update.created_at,
        })
        .collect();
    // monday.com lists updates newest first.
    comments.reverse();
    Issue {
        identifier: item.id.as_str().to_string(),
        url: item.url.unwrap_or_else(|| {
            format!(
                "https://monday.com/boards/{}/pulses/{}",
                board.id.as_str(),
                item.id.as_str()
            )
        }),
        id: item.id,
        title: item.name,
        description: description.trim().to_string(),
        status: status.unwrap_or_else(|| "Open".into()),
        status_category: category.into(),
        issue_type: None,
        priority,
        assignee_email: assignee,
        due_date: due,
        labels,
        estimate: None,
        parent,
        group: Some(board.id.clone()),
        team: None,
        cycle: None,
        comments,
    }
}
