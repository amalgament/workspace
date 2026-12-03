use macro_db_migrator::MACRO_DB_MIGRATIONS;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

use super::*;
use crate::service::own_stripe_billing::decide;

const ACCOUNT: Uuid = Uuid::from_u128(0x5151);
const CUSTOMER: &str = "cus_deleted123";

/// An account with a Stripe customer id on file.
async fn account_with_a_customer(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(ACCOUNT)
    .bind("macro|deleted@example.com")
    .bind("deleted@example.com")
    .bind(CUSTOMER)
    .execute(pool)
    .await
    .unwrap();
}

/// A stand-in for Stripe that answers a customer delete and counts every
/// request it gets.
async fn stripe_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path(format!("/v1/customers/{CUSTOMER}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": CUSTOMER,
            "object": "customer",
            "deleted": true,
        })))
        .mount(&server)
        .await;
    server
}

/// The client the adapter is given, as server.rs wires it: only with own
/// Stripe billing.
fn client(own_stripe_billing: bool, server: &MockServer) -> Option<Arc<stripe::Client>> {
    own_stripe_billing.then(|| Arc::new(stripe::Client::from_url(server.uri().as_str(), "sk_test")))
}

async fn account_exists(pool: &PgPool) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM macro_user WHERE id = $1")
        .bind(ACCOUNT)
        .fetch_one(pool)
        .await
        .unwrap()
        == 1
}

/// Without own Stripe billing, deleting an account that has a Stripe
/// customer on file sends Stripe nothing, and the deletion goes on to
/// delete the account.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn without_own_stripe_billing_deleting_an_account_calls_stripe_for_nothing(pool: PgPool) {
    account_with_a_customer(&pool).await;
    let server = stripe_server().await;
    // Stripe off; prepaid; and Stripe switched on by mistake under prepaid.
    for own in [
        decide(Some("false"), false),
        decide(Some("true"), true),
        decide(None, true),
    ] {
        let stripe = client(own, &server);
        assert!(stripe.is_none());
        delete_billing_customer(&pool, stripe.as_deref(), &ACCOUNT)
            .await
            .unwrap();
    }
    assert!(server.received_requests().await.unwrap().is_empty());

    // The local deletion's next and last step still completes.
    macro_db_client::macro_user::delete_macro_user(&pool, &ACCOUNT)
        .await
        .unwrap();
    assert!(!account_exists(&pool).await);
}

/// With own Stripe billing the customer is deleted on Stripe, as upstream
/// has it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn with_own_stripe_billing_deleting_an_account_deletes_its_stripe_customer(pool: PgPool) {
    account_with_a_customer(&pool).await;
    let server = stripe_server().await;
    let stripe = client(decide(Some("true"), false), &server);

    delete_billing_customer(&pool, stripe.as_deref(), &ACCOUNT)
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), format!("/v1/customers/{CUSTOMER}"));
}
