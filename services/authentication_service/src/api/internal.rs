use axum::{
    Router,
    routing::{delete, get, post},
};

use crate::api::ApiContext;

use super::user::post_get_names;

// needs to be public in api crate for swagger
mod amalgament_agent_actions;
mod amalgament_credits;
mod amalgament_mcp;
mod amalgament_outside_actions;
mod delete_inbox_grant_user;
mod github_access_token;
mod google_access_token;
mod microsoft_access_token;
mod microsoft_grant;
mod post_get_existing_users;
mod relocate_inbox_grant;
mod remove_link;
mod revoke_microsoft_grant;
mod stripe_inbox_replay;

#[cfg(test)]
mod fusionauth_fixture;

pub fn router() -> Router<ApiContext> {
    Router::new()
        .route("/github_access_token", get(github_access_token::handler))
        .route("/google_access_token", get(google_access_token::handler))
        .route("/microsoft_grant", get(microsoft_grant::handler))
        .route(
            "/microsoft_access_token",
            get(microsoft_access_token::handler),
        )
        .route(
            "/microsoft_disconnect_token",
            get(microsoft_access_token::disconnect_handler),
        )
        .route(
            "/amalgament/credits/check",
            post(amalgament_credits::handler),
        )
        .route(
            "/amalgament/imports/check",
            post(amalgament_credits::import_check),
        )
        .route(
            "/amalgament/role/support-check",
            post(amalgament_credits::support_check),
        )
        .route(
            "/amalgament/staff/check",
            post(amalgament_credits::staff_check),
        )
        .route(
            "/amalgament/imports/limit-tripped",
            post(amalgament_credits::import_limit_tripped),
        )
        .route(
            "/amalgament/credits/reserve",
            post(amalgament_credits::reserve),
        )
        .route("/amalgament/credits/arm", post(amalgament_credits::arm))
        .route(
            "/amalgament/credits/release",
            post(amalgament_credits::release),
        )
        .route(
            "/amalgament/credits/settle",
            post(amalgament_credits::settle),
        )
        .route("/amalgament/credits/trim", post(amalgament_credits::trim))
        .route(
            "/amalgament/agent-actions/admit",
            post(amalgament_agent_actions::admit),
        )
        .route(
            "/amalgament/agent-actions/finish",
            post(amalgament_agent_actions::finish),
        )
        .route("/amalgament/mcp/redeem", post(amalgament_mcp::redeem))
        .route("/amalgament/mcp/current", post(amalgament_mcp::current))
        .route(
            "/amalgament/outside-actions/admit",
            post(amalgament_outside_actions::admit),
        )
        .route("/get_names", post(post_get_names::handler_internal))
        .route("/get_existing_users", get(post_get_existing_users::handler))
        .route("/remove_link", delete(remove_link::handler))
        .route(
            "/revoke_microsoft_grant",
            post(revoke_microsoft_grant::handler),
        )
        .route("/relocate_inbox_grant", post(relocate_inbox_grant::handler))
        .route(
            "/delete_inbox_grant_user",
            delete(delete_inbox_grant_user::handler),
        )
        .route("/stripe_inbox/replay", post(stripe_inbox_replay::handler))
        .route(
            "/stripe_inbox/replay_dead",
            post(stripe_inbox_replay::replay_dead_handler),
        )
}
