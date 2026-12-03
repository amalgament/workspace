//! Trello REST v1 reads through the connected account's proxy.
//!
//! Boards become groups (initiatives) and cards become issues. A card's list
//! names its status (a card marked due-complete is completed), labels become
//! labels, checklists are kept in the body as Markdown checklists, and
//! comment actions are kept as comments. Trello does not expose members'
//! emails, so card members are named in the body instead of assigned.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use import_tracker::domain::model::{
    Comment, Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError, User,
};
use import_tracker::domain::normalize::{
    COMPLETED, category_from_name, date_part, decode, decode_or_warn,
};
use import_tracker::outbound::pipedream::{Connections, Session};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde_json::Value;

mod wire;
use wire::*;

#[cfg(test)]
mod test;

const BASE: &str = "https://api.trello.com/1";
/// Trello's largest page for board cards and actions.
const PAGE: usize = 1000;

/// The closed set of Trello reads. Every read is a GET; callers supply only
/// ids the API returned.
#[derive(Debug, Clone)]
pub enum TrelloRead {
    /// Every board the member can see, closed boards included.
    Boards,
    /// A board's lists, archived included.
    Lists {
        /// Board.
        board: ObjectId,
    },
    /// A board's members.
    Members {
        /// Board.
        board: ObjectId,
    },
    /// One page of a board's cards, archived included, with checklists.
    Cards {
        /// Board.
        board: ObjectId,
        /// Only cards older than this card id.
        before: Option<ObjectId>,
    },
    /// One page of a board's comment actions.
    Comments {
        /// Board.
        board: ObjectId,
        /// Only actions older than this action id.
        before: Option<ObjectId>,
    },
}

impl TrelloRead {
    /// The fixed Trello URL for this read.
    pub fn url(&self) -> String {
        let before = |before: &Option<ObjectId>| {
            before
                .as_ref()
                .map(|id| format!("&before={}", id.as_str()))
                .unwrap_or_default()
        };
        match self {
            Self::Boards => {
                format!("{BASE}/members/me/boards?filter=all&fields=name,desc,url,closed")
            }
            Self::Lists { board } => format!(
                "{BASE}/boards/{}/lists?filter=all&fields=name,closed",
                board.as_str()
            ),
            Self::Members { board } => format!(
                "{BASE}/boards/{}/members?fields=fullName,username",
                board.as_str()
            ),
            Self::Cards { board, before: b } => format!(
                "{BASE}/boards/{}/cards?filter=all&fields=name,desc,closed,idList,idMembers,labels,due,dueComplete,url,idShort&checklists=all&limit={PAGE}{}",
                board.as_str(),
                before(b)
            ),
            Self::Comments { board, before: b } => format!(
                "{BASE}/boards/{}/actions?filter=commentCard&fields=data,date&memberCreator_fields=fullName&limit={PAGE}{}",
                board.as_str(),
                before(b)
            ),
        }
    }
}

/// Trello connections backed by the user's enabled `trello` account.
pub struct TrelloConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrelloConnections<Store, Proxy> {
    /// Space calls under Trello's per-token budget (100 requests per 10s).
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "trello",
            Duration::from_millis(150),
        ))
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> TrackerConnections
    for TrelloConnections<Store, Proxy>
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
    async fn get(&self, read: &TrelloRead) -> Result<Vec<Value>, TrackerError> {
        decode(self.0.read(Method::GET, &read.url(), None).await?)
    }

    /// Every page of a `before`-paged read, newest first.
    async fn paged(
        &self,
        read: impl Fn(Option<ObjectId>) -> TrelloRead,
    ) -> Result<Vec<Value>, TrackerError> {
        let mut items = Vec::new();
        let mut before: Option<ObjectId> = None;
        loop {
            let page = self.get(&read(before.clone())).await?;
            let count = page.len();
            // Ids are time-ordered, so the smallest id on the page continues it.
            let oldest = page
                .iter()
                .filter_map(|item| ObjectId::parse(item.get("id")?.as_str()?).ok())
                .min_by(|a, b| a.as_str().cmp(b.as_str()));
            items.extend(page);
            if count < PAGE {
                return Ok(items);
            }
            match oldest {
                Some(oldest) if Some(&oldest) != before.as_ref() => before = Some(oldest),
                _ => return Err(TrackerError::Decode("Trello page made no progress".into())),
            }
        }
    }

    async fn inventory(
        &self,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Inventory, TrackerError> {
        let mut inventory = Inventory::default();
        let mut seen_users = HashSet::new();
        for raw in self.get(&TrelloRead::Boards).await? {
            let Some(board) = decode_or_warn::<Board>(&mut inventory, "Trello board", raw) else {
                continue;
            };
            inventory.groups.push(Group {
                id: board.id.clone(),
                title: board.name.clone(),
                kind: GroupKind::Project,
                parent: None,
                url: board.url.clone(),
                description: board.desc.clone().filter(|desc| !desc.is_empty()),
            });
            progress(inventory.issues.len(), inventory.groups.len());
            self.board(&board, &mut inventory, &mut seen_users).await?;
            progress(inventory.issues.len(), inventory.groups.len());
        }
        Ok(inventory)
    }

    async fn board(
        &self,
        board: &Board,
        inventory: &mut Inventory,
        seen_users: &mut HashSet<ObjectId>,
    ) -> Result<(), TrackerError> {
        let lists: HashMap<ObjectId, String> = self
            .get(&TrelloRead::Lists {
                board: board.id.clone(),
            })
            .await?
            .into_iter()
            .filter_map(|raw| decode_or_warn::<Named>(inventory, "Trello list", raw))
            .map(|list| (list.id, list.name))
            .collect();
        let mut members = HashMap::new();
        for raw in self
            .get(&TrelloRead::Members {
                board: board.id.clone(),
            })
            .await?
        {
            let Some(member) = decode_or_warn::<Member>(inventory, "Trello member", raw) else {
                continue;
            };
            let name = member
                .full_name
                .clone()
                .filter(|name| !name.is_empty())
                .or(member.username.clone())
                .unwrap_or_default();
            if seen_users.insert(member.id.clone()) {
                inventory.users.push(User {
                    id: member.id.clone(),
                    name: name.clone(),
                    email: None,
                });
            }
            members.insert(member.id, name);
        }
        let mut comments: HashMap<ObjectId, Vec<Comment>> = HashMap::new();
        for raw in self
            .paged(|before| TrelloRead::Comments {
                board: board.id.clone(),
                before,
            })
            .await?
        {
            let Some(action) = decode_or_warn::<Action>(inventory, "Trello comment", raw) else {
                continue;
            };
            let Some(card) = action.data.card else {
                continue;
            };
            comments.entry(card.id).or_default().push(Comment {
                id: action.id,
                author: action
                    .member_creator
                    .and_then(|member| member.full_name)
                    .unwrap_or_else(|| "Unknown author".into()),
                body: action.data.text.unwrap_or_default(),
                created_at: action.date,
            });
        }
        let mut seen_cards = HashSet::new();
        for raw in self
            .paged(|before| TrelloRead::Cards {
                board: board.id.clone(),
                before,
            })
            .await?
        {
            let Some(card) = decode_or_warn::<Card>(inventory, "Trello card", raw) else {
                continue;
            };
            if !seen_cards.insert(card.id.clone()) {
                continue;
            }
            let mut card_comments = comments.remove(&card.id).unwrap_or_default();
            // Actions arrive newest first; the body reads oldest first.
            card_comments.reverse();
            inventory
                .issues
                .push(issue(card, board, &lists, &members, card_comments));
        }
        Ok(())
    }
}

fn issue(
    card: Card,
    board: &Board,
    lists: &HashMap<ObjectId, String>,
    members: &HashMap<ObjectId, String>,
    comments: Vec<Comment>,
) -> Issue {
    let list = card
        .id_list
        .as_ref()
        .and_then(|list| lists.get(list))
        .cloned()
        .unwrap_or_else(|| "Open".into());
    let category = if card.due_complete {
        COMPLETED
    } else {
        category_from_name(&list)
    };
    let status = if card.closed {
        format!("{list} (archived)")
    } else {
        list
    };
    let mut description = card.desc.unwrap_or_default();
    for checklist in &card.checklists {
        description.push_str(&format!("\n\n**{}**\n", checklist.name));
        for item in &checklist.check_items {
            let mark = if item.state.as_deref() == Some("complete") {
                "x"
            } else {
                " "
            };
            description.push_str(&format!("\n- [{mark}] {}", item.name));
        }
    }
    let names: Vec<_> = card
        .id_members
        .iter()
        .filter_map(|member| members.get(member).cloned())
        .collect();
    if !names.is_empty() {
        description.push_str(&format!("\n\nMembers: {}", names.join(", ")));
    }
    Issue {
        identifier: card
            .id_short
            .map(|short| format!("#{short}"))
            .unwrap_or_else(|| card.id.as_str().to_string()),
        title: card.name,
        description,
        status,
        status_category: category.to_string(),
        issue_type: None,
        priority: None,
        assignee_email: None,
        due_date: card.due.as_deref().and_then(date_part),
        labels: card
            .labels
            .into_iter()
            .filter_map(|label| label.name.filter(|name| !name.is_empty()).or(label.color))
            .collect(),
        estimate: None,
        parent: None,
        group: Some(board.id.clone()),
        team: None,
        cycle: None,
        url: card
            .url
            .unwrap_or_else(|| format!("https://trello.com/c/{}", card.id.as_str())),
        comments,
        id: card.id,
    }
}
