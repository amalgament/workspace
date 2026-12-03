#[cfg(not(test))]
use cached::proc_macro::cached;

use std::sync::{Arc, LazyLock};

use model::item::UserAccessibleItem;
use single_flight::{DatabaseKey, SingleFlight};
use sqlx::{PgConnection, Pool, Postgres};

type AccessibleItemsKey = (DatabaseKey, String, Option<String>, bool);
type AccessibleItems = Result<Arc<Vec<UserAccessibleItem>>, Arc<sqlx::Error>>;

static RUNNING_LOOKUPS: LazyLock<SingleFlight<AccessibleItemsKey, AccessibleItems>> =
    LazyLock::new(SingleFlight::new);

/// Gets all accessible items for a user by querying entity_access with the user's source IDs
/// (user ID, team memberships, and channel participations), plus what the support full
/// access rule gives a listed staff seat in its own team. Soft-deleted items and grants
/// whose item row no longer exists are excluded.
///
/// Callers that miss the cache at the same time for the same database, user and
/// filters share one run of the queries. A failure reaches all of them as an
/// `Arc<sqlx::Error>`.
pub async fn get_user_accessible_items(
    db: &Pool<Postgres>,
    user_id: &str,
    item_type_filter: Option<String>,
    exclude_owned: bool,
) -> anyhow::Result<Vec<UserAccessibleItem>> {
    let items = shared_accessible_items(db, user_id, item_type_filter, exclude_owned).await?;

    // The caller's own copy is made here, after the cache lock is released.
    Ok(Arc::unwrap_or_clone(items))
}

/// The list every caller of one lookup shares. The cache keeps it behind a
/// pointer because it has one lock for all users, and a hit or a store that
/// copied the list would hold that lock for the length of the list.
///
/// The span keeps the public function's name and, sitting above the cache,
/// is opened only when the cache misses.
#[tracing::instrument(
    name = "get_user_accessible_items",
    skip(db),
    err,
    fields(coalesced = tracing::field::Empty)
)]
#[cfg_attr(
    not(test),
    cached(
        time = 10,
        result = true,
        key = "String",
        convert = r#"{ format!("{}-{}-{}", user_id, item_type_filter.as_deref().unwrap_or("all"), exclude_owned) }"#
    )
)]
async fn shared_accessible_items(
    db: &Pool<Postgres>,
    user_id: &str,
    item_type_filter: Option<String>,
    exclude_owned: bool,
) -> anyhow::Result<Arc<Vec<UserAccessibleItem>>> {
    let key = (
        DatabaseKey::of(db),
        user_id.to_string(),
        item_type_filter.clone(),
        exclude_owned,
    );
    let lookup = || {
        let db = db.clone();
        let user_id = user_id.to_string();
        let item_type_filter = item_type_filter.clone();

        async move {
            query_accessible_items(&db, &user_id, item_type_filter.as_deref(), exclude_owned)
                .await
                .map(Arc::new)
                .map_err(Arc::new)
        }
    };

    // Boxed so the lookup adds one pointer, not its whole state machine, to
    // the future of every caller up the stack: services near rustc's layout
    // depth limit stop compiling otherwise.
    Ok(Box::pin(RUNNING_LOOKUPS.run(key, lookup)).await?)
}

async fn query_accessible_items(
    db: &Pool<Postgres>,
    user_id: &str,
    item_type_filter: Option<&str>,
    exclude_owned: bool,
) -> sqlx::Result<Vec<UserAccessibleItem>> {
    let kinds: &[&str] = match item_type_filter {
        Some("document") => &["document"],
        Some("chat") => &["chat"],
        Some("project") => &["project"],
        Some(_) => return Ok(vec![]),
        None => &["document", "chat", "project"],
    };
    // Chats are never searched under the support full access rule: an AI
    // chat is its person's private conversation.
    let support_kinds: Vec<&str> = kinds
        .iter()
        .copied()
        .filter(|kind| *kind != "chat")
        .collect();
    record_support_search(db, user_id, &support_kinds).await?;
    let source_ids = user_source_ids(db, user_id).await?;
    let mut items = Vec::new();
    for kind in kinds {
        items.extend(match *kind {
            "document" => accessible_documents(db, user_id, &source_ids, exclude_owned).await?,
            "chat" => accessible_chats(db, user_id, &source_ids, exclude_owned).await?,
            _ => accessible_projects(db, user_id, &source_ids, exclude_owned).await?,
        });
    }
    add_support_full_access_items(db, user_id, &support_kinds, exclude_owned, &mut items).await?;
    Ok(items)
}

/// These ids are what search filters by, so a support seat fetching them
/// under the support full access rule is put on record first: one audit row
/// per seat, kind and hour. Nothing is written for anyone else, and a seat
/// whose record cannot be written gets an error instead of the ids.
async fn record_support_search(
    db: &Pool<Postgres>,
    user_id: &str,
    kinds: &[&str],
) -> sqlx::Result<()> {
    for kind in kinds {
        let is_seat_with_access = sqlx::query_scalar!(
            r#"SELECT support_full_access_record($1, $2, NULL, 'search') AS "recorded!""#,
            user_id,
            *kind,
        )
        .fetch_one(db)
        .await?;
        if !is_seat_with_access {
            break;
        }
    }
    Ok(())
}

/// Adds what the support full access rule gives a listed staff seat in its
/// own team: the rule's entities of each kind that are not deleted, minus
/// the caller's own when `exclude_owned`. The rule is SQL
/// (`support_full_access_entities`) and returns nothing for anyone else.
/// Kept apart from the grant queries so their plans stay as measured.
async fn add_support_full_access_items(
    db: &Pool<Postgres>,
    user_id: &str,
    kinds: &[&str],
    exclude_owned: bool,
    items: &mut Vec<UserAccessibleItem>,
) -> sqlx::Result<()> {
    for kind in kinds {
        let ids = match *kind {
            "document" => {
                sqlx::query_scalar!(
                    r#"
                    SELECT d.id
                    FROM support_full_access_entities($1, 'document') AS covered(id)
                    JOIN "Document" d ON d.id = covered.id::text
                    WHERE d."deletedAt" IS NULL
                        AND (NOT $2 OR d.owner != $1)
                    "#,
                    user_id,
                    exclude_owned
                )
                .fetch_all(db)
                .await?
            }
            _ => {
                sqlx::query_scalar!(
                    r#"
                    SELECT p.id
                    FROM support_full_access_entities($1, 'project') AS covered(id)
                    JOIN "Project" p ON p.id = covered.id::text
                    WHERE p."deletedAt" IS NULL
                        AND (NOT $2 OR p."userId" != $1)
                    "#,
                    user_id,
                    exclude_owned
                )
                .fetch_all(db)
                .await?
            }
        };
        if ids.is_empty() {
            continue;
        }
        // The seat may already hold a grant on some of these.
        let held: std::collections::HashSet<String> = items
            .iter()
            .filter(|item| item.item_type == *kind)
            .map(|item| item.item_id.clone())
            .collect();
        items.extend(
            ids.into_iter()
                .filter(|item_id| !held.contains(item_id))
                .map(|item_id| UserAccessibleItem {
                    item_id,
                    item_type: (*kind).to_string(),
                }),
        );
    }
    Ok(())
}

fn to_items(ids: Vec<String>, item_type: &str) -> Vec<UserAccessibleItem> {
    ids.into_iter()
        .map(|item_id| UserAccessibleItem {
            item_id,
            item_type: item_type.to_string(),
        })
        .collect()
}

/// The user's active channels, team, and the user id itself: every
/// `entity_access.source_id` that grants them access.
///
/// The per-type queries bind these as a constant `source_id = ANY($2)` rather
/// than joining the same union as a CTE. Postgres costs a CTE join at the
/// average source's grant count, so it planned users holding hundreds of
/// thousands of grants with one item-table probe per grant; a constant array
/// is estimated from `entity_access.source_id` statistics, which picks a hash
/// join for them. The per-type queries run as unnamed statements because a
/// cached prepared statement switches every user to one generic plan after
/// five calls.
///
/// Those statistics list only the largest sources and give every other one
/// the table's average, which `accessible_documents` corrects for.
async fn user_source_ids(db: &Pool<Postgres>, user_id: &str) -> sqlx::Result<Vec<String>> {
    let source_ids = sqlx::query_scalar!(
        r#"
        SELECT cp.channel_id::text FROM comms_channel_participants cp
            WHERE cp.user_id = $1 AND cp.left_at IS NULL
        UNION ALL
        SELECT t.team_id::text FROM team_user t
            WHERE t.user_id = $1
        UNION ALL
        SELECT $1
        "#,
        user_id
    )
    .fetch_all(db)
    .await?;

    Ok(source_ids.into_iter().flatten().collect())
}

/// Callers holding at most this many document grants get their documents
/// looked up one granted id at a time: about a third of a second of lookups
/// at the limit when the pages are cached. Above it, one scan of the live
/// documents can be cheaper than that many random reads, so the planner
/// chooses. The limit sits above what callers with hundreds of sources hold,
/// the callers the planner's estimate is most wrong for.
const DOCUMENT_GRANTS_LOOKED_UP_BY_ID: i64 = 50_000;

/// The planner cannot be left to choose for every caller. It estimates each
/// source it has no statistics for at the table's average grant count, so a
/// caller with a few hundred sources (every direct message is one) looks like
/// a holder of hundreds of thousands of grants and gets a hash join over a scan
/// of every live document: seconds of work that grows with the table, for a
/// caller holding a few thousand grants. Counting the grants first, up to the
/// limit, replaces that estimate with a fact.
#[tracing::instrument(
    skip_all,
    err,
    fields(looked_up_by_grant = tracing::field::Empty)
)]
async fn accessible_documents(
    db: &Pool<Postgres>,
    user_id: &str,
    source_ids: &[String],
    exclude_owned: bool,
) -> sqlx::Result<Vec<UserAccessibleItem>> {
    // One connection for the count and the lookup: a second checkout would
    // double this lookup's share of the pool.
    let mut connection = db.acquire().await?;

    let grants_counted = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM (
            SELECT 1
            FROM entity_access ea
            WHERE ea.source_id = ANY($1)
                AND ea.entity_type = 'document'
            LIMIT $2
        ) held
        "#,
        source_ids,
        DOCUMENT_GRANTS_LOOKED_UP_BY_ID + 1
    )
    .persistent(false)
    .fetch_one(&mut *connection)
    .await?;
    let looked_up_by_grant = grants_counted <= DOCUMENT_GRANTS_LOOKED_UP_BY_ID;
    tracing::Span::current().record("looked_up_by_grant", looked_up_by_grant);

    let ids = if looked_up_by_grant {
        sqlx::query_file_scalar!(
            "src/item_access/get_accessible_items/documents_by_grant.sql",
            user_id,
            source_ids,
            exclude_owned
        )
        .persistent(false)
        .fetch_all(&mut *connection)
        .await?
    } else {
        documents_by_planner_choice(&mut connection, user_id, source_ids, exclude_owned).await?
    };

    Ok(to_items(ids, "document"))
}

async fn documents_by_planner_choice(
    connection: &mut PgConnection,
    user_id: &str,
    source_ids: &[String],
    exclude_owned: bool,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT d.id
        FROM "Document" d
        WHERE d.id IN (
                SELECT ea.entity_id::text
                FROM entity_access ea
                WHERE ea.source_id = ANY($2)
                    AND ea.entity_type = 'document'
            )
            AND d."deletedAt" IS NULL
            AND (NOT $3 OR d.owner != $1)
        "#,
        user_id,
        source_ids,
        exclude_owned
    )
    .persistent(false)
    .fetch_all(connection)
    .await
}

async fn accessible_chats(
    db: &Pool<Postgres>,
    user_id: &str,
    source_ids: &[String],
    exclude_owned: bool,
) -> sqlx::Result<Vec<UserAccessibleItem>> {
    let ids = sqlx::query_scalar!(
        r#"
        SELECT c.id
        FROM "Chat" c
        WHERE c.id IN (
                SELECT ea.entity_id::text
                FROM entity_access ea
                WHERE ea.source_id = ANY($2)
                    AND ea.entity_type = 'chat'
            )
            AND c."deletedAt" IS NULL
            AND (NOT $3 OR c."userId" != $1)
        "#,
        user_id,
        source_ids,
        exclude_owned
    )
    .persistent(false)
    .fetch_all(db)
    .await?;

    Ok(to_items(ids, "chat"))
}

async fn accessible_projects(
    db: &Pool<Postgres>,
    user_id: &str,
    source_ids: &[String],
    exclude_owned: bool,
) -> sqlx::Result<Vec<UserAccessibleItem>> {
    let ids = sqlx::query_scalar!(
        r#"
        SELECT p.id
        FROM "Project" p
        WHERE p.id IN (
                SELECT ea.entity_id::text
                FROM entity_access ea
                WHERE ea.source_id = ANY($2)
                    AND ea.entity_type = 'project'
            )
            AND p."deletedAt" IS NULL
            AND (NOT $3 OR p."userId" != $1)
        "#,
        user_id,
        source_ids,
        exclude_owned
    )
    .persistent(false)
    .fetch_all(db)
    .await?;

    Ok(to_items(ids, "project"))
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // Search filters by these ids, so a listed staff seat must get its
    // team's private items here and nobody else's.
    #[sqlx::test(fixtures(
        path = "../../../entity_access/fixtures",
        scripts("support_full_access")
    ))]
    async fn support_full_access_adds_the_teams_private_items(
        pool: Pool<Postgres>,
    ) -> anyhow::Result<()> {
        let ids = |items: Vec<UserAccessibleItem>| {
            items
                .into_iter()
                .map(|item| (item.item_type, item.item_id))
                .collect::<HashSet<_>>()
        };
        let team_a_private: HashSet<(String, String)> = [
            ("document", "a5000000-0000-0000-0000-0000000000d1"),
            ("document", "a5000000-0000-0000-0000-0000000000d6"),
            ("project", "a5000000-0000-0000-0000-0000000000e1"),
        ]
        .into_iter()
        .map(|(kind, id)| (kind.to_string(), id.to_string()))
        .collect();

        let listed_seat =
            get_user_accessible_items(&pool, "macro|sfa-seat-a@example.com", None, false).await?;
        // A member's private AI chat is never among them.
        assert_eq!(ids(listed_seat), team_a_private);

        let unlisted_seat =
            get_user_accessible_items(&pool, "macro|sfa-unlisted-a@example.com", None, false)
                .await?;
        // What the team itself owns reaches every member, seat or not.
        let team_owned: HashSet<(String, String)> = [(
            "document".to_string(),
            "a5000000-0000-0000-0000-0000000000d6".to_string(),
        )]
        .into_iter()
        .collect();
        assert_eq!(ids(unlisted_seat), team_owned);

        let member =
            get_user_accessible_items(&pool, "macro|sfa-bob@example.com", None, false).await?;
        assert_eq!(
            ids(member),
            [
                ("document", "a5000000-0000-0000-0000-0000000000d6"),
                ("chat", "a5000000-0000-0000-0000-0000000000c1"),
                ("project", "a5000000-0000-0000-0000-0000000000e1"),
            ]
            .into_iter()
            .map(|(kind, id)| (kind.to_string(), id.to_string()))
            .collect()
        );

        // Each kind the listed seat fetched is on record once; nobody else's
        // fetch is.
        let searches = sqlx::query!(
            r#"SELECT macro_user_id, entity_type, entity_id, action
               FROM amalgament_support_access_audit ORDER BY entity_type"#
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            searches
                .iter()
                .map(|row| (row.macro_user_id.as_str(), row.entity_type.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("macro|sfa-seat-a@example.com", "document"),
                ("macro|sfa-seat-a@example.com", "project"),
            ]
        );
        for row in &searches {
            assert_eq!(row.action, "search");
            assert_eq!(
                row.entity_id.to_string(),
                "a5000000-0000-0000-0000-00000000000a"
            );
        }

        sqlx::query!(
            "UPDATE team SET support_full_access = FALSE
             WHERE id = 'a5000000-0000-0000-0000-00000000000a'"
        )
        .execute(&pool)
        .await?;
        let switched_off =
            get_user_accessible_items(&pool, "macro|sfa-seat-a@example.com", None, false).await?;
        assert_eq!(ids(switched_off), team_owned);
        Ok(())
    }

    // testing correct items get returned for items that user has explicit permission for
    #[sqlx::test(fixtures(path = "../../fixtures", scripts("get_user_accessible_items_explicit")))]
    async fn test_accessible_items_explicit(pool: Pool<Postgres>) -> anyhow::Result<()> {
        let user_id = "user-1";

        // --- Core Function: include_owned ---
        {
            let items = get_user_accessible_items(&pool, user_id, None, false).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "a0000000-0000-0000-0000-0000000e0001",
                "a0000000-0000-0000-0000-0000000e0002",
                "a0000000-0000-0000-0000-0000000e0003",
                "a0000000-0000-0000-0000-0000000e0004",
                "a0000000-0000-0000-0000-0000000e0005",
                "a0000000-0000-0000-0000-0000000e0006",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (include owned) failed"
            );
        }

        // --- Core Function: exclude_owned ---
        {
            let items = get_user_accessible_items(&pool, user_id, None, true).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "a0000000-0000-0000-0000-0000000e0004",
                "a0000000-0000-0000-0000-0000000e0005",
                "a0000000-0000-0000-0000-0000000e0006",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (exclude owned) failed"
            );
        }

        // --- Documents Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), false)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "a0000000-0000-0000-0000-0000000e0003",
                "a0000000-0000-0000-0000-0000000e0006",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Documents wrapper (include owned) failed"
            );
        }

        // --- Documents Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), true)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["a0000000-0000-0000-0000-0000000e0006"],
                "Documents wrapper (exclude owned) failed"
            );
        }

        // --- Chats Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), false).await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "a0000000-0000-0000-0000-0000000e0002",
                "a0000000-0000-0000-0000-0000000e0005",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(id_set, expected_ids, "Chats wrapper (include owned) failed");
        }

        // --- Chats Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), true).await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["a0000000-0000-0000-0000-0000000e0005"],
                "Chats wrapper (exclude owned) failed"
            );
        }

        // --- Projects Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), false)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "a0000000-0000-0000-0000-0000000e0001",
                "a0000000-0000-0000-0000-0000000e0004",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Projects wrapper (include owned) failed"
            );
        }

        // --- Projects Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), true)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["a0000000-0000-0000-0000-0000000e0004"],
                "Projects wrapper (exclude owned) failed"
            );
        }

        Ok(())
    }
    #[sqlx::test(fixtures(path = "../../fixtures", scripts("get_user_accessible_items_implicit")))]
    async fn test_accessible_items_hierarchical(pool: Pool<Postgres>) -> anyhow::Result<()> {
        let user_id = "user-1"; // This user has implicit access to items owned by user-2

        // --- Core Function: include_owned ---
        // Since user-1 owns nothing, this should return all 4 accessible items.
        {
            let items = get_user_accessible_items(&pool, user_id, None, false).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "b0000000-0000-0000-0000-0000000e0001",
                "b0000000-0000-0000-0000-0000000e0002",
                "b0000000-0000-0000-0000-0000000e0003",
                "b0000000-0000-0000-0000-0000000e0004",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (include owned) failed on hierarchical permissions"
            );
        }

        // --- Core Function: exclude_owned ---
        // Since user-1 owns nothing, excluding their items should have no effect.
        {
            let items = get_user_accessible_items(&pool, user_id, None, true).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "b0000000-0000-0000-0000-0000000e0001",
                "b0000000-0000-0000-0000-0000000e0002",
                "b0000000-0000-0000-0000-0000000e0003",
                "b0000000-0000-0000-0000-0000000e0004",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (exclude owned) should not change the result when the user owns nothing"
            );
        }

        // --- Documents Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), false)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["b0000000-0000-0000-0000-0000000e0004"],
                "Documents wrapper (include owned) failed on hierarchical"
            );
        }

        // --- Documents Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), true)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["b0000000-0000-0000-0000-0000000e0004"],
                "Documents wrapper (exclude owned) failed on hierarchical"
            );
        }

        // --- Chats Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), false).await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["b0000000-0000-0000-0000-0000000e0003"],
                "Chats wrapper (include owned) failed on hierarchical"
            );
        }

        // --- Chats Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), true).await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["b0000000-0000-0000-0000-0000000e0003"],
                "Chats wrapper (exclude owned) failed on hierarchical"
            );
        }

        // --- Projects Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), false)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "b0000000-0000-0000-0000-0000000e0001",
                "b0000000-0000-0000-0000-0000000e0002",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Projects wrapper (include owned) failed on hierarchical"
            );
        }

        // --- Projects Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), true)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "b0000000-0000-0000-0000-0000000e0001",
                "b0000000-0000-0000-0000-0000000e0002",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Projects wrapper (exclude owned) failed on hierarchical"
            );
        }

        Ok(())
    }

    #[sqlx::test(fixtures(path = "../../fixtures", scripts("get_user_accessible_items_nested")))]
    async fn test_accessible_items_deep_hierarchy(pool: Pool<Postgres>) -> anyhow::Result<()> {
        let user_id = "user-1"; // This user has implicit access via the top-level project

        // --- Core Function: include_owned ---
        // Should discover all 5 items in the hierarchy (3 projects, 1 chat, 1 document).
        {
            let items = get_user_accessible_items(&pool, user_id, None, false).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "c0000000-0000-0000-0000-0000000e0001",
                "c0000000-0000-0000-0000-0000000e0002",
                "c0000000-0000-0000-0000-0000000e0003",
                "c0000000-0000-0000-0000-0000000e0004",
                "c0000000-0000-0000-0000-0000000e0005",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (include owned) failed on deep hierarchy"
            );
        }

        // --- Core Function: exclude_owned ---
        // Since user-1 owns none of the items, the result should be identical.
        {
            let items = get_user_accessible_items(&pool, user_id, None, true).await?;
            let item_ids: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "c0000000-0000-0000-0000-0000000e0001",
                "c0000000-0000-0000-0000-0000000e0002",
                "c0000000-0000-0000-0000-0000000e0003",
                "c0000000-0000-0000-0000-0000000e0004",
                "c0000000-0000-0000-0000-0000000e0005",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                item_ids, expected_ids,
                "Core function (exclude owned) failed on deep hierarchy"
            );
        }

        // --- Documents Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), false)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["c0000000-0000-0000-0000-0000000e0005"],
                "Documents wrapper (include owned) failed on deep hierarchy"
            );
        }

        // --- Documents Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), true)
                    .await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["c0000000-0000-0000-0000-0000000e0005"],
                "Documents wrapper (exclude owned) failed on deep hierarchy"
            );
        }

        // --- Chats Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), false).await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["c0000000-0000-0000-0000-0000000e0004"],
                "Chats wrapper (include owned) failed on deep hierarchy"
            );
        }

        // --- Chats Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), true).await?;
            let ids: Vec<String> = items.into_iter().map(|item| item.item_id).collect();
            assert_eq!(
                ids,
                vec!["c0000000-0000-0000-0000-0000000e0004"],
                "Chats wrapper (exclude owned) failed on deep hierarchy"
            );
        }

        // --- Projects Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), false)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "c0000000-0000-0000-0000-0000000e0001",
                "c0000000-0000-0000-0000-0000000e0002",
                "c0000000-0000-0000-0000-0000000e0003",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Projects wrapper (include owned) failed on deep hierarchy"
            );
        }

        // --- Projects Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), true)
                    .await?;
            let id_set: HashSet<String> = items.into_iter().map(|item| item.item_id).collect();
            let expected_ids: HashSet<String> = [
                "c0000000-0000-0000-0000-0000000e0001",
                "c0000000-0000-0000-0000-0000000e0002",
                "c0000000-0000-0000-0000-0000000e0003",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            assert_eq!(
                id_set, expected_ids,
                "Projects wrapper (exclude owned) failed on deep hierarchy"
            );
        }

        Ok(())
    }

    // ensure a user doesn't get access to items they shouldn't.
    #[sqlx::test(fixtures(
        path = "../../fixtures",
        scripts("get_user_accessible_items_unaccessible")
    ))]
    async fn test_accessible_items_isolation(pool: Pool<Postgres>) -> anyhow::Result<()> {
        let user_id = "user-3"; // This user has no permissions to any items in the fixture.

        // --- Core Function: include_owned ---
        {
            let items = get_user_accessible_items(&pool, user_id, None, false).await?;
            assert!(
                items.is_empty(),
                "Core (include owned) should return no items for an isolated user"
            );
        }

        // --- Core Function: exclude_owned ---
        {
            let items = get_user_accessible_items(&pool, user_id, None, true).await?;
            assert!(
                items.is_empty(),
                "Core (exclude owned) should return no items for an isolated user"
            );
        }

        // --- Documents Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), false)
                    .await?;
            assert!(
                items.is_empty(),
                "Documents (include owned) should be empty for an isolated user"
            );
        }

        // --- Documents Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("document".to_string()), true)
                    .await?;
            assert!(
                items.is_empty(),
                "Documents (exclude owned) should be empty for an isolated user"
            );
        }

        // --- Chats Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), false).await?;
            assert!(
                items.is_empty(),
                "Chats (include owned) should be empty for an isolated user"
            );
        }

        // --- Chats Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("chat".to_string()), true).await?;
            assert!(
                items.is_empty(),
                "Chats (exclude owned) should be empty for an isolated user"
            );
        }

        // --- Projects Wrapper: include_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), false)
                    .await?;
            assert!(
                items.is_empty(),
                "Projects (include owned) should be empty for an isolated user"
            );
        }

        // --- Projects Wrapper: exclude_owned ---
        {
            let items =
                get_user_accessible_items(&pool, user_id, Some("project".to_string()), true)
                    .await?;
            assert!(
                items.is_empty(),
                "Projects (exclude owned) should be empty for an isolated user"
            );
        }

        Ok(())
    }
}
