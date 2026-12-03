use super::ghl::{Envelope, GhlLocation, ToolReply, tools};
use super::*;

#[test]
fn the_proxy_refuses_hosts_off_the_toolkit_domain() {
    let refused = origin_mismatch(
        "https://services.leadconnectorhq.com/contacts/",
        "https://www.gohighlevel.com",
    )
    .expect("HighLevel's API host is off www.gohighlevel.com");
    assert_eq!(refused["error"]["code"], ORIGIN_MISMATCH_CODE);
    assert_eq!(refused["error"]["slug"], ORIGIN_MISMATCH_SLUG);
    assert!(
        origin_mismatch(
            "https://rest.gohighlevel.com/v1/x",
            "https://www.gohighlevel.com"
        )
        .is_none(),
        "a sibling host on the same domain is fine"
    );
    assert!(
        origin_mismatch(
            "https://api.hubapi.com/crm/v3/owners",
            "https://api.hubapi.com"
        )
        .is_none()
    );
}

fn answer(reply: ToolReply) -> Value {
    match reply {
        ToolReply::Answer { data, .. } => data["data"].clone(),
        ToolReply::Refused(status, _) => panic!("refused {status}"),
    }
}

#[test]
fn a_contacts_page_follows_start_after_id() {
    let mut location = GhlLocation::default();
    let first = answer(location.execute(tools::CONTACTS, &json!({ "query_limit": 100 })));
    assert_eq!(first["contacts"].as_array().unwrap().len(), 20);
    let after = first["meta"]["startAfterId"].as_str().unwrap().to_owned();
    assert_eq!(after, "con_c20");
    let second = answer(location.execute(tools::CONTACTS, &json!({ "query_startAfterId": after })));
    assert_eq!(second["contacts"][0]["id"], "con_c21");
    let last =
        answer(location.execute(tools::CONTACTS, &json!({ "query_startAfterId": "con_c40" })));
    assert_eq!(last["contacts"].as_array().unwrap().len(), 20);
    assert!(last["meta"]["nextPageUrl"].is_null(), "the last page");
}

#[test]
fn every_envelope_keeps_the_answer_findable() {
    let answer = json!({ "contacts": [] });
    for envelope in Envelope::ALL {
        let wrapped = envelope.wrap(answer.clone());
        assert!(wrapped.to_string().contains("contacts"), "{envelope:?}");
    }
}
