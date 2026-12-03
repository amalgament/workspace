//! Sign-in codes sent through the shared email client.

use crate::domain::ports::CodeMailer;

/// A send that failed, with the client's words.
#[derive(Debug, thiserror::Error)]
#[error("sign-in email failed: {0}")]
pub struct MailError(String);

/// [`CodeMailer`] over SES, or local SMTP when the client is set up for it.
pub struct SesCodeMailer {
    client: ses_client::SesClient,
    from: String,
}

impl SesCodeMailer {
    /// The mailer sending from `from`.
    pub fn new(client: ses_client::SesClient, from: String) -> Self {
        Self { client, from }
    }
}

/// The email's subject.
pub fn subject(app_name: &str) -> String {
    let name = app_name.trim();
    if name.is_empty() {
        "Your sign-in code".to_owned()
    } else {
        format!("Your sign-in code for {name}")
    }
}

/// The email's body: the code, and nothing a reader could click.
pub fn body(app_name: &str, code: &str) -> String {
    let name = html_escape::encode_text(app_name.trim());
    let code = html_escape::encode_text(code);
    format!(
        "<p>Your code to open {name} is:</p>\
         <p style=\"font-size:24px;font-weight:600;letter-spacing:4px\">{code}</p>\
         <p>It works for 10 minutes. If you did not ask for it, ignore this email.</p>"
    )
}

impl CodeMailer for SesCodeMailer {
    async fn send_code(
        &self,
        to: &str,
        app_name: &str,
        code: &str,
    ) -> Result<(), rootcause::Report> {
        self.client
            .send_email(&self.from, to, &subject(app_name), &body(app_name, code))
            .await
            .map_err(|error| rootcause::Report::new(MailError(format!("{error:#}"))).into_dynamic())
    }
}
