/// Decides which chat models a user may use, based on whether they are a
/// professional (paid) user.
///
/// Pure domain logic with no I/O, so it can be called directly (e.g. from DCS
/// to validate a requested model).
pub trait ModelAccessService: Send + Sync + 'static {
    /// The default model for a `professional` (`true`) or free (`false`) user.
    fn best_model(&self, professional: bool) -> &'static str;

    /// Whether a `professional` (`true`) or free (`false`) user may use the
    /// provider-qualified model identified by `model_id`. Unknown ids return
    /// `false`.
    fn has_access(&self, professional: bool, model_id: &str) -> bool;

    /// The model to run for a request naming `requested`: `requested` when
    /// the user may use it; the user's default ([`Self::best_model`]) when it
    /// is a gateway model no longer offered (taken off the allowlist, or the
    /// gateway route is off), so a saved choice never fails the turn; `None`
    /// for any other model the user may not use.
    fn model_for<'a>(&self, professional: bool, requested: &'a str) -> Option<&'a str> {
        if self.has_access(professional, requested) {
            Some(requested)
        } else if requested.starts_with(GATEWAY_MODEL_PREFIX) {
            Some(self.best_model(professional))
        } else {
            None
        }
    }
}

/// The prefix of a model id served through the gateway's reviewed allowlist.
const GATEWAY_MODEL_PREFIX: &str = "vercel/";
