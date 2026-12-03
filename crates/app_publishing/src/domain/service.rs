//! The publishing service: what an owner publishes, and every visitor call
//! judged against it.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;

use chrono::Duration;
use customer_domains::domain::models::Hostname;
use customer_domains::domain::ports::TeamHosts;
use entity_access::domain::models::{EntityAccessReceipt, OwnerAccessLevel};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use workspace_apps::domain::actions::action_cells;
use workspace_apps::domain::models::{App, AppDataError, AppVersion, AppViewer, MAX_APP_CELLS};
use workspace_apps::domain::pages::is_page_path;
use workspace_apps::domain::service::image_host_allowed;
use workspace_query::QueryResult;

use super::models::{
    CODE_MINUTES, LINK_PATH, Limit, MAX_CODE_TRIES, MAX_EMAIL_CHARS, Principal, Publication,
    PublicationView, PublishApp, PublishedPage, PublishingError, SLUG_ALPHABET, SLUG_LEN, SitePage,
    StoredVisitor, VISITOR_HOURS, VersionAuthor, VisitorContext, VisitorInput, VisitorRow,
    VisitorSession,
    internal,
};
use super::policy::{
    AiAccess, Audience, InsertGrant, PublishRequest, VisitorCall, authorize, policy_for,
};
use super::ports::{
    Clock, CodeMailer, PrincipalData, PublicationRepo, PublishableApps, PublishingService,
    Randomness, VisitorLimits,
};
use super::visitor_actions::{visitor_action, visitor_action_names};
use super::visitor_reach::visitor_gaps;

/// Digits in a sign-in code.
const CODE_DIGITS: usize = 6;
/// Bytes of a visitor token, before hex.
const TOKEN_BYTES: usize = 32;

/// How this server publishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishingConfig {
    /// Whether publishing is on. Off, owners can't publish and every link
    /// answers "not published".
    pub enabled: bool,
}

/// The adapters the service runs on.
pub struct PublishingDeps<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts> {
    /// Publication storage.
    pub repo: Repo,
    /// The business hostnames links and visits use.
    pub hosts: Hosts,
    /// The apps.
    pub apps: Apps,
    /// The data principals reach.
    pub data: Data,
    /// Visitor call counters.
    pub limits: Limits,
    /// Sign-in code email.
    pub mailer: Mailer,
    /// Randomness.
    pub rng: Rng,
    /// The clock.
    pub clock: Time,
}

/// [`PublishingService`] over its ports.
pub struct Publishing<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts> {
    deps: PublishingDeps<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>,
    config: PublishingConfig,
}

impl<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>
    Publishing<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>
{
    /// The service over these adapters.
    pub fn new(
        deps: PublishingDeps<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>,
        config: PublishingConfig,
    ) -> Self {
        Self { deps, config }
    }
}

/// The app an owner receipt names. The receipt's type already proves owner
/// access; a caller with no person behind it (a bot, an internal call) may
/// not publish.
fn owned_app(receipt: &EntityAccessReceipt<OwnerAccessLevel>) -> Result<Uuid, PublishingError> {
    receipt.acting_user_id().ok_or(PublishingError::Forbidden)?;
    receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| PublishingError::NotFound)
}

fn sha256(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

fn code_hash(publication_id: Uuid, email: &str, code: &str) -> Vec<u8> {
    sha256(&[
        b"app-publication-code",
        publication_id.as_bytes(),
        email.as_bytes(),
        code.as_bytes(),
    ])
}

fn token_hash(token: &str) -> Vec<u8> {
    sha256(&[b"app-publication-visitor", token.as_bytes()])
}

/// Whether `slug` could be a link name; anything else is never looked up.
pub fn is_slug(slug: &str) -> bool {
    slug.len() == SLUG_LEN && slug.bytes().all(|byte| SLUG_ALPHABET.contains(&byte))
}

fn is_token(token: &str) -> bool {
    token.len() == TOKEN_BYTES * 2 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_code(code: &str) -> bool {
    code.len() == CODE_DIGITS && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// An address as stored and compared: trimmed and lowercased.
pub fn normal_email(email: &str) -> Result<String, PublishingError> {
    let email = email.trim().to_lowercase();
    if email.len() > MAX_EMAIL_CHARS || !email_validator::is_valid_email(&email) {
        return Err(PublishingError::Invalid(
            "that is not an email address".to_owned(),
        ));
    }
    Ok(email)
}

/// Published apps are public only (owner decision 2026-11-21): a new or
/// republished publication is open to anyone with the link and takes no
/// invites. Invite publications stored before then keep loading and keep
/// their sign-in until the owner republishes or unpublishes them.
fn public_only(audience: Audience, invites: &[String]) -> Result<(), PublishingError> {
    match audience {
        Audience::Invite => Err(PublishingError::Invalid(
            "invite-only publishing is not offered; a published app is open to anyone with the \
             link"
                .to_owned(),
        )),
        Audience::Public if invites.is_empty() => Ok(()),
        Audience::Public => Err(PublishingError::Invalid(
            "a public app is open to anyone with the link, so it takes no invites".to_owned(),
        )),
    }
}

/// Column ids in one spelling, so a grant and a row compare exactly.
fn normal_inserts(inserts: Vec<InsertGrant>) -> Result<Vec<InsertGrant>, PublishingError> {
    inserts
        .into_iter()
        .map(|grant| {
            let columns = grant
                .columns
                .iter()
                .map(|column| {
                    column
                        .trim()
                        .parse::<Uuid>()
                        .map(|id| id.to_string())
                        .map_err(|_| {
                            PublishingError::Invalid(format!("{column:?} is not a column id"))
                        })
                })
                .collect::<Result<BTreeSet<_>, _>>()?;
            Ok(InsertGrant { columns, ..grant })
        })
        .collect()
}

fn data_error(error: AppDataError) -> PublishingError {
    match error {
        AppDataError::Refused(message) => PublishingError::Data(message),
        AppDataError::Internal(report) => PublishingError::Internal(report),
    }
}

impl<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>
    Publishing<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>
where
    Repo: PublicationRepo,
    Apps: PublishableApps,
    Data: PrincipalData,
    Limits: VisitorLimits,
    Mailer: CodeMailer,
    Rng: Randomness,
    Time: Clock,
    Hosts: TeamHosts,
{
    async fn primary(&self, team_id: Option<Uuid>) -> Result<Option<Hostname>, PublishingError> {
        match team_id {
            None => Ok(None),
            Some(team) => self.deps.hosts.primary_host(team).await.map_err(internal),
        }
    }

    /// The owner's view of `publication`, with the gaps between its pinned
    /// code and what visitors are given. A pinned version that is gone reads
    /// as having none.
    async fn view(
        &self,
        publication: Publication,
        changed_by: Vec<VersionAuthor>,
    ) -> Result<PublicationView, PublishingError> {
        let visitor_gaps = self
            .deps
            .apps
            .version(publication.app_id, publication.version)
            .await
            .map_err(PublishingError::Internal)?
            .map(|version| {
                visitor_gaps(
                    &version.source.js,
                    &version.queries,
                    &version.manifest.actions,
                    &publication.policy,
                )
            })
            .unwrap_or_default();
        let url = self
            .primary(publication.team_id)
            .await?
            .map(|host| match publication.home {
                true => format!("https://{host}/"),
                false => format!("https://{host}{LINK_PATH}{}", publication.slug),
            })
            .unwrap_or_default();
        Ok(PublicationView {
            url,
            slug: publication.slug,
            version: publication.version,
            audience: publication.policy.audience,
            queries: publication.policy.queries,
            inserts: publication.policy.inserts,
            invites: publication.invites,
            home: publication.home,
            indexed: publication.indexed,
            visitor_gaps,
            changed_by,
            published_at: publication.published_at,
        })
    }

    /// The versions after `after` (every one when `None`) through `through`
    /// that someone other than the app's owner saved, oldest first, with
    /// their names.
    async fn changed_by(
        &self,
        app: &App,
        after: Option<i32>,
        through: i32,
    ) -> Result<Vec<VersionAuthor>, PublishingError> {
        let after = after.unwrap_or(0);
        let mut others: Vec<(i32, String)> = self
            .deps
            .apps
            .versions(app.id)
            .await
            .map_err(PublishingError::Internal)?
            .into_iter()
            .filter(|version| {
                version.version > after
                    && version.version <= through
                    && version.created_by != app.user_id.as_ref()
            })
            .map(|version| (version.version, version.created_by))
            .collect();
        if others.is_empty() {
            return Ok(Vec::new());
        }
        others.sort_by_key(|(version, _)| *version);

        let mut authors: Vec<String> = others.iter().map(|(_, author)| author.clone()).collect();
        authors.sort();
        authors.dedup();
        let names = self.deps.repo.names(&authors).await.map_err(internal)?;

        Ok(others
            .into_iter()
            .map(|(version, author)| VersionAuthor {
                version,
                name: names.get(&author).cloned(),
            })
            .collect())
    }

    fn new_slug(&self) -> String {
        self.deps
            .rng
            .bytes(SLUG_LEN)
            .into_iter()
            // 256 is a multiple of 32, so every letter is equally likely.
            .map(|byte| char::from(SLUG_ALPHABET[usize::from(byte) % SLUG_ALPHABET.len()]))
            .collect()
    }

    fn new_code(&self) -> String {
        let bytes = self.deps.rng.bytes(8);
        let mut number = 0_u64;
        for byte in bytes {
            number = (number << 8) | u64::from(byte);
        }
        format!("{:0width$}", number % 1_000_000, width = CODE_DIGITS)
    }

    async fn admit(&self, checks: &[(Limit, String)]) -> Result<(), PublishingError> {
        for (limit, key) in checks {
            if !self
                .deps
                .limits
                .admit(*limit, key)
                .await
                .map_err(PublishingError::Internal)?
            {
                return Err(PublishingError::SlowDown);
            }
        }
        Ok(())
    }

    /// The live publication at a link on one of its business's live
    /// hostnames, before any sign-in check. A link opened on another
    /// business's hostname reads as not published.
    async fn at(&self, slug: &str, host: &str) -> Result<Publication, PublishingError> {
        if !self.config.enabled || !is_slug(slug) {
            return Err(PublishingError::NotPublished);
        }
        let host = Hostname::parse(host).ok_or(PublishingError::NotPublished)?;
        let publication = self
            .deps
            .repo
            .by_slug(slug)
            .await
            .map_err(internal)?
            .ok_or(PublishingError::NotPublished)?;
        let team = publication.team_id.ok_or(PublishingError::NotPublished)?;
        if !self
            .deps
            .hosts
            .serves(team, &host)
            .await
            .map_err(internal)?
        {
            return Err(PublishingError::NotPublished);
        }
        Ok(publication)
    }

    /// The live publication at a link, once the visitor may open it.
    async fn open(
        &self,
        slug: &str,
        context: &VisitorContext,
    ) -> Result<Publication, PublishingError> {
        let publication = self.at(slug, &context.host).await?;
        if publication.policy.audience == Audience::Invite {
            let token = context
                .visitor
                .as_deref()
                .filter(|token| is_token(token))
                .ok_or(PublishingError::SignIn)?;
            let now = self.deps.clock.now();
            self.deps
                .repo
                .visitor(&token_hash(token))
                .await
                .map_err(internal)?
                .filter(|visitor| {
                    visitor.publication_id == publication.id
                        && visitor.expires_at > now
                        && publication.invites.contains(&visitor.email)
                })
                .ok_or(PublishingError::SignIn)?;
        }
        Ok(publication)
    }

    async fn pinned(&self, publication: &Publication) -> Result<AppVersion, PublishingError> {
        self.deps
            .apps
            .version(publication.app_id, publication.version)
            .await
            .map_err(PublishingError::Internal)?
            .ok_or(PublishingError::NotPublished)
    }

    /// Add a visitor's row to `publication`: the check, the cell count, the
    /// grant and the limits, then the write. `add_row` and `run_action`
    /// both end here, so an action never writes more than `addRow` may.
    async fn add_visitor_row(
        &self,
        publication: &Publication,
        context: &VisitorContext,
        row: VisitorRow,
    ) -> Result<Option<Uuid>, PublishingError> {
        if !row.turnstile {
            return Err(PublishingError::Invalid(
                "finish the check before sending".to_owned(),
            ));
        }
        if row.cells.is_empty() || row.cells.len() > MAX_APP_CELLS {
            return Err(PublishingError::Invalid(format!(
                "a row holds 1 to {MAX_APP_CELLS} cells"
            )));
        }
        let columns = row
            .cells
            .iter()
            .map(|cell| cell.column.as_uuid().to_string())
            .collect();
        authorize(
            &publication.policy,
            &VisitorCall::AddRow {
                database_id: row.database_id,
                table_id: row.table_id,
                columns,
            },
        )?;
        self.admit(&[
            (Limit::RowsPerIp, context.ip.clone()),
            (Limit::RowsPerPublication, publication.id.to_string()),
            (Limit::RowsPerPublicationDaily, publication.id.to_string()),
        ])
        .await?;
        self.deps
            .data
            .add_row(
                &Principal::of(publication),
                row.database_id,
                row.table_id,
                row.cells,
            )
            .await
            .map_err(data_error)
    }

    async fn sign_in_publication(
        &self,
        slug: &str,
        context: &VisitorContext,
    ) -> Result<Publication, PublishingError> {
        let publication = self.at(slug, &context.host).await?;
        if publication.policy.audience != Audience::Invite {
            return Err(PublishingError::Invalid(
                "this app is open to anyone with the link".to_owned(),
            ));
        }
        Ok(publication)
    }
}

impl<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts> PublishingService
    for Publishing<Repo, Apps, Data, Limits, Mailer, Rng, Time, Hosts>
where
    Repo: PublicationRepo,
    Apps: PublishableApps,
    Data: PrincipalData,
    Limits: VisitorLimits,
    Mailer: CodeMailer,
    Rng: Randomness,
    Time: Clock,
    Hosts: TeamHosts,
{
    #[tracing::instrument(name = "app_publishing.publish", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn publish(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        request: PublishApp,
    ) -> Result<PublicationView, PublishingError> {
        if !self.config.enabled {
            return Err(PublishingError::Disabled);
        }
        let app_id = owned_app(&receipt)?;
        let app = self
            .deps
            .apps
            .app(app_id)
            .await
            .map_err(PublishingError::Internal)?
            .ok_or(PublishingError::NotFound)?;
        let version = self
            .deps
            .apps
            .version(app_id, app.current_version)
            .await
            .map_err(PublishingError::Internal)?
            .ok_or(PublishingError::NotFound)?;
        // Publishing puts code in front of the public under the owner's
        // access, so the owner must have written this version or allowed
        // exactly its rights, as running it in the workspace requires. A
        // teammate's later edit is not published until the owner allows it.
        let publisher = receipt.acting_user_id().ok_or(PublishingError::Forbidden)?;
        if version.created_by != publisher.as_ref()
            && self
                .deps
                .apps
                .consent(app_id, publisher)
                .await
                .map_err(PublishingError::Internal)?
                .is_none_or(|allowed| allowed != version.manifest.rights())
        {
            return Err(PublishingError::NotApproved);
        }
        // Apps are served only on a hostname the business connected.
        if self.primary(app.team_id).await?.is_none() {
            return Err(PublishingError::NoDomain);
        }
        public_only(request.audience, &request.invites)?;
        let policy = policy_for(
            &version.manifest,
            &version.queries,
            PublishRequest {
                audience: request.audience,
                queries: request.queries,
                inserts: normal_inserts(request.inserts)?,
                // Visitors' AI runs only on the business's own key, which
                // has no store yet, so every launch publication is AI off.
                ai: AiAccess::Off,
            },
        )?;
        let existing = self.deps.repo.by_app(app_id).await.map_err(internal)?;
        let changed_by = self
            .changed_by(
                &app,
                existing.as_ref().map(|publication| publication.version),
                version.version,
            )
            .await?;
        // The link never changes: a republish keeps it, and so does
        // publishing again after taking the app down.
        let (id, slug) = match existing {
            Some(publication) => (publication.id, publication.slug),
            None => {
                let kept = self.deps.repo.kept_slug(app_id).await.map_err(internal)?;
                (Uuid::now_v7(), kept.unwrap_or_else(|| self.new_slug()))
            }
        };
        let stored = self
            .deps
            .repo
            .save(&Publication {
                id,
                app_id,
                slug,
                version: version.version,
                owner_id: app.user_id,
                team_id: app.team_id,
                policy,
                invites: BTreeSet::new(),
                published_at: self.deps.clock.now(),
                home: request.home,
                indexed: request.indexed.unwrap_or(request.home),
            })
            .await
            .map_err(internal)?;
        self.view(stored, changed_by).await
    }

    async fn publication(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> Result<Option<PublicationView>, PublishingError> {
        let app_id = owned_app(&receipt)?;
        let Some(publication) = self.deps.repo.by_app(app_id).await.map_err(internal)? else {
            return Ok(None);
        };

        // What publishing again would put live: the versions after the live
        // one through the app's current version.
        let app = self
            .deps
            .apps
            .app(app_id)
            .await
            .map_err(PublishingError::Internal)?;
        let changed_by = match app {
            Some(app) => {
                let current = app.current_version;
                self.changed_by(&app, Some(publication.version), current)
                    .await?
            }
            None => Vec::new(),
        };
        Ok(Some(self.view(publication, changed_by).await?))
    }

    #[tracing::instrument(name = "app_publishing.unpublish", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn unpublish(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> Result<bool, PublishingError> {
        let app_id = owned_app(&receipt)?;
        self.deps.repo.delete(app_id).await.map_err(internal)
    }

    async fn page(
        &self,
        slug: &str,
        context: &VisitorContext,
    ) -> Result<PublishedPage, PublishingError> {
        let publication = self.open(slug, context).await?;
        let app = self
            .deps
            .apps
            .app(publication.app_id)
            .await
            .map_err(PublishingError::Internal)?
            .ok_or(PublishingError::NotPublished)?;
        let version = self.pinned(&publication).await?;
        Ok(PublishedPage {
            name: app.name,
            audience: publication.policy.audience,
            source: version.source,
            actions: visitor_action_names(&version.manifest.actions, &publication.policy),
            pages: version.manifest.pages.clone(),
            queries: publication.policy.queries.into_iter().collect(),
            inserts: publication.policy.inserts,
            // `policy_for` allowed these hosts when the version was published;
            // each is checked again so no stored text reaches the policy.
            image_hosts: version
                .manifest
                .image_hosts
                .iter()
                .filter(|host| image_host_allowed(host))
                .cloned()
                .collect(),
        })
    }

    #[tracing::instrument(name = "app_publishing.query", skip_all, err)]
    async fn query(
        &self,
        slug: &str,
        context: &VisitorContext,
        name: &str,
    ) -> Result<QueryResult, PublishingError> {
        let publication = self.open(slug, context).await?;
        authorize(
            &publication.policy,
            &VisitorCall::RunQuery {
                name: name.to_owned(),
            },
        )?;
        let version = self.pinned(&publication).await?;
        let named = version
            .queries
            .into_iter()
            .find(|query| query.name == name)
            .ok_or(PublishingError::NotPublished)?;
        self.admit(&[
            (Limit::QueriesPerPublication, publication.id.to_string()),
            (Limit::QueriesPerIp, context.ip.clone()),
        ])
        .await?;
        self.deps
            .data
            .run_query(&Principal::of(&publication), &named)
            .await
            .map_err(data_error)
    }

    #[tracing::instrument(name = "app_publishing.add_row", skip_all, fields(database_id = %row.database_id, table_id = %row.table_id), err)]
    async fn add_row(
        &self,
        slug: &str,
        context: &VisitorContext,
        row: VisitorRow,
    ) -> Result<Option<Uuid>, PublishingError> {
        let publication = self.open(slug, context).await?;
        self.add_visitor_row(&publication, context, row).await
    }

    #[tracing::instrument(name = "app_publishing.run_action", skip_all, fields(action = %name), err)]
    async fn run_action(
        &self,
        slug: &str,
        context: &VisitorContext,
        name: &str,
        input: VisitorInput,
    ) -> Result<Option<Uuid>, PublishingError> {
        let publication = self.open(slug, context).await?;
        let version = self.pinned(&publication).await?;
        let action = visitor_action(&version.manifest.actions, &publication.policy, name)
            .map_err(|_| PublishingError::NotAvailable)?;
        let (database_id, table_id) = action.target().ok_or(PublishingError::NotAvailable)?;
        let table = self
            .deps
            .data
            .table(
                &Principal::of(&publication),
                database_id,
                table_id,
                version.manifest.labeled_cells(),
            )
            .await
            .map_err(data_error)?
            .filter(|table| !table.columns.is_empty())
            .ok_or_else(|| PublishingError::Data("This form can't be sent right now.".to_owned()))?;

        // `visitor_action` refused every viewer value, so no one stands in
        // for the visitor here.
        let nobody = AppViewer {
            user_id: String::new(),
            email: String::new(),
            name: None,
        };
        let (cells, _) = action_cells(action, &table, &input.values, &nobody)
            .map_err(|error| PublishingError::Invalid(error.to_string()))?;
        let row = VisitorRow {
            database_id,
            table_id,
            cells,
            turnstile: input.turnstile,
        };
        self.add_visitor_row(&publication, context, row).await
    }

    #[tracing::instrument(name = "app_publishing.site", skip_all, err)]
    async fn site(
        &self,
        host: &str,
        slug: Option<&str>,
        path: &str,
    ) -> Result<SitePage, PublishingError> {
        if !is_page_path(path) {
            return Err(PublishingError::NotPublished);
        }
        // Under a link, that publication; at a hostname's root, the
        // business's site, if it chose one.
        let publication = match slug {
            Some(slug) => self.at(slug, host).await?,
            None => {
                if !self.config.enabled {
                    return Err(PublishingError::NotPublished);
                }
                let hostname = Hostname::parse(host).ok_or(PublishingError::NotPublished)?;
                let team = self
                    .deps
                    .hosts
                    .team_of(&hostname)
                    .await
                    .map_err(internal)?
                    .ok_or(PublishingError::NotPublished)?;
                self.deps
                    .repo
                    .home_of(team)
                    .await
                    .map_err(internal)?
                    .ok_or(PublishingError::NotPublished)?
            }
        };
        let app = self
            .deps
            .apps
            .app(publication.app_id)
            .await
            .map_err(PublishingError::Internal)?
            .ok_or(PublishingError::NotPublished)?;
        let version = self.pinned(&publication).await?;
        let pages = &version.manifest.pages;
        let page = pages.iter().find(|page| page.path == path);
        let known = page.is_some() || path == "/";

        // One address per page, on the primary hostname: the root for the
        // business's site, else under its link.
        let primary = self.primary(publication.team_id).await?;
        let address = |path: &str| match (&primary, publication.home, path) {
            (None, _, _) => String::new(),
            (Some(host), true, path) => format!("https://{host}{path}"),
            (Some(host), false, "/") => format!("https://{host}{LINK_PATH}{}", publication.slug),
            (Some(host), false, path) => {
                format!("https://{host}{LINK_PATH}{}{path}", publication.slug)
            }
        };
        let site_indexed = publication.indexed
            && publication.policy.audience == Audience::Public
            && primary.is_some();
        let mut sitemap: Vec<String> = Vec::new();
        if site_indexed {
            let mut paths: Vec<&str> = pages.iter().map(|page| page.path.as_str()).collect();
            if !paths.contains(&"/") {
                paths.insert(0, "/");
            }
            sitemap = paths.into_iter().map(address).collect();
        }
        Ok(SitePage {
            slug: publication.slug.clone(),
            path: path.to_owned(),
            title: page.map_or(app.name, |page| page.title.clone()),
            description: page.map(|page| page.description.clone()).unwrap_or_default(),
            indexed: site_indexed && known,
            canonical: address(path),
            sitemap,
            known,
        })
    }

    #[tracing::instrument(name = "app_publishing.start_sign_in", skip_all, err)]
    async fn start_sign_in(
        &self,
        slug: &str,
        context: &VisitorContext,
        email: &str,
        turnstile: bool,
    ) -> Result<(), PublishingError> {
        let publication = self.sign_in_publication(slug, context).await?;
        if !turnstile {
            return Err(PublishingError::Invalid(
                "finish the check before sending".to_owned(),
            ));
        }
        let email = normal_email(email)?;
        self.admit(&[
            (Limit::CodesPerIp, context.ip.clone()),
            (Limit::CodesPerEmail, format!("{}:{email}", publication.id)),
        ])
        .await?;
        if !publication.invites.contains(&email) {
            return Ok(());
        }
        let code = self.new_code();
        let expires_at = self.deps.clock.now() + Duration::minutes(CODE_MINUTES);
        self.deps
            .repo
            .put_code(
                publication.id,
                &email,
                &code_hash(publication.id, &email, &code),
                expires_at,
            )
            .await
            .map_err(internal)?;
        let name = self
            .deps
            .apps
            .app(publication.app_id)
            .await
            .map_err(PublishingError::Internal)?
            .map(|app| app.name)
            .unwrap_or_default();
        // A failed send answers like a sent one, so the answer never says
        // which addresses are invited.
        if let Err(error) = self.deps.mailer.send_code(&email, &name, &code).await {
            tracing::error!(error = ?error, publication_id = %publication.id, "sign-in code was not sent");
        }
        Ok(())
    }

    #[tracing::instrument(name = "app_publishing.finish_sign_in", skip_all, err)]
    async fn finish_sign_in(
        &self,
        slug: &str,
        context: &VisitorContext,
        email: &str,
        code: &str,
    ) -> Result<VisitorSession, PublishingError> {
        let publication = self.sign_in_publication(slug, context).await?;
        let email = normal_email(email)?;
        if !is_code(code) {
            return Err(PublishingError::SignIn);
        }
        let stored = self
            .deps
            .repo
            .try_code(publication.id, &email)
            .await
            .map_err(internal)?
            .ok_or(PublishingError::SignIn)?;
        let now = self.deps.clock.now();
        if stored.tries > MAX_CODE_TRIES || stored.expires_at <= now {
            self.deps
                .repo
                .delete_code(publication.id, &email)
                .await
                .map_err(internal)?;
            return Err(PublishingError::SignIn);
        }
        let matches: bool = stored
            .code_hash
            .ct_eq(&code_hash(publication.id, &email, code))
            .into();
        if !matches || !publication.invites.contains(&email) {
            return Err(PublishingError::SignIn);
        }
        self.deps
            .repo
            .delete_code(publication.id, &email)
            .await
            .map_err(internal)?;
        let token = hex::encode(self.deps.rng.bytes(TOKEN_BYTES));
        let expires_at = now + Duration::hours(VISITOR_HOURS);
        self.deps
            .repo
            .put_visitor(
                &token_hash(&token),
                &StoredVisitor {
                    publication_id: publication.id,
                    email,
                    expires_at,
                },
            )
            .await
            .map_err(internal)?;
        Ok(VisitorSession {
            visitor: token,
            expires_at,
        })
    }
}
