//! Cloudflare Artifacts REST control plane and read adapter.

use crate::domain::models::CodeProjectError as Error;
use crate::domain::ports::{ArtifactsRepoPort, RepoToken};

#[cfg(test)]
mod test;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, Method, Url};
use serde::Deserialize;
use serde_json::{Value, json};

/// Time to open a connection to the API.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Whole-request limit for control-plane calls (repos, tokens, tree, log).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-request override for file reads, which return up to a 5 MiB blob.
pub const FILE_READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Account-scoped Artifacts REST client. The account token is held only here.
pub struct ArtifactsRest {
    client: Client,
    base: Url,
    account_token: zeroize::Zeroizing<String>,
    file_read_timeout: Duration,
}

#[derive(Deserialize)]
struct Envelope {
    success: Option<bool>,
    result: Option<Value>,
}

/// The three limits, so tests can shrink them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub(crate) connect: Duration,
    pub(crate) request: Duration,
    pub(crate) file_read: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: CONNECT_TIMEOUT,
            request: REQUEST_TIMEOUT,
            file_read: FILE_READ_TIMEOUT,
        }
    }
}

impl ArtifactsRest {
    /// The production endpoint.
    pub fn new(account: &str, token: String) -> Result<Self, Error> {
        let base = Url::parse(&format!(
            "https://api.cloudflare.com/client/v4/accounts/{account}/artifacts/namespaces/"
        ))
        .map_err(|_| Error::Invalid("account"))?;
        Self::with_base(base, token)
    }
    /// Inject a test endpoint without sending traffic to Cloudflare.
    pub fn with_base(base: Url, token: String) -> Result<Self, Error> {
        Self::with_timeouts(base, token, Timeouts::default())
    }
    /// One client per adapter, built once with the connect and total limits.
    pub(crate) fn with_timeouts(
        base: Url,
        token: String,
        timeouts: Timeouts,
    ) -> Result<Self, Error> {
        let client = Client::builder()
            .connect_timeout(timeouts.connect)
            .timeout(timeouts.request)
            .build()
            .map_err(|error| Error::Artifacts(error.to_string()))?;
        Ok(Self {
            client,
            base,
            account_token: zeroize::Zeroizing::new(token),
            file_read_timeout: timeouts.file_read,
        })
    }
    fn url(&self, namespace: &str, suffix: &str) -> Result<Url, Error> {
        if !(2..=63).contains(&namespace.len())
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::Invalid("namespace"));
        }
        self.base
            .join(&format!("{namespace}/{suffix}"))
            .map_err(|_| Error::Invalid("url"))
    }
    #[tracing::instrument(name = "code_projects.artifacts", skip_all, fields(method = %method))]
    async fn call(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
    ) -> Result<Option<Value>, Error> {
        let mut headers = reqwest::header::HeaderMap::new();
        macro_tower_layers::inject_trace_headers(&mut headers);
        let mut request = self
            .client
            .request(method, url)
            .headers(headers)
            .bearer_auth(self.account_token.as_str());
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|e| Error::Artifacts(e.to_string()))?;
        let status = response.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(Error::NotFound);
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| Error::Artifacts(e.to_string()))?;
        if status == reqwest::StatusCode::ACCEPTED && bytes.is_empty() {
            return Ok(None);
        }
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|e| Error::Artifacts(e.to_string()))?;
        if !status.is_success() || envelope.success == Some(false) {
            return Err(Error::Artifacts(format!("HTTP {status}")));
        }
        Ok(envelope.result)
    }
    async fn bytes(&self, url: Url) -> Result<Option<Vec<u8>>, Error> {
        let mut headers = reqwest::header::HeaderMap::new();
        macro_tower_layers::inject_trace_headers(&mut headers);
        let response = self
            .client
            .get(url)
            .headers(headers)
            .timeout(self.file_read_timeout)
            .bearer_auth(self.account_token.as_str())
            .send()
            .await
            .map_err(|e| Error::Artifacts(e.to_string()))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(Error::Artifacts(format!("HTTP {}", response.status())));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| Error::Artifacts(e.to_string()))?;
        Ok(Some(bytes.to_vec()))
    }
    fn repo_url(&self, namespace: &str, repo: &str, suffix: &str) -> Result<Url, Error> {
        if !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::Invalid("repo"));
        }
        let path = if suffix.is_empty() {
            format!("repos/{repo}")
        } else {
            format!("repos/{repo}/{suffix}")
        };
        self.url(namespace, &path)
    }
    fn checked_sha(sha: &str) -> Result<&str, Error> {
        if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid("commit sha"));
        }
        Ok(sha)
    }
    /// A repo-scoped token of `scope` (`read` or `write`) that lives two
    /// minutes. Its text must never be logged.
    async fn mint_scoped(
        &self,
        namespace: &str,
        repo: &str,
        scope: &str,
    ) -> Result<RepoToken, Error> {
        let value = self
            .call(
                Method::POST,
                self.url(namespace, "tokens")?,
                Some(json!({"repo": repo, "scope": scope, "ttl": 120})),
            )
            .await?
            .ok_or(Error::Artifacts("missing token".into()))?;
        Ok(RepoToken {
            id: value
                .get("id")
                .and_then(Value::as_str)
                .ok_or(Error::Artifacts("missing token id".into()))?
                .into(),
            secret: zeroize::Zeroizing::new(
                value
                    .get("plaintext")
                    .and_then(Value::as_str)
                    .ok_or(Error::Artifacts("missing token text".into()))?
                    .into(),
            ),
        })
    }
}

#[async_trait]
impl ArtifactsRepoPort for ArtifactsRest {
    async fn create_repo(&self, namespace: &str, repo: &str) -> Result<String, Error> {
        let value = self
            .call(
                Method::POST,
                self.url(namespace, "repos")?,
                Some(json!({"name": repo, "default_branch": "main"})),
            )
            .await?
            .ok_or(Error::Artifacts("missing repo".into()))?;
        value
            .get("remote")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Error::Artifacts("missing remote".into()))
    }
    async fn repo_remote(&self, namespace: &str, repo: &str) -> Result<String, Error> {
        let value = self
            .call(Method::GET, self.repo_url(namespace, repo, "")?, None)
            .await?
            .ok_or(Error::NotFound)?;
        value
            .get("remote")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Error::Artifacts("missing remote".into()))
    }
    async fn delete_repo(&self, namespace: &str, repo: &str) -> Result<(), Error> {
        match self
            .call(Method::DELETE, self.repo_url(namespace, repo, "")?, None)
            .await
        {
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
    async fn mint_token(&self, namespace: &str, repo: &str) -> Result<RepoToken, Error> {
        self.mint_scoped(namespace, repo, "write").await
    }
    async fn mint_read_token(&self, namespace: &str, repo: &str) -> Result<RepoToken, Error> {
        self.mint_scoped(namespace, repo, "read").await
    }
    async fn revoke_token(&self, namespace: &str, token_id: &str) -> Result<(), Error> {
        if !token_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(Error::Invalid("token id"));
        }
        match self
            .call(
                Method::DELETE,
                self.url(namespace, &format!("tokens/{token_id}"))?,
                None,
            )
            .await
        {
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
    async fn list_tokens(&self, namespace: &str, repo: &str) -> Result<Vec<String>, Error> {
        let url = self.url(namespace, "tokens")?;
        let value = self
            .call(Method::GET, url, None)
            .await?
            .ok_or(Error::Artifacts("missing tokens".into()))?;
        let tokens = value
            .as_array()
            .or_else(|| value.get("tokens").and_then(Value::as_array))
            .ok_or(Error::Artifacts("bad tokens response".into()))?;
        if tokens
            .iter()
            .any(|token| token.get("repo").and_then(Value::as_str).is_none())
        {
            return Err(Error::Artifacts("token repo missing".into()));
        }
        tokens
            .iter()
            .filter(|token| token.get("repo").and_then(Value::as_str) == Some(repo))
            .map(|token| {
                token
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or(Error::Artifacts("bad token id".into()))
            })
            .collect()
    }
    async fn read_file(
        &self,
        namespace: &str,
        repo: &str,
        reference: &str,
        path: &str,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut url = self.repo_url(namespace, repo, "file")?;
        url.query_pairs_mut()
            .append_pair("ref", reference)
            .append_pair("path", path);
        self.bytes(url).await
    }
    async fn tree(&self, namespace: &str, repo: &str, reference: &str) -> Result<Value, Error> {
        let reference = Self::checked_sha(reference)?;
        self.call(
            Method::GET,
            self.repo_url(namespace, repo, &format!("tree/{reference}"))?,
            None,
        )
        .await?
        .ok_or(Error::NotFound)
    }
    async fn log(
        &self,
        namespace: &str,
        repo: &str,
        reference: &str,
        limit: u32,
    ) -> Result<Value, Error> {
        let mut url = self.repo_url(namespace, repo, "log")?;
        url.query_pairs_mut()
            .append_pair("ref", reference)
            .append_pair("limit", &limit.to_string());
        self.call(Method::GET, url, None)
            .await?
            .ok_or(Error::NotFound)
    }
    async fn commit(&self, namespace: &str, repo: &str, sha: &str) -> Result<Value, Error> {
        let sha = Self::checked_sha(sha)?;
        self.call(
            Method::GET,
            self.repo_url(namespace, repo, &format!("commit/{sha}"))?,
            None,
        )
        .await?
        .ok_or(Error::NotFound)
    }
    async fn blob(&self, namespace: &str, repo: &str, sha: &str) -> Result<Vec<u8>, Error> {
        let sha = Self::checked_sha(sha)?;
        self.bytes(self.repo_url(namespace, repo, &format!("blob/{sha}"))?)
            .await?
            .ok_or(Error::NotFound)
    }
}
