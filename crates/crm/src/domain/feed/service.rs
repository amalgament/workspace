//! The feed use cases: who may write, how an incoming person is matched,
//! and what is left for a person.

use std::sync::Arc;

use databases::domain::models::Viewer;
use entity_access::domain::{
    models::{
        AccessError, Entity, EntityAccessReceipt, EntityPermission, EntityType, MemberTeamRole,
    },
    ports::EntityAccessService,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::matching::{Decision, NEW_ADDRESS, decide};
use super::models::{
    ContactOutcome, ContactUpserted, DoNotContact, EntryOutcome, EntryUpserted, FeedError,
    FeedOrigin, Identity, IdentityKind, MAX_ENTRY_FIELDS, MAX_FIELD_CHARS, MAX_FIELD_VALUES,
    MAX_IDEMPOTENCY_KEY_CHARS, MAX_OPEN_REVIEWS, MAX_RULE_STAGES, PipelineFacts, ReviewItem,
    ReviewKind, ReviewListed, ReviewResolution, UpsertContact, UpsertEntry,
};
use super::normalize::{self, sensitive_field};
use super::ports::{
    Added, CrmFeedService, FeedRepo, NewContact, NewReview, Resolved, ReviewAnswer,
};
use crate::domain::{
    auth::CrmTeamReceipt,
    dnd::{AddressKind, ContactChannel, DndError, DndRepo, DndState},
    generic_email_domains::is_generic_email_domain,
    model::CrmError,
    pipeline_workflows::{
        EntryUpsert, EntryUpserted as WorkflowUpserted, FieldInput, PipelineEntryUpsert,
        WorkflowError,
    },
    pipelines::PipelineError,
};

/// The `source` do-not-contact states written by a feed carry.
const DND_SOURCE: &str = "feed";
/// The region a phone without a country code is read in.
const DEFAULT_REGION: &str = "US";
/// Longest contact name, in characters.
const MAX_NAME_CHARS: usize = 200;
/// Times a contact upsert matches again after losing a race.
const ATTEMPTS: usize = 3;

/// Feeds over CRM storage, do-not-contact, access and the pipeline
/// workflows.
pub struct CrmFeedServiceImpl<Repo, Dnd, Access, Entries> {
    repo: Repo,
    dnd: Dnd,
    access: Arc<Access>,
    entries: Arc<Entries>,
}

impl<Repo, Dnd, Access, Entries> CrmFeedServiceImpl<Repo, Dnd, Access, Entries> {
    /// Compose the service.
    pub fn new(repo: Repo, dnd: Dnd, access: Arc<Access>, entries: Arc<Entries>) -> Self {
        Self {
            repo,
            dnd,
            access,
            entries,
        }
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> FeedError {
    FeedError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn access_error(error: AccessError) -> FeedError {
    match error {
        AccessError::Unauthorized
        | AccessError::UnauthorizedWithMessage(_)
        | AccessError::NotFound(_)
        | AccessError::BadRequest(_) => {
            FeedError::Refused("This is not available to the person this runs as.".to_owned())
        }
        other => internal(other),
    }
}

fn crm_error(error: CrmError) -> FeedError {
    match error {
        CrmError::InvalidRequest(message) => FeedError::Invalid(message),
        CrmError::CrmDisabledForTeam => crm_off(),
        CrmError::StorageLayerError(_) | CrmError::InvalidTeamId => internal(error),
        other => FeedError::Refused(other.to_string()),
    }
}

fn dnd_error(error: DndError) -> FeedError {
    match error {
        DndError::Storage(_) => internal(error),
        other => FeedError::Refused(other.to_string()),
    }
}

fn workflow_error(error: WorkflowError) -> FeedError {
    match error {
        WorkflowError::Invalid(message) => FeedError::Invalid(message),
        WorkflowError::Pipeline(PipelineError::Invalid(message)) => {
            FeedError::Invalid(message.to_owned())
        }
        WorkflowError::Forbidden(message) => FeedError::Refused(message),
        WorkflowError::NoTeam => not_on_team(),
        WorkflowError::Pipeline(PipelineError::NotFound) => {
            FeedError::Refused("This pipeline is not available to the person this runs as.".into())
        }
        WorkflowError::Access(error) | WorkflowError::Pipeline(PipelineError::Access(error)) => {
            access_error(error)
        }
        WorkflowError::Pipeline(PipelineError::Crm(error)) | WorkflowError::Crm(error) => {
            crm_error(error)
        }
        // The database's own words can quote stored values; run output is
        // read by others.
        WorkflowError::Pipeline(PipelineError::Database(error)) => {
            tracing::info!(error = ?error, "a feed's pipeline change was refused");
            FeedError::Refused("The change was refused, so nothing changed.".to_owned())
        }
        other @ WorkflowError::Pipeline(PipelineError::Storage(_)) => internal(other),
    }
}

fn crm_off() -> FeedError {
    FeedError::Refused("The CRM is not turned on for this team.".to_owned())
}

/// One refusal for everything the person may not reach, so a refusal never
/// says a hidden contact exists.
fn unavailable() -> FeedError {
    FeedError::Refused("This is not available to the person this runs as.".to_owned())
}

fn personal(email: &str) -> bool {
    email
        .split_once('@')
        .is_some_and(|(_, domain)| is_generic_email_domain(domain))
}

fn not_on_team() -> FeedError {
    FeedError::Refused("The person this runs as is not on this team.".to_owned())
}

/// A person as read from a request.
struct Incoming {
    email: Option<String>,
    phone: Option<String>,
    identities: Vec<Identity>,
    name: Option<String>,
}

impl Incoming {
    fn read(request: &UpsertContact) -> Result<Self, FeedError> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let email = given(&request.email)
            .map(|raw| normalize::email(&raw))
            .transpose()?;
        let region = given(&request.default_region).unwrap_or_else(|| DEFAULT_REGION.to_owned());
        let phone = given(&request.phone)
            .map(|raw| normalize::phone(&raw, &region))
            .transpose()?;
        let mut identities = normalize::externals(request.external.list())?;
        let plain = |kind, value: &String| Identity {
            kind,
            source: String::new(),
            value: value.clone(),
        };
        identities.extend(email.iter().map(|email| plain(IdentityKind::Email, email)));
        identities.extend(phone.iter().map(|phone| plain(IdentityKind::Phone, phone)));
        if identities.is_empty() {
            return Err(FeedError::Invalid(
                "give an email, a phone or an outside id to find the person by".to_owned(),
            ));
        }
        let name = given(&request.name);
        if name.as_ref().is_some_and(|name| {
            name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control)
        }) {
            return Err(FeedError::Invalid(format!(
                "a name is at most {MAX_NAME_CHARS} characters, with no control characters"
            )));
        }
        if identities
            .iter()
            .any(|identity| identity.value.chars().any(char::is_control))
        {
            return Err(FeedError::Invalid(
                "an identifier holds no control characters".to_owned(),
            ));
        }
        Ok(Self {
            email,
            phone,
            identities,
            name,
        })
    }

    /// The email and phone it brings.
    fn addresses(&self) -> Vec<(AddressKind, String)> {
        self.email
            .iter()
            .map(|email| (AddressKind::Email, email.clone()))
            .chain(
                self.phone
                    .iter()
                    .map(|phone| (AddressKind::Phone, phone.clone())),
            )
            .collect()
    }

    /// What a review item keeps of it.
    fn kept(&self) -> Value {
        json!({
            "name": self.name,
            "identities": self.identities.iter().map(|identity| json!({
                "kind": identity.kind.as_ref(),
                "source": identity.source,
                "value": identity.value,
            })).collect::<Vec<_>>(),
        })
    }

    /// The same person asked about again is the same question.
    fn question(&self) -> String {
        let mut identities = self.identities.clone();
        identities.sort();
        identities
            .iter()
            .map(|identity| {
                format!(
                    "{}\u{1f}{}\u{1f}{}",
                    identity.kind.as_ref(),
                    identity.source,
                    identity.value
                )
            })
            .collect::<Vec<_>>()
            .join("\u{1e}")
    }
}

/// One address and channel a request speaks of.
type Reach = (AddressKind, String, ContactChannel);

/// The channels a request holds the person back on, and those it says they
/// may be reached on.
fn dnd_channels(request: Option<DoNotContact>) -> (Vec<ContactChannel>, Vec<ContactChannel>) {
    let channels: Vec<(ContactChannel, bool)> = match request {
        None => Vec::new(),
        Some(DoNotContact::All(hold)) => ContactChannel::ALL
            .into_iter()
            .map(|channel| (channel, hold))
            .collect(),
        Some(DoNotContact::Channels {
            email,
            sms,
            call,
            whatsapp,
        }) => [
            (ContactChannel::Email, email),
            (ContactChannel::Sms, sms),
            (ContactChannel::Call, call),
            (ContactChannel::Whatsapp, whatsapp),
        ]
        .into_iter()
        .filter_map(|(channel, hold)| hold.map(|hold| (channel, hold)))
        .collect(),
    };
    let side = |wanted: bool| {
        channels
            .iter()
            .filter(|(_, hold)| *hold == wanted)
            .map(|(channel, _)| *channel)
            .collect()
    };
    (side(true), side(false))
}

/// Each of `channels` on each of `addresses` it reaches.
fn reaches(channels: &[ContactChannel], addresses: &[(AddressKind, String)]) -> Vec<Reach> {
    channels
        .iter()
        .flat_map(|channel| {
            addresses
                .iter()
                .filter(|(kind, _)| *kind == channel.address_kind())
                .map(|(kind, address)| (*kind, address.clone(), *channel))
        })
        .collect()
}

/// Whether `text` holds a control character other than a line break or tab.
fn unprintable(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// A field's value as the pipeline reads it, or `None` to leave the field
/// alone: a feed never empties one.
fn field_input(name: &str, value: &Value) -> Result<Option<FieldInput>, FeedError> {
    let text = |value: &Value| match value {
        // Values can come straight from the public internet: capped, and no
        // control characters but a line break or a tab.
        Value::String(text) if text.chars().count() > MAX_FIELD_CHARS || unprintable(text) => {
            Err(FeedError::Invalid(format!(
                "\"{name}\" takes at most {MAX_FIELD_CHARS} characters and no control characters"
            )))
        }
        Value::String(text) => Ok(text.trim().to_owned()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        _ => Err(FeedError::Invalid(format!(
            "\"{name}\" takes text, a number, true or false, or a list of them"
        ))),
    };
    Ok(match value {
        Value::Null => None,
        Value::Array(items) if items.len() > MAX_FIELD_VALUES => {
            return Err(FeedError::Invalid(format!(
                "\"{name}\" takes at most {MAX_FIELD_VALUES} values"
            )));
        }
        Value::Array(items) => {
            let values = items
                .iter()
                .map(text)
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            (!values.is_empty()).then_some(FieldInput::Many(values))
        }
        other => Some(text(other)?)
            .filter(|value| !value.is_empty())
            .map(FieldInput::One),
    })
}

impl<Repo, Dnd, Access, Entries> CrmFeedServiceImpl<Repo, Dnd, Access, Entries>
where
    Repo: FeedRepo,
    Dnd: DndRepo,
    Access: EntityAccessService,
    Entries: PipelineEntryUpsert,
{
    /// The person's membership of `origin.team`, the one team the write may
    /// reach. Someone on another team, or on none, is refused here, before
    /// anything is read.
    async fn team(&self, origin: &FeedOrigin) -> Result<CrmTeamReceipt<MemberTeamRole>, FeedError> {
        let team = self
            .access
            .get_user_team(&origin.user)
            .await
            .map_err(access_error)?
            .filter(|team| team.team_id == origin.team)
            .ok_or_else(not_on_team)?;
        let receipt = EntityAccessReceipt::try_new_authenticated_user(
            origin.user.clone(),
            Entity {
                entity_id: team.team_id.to_string(),
                entity_type: EntityType::Team,
            },
            EntityPermission::TeamRole { role: team.role },
        )
        .map_err(access_error)?;
        let receipt = CrmTeamReceipt::from_team_receipt(receipt).map_err(crm_error)?;
        if !self.repo.crm_enabled(origin.team).await.map_err(internal)? {
            return Err(crm_off());
        }
        // A member the team keeps out of its CRM writes nothing to it.
        if !self
            .repo
            .member_has_crm_access(origin.team, origin.user.as_ref())
            .await
            .map_err(internal)?
        {
            return Err(unavailable());
        }
        Ok(receipt)
    }

    /// Leave `review` for a person; refused when the team already has as
    /// many open as it may.
    async fn review(&self, review: NewReview) -> Result<Uuid, FeedError> {
        self.repo
            .open_review(&review)
            .await
            .map_err(internal)?
            .ok_or_else(|| {
                FeedError::Refused(format!(
                    "Nothing was changed: {MAX_OPEN_REVIEWS} items are already waiting for a \
                     person to review, and this would be one more."
                ))
            })
    }

    /// Store holds on `reach`; how many states were asked for.
    async fn hold(&self, origin: &FeedOrigin, reach: Vec<Reach>) -> Result<usize, FeedError> {
        if reach.is_empty() {
            return Ok(0);
        }
        let states: Vec<(AddressKind, String, ContactChannel, DndState)> = reach
            .into_iter()
            .map(|(kind, address, channel)| (kind, address, channel, DndState::Blocked))
            .collect();
        self.dnd
            .record_import(origin.team, None, DND_SOURCE, &states, origin.user.as_ref())
            .await
            .map_err(dnd_error)?;
        // What counts is what is held now, not what was asked for: storage
        // leaves out an address it cannot read.
        let addresses: Vec<(AddressKind, String)> = states
            .iter()
            .map(|(kind, address, _, _)| (*kind, address.clone()))
            .collect();
        let stored = self
            .dnd
            .states(origin.team, &addresses)
            .await
            .map_err(dnd_error)?;
        Ok(states
            .iter()
            .filter(|(_, address, channel, _)| {
                stored.iter().any(|held| {
                    held.address == *address
                        && held.channel == *channel
                        && held.state == DndState::Blocked
                })
            })
            .count())
    }

    /// Store the holds a request asks for on a contact found for certain:
    /// every address the team holds for them, so an opt-out that names the
    /// person only by an outside id still stops everything.
    async fn hold_stored(
        &self,
        origin: &FeedOrigin,
        contact: Uuid,
        channels: &[ContactChannel],
    ) -> Result<usize, FeedError> {
        if channels.is_empty() {
            return Ok(0);
        }
        let stored = self
            .repo
            .contact_addresses(origin.team, contact)
            .await
            .map_err(internal)?;
        self.hold(origin, reaches(channels, &stored)).await
    }

    /// Remember what an entry upsert with an idempotency key was told.
    async fn keep(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
        key: Option<&str>,
        told: &EntryUpserted,
    ) -> Result<(), FeedError> {
        let Some(key) = key else {
            return Ok(());
        };
        let answer = serde_json::to_value(told).map_err(internal)?;
        self.repo
            .remember(origin.team, pipeline, key, &answer)
            .await
            .map_err(internal)
    }

    /// Attach what came in to a contact found for certain. Only empty
    /// things are filled: a name or an email already there stays.
    async fn settle(
        &self,
        origin: &FeedOrigin,
        contact: Uuid,
        incoming: &Incoming,
    ) -> Result<(), FeedError> {
        self.repo
            .attach(
                origin.team,
                contact,
                &incoming.identities,
                origin.user.as_ref(),
            )
            .await
            .map_err(internal)?;
        if let Some(name) = &incoming.name {
            self.repo
                .fill_name(origin.team, contact, name)
                .await
                .map_err(internal)?;
        }
        Ok(())
    }

    /// Add someone nobody matched: with an email, where the CRM's own rule
    /// places them; without, in Individuals. `None` when someone holding
    /// one of the identifiers appeared meanwhile.
    async fn add(
        &self,
        origin: &FeedOrigin,
        access: &CrmTeamReceipt<MemberTeamRole>,
        incoming: &Incoming,
    ) -> Result<Option<Uuid>, FeedError> {
        let added = self
            .repo
            .add_contact(
                origin.team,
                &NewContact {
                    name: incoming.name.clone(),
                    personal: incoming.email.as_deref().is_some_and(personal),
                    email: incoming.email.clone(),
                    identities: incoming.identities.clone(),
                    shared: false,
                    confirmed_by: origin.user.as_ref().to_owned(),
                    include_hidden: access.include_hidden(),
                },
            )
            .await
            .map_err(internal)?;
        match added {
            Added::Created(contact) => Ok(Some(contact)),
            Added::Raced => Ok(None),
            Added::Hidden => Err(unavailable()),
            Added::CrmOff => Err(crm_off()),
        }
    }

    /// Refuse a request that says the person may be reached where the team
    /// holds them back: lifting a hold is a person's act, never a feed's.
    async fn refuse_lift(
        &self,
        origin: &FeedOrigin,
        lifts: &[ContactChannel],
        incoming: &Incoming,
    ) -> Result<(), FeedError> {
        let lifts = reaches(lifts, &incoming.addresses());
        if lifts.is_empty() {
            return Ok(());
        }
        let addresses: Vec<(AddressKind, String)> = lifts
            .iter()
            .map(|(kind, address, _)| (*kind, address.clone()))
            .collect();
        let stored = self
            .dnd
            .states(origin.team, &addresses)
            .await
            .map_err(dnd_error)?;
        let held = stored.iter().any(|stored| {
            stored.state.holds()
                && lifts.iter().any(|(_, address, channel)| {
                    *address == stored.address && *channel == stored.channel
                })
        });
        if held {
            return Err(FeedError::Refused(
                "Nothing was changed: this person is marked do not contact, and only a person \
                 can change that in the workspace."
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// Told when a request asks for a hold and names nothing to hold.
fn nothing_to_hold() -> FeedError {
    FeedError::Refused(
        "Nothing was changed: do not contact needs the person's email or phone, or a contact \
         this finds for certain, and there was neither."
            .to_owned(),
    )
}

impl<Repo, Dnd, Access, Entries> CrmFeedService for CrmFeedServiceImpl<Repo, Dnd, Access, Entries>
where
    Repo: FeedRepo,
    Dnd: DndRepo,
    Access: EntityAccessService,
    Entries: PipelineEntryUpsert,
{
    #[tracing::instrument(name = "crm.feed.pipeline_facts", skip_all, fields(team_id = %origin.team, pipeline_id = %pipeline), err)]
    async fn pipeline_facts(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
    ) -> Result<PipelineFacts, FeedError> {
        self.team(origin).await?;
        let viewer = Viewer {
            user_id: origin.user.clone(),
            acting_bot: None,
        };
        let overview = self
            .entries
            .editable(&viewer, pipeline)
            .await
            .map_err(workflow_error)?;
        if overview.pipeline.pipeline.team_id != origin.team {
            return Err(FeedError::Refused(
                "This pipeline does not belong to this team.".to_owned(),
            ));
        }
        Ok(PipelineFacts {
            name: overview.pipeline.pipeline.name.clone(),
            fields: overview
                .fields
                .iter()
                .filter(|field| {
                    field.writable && !field.is_record() && !sensitive_field(&field.name)
                })
                .map(|field| (*field.id.as_uuid(), field.name.clone()))
                .collect(),
        })
    }

    #[tracing::instrument(name = "crm.feed.hold_contact", skip_all, fields(team_id = %origin.team), err)]
    async fn hold_contact(
        &self,
        origin: &FeedOrigin,
        request: &UpsertContact,
    ) -> Result<(), FeedError> {
        let access = self.team(origin).await?;
        let incoming = Incoming::read(request)?;
        let (holds, _) = dnd_channels(request.do_not_contact);
        if holds.is_empty() {
            return Ok(());
        }
        let mut held = self
            .hold(origin, reaches(&holds, &incoming.addresses()))
            .await?;
        let matches = self
            .repo
            .matches(origin.team, &incoming.identities)
            .await
            .map_err(internal)?;
        // The one contact the call names is held on every address the team
        // has for them, whether or not the rest of the call waits for a
        // person.
        if let Some(contact) =
            decide(&matches, &incoming.identities, access.include_hidden()).named()
        {
            held += self.hold_stored(origin, contact, &holds).await?;
        }
        if held == 0 {
            return Err(nothing_to_hold());
        }
        Ok(())
    }

    #[tracing::instrument(name = "crm.feed.upsert_contact", skip_all, fields(team_id = %origin.team, outcome), err)]
    async fn upsert_contact(
        &self,
        origin: &FeedOrigin,
        request: UpsertContact,
    ) -> Result<ContactUpserted, FeedError> {
        let access = self.team(origin).await?;
        let incoming = Incoming::read(&request)?;
        let (holds, lifts) = dnd_channels(request.do_not_contact);
        self.refuse_lift(origin, &lifts, &incoming).await?;
        // Holds are kept by address, so the ones on what came in are stored
        // first and stand whatever the match decides.
        let held = self
            .hold(origin, reaches(&holds, &incoming.addresses()))
            .await?;
        let answer = |outcome, contact_id, review_id, reason| {
            tracing::Span::current().record("outcome", ContactOutcome::as_ref(&outcome));
            ContactUpserted {
                outcome,
                contact_id,
                review_id,
                reason,
            }
        };
        for _ in 0..ATTEMPTS {
            let matches = self
                .repo
                .matches(origin.team, &incoming.identities)
                .await
                .map_err(internal)?;
            let decision = decide(&matches, &incoming.identities, access.include_hidden());
            // A hold asked for is always stored, or the call is refused:
            // success never means an opt-out went nowhere.
            if !holds.is_empty() {
                let stored = match decision.named() {
                    Some(contact) => self.hold_stored(origin, contact, &holds).await?,
                    None => 0,
                };
                if held + stored == 0 {
                    return Err(nothing_to_hold());
                }
            }
            let (reason, candidates) = match decision {
                Decision::Hidden => return Err(unavailable()),
                Decision::Contact(contact) => {
                    self.settle(origin, contact, &incoming).await?;
                    return Ok(answer(ContactOutcome::Matched, Some(contact), None, None));
                }
                Decision::NoMatch if request.create.unwrap_or(true) => {
                    match self.add(origin, &access, &incoming).await? {
                        Some(contact) => {
                            return Ok(answer(ContactOutcome::Created, Some(contact), None, None));
                        }
                        // Someone holding one of the identifiers appeared
                        // meanwhile: match again.
                        None => continue,
                    }
                }
                Decision::NoMatch => ("no_contact_matches", Vec::new()),
                Decision::Uncertain(reason, candidates) => (reason, candidates),
            };
            // The contact is known; only the new address waits for a person.
            // Saying who it is lets the caller go on with that contact.
            let named = (reason == NEW_ADDRESS)
                .then(|| candidates.first().copied())
                .flatten();
            let review = self
                .review(NewReview {
                    team: origin.team,
                    kind: ReviewKind::Contact,
                    reason,
                    pipeline_id: None,
                    incoming: incoming.kept(),
                    candidates,
                    question: incoming.question(),
                    origin: origin.clone(),
                })
                .await?;
            return Ok(answer(
                ContactOutcome::Review,
                named,
                Some(review),
                Some(reason),
            ));
        }
        Err(FeedError::Refused(
            "This contact is being changed by something else right now; try again.".to_owned(),
        ))
    }

    #[tracing::instrument(name = "crm.feed.upsert_entry", skip_all, fields(team_id = %origin.team, pipeline_id = %request.pipeline_id, outcome), err)]
    async fn upsert_entry(
        &self,
        origin: &FeedOrigin,
        request: UpsertEntry,
    ) -> Result<EntryUpserted, FeedError> {
        self.team(origin).await?;
        // Two spellings of one field would let the caller's lock name one
        // key and the write use another.
        let mut names: Vec<String> = request
            .fields
            .keys()
            .map(|name| name.trim().to_lowercase())
            .collect();
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(FeedError::Invalid(
                "fields names one field twice, in two spellings".to_owned(),
            ));
        }
        if [
            &request.match_stages,
            &request.fill_if_empty,
            &request.create_only,
            &request.append,
        ]
        .iter()
        .any(|list| list.len() > MAX_ENTRY_FIELDS)
        {
            return Err(FeedError::Invalid(format!(
                "matchStages, fillIfEmpty, createOnly and append each name at most \
                 {MAX_ENTRY_FIELDS}"
            )));
        }
        if request.fields.len() > MAX_ENTRY_FIELDS {
            return Err(FeedError::Invalid(format!(
                "an entry upsert sets at most {MAX_ENTRY_FIELDS} fields"
            )));
        }
        if let Some(rule) = &request.stages
            && rule.order.len() + rule.terminal.len() + rule.any_time.len() > MAX_RULE_STAGES
        {
            return Err(FeedError::Invalid(format!(
                "a stage rule names at most {MAX_RULE_STAGES} stages"
            )));
        }
        let idempotency_key = match request.idempotency_key.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(key) if key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS || unprintable(key) => {
                return Err(FeedError::Invalid(format!(
                    "an idempotency key is at most {MAX_IDEMPOTENCY_KEY_CHARS} characters"
                )));
            }
            Some(key) => Some(key.to_owned()),
        };
        let viewer = Viewer {
            user_id: origin.user.clone(),
            acting_bot: None,
        };
        // Whoever replays an answer must still be allowed to change the
        // pipeline now.
        let overview = self
            .entries
            .editable(&viewer, request.pipeline_id)
            .await
            .map_err(workflow_error)?;
        if overview.pipeline.pipeline.team_id != origin.team {
            return Err(unavailable());
        }
        if let Some(key) = &idempotency_key
            && let Some(told) = self
                .repo
                .remembered(origin.team, request.pipeline_id, key)
                .await
                .map_err(internal)?
        {
            let part = |name: &str| told.get(name).cloned().unwrap_or(Value::Null);
            let id = |name: &str| part(name).as_str().and_then(|id| id.parse().ok());
            return Ok(EntryUpserted {
                outcome: serde_json::from_value(part("outcome")).map_err(internal)?,
                entry_id: id("entryId"),
                review_id: id("reviewId"),
                reason: None,
                stage: serde_json::from_value(part("stage")).unwrap_or(None),
                written: serde_json::from_value(part("written")).unwrap_or_default(),
                repeated: true,
            });
        }
        let mut set = Vec::with_capacity(request.fields.len());
        for (name, value) in &request.fields {
            if sensitive_field(name) {
                return Err(FeedError::Refused(format!(
                    "\"{name}\" holds sensitive personal data, which this cannot set."
                )));
            }
            if let Some(input) = field_input(name, value)? {
                set.push((name.clone(), input));
            }
        }
        let key = set
            .iter()
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(request.key_field.trim()))
            .map(|(_, input)| match input {
                FieldInput::One(value) => value.clone(),
                FieldInput::Many(values) => values.join(","),
                FieldInput::Clear => String::new(),
            })
            .unwrap_or_default();
        let upserted = self
            .entries
            .upsert(
                &viewer,
                request.pipeline_id,
                EntryUpsert {
                    team: origin.team,
                    key_field: request.key_field.clone(),
                    set,
                    create: request.create.map(|record| record.record_id),
                    stages: request.stages,
                    match_stages: request.match_stages,
                    fill_if_empty: request.fill_if_empty,
                    create_only: request.create_only,
                    append: request.append,
                    allowed: request.allowed_fields,
                },
            )
            .await
            .map_err(workflow_error)?;
        let answer = |outcome, entry_id: Option<Uuid>, stage, written| {
            tracing::Span::current().record("outcome", EntryOutcome::as_ref(&outcome));
            EntryUpserted {
                outcome,
                entry_id,
                review_id: None,
                reason: None,
                stage,
                written,
                repeated: false,
            }
        };
        let (reason, candidates) = match upserted {
            WorkflowUpserted::Created { entry, written } => {
                let told = answer(
                    EntryOutcome::Created,
                    Some(entry.into_uuid()),
                    None,
                    written,
                );
                self.keep(
                    origin,
                    request.pipeline_id,
                    idempotency_key.as_deref(),
                    &told,
                )
                .await?;
                return Ok(told);
            }
            WorkflowUpserted::Updated {
                entry,
                stage,
                written,
            } => {
                let told = answer(
                    EntryOutcome::Updated,
                    Some(entry.into_uuid()),
                    stage,
                    written,
                );
                self.keep(
                    origin,
                    request.pipeline_id,
                    idempotency_key.as_deref(),
                    &told,
                )
                .await?;
                return Ok(told);
            }
            WorkflowUpserted::NoMatch => ("no_entry_holds_the_key", Vec::new()),
            WorkflowUpserted::Several(entries) => (
                "several_entries_hold_the_key",
                entries.into_iter().map(|entry| entry.into_uuid()).collect(),
            ),
        };
        let question = format!(
            "{}\u{1f}{}\u{1f}{key}\u{1f}{reason}",
            request.pipeline_id,
            request.key_field.trim().to_lowercase()
        );
        let review = self
            .review(NewReview {
                team: origin.team,
                kind: ReviewKind::PipelineEntry,
                reason,
                pipeline_id: Some(request.pipeline_id),
                // Only what a person needs to find it: the key, and which
                // fields came, never their values.
                incoming: json!({
                    "keyField": request.key_field.trim(),
                    "key": key,
                    "fields": request.fields.keys().collect::<Vec<_>>(),
                }),
                candidates,
                question,
                origin: origin.clone(),
            })
            .await?;
        Ok(EntryUpserted {
            review_id: Some(review),
            reason: Some(reason),
            ..answer(EntryOutcome::Review, None, None, Vec::new())
        })
    }

    #[tracing::instrument(name = "crm.feed.origin_for", skip_all, err)]
    async fn origin_for(
        &self,
        user: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<FeedOrigin, FeedError> {
        let team = self
            .access
            .get_user_team(&user)
            .await
            .map_err(access_error)?
            .ok_or_else(not_on_team)?;
        Ok(FeedOrigin {
            user,
            team: team.team_id,
            worker_id: None,
            run_id: None,
            source: None,
        })
    }

    #[tracing::instrument(name = "crm.feed.review_list", skip_all, fields(team_id = %origin.team), err)]
    async fn review_list(&self, origin: &FeedOrigin) -> Result<Vec<ReviewListed>, FeedError> {
        let items = self.reviews(origin).await?;
        let mut ids: Vec<Uuid> = items
            .iter()
            .filter(|item| item.pipeline_id.is_none())
            .flat_map(|item| item.candidates.iter().copied())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let labels = self
            .repo
            .contact_labels(origin.team, &ids)
            .await
            .map_err(internal)?;
        Ok(items
            .into_iter()
            .map(|item| {
                let contacts = if item.pipeline_id.is_some() {
                    Vec::new()
                } else {
                    item.candidates
                        .iter()
                        .map(|id| {
                            let label = labels
                                .iter()
                                .find(|(contact, _)| contact == id)
                                .and_then(|(_, label)| label.clone());
                            (*id, label)
                        })
                        .collect()
                };
                ReviewListed { item, contacts }
            })
            .collect())
    }

    #[tracing::instrument(name = "crm.feed.reviews", skip_all, fields(team_id = %origin.team), err)]
    async fn reviews(&self, origin: &FeedOrigin) -> Result<Vec<ReviewItem>, FeedError> {
        let access = self.team(origin).await?;
        let items = self
            .repo
            .open_reviews(origin.team, access.include_hidden())
            .await
            .map_err(internal)?;
        // An entry's item is for those who may change its pipeline.
        let viewer = Viewer {
            user_id: origin.user.clone(),
            acting_bot: None,
        };
        let mut editable = std::collections::HashMap::new();
        let mut seen = Vec::with_capacity(items.len());
        for item in items {
            if let Some(pipeline) = item.pipeline_id {
                let may = match editable.get(&pipeline) {
                    Some(may) => *may,
                    None => {
                        let may = self.entries.editable(&viewer, pipeline).await.is_ok();
                        editable.insert(pipeline, may);
                        may
                    }
                };
                if !may {
                    continue;
                }
            }
            seen.push(item);
        }
        Ok(seen)
    }

    #[tracing::instrument(name = "crm.feed.resolve_review", skip_all, fields(team_id = %origin.team, review_id = %id), err)]
    async fn resolve_review(
        &self,
        origin: &FeedOrigin,
        id: Uuid,
        resolution: ReviewResolution,
    ) -> Result<(), FeedError> {
        let access = self.team(origin).await?;
        let gone = || FeedError::Refused("This review item is not open.".to_owned());
        let item = self
            .repo
            .review(origin.team, id)
            .await
            .map_err(internal)?
            .filter(|item| item.status == "open")
            .ok_or_else(gone)?;
        // An item the person may not see is, to them, not there.
        let visible = match item.pipeline_id {
            Some(pipeline) => {
                let viewer = Viewer {
                    user_id: origin.user.clone(),
                    acting_bot: None,
                };
                self.entries.editable(&viewer, pipeline).await.is_ok()
            }
            None => {
                access.include_hidden()
                    || !self
                        .repo
                        .any_hidden(origin.team, &item.candidates)
                        .await
                        .map_err(internal)?
            }
        };
        if !visible {
            return Err(gone());
        }
        if resolution != ReviewResolution::Dismiss && item.kind != ReviewKind::Contact.as_ref() {
            return Err(FeedError::Invalid(
                "A pipeline entry's review item can only be dismissed: fix the pipeline, and \
                 the next run goes through."
                    .to_owned(),
            ));
        }
        let kept: Vec<Identity> = item
            .incoming
            .get("identities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|identity| {
                Some(Identity {
                    kind: identity.get("kind")?.as_str()?.parse().ok()?,
                    source: identity.get("source")?.as_str()?.to_owned(),
                    value: identity.get("value")?.as_str()?.to_owned(),
                })
            })
            .collect();
        let name = item
            .incoming
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let email = kept
            .iter()
            .find(|identity| identity.kind == IdentityKind::Email)
            .map(|identity| identity.value.clone());
        let by = origin.user.as_ref();
        let answer = match resolution {
            ReviewResolution::Dismiss => ReviewAnswer::Dismiss,
            ReviewResolution::UseContact { contact_id } => ReviewAnswer::Contact {
                contact: contact_id,
                identities: kept,
                name,
                personal: email.as_deref().is_some_and(personal),
                email,
                include_hidden: access.include_hidden(),
            },
            // A new person beside the ones it might have been. They take
            // what came in, except an email or outside id another contact
            // already holds, which stays with that contact.
            ReviewResolution::NewContact => ReviewAnswer::New(NewContact {
                name,
                personal: email.as_deref().is_some_and(personal),
                email,
                identities: kept,
                shared: true,
                confirmed_by: by.to_owned(),
                include_hidden: access.include_hidden(),
            }),
        };
        match self
            .repo
            .resolve_review(origin.team, id, by, &answer)
            .await
            .map_err(internal)?
        {
            Resolved::Done(_) => Ok(()),
            Resolved::NotOpen => Err(gone()),
            Resolved::NotTheirs | Resolved::Hidden => Err(unavailable()),
            Resolved::CrmOff => Err(crm_off()),
            Resolved::Raced => Err(FeedError::Refused(
                "This contact is being changed by something else right now; try again.".to_owned(),
            )),
        }
    }
}
