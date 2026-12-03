use rootcause::compat::IntoRootcause;

use super::*;

/// A transport failure keeps every cause in its text, Composio's own
/// reason included, and no source file path.
#[test]
fn a_transport_error_names_every_cause_without_source_paths() {
    let refused = anyhow::anyhow!(
        "Composio refused the call (400): ExternalProxy_OriginMismatch: host api.example.com is off the toolkit's domain"
    )
    .context("calling the Composio proxy");
    let error = CrmError::from(TrackerError::Transport(refused.into_rootcause())).to_string();
    assert!(error.contains("calling the Composio proxy"), "{error}");
    assert!(error.contains("ExternalProxy_OriginMismatch"), "{error}");
    assert!(error.contains("off the toolkit's domain"), "{error}");
    assert!(!error.contains(".rs"), "{error}");

    let native = rootcause::report!("loading tracker connection: store down");
    let error = CrmError::from(TrackerError::Transport(native)).to_string();
    assert_eq!(
        error,
        "CRM transport failed: loading tracker connection: store down"
    );
}
