//! Release gate: every model family chat offers accepts the chat request.
//!
//! Chat sends its eager tool schemas, `DisplayResults` among them, on every
//! step. A provider that rejects one of them breaks every chat step on its
//! models, so before a release this sends the request chat really sends to
//! one model of each family and reads back what happened.
//!
//! Nothing here builds a request by hand. The models come from the gateway
//! allowlist the picker reads (`ai_gateway_catalog`, seeded by its
//! migration), the routes are the service's own [`CatalogRoutes`], and the
//! turn is run the way `stream_and_save_message` runs it: `service_tools`,
//! `chat_system_prompt`, `AgentLoop`, the shared model router and its
//! metered gateway client. The one turn makes two provider requests: the
//! model calls `DisplayResults`, the tool decodes the view
//! (`dynamic_ui::deserialize_view`), and the second request carries the call
//! and its result in the history.
//!
//! It is `#[ignore]`d and spends money only when asked:
//!
//! ```text
//! # List the models and the estimate. Calls nothing.
//! cargo test -p agent_harness_service --lib provider_gate -- --ignored --nocapture
//!
//! # Send the requests.
//! PROVIDER_GATE_MODE=live ANTHROPIC_VIA_VERCEL=1 \
//!   ANTHROPIC_API_KEY=unused OPENAI_API_KEY=unused \
//!   cargo test -p agent_harness_service --lib provider_gate -- --ignored --nocapture
//! ```
//!
//! `AI_GATEWAY_API_KEY` must be in the environment for a live run; it is
//! read by the model router, never by this file except to see that it is
//! set and to keep it out of what is written. `ANTHROPIC_API_KEY` and
//! `OPENAI_API_KEY` only have to be present: every request here goes to the
//! gateway on the gateway key. `PROVIDER_GATE_MODELS` (comma-separated
//! `vercel/<vendor>/<model>` ids, as the dry run prints them) replaces the
//! one-per-family choice; `PROVIDER_GATE_CAP_USD` replaces the 25 cent cap;
//! `PROVIDER_GATE_OUT` names the results file.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use agent::types::{ChatMessage, ChatMessageContent, Role};
use agent::{AgentLoop, ModelSpeed, StreamPart, ToolResponse};
use ai_model_catalog::{
    CachedModelRoutes,
    outbound::{pg_catalog::PgCatalogRepo, pg_gateway_catalog::PgGatewayCatalogRepo},
};
use ai_toolset::ToolSet as _;
use ai_usage::{AiFeature, UsageAmount, UsageContext, UsageEvent, UsageRecorder};
use futures::StreamExt;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;

use crate::cognition::api::context::test::test_api_context;
use crate::cognition::api::tool_selection::{choose_tools_prompt, service_tools};
use crate::cognition::model::stream::ToolSet;
use crate::model_catalog::CatalogRoutes;

/// The most the whole run may cost, in US dollars, unless
/// `PROVIDER_GATE_CAP_USD` names another amount. No request starts once the
/// running total has reached the cap, or when a family's estimate would pass
/// it.
const DEFAULT_COST_CAP_USD: f64 = 0.25;

/// The cap for this run: `PROVIDER_GATE_CAP_USD` when set, else the default.
/// A value that is not a positive amount is refused, never guessed at.
fn cost_cap_usd(named: Option<&str>) -> Result<f64, String> {
    let Some(named) = named else {
        return Ok(DEFAULT_COST_CAP_USD);
    };
    match named.parse::<f64>() {
        Ok(cap) if cap.is_finite() && cap > 0.0 => Ok(cap),
        _ => Err(format!(
            "PROVIDER_GATE_CAP_USD must be a positive amount in dollars, such as 1.25; it is {named:?}"
        )),
    }
}

/// The most a model may write in one response.
const MAX_OUTPUT_TOKENS: u64 = 1_200;

/// Characters per token, low on purpose so the estimate runs high.
const CHARS_PER_TOKEN: f64 = 3.0;

/// The tool whose schema this gate is about.
const DISPLAY_RESULTS: &str = "DisplayResults";

/// The synthetic person the turn runs as. Not a real account.
const GATE_USER: &str = "macro|provider-gate@example.com";

/// Made-up numbers only: nothing about a customer or a real person.
const PROMPT: &str = "This is a formatting check with made-up numbers. Call the DisplayResults \
tool now, without calling any other tool first. Give it a view titled \"Widget sales\" with one \
md widget whose markdown is a table of these invented figures: North 12, South 9, East 15, \
West 7. After the tool returns, reply with one short sentence and stop.";

/// One allowed row of the gateway allowlist, with what it costs.
struct Listed {
    /// `vercel/<vendor>/<model>`, as the picker sends it.
    route_id: String,
    display_name: String,
    vendor_name: String,
    providers: Vec<String>,
    prompt_usd_per_mtok: f64,
    completion_usd_per_mtok: f64,
}

impl Listed {
    /// Models that share a vendor and a serving provider are one family: the
    /// provider is what accepts or rejects a schema.
    fn family(&self) -> String {
        format!(
            "{} via {}",
            self.vendor_name,
            self.providers.first().map_or("?", String::as_str)
        )
    }

    /// What the two requests of one turn would cost at list price.
    fn estimate_usd(&self, input_tokens: f64) -> f64 {
        2.0 * (input_tokens * self.prompt_usd_per_mtok
            + MAX_OUTPUT_TOKENS as f64 * self.completion_usd_per_mtok)
            / 1_000_000.0
    }
}

/// Keeps every usage event the turn records, and prices everything so
/// metering sends the call.
#[derive(Default)]
struct Collecting(Mutex<Vec<UsageEvent>>);

impl UsageRecorder for Collecting {
    fn record(&self, event: UsageEvent) {
        self.0.lock().expect("usage events").push(event);
    }

    fn has_price(&self, _price_key: &str) -> bool {
        true
    }
}

impl Collecting {
    /// (requests, input tokens, output tokens, reported cost, requests
    /// without a reported cost).
    fn totals(&self) -> (usize, u64, u64, f64, usize) {
        let events = self.0.lock().expect("usage events");
        let mut input = 0;
        let mut output = 0;
        let mut cost = 0.0;
        let mut unreported = 0;
        for event in events.iter() {
            if let UsageAmount::Tokens {
                input: uncached,
                output: written,
                cache_read,
                cache_write,
            } = &event.amount
            {
                input += uncached + cache_read + cache_write;
                output += written;
            }
            match event.gateway_cost_usd {
                Some(reported) => cost += reported,
                None => unreported += 1,
            }
        }
        (events.len(), input, output, cost, unreported)
    }
}

/// An environment variable's trimmed value, if it has one.
#[expect(
    clippy::disallowed_methods,
    reason = "a test reads its own switches from the process environment"
)]
fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// `text` with the gateway key and any bearer token taken out, cut short.
fn scrub(text: &str, key: Option<&str>) -> String {
    let mut clean = text.to_owned();
    if let Some(key) = key.filter(|key| !key.is_empty()) {
        clean = clean.replace(key, "[key removed]");
    }
    let mut out = String::new();
    let mut rest = clean.as_str();
    while let Some(at) = rest.to_ascii_lowercase().find("bearer ") {
        out.push_str(&rest[..at]);
        out.push_str("Bearer [removed]");
        let after = &rest[at + "bearer ".len()..];
        let end = after
            .find(|c: char| c.is_whitespace() || c == '"' || c == ',' || c == '}')
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out.chars().take(1_500).collect()
}

/// The allowed gateway models with their prices, cheapest first within a
/// vendor.
async fn listed(pool: &sqlx::PgPool) -> Vec<Listed> {
    let rows: Vec<(String, String, String, Vec<String>, f64, f64)> = sqlx::query_as(
        "SELECT model_id, display_name, vendor_name, provider_slugs,
                prompt_usd_per_mtok::float8, completion_usd_per_mtok::float8
         FROM ai_gateway_catalog
         WHERE gateway = 'vercel' AND allowed
         ORDER BY vendor_name, prompt_usd_per_mtok, model_id",
    )
    .fetch_all(pool)
    .await
    .expect("the gateway allowlist reads");
    rows.into_iter()
        .map(
            |(model_id, display_name, vendor_name, providers, prompt, completion)| Listed {
                route_id: format!("vercel/{model_id}"),
                display_name,
                vendor_name,
                providers,
                prompt_usd_per_mtok: prompt,
                completion_usd_per_mtok: completion,
            },
        )
        .collect()
}

/// The models to call: the named ones, or the cheapest of each family.
fn chosen<'a>(models: &'a [Listed], named: Option<&str>) -> Vec<&'a Listed> {
    if let Some(named) = named {
        let ids: Vec<&str> = named.split(',').map(str::trim).collect();
        return models
            .iter()
            .filter(|model| ids.contains(&model.route_id.as_str()))
            .collect();
    }
    let mut families: BTreeMap<String, &Listed> = BTreeMap::new();
    for model in models {
        let cheapest = families.entry(model.family()).or_insert(model);
        if model.prompt_usd_per_mtok < cheapest.prompt_usd_per_mtok {
            *cheapest = model;
        }
    }
    // Cheapest family first, so the cost cap leaves out the dearest ones.
    let mut picked: Vec<&Listed> = families.into_values().collect();
    picked.sort_by(|a, b| a.prompt_usd_per_mtok.total_cmp(&b.prompt_usd_per_mtok));
    picked
}

/// What one family's turn showed.
struct Outcome {
    block: String,
    cost_usd: f64,
}

/// Run one chat turn on `model` the way chat runs it and describe it.
async fn run_turn(
    ctx: &Arc<crate::cognition::api::context::ApiContext>,
    model: &Listed,
    key: Option<&str>,
) -> Outcome {
    let user = MacroUserIdStr::parse_from_str(GATE_USER).expect("a user id");
    let recorder = Arc::new(Collecting::default());
    let shared_recorder: Arc<dyn UsageRecorder> = recorder.clone();
    let selection = ToolSet::All;

    // From here to `send_message` is `stream_and_save_message`, with a
    // recorder that keeps the events and a cap on the output.
    let toolset = service_tools(
        &selection,
        ctx.all_tools.clone(),
        ctx.all_tools_deferred.clone(),
        &ctx.mcp_selector,
        &user,
        ctx.outside_actions.clone(),
    )
    .await;
    let system_prompt = super::super::chat_system_prompt(
        choose_tools_prompt(&selection, &*ctx.all_tools_prompt),
        None,
    );
    let chat_id = macro_uuid::generate_uuid_v7().to_string();
    let tool_results = agent::ToolResultLimit::default();
    let agent_loop = AgentLoop::new(shared_recorder.clone())
        .with_model(&model.route_id)
        .with_conversation_id(&chat_id)
        .with_attended()
        .with_speed(ModelSpeed::Standard)
        .expect("standard speed")
        .with_tool_result_limit(tool_results.clone())
        .with_max_tokens(MAX_OUTPUT_TOKENS);
    let request = vec![ChatMessage {
        role: Role::User,
        content: ChatMessageContent::Text(PROMPT.to_owned()),
        attachments: None,
    }];
    let rig_messages = agent::to_rig_messages_limited(&request, &tool_results);
    let usage_ctx = UsageContext::new(AiFeature::Chat, user.clone());
    let mut tool_context = ctx.tool_service_context.clone();
    tool_context.usage_context = usage_ctx.clone();
    tool_context.tool_results = tool_results;
    tool_context.document_tool_context.recorder = shared_recorder;
    let (mut session, _cancel) = agent_loop
        .session(toolset, Arc::new(tool_context), system_prompt, usage_ctx)
        .await
        .cancellable();

    let mut called = false;
    let mut tool_calls = 0;
    let mut decoded: Option<Result<(), String>> = None;
    let mut other_tools: Vec<String> = Vec::new();
    let mut failure: Option<String> = None;
    let mut reply = String::new();
    match session.send_message(rig_messages).await {
        Err(error) => failure = Some(scrub(&error.to_string(), key)),
        Ok(mut stream) => {
            while let Some(part) = stream.next().await {
                match part {
                    Ok(StreamPart::ToolCall(call)) => {
                        tool_calls += 1;
                        if call.name == DISPLAY_RESULTS {
                            called = true;
                        } else {
                            other_tools.push(call.name);
                        }
                    }
                    Ok(StreamPart::ToolResponse(ToolResponse::Json { name, .. }))
                        if name == DISPLAY_RESULTS =>
                    {
                        decoded = Some(Ok(()));
                    }
                    Ok(StreamPart::ToolResponse(ToolResponse::Err {
                        name, description, ..
                    })) if name == DISPLAY_RESULTS => {
                        decoded = Some(Err(scrub(&description, key)));
                    }
                    Ok(StreamPart::Content(text)) => reply.push_str(&text),
                    Ok(_) => {}
                    Err(error) => {
                        failure = Some(scrub(&error.to_string(), key));
                        break;
                    }
                }
                // Two requests are the check. A model that keeps calling
                // tools is stopped before it runs up more.
                if tool_calls > 2 {
                    break;
                }
            }
        }
    }

    let (requests, input, output, reported, unreported) = recorder.totals();
    let estimated = unreported as f64
        * model.estimate_usd(input as f64 / requests.max(1) as f64)
        / 2.0;
    let cost_usd = reported + estimated;
    let first = match (requests, &failure) {
        (0, Some(error)) => format!("REJECTED: {error}"),
        (0, None) => "NO ANSWER: the stream ended before any response".to_owned(),
        _ => "accepted".to_owned(),
    };
    let second = match (requests, &failure) {
        (0, _) => "not sent".to_owned(),
        (1, Some(error)) => format!("REJECTED: {error}"),
        (1, None) => "not sent: the model made no tool call to follow".to_owned(),
        (_, Some(error)) => format!("accepted, then a later request failed: {error}"),
        (_, None) => "accepted".to_owned(),
    };
    let view = match (&decoded, called) {
        (Some(Ok(())), _) => "decoded by dynamic_ui::deserialize_view".to_owned(),
        (Some(Err(error)), _) => format!("DID NOT DECODE: {error}"),
        (None, true) => "called, but no result came back".to_owned(),
        (None, false) => "the model did not call DisplayResults".to_owned(),
    };
    let mut block = String::new();
    let _ = writeln!(block, "model: {}", model.route_id);
    let _ = writeln!(block, "family: {}", model.family());
    let _ = writeln!(block, "request 1 (tool offered): {first}");
    let _ = writeln!(block, "request 2 (call and result in history): {second}");
    let _ = writeln!(block, "returned view: {view}");
    if !other_tools.is_empty() {
        let _ = writeln!(block, "other tools called: {}", other_tools.join(", "));
    }
    let _ = writeln!(block, "provider requests: {requests}");
    let _ = writeln!(block, "tokens in: {input}");
    let _ = writeln!(block, "tokens out: {output}");
    let _ = writeln!(
        block,
        "gateway cost: ${reported:.6} reported{}",
        if unreported > 0 {
            format!(", {unreported} request(s) without a reported cost, estimated ${estimated:.6}")
        } else {
            String::new()
        }
    );
    Outcome { block, cost_usd }
}

/// Lists the models, and in live mode sends the chat request to one model
/// of each family.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
#[ignore = "release gate: lists models by default, calls providers and spends money in live mode"]
async fn provider_gate_every_chat_model_family_accepts_the_chat_request(pool: sqlx::PgPool) {
    let live = env("PROVIDER_GATE_MODE").as_deref() == Some("live");
    let key = env("AI_GATEWAY_API_KEY");
    let out_path =
        env("PROVIDER_GATE_OUT").unwrap_or_else(|| "provider-gate-results.txt".to_owned());

    let cap = match cost_cap_usd(env("PROVIDER_GATE_CAP_USD").as_deref()) {
        Ok(cap) => cap,
        Err(problem) => {
            finish(&out_path, &format!("Nothing was called: {problem}\n"));
            panic!("{problem}");
        }
    };

    let models = listed(&pool).await;
    // The picker's own reader must agree on what is offered.
    let offered = PgGatewayCatalogRepo::vercel(pool.clone())
        .allowed_models()
        .await
        .expect("the picker's allowlist reads");
    assert_eq!(
        offered.len(),
        models.len(),
        "the picker's list and the priced list differ"
    );
    let named = env("PROVIDER_GATE_MODELS");
    let chosen = chosen(&models, named.as_deref());

    let ctx = test_api_context(pool.clone()).await;
    let prompt_chars = choose_tools_prompt(&ToolSet::All, &*ctx.all_tools_prompt)
        .to_string()
        .len();
    let eager: Arc<dyn ai_toolset::ToolSet<ai_tools::ToolServiceContext> + Send + Sync> =
        ctx.all_tools.clone();
    let schema_chars: usize = ai_tools::DeferredToolSet::new(eager, ctx.all_tools_deferred.clone())
    .request_schemas()
    .unwrap_or_default()
    .iter()
    // A tool's schema holds its description, so this counts each once.
    .map(|tool| tool.schema.as_value().to_string().len())
    .sum();
    let input_tokens = (prompt_chars + schema_chars) as f64 / CHARS_PER_TOKEN;

    let mut report = String::new();
    let _ = writeln!(report, "Provider gate, mode: {}", if live { "live" } else { "dry run" });
    let _ = writeln!(
        report,
        "Request size: system prompt {prompt_chars} characters, eager tool schemas {schema_chars} characters (each holds its description), about {input_tokens:.0} input tokens a request."
    );
    let _ = writeln!(report, "\nModels offered in chat ({}):", models.len());
    for model in &models {
        let _ = writeln!(
            report,
            "  {}  [{}]  {}  ${}/M in, ${}/M out",
            model.route_id,
            model.family(),
            model.display_name,
            model.prompt_usd_per_mtok,
            model.completion_usd_per_mtok
        );
    }
    let _ = writeln!(report, "\nModels this run calls ({}):", chosen.len());
    let mut estimate_total = 0.0;
    for model in &chosen {
        let estimate = model.estimate_usd(input_tokens);
        estimate_total += estimate;
        let _ = writeln!(
            report,
            "  {}  [{}]  estimate ${estimate:.4}",
            model.route_id,
            model.family()
        );
    }
    let _ = writeln!(
        report,
        "Estimated total: ${estimate_total:.4} (cap ${cap:.2}). Families past the cap are skipped."
    );

    if !live {
        let _ = writeln!(
            report,
            "\nDry run: nothing was called. Set PROVIDER_GATE_MODE=live to send the requests."
        );
        finish(&out_path, &report);
        return;
    }
    let missing: Vec<&str> = [
        ("AI_GATEWAY_API_KEY", key.is_some()),
        (
            "ANTHROPIC_VIA_VERCEL=1",
            env("ANTHROPIC_VIA_VERCEL").as_deref() == Some("1"),
        ),
        ("ANTHROPIC_API_KEY", env("ANTHROPIC_API_KEY").is_some()),
        ("OPENAI_API_KEY", env("OPENAI_API_KEY").is_some()),
    ]
    .into_iter()
    .filter_map(|(name, set)| (!set).then_some(name))
    .collect();
    if !missing.is_empty() {
        let _ = writeln!(
            report,
            "\nNothing was called: not set in the environment: {}.",
            missing.join(", ")
        );
        finish(&out_path, &report);
        return;
    }

    // The service's own routes over the allowlist, as `model_catalog::start`
    // installs them.
    let installed = agent::set_gateway_routes(Arc::new(CatalogRoutes {
        openrouter: Arc::new(CachedModelRoutes::new(PgCatalogRepo::new(pool.clone()))),
        vercel: Arc::new(CachedModelRoutes::new(PgGatewayCatalogRepo::vercel(
            pool.clone(),
        ))),
    }));
    if !installed {
        let _ = writeln!(report, "\nNote: gateway routes were already installed.");
    }

    let mut total = 0.0;
    let mut failed: Vec<String> = Vec::new();
    for model in chosen {
        let estimate = model.estimate_usd(input_tokens);
        let _ = writeln!(report, "\n----");
        if total >= cap || total + estimate > cap {
            let _ = writeln!(
                report,
                "model: {}\nfamily: {}\nSKIPPED: the run has cost ${total:.4} and this family is estimated at ${estimate:.4}, which would pass the ${cap:.2} cap.",
                model.route_id,
                model.family()
            );
            failed.push(format!("{} (skipped at the cap)", model.route_id));
            continue;
        }
        let outcome = run_turn(&ctx, model, key.as_deref()).await;
        total += outcome.cost_usd;
        if outcome.block.contains("REJECTED")
            || outcome.block.contains("DID NOT DECODE")
            || outcome.block.contains("NO ANSWER")
        {
            failed.push(model.route_id.clone());
        }
        report.push_str(&outcome.block);
        let _ = writeln!(report, "running total: ${total:.6}");
    }
    let _ = writeln!(report, "\n====\nTotal cost: ${total:.6} (cap ${cap:.2})");
    let _ = writeln!(
        report,
        "Result: {}",
        if failed.is_empty() {
            "every family accepted both requests and returned a view that decoded".to_owned()
        } else {
            format!("NOT CLEAN: {}", failed.join("; "))
        }
    );
    finish(&out_path, &scrub_all(&report, key.as_deref()));
    assert!(failed.is_empty(), "provider gate not clean: {failed:?}");
}

/// The whole report with the key taken out, uncut.
fn scrub_all(report: &str, key: Option<&str>) -> String {
    match key.filter(|key| !key.is_empty()) {
        Some(key) => report.replace(key, "[key removed]"),
        None => report.to_owned(),
    }
}

/// Print the report and write it to `path`.
fn finish(path: &str, report: &str) {
    println!("{report}");
    if let Err(error) = std::fs::write(path, report) {
        println!("could not write {path}: {error}");
    } else {
        println!("results written to {path}");
    }
}

#[test]
fn scrub_removes_the_key_and_bearer_tokens() {
    let text = r#"401 {"authorization":"Bearer abc.def","note":"key sk-live-1"}"#;
    let clean = scrub(text, Some("sk-live-1"));
    assert!(!clean.contains("abc.def"), "{clean}");
    assert!(!clean.contains("sk-live-1"), "{clean}");
    assert!(clean.contains("Bearer [removed]"), "{clean}");
}

#[test]
fn one_model_is_chosen_for_each_family_and_it_is_the_cheapest() {
    let model = |id: &str, vendor: &str, provider: &str, price: f64| Listed {
        route_id: id.to_owned(),
        display_name: id.to_owned(),
        vendor_name: vendor.to_owned(),
        providers: vec![provider.to_owned()],
        prompt_usd_per_mtok: price,
        completion_usd_per_mtok: price,
    };
    let models = [
        model("vercel/a/big", "A", "a", 5.0),
        model("vercel/a/small", "A", "a", 0.1),
        model("vercel/a/hosted", "A", "bedrock", 0.5),
        model("vercel/b/only", "B", "b", 1.0),
    ];
    let ids = |named: Option<&str>| -> Vec<String> {
        chosen(&models, named)
            .into_iter()
            .map(|model| model.route_id.clone())
            .collect()
    };
    assert_eq!(
        ids(None),
        ["vercel/a/small", "vercel/a/hosted", "vercel/b/only"]
    );
    assert_eq!(ids(Some("vercel/b/only, vercel/a/big")), [
        "vercel/a/big",
        "vercel/b/only"
    ]);
}

#[test]
fn the_cap_is_a_quarter_unless_a_positive_amount_is_named() {
    assert_eq!(cost_cap_usd(None), Ok(DEFAULT_COST_CAP_USD));
    assert_eq!(cost_cap_usd(Some("1.25")), Ok(1.25));
    for refused in ["0", "-1", "lots", "NaN", "inf", ""] {
        assert!(cost_cap_usd(Some(refused)).is_err(), "{refused}");
    }
}
