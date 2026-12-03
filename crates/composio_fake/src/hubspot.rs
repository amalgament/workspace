//! A synthetic HubSpot portal behind Composio's proxy, rendered from the
//! shared fixture `fixtures/hubspot.json`: the CRM v3 reads our HubSpot
//! reader makes (`account-info`, owners, properties, deal pipelines, and
//! paged companies, contacts and deals with associations), in HubSpot's
//! documented shapes. HubSpot keeps one contact per email, so the
//! fixture's duplicate records (`duplicate_of`) are not served.

use serde_json::{Value, json};

/// The portal id.
pub const PORTAL_ID: u64 = 777_001;

/// The shared synthetic HubSpot fixture: every record with the outcome the
/// import is expected to give it.
pub fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/hubspot.json"))
        .unwrap_or_else(|error| panic!("fixtures/hubspot.json: {error}"))
}

/// A fixture contact's HubSpot id (its 1-based position plus 2000). A
/// duplicate is the contact it duplicates, as HubSpot keeps one per email.
pub fn contact_id(fixture: &Value, key: &str) -> Option<String> {
    let contacts = fixture["contacts"].as_array()?;
    let contact = contacts.iter().find(|contact| contact["key"] == key)?;
    let key = contact["duplicate_of"].as_str().unwrap_or(key);
    contacts
        .iter()
        .position(|contact| contact["key"] == key)
        .map(|index| (2001 + index).to_string())
}

/// A fixture value as HubSpot stores it: an enumeration by its internal
/// (lowercase) name, a boolean checkbox as `true`/`false`, numbers as text.
fn stored(kind: &str, value: &Value) -> Value {
    match (kind, value) {
        (_, Value::Bool(flag)) => json!(flag.to_string()),
        ("dropdown", Value::String(text)) => json!(text.to_ascii_lowercase()),
        (_, Value::Number(number)) => json!(number.to_string()),
        (_, other) => other.clone(),
    }
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The portal as the fake serves it.
#[derive(Debug, Clone)]
pub struct HubSpotPortal {
    /// Records per page.
    pub page: usize,
    fixture: Value,
}

impl Default for HubSpotPortal {
    fn default() -> Self {
        Self {
            page: 20,
            fixture: fixture(),
        }
    }
}

impl HubSpotPortal {
    /// Custom property definitions of `model` (`contact` or `deal`).
    fn custom(&self, model: &str) -> Vec<(String, String, String)> {
        self.fixture["custom_fields"][model]
            .as_array()
            .into_iter()
            .flatten()
            .map(|field| {
                (
                    str_of(field, "key").to_owned(),
                    str_of(field, "name").to_owned(),
                    str_of(field, "type").to_owned(),
                )
            })
            .collect()
    }

    /// A record's custom properties as HubSpot stores them, its fixture key
    /// in `fx_fixture_key`.
    fn properties(&self, model: &str, record: &Value) -> serde_json::Map<String, Value> {
        let mut properties = serde_json::Map::new();
        for (key, _, kind) in self.custom(model) {
            if key == "fx_fixture_key" {
                properties.insert(key, record["key"].clone());
            } else if let Some(value) = record["custom"].get(&key) {
                properties.insert(key, stored(&kind, value));
            }
        }
        properties
    }

    fn contacts(&self) -> Vec<Value> {
        self.fixture["contacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|contact| contact["duplicate_of"].is_null())
            .map(|contact| {
                let mut properties = self.properties("contact", contact);
                properties.insert("firstname".into(), contact["first_name"].clone());
                properties.insert("lastname".into(), contact["last_name"].clone());
                properties.insert("email".into(), contact["email"].clone());
                json!({
                    "id": contact_id(&self.fixture, str_of(contact, "key")),
                    "properties": properties,
                    "archived": false,
                })
            })
            .collect()
    }

    fn deals(&self) -> Vec<Value> {
        self.fixture["opportunities"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, deal)| {
                let mut properties = self.properties("deal", deal);
                properties.insert("dealname".into(), deal["name"].clone());
                properties.insert("amount".into(), json!(deal["monetary_value"].to_string()));
                properties.insert("pipeline".into(), deal["pipeline"].clone());
                properties.insert(
                    "dealstage".into(),
                    json!(format!("{}_{}", str_of(deal, "pipeline"), slug(str_of(deal, "stage")))),
                );
                let contact = contact_id(&self.fixture, str_of(deal, "contact"));
                json!({
                    "id": (3001 + index).to_string(),
                    "properties": properties,
                    "associations": {
                        "contacts": { "results": contact.map(|id| vec![json!({ "id": id, "type": "deal_to_contact" })]).unwrap_or_default() },
                    },
                    "archived": false,
                })
            })
            .collect()
    }

    fn pipelines(&self) -> Value {
        let mut results = vec![json!({
            "id": "default", "label": "Sales Pipeline", "displayOrder": 0, "stages": [
                { "id": "appointmentscheduled", "label": "Appointment Scheduled", "displayOrder": 0 },
                { "id": "closedwon", "label": "Closed Won", "displayOrder": 1 },
            ],
        })];
        for (order, pipeline) in self.fixture["pipelines"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let key = str_of(pipeline, "key");
            results.push(json!({
                "id": key,
                "label": pipeline["name"],
                "displayOrder": order + 1,
                "stages": pipeline["stages"].as_array().into_iter().flatten().enumerate().map(|(position, name)| json!({
                    "id": format!("{key}_{}", slug(name.as_str().unwrap_or_default())),
                    "label": name,
                    "displayOrder": position,
                })).collect::<Vec<_>>(),
            }));
        }
        json!({ "results": results })
    }

    fn property_definitions(&self, model: Option<&str>) -> Value {
        let mut results = vec![
            json!({ "name": "email", "label": "Email", "type": "string", "hubspotDefined": true }),
            json!({ "name": "name", "label": "Name", "type": "string", "hubspotDefined": true }),
        ];
        if let Some(model) = model {
            results.extend(self.custom(model).into_iter().map(|(name, label, _)| {
                json!({ "name": name, "label": label, "type": "string", "hubspotDefined": false, "hidden": false })
            }));
        }
        json!({ "results": results })
    }

    /// One `after`-paged listing of `items`, keeping only the asked-for
    /// `properties`.
    fn paged(&self, items: Vec<Value>, url: &url::Url) -> Value {
        let query = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        let start: usize = query("after")
            .and_then(|after| after.parse().ok())
            .unwrap_or(0);
        let wanted: Option<Vec<String>> =
            query("properties").map(|list| list.split(',').map(str::to_owned).collect());
        let end = (start + self.page).min(items.len());
        let results: Vec<Value> = items[start.min(end)..end]
            .iter()
            .cloned()
            .map(|mut item| {
                if let (Some(wanted), Some(Value::Object(properties))) =
                    (&wanted, item.get_mut("properties"))
                {
                    properties.retain(|name, _| wanted.contains(name));
                }
                item
            })
            .collect();
        let mut page = json!({ "results": results });
        if end < items.len() {
            page["paging"] = json!({ "next": { "after": end.to_string(), "link": "" } });
        }
        page
    }

    /// HubSpot's answer to `method url`: its status and body.
    pub fn answer(&self, method: &str, url: &url::Url) -> (u16, Value) {
        if method != "GET" {
            return (405, json!({ "message": "read only fake" }));
        }
        match url.path() {
            "/account-info/v3/details" => (
                200,
                json!({ "portalId": PORTAL_ID, "uiDomain": "app.hubspot.com" }),
            ),
            "/crm/v3/owners" | "/crm/v3/owners/" => (200, json!({ "results": [] })),
            "/crm/v3/pipelines/deals" => (200, self.pipelines()),
            "/crm/v3/properties/companies" => (200, self.property_definitions(None)),
            "/crm/v3/properties/contacts" => (200, self.property_definitions(Some("contact"))),
            "/crm/v3/properties/deals" => (200, self.property_definitions(Some("deal"))),
            "/crm/v3/objects/companies" => (200, self.paged(Vec::new(), url)),
            "/crm/v3/objects/contacts" => (200, self.paged(self.contacts(), url)),
            "/crm/v3/objects/deals" => (200, self.paged(self.deals(), url)),
            _ => (
                404,
                json!({ "status": "error", "message": "Not found", "category": "OBJECT_NOT_FOUND" }),
            ),
        }
    }
}

/// A stage name as an id fragment.
fn slug(name: &str) -> String {
    name.to_ascii_lowercase().replace(' ', "_")
}
