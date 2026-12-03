mod invite_user;
mod send_email;
mod send_email_smtp;

use aws_sdk_sesv2 as ses;
#[allow(unused_imports)]
use mockall::automock;

macro_env_var::maybe_env_vars! {
    struct SmtpHost;
    struct SmtpPort;
}

#[cfg(test)]
pub use MockSesClient as Ses;
#[cfg(not(test))]
pub use SesClient as Ses;

/// How outbound mail is delivered. SES in dev/prod; SMTP to a local Mailpit in
/// local mode (selected by the `SMTP_HOST` env var).
#[derive(Clone, Debug)]
enum Transport {
    Ses(ses::Client),
    Smtp { host: String, port: u16 },
}

#[derive(Clone, Debug)]
pub struct SesClient {
    transport: Transport,
    invite_email: Option<String>,
}

#[cfg_attr(test, automock)]
impl SesClient {
    /// Construct from the environment: route to local SMTP (Mailpit) when
    /// `SMTP_HOST` is set, otherwise SES. The SES client is still passed in (and
    /// kept for the SES path) so callers don't branch.
    pub fn from_env(inner: ses::Client) -> Self {
        let transport = match SmtpHost::new().and_then(|host| host.value().map(str::to_string)) {
            Some(host) if !host.is_empty() => {
                let port = SmtpPort::new()
                    .and_then(|p| p.value().and_then(|p| p.parse().ok()))
                    .unwrap_or(1025);
                Transport::Smtp { host, port }
            }
            _ => Transport::Ses(inner),
        };
        Self {
            transport,
            invite_email: None,
        }
    }

    /// Sets the invite_email
    pub fn invite_email(mut self, invite_email: &str) -> Self {
        self.invite_email = Some(invite_email.to_string());
        self
    }

    /// Sends an invitation email to the user
    #[tracing::instrument(skip(self))]
    pub async fn invite_user(&self, organization_name: &str, email: &str) -> anyhow::Result<()> {
        let Some(invite_email) = self.invite_email.clone() else {
            return Err(anyhow::anyhow!("invite_email is not set"));
        };
        let brand = brand::brand();
        let html = invite_user::build_user_invite_message(brand, organization_name);
        let subject = invite_user::invite_user_subject(brand);
        self.deliver(&invite_email, email, &subject, &html).await
    }

    /// Sends an email to the user
    #[tracing::instrument(skip(self, subject, content))]
    pub async fn send_email(
        &self,
        from_email: &str,
        to_email: &str,
        subject: &str,
        content: &str,
    ) -> anyhow::Result<()> {
        self.deliver(from_email, to_email, subject, content).await
    }
}

impl SesClient {
    /// Route a fully-rendered HTML email through the active transport.
    async fn deliver(
        &self,
        from_email: &str,
        to_email: &str,
        subject: &str,
        content: &str,
    ) -> anyhow::Result<()> {
        // No mailbox is on the reserved `.invalid` domain: agent accounts and
        // Amalgament agency seats. Dropped here so it never bounces.
        if is_reserved_recipient(to_email) {
            tracing::info!("email skipped: reserved recipient domain");
            return Ok(());
        }
        match &self.transport {
            Transport::Ses(client) => {
                send_email::send_email(client, from_email, to_email, subject, content).await
            }
            Transport::Smtp { host, port } => {
                send_email_smtp::send_email_smtp(
                    host, *port, from_email, to_email, subject, content,
                )
                .await
            }
        }
    }
}

/// Whether an address is on the reserved `.invalid` top-level domain.
pub fn is_reserved_recipient(address: &str) -> bool {
    address
        .rsplit_once('@')
        .map(|(_, domain)| {
            let domain = domain.trim().to_ascii_lowercase();
            domain == "invalid" || domain.ends_with(".invalid")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod reserved_recipient_test {
    use super::is_reserved_recipient;

    #[test]
    fn only_invalid_domains_are_reserved() {
        assert!(is_reserved_recipient("agency-x@agency.amalgament.invalid"));
        assert!(!is_reserved_recipient("someone@invalid.com"));
        assert!(!is_reserved_recipient("someone@example.com"));
    }
}
