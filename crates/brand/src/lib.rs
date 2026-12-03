#![deny(missing_docs)]
//! The product brand shown to end users: the name, AI assistant name, logo,
//! and public links that emails, prompts, calendar files, and other
//! server-generated output carry.
//!
//! [`brand()`] returns the process-wide brand, read once from the `BRAND_*`
//! environment variables with Amalgament defaults.
//!
//! Per-organization branding seam: code that renders for a known organization
//! should take a `&Brand` (or a type holding one) rather than calling
//! [`brand()`] deep inside, so an organization's own name, logo, and color can
//! later be resolved per request and passed in without changing the renderers.

use std::sync::LazyLock;

#[cfg(test)]
mod test;

/// The brand an end user sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brand {
    /// Product name, e.g. "Amalgament". Env: `BRAND_NAME`.
    pub name: String,
    /// Name the AI assistant introduces itself with. Env: `BRAND_AI_NAME`.
    pub ai_name: String,
    /// Origin of the web app, without a trailing slash. Env: `BRAND_WEB_ORIGIN`.
    pub web_origin: String,
    /// Absolute URL of the logo used in emails. Env: `BRAND_LOGO_URL`.
    pub logo_url: String,
    /// Support address shown to users. Env: `BRAND_SUPPORT_EMAIL`.
    pub support_email: String,
    /// Privacy policy URL. Env: `BRAND_PRIVACY_URL`.
    pub privacy_url: String,
    /// Terms of service URL. Env: `BRAND_TERMS_URL`.
    pub terms_url: String,
    /// Public home page URL. Env: `BRAND_HOME_URL`.
    pub home_url: String,
    /// Sender of sign-in, verification and account emails.
    /// Env: `BRAND_AUTH_SENDER`.
    pub auth_sender: String,
}

impl Default for Brand {
    fn default() -> Self {
        Brand {
            name: "Amalgament".to_string(),
            ai_name: "Amalgament AI".to_string(),
            web_origin: "https://console.amalgament.com".to_string(),
            logo_url: "https://console.amalgament.com/app/brand/logo-email.png".to_string(),
            support_email: "support@amalgament.com".to_string(),
            privacy_url: "https://amalgament.com/privacy".to_string(),
            terms_url: "https://amalgament.com/terms".to_string(),
            home_url: "https://amalgament.com".to_string(),
            auth_sender: "console@amalgament.com".to_string(),
        }
    }
}

impl Brand {
    /// Reads the brand from `BRAND_*` environment variables, using the default
    /// for each one that is unset or blank. Without the `env` feature (browser
    /// builds) this is [`Brand::default`].
    pub fn from_env() -> Self {
        #[cfg(feature = "env")]
        {
            Self::from_lookup(macro_env_var::maybe_read_env)
        }
        #[cfg(not(feature = "env"))]
        {
            Self::default()
        }
    }

    #[cfg_attr(
        not(any(feature = "env", test)),
        expect(dead_code, reason = "only the env feature and tests read variables")
    )]
    fn from_lookup(lookup: impl Fn(&'static str) -> Option<String>) -> Self {
        let defaults = Brand::default();
        let read = |key: &'static str, default: String| {
            lookup(key)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or(default)
        };
        Brand {
            name: read("BRAND_NAME", defaults.name),
            ai_name: read("BRAND_AI_NAME", defaults.ai_name),
            web_origin: read("BRAND_WEB_ORIGIN", defaults.web_origin)
                .trim_end_matches('/')
                .to_string(),
            logo_url: read("BRAND_LOGO_URL", defaults.logo_url),
            support_email: read("BRAND_SUPPORT_EMAIL", defaults.support_email),
            privacy_url: read("BRAND_PRIVACY_URL", defaults.privacy_url),
            terms_url: read("BRAND_TERMS_URL", defaults.terms_url),
            home_url: read("BRAND_HOME_URL", defaults.home_url),
            auth_sender: read("BRAND_AUTH_SENDER", defaults.auth_sender),
        }
    }

    /// The domain this brand sends mail from: the domain of
    /// [`Brand::auth_sender`], e.g. `amalgament.com`. Generated mail
    /// identifiers (RFC 5322 Message-IDs) are named under it.
    pub fn mail_domain(&self) -> &str {
        self.auth_sender
            .rsplit_once('@')
            .map_or(self.auth_sender.as_str(), |(_, domain)| domain)
    }

    /// Replaces the `{{BRAND_*}}` tokens in a plain-string HTML template with
    /// this brand's values, HTML-escaped. See [`Brand::fill_text`] for the tokens.
    pub fn fill_html(&self, template: &str) -> String {
        self.fill(template, escape_html)
    }

    /// Replaces the `{{BRAND_*}}` tokens in plain text (e.g. an AI prompt) with
    /// this brand's values as they are. Tokens: `{{BRAND_NAME}}`,
    /// `{{BRAND_AI_NAME}}`, `{{BRAND_WEB_ORIGIN}}`, `{{BRAND_LOGO_URL}}`,
    /// `{{BRAND_SUPPORT_EMAIL}}`, `{{BRAND_PRIVACY_URL}}`, `{{BRAND_TERMS_URL}}`,
    /// `{{BRAND_HOME_URL}}`.
    pub fn fill_text(&self, template: &str) -> String {
        self.fill(template, str::to_string)
    }

    fn fill(&self, template: &str, encode: impl Fn(&str) -> String) -> String {
        if !template.contains("{{BRAND_") {
            return template.to_string();
        }
        [
            ("{{BRAND_NAME}}", &self.name),
            ("{{BRAND_AI_NAME}}", &self.ai_name),
            ("{{BRAND_WEB_ORIGIN}}", &self.web_origin),
            ("{{BRAND_LOGO_URL}}", &self.logo_url),
            ("{{BRAND_SUPPORT_EMAIL}}", &self.support_email),
            ("{{BRAND_PRIVACY_URL}}", &self.privacy_url),
            ("{{BRAND_TERMS_URL}}", &self.terms_url),
            ("{{BRAND_HOME_URL}}", &self.home_url),
        ]
        .into_iter()
        .fold(template.to_string(), |text, (token, value)| {
            text.replace(token, &encode(value))
        })
    }
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            c => escaped.push(c),
        }
    }
    escaped
}

static BRAND: LazyLock<Brand> = LazyLock::new(Brand::from_env);

/// The process-wide brand, read from the environment on first use.
pub fn brand() -> &'static Brand {
    &BRAND
}
