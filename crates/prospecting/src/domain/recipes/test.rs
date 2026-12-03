use chrono::TimeZone;

use super::*;
use crate::domain::models::{CompanyQuery, LocalQuery, PeopleQuery};

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap()
}

fn companies() -> Recipe {
    Recipe::Companies {
        query: CompanyQuery {
            industries: vec!["Dentists".into()],
            locations: vec!["Denver, US".into(), " ".into()],
            min_employees: Some(5),
            ..CompanyQuery::default()
        },
        rows: 150,
    }
}

#[test]
fn company_pages_ask_for_at_most_a_hundred_rows_under_the_call_ceiling() {
    let call = page_call(&companies(), 150, None);
    assert_eq!(call.endpoint, "icypeas.companies.search");
    assert_eq!(
        call.body,
        json!({
            "query": {
                "industry": {"include": ["Dentists"]},
                "location": {"include": ["Denver, US"]},
                "headcount": {">=": 5},
            },
            "pagination": {"size": 100},
        })
    );
    assert_eq!(call.worst_micros, 38_000);
    assert!(call.worst_micros <= CALL_CEILING_MICROS);
    let next = page_call(&companies(), 50, Some("t1"));
    assert_eq!(next.body["pagination"], json!({"size": 50, "token": "t1"}));
    assert_eq!(next.worst_micros, 19_000);
}

#[test]
fn every_recipe_call_stays_under_the_ceiling() {
    let recipes = [
        companies(),
        Recipe::People {
            query: PeopleQuery {
                titles: vec!["Owner".into()],
                ..PeopleQuery::default()
            },
            rows: 500,
        },
        Recipe::LocalBusinesses {
            query: LocalQuery {
                search: "dentists in Denver, CO".into(),
                country: None,
            },
        },
    ];
    for recipe in recipes {
        assert!(page_call(&recipe, u16::MAX, None).worst_micros <= CALL_CEILING_MICROS);
    }
    assert!(email_call("https://linkedin.com/in/x").worst_micros <= CALL_CEILING_MICROS);
}

#[test]
fn a_company_answer_becomes_rows_with_provenance() {
    let body = json!({
        "total": 103, "success": true,
        "leads": [
            {"name": "Bright Smiles", "url": "https://www.linkedin.com/company/bright/",
             "description": "x".repeat(400), "address": "Denver, Colorado",
             "numberOfEmployees": 12, "industry": "Dentists",
             "website": "https://www.brightsmiles.com", "phone": ""},
            {"name": "", "website": "https://nameless.com"},
            {"name": "Tiny Co", "numberOfEmployees": 0},
        ],
        "pagination": {"token": "next-1", "size": 3},
    });
    let page = parse_page(&companies(), &body, 3, at());
    assert_eq!(page.prospects.len(), 2, "a row with no name is dropped");
    let first = &page.prospects[0];
    assert_eq!(first.get(Field::Name), Some("Bright Smiles"));
    assert_eq!(first.get(Field::Website), Some("https://www.brightsmiles.com"));
    assert_eq!(first.get(Field::Employees), Some("12"));
    assert_eq!(first.get(Field::Location), Some("Denver, Colorado"));
    assert_eq!(first.get(Field::Phone), None);
    assert_eq!(first.get(Field::Source), Some("icypeas"));
    assert_eq!(first.get(Field::FetchedAt), Some("2026-11-20T12:00:00+00:00"));
    assert_eq!(first.get(Field::Description).unwrap().chars().count(), 301);
    assert_eq!(page.prospects[1].get(Field::Employees), None, "an unknown headcount is left blank");
    assert_eq!(page.next.as_deref(), Some("next-1"));
    // A short page is the last, whatever its token says.
    assert_eq!(parse_page(&companies(), &body, 10, at()).next, None);
}

#[test]
fn a_people_answer_names_title_company_and_profile() {
    let recipe = Recipe::People {
        query: PeopleQuery {
            titles: vec!["Owner".into()],
            company_domains: vec!["https://www.acme.com/about".into()],
            ..PeopleQuery::default()
        },
        rows: 10,
    };
    let call = page_call(&recipe, 10, None);
    assert_eq!(
        call.body["query"],
        json!({"currentJobTitle": {"include": ["Owner"]}, "currentCompanyWebsite": {"include": ["acme.com"]}})
    );
    let body = json!({"leads": [{
        "firstname": "Jane", "lastname": "Doe", "headline": "Owner at Acme",
        "profileUrl": "https://www.linkedin.com/in/jane-doe", "lastJobTitle": "Owner",
        "address": "Denver, United States", "lastCompanyName": "Acme",
        "lastCompanyWebsite": "https://acme.com",
    }]});
    let page = parse_page(&recipe, &body, 10, at());
    let jane = &page.prospects[0];
    assert_eq!(jane.get(Field::Name), Some("Jane Doe"));
    assert_eq!(jane.get(Field::Title), Some("Owner"));
    assert_eq!(jane.get(Field::Company), Some("Acme"));
    assert_eq!(jane.get(Field::Linkedin), Some("https://www.linkedin.com/in/jane-doe"));
    assert_eq!(page.next, None);
}

#[test]
fn a_maps_answer_reads_each_providers_names_and_is_one_page() {
    let recipe = Recipe::LocalBusinesses {
        query: LocalQuery {
            search: " dentists in Denver, CO ".into(),
            country: Some("US".into()),
        },
    };
    let call = page_call(&recipe, 20, None);
    assert_eq!(call.endpoint, "treg.google.serp.maps");
    assert_eq!(call.body, json!({"q": "dentists in Denver, CO", "country": "us"}));
    assert_eq!(call.route_max_cost_micros, Some(CALL_CEILING_MICROS));
    let body = json!({"output": {"places": [
        {"title": "Smile Denver", "address": "1 Main St", "phone": "+1 303", "website": "smile.com", "rating": 4.8, "category": "Dentist"},
        {"name": "Other Dental", "formatted_address": "2 Main St", "phoneNumber": "+1 720", "totalScore": "4.1"},
        {"rating": 5},
    ], "count": 3}, "_treg": {}});
    let page = parse_page(&recipe, &body, 20, at());
    assert_eq!(page.prospects.len(), 2);
    assert_eq!(page.prospects[0].get(Field::Rating), Some("4.8"));
    assert_eq!(page.prospects[0].get(Field::Industry), Some("Dentist"));
    assert_eq!(page.prospects[1].get(Field::Location), Some("2 Main St"));
    assert_eq!(page.prospects[1].get(Field::Phone), Some("+1 720"));
    assert_eq!(page.prospects[1].get(Field::Source), Some("google maps"));
    assert_eq!(page.next, None);
}

#[test]
fn emails_are_read_only_when_found() {
    assert_eq!(
        found_email(&json!({"found": true, "email": "jane@acme.com"})).as_deref(),
        Some("jane@acme.com")
    );
    assert_eq!(found_email(&json!({"found": false, "email": "x@y.z"})), None);
    assert_eq!(found_email(&json!({"email": "not-an-email"})), None);
    assert_eq!(found_email(&json!({})), None);
}

#[test]
fn a_search_must_name_something_to_narrow_it() {
    assert!(validate(&companies()).is_ok());
    assert!(validate(&Recipe::Companies { query: CompanyQuery::default(), rows: 10 }).is_err());
    assert!(validate(&Recipe::People { query: PeopleQuery::default(), rows: 10 }).is_err());
    assert!(
        validate(&Recipe::LocalBusinesses {
            query: LocalQuery { search: "  ".into(), country: None }
        })
        .is_err()
    );
}
