//! A synthetic HighLevel location behind Composio's `highlevel_mcp` tools,
//! rendered from the shared fixture `fixtures/gohighlevel.json` (copied from
//! the import-tests fixtures; each record there names its expected outcome).
//!
//! Records follow HighLevel's documented API v2 shapes (the OpenAPI specs at
//! <https://github.com/GoHighLevel/highlevel-api-docs>): contacts carry
//! `customFields` as `{ id, value }`, opportunities as `{ id, fieldValue }`
//! (a string, object or array), and the contacts and opportunities pages a
//! `meta` with `total`, `nextPageUrl`, `startAfter` and `startAfterId`.
//! A checked box is sent as `["Yes"]`, which the spec (a string value) does
//! not show; it is plausible, not verified against a live location.
//!
//! The tool answer's envelope is not documented (the toolkit's output
//! schemas are empty), so [`Envelope`] picks one of the shapes our reader
//! is meant to accept, and [`Fault`]s inject a rate limit or an error on a
//! chosen page.

use std::collections::HashMap;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// The location id the fixture's account is connected for.
pub const LOCATION_ID: &str = "loc_fx_0001";

/// The tool slugs our reader runs.
pub mod tools {
    /// Custom field definitions.
    pub const CUSTOM_FIELDS: &str = "HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS";
    /// Pipelines.
    pub const PIPELINES: &str = "HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES";
    /// A page of contacts.
    pub const CONTACTS: &str = "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS";
    /// A page of opportunities.
    pub const OPPORTUNITIES: &str = "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY";
    /// One contact's tasks.
    pub const TASKS: &str = "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS";
}

/// The shared synthetic GoHighLevel fixture (`fixtures/gohighlevel.json`):
/// every record with the outcome the import is expected to give it.
pub fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/gohighlevel.json"))
        .unwrap_or_else(|error| panic!("fixtures/gohighlevel.json: {error}"))
}

/// The first record's paging timestamp.
const EPOCH_MS: u64 = 1_767_225_600_000;

/// A fixture contact's HighLevel id.
pub fn contact_id(key: &str) -> String {
    format!("con_{key}")
}

/// A fixture field's HighLevel id.
pub fn field_id(key: &str) -> String {
    format!("cf_{key}")
}

/// A fixture field's HighLevel `fieldKey`.
pub fn field_key(model: &str, key: &str) -> String {
    format!("{model}.{key}")
}

/// HighLevel's `dataType` for a fixture field type.
fn data_type(kind: &str) -> &'static str {
    match kind {
        "number" => "NUMERICAL",
        "date" => "DATE",
        "dropdown" => "SINGLE_OPTIONS",
        "checkbox" => "CHECKBOX",
        _ => "TEXT",
    }
}

/// A fixture value as HighLevel sends it: a checked box as `["Yes"]`
/// (plausible, not verified), everything else as given.
fn wire(value: &Value) -> Value {
    match value {
        Value::Bool(true) => json!(["Yes"]),
        Value::Bool(false) => json!([]),
        other => other.clone(),
    }
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The fixture rendered as HighLevel API v2 records.
#[derive(Debug, Clone)]
struct Records {
    fields: Vec<Value>,
    pipelines: Vec<Value>,
    /// (id, paging timestamp, record)
    contacts: Vec<(String, u64, Value)>,
    /// (id, paging timestamp, record, custom values)
    opportunities: Vec<(String, u64, Value, Vec<(String, Value)>)>,
    tasks: HashMap<String, Vec<Value>>,
}

impl Records {
    fn from_fixture(fixture: &Value) -> Self {
        let mut fields = Vec::new();
        for model in ["contact", "opportunity"] {
            for field in fixture["custom_fields"][model]
                .as_array()
                .into_iter()
                .flatten()
            {
                let key = str_of(field, "key");
                fields.push(json!({
                    "id": field_id(key),
                    "name": str_of(field, "name"),
                    "fieldKey": field_key(model, key),
                    "dataType": data_type(str_of(field, "type")),
                    "model": model,
                    "picklistOptions": field.get("options").cloned().unwrap_or_default(),
                    "locationId": LOCATION_ID,
                }));
            }
        }
        let stage_id = |pipeline: &str, stage: usize| format!("stage_{pipeline}_{stage}");
        let pipelines = fixture["pipelines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|pipeline| {
                let key = str_of(pipeline, "key");
                let names: Vec<Value> = pipeline["stages"].as_array().cloned().unwrap_or_default();
                // Listed last first, so the reader must order them by position.
                let stages: Vec<Value> = names
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(position, name)| json!({ "id": stage_id(key, position), "name": name, "position": position }))
                    .collect();
                json!({ "id": format!("pipe_{key}"), "name": str_of(pipeline, "name"), "stages": stages, "locationId": LOCATION_ID })
            })
            .collect();
        let custom = |values: &Value| -> Vec<(String, Value)> {
            values
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| (field_id(key), wire(value)))
                .collect()
        };
        let channels = |dnd: &Value| {
            let mut settings = serde_json::Map::new();
            let status = |blocked: bool| json!({ "status": if blocked { "active" } else { "inactive" }, "message": "", "code": "" });
            settings.insert("Email".into(), status(dnd["email"] == true));
            settings.insert("SMS".into(), status(dnd["sms"] == true));
            if dnd["all_channels_stated_inactive"] == true {
                settings.insert("Call".into(), status(false));
                settings.insert("WhatsApp".into(), status(false));
            }
            Value::Object(settings)
        };
        let contacts = fixture["contacts"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, contact)| {
                let id = contact_id(str_of(contact, "key"));
                let record = json!({
                    "id": id,
                    "locationId": LOCATION_ID,
                    "contactName": contact["name"],
                    "firstName": contact["first_name"],
                    "lastName": contact["last_name"],
                    "email": contact["email"],
                    "phone": contact["phone"],
                    "tags": contact["tags"],
                    "dateAdded": format!("2026-01-{:02}T10:00:00.000Z", index % 28 + 1),
                    "customFields": custom(&contact["custom"]).into_iter()
                        .map(|(id, value)| json!({ "id": id, "value": value })).collect::<Vec<_>>(),
                    "dnd": false,
                    "dndSettings": channels(&contact["dnd"]),
                });
                (id, EPOCH_MS + index as u64 * 60_000, record)
            })
            .collect();
        let pipeline_stage = |pipeline: &str, stage: &str| {
            fixture["pipelines"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|found| found["key"] == pipeline)
                .and_then(|found| {
                    found["stages"]
                        .as_array()?
                        .iter()
                        .position(|name| name == stage)
                })
                .map(|position| stage_id(pipeline, position))
                .unwrap_or_default()
        };
        let opportunities = fixture["opportunities"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, opp)| {
                let id = format!("opp_{}", str_of(opp, "key"));
                let pipeline = str_of(opp, "pipeline");
                let contact = str_of(opp, "contact");
                let found = fixture["contacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|found| found["key"] == contact)
                    .cloned()
                    .unwrap_or_default();
                let record = json!({
                    "id": id,
                    "name": opp["name"],
                    "monetaryValue": opp["monetary_value"],
                    "pipelineId": format!("pipe_{pipeline}"),
                    "pipelineStageId": pipeline_stage(pipeline, str_of(opp, "stage")),
                    "status": opp["status"],
                    "source": "Referral",
                    "contactId": contact_id(contact),
                    "locationId": LOCATION_ID,
                    "contact": { "id": contact_id(contact), "name": found["name"], "email": found["email"] },
                });
                (id, EPOCH_MS + index as u64 * 90_000, record, custom(&opp["custom"]))
            })
            .collect();
        let mut tasks: HashMap<String, Vec<Value>> = HashMap::new();
        for task in fixture["tasks"].as_array().into_iter().flatten() {
            let contact = contact_id(str_of(task, "contact"));
            tasks.entry(contact.clone()).or_default().push(json!({
                "id": format!("task_{}", str_of(task, "key")),
                "title": task["title"],
                "body": task["body"],
                "dueDate": format!("{}T15:00:00.000Z", str_of(task, "due_date")),
                "completed": task["completed"],
                "contactId": contact,
            }));
        }
        Self {
            fields,
            pipelines,
            contacts,
            opportunities,
            tasks,
        }
    }
}

/// How opportunity custom field values are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpportunityValues {
    /// `{ "id", "fieldValue" }`, as HighLevel's spec documents.
    FieldValue,
    /// `{ "id", "fieldValueString" | "fieldValueNumber" }`, a typed shape
    /// some HighLevel payloads use (not in the spec; unverified for search).
    Typed,
}

/// The envelope a `highlevel_mcp` tool's `data` wraps HighLevel's JSON in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Envelope {
    /// HighLevel's JSON as `data` itself.
    Bare,
    /// `{ "data": json }`.
    Data,
    /// `{ "response_data": json }`.
    ResponseData,
    /// An MCP result: `{ "content": [{ "type": "text", "text": "<json>" }] }`.
    McpText,
    /// `{ "structuredContent": json, "content": [...] }`.
    StructuredContent,
    /// The JSON as a string.
    JsonText,
    /// `{ "result": { "body": json } }`.
    ResultBody,
}

impl Envelope {
    /// Every shape.
    pub const ALL: [Self; 7] = [
        Self::Bare,
        Self::Data,
        Self::ResponseData,
        Self::McpText,
        Self::StructuredContent,
        Self::JsonText,
        Self::ResultBody,
    ];

    /// `json` wrapped in this envelope.
    pub fn wrap(self, json: Value) -> Value {
        let text = || json.to_string();
        match self {
            Self::Bare => json,
            Self::Data => json!({ "data": json }),
            Self::ResponseData => json!({ "response_data": json }),
            Self::McpText => {
                json!({ "content": [{ "type": "text", "text": text() }], "isError": false })
            }
            Self::StructuredContent => {
                json!({ "content": [{ "type": "text", "text": text() }], "structuredContent": json })
            }
            Self::JsonText => Value::String(text()),
            Self::ResultBody => json!({ "result": { "body": json } }),
        }
    }
}

/// What a [`Fault`] answers instead of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaultKind {
    /// The tool failed saying HighLevel answered 429.
    RateLimitedTool,
    /// The tool succeeded but its answer holds HighLevel's 429.
    RateLimitedInEnvelope,
    /// The tool failed with this message.
    ToolError(String),
    /// Composio itself answered this HTTP status.
    ComposioStatus(u16),
}

/// An answer injected on a tool's page (0-based; tools that do not page
/// count every call as page 0), `times` times.
#[derive(Debug, Clone)]
pub struct Fault {
    /// The tool slug.
    pub tool: &'static str,
    /// The page.
    pub page: usize,
    /// What it answers.
    pub kind: FaultKind,
    /// How many more times.
    pub times: usize,
}

/// A tool's answer.
#[derive(Debug)]
pub enum ToolReply {
    /// Composio's execute answer.
    Answer {
        /// Whether the tool succeeded.
        successful: bool,
        /// What it returned.
        data: Value,
        /// Its error.
        error: Option<String>,
    },
    /// Composio refused with this status and body.
    Refused(u16, Value),
}

impl IntoResponse for ToolReply {
    fn into_response(self) -> Response {
        match self {
            Self::Answer {
                successful,
                data,
                error,
            } => axum::Json(json!({
                "data": data,
                "successful": successful,
                "error": error,
                "log_id": "log_fake",
            }))
            .into_response(),
            Self::Refused(status, body) => (
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                axum::Json(body),
            )
                .into_response(),
        }
    }
}

/// The location as the fake serves it.
#[derive(Debug, Clone)]
pub struct GhlLocation {
    /// Its records, rendered from [`fixture`].
    records: Records,
    /// The tool answer envelope.
    pub envelope: Envelope,
    /// The opportunity custom field shape.
    pub opportunity_values: OpportunityValues,
    /// Contacts per page.
    pub contacts_page: usize,
    /// Opportunities per page.
    pub opportunities_page: usize,
    /// Injected answers.
    pub faults: Vec<Fault>,
}

impl Default for GhlLocation {
    fn default() -> Self {
        Self {
            records: Records::from_fixture(&fixture()),
            envelope: Envelope::Data,
            opportunity_values: OpportunityValues::FieldValue,
            contacts_page: 20,
            opportunities_page: 10,
            faults: Vec::new(),
        }
    }
}

/// One page of `items` after `start_after_id`, with HighLevel's `meta`.
fn page(
    key: &str,
    items: Vec<(String, u64, Value)>,
    size: usize,
    start_after_id: Option<&str>,
) -> (usize, Value) {
    let start = start_after_id
        .and_then(|id| items.iter().position(|(item, _, _)| item == id))
        .map_or(0, |at| at + 1);
    let end = (start + size).min(items.len());
    let number = start / size.max(1);
    let more = end < items.len();
    let last = items.get(end.saturating_sub(1)).filter(|_| end > start);
    let meta = json!({
        "total": items.len(),
        "currentPage": number + 1,
        "nextPage": more.then_some(number + 2),
        "startAfterId": last.map(|(id, _, _)| id.clone()),
        "startAfter": last.map(|(_, at, _)| *at),
        "nextPageUrl": more.then(|| format!(
            "https://services.leadconnectorhq.com/{key}/?locationId={LOCATION_ID}&startAfter={}&startAfterId={}",
            last.map_or(0, |(_, at, _)| *at),
            last.map_or("", |(id, _, _)| id.as_str()),
        )),
    });
    let slice: Vec<Value> = items[start..end]
        .iter()
        .map(|(_, _, item)| item.clone())
        .collect();
    (number, json!({ key: slice, "meta": meta }))
}

impl GhlLocation {
    /// With tool answers wrapped in `envelope`.
    pub fn with_envelope(mut self, envelope: Envelope) -> Self {
        self.envelope = envelope;
        self
    }

    /// With opportunity custom fields sent in `shape`.
    pub fn with_opportunity_values(mut self, shape: OpportunityValues) -> Self {
        self.opportunity_values = shape;
        self
    }

    /// With `fault` injected.
    pub fn with_fault(mut self, fault: Fault) -> Self {
        self.faults.push(fault);
        self
    }

    /// Run `tool` with `arguments`.
    pub fn execute(&mut self, tool: &str, arguments: &Value) -> ToolReply {
        let after = arguments.get("query_startAfterId").and_then(Value::as_str);
        let records = &self.records;
        let (number, answer) = match tool {
            tools::CUSTOM_FIELDS => (0, json!({ "customFields": records.fields })),
            tools::PIPELINES => (0, json!({ "pipelines": records.pipelines })),
            tools::CONTACTS => page(
                "contacts",
                records.contacts.clone(),
                self.contacts_page,
                after,
            ),
            tools::OPPORTUNITIES => {
                let shape = self.opportunity_values;
                let items = records
                    .opportunities
                    .iter()
                    .map(|(id, at, record, custom)| {
                        let mut record = record.clone();
                        record["customFields"] = custom
                            .iter()
                            .map(|(field, value)| match (shape, value) {
                                (OpportunityValues::FieldValue, value) => {
                                    json!({ "id": field, "fieldValue": value })
                                }
                                (OpportunityValues::Typed, Value::Number(number)) => {
                                    json!({ "id": field, "fieldValueNumber": number })
                                }
                                (OpportunityValues::Typed, Value::Array(items)) => {
                                    json!({ "id": field, "fieldValueArray": items })
                                }
                                (OpportunityValues::Typed, value) => {
                                    json!({ "id": field, "fieldValueString": value })
                                }
                            })
                            .collect();
                        (id.clone(), *at, record)
                    })
                    .collect();
                page("opportunities", items, self.opportunities_page, after)
            }
            tools::TASKS => {
                let contact = arguments
                    .get("path_contactId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                (
                    0,
                    json!({ "tasks": records.tasks.get(contact).cloned().unwrap_or_default() }),
                )
            }
            _ => {
                return ToolReply::Refused(
                    404,
                    json!({ "error": { "message": format!("Tool {tool} not found"), "status": 404 } }),
                );
            }
        };
        if let Some(fault) = self
            .faults
            .iter_mut()
            .find(|fault| fault.tool == tool && fault.page == number && fault.times > 0)
        {
            fault.times -= 1;
            return match &fault.kind {
                FaultKind::RateLimitedTool => ToolReply::Answer {
                    successful: false,
                    data: json!({}),
                    error: Some("HighLevel API error 429: Too Many Requests".into()),
                },
                FaultKind::RateLimitedInEnvelope => ToolReply::Answer {
                    successful: true,
                    data: self
                        .envelope
                        .wrap(json!({ "statusCode": 429, "message": "Too many requests" })),
                    error: None,
                },
                FaultKind::ToolError(message) => ToolReply::Answer {
                    successful: false,
                    data: json!({}),
                    error: Some(message.clone()),
                },
                FaultKind::ComposioStatus(status) => ToolReply::Refused(
                    *status,
                    json!({ "error": { "message": "Composio failed", "status": status } }),
                ),
            };
        }
        ToolReply::Answer {
            successful: true,
            data: self.envelope.wrap(answer),
            error: None,
        }
    }
}
