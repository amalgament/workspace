//! A CRM snapshot as plan rows: what each record becomes in the Macro CRM,
//! decided entirely from the snapshot so the write never reads the
//! provider again.
//!
//! Pipelines come first, then the companies and contacts they point at,
//! then deals. Each source pipeline becomes a company pipeline with the
//! source's stages; deals become its entries. Contacts' custom fields become
//! team contact properties of the same names (text), with the rest in a
//! Details property. Companies' own owners, links and custom fields go on
//! entries of a record list (a company pipeline named after the source),
//! since CRM companies hold only a name and domains.

use std::collections::{HashMap, HashSet};

use import_crm::model::{Company, Contact, Deal, DoNotContact, ObjectId, Property, Snapshot};
use serde::{Deserialize, Serialize};

use crate::domain::models::{ImportKind, ImportSource, NotionDecision, NotionPlanItem};
use crate::domain::ports::{
    CrmFieldKind, CrmRecordType, ImportError, NewCrmPipeline, PlanRow, Result,
};

mod merge;
mod without_email;
pub(super) use without_email::{
    COLUMNS as WITHOUT_EMAIL_COLUMNS, SOURCE_ID as WITHOUT_EMAIL_SOURCE_ID, TablePlan, TableRow,
};

/// Custom fields added to one pipeline at most; the rest go in Details.
pub(super) const MAX_CUSTOM_FIELDS: usize = 30;

/// The deal name field.
pub(super) const DEAL: &str = "Deal";
/// The standard stage field.
pub(super) const STAGE: &str = "Stage";
/// The standard owner field.
pub(super) const OWNER: &str = "Owner";
/// The standard amount field.
pub(super) const REVENUE: &str = "Revenue";
/// Values with no field of their own, as `Label: value` lines.
pub(super) const DETAILS: &str = "Details";
const CLOSE_DATE: &str = "Close date";
const STATUS: &str = "Status";
const CURRENCY: &str = "Currency";
const CONTACTS: &str = "Contacts";
const SOURCE: &str = "Source";

/// Field names a custom field may not take.
const RESERVED: &[&str] = &[
    "company",
    "contact",
    "stage",
    "owner",
    "revenue",
    "deal",
    "close date",
    "status",
    "currency",
    "contacts",
    "source",
    "details",
];

/// What one plan row writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub(super) enum CrmObject {
    /// A pipeline or record list to create.
    Pipeline(NewCrmPipeline),
    /// A company to find or create, and its record-list entry.
    Company(CompanyPlan),
    /// A contact to find or create, and its record-list entry.
    Contact(ContactPlan),
    /// A deal entry of a pipeline.
    Deal(DealPlan),
    /// The table of contacts without an email address, with their rows.
    Table(TablePlan),
}

/// Fields an entry fills, by name, and who owns its record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct EntryValues {
    /// Field name and value.
    pub values: Vec<(String, String)>,
    /// The owner's email, set on Owner only when they are a teammate.
    pub owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct CompanyPlan {
    /// The plan key of the record list its entry goes in.
    pub list: String,
    pub name: String,
    /// The bare domain the CRM keys the company by.
    pub domain: Option<String>,
    pub entry: EntryValues,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct ContactPlan {
    /// The plan key of the record list its entry goes in; only plans staged
    /// before contacts held their fields as properties have one.
    #[serde(default)]
    pub list: Option<String>,
    /// Its custom fields as contact properties: property name and text, the
    /// fields past [`MAX_CUSTOM_FIELDS`] in Details.
    #[serde(default)]
    pub properties: Vec<(String, String)>,
    pub name: String,
    pub email: Option<String>,
    /// The name for the email domain's company, should the team lack it.
    pub company_name: String,
    pub entry: EntryValues,
    /// Where the CRM says the person may be contacted, recorded before the
    /// contact is created; absent for a CRM that does not keep it.
    #[serde(default)]
    pub do_not_contact: Option<DoNotContact>,
    /// For a contact without an email address, the plan key of the table
    /// its row is in (CRM contacts are kept by email).
    #[serde(default)]
    pub without_email: Option<String>,
    /// That contact's row of the table, so a run that reuses a table made
    /// before can append the row when the table lacks it.
    #[serde(default)]
    pub without_email_row: Option<TableRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct DealPlan {
    /// The plan key of its pipeline.
    pub pipeline: String,
    /// Plan keys of its companies, primary first.
    pub companies: Vec<String>,
    /// Plan keys of its contacts and their emails.
    pub contacts: Vec<(String, String)>,
    pub entry: EntryValues,
    /// The deal name and stage, with everything else in Details: written
    /// when the CRM refuses a value of the full entry.
    pub fallback: Vec<(String, String)>,
    /// What its pipeline's entries track: its contact when the source's
    /// deals are per person, otherwise its company.
    #[serde(default = "tracks_companies")]
    pub tracks: CrmRecordType,
    /// The name of the table its contacts are in when every one of them
    /// lacks an email address, so it has no CRM contact to track.
    #[serde(default)]
    pub contacts_without_email: Option<String>,
}

/// What plans staged before deals could track contacts meant.
fn tracks_companies() -> CrmRecordType {
    CrmRecordType::Company
}

/// Plan metadata kept on each ledger row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CrmMeta {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub title: String,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub plan: NotionPlanItem,
    pub object: CrmObject,
}

// Plan keys are the ledger's foreign ids. A provider's record ids are
// unique only within its account (HubSpot's first pipeline is `default` in
// every portal), and teammates' copies are matched by source and foreign id,
// so every key names the snapshot's account.

/// The record list holding companies' own fields.
pub(super) fn company_list_key(account: &str) -> String {
    format!("list:{account}:companies")
}

/// The pipeline for deals whose pipeline the snapshot does not hold.
fn unsorted_deals_key(account: &str) -> String {
    format!("unsorted:{account}")
}

pub(super) fn company_key(account: &str, id: &ObjectId) -> String {
    format!("company:{account}:{}", id.as_str())
}

pub(super) fn contact_key(account: &str, id: &ObjectId) -> String {
    format!("contact:{account}:{}", id.as_str())
}

fn pipeline_key(account: &str, id: &ObjectId) -> String {
    format!("pipeline:{account}:{}", id.as_str())
}

fn deal_key(account: &str, id: &ObjectId) -> String {
    format!("deal:{account}:{}", id.as_str())
}

/// The bare host of a domain, URL or email address, lowercased, without
/// `www.`; `None` unless it looks like `acme.com`.
pub(super) fn bare_domain(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let rest = value
        .split_once("://")
        .map_or(value.as_str(), |(_, rest)| rest);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    let valid = labels.len() >= 2
        && labels
            .last()
            .is_some_and(|top| top.len() >= 2 && top.bytes().all(|c| c.is_ascii_alphabetic()))
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
    valid.then(|| host.to_owned())
}

fn email(value: Option<&str>) -> Option<String> {
    let email = value?.trim().to_ascii_lowercase();
    let (local, _) = email.split_once('@')?;
    (!local.is_empty() && bare_domain(&email).is_some()).then_some(email)
}

/// The custom fields one pipeline adds: labels in first-seen order, distinct
/// ignoring case, none reserved, at most [`MAX_CUSTOM_FIELDS`].
fn custom_fields<'a>(properties: impl Iterator<Item = &'a Property>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    for property in properties {
        let key = property.label.to_lowercase();
        if fields.len() < MAX_CUSTOM_FIELDS && !RESERVED.contains(&key.as_str()) && seen.insert(key)
        {
            fields.push(property.label.clone());
        }
    }
    fields
}

/// `properties` split between `fields` and Details lines.
fn spread(properties: &[Property], fields: &[String]) -> (Vec<(String, String)>, Vec<String>) {
    let mut values = Vec::new();
    let mut details = Vec::new();
    for property in properties {
        match fields
            .iter()
            .find(|field| field.eq_ignore_ascii_case(&property.label))
        {
            Some(field) if !values.iter().any(|(name, _)| name == field) => {
                values.push((field.clone(), property.value.clone()));
            }
            _ => details.push(format!("{}: {}", property.label, property.value)),
        }
    }
    (values, details)
}

fn with_details(mut values: Vec<(String, String)>, details: Vec<String>) -> Vec<(String, String)> {
    if !details.is_empty() {
        values.push((DETAILS.to_owned(), details.join("\n")));
    }
    values
}

fn record_fields(custom: &[String]) -> Vec<(String, CrmFieldKind)> {
    std::iter::once((SOURCE.to_owned(), CrmFieldKind::Link))
        .chain(custom.iter().map(|name| (name.clone(), CrmFieldKind::Text)))
        .chain(std::iter::once((DETAILS.to_owned(), CrmFieldKind::Text)))
        .collect()
}

fn record_entry(
    url: Option<&String>,
    properties: &[Property],
    custom: &[String],
    owner: Option<String>,
) -> EntryValues {
    let (values, details) = spread(properties, custom);
    EntryValues {
        values: with_details(
            url.map(|url| (SOURCE.to_owned(), url.clone()))
                .into_iter()
                .chain(values)
                .collect(),
            details,
        ),
        owner,
    }
}

/// A contact's custom fields as property values, the rest in Details.
fn contact_properties(properties: &[Property], custom: &[String]) -> Vec<(String, String)> {
    let (values, details) = spread(properties, custom);
    with_details(values, details)
}

struct Planner<'a> {
    source: ImportSource,
    snapshot: &'a Snapshot,
    shared: bool,
    owners: HashMap<&'a str, String>,
    rows: Vec<PlanRow>,
    /// What the plan tells the person beyond the snapshot's own warnings.
    warnings: Vec<String>,
    /// The name of the table of contacts without email, when there is one.
    without_email: Option<String>,
}

impl Planner<'_> {
    fn owner(&self, id: Option<&ObjectId>) -> Option<String> {
        self.owners.get(id?.as_str()).cloned()
    }

    fn push(
        &mut self,
        kind: ImportKind,
        key: String,
        parent: Option<String>,
        title: String,
        url: Option<String>,
        object: CrmObject,
    ) -> Result<()> {
        let plan = NotionPlanItem {
            decision: Some(NotionDecision::Copy),
            reason: None,
            path: Vec::new(),
            rows: None,
            sample_titles: Vec::new(),
            task_fields: None,
            shared: self.shared,
            shared_reason: None,
            shareable: false,
            already_imported: None,
        };
        self.rows.push(PlanRow {
            kind,
            foreign_id: key,
            parent_foreign_id: parent,
            metadata: serde_json::to_value(CrmMeta {
                warnings: Vec::new(),
                title,
                url,
                summary: None,
                plan,
                object,
            })?,
        });
        Ok(())
    }

    fn list(&mut self, key: &str, record_type: CrmRecordType, custom: &[String]) -> Result<()> {
        let name = format!(
            "{} {}",
            self.source.label(),
            match record_type {
                CrmRecordType::Company => "companies",
                CrmRecordType::Contact => "contacts",
            }
        );
        self.push(
            ImportKind::CrmPipeline,
            key.to_owned(),
            None,
            name.clone(),
            None,
            CrmObject::Pipeline(NewCrmPipeline {
                name,
                record_type,
                stages: Vec::new(),
                fields: record_fields(custom),
                team: self.shared,
            }),
        )
    }

    /// A company's domain: its own, or else the commonest domain among its
    /// contacts' emails.
    fn company_domain(&self, company: &Company) -> Option<String> {
        if let Some(domain) = company.domain.as_deref().and_then(bare_domain) {
            return Some(domain);
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for contact in &self.snapshot.contacts {
            if contact.companies.contains(&company.id)
                && let Some(domain) = email(contact.email.as_deref())
                    .as_deref()
                    .and_then(bare_domain)
            {
                *counts.entry(domain).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by(|(a, x), (b, y)| x.cmp(y).then_with(|| b.cmp(a)))
            .map(|(domain, _)| domain)
    }

    fn companies(&mut self, domains: &HashMap<&ObjectId, Option<String>>) -> Result<()> {
        let snapshot = self.snapshot;
        if snapshot.companies.is_empty() {
            return Ok(());
        }
        let custom = custom_fields(snapshot.companies.iter().flat_map(|c| &c.properties));
        let account = snapshot.account.as_str();
        let list = company_list_key(account);
        self.list(&list, CrmRecordType::Company, &custom)?;
        for company in &snapshot.companies {
            let entry = record_entry(
                company.url.as_ref(),
                &company.properties,
                &custom,
                self.owner(company.owner.as_ref()),
            );
            self.push(
                ImportKind::CrmCompany,
                company_key(account, &company.id),
                None,
                company.name.clone(),
                company.url.clone(),
                CrmObject::Company(CompanyPlan {
                    list: list.clone(),
                    name: company.name.clone(),
                    domain: domains.get(&company.id).cloned().flatten(),
                    entry,
                }),
            )?;
        }
        Ok(())
    }

    fn contact_company_name(
        &self,
        contact: &Contact,
        email: &str,
        domains: &HashMap<&ObjectId, Option<String>>,
    ) -> String {
        let domain = bare_domain(email).unwrap_or_default();
        contact
            .companies
            .iter()
            .find(|id| domains.get(id).cloned().flatten().as_deref() == Some(domain.as_str()))
            .and_then(|id| {
                self.snapshot
                    .companies
                    .iter()
                    .find(|company| &company.id == id)
            })
            .map_or(domain, |company| company.name.clone())
    }

    fn contacts(&mut self, domains: &HashMap<&ObjectId, Option<String>>) -> Result<()> {
        let snapshot = self.snapshot;
        if snapshot.contacts.is_empty() {
            return Ok(());
        }
        let custom = custom_fields(snapshot.contacts.iter().flat_map(|c| &c.properties));
        let account = snapshot.account.as_str();
        let name_of = |contact: &Contact| {
            contact
                .name
                .clone()
                .or_else(|| email(contact.email.as_deref()))
                .unwrap_or_else(|| format!("Contact {}", contact.id.as_str()))
        };
        let duplicates = merge::duplicates(
            snapshot
                .contacts
                .iter()
                .filter_map(|contact| Some((email(contact.email.as_deref())?, contact))),
        );
        for (address, group) in &duplicates {
            let names: Vec<String> = group.iter().map(|contact| name_of(contact)).collect();
            self.warnings.push(format!(
                "{} {} contacts share the email {address} ({}); they are one contact in Macro, \
                 keeping every value, tag, task and deal of each.",
                group.len(),
                self.source.label(),
                names.join(", ")
            ));
        }
        let table_rows: Vec<TableRow> = snapshot
            .contacts
            .iter()
            .filter(|contact| email(contact.email.as_deref()).is_none())
            .map(|contact| without_email::row(snapshot, contact, &name_of(contact)))
            .collect();
        let table = (!table_rows.is_empty()).then(|| without_email::table_key(account));
        if let Some(key) = &table {
            let name = without_email::table_name(self.source.label());
            self.warnings.push(format!(
                "{} {} contacts have no email address. CRM contacts are kept by email, so \
                 they are in the table {name} with all their fields, source ids and deals.",
                table_rows.len(),
                self.source.label()
            ));
            self.push(
                ImportKind::CrmPipeline,
                key.clone(),
                None,
                name.clone(),
                None,
                CrmObject::Table(TablePlan {
                    name: name.clone(),
                    rows: table_rows,
                    do_not_contact: snapshot
                        .contacts
                        .iter()
                        .filter(|contact| email(contact.email.as_deref()).is_none())
                        .filter_map(|contact| contact.do_not_contact.clone())
                        .collect(),
                }),
            )?;
            self.without_email = Some(name);
        }
        for contact in &snapshot.contacts {
            let address = email(contact.email.as_deref());
            let name = name_of(contact);
            let company_name = address
                .as_deref()
                .map(|email| self.contact_company_name(contact, email, domains))
                .unwrap_or_default();
            let group = address.as_ref().and_then(|address| {
                duplicates
                    .iter()
                    .find(|(email, _)| email == address)
                    .map(|(_, group)| group)
            });
            // A duplicate's values are merged into the first record with its
            // email, which writes the one contact's properties; the duplicate
            // keeps its own row for its do-not-contact and deals.
            let properties = match group {
                Some(group) if group.first().is_some_and(|first| first.id != contact.id) => {
                    Vec::new()
                }
                Some(group) => contact_properties(&merge::properties(group), &custom),
                None => contact_properties(&contact.properties, &custom),
            };
            self.push(
                ImportKind::CrmContact,
                contact_key(account, &contact.id),
                None,
                name.clone(),
                contact.url.clone(),
                CrmObject::Contact(ContactPlan {
                    list: None,
                    properties,
                    name,
                    email: address.clone(),
                    company_name,
                    entry: EntryValues::default(),
                    do_not_contact: contact.do_not_contact.clone(),
                    without_email: table.clone().filter(|_| address.is_none()),
                    without_email_row: table
                        .as_ref()
                        .filter(|_| address.is_none())
                        .map(|_| without_email::row(snapshot, contact, &name_of(contact))),
                }),
            )?;
        }
        Ok(())
    }

    fn deal(
        &self,
        deal: &Deal,
        pipeline: String,
        tracks: CrmRecordType,
        stages: &[String],
        custom: &[String],
    ) -> DealPlan {
        let stage = deal.stage.as_ref().and_then(|stage| {
            self.snapshot
                .pipelines
                .iter()
                .flat_map(|pipeline| &pipeline.stages)
                .find(|candidate| &candidate.id == stage)
                .map(|stage| stage.name.clone())
        });
        let contacts: Vec<(String, String)> = deal
            .contacts
            .iter()
            .filter_map(|id| {
                let contact = self.snapshot.contacts.iter().find(|c| &c.id == id)?;
                Some((
                    contact_key(&self.snapshot.account, id),
                    email(contact.email.as_deref())?,
                ))
            })
            .collect();
        let (custom_values, mut details) = spread(&deal.properties, custom);
        let mut standard = vec![(DEAL.to_owned(), deal.name.clone())];
        match &stage {
            Some(stage) if stages.iter().any(|known| known.eq_ignore_ascii_case(stage)) => {
                standard.push((STAGE.to_owned(), stage.clone()));
            }
            Some(stage) => details.insert(0, format!("Stage: {stage}")),
            None => {}
        }
        let optional = [
            (REVENUE, deal.amount.map(|amount| amount.to_string())),
            (CLOSE_DATE, deal.close_date.clone()),
            (STATUS, deal.status.clone()),
            (CURRENCY, deal.currency.clone()),
            (
                CONTACTS,
                (!contacts.is_empty()).then(|| {
                    contacts
                        .iter()
                        .map(|(_, email)| email.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }),
            ),
            (SOURCE, deal.url.clone()),
        ];
        let others: Vec<(String, String)> = optional
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?)))
            .chain(custom_values)
            .collect();
        let fallback_details: Vec<String> = others
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .chain(details.iter().cloned())
            .collect();
        let contacts_without_email = self
            .without_email
            .clone()
            .filter(|_| !deal.contacts.is_empty() && contacts.is_empty());
        DealPlan {
            pipeline,
            companies: deal
                .companies
                .iter()
                .map(|id| company_key(&self.snapshot.account, id))
                .collect(),
            contacts,
            entry: EntryValues {
                values: with_details(standard.iter().cloned().chain(others).collect(), details),
                owner: self.owner(deal.owner.as_ref()),
            },
            fallback: with_details(standard, fallback_details),
            tracks,
            contacts_without_email,
        }
    }

    fn deals(&mut self) -> Result<()> {
        let snapshot = self.snapshot;
        let known: HashSet<&ObjectId> = snapshot.pipelines.iter().map(|p| &p.id).collect();
        let unsorted = snapshot
            .deals
            .iter()
            .any(|deal| deal.pipeline.as_ref().is_none_or(|id| !known.contains(id)));
        let mut pipelines: Vec<(String, String, Vec<String>, Vec<&Deal>)> = snapshot
            .pipelines
            .iter()
            .map(|pipeline| {
                let mut seen = HashSet::new();
                let stages = pipeline
                    .stages
                    .iter()
                    .map(|stage| stage.name.trim().to_owned())
                    .filter(|stage| !stage.is_empty() && seen.insert(stage.to_lowercase()))
                    .collect();
                let deals = snapshot
                    .deals
                    .iter()
                    .filter(|deal| deal.pipeline.as_ref() == Some(&pipeline.id))
                    .collect();
                (
                    pipeline_key(&snapshot.account, &pipeline.id),
                    pipeline.name.clone(),
                    stages,
                    deals,
                )
            })
            .collect();
        if unsorted {
            pipelines.push((
                unsorted_deals_key(&snapshot.account),
                format!("{} deals", self.source.label()),
                Vec::new(),
                snapshot
                    .deals
                    .iter()
                    .filter(|deal| deal.pipeline.as_ref().is_none_or(|id| !known.contains(id)))
                    .collect(),
            ));
        }
        let fields = [
            (DEAL, CrmFieldKind::Text),
            (CLOSE_DATE, CrmFieldKind::Date),
            (STATUS, CrmFieldKind::Text),
            (CURRENCY, CrmFieldKind::Text),
            (CONTACTS, CrmFieldKind::Text),
            (SOURCE, CrmFieldKind::Link),
        ];
        let companies: HashSet<&ObjectId> = snapshot.companies.iter().map(|c| &c.id).collect();
        for (key, name, stages, deals) in pipelines {
            let custom = custom_fields(deals.iter().flat_map(|deal| &deal.properties));
            // Deals that name no company the snapshot holds are per person
            // (a borrower, not an account): their entries track the contact
            // rather than a stand-in company.
            let tracks = if !deals.is_empty()
                && deals
                    .iter()
                    .all(|deal| !deal.companies.iter().any(|id| companies.contains(id)))
            {
                CrmRecordType::Contact
            } else {
                CrmRecordType::Company
            };
            self.push(
                ImportKind::CrmPipeline,
                key.clone(),
                None,
                name.clone(),
                None,
                CrmObject::Pipeline(NewCrmPipeline {
                    name,
                    record_type: tracks,
                    stages: stages.clone(),
                    fields: fields
                        .iter()
                        .map(|(name, kind)| ((*name).to_owned(), *kind))
                        .chain(custom.iter().map(|name| (name.clone(), CrmFieldKind::Text)))
                        .chain(std::iter::once((DETAILS.to_owned(), CrmFieldKind::Text)))
                        .collect(),
                    team: self.shared,
                }),
            )?;
            for deal in deals {
                let plan = self.deal(deal, key.clone(), tracks, &stages, &custom);
                self.push(
                    ImportKind::CrmDeal,
                    deal_key(&snapshot.account, &deal.id),
                    Some(key.clone()),
                    deal.name.clone(),
                    deal.url.clone(),
                    CrmObject::Deal(plan),
                )?;
            }
        }
        Ok(())
    }
}

/// Every record of `snapshot` as a plan row to copy. `shared` makes the
/// pipelines the import creates editable by the team.
pub(super) fn rows(
    source: ImportSource,
    snapshot: &Snapshot,
    shared: bool,
) -> Result<Vec<PlanRow>> {
    if snapshot.account.trim().is_empty() {
        return Err(ImportError::Other(anyhow::anyhow!(
            "the CRM snapshot does not name its account"
        )));
    }
    let mut planner = Planner {
        source,
        snapshot,
        shared,
        owners: snapshot
            .owners
            .iter()
            .filter_map(|owner| Some((owner.id.as_str(), email(owner.email.as_deref())?)))
            .collect(),
        rows: Vec::new(),
        warnings: Vec::new(),
        without_email: None,
    };
    let domains: HashMap<&ObjectId, Option<String>> = snapshot
        .companies
        .iter()
        .map(|company| (&company.id, planner.company_domain(company)))
        .collect();
    planner.companies(&domains)?;
    planner.contacts(&domains)?;
    planner.deals()?;
    // Pipelines and lists first: the write creates them before the records
    // whose entries they hold.
    let mut rows = planner.rows;
    let warnings: Vec<String> = snapshot
        .warnings
        .iter()
        .cloned()
        .chain(planner.warnings)
        .collect();
    rows.sort_by_key(|row| match row.kind {
        ImportKind::CrmPipeline => 0,
        ImportKind::CrmCompany => 1,
        ImportKind::CrmContact => 2,
        _ => 3,
    });
    if let Some(first) = rows.first_mut() {
        let mut meta: CrmMeta = serde_json::from_value(first.metadata.clone())?;
        meta.warnings = warnings;
        first.metadata = serde_json::to_value(meta)?;
    }
    Ok(rows)
}
