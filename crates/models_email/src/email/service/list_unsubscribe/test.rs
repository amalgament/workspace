use serde_json::json;

use super::*;

const URL: &str = "https://api.example.test/unsubscribe/mun_abc";

#[test]
fn added_headers_are_written_back() {
    let headers = with_unsubscribe(None, URL);
    assert_eq!(
        headers_to_write(headers.as_ref()),
        vec![
            (LIST_UNSUBSCRIBE, format!("<{URL}>")),
            (LIST_UNSUBSCRIBE_POST, ONE_CLICK.to_owned()),
        ]
    );
}

#[test]
fn other_headers_are_kept_and_a_second_link_replaces_the_first() {
    let headers = Some(json!([{"Macro-In-Reply-To": "abc"}]));
    let headers = with_unsubscribe(headers, "https://a.test/unsubscribe/1");
    let headers = with_unsubscribe(headers, URL).unwrap();
    let entries = headers.as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0], json!({"Macro-In-Reply-To": "abc"}));
    assert_eq!(headers_to_write(Some(&headers))[0].1, format!("<{URL}>"));
}

#[test]
fn a_reply_header_keeps_the_link() {
    let headers = with_unsubscribe(None, URL);
    let headers = with_header(headers, "Macro-In-Reply-To", "id-1");
    assert_eq!(headers_to_write(Some(&headers)).len(), 2);
    let headers = with_header(Some(headers), "Macro-In-Reply-To", "id-2");
    let replies: Vec<_> = headers
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry.get("Macro-In-Reply-To").is_some())
        .collect();
    assert_eq!(replies, vec![&json!({"Macro-In-Reply-To": "id-2"})]);
}

#[test]
fn nothing_that_could_add_a_header_is_written() {
    for url in [
        "http://api.example.test/unsubscribe/x",
        "https://a.test/x\r\nBcc: someone@example.com",
        "https://a.test/x>, <mailto:someone@example.com",
        "https://a.test/x y",
        "https://a.test/\u{e9}",
    ] {
        assert_eq!(with_unsubscribe(None, url), None, "{url:?}");
        let stored = json!([{ LIST_UNSUBSCRIBE: format!("<{url}>") }]);
        assert!(headers_to_write(Some(&stored)).is_empty(), "{url:?}");
    }
    // A stored value without its brackets, or not a string, is ignored.
    assert!(headers_to_write(Some(&json!([{ LIST_UNSUBSCRIBE: URL }]))).is_empty());
    assert!(headers_to_write(Some(&json!([{ LIST_UNSUBSCRIBE: 7 }]))).is_empty());
    assert!(headers_to_write(Some(&json!({"not": "an array"}))).is_empty());
    assert!(headers_to_write(None).is_empty());
}
