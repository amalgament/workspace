use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use macro_user_id::user_id::MacroUserIdStr;

use super::*;
use crate::domain::models::calls::{FREE_IMPORT_MICROS, Purchase, source_price_micros};
use crate::domain::ports::{ImportError, Result};

/// Answers each count from a script, recording what it was asked.
struct Calls {
    answers: Mutex<Vec<Result<ImportCall>>>,
    asked: Mutex<Vec<(ImportSource, CallLimits)>>,
}

impl Calls {
    fn answering(answers: Vec<Result<ImportCall>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers),
            asked: Mutex::new(vec![]),
        })
    }
}

impl ImportCalls for Calls {
    async fn count_call(
        &self,
        _: &MacroUserIdStr<'static>,
        source: ImportSource,
        limits: CallLimits,
    ) -> Result<ImportCall> {
        self.asked.lock().unwrap().push((source, limits));
        self.answers.lock().unwrap().remove(0)
    }
}

/// Answers every person with one standing.
struct Standing(Purchase);

impl ImportPurchases for Standing {
    fn purchase<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
    ) -> futures::future::BoxFuture<'a, Purchase> {
        Box::pin(async move { self.0 })
    }
}

#[derive(Default)]
struct Inner(AtomicUsize);

impl ConnectedAppProxy for Inner {
    async fn proxy(
        &self,
        _: &PipedreamConnection,
        _: http::Method,
        _: &str,
        _: &http::HeaderMap,
        _: Option<&serde_json::Value>,
        _: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ProxyResponse {
            status: http::StatusCode::OK,
            headers: http::HeaderMap::new(),
            body: "{}".to_owned(),
        })
    }

    async fn execute_tool(
        &self,
        _: &PipedreamConnection,
        _: &str,
        _: &serde_json::Value,
        _: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(AppToolAnswer {
            successful: true,
            data: serde_json::json!({}),
            error: None,
        })
    }
}

fn connection() -> PipedreamConnection {
    PipedreamConnection {
        user_id: MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap(),
        app_slug: "hubspot".to_owned(),
        server_name: "HubSpot".to_owned(),
        account_id: "account".to_owned(),
        enabled: true,
        provider: Default::default(),
    }
}

async fn call<C: ImportCalls>(proxy: &CountedProxy<Inner, C>) -> anyhow::Result<ProxyResponse> {
    proxy
        .proxy(
            &connection(),
            http::Method::GET,
            "https://api.example.com/records",
            &http::HeaderMap::new(),
            None,
            None,
        )
        .await
}

/// Only a counted call reaches the app; the run ceiling, the daily cap
/// outside runs, the organization's ceiling and a counter that cannot
/// answer all refuse it.
#[tokio::test]
async fn only_counted_calls_reach_the_app() {
    let inner = Arc::new(Inner::default());
    let calls = Calls::answering(vec![
        Ok(ImportCall::Allowed),
        Ok(ImportCall::CeilingReached),
        Ok(ImportCall::DailyCapReached),
        Ok(ImportCall::OrgCapReached),
        Ok(ImportCall::FreeAllowanceUsed),
        Err(ImportError::NotReady("down")),
    ]);
    let meter = Arc::new(ImportMeter::new(
        calls.clone(),
        Arc::new(Standing(Purchase::Purchased)) as Arc<dyn ImportPurchases>,
    ));
    let proxy = CountedProxy::new(inner.clone(), meter, ImportSource::Hubspot);

    assert!(call(&proxy).await.is_ok());
    let ceiling = call(&proxy).await.unwrap_err();
    assert_eq!(ceiling.to_string(), CALL_CEILING_REACHED);
    let daily = call(&proxy).await.unwrap_err();
    assert_eq!(daily.to_string(), OUTSIDE_RUN_CALLS_USED);
    let org = call(&proxy).await.unwrap_err();
    assert_eq!(org.to_string(), ORG_CALLS_USED);
    let free = call(&proxy).await.unwrap_err();
    assert_eq!(free.to_string(), FREE_IMPORTS_USED);
    assert!(call(&proxy).await.is_err());

    assert_eq!(inner.0.load(Ordering::SeqCst), 1);
    assert_eq!(
        *calls.asked.lock().unwrap(),
        vec![
            (
                ImportSource::Hubspot,
                CallLimits::for_call(ImportSource::Hubspot, Purchase::Purchased)
            );
            6
        ]
    );
}

/// An organization that never bought credits is counted against its free
/// allowance; one that has, or a person outside the platform, is not.
#[tokio::test]
async fn only_an_organization_that_never_bought_credits_has_a_free_allowance() {
    for (standing, free) in [
        (Purchase::NotPurchased, Some(FREE_IMPORT_MICROS)),
        (Purchase::Unknown, Some(FREE_IMPORT_MICROS)),
        (Purchase::Purchased, None),
        (Purchase::NotLinked, None),
    ] {
        let calls = Calls::answering(vec![Ok(ImportCall::Allowed)]);
        let meter = Arc::new(ImportMeter::new(
            calls.clone(),
            Arc::new(Standing(standing)) as Arc<dyn ImportPurchases>,
        ));
        let proxy = CountedProxy::new(Arc::new(Inner::default()), meter, ImportSource::Notion);
        call(&proxy).await.unwrap();
        let asked = calls.asked.lock().unwrap()[0].1;
        assert_eq!(asked.free, free);
        assert_eq!(asked.price, source_price_micros(ImportSource::Notion));
    }
}

/// A tool run is counted like a proxy call: one past a limit never runs.
#[tokio::test]
async fn tool_runs_are_counted_like_proxy_calls() {
    let inner = Arc::new(Inner::default());
    let calls = Calls::answering(vec![
        Ok(ImportCall::Allowed),
        Ok(ImportCall::CeilingReached),
    ]);
    let meter = Arc::new(ImportMeter::new(
        calls.clone(),
        Arc::new(Standing(Purchase::Purchased)) as Arc<dyn ImportPurchases>,
    ));
    let proxy = CountedProxy::new(inner.clone(), meter, ImportSource::Gohighlevel);
    let connection = connection();
    let arguments = serde_json::json!({});
    let run = || {
        proxy.execute_tool(
            &connection,
            "HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES",
            &arguments,
            ProxyPurpose::Import,
        )
    };

    assert!(run().await.unwrap().successful);
    assert_eq!(run().await.unwrap_err().to_string(), CALL_CEILING_REACHED);
    assert_eq!(inner.0.load(Ordering::SeqCst), 1);
    assert_eq!(calls.asked.lock().unwrap().len(), 2);
}
