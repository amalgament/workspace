//! Domain layer: the cost model, ports, and the service that computes cost.

pub mod counting;
pub mod financial;
pub mod financial_service;
pub mod funded_scope;
pub mod ports;
pub mod service;
pub mod tracking;

pub use counting::{
    AiUsageEnforcement, NON_BILLABLE_AI_FEATURES, PLATFORM_OVERHEAD_AI_FEATURES,
    is_billable_feature, is_platform_overhead,
};
pub use ports::{
    AiFeature, CompletionUsage, FeatureUsage, FinancialFuture, FinancialRateResolver,
    FinancialUsage, InvocationFunding, LongTier, ModelPricing, NoOpUsageRecorder,
    OPENROUTER_MODEL_PREFIX, Price, Result, SYSTEM_USER_ID, TieredPricing, Usage, UsageAmount,
    UsageApiParams, UsageContext, UsageError, UsageEvent, UsageRecorder, UsageRepo, UsageService,
    UsageSummary, VERCEL_MODEL_PREFIX, normalize_model_id, openrouter_catalog_id, price_index_key,
    vercel_catalog_id,
};
pub use service::{
    GatewayCostCheck, PRICE_REFRESH_EVERY, PriceIndex, UsageServiceImpl, reconcile_gateway_cost,
};
