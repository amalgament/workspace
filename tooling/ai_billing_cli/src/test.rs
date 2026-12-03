use super::*;

#[test]
fn supplier_fee_rate_file_preserves_exact_units_and_provenance() {
    let input = serde_json::json!({
        "version": "e85e4376-5211-4d98-8bc9-c2a729f1468b",
        "provider": "test-provider",
        "model": "test-model",
        "effectiveAt": "2026-11-09T00:00:00Z",
        "validUntil": "2026-11-10T00:00:00Z",
        "source": "https://example.test/test-only-rate",
        "verifiedAt": "2026-11-08T20:00:00Z",
        "cacheWritePolicy": "five_minutes",
        "counterSemantics": "disjoint",
        "supplierFeeBps": 550,
        "providerTokens": {
            "inputPicoUsdPerToken": 1_000_000,
            "outputPicoUsdPerToken": 5_000_000,
            "cacheReadPicoUsdPerToken": 100_000,
            "cacheWritePicoUsdPerToken": 1_250_000,
            "reasoningPicoUsdPerToken": 5_000_000
        }
    });
    let file: RateFile = serde_json::from_value(input).unwrap();
    let publication = file.into_publication().unwrap();
    assert_eq!(publication.snapshot.model.provider(), "test-provider");
    assert_eq!(publication.snapshot.model.model(), "test-model");
    assert_eq!(publication.provider_tokens.input, 1_000_000);
    assert_eq!(publication.snapshot.tokens.input, 1_055_000);
    assert_eq!(publication.snapshot.tokens.cache_read, 105_500);
    assert_eq!(publication.supplier_fee_bps, 550);
    assert_eq!(
        publication.cache_write_policy,
        CacheWritePolicy::FiveMinutes
    );
    assert_eq!(publication.counter_semantics, CounterSemantics::Disjoint);
}

#[test]
fn rate_file_refuses_unreviewed_shapes_and_invalid_windows() {
    let base = serde_json::json!({
        "version": "e85e4376-5211-4d98-8bc9-c2a729f1468b",
        "provider": "test-provider",
        "model": "test-model",
        "effectiveAt": "2026-11-09T00:00:00Z",
        "validUntil": "2026-11-10T00:00:00Z",
        "source": "https://example.test/test-only-rate",
        "verifiedAt": "2026-11-08T20:00:00Z",
        "cacheWritePolicy": "five_minutes",
        "counterSemantics": "disjoint",
        "supplierFeeBps": 0,
        "providerTokens": {
            "inputPicoUsdPerToken": 1_000_000,
            "outputPicoUsdPerToken": 5_000_000,
            "cacheReadPicoUsdPerToken": 100_000,
            "cacheWritePicoUsdPerToken": 1_250_000,
            "reasoningPicoUsdPerToken": 5_000_000
        }
    });
    let mut extra = base.clone();
    extra["prompt"] = serde_json::json!("must not enter a rate file");
    assert!(serde_json::from_value::<RateFile>(extra).is_err());
    let mut insecure = base.clone();
    insecure["source"] = serde_json::json!("http://untrusted.example/rate");
    assert!(
        serde_json::from_value::<RateFile>(insecure)
            .unwrap()
            .into_publication()
            .is_err()
    );
    let mut embedded_secret = base.clone();
    embedded_secret["source"] = serde_json::json!("https://user:token@example.test/rate");
    assert!(
        serde_json::from_value::<RateFile>(embedded_secret)
            .unwrap()
            .into_publication()
            .is_err()
    );
    let mut zero = base.clone();
    zero["providerTokens"]["inputPicoUsdPerToken"] = serde_json::json!(0);
    assert!(
        serde_json::from_value::<RateFile>(zero)
            .unwrap()
            .into_publication()
            .is_err()
    );
    let mut excessive_fee = base.clone();
    excessive_fee["supplierFeeBps"] = serde_json::json!(10_001);
    assert!(
        serde_json::from_value::<RateFile>(excessive_fee)
            .unwrap()
            .into_publication()
            .is_err()
    );
    let mut expired = base;
    expired["validUntil"] = expired["effectiveAt"].clone();
    assert!(
        serde_json::from_value::<RateFile>(expired)
            .unwrap()
            .into_publication()
            .is_err()
    );
}
