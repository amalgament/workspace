use std::sync::Mutex;

use notification::domain::models::{Notification, NotificationResult, SendNotificationRequest};
use notification::domain::service::SendNotificationError;
use rootcause::Report;
use serde::Serialize;

use super::*;

const WORKSPACE: &str = "https://console.example.com";

/// Records every request as JSON, the way the queued ingress serializes it.
#[derive(Default)]
struct RecordingIngress(Mutex<Vec<serde_json::Value>>);

impl NotificationIngress for RecordingIngress {
    async fn send_notification<
        'a,
        T: Notification + Clone + 'static,
        U: Serialize + Send + Sync + 'static,
    >(
        &'a self,
        req: SendNotificationRequest<'a, T, U>,
    ) -> Result<Option<NotificationResult<'a>>, Report<SendNotificationError>> {
        self.0.lock().unwrap().push(serde_json::to_value(&req).unwrap());
        Ok(None)
    }
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.com").unwrap()
}

fn note(link: Option<&str>, recipient: Option<&str>) -> OwnerNoteRequest {
    OwnerNoteRequest {
        text: "Three loans funded today.".to_owned(),
        link: link.map(str::to_owned),
        recipient: recipient.map(str::to_owned),
    }
}

async fn send(request: OwnerNoteRequest) -> (Result<(), OwnerNoteError>, Vec<serde_json::Value>) {
    let ingress = RecordingIngress::default();
    let result = send_owner_note(&ingress, &owner(), true, &request, WORKSPACE).await;
    (result, ingress.0.into_inner().unwrap())
}

#[tokio::test]
async fn the_owner_gets_the_note_with_its_workspace_link() {
    let (result, sent) = send(note(Some("/app/crm/pipelines/1"), None)).await;

    result.unwrap();
    assert_eq!(sent.len(), 1);
    let json = sent[0].to_string();
    assert!(json.contains(AgentMessageMetadata::TYPE_NAME), "{json}");
    assert!(json.contains("Three loans funded today."), "{json}");
    assert!(json.contains("/app/crm/pipelines/1"), "{json}");
    assert!(json.contains("Your routine"), "{json}");
    assert!(json.contains("owner@example.com"), "{json}");
}

#[tokio::test]
async fn naming_the_owner_as_recipient_is_allowed() {
    let (result, sent) = send(note(None, Some("macro|OWNER@example.com"))).await;

    result.unwrap();
    assert_eq!(sent.len(), 1);
}

#[tokio::test]
async fn any_other_recipient_is_refused_and_nothing_is_sent() {
    let (result, sent) = send(note(None, Some("macro|teammate@example.com"))).await;

    assert!(matches!(
        result,
        Err(OwnerNoteError::Refused(OwnerNoteRefusal::NotTheOwner))
    ));
    assert!(sent.is_empty());
}

#[tokio::test]
async fn an_outside_link_is_refused_and_nothing_is_sent() {
    for link in [
        "https://evil.example.net/login",
        "//evil.example.net/login",
        "https://console.example.com.evil.net/app",
        "http://console.example.com/app",
        "javascript:alert(1)",
        "https://user@console.example.com/app",
        "/\\evil.example.net",
    ] {
        let (result, sent) = send(note(Some(link), None)).await;

        assert!(
            matches!(
                result,
                Err(OwnerNoteError::Refused(OwnerNoteRefusal::OutsideLink))
            ),
            "{link}"
        );
        assert!(sent.is_empty(), "{link}");
    }
}

#[tokio::test]
async fn a_link_on_the_workspaces_own_address_is_kept() {
    let (result, sent) = send(note(Some("https://console.example.com/app/md/1"), None)).await;

    result.unwrap();
    assert!(sent[0].to_string().contains("https://console.example.com/app/md/1"));
}

#[tokio::test]
async fn an_empty_note_is_refused() {
    let mut request = note(None, None);
    request.text = "  ".to_owned();

    let (result, sent) = send(request).await;

    assert!(matches!(
        result,
        Err(OwnerNoteError::Refused(OwnerNoteRefusal::Empty))
    ));
    assert!(sent.is_empty());
}
