use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

use super::{LoginWatch, MIN_LOGIN_BYTES};

const TOKEN: &str = "tok-SECRET-1234";

fn watch(values: &[&str]) -> LoginWatch {
    let values: Vec<Zeroizing<String>> = values
        .iter()
        .map(|v| Zeroizing::new((*v).to_owned()))
        .collect();
    LoginWatch::new(&values)
}

fn found(body: &str) -> bool {
    watch(&[TOKEN]).found_in(Some("application/json"), body.as_bytes())
}

#[test]
fn the_login_as_sent_is_found_anywhere() {
    assert!(found(TOKEN));
    assert!(found(&format!(
        "{{\"headers\":{{\"authorization\":\"Bearer {TOKEN}\"}}}}"
    )));
    assert!(found(&format!("note: {} again", TOKEN.to_uppercase())));
    assert!(found(&format!("note: {} again", TOKEN.to_lowercase())));
}

#[test]
fn the_content_type_is_read_too() {
    let watch = watch(&[TOKEN]);
    assert!(watch.found_in(Some(&format!("text/plain; echo={TOKEN}")), b"{}"));
    assert!(watch.found_in(Some("text/plain; echo=tok%2DSECRET%2D1234"), b"{}"));
    assert!(!watch.found_in(Some("application/json; charset=utf-8"), b"{\"ok\":true}"));
}

#[test]
fn a_short_login_refuses_on_any_match() {
    let watch = watch(&["abc"]);
    assert!(watch.found_in(Some("text/plain"), b"xxabcxx"));
    assert!(watch.found_in(Some("text/plain"), b"x%61bcx"));
    assert!(!watch.found_in(Some("text/plain"), b"xyz"));
}

// The saved-login minimum is at least eight bytes.
const _: () = assert!(MIN_LOGIN_BYTES >= 8);

#[test]
fn percent_encoded_forms_are_found_whole_or_in_part() {
    assert!(found("tok%2DSECRET%2D1234"));
    assert!(found("%74ok-SECRET-1234"));
    assert!(found("%74%6F%6B%2D%53%45%43%52%45%54%2D%31%32%33%34"));
    // Twice encoded.
    assert!(found("tok%252DSECRET%252D1234"));
    assert!(found("Authorization=Bearer+tok-SECRET-1234"));
}

#[test]
fn json_escapes_and_ndjson_are_found() {
    assert!(found("{\"echo\":\"\\u0074ok-SECRET-1234\"}"));
    assert!(found("{\"echo\":\"tok\\u002dSECRET\\u002d1234\"}"));
    assert!(found("{\"a\":1}\n{\"echo\":\"\\u0074ok-SECRET-1234\"}\n"));
    // JSON-like text that does not parse.
    assert!(found("echo: \"tok\\u002dSECRET\\u002d1234\" (truncated"));
    assert!(found("echo: tok\\x2dSECRET\\x2d1234"));
}

#[test]
fn base64_and_base64url_are_found_at_any_alignment() {
    for prefix in ["", "a", "ab", "abc"] {
        let raw = format!("{prefix}{TOKEN}-tail");
        let standard = STANDARD.encode(raw.as_bytes());
        let url = URL_SAFE_NO_PAD.encode(raw.as_bytes());
        assert!(
            found(&format!("{{\"blob\":\"{standard}\"}}")),
            "{prefix}: {standard}"
        );
        assert!(found(&format!("data={url}")), "{prefix}: {url}");
    }
    // A base64 blob of JSON that holds the login.
    let inner = STANDARD.encode(format!(
        "{{\"headers\":{{\"authorization\":\"Bearer {TOKEN}\"}}}}"
    ));
    assert!(found(&format!("{{\"payload\":\"{inner}\"}}")));
    // Base64 wrapped across lines, as MIME writes it.
    let long = STANDARD.encode(format!("{}{TOKEN}{}", "x".repeat(60), "y".repeat(60)));
    let wrapped: Vec<String> = long
        .as_bytes()
        .chunks(19)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    assert!(found(&wrapped.join("\r\n")));
}

#[test]
fn hex_is_found() {
    assert!(found(&hex::encode(TOKEN)));
    assert!(found(&hex::encode(TOKEN).to_uppercase()));
}

#[test]
fn a_login_split_across_fields_or_spaces_is_found() {
    assert!(found("{\"a\":\"tok-SEC\",\"b\":\"RET-1234\"}"));
    assert!(found("{\"a\":\"tok-S\",\"b\":\"ECRET-\",\"c\":\"1234\"}"));
    assert!(found("[\"tok-SE\", \"CRET-12\", \"34\"]"));
    assert!(found("tok-SEC RET-1234"));
    assert!(found("tok-SEC\nRET-1234"));
    // A third of it, alone, is still found.
    assert!(found("{\"part\":\"SECRET-12\"}"));
}

#[test]
fn an_answer_without_the_login_passes() {
    assert!(!found("{\"id\":42,\"name\":\"Acme\",\"items\":[1,2,3]}"));
    assert!(!found("plain text with tok- and SECRET words apart"));
    assert!(!watch(&[]).found_in(Some("text/plain"), TOKEN.as_bytes()));
    assert!(watch(&[]).is_empty());
}

#[test]
fn a_large_answer_without_the_login_passes_within_the_budget() {
    // A megabyte of base64 (as an image in JSON would be), with no login.
    let bytes: Vec<u8> = (0..786_432u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let body = format!("{{\"image\":\"{}\"}}", STANDARD.encode(&bytes));
    assert!(!found(&body));
}

#[test]
fn a_basic_login_is_found_whole_but_its_username_alone_is_not() {
    let pair = Zeroizing::new("owner@example.com:api-token-0123456789".to_owned());
    let header = Zeroizing::new(format!("Basic {}", STANDARD.encode(pair.as_str())));
    let watch = LoginWatch::with_whole(std::slice::from_ref(&header), std::slice::from_ref(&pair));
    let json = |body: String| watch.found_in(Some("application/json"), body.as_bytes());
    assert!(json(format!("{{\"auth\":\"{}\"}}", header.as_str())));
    assert!(json(format!("{{\"pair\":\"{}\"}}", pair.as_str())));
    // A profile answer that names the person is not withheld.
    assert!(!json(
        "{\"emailAddress\":\"owner@example.com\",\"name\":\"Owner\"}".to_owned()
    ));
}

#[test]
fn a_header_with_its_scheme_is_found_whole_and_its_credential_in_pieces() {
    let header = Zeroizing::new(format!("Bearer {TOKEN}"));
    let credential = Zeroizing::new(TOKEN.to_owned());
    let watch = LoginWatch::with_whole(&[credential], std::slice::from_ref(&header));
    let text = |body: &str| watch.found_in(Some("text/plain"), body.as_bytes());
    assert!(text(header.as_str()));
    assert!(text("{\"part\":\"SECRET-12\"}"));
    // Plain words about the scheme are not withheld.
    assert!(!text("send a Bearer token in the Authorization header"));
}

#[test]
fn split_fields_are_joined_in_the_order_written_not_by_key() {
    // Keys sorted the other way from the pieces, each shorter than a piece.
    assert!(found("{\"z\":\"tok-SEC\",\"a\":\"RET-1234\"}"));
    assert!(found("{\"z\":\"tok-S\",\"m\":\"ECRET-\",\"a\":\"1234\"}"));
    // A cut-off body that does not parse.
    assert!(found("{\"z\":\"tok-S\",\"m\":\"ECRET-\",\"a\":\"1234\""));
    // A piece given as a number.
    assert!(found("{\"z\":\"tok-SECRET-\",\"a\":1234}"));
}

#[test]
fn unicode_spaces_and_invisible_characters_do_not_split_the_login() {
    for gap in [
        '\u{00A0}', '\u{2009}', '\u{3000}', '\u{200B}', '\u{FEFF}', '\u{00AD}',
    ] {
        let raw = format!("tok-SE{gap}CRET-1234");
        assert!(found(&raw), "{:?}", gap);
        let escaped = format!("{{\"echo\":\"tok-SE\\u{:04x}CRET-1234\"}}", gap as u32);
        assert!(found(&escaped), "{escaped}");
    }
}

#[test]
fn a_string_the_body_cuts_off_still_joins_the_login() {
    let watch = watch(&["abcd1234"]);
    let json = |body: &str| watch.found_in(Some("application/json"), body.as_bytes());
    assert!(json("{\"a\":\"abcd\",\"b\":\"1234"));
    // `\u0033` is `3`: the cut-off value unescapes to `1234`.
    assert!(json("{\"b\":\"abcd\",\"a\":\"12\\u00334"));
}

#[test]
fn format_characters_invalid_bytes_and_controls_do_not_split_the_login() {
    let watch = watch(&["abcd1234"]);
    let json = |body: &[u8]| watch.found_in(Some("application/json"), body);
    assert!(json(b"{\"x\":\"abcd\\u20661234\"}"));
    assert!(json("{\"x\":\"abcd\u{2066}1234\"}".as_bytes()));
    assert!(json(b"abcd\xff1234"));
    assert!(json(b"abcd\x011234"));
    assert!(json(b"{\"x\":\"abcd\\u00001234\"}"));
    assert!(json("abcd\u{E0041}1234".as_bytes()));
    assert!(json(b"abcd*1234"));
    // An answer that holds neither half is not withheld.
    assert!(!json(b"{\"x\":\"nothing to see\"}"));
}
