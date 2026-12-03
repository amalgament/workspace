pub mod ai_billing;
pub mod amalgament_agent_actions;
pub mod amalgament_credits;
pub mod amalgament_mcp;
pub mod amalgament_outside_actions;
pub mod delete_inbox_grant_user;
pub mod error;
pub mod github_access_token;
pub mod google_access_token;
pub mod microsoft_access_token;
pub mod relocate_inbox_grant;
pub mod team_admin;
pub mod unlink;
pub mod users;

#[derive(Clone)]
pub struct AuthServiceClient {
    url: String,
    client: reqwest::Client,
}

pub static INTERNAL_AUTH_HEADER_KEY: &str = "x-internal-auth-key";

const REQUEST_TIMEOUT_SECONDS: u64 = 15;

impl AuthServiceClient {
    pub fn new(internal_auth_key: String, url: String) -> Self {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(INTERNAL_AUTH_HEADER_KEY, internal_auth_key.parse().unwrap());

        // The system resolver, not hickory: hickory keeps a negative answer
        // in the process for its TTL (an hour for a name the root zone
        // refuses). A caller that starts before the authentication service
        // has a DNS name would then fail every call for that hour.
        let client = reqwest::Client::builder()
            .no_hickory_dns()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
            .build()
            .unwrap();

        Self { url, client }
    }
}
