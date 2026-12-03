//! Forward-only stages: whether an entry's stage may move to the one a feed
//! names.

use super::models::{OnBackward, StageMove, StageRule};

/// What a stage rule decides for one move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageDecision {
    /// Write the stage, or leave it, as [`StageMove`] says.
    Go(StageMove),
    /// Refuse the whole call: the move is backward and the rule says refuse.
    RefuseBackward,
    /// The rule does not name the wanted stage.
    Unnamed,
}

fn position(list: &[String], label: &str) -> Option<usize> {
    list.iter()
        .position(|candidate| candidate.trim().eq_ignore_ascii_case(label.trim()))
}

/// Decide a move from `current` (none for an entry without a stage) to
/// `wanted` under `rule`:
///
/// - an entry in a terminal stage never moves;
/// - a stage listed in `anyTime` may be entered from any other stage;
/// - otherwise the move must not go to an earlier place in `order`; a
///   current stage the rule does not name holds nothing back.
pub fn decide(rule: &StageRule, current: Option<&str>, wanted: &str) -> StageDecision {
    if current.is_some_and(|current| current.trim().eq_ignore_ascii_case(wanted.trim())) {
        return StageDecision::Go(StageMove::Unchanged);
    }
    if current.is_some_and(|current| position(&rule.terminal, current).is_some()) {
        return StageDecision::Go(StageMove::KeptTerminal);
    }
    if position(&rule.any_time, wanted).is_some() {
        return StageDecision::Go(StageMove::Moved);
    }
    let Some(to) = position(&rule.order, wanted) else {
        return StageDecision::Unnamed;
    };
    let from = current.and_then(|current| position(&rule.order, current));
    if from.is_some_and(|from| to < from) {
        return match rule.on_backward {
            OnBackward::Skip => StageDecision::Go(StageMove::SkippedBackward),
            OnBackward::Refuse => StageDecision::RefuseBackward,
        };
    }
    StageDecision::Go(StageMove::Moved)
}
