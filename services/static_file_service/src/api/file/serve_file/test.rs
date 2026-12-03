use super::*;
use chrono::Utc;

fn metadata(content_type: &str) -> MetadataObject {
    MetadataObject {
        file_id: "01a1".to_owned(),
        owner_id: "owner".to_owned(),
        content_type: content_type.to_owned(),
        is_uploaded: true,
        last_accessed: Utc::now(),
        extension_data: None,
        file_name: "a.png".to_owned(),
        s3_key: "file/01a1".to_owned(),
    }
}

#[test]
fn a_read_redirects_to_the_signed_url_and_keeps_it_out_of_referers() {
    let url = "https://bucket.s3.us-east-2.amazonaws.com/file/01a1?X-Amz-Signature=abc";
    let response = redirect(url);

    assert_eq!(response.status(), StatusCode::FOUND);
    let headers = response.headers();
    assert_eq!(headers[header::LOCATION], url);
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(headers[header::CACHE_CONTROL], CACHE_CONTROL);
}

#[test]
fn a_head_answers_the_stored_content_type() {
    let response = head(&metadata("image/png"));

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
}

#[test]
fn a_stored_content_type_that_is_no_header_value_is_served_as_bytes() {
    let response = head(&metadata("image/png\nx"));

    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/octet-stream"
    );
}
