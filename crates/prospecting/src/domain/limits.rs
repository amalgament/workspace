//! The spending limits for research, in one place (owner decision
//! 2026-11-20: $2 a run and $10 a day per workspace, plus a $0.05 ceiling on
//! any one call). Raising them is the owner's decision and is not offered in
//! phase 1; when it is, these become the defaults.

use ai_billing::domain::research::ResearchLimits;

/// The most one research run may spend, in micro-dollars of treg cost.
pub const RUN_LIMIT_MICROS: u64 = 2_000_000;

/// The most one workspace may spend on research in a UTC day, routines
/// included, in micro-dollars of treg cost.
pub const TEAM_DAY_LIMIT_MICROS: u64 = 10_000_000;

/// The most any one data call may cost, in micro-dollars. Every curated
/// recipe stays under it; a routed call sends it as its route ceiling.
pub const CALL_CEILING_MICROS: u64 = 50_000;

/// The most rows one run adds to a list.
pub const MAX_RUN_ROWS: u16 = 500;

/// Rows a run looks for when the request names no number.
pub const DEFAULT_RUN_ROWS: u16 = 100;

/// The limits a hold is checked against.
pub const LIMITS: ResearchLimits = ResearchLimits {
    run_micros: RUN_LIMIT_MICROS,
    team_day_micros: TEAM_DAY_LIMIT_MICROS,
};
