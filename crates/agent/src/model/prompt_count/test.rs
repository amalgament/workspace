use super::*;
use serde_json::json;

const FIXED_STRINGS: [&str; 4] = [
    "Hello, world!",
    "The quick brown fox jumps over the lazy dog.",
    "数据库迁移已完成。",
    r#"{"name":"lookup","input":{"query":"total $1,234.56","limit":10}}"#,
];

/// Each pinned tokenizer loads (its SHA-256 matches the vendor's file) and
/// counts fixed strings to the same numbers, so a changed file, library or
/// regex engine is caught.
#[test]
fn each_tokenizer_counts_fixed_strings() {
    let expected: [(LocalTokenizer, [u64; 4]); 2] = [
        (LocalTokenizer::DeepSeekV41Flash1017, [4, 10, 4, 22]),
        (LocalTokenizer::MistralLarge4, [4, 10, 6, 21]),
    ];
    let mut actual = Vec::new();
    for (tokenizer, _) in expected {
        let counts: Vec<Option<u64>> = FIXED_STRINGS
            .iter()
            .map(|text| tokenizer.count_text(text))
            .collect();
        actual.push((tokenizer, counts));
    }
    for ((tokenizer, counts), (_, want)) in actual.iter().zip(expected) {
        let got: Vec<u64> = counts.iter().map(|count| count.unwrap()).collect();
        assert_eq!(got, want, "{tokenizer:?}: all counts {actual:?}");
    }
}

/// The tokenizer turns text back into itself: it is a real byte-level BPE of
/// the text, not a lookup that drops what it does not know.
#[test]
fn each_tokenizer_round_trips_text() {
    for tokenizer in [
        LocalTokenizer::DeepSeekV41Flash1017,
        LocalTokenizer::MistralLarge4,
    ] {
        let loaded = tokenizer.tokenizer().unwrap();
        for text in FIXED_STRINGS {
            let ids = loaded.encode_fast(text, false).unwrap().get_ids().to_vec();
            assert_eq!(loaded.decode(&ids, false).unwrap(), text, "{tokenizer:?}");
        }
    }
}

/// A file that is not the pinned one is never used.
#[test]
fn a_tokenizer_that_is_not_the_pinned_file_is_not_loaded() {
    let wrong_digest = "0".repeat(64);
    assert!(
        load(
            LocalTokenizer::DeepSeekV41Flash1017,
            DEEPSEEK_V41_FLASH_1017,
            &wrong_digest
        )
        .is_none()
    );
    assert!(
        load(
            LocalTokenizer::MistralLarge4,
            b"not gzip",
            MISTRAL_LARGE_4_SHA256
        )
        .is_none()
    );
}

/// Special-token text inside a prompt is counted as the text it is, so a
/// prompt cannot make itself one token here and more on the provider.
#[test]
fn special_token_text_counts_as_text() {
    let deepseek = LocalTokenizer::DeepSeekV41Flash1017
        .count_text("<｜User｜>")
        .unwrap();
    assert!(deepseek > 1, "{deepseek}");
    let mistral = LocalTokenizer::MistralLarge4
        .count_text("[AVAILABLE_TOOLS]")
        .unwrap();
    assert!(mistral > 1, "{mistral}");
}

/// Only the two vendors' exact Vercel ids are counted: GPT-6 (no published
/// tokenizer), MiniMax M3 (license not cleared), Claude (counted on the
/// gateway) and the same ids off Vercel are not.
#[test]
fn only_the_listed_vercel_models_are_counted_locally() {
    let model = |provider: &str, id: &str| ProviderModel::new(provider, id).unwrap();
    assert_eq!(
        LocalTokenizer::for_model(&model("vercel", "deepseek/deepseek-v4.1-flash-1017")),
        Some(LocalTokenizer::DeepSeekV41Flash1017)
    );
    assert_eq!(
        LocalTokenizer::for_model(&model("vercel", "mistral/mistral-large-4")),
        Some(LocalTokenizer::MistralLarge4)
    );
    for id in [
        "openai/gpt-6.2-sol",
        "openai/gpt-6.1-terra",
        "openai/gpt-6-luna",
        "minimax/minimax-m3",
        "deepseek/deepseek-v4.1-flash",
        "anthropic/claude-sonnet-5.5",
    ] {
        assert_eq!(
            LocalTokenizer::for_model(&model("vercel", id)),
            None,
            "{id}"
        );
    }
    assert_eq!(
        LocalTokenizer::for_model(&model("openrouter", "mistral/mistral-large-4")),
        None
    );
}

/// The bound of a small request: the count, a quarter more (rounded up), the
/// allowances of one tool definition, a string system prompt, and two
/// messages, one of them a tool call with two arguments, and the tool-use
/// framing.
#[test]
fn the_bound_adds_margin_allowances_and_framing() {
    let body = json!({
        "system": "be brief",
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}],
        "messages": [
            {"role": "user", "content": "find it"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "looking"},
                {"type": "tool_use", "id": "t1", "name": "lookup", "input": {"query": "a", "limit": 1}},
            ]},
        ],
    });
    // 101 tokens: 26 margin; tool 32; system 16; user 16 + 16; assistant
    // 16 + 16 + (16 + 48 + 2 * 24); framing 64 + 4,096.
    assert_eq!(bound_for(101, &body), 101 + 26 + 32 + 16 + 32 + 144 + 4_160);
}

/// A tool-heavy agent prompt (eighty tools with schemas and forty rounds of
/// tool calls and results) gets a bound under its byte bound: tighter than
/// bytes even with every allowance.
#[test]
fn a_tool_heavy_prompt_is_bounded_under_its_bytes() {
    let tools: Vec<Value> = (0..80)
        .map(|n| {
            json!({
                "name": format!("tool_{n}"),
                "description": "Search the workspace for documents, messages and records that match the query, newest first.",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Words to search for."},
                        "limit": {"type": "integer", "description": "Most results to return."},
                        "after": {"type": "string", "description": "Only results after this date (ISO 8601)."}
                    },
                    "required": ["query"]
                }
            })
        })
        .collect();
    let mut messages = vec![
        json!({"role": "user", "content": "Summarize what changed in the billing project this week."}),
    ];
    for n in 0..40 {
        messages.push(json!({"role": "assistant", "content": [
            {"type": "text", "text": "Let me look that up."},
            {"type": "tool_use", "id": format!("toolu_{n:04}"), "name": format!("tool_{n}"),
             "input": {"query": "billing changes", "limit": 20, "after": "2026-11-14"}},
        ]}));
        messages.push(json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("toolu_{n:04}"), "content":
                "Found 3 results:\n1. Invoice rounding fix, merged Tuesday.\n2. Credit hold trimmed to usage.\n3. New spending limit email copy."},
        ]}));
    }
    let body = json!({
        "model": "deepseek/deepseek-v4.1-flash-1017",
        "max_tokens": 4096,
        "system": "You are a careful assistant for a small team. Answer briefly.",
        "tools": tools,
        "messages": messages,
    });
    let bytes = u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap();
    let byte_bound = bytes + TEMPLATE_FRAMING_TOKENS + TOOL_PROMPT_TOKENS;
    for tokenizer in [
        LocalTokenizer::DeepSeekV41Flash1017,
        LocalTokenizer::MistralLarge4,
    ] {
        let count = tokenizer.count(&body).unwrap();
        assert!(count.bound >= count.tokens + count.tokens / 4, "{count:?}");
        assert!(
            count.bound < byte_bound,
            "{tokenizer:?}: bound {} of {byte_bound} bytes",
            count.bound
        );
    }
}
