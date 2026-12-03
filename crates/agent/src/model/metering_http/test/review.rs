use super::*;

#[tokio::test]
async fn prepaid_deployment_refuses_unscoped_provider_calls_before_network() {
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_required_financial(true);
    assert!(client.send::<_, Bytes>(request()).await.is_err());
    let tracking = MeteringContext::new(
        FinancialMode::TrackingOnly,
        FinancialCapability::Unavailable,
        UsageContext::system(AiFeature::Chat),
        vec![],
    );
    assert!(
        tracking
            .scope(client.send::<_, Bytes>(request()))
            .await
            .is_err()
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    client
        .with_external_payer()
        .send::<_, Bytes>(request())
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    let funded_transport = Transport::new(anthropic_response());
    let funded_client = MeteredHttpClient::new(
        funded_transport.clone(),
        "anthropic",
        WireProtocol::Anthropic,
    )
    .with_required_financial(true);
    context(
        Arc::new(Journal::default()),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(funded_client.send::<_, Bytes>(request()))
    .await
    .unwrap();
    assert_eq!(funded_transport.calls.load(Ordering::SeqCst), 1);
}

/// Session names and activity lines are platform overhead (owner decision,
/// 2026-11-19). A prepaid transport sends them with no funded scope, even
/// from inside one, while a customer's agent turn still needs its funded
/// scope and is refused without one.
#[tokio::test]
async fn prepaid_deployment_sends_platform_overhead_but_not_unfunded_customer_calls() {
    let owner = || {
        macro_user_id::user_id::MacroUserIdStr::try_from("macro|owner@example.com".to_owned())
            .unwrap()
    };
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_required_financial(true);

    // A customer's agent turn outside a funded scope: refused before network.
    let turn = UsageContext::new(AiFeature::AgentSession, owner());
    MeteringContext::require_usage(&turn).unwrap();
    let unfunded = MeteringContext::for_operation(&PricedRecorder, &turn);
    assert!(
        unfunded
            .as_ref()
            .is_none_or(|context| !context.is_platform_overhead())
    );
    let Err(error) = MeteringContext::carry(unfunded, client.send::<_, Bytes>(request())).await
    else {
        panic!("an unfunded customer call is refused");
    };
    assert!(
        format!("{error:?}").contains("CapabilityUnavailable"),
        "{error:?}"
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    // Naming, the activity line and Auto-mode routing go out, unfunded.
    for feature in ai_usage::PLATFORM_OVERHEAD_AI_FEATURES {
        let usage = UsageContext::new(feature, owner());
        MeteringContext::require_usage(&usage).unwrap();
        let overhead = MeteringContext::for_operation(&PricedRecorder, &usage)
            .expect("platform overhead gets its own scope");
        assert!(overhead.is_platform_overhead());
        assert!(!overhead.activated());
        overhead
            .scope(client.send::<_, Bytes>(request()))
            .await
            .unwrap();
    }
    let overhead_calls = ai_usage::PLATFORM_OVERHEAD_AI_FEATURES.len();
    assert_eq!(transport.calls.load(Ordering::SeqCst), overhead_calls);

    // Inside a funded run, overhead still takes its own unfunded scope (and
    // its attribution need not match the run's), while the run's own calls
    // keep the run's funded scope.
    let journal = Arc::new(Journal::default());
    let funded = context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    );
    funded
        .scope(async {
            let rename = UsageContext::new(AiFeature::ChatRename, owner());
            MeteringContext::require_usage(&rename).unwrap();
            let overhead = MeteringContext::for_operation(&PricedRecorder, &rename).unwrap();
            assert!(overhead.is_platform_overhead() && !overhead.activated());
            // A transport call takes the scope it is built in, so it is
            // built inside the overhead scope, as production callers do
            // (`complete_capped`). Built out here it would carry the run's.
            overhead
                .scope(async { client.send::<_, Bytes>(request()).await })
                .await
                .unwrap();
            let same_run = MeteringContext::for_operation(
                &PricedRecorder,
                &UsageContext::system(AiFeature::Chat),
            )
            .unwrap();
            assert!(same_run.activated());
            assert!(
                MeteringContext::require_usage(&UsageContext::new(
                    AiFeature::AgentSession,
                    owner()
                ))
                .is_err(),
                "a customer call still must match the funded run's attribution"
            );
        })
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), overhead_calls + 1);
    assert!(
        journal.begins.lock().unwrap().is_empty(),
        "overhead inside a funded run is never held against it"
    );
}

#[test]
fn nullable_anthropic_counters_are_absent_but_required_and_malformed_counts_are_not() {
    assert_eq!(
        normalize(
            WireProtocol::Anthropic,
            &json!({
                "input_tokens": 10, "output_tokens": 2, "cache_creation": null,
                "cache_read_input_tokens": null, "cache_creation_input_tokens": null
            })
        ),
        Some(TrustedTokenUsage::from_disjoint(10, 2, 0, 0, 0))
    );
    for usage in [
        json!({"input_tokens": 10}),
        json!({"input_tokens": 10, "output_tokens": null}),
        json!({"input_tokens": 10, "output_tokens": 2, "cache_creation": 3}),
        json!({"input_tokens": 10, "output_tokens": 2, "cache_read_input_tokens": -1}),
        json!({"input_tokens": 10, "output_tokens": 2, "cache_creation_input_tokens": "3"}),
    ] {
        assert!(normalize(WireProtocol::Anthropic, &usage).is_none());
    }
    let mut facts = Facts::new(WireProtocol::Anthropic, false, None);
    facts.event(br#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}}"#);
    facts.event(br#"{"type":"message_delta","usage":{"input_tokens":null,"output_tokens":7,"cache_read_input_tokens":null,"cache_creation_input_tokens":null,"cache_creation":null}}"#);
    facts.event(br#"{"type":"message_delta","usage":{"output_tokens":null}}"#);
    facts.event(br#"{"type":"message_stop"}"#);
    assert_eq!(
        facts.evidence(),
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 7, 3, 2, 0))
    );
}

const SSE: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

#[tokio::test(start_paused = true)]
async fn live_stream_outlives_drain_budget_without_truncation() {
    let journal = Arc::new(Journal::default());
    let client = MeteredHttpClient::new(
        Transport {
            stall: true,
            connect_delay: DRAIN_TIMEOUT * 2,
            ..Transport::new(SSE)
        },
        "anthropic",
        WireProtocol::Anthropic,
    );
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        let mut stream = client.send_streaming(request()).await.unwrap().into_body();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, SSE.as_bytes());
    })
    .await;
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 7, 0, 0, 0))
    );
}

#[tokio::test(start_paused = true)]
async fn dropped_stream_has_a_bounded_drain_and_interrupted_evidence() {
    let journal = Arc::new(Journal::default());
    let client = MeteredHttpClient::new(
        Transport {
            stall: true,
            ..Transport::new(SSE)
        },
        "anthropic",
        WireProtocol::Anthropic,
    );
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        drop(client.send_streaming(request()).await.unwrap());
    })
    .await;
    tokio::task::yield_now().await;
    tokio::time::advance(DRAIN_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Missing(UnresolvedReason::Interrupted)
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_before_stream_headers_shares_one_drain_budget_with_body() {
    for connect_delay in [Duration::from_secs(200), DRAIN_TIMEOUT * 2] {
        let journal = Arc::new(Journal::default());
        let transport = Transport {
            connect_delay,
            stall: true,
            ..Transport::new(SSE)
        };
        let client =
            MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
        let scope = context(
            journal.clone(),
            WireProtocol::Anthropic,
            "anthropic",
            "model",
        );
        let caller =
            tokio::spawn(async move { scope.scope(client.send_streaming(request())).await });
        while transport.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        caller.abort();
        let _ = caller.await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(201)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(journal.finals.lock().unwrap().is_empty());
        tokio::time::advance(Duration::from_secs(100)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            journal.finals.lock().unwrap()[0].usage,
            UsageEvidence::Missing(UnresolvedReason::Interrupted)
        );
    }
}

#[tokio::test]
async fn mixed_session_scopes_preserve_identity_and_new_financial_activation() {
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};
    let owner = UsageContext::new(
        AiFeature::Chat,
        "macro|owner@example.com".to_owned().try_into().unwrap(),
    );
    let other = UsageContext::new(
        AiFeature::Chat,
        "macro|other@example.com".to_owned().try_into().unwrap(),
    );
    for stored_mode in [FinancialMode::Activated, FinancialMode::TrackingOnly] {
        for current_mode in [
            FinancialMode::Activated,
            FinancialMode::TrackingOnly,
            FinancialMode::Legacy,
        ] {
            let journal = Arc::new(Journal::default());
            let stored = MeteringContext::new(
                stored_mode,
                FinancialCapability::Available(journal.clone()),
                owner.clone(),
                vec![],
            );
            let current = MeteringContext::new(
                current_mode,
                FinancialCapability::Available(journal),
                other.clone(),
                vec![],
            );
            let agent = crate::AgentLoop::new(Arc::new(super::PricedRecorder));
            let mut session = stored
                .scope(agent.test_session(
                    Arc::new(ai_toolset::AsyncToolCollection::<()>::new()),
                    Arc::new(()),
                    "system",
                    owner.clone(),
                    MockCompletionModel::from_stream_turns([vec![
                        MockStreamEvent::text("done"),
                        MockStreamEvent::final_response_with_default_usage(),
                    ]]),
                ))
                .await;
            let result = current
                .scope(session.send_message(vec![rig_core::message::Message::user("hello")]))
                .await;
            if current_mode == FinancialMode::Activated {
                assert!(result.err().unwrap().to_string().contains("attribution"));
            } else {
                let mut stream = result.unwrap();
                while let Some(item) = stream.next().await {
                    item.unwrap();
                }
            }
        }
    }
}
