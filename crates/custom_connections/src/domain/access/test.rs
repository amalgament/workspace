use serde_json::json;

use super::*;

fn read(path: &str) -> ReadPath {
    ReadPath {
        path: path.to_owned(),
        description: "Look up a loan".to_owned(),
    }
}

fn write(method: FetchMethod, path: &str, reaches_people: bool) -> WriteOperation {
    WriteOperation {
        method,
        path: path.to_owned(),
        description: "Mark a loan condition cleared".to_owned(),
        reaches_people,
    }
}

#[test]
fn templates_take_literal_and_placeholder_segments_only() {
    for good in [
        "/",
        "/loans/{id}",
        "/v2/parties/roles/loan-originator/brokers/{brokerId}/conditions",
        "/a.b/c~d/e_f",
    ] {
        assert!(check_template(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "loans",
        "/loans//x",
        "/loans/",
        "/loans/..",
        "/loans/./x",
        "/loans/{}",
        "/loans/{a}{b}",
        "/loans/x{id}",
        "/loans?x=1",
        "/loans/%2f",
        "/loans/a b",
        "/loans/{id}#x",
    ] {
        assert!(check_template(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_placeholder_matches_exactly_one_non_empty_segment() {
    let template = "/v2/brokers/{brokerId}/conditions";
    assert!(template_matches(template, "/v2/brokers/42/conditions"));
    assert!(!template_matches(template, "/v2/brokers/42/7/conditions"));
    assert!(!template_matches(template, "/v2/brokers/conditions"));
    assert!(!template_matches(template, "/v2/brokers/42/conditions/x"));
    assert!(!template_matches(template, "/v2/Brokers/42/conditions"));
    assert!(template_matches("/", "/"));
    assert!(!template_matches("/", "/x"));
}

#[test]
fn a_call_path_cannot_step_out_of_its_template() {
    for bad in [
        "/loans/../admin",
        "/loans/./x",
        "/loans//x",
        "/loans/a%2Fb",
        "/loans/a%5cb",
        "/loans/%2e%2e",
        "loans",
    ] {
        assert!(check_call_path(bad).is_err(), "{bad}");
    }
    assert!(check_call_path("/loans/42").is_ok());
}

#[test]
fn query_names_of_people_or_actions_are_refused() {
    for key in [
        "phone",
        "Phone",
        "email",
        "to",
        "recipient",
        "borrowerEmail",
        "action",
        "ACTION",
        "_action",
        "sendAction",
        "op",
        "method",
        "command",
        "send",
        "trigger",
        "event",
        "event_type",
        "do-command",
    ] {
        let query = json!({ key: "x" });
        assert!(
            check_query(query.as_object()).is_err(),
            "{key} should be refused"
        );
    }
    for key in ["loanId", "status", "page", "limit", "since", "loan_number"] {
        let query = json!({ key: "x" });
        assert!(check_query(query.as_object()).is_ok(), "{key} is a read");
    }
}

#[test]
fn reads_and_writes_match_only_what_is_declared() {
    let reads = vec![read("/loans/{id}")];
    let writes = vec![
        write(FetchMethod::Post, "/loans/{id}/conditions", false),
        write(FetchMethod::Post, "/loans/{id}/notices", true),
    ];
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Get, "/loans/1"),
        Ok(MatchedCall::Read(_))
    ));
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Head, "/loans/1"),
        Ok(MatchedCall::Read(_))
    ));
    // A GET to an undeclared path.
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Get, "/loans/1/notices"),
        Err(FetchError::Undeclared(_))
    ));
    // A write is only its own declared method.
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Post, "/loans/1/conditions"),
        Ok(MatchedCall::Write(_))
    ));
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Put, "/loans/1/conditions"),
        Err(FetchError::Undeclared(_))
    ));
    assert!(matches!(
        match_call(&reads, &writes, FetchMethod::Post, "/loans/1"),
        Err(FetchError::Undeclared(_))
    ));
    // A declared change that reaches people never runs.
    assert_eq!(
        match_call(&reads, &writes, FetchMethod::Post, "/loans/1/notices"),
        Err(FetchError::ReachesPeople)
    );
}

#[test]
fn declarations_are_checked_when_stored() {
    assert!(check_access(&[read("/loans/{id}")], &[]).is_ok());
    // A read named like a send.
    assert!(check_access(&[read("/loans/{id}/send")], &[]).is_err());
    // A change made with a read method.
    assert!(check_access(&[], &[write(FetchMethod::Get, "/loans", false)]).is_err());
    // Repeats.
    assert!(check_access(&[read("/loans"), read("/loans")], &[]).is_err());
    let twice = write(FetchMethod::Post, "/loans", false);
    assert!(check_access(&[], &[twice.clone(), twice]).is_err());
    // Descriptions are plain words.
    for bad in [
        "",
        "GET the loan",
        "POST a condition",
        "Read the endpoint",
        "Uses the API key",
        "Calls the webhook",
        "Sets a header",
        "Read the base URL",
        "Read this path",
        "See https://example.com",
        "<b>bold</b>",
    ] {
        let mut item = read("/loans");
        item.description = bad.to_owned();
        assert!(check_access(&[item], &[]).is_err(), "{bad}");
    }
    let mut item = read("/loans");
    item.description = "Get a loan's status".to_owned();
    assert!(check_access(&[item], &[]).is_ok());
}

#[test]
fn a_call_matching_any_change_that_reaches_people_is_refused() {
    let note = WriteOperation {
        method: FetchMethod::Post,
        path: "/messages/{id}".to_owned(),
        description: "Add a note".to_owned(),
        reaches_people: false,
    };
    let send = WriteOperation {
        method: FetchMethod::Post,
        path: "/messages/send".to_owned(),
        description: "Send a message".to_owned(),
        reaches_people: true,
    };
    // Listed first or last, the change that reaches people refuses it.
    for operations in [vec![note.clone(), send.clone()], vec![send, note.clone()]] {
        assert_eq!(
            match_call(&[], &operations, FetchMethod::Post, "/messages/send"),
            Err(FetchError::ReachesPeople)
        );
        // Another id is only the note.
        assert_eq!(
            match_call(&[], &operations, FetchMethod::Post, "/messages/42"),
            Ok(MatchedCall::Write(note.clone()))
        );
    }
}

#[test]
fn the_most_specific_declared_change_is_the_one_matched() {
    let any = write(FetchMethod::Post, "/loans/{id}/{part}", false);
    let mut exact = write(FetchMethod::Post, "/loans/{id}/conditions", false);
    exact.description = "Add a loan condition".to_owned();
    for operations in [
        vec![any.clone(), exact.clone()],
        vec![exact.clone(), any.clone()],
    ] {
        assert_eq!(
            match_call(&[], &operations, FetchMethod::Post, "/loans/7/conditions"),
            Ok(MatchedCall::Write(exact.clone()))
        );
        assert_eq!(
            match_call(&[], &operations, FetchMethod::Post, "/loans/7/notes"),
            Ok(MatchedCall::Write(any.clone()))
        );
    }
}

#[test]
fn an_encoded_character_never_reaches_a_template() {
    let note = WriteOperation {
        method: FetchMethod::Post,
        path: "/messages/{id}".to_owned(),
        description: "Add a note".to_owned(),
        reaches_people: false,
    };
    let send = WriteOperation {
        method: FetchMethod::Post,
        path: "/messages/send".to_owned(),
        description: "Send a message".to_owned(),
        reaches_people: true,
    };
    // `s%65nd` is `send` once the API decodes it.
    for operations in [vec![note.clone(), send.clone()], vec![send, note]] {
        assert!(matches!(
            match_call(&[], &operations, FetchMethod::Post, "/messages/s%65nd"),
            Err(FetchError::Invalid(_))
        ));
    }
    // Reads, and so placeholder values, are held to the same rule.
    assert!(matches!(
        match_call(
            &[read("/loans/{id}")],
            &[],
            FetchMethod::Get,
            "/loans/L%2D1"
        ),
        Err(FetchError::Invalid(_))
    ));
    assert!(check_call_path("/loans/L-1").is_ok());
}
