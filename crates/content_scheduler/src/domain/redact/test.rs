use super::*;

#[test]
fn every_url_is_taken_out_and_the_rest_kept() {
    let text = r#"upload failed for "https://bucket.s3.amazonaws.com/a.png?X-Amz-Signature=abc" and http://x.test/y, status 400"#;
    assert_eq!(
        redact_urls(text),
        r#"upload failed for "[url]" and [url] status 400"#
    );
    assert_eq!(redact_urls("no links here"), "no links here");
}
