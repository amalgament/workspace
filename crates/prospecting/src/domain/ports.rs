//! What the prospecting service needs from the outside.

use std::collections::HashSet;
use std::future::Future;

use chrono::{DateTime, Utc};
use macro_uuid::Uuid;
use serde_json::Value;

use super::models::{
    Caller, Field, ListId, Prospect, ProspectList, ProspectPage, Recipe, RunRecord,
};
use super::recipes::DataCall;

/// How one data call ended.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOutcome {
    /// An answer, and what treg charged for it (0 when it reported nothing:
    /// an unmetered call).
    Answered {
        /// The provider's answer.
        body: Value,
        /// What treg charged, in micro-dollars.
        cost_micros: u64,
    },
    /// treg or the provider refused; a refusal may still be charged.
    Refused {
        /// What treg charged, in micro-dollars.
        cost_micros: u64,
    },
    /// The call failed in transit. `sent` is false only when it provably
    /// never reached treg.
    Unavailable {
        /// Whether it may have reached treg.
        sent: bool,
    },
}

/// The data gateway (treg).
pub trait DataGateway: Send + Sync + 'static {
    /// Whether calls can be made on this deployment.
    fn configured(&self) -> bool;
    /// Make one call.
    fn call(&self, call: &DataCall) -> impl Future<Output = CallOutcome> + Send;
}

/// Where lists and their rows are kept: a registry, and one workspace
/// database per list.
pub trait ListStore: Send + Sync + 'static {
    /// The store's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// The workspace `user` belongs to, if any.
    fn team_of(&self, user: &str) -> impl Future<Output = Result<Option<Uuid>, Self::Err>> + Send;

    /// Make an empty list for `recipe`, owned by the caller and shared with
    /// their workspace.
    fn create(
        &self,
        caller: &Caller,
        name: &str,
        recipe: &Recipe,
    ) -> impl Future<Output = Result<ProspectList, Self::Err>> + Send;

    /// A list of `team`, if it exists.
    fn get(
        &self,
        team_id: Uuid,
        list: ListId,
    ) -> impl Future<Output = Result<Option<ProspectList>, Self::Err>> + Send;

    /// Every list of `team`, newest first.
    fn lists(
        &self,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Vec<ProspectList>, Self::Err>> + Send;

    /// The rows' keys ([`Prospect::key`]) already in the list.
    fn keys(
        &self,
        list: &ProspectList,
    ) -> impl Future<Output = Result<HashSet<String>, Self::Err>> + Send;

    /// Add rows to the list, as the caller. Returns the list's row count.
    fn append(
        &self,
        caller: &Caller,
        list: &ProspectList,
        rows: &[Prospect],
    ) -> impl Future<Output = Result<u32, Self::Err>> + Send;

    /// A page of the list's rows, in order, after `after`.
    fn page(
        &self,
        list: &ProspectList,
        after: Option<Uuid>,
        limit: u16,
    ) -> impl Future<Output = Result<ProspectPage, Self::Err>> + Send;

    /// Fill cells of existing rows, as the caller.
    fn set_fields(
        &self,
        caller: &Caller,
        list: &ProspectList,
        cells: &[(Uuid, Field, String)],
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Record a fill or refresh: the row count and when.
    fn touch(
        &self,
        list: &ProspectList,
        rows: u32,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Add a run to the history as running, owned by `user`; false when a
    /// run with its id is already there, unless it is `user`'s own in this
    /// team and failed before spending, which this one then replaces.
    fn start_run(
        &self,
        user: &str,
        run: &RunRecord,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Write a run's status and outcome.
    fn update_run(&self, run: &RunRecord) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// A run `user` started in `team`, if it exists; another person's run
    /// is not found. Its charge is not read here.
    fn run(
        &self,
        team_id: Uuid,
        user: &str,
        run_id: Uuid,
    ) -> impl Future<Output = Result<Option<RunRecord>, Self::Err>> + Send;

    /// `team`'s runs, newest first, of one list when given, at most `limit`.
    /// Their charges are not read here.
    fn runs(
        &self,
        team_id: Uuid,
        list: Option<ListId>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<RunRecord>, Self::Err>> + Send;
}

/// Where a list's rows go on: the CRM and the person's files. Implemented
/// by the host's composition root over the CRM's CSV import and Macro's
/// files. `async_trait` because the service holds it as `Arc<dyn Outlets>`.
#[async_trait::async_trait]
pub trait Outlets: Send + Sync + 'static {
    /// Import companies from `csv` (Name, Website, …), deduplicated by
    /// domain; with `pipeline`, also add them to it (with `Stage` when the
    /// CSV has it).
    async fn companies(
        &self,
        caller: &Caller,
        csv: String,
        pipeline: Option<super::models::PipelineChoice>,
    ) -> Result<super::models::CrmSent, String>;

    /// Add people from `csv` (Name, Email, …) to a people `pipeline`,
    /// creating the contacts the workspace lacks, deduplicated by email.
    async fn people(
        &self,
        caller: &Caller,
        csv: String,
        pipeline: Uuid,
    ) -> Result<super::models::CrmSent, String>;

    /// Of `emails`, those the caller's workspace holds as do not contact
    /// (or not known to allow contact) by email, as given. Fails closed:
    /// an error sends no one.
    async fn do_not_contact(
        &self,
        caller: &Caller,
        emails: &[String],
    ) -> Result<HashSet<String>, String>;

    /// Save `csv` as a CSV file named `name` in the caller's files.
    async fn save_csv(&self, caller: &Caller, name: &str, csv: String) -> Result<Uuid, String>;
}
