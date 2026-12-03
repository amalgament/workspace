//! The curated recipes: which treg endpoint answers each job, what one call
//! may cost at most, and how its answer becomes rows. Prices were checked
//! against treg's live catalog on 2026-11-20; every call stays under
//! [`CALL_CEILING_MICROS`].

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::limits::CALL_CEILING_MICROS;
use super::models::{CompanyQuery, Field, LocalQuery, PeopleQuery, Prospect, Recipe};

#[cfg(test)]
mod test;

/// Rows one paged call asks for. At $0.00038 a row a full page is $0.038,
/// under the call ceiling.
pub const PAGE_ROWS: u16 = 100;

/// Icypeas bills $0.00038 for each row it returns (0.02 of its credits).
const ICYPEAS_ROW_MICROS: u64 = 380;

/// BlitzAPI bills $0.001 for a found email and nothing for a miss.
const BLITZ_EMAIL_MICROS: u64 = 1_000;

/// The most of a description kept on a row.
const DESCRIPTION_CHARS: usize = 300;

/// One data call a recipe makes.
#[derive(Debug, Clone, PartialEq)]
pub struct DataCall {
    /// The treg endpoint.
    pub endpoint: &'static str,
    /// Its JSON body.
    pub body: Value,
    /// The route ceiling a routed `treg.*` endpoint must be sent.
    pub route_max_cost_micros: Option<u64>,
    /// The most the call can cost, held before it goes out.
    pub worst_micros: u64,
}

/// One answer's rows, and where the next page starts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    /// The rows it held.
    pub prospects: Vec<Prospect>,
    /// The token for the next page, when the provider has more.
    pub next: Option<String>,
}

/// Why a request cannot run as a recipe.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecipeError {
    /// The request names nothing to search by.
    #[error("{0}")]
    Unbounded(&'static str),
}

/// Check a recipe can run: it must narrow the search.
pub fn validate(recipe: &Recipe) -> Result<(), RecipeError> {
    match recipe {
        Recipe::Companies { query, .. } => {
            if query.industries.is_empty()
                && query.locations.is_empty()
                && query.keywords.is_empty()
            {
                return Err(RecipeError::Unbounded(
                    "name at least an industry, a place or a keyword to search companies by",
                ));
            }
        }
        Recipe::LocalBusinesses { query } => {
            let search = query.search.trim();
            if search.is_empty() || search.chars().count() > 200 {
                return Err(RecipeError::Unbounded(
                    "give a Google Maps search of at most 200 characters, such as \"dentists in Denver, CO\"",
                ));
            }
        }
        Recipe::People { query, .. } => {
            if query.titles.is_empty() && query.company_domains.is_empty() {
                return Err(RecipeError::Unbounded(
                    "name at least a job title or a company website to search people by",
                ));
            }
        }
    }
    Ok(())
}

fn include(values: &[String]) -> Option<Value> {
    let values: Vec<&str> = values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    (!values.is_empty()).then(|| json!({ "include": values }))
}

fn pagination(rows: u16, token: Option<&str>) -> Value {
    let mut page = json!({ "size": rows.clamp(1, PAGE_ROWS) });
    if let Some(token) = token {
        page["token"] = json!(token);
    }
    page
}

fn company_filters(query: &CompanyQuery) -> Value {
    let mut filters = serde_json::Map::new();
    if let Some(industries) = include(&query.industries) {
        filters.insert("industry".to_owned(), industries);
    }
    if let Some(locations) = include(&query.locations) {
        filters.insert("location".to_owned(), locations);
    }
    if let Some(keywords) = include(&query.keywords) {
        filters.insert("keyword".to_owned(), keywords);
    }
    let mut headcount = serde_json::Map::new();
    if let Some(min) = query.min_employees {
        headcount.insert(">=".to_owned(), json!(min));
    }
    if let Some(max) = query.max_employees {
        headcount.insert("<=".to_owned(), json!(max));
    }
    if !headcount.is_empty() {
        filters.insert("headcount".to_owned(), Value::Object(headcount));
    }
    Value::Object(filters)
}

fn people_filters(query: &PeopleQuery) -> Value {
    let mut filters = serde_json::Map::new();
    if let Some(titles) = include(&query.titles) {
        filters.insert("currentJobTitle".to_owned(), titles);
    }
    if let Some(domains) = include(
        &query
            .company_domains
            .iter()
            .map(|domain| super::models::domain_of(domain).unwrap_or_else(|| domain.clone()))
            .collect::<Vec<_>>(),
    ) {
        filters.insert("currentCompanyWebsite".to_owned(), domains);
    }
    if let Some(locations) = include(&query.locations) {
        filters.insert("location".to_owned(), locations);
    }
    Value::Object(filters)
}

/// The call for the next page of `recipe`, asking for at most `rows` rows,
/// continuing after `token`.
#[must_use]
pub fn page_call(recipe: &Recipe, rows: u16, token: Option<&str>) -> DataCall {
    let size = rows.clamp(1, PAGE_ROWS);
    match recipe {
        Recipe::Companies { query, .. } => DataCall {
            endpoint: "icypeas.companies.search",
            body: json!({ "query": company_filters(query), "pagination": pagination(size, token) }),
            route_max_cost_micros: None,
            worst_micros: u64::from(size) * ICYPEAS_ROW_MICROS,
        },
        Recipe::People { query, .. } => DataCall {
            endpoint: "icypeas.people.search",
            body: json!({ "query": people_filters(query), "pagination": pagination(size, token) }),
            route_max_cost_micros: None,
            worst_micros: u64::from(size) * ICYPEAS_ROW_MICROS,
        },
        // Routed: treg tries its providers cheapest first, each hit about
        // $0.0002 to $0.015, never past the route ceiling we send.
        Recipe::LocalBusinesses { query } => local_call(query),
    }
}

fn local_call(query: &LocalQuery) -> DataCall {
    let country = query
        .country
        .as_deref()
        .map(str::trim)
        .filter(|country| country.len() == 2)
        .unwrap_or("us")
        .to_lowercase();
    DataCall {
        endpoint: "treg.google.serp.maps",
        body: json!({ "q": query.search.trim(), "country": country }),
        route_max_cost_micros: Some(CALL_CEILING_MICROS),
        worst_micros: CALL_CEILING_MICROS,
    }
}

/// The call that finds a person's work email from their LinkedIn profile.
#[must_use]
pub fn email_call(linkedin_url: &str) -> DataCall {
    DataCall {
        endpoint: "blitzapi.people.email.find",
        body: json!({ "person_linkedin_url": linkedin_url }),
        route_max_cost_micros: None,
        worst_micros: BLITZ_EMAIL_MICROS,
    }
}

/// The email in a [`email_call`] answer, if one was found.
#[must_use]
pub fn found_email(body: &Value) -> Option<String> {
    if body.get("found").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    body.get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|email| email.contains('@'))
        .map(str::to_owned)
}

fn text<'a>(row: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        row.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn number(row: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match row.get(*key)? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(value) if !value.trim().is_empty() => Some(value.trim().to_owned()),
        _ => None,
    })
}

fn short(value: &str) -> String {
    let mut out: String = value.chars().take(DESCRIPTION_CHARS).collect();
    if value.chars().count() > DESCRIPTION_CHARS {
        out.push('…');
    }
    out
}

fn stamped(source: &str, fetched_at: DateTime<Utc>) -> Prospect {
    let mut prospect = Prospect::default();
    prospect.set(Field::Source, source);
    prospect.set(Field::FetchedAt, fetched_at.to_rfc3339());
    prospect
}

/// The rows in one answer to [`page_call`] for `recipe`, which asked for
/// `asked` rows. A page shorter than asked, or without a token, is the last.
#[must_use]
pub fn parse_page(recipe: &Recipe, body: &Value, asked: u16, fetched_at: DateTime<Utc>) -> Page {
    let rows: &[Value] = match recipe {
        Recipe::LocalBusinesses { .. } => body
            .pointer("/output/places")
            .or_else(|| body.get("places"))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
        _ => body
            .get("leads")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
    };
    let prospects: Vec<Prospect> = rows
        .iter()
        .filter_map(|row| match recipe {
            Recipe::Companies { .. } => company(row, fetched_at),
            Recipe::People { .. } => person(row, fetched_at),
            Recipe::LocalBusinesses { .. } => place(row, fetched_at),
        })
        .collect();
    let token = body
        .pointer("/pagination/token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned);
    let full = rows.len() >= usize::from(asked.clamp(1, PAGE_ROWS));
    let next = match recipe {
        Recipe::LocalBusinesses { .. } => None,
        _ if full => token,
        _ => None,
    };
    Page { prospects, next }
}

fn company(row: &Value, fetched_at: DateTime<Utc>) -> Option<Prospect> {
    let mut prospect = stamped("icypeas", fetched_at);
    prospect.set(Field::Name, text(row, &["name"])?);
    if let Some(website) = text(row, &["website"]) {
        prospect.set(Field::Website, website);
    }
    if let Some(industry) = text(row, &["industry"]) {
        prospect.set(Field::Industry, industry);
    }
    if let Some(employees) = number(row, &["numberOfEmployees"]).filter(|count| count != "0") {
        prospect.set(Field::Employees, employees);
    }
    if let Some(address) = text(row, &["address"]) {
        prospect.set(Field::Location, address);
    }
    if let Some(phone) = text(row, &["phone"]) {
        prospect.set(Field::Phone, phone);
    }
    if let Some(url) = text(row, &["url"]) {
        prospect.set(Field::Linkedin, url);
    }
    if let Some(description) = text(row, &["description"]) {
        prospect.set(Field::Description, short(description));
    }
    Some(prospect)
}

fn person(row: &Value, fetched_at: DateTime<Utc>) -> Option<Prospect> {
    let mut prospect = stamped("icypeas", fetched_at);
    let name = [text(row, &["firstname"]), text(row, &["lastname"])]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        return None;
    }
    prospect.set(Field::Name, name);
    if let Some(title) = text(row, &["lastJobTitle", "headline"]) {
        prospect.set(Field::Title, title);
    }
    if let Some(company) = text(row, &["lastCompanyName"]) {
        prospect.set(Field::Company, company);
    }
    if let Some(website) = text(row, &["lastCompanyWebsite"]) {
        prospect.set(Field::Website, website);
    }
    if let Some(profile) = text(row, &["profileUrl"]) {
        prospect.set(Field::Linkedin, profile);
    }
    if let Some(address) = text(row, &["address"]) {
        prospect.set(Field::Location, address);
    }
    Some(prospect)
}

/// A Google Maps place. Providers name the same facts differently.
fn place(row: &Value, fetched_at: DateTime<Utc>) -> Option<Prospect> {
    let mut prospect = stamped("google maps", fetched_at);
    prospect.set(Field::Name, text(row, &["title", "name"])?);
    if let Some(website) = text(row, &["website", "site", "url_website", "domain"]) {
        prospect.set(Field::Website, website);
    }
    if let Some(phone) = text(row, &["phone", "phoneNumber", "phone_number", "phoneUnformatted"]) {
        prospect.set(Field::Phone, phone);
    }
    if let Some(address) = text(row, &["address", "formatted_address", "full_address"]) {
        prospect.set(Field::Location, address);
    }
    if let Some(category) = text(row, &["category", "type", "categoryName"]) {
        prospect.set(Field::Industry, category);
    }
    if let Some(rating) = number(row, &["rating", "totalScore"]) {
        prospect.set(Field::Rating, rating);
    }
    Some(prospect)
}
