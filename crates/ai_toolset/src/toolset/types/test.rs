use super::*;

/// The deserialization error is what a model reads back as the tool result, so
/// it has to say which argument was wrong rather than only that something was.
#[test]
fn deserialization_error_carries_the_serde_detail() {
    let error = serde_json::from_value::<u8>(serde_json::json!("email")).unwrap_err();
    let detail = error.to_string();

    let message = ToolSetError::Deserialization(error).to_string();

    assert!(
        message.starts_with("error deserializing tool call"),
        "message should keep its prefix, got {message}"
    );
    assert!(
        message.ends_with(&detail),
        "message should end with the serde detail {detail:?}, got {message}"
    );
}

/// A name passed where a tool takes an id is the commonest argument mistake;
/// the message says what to send and which tool finds it.
#[test]
fn a_name_given_for_an_id_says_how_to_find_the_id() {
    // The message `uuid` gives serde for a name, as a tool's `Uuid` field reports it.
    let error = <serde_json::Error as serde::de::Error>::custom(
        "UUID parsing failed: invalid character: expected an optional prefix of `urn:uuid:` \
         followed by [0-9a-fA-F-], found `u` at 2",
    );
    let detail = error.to_string();

    let message = ToolSetError::Deserialization(error).to_string();

    assert!(message.contains(&detail), "{message}");
    assert!(message.ends_with(ID_HINT), "{message}");
    assert!(message.contains("DescribeDatabase"), "{message}");
}

#[test]
fn other_argument_errors_carry_no_hint() {
    let error = serde_json::from_value::<u8>(serde_json::json!("email")).unwrap_err();
    assert_eq!(argument_error(&error), error.to_string());
}
