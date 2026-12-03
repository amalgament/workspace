use super::*;
use crate::domain::ownership::{NotOwned, txt_record};

#[test]
fn the_toolset_offers_the_four_tools_with_honest_annotations() {
    let tools = site_capture_toolset();
    let mut names: Vec<&str> = tools.tools.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "CaptureSite",
            "ComparePage",
            "ImportSite",
            "ReadSiteCapture"
        ]
    );
    const {
        assert!(CaptureSite::ANNOTATIONS.open_world);
        assert!(!CaptureSite::ANNOTATIONS.kind.read_only_hint());
        assert!(ReadSiteCapture::ANNOTATIONS.kind.read_only_hint());
        assert!(!ReadSiteCapture::ANNOTATIONS.open_world);
    }
}

#[test]
fn a_refusal_tells_the_model_the_record_to_add() {
    let error = tool_error(CaptureError::NotOwned(NotOwned {
        reason: "I can only copy a site your business controls.".to_owned(),
        record: Some(txt_record("example.com", "abc")),
    }));
    assert_eq!(
        error.description,
        "I can only copy a site your business controls. Record: type TXT, name \
         _amalgament-site.example.com, value amalgament-site=abc"
    );
}

#[test]
fn unknown_fields_and_bad_targets_are_refused() {
    let extra: Result<CaptureSite, _> =
        serde_json::from_value(serde_json::json!({"url": "example.com", "owner": true}));
    assert!(extra.is_err());
    let import: ImportSite = serde_json::from_value(serde_json::json!({
        "captureId": "01900000-0000-7000-8000-000000000000", "target": "codeProject"
    }))
    .expect("import");
    assert_eq!(import.target, ImportKind::CodeProject);
}

#[tokio::test]
async fn without_a_service_the_tools_say_capturing_is_off() {
    let context = SiteCaptureToolContext::default();
    let error = service(&context).err().expect("off");
    assert_eq!(error.description, NOT_AVAILABLE);
}
