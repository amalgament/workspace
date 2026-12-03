//! Fixtures follow the published layouts of an Exchange Online NDR and a
//! Gmail delivery status notification, with example addresses; no real
//! message is copied.

use serde_json::json;

use super::*;

const EXCHANGE_NDR: &str = include_str!("fixtures/exchange_ndr.html");
const EXCHANGE_DELAY: &str = include_str!("fixtures/exchange_delay.html");
const GMAIL_DSN: &str = include_str!("fixtures/gmail_dsn.txt");
const ORIGINAL: &str = "SN6PR04MB1234ABCD@SN6PR04MB1234.namprd04.prod.outlook.com";

fn exchange_headers() -> Value {
    json!([
        {"name": "Content-Type", "value": "multipart/report; report-type=delivery-status; boundary=\"_000_\""},
        {"name": "X-MS-Exchange-Message-Is-Ndr", "value": ""},
        {"name": "In-Reply-To", "value": format!("<{ORIGINAL}>")},
        {"name": "References", "value": format!("<{ORIGINAL}>")},
        {"name": "Auto-Submitted", "value": "auto-replied"},
    ])
}

fn exchange<'a>(html: &'a str, headers: &'a Value) -> ReportMessage<'a> {
    ReportMessage {
        from: Some("MicrosoftExchange329e71ec88ae4615bbc36ab6ce41109e@sender.example.org"),
        subject: Some("Undeliverable: Your rate quote"),
        headers: Some(headers),
        body_text: None,
        body_html: Some(html),
    }
}

fn sent_to() -> Vec<String> {
    vec![
        "Lead <lead@example.com>".to_owned(),
        "other@example.com".to_owned(),
    ]
}

#[test]
fn an_exchange_ndr_names_the_failed_recipient_and_the_message_it_answers() {
    let headers = exchange_headers();
    let bounce = read(exchange(EXCHANGE_NDR, &headers)).unwrap();
    assert_eq!(bounce.answers, vec![ORIGINAL.to_owned()]);
    assert_eq!(bounce.status.as_deref(), Some("5.1.10"));
    // The returned message's own headers (both recipients) are not read.
    assert!(!bounce.named.contains(&"other@example.com".to_owned()));
    assert_eq!(
        bounced(&bounce, &sent_to()),
        vec!["lead@example.com".to_owned()]
    );
}

#[test]
fn an_exchange_delay_is_not_a_bounce() {
    let headers = exchange_headers();
    assert_eq!(read(exchange(EXCHANGE_DELAY, &headers)), None);
}

#[test]
fn a_gmail_dsn_names_its_recipient_by_header() {
    let headers = json!([
        {"name": "X-Failed-Recipients", "value": "lead@example.com"},
        {"name": "In-Reply-To", "value": format!("<{ORIGINAL}>")},
    ]);
    let bounce = read(ReportMessage {
        from: Some("Mail Delivery Subsystem <mailer-daemon@googlemail.com>"),
        subject: Some("Delivery Status Notification (Failure)"),
        headers: Some(&headers),
        body_text: Some(GMAIL_DSN),
        body_html: None,
    })
    .unwrap();
    assert_eq!(bounce.named, vec!["lead@example.com".to_owned()]);
    assert_eq!(bounce.status.as_deref(), Some("5.1.1"));
    assert_eq!(
        bounced(&bounce, &sent_to()),
        vec!["lead@example.com".to_owned()]
    );
}

#[test]
fn a_gmail_delay_is_not_a_bounce() {
    assert_eq!(
        read(ReportMessage {
            from: Some("mailer-daemon@googlemail.com"),
            subject: Some("Delivery Status Notification (Delay)"),
            headers: None,
            body_text: Some(
                "Your message has not been delivered yet. Gmail will retry for 46 more hours."
            ),
            body_html: None,
        }),
        None
    );
}

#[test]
fn a_person_writing_about_a_bounce_is_not_one() {
    // An ordinary sender quoting a failure, with no report header.
    assert_eq!(
        read(ReportMessage {
            from: Some("friend@example.com"),
            subject: Some("Undeliverable: Your rate quote"),
            headers: Some(&json!([])),
            body_text: Some("Your message to lead@example.com couldn't be delivered. 550 5.1.1"),
            body_html: None,
        }),
        None
    );
}

#[test]
fn a_report_with_only_a_temporary_status_is_not_a_bounce() {
    assert_eq!(
        read(ReportMessage {
            from: Some("postmaster@example.net"),
            subject: Some("Returned mail"),
            headers: None,
            body_text: Some("lead@example.com: 452 4.2.2 Mailbox full"),
            body_html: None,
        }),
        None
    );
}

#[test]
fn the_providers_wording_counts_when_no_status_is_given() {
    let bounce = read(ReportMessage {
        from: Some("postmaster@example.net"),
        subject: Some("Undeliverable"),
        headers: None,
        body_text: Some("Your message to lead@example.com couldn't be delivered."),
        body_html: None,
    })
    .unwrap();
    assert_eq!(bounce.status, None);
    assert_eq!(
        bounced(&bounce, &sent_to()),
        vec!["lead@example.com".to_owned()]
    );
}

#[test]
fn only_a_recipient_of_the_sent_message_can_bounce() {
    let bounce = Bounce {
        answers: Vec::new(),
        named: vec!["stranger@example.com".to_owned()],
        status: Some("5.1.1".to_owned()),
    };
    assert!(bounced(&bounce, &sent_to()).is_empty());
    // A report naming nobody counts for a message to one person only.
    let unnamed = Bounce {
        named: Vec::new(),
        ..bounce
    };
    assert_eq!(
        bounced(&unnamed, &["lead@example.com".to_owned()]),
        vec!["lead@example.com".to_owned()]
    );
    assert!(bounced(&unnamed, &sent_to()).is_empty());
}

#[test]
fn report_senders_are_recognized() {
    for from in [
        "MAILER-DAEMON@example.net",
        "Mail Delivery System <postmaster@example.net>",
        "mail-delivery-subsystem@example.net",
        "MicrosoftExchange329e71ec88ae4615bbc36ab6ce41109e@example.org",
    ] {
        assert!(is_report_sender(from), "{from}");
    }
    for from in [
        "postmaster.team@example.net",
        "microsoftexchange@example.org",
        "lead@example.com",
    ] {
        assert!(!is_report_sender(from), "{from}");
    }
}

#[test]
fn status_codes_are_read_whole() {
    assert_eq!(
        status_codes("550 5.1.10 resolver"),
        vec!["5.1.10".to_owned()]
    );
    assert_eq!(
        status_codes("version 15.5.1.2 and 4.4.7."),
        vec!["4.4.7".to_owned()]
    );
    assert!(status_codes("call 555-1234").is_empty());
}

mod handling {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Store {
        report: Option<StoredReport>,
        sent: Option<AnsweredSend>,
        asked_answers: Mutex<Vec<String>>,
        recorded: Mutex<Vec<(Uuid, Option<String>, Vec<String>)>>,
    }

    impl BounceStore for Store {
        async fn report(&self, _: Uuid, _: Uuid) -> anyhow::Result<Option<StoredReport>> {
            Ok(self.report.clone())
        }

        async fn answered_send(
            &self,
            _: Uuid,
            _: Uuid,
            _: Uuid,
            answers: &[String],
        ) -> anyhow::Result<Option<AnsweredSend>> {
            self.asked_answers
                .lock()
                .unwrap()
                .extend(answers.iter().cloned());
            Ok(self.sent.clone())
        }

        async fn record(
            &self,
            _: Uuid,
            _: &MacroUserIdStr<'_>,
            _: Uuid,
            sent: Uuid,
            status: Option<&str>,
            addresses: &[String],
        ) -> anyhow::Result<Vec<Uuid>> {
            self.recorded.lock().unwrap().push((
                sent,
                status.map(str::to_owned),
                addresses.to_vec(),
            ));
            Ok(vec![Uuid::nil()])
        }
    }

    fn owner() -> MacroUserIdStr<'static> {
        MacroUserIdStr::parse_from_str("macro|owner@example.org").unwrap()
    }

    fn ndr() -> StoredReport {
        StoredReport {
            thread_id: Uuid::now_v7(),
            from: Some(
                "MicrosoftExchange329e71ec88ae4615bbc36ab6ce41109e@sender.example.org".to_owned(),
            ),
            subject: Some("Undeliverable: Your rate quote".to_owned()),
            headers: Some(exchange_headers()),
            body_text: None,
            body_html: Some(EXCHANGE_NDR.to_owned()),
        }
    }

    #[tokio::test]
    async fn an_ndr_holds_the_failed_recipient_of_the_message_it_answers() {
        let sent = Uuid::now_v7();
        let store = Store {
            report: Some(ndr()),
            sent: Some(AnsweredSend {
                message_id: sent,
                recipients: sent_to(),
            }),
            ..Store::default()
        };
        let held = handle_received(&store, Uuid::now_v7(), &owner(), Uuid::now_v7())
            .await
            .unwrap();
        assert_eq!(held, vec!["lead@example.com".to_owned()]);
        assert_eq!(
            *store.asked_answers.lock().unwrap(),
            vec![ORIGINAL.to_owned()]
        );
        assert_eq!(
            *store.recorded.lock().unwrap(),
            vec![(
                sent,
                Some("5.1.10".to_owned()),
                vec!["lead@example.com".to_owned()]
            )]
        );
    }

    #[tokio::test]
    async fn nothing_is_held_without_a_report_a_sent_message_or_a_recipient() {
        // No synced message (no mailbox, or it was deleted).
        let store = Store::default();
        assert!(
            handle_received(&store, Uuid::now_v7(), &owner(), Uuid::now_v7())
                .await
                .unwrap()
                .is_empty()
        );

        // An ordinary message.
        let store = Store {
            report: Some(StoredReport {
                from: Some("lead@example.com".to_owned()),
                subject: Some("Re: Your rate quote".to_owned()),
                body_text: Some("Thanks!".to_owned()),
                ..StoredReport::default()
            }),
            ..Store::default()
        };
        assert!(
            handle_received(&store, Uuid::now_v7(), &owner(), Uuid::now_v7())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.asked_answers.lock().unwrap().is_empty());

        // A report answering nothing this inbox sent.
        let store = Store {
            report: Some(ndr()),
            ..Store::default()
        };
        assert!(
            handle_received(&store, Uuid::now_v7(), &owner(), Uuid::now_v7())
                .await
                .unwrap()
                .is_empty()
        );

        // A report for a message that did not go to the address it names.
        let store = Store {
            report: Some(ndr()),
            sent: Some(AnsweredSend {
                message_id: Uuid::now_v7(),
                recipients: vec![
                    "someone@example.net".to_owned(),
                    "else@example.net".to_owned(),
                ],
            }),
            ..Store::default()
        };
        assert!(
            handle_received(&store, Uuid::now_v7(), &owner(), Uuid::now_v7())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.recorded.lock().unwrap().is_empty());
    }

    #[test]
    fn only_report_shaped_messages_are_read_in_full() {
        assert!(may_be_report(Some("mailer-daemon@googlemail.com"), None));
        assert!(may_be_report(
            Some("someone@example.net"),
            Some("Undeliverable: hi")
        ));
        assert!(may_be_report(
            None,
            Some("Delivery Status Notification (Failure)")
        ));
        assert!(!may_be_report(
            Some("lead@example.com"),
            Some("Re: Your rate quote")
        ));
    }
}
