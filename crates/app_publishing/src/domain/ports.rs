//! What publishing needs from storage and the workspace, and what it offers.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use entity_access::domain::models::{EntityAccessReceipt, OwnerAccessLevel};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_apps::domain::models::{
    App, AppDataError, AppManifest, AppVersion, NamedQuery, TableSample,
};
use workspace_query::QueryResult;

use super::models::{
    Limit, Principal, Publication, PublicationView, PublishApp, PublishedPage, PublishingError, SitePage,
    StoredCode, StoredVisitor, VisitorContext, VisitorInput, VisitorRow, VisitorSession,
};

/// Publication storage.
pub trait PublicationRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store the app's publication, replacing the one it had, and keep its
    /// link name for the app. A replaced publication keeps its link and
    /// loses every sign-in code and visitor session. Answers the stored
    /// publication.
    fn save(
        &self,
        publication: &Publication,
    ) -> impl Future<Output = Result<Publication, Self::Err>> + Send;

    /// The app's publication, if it has one.
    fn by_app(
        &self,
        app_id: Uuid,
    ) -> impl Future<Output = Result<Option<Publication>, Self::Err>> + Send;

    /// The publication at a link, if one is live.
    fn by_slug(
        &self,
        slug: &str,
    ) -> impl Future<Output = Result<Option<Publication>, Self::Err>> + Send;

    /// The business's site: its publication served at the root of its
    /// hostnames, if it chose one.
    fn home_of(
        &self,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Option<Publication>, Self::Err>> + Send;

    /// The link name the app was last published at, kept after it was
    /// taken down, so publishing it again keeps its link.
    fn kept_slug(
        &self,
        app_id: Uuid,
    ) -> impl Future<Output = Result<Option<String>, Self::Err>> + Send;

    /// Remove the app's publication with its codes and sessions; false when
    /// it had none. Its link name is kept for the next publish.
    fn delete(&self, app_id: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Store a sign-in code for an address, replacing an earlier one.
    fn put_code(
        &self,
        publication_id: Uuid,
        email: &str,
        code_hash: &[u8],
        expires_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Count one try of the address's code and answer it, if there is one.
    fn try_code(
        &self,
        publication_id: Uuid,
        email: &str,
    ) -> impl Future<Output = Result<Option<StoredCode>, Self::Err>> + Send;

    /// Remove the address's code.
    fn delete_code(
        &self,
        publication_id: Uuid,
        email: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Store a visitor session by the hash of its token.
    fn put_visitor(
        &self,
        token_hash: &[u8],
        visitor: &StoredVisitor,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// The session with this token hash, if any.
    fn visitor(
        &self,
        token_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredVisitor>, Self::Err>> + Send;

    /// The display names (first and last) of the people with these user
    /// ids, for the owner's notice of who changed a version. A person with
    /// no name is left out; an email is never a name.
    fn names(
        &self,
        user_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, Self::Err>> + Send;
}

/// The apps publishing reads: an app and its versions, as stored.
pub trait PublishableApps: Send + Sync + 'static {
    /// The app, if it exists.
    fn app(
        &self,
        app_id: Uuid,
    ) -> impl Future<Output = Result<Option<App>, rootcause::Report>> + Send;

    /// One version of the app, if it exists.
    fn version(
        &self,
        app_id: Uuid,
        version: i32,
    ) -> impl Future<Output = Result<Option<AppVersion>, rootcause::Report>> + Send;

    /// Every version of the app, newest first.
    fn versions(
        &self,
        app_id: Uuid,
    ) -> impl Future<Output = Result<Vec<AppVersion>, rootcause::Report>> + Send;

    /// The rights `user` allowed for the app, if they allowed any.
    fn consent(
        &self,
        app_id: Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Option<AppManifest>, rootcause::Report>> + Send;
}

/// Workspace data a publication's principal reaches. Every call runs under
/// the owner's current access, so a principal never outlives or outgrows
/// the owner's own; the service has already narrowed it to the policy.
pub trait PrincipalData: Send + Sync + 'static {
    /// Run a named query.
    fn run_query(
        &self,
        principal: &Principal,
        query: &NamedQuery,
    ) -> impl Future<Output = Result<QueryResult, AppDataError>> + Send;

    /// Add a row; answers the new row's id when the store reports it.
    fn add_row(
        &self,
        principal: &Principal,
        database_id: Uuid,
        table_id: Uuid,
        cells: Vec<models_databases::CellWrite>,
    ) -> impl Future<Output = Result<Option<Uuid>, AppDataError>> + Send;

    /// One table's columns as the owner sees them, so an action's plain
    /// inputs become the cells its columns take; `None` when the owner can't
    /// read it.
    fn table(
        &self,
        principal: &Principal,
        database_id: Uuid,
        table_id: Uuid,
        labeled: bool,
    ) -> impl Future<Output = Result<Option<TableSample>, AppDataError>> + Send;
}

/// Counters for visitor calls.
pub trait VisitorLimits: Send + Sync + 'static {
    /// Whether another call fits `limit` for `key`; counts the call.
    fn admit(
        &self,
        limit: Limit,
        key: &str,
    ) -> impl Future<Output = Result<bool, rootcause::Report>> + Send;
}

/// Sends sign-in codes.
pub trait CodeMailer: Send + Sync + 'static {
    /// Send `code` to `to`, for the app named `app_name`.
    fn send_code(
        &self,
        to: &str,
        app_name: &str,
        code: &str,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;
}

/// Unpredictable values: link names, codes and tokens.
pub trait Randomness: Send + Sync + 'static {
    /// `len` random bytes.
    fn bytes(&self, len: usize) -> Vec<u8>;
}

/// The clock.
pub trait Clock: Send + Sync + 'static {
    /// Now.
    fn now(&self) -> DateTime<Utc>;
}

/// The publishing use cases. Owner calls take the owner receipt their access
/// check minted; visitor calls name a link and carry the runtime's facts.
pub trait PublishingService: Send + Sync + 'static {
    /// Publish the app's current version as asked, or publish it again with
    /// new choices. The link stays the same.
    fn publish(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        request: PublishApp,
    ) -> impl Future<Output = Result<PublicationView, PublishingError>> + Send;

    /// The app's publication, if it has one.
    fn publication(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> impl Future<Output = Result<Option<PublicationView>, PublishingError>> + Send;

    /// Take the app down; false when it was not published.
    fn unpublish(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> impl Future<Output = Result<bool, PublishingError>> + Send;

    /// The page at a link.
    fn page(
        &self,
        slug: &str,
        context: &VisitorContext,
    ) -> impl Future<Output = Result<PublishedPage, PublishingError>> + Send;

    /// Run one of the publication's queries.
    fn query(
        &self,
        slug: &str,
        context: &VisitorContext,
        name: &str,
    ) -> impl Future<Output = Result<QueryResult, PublishingError>> + Send;

    /// Add a row the publication allows.
    fn add_row(
        &self,
        slug: &str,
        context: &VisitorContext,
        row: VisitorRow,
    ) -> impl Future<Output = Result<Option<Uuid>, PublishingError>> + Send;

    /// Run one of the app's named actions for a visitor: only one that adds
    /// a row the publication allows (`visitor_actions`), through the same
    /// checks and limits as `add_row`. Any other is `NotAvailable`.
    fn run_action(
        &self,
        slug: &str,
        context: &VisitorContext,
        name: &str,
        input: VisitorInput,
    ) -> impl Future<Output = Result<Option<Uuid>, PublishingError>> + Send;

    /// Which publication serves `path` on `host`, and that page's title:
    /// under a link when `slug` names one, else the business's site at the
    /// hostname's root. The runtime asks before it serves any page.
    fn site(
        &self,
        host: &str,
        slug: Option<&str>,
        path: &str,
    ) -> impl Future<Output = Result<SitePage, PublishingError>> + Send;

    /// Send a sign-in code when the address is invited. Answers the same
    /// whether it is or not, so the answer never says who is invited.
    fn start_sign_in(
        &self,
        slug: &str,
        context: &VisitorContext,
        email: &str,
        turnstile: bool,
    ) -> impl Future<Output = Result<(), PublishingError>> + Send;

    /// Trade a sign-in code for a visitor session.
    fn finish_sign_in(
        &self,
        slug: &str,
        context: &VisitorContext,
        email: &str,
        code: &str,
    ) -> impl Future<Output = Result<VisitorSession, PublishingError>> + Send;
}
