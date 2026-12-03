//! A test stand-in for prepaid funding: records each run it opens and
//! closes. Its scopes are activated with no financial capability, so a model
//! call inside one is refused before any network ("financial capability
//! unavailable"), which proves the call ran funded without a provider.

use std::sync::Mutex;

use agent::{CloseFuture, ClosedFuture, FundedRuns, MeteringContext};
use ai_usage::UsageContext;
use ai_usage::financial::{FinancialCapability, FinancialMode, RunId};

#[derive(Default)]
pub(crate) struct RecordedRuns {
    pub(crate) begun: Mutex<Vec<UsageContext>>,
    pub(crate) closed: Mutex<Vec<RunId>>,
}

impl FundedRuns for RecordedRuns {
    fn begin(&self, usage: UsageContext) -> MeteringContext {
        self.begun.lock().unwrap().push(usage.clone());
        MeteringContext::new(
            FinancialMode::Activated,
            FinancialCapability::Unavailable,
            usage,
            vec![],
        )
    }

    fn close(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async move {
            self.closed.lock().unwrap().push(run_id);
            Ok(())
        })
    }

    fn renew(&self, _run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn is_closed(&self, _run_id: RunId) -> ClosedFuture<'_> {
        Box::pin(async { Ok(false) })
    }
}
