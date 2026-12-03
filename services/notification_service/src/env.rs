use crate::config::SenderBaseAddress;
use macro_env::Environment;
use std::sync::LazyLock;

/// The From header of notification emails: the brand as display name and a
/// `no-reply` address at `SENDER_BASE_ADDRESS`.
pub static SENDER_ADDRESS: LazyLock<String> = LazyLock::new(|| {
    let prefix = match Environment::new_or_prod() {
        Environment::Production => "",
        Environment::Develop => "-dev",
        Environment::Local => "-local",
    };

    // The SENDER_BASE_ADDRESS is part of the config so the service will fail without it, we can
    // safely expect it here. Use macro_config so APP_SECRETS_JSON is supported too.
    let sender_base_address = SenderBaseAddress::new()
        .expect("SENDER_BASE_ADDRESS must be provided via APP_SECRETS_JSON or env");

    format!(
        "\"{}\" <no-reply{}@{}>",
        sender_display_name(&brand::brand().name),
        prefix,
        sender_base_address.as_ref()
    )
});

/// The brand name as a quoted RFC 5322 display name, so recipients see e.g.
/// `Amalgament <no-reply@…>`. Quotes and backslashes are dropped rather than
/// escaped to keep the header simple.
fn sender_display_name(brand_name: &str) -> String {
    brand_name
        .chars()
        .filter(|c| !matches!(c, '"' | '\\'))
        .collect()
}
