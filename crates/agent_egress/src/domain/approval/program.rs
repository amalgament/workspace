//! A code execution's program asking the owner, without waiting for them
//! inside the program.
//!
//! A program is stopped at its time limit (30 seconds), far too soon for a
//! person to read a card and decide. So its call opens the card and returns
//! at once, saying it waits for approval; the card stays open after the
//! program ends. The approval is for that exact call in that turn: the
//! session, the turn, the app, the tool and its arguments, as
//! [`program_call_key`]. When the program runs again in the same turn:
//!
//! - an approval of the identical call made within
//!   [`APPROVAL_REUSE_WINDOW`] is used, once ([`ToolApprovalStore::claim_approved`]),
//!   and the call runs with no new card;
//! - a card still open for it is waited on for as long as that run can
//!   wait, and left open if nobody answers by then;
//! - anything else (different arguments, an approval already used, a
//!   refusal) asks again.
//!
//! The turn ending cancels a card still open (`release_session`), and the
//! key names the turn, so nothing approved in one turn runs in another.

use agent_runtime_protocol::domain::action::AgentActionId;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::*;

/// How long after the owner approves a program's call a rerun may use it.
pub const APPROVAL_REUSE_WINDOW: Duration = Duration::from_secs(30 * 60);

/// The shortest wait worth spending on an open card. A rerun with less time
/// left reports that it is still waiting instead.
pub const MIN_APPROVAL_WAIT: Duration = Duration::from_secs(5);

/// Marks a request id as a program call's key rather than a JSON-RPC id.
const KEY_PREFIX: &str = "program:";

/// Most arguments [`waiting_for_approval`] names.
const MAX_NAMED_ARGUMENTS: usize = 4;

/// Longest argument value [`waiting_for_approval`] repeats.
const MAX_ARGUMENT_LENGTH: usize = 60;

/// Parts of argument names that hold a credential.
const SECRET_NAMES: [&str; 9] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "credential",
    "cookie",
    "authorization",
    "privatekey",
];

/// How a program's call stands with the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramAsk {
    /// It may run: the owner approved this exact call, or a standing
    /// approval covers it.
    Approved,
    /// Its card is open; the program should end and run again.
    Waiting,
    /// The owner declined it, or it was cancelled or expired.
    Refused(ToolApprovalStatus),
}

/// The key of a program's call: its turn, app, tool and arguments, with the
/// arguments' object keys in a fixed order, so the same call made again
/// has the same key and a call with any other argument does not.
#[must_use]
pub fn program_call_key(
    turn: AgentActionId,
    server_slug: &str,
    tool: &str,
    arguments: &Value,
) -> Value {
    let mut hasher = Sha256::new();
    hasher.update(turn.as_uuid().as_bytes());
    // Length-prefixed, so no two different calls hash the same bytes.
    for part in [server_slug, tool, canonical(arguments).as_str()] {
        hasher.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Value::String(format!("{KEY_PREFIX}{digest}"))
}

/// `value` as JSON with every object's keys sorted.
fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                if let Some(inner) = map.get(key) {
                    write_canonical(inner, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// What a program is told while its call waits for the owner.
#[must_use]
pub fn waiting_for_approval(owner: &str, tool: &str, arguments: &Value) -> String {
    let named = named_arguments(arguments);
    let call = if named.is_empty() {
        tool.to_owned()
    } else {
        format!("{tool} ({named})")
    };
    format!(
        "Waiting for {owner} to approve {call}. Nothing ran. End this program now and tell the \
         person what is waiting for their approval. Then run the same program again: the rerun \
         waits for the approval as long as a program can, and the call goes through once \
         {owner} approves it. While it still says it is waiting, run it again. Changing the \
         call's arguments asks again."
    )
}

/// What an agent is told when its connected-app or custom-server call in a
/// turn nobody attends (a routine's run, a routine draft) waits for the
/// owner: the card is open, nothing ran, the turn goes on without it, and
/// the card lapses with the turn, so the routine must run again after the
/// owner approves it (a persistent held runner for these calls is a
/// follow-up).
#[must_use]
pub fn waiting_for_approval_unattended(owner: &str, tool: &str, arguments: &Value) -> String {
    let named = named_arguments(arguments);
    let call = if named.is_empty() {
        tool.to_owned()
    } else {
        format!("{tool} ({named})")
    };
    format!(
        "Waiting for {owner} to approve {call}. Nothing ran, and nobody can approve it while \
         this turn runs. It will not run later on its own: once {owner} approves it, the \
         routine has to run again for it to go through. Do not call it again or try to do the \
         same thing another way: finish the rest of the work, then say in your reply what is \
         waiting for {owner}'s approval and that the routine must run again after approving."
    )
}

/// `name: site, private: true`: the plain arguments, never a credential.
fn named_arguments(arguments: &Value) -> String {
    let Some(arguments) = arguments.as_object() else {
        return String::new();
    };
    arguments
        .iter()
        .filter(|(name, _)| !names_a_secret(name))
        .filter_map(|(name, value)| {
            let text = match value {
                Value::String(text) if !looks_like_a_secret(text) => text.clone(),
                Value::Bool(_) | Value::Number(_) => value.to_string(),
                _ => return None,
            };
            let text: String = text.chars().take(MAX_ARGUMENT_LENGTH).collect();
            Some(format!("{name}: {text}"))
        })
        .take(MAX_NAMED_ARGUMENTS)
        .collect::<Vec<_>>()
        .join(", ")
}

fn names_a_secret(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    SECRET_NAMES.iter().any(|secret| name.contains(secret))
}

fn looks_like_a_secret(value: &str) -> bool {
    let known = [
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "sk-",
        "xoxb-",
        "xoxp-",
        "Bearer ",
        "eyJ",
    ];
    known.iter().any(|prefix| value.starts_with(prefix))
        || (value.len() >= 40
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-+/=".contains(c)))
}

impl<Store, Signals, Announcer> Inner<Store, Signals, Announcer>
where
    Store: ToolApprovalStore,
    Signals: ToolApprovalSignals,
    Announcer: ToolApprovalAnnouncer,
{
    /// See the module documentation. Never cancels a card when the program
    /// goes away: that is the point.
    pub(super) async fn ask_for_program(
        &self,
        call: InProcessCall,
        key: Value,
    ) -> Result<ProgramAsk, EgressError> {
        if self
            .store
            .claim_approved(call.session, &key, APPROVAL_REUSE_WINDOW)
            .await?
            .is_some()
        {
            return Ok(ProgramAsk::Approved);
        }
        if self
            .is_standing(
                call.session,
                &call.prompter,
                &call.server_slug,
                &call.tool_name,
                &call.arguments,
            )
            .await?
        {
            return Ok(ProgramAsk::Approved);
        }
        if let Some(open) = self.store.pending_for_request(call.session, &key).await? {
            return self
                .wait_for_program(call.session, open, &key, call.wait)
                .await;
        }

        let approval = ToolApproval {
            id: ToolApprovalId::mint(),
            session: call.session,
            turn_action_id: call.prompter.action_id,
            request_id: key,
            owner: call.owner.clone(),
            requested_by: call.prompter.acting_user().cloned(),
            server_slug: call.server_slug,
            server_name: call.server_name,
            tool_name: call.tool_name,
            arguments: call.arguments,
            status: ToolApprovalStatus::Pending,
            resolved_by: None,
            remembered: false,
        };
        self.store.insert(&approval).await?;
        if self.settled_by_standing(&approval, &call.prompter).await? {
            return Ok(ProgramAsk::Approved);
        }
        tracing::info!(
            approval = %approval.id,
            session = %approval.session,
            tool = %approval.tool_name,
            "asking the owner about a program's call"
        );
        self.announcer.requested(&approval, &call.owner).await;
        Ok(ProgramAsk::Waiting)
    }

    /// A rerun whose card is still open waits on it for as long as it can,
    /// and leaves it open when nobody answers by then.
    async fn wait_for_program(
        &self,
        session: AgentSessionId,
        open: ToolApprovalId,
        key: &Value,
        wait: Option<Duration>,
    ) -> Result<ProgramAsk, EgressError> {
        let Some(wait) = wait.filter(|wait| *wait >= MIN_APPROVAL_WAIT) else {
            return Ok(ProgramAsk::Waiting);
        };
        let mut subscription = self.signals.subscribe(open);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            // Read after subscribing, so an answer between the two is seen.
            let Some(current) = self.store.get(open).await? else {
                return Ok(ProgramAsk::Refused(ToolApprovalStatus::Cancelled));
            };
            match current.status {
                ToolApprovalStatus::Pending => {}
                ToolApprovalStatus::Approved => {
                    // Another rerun may have used it first.
                    let claimed = self
                        .store
                        .claim_approved(session, key, APPROVAL_REUSE_WINDOW)
                        .await?;
                    return Ok(match claimed {
                        Some(_) => ProgramAsk::Approved,
                        None => ProgramAsk::Waiting,
                    });
                }
                status => return Ok(ProgramAsk::Refused(status)),
            }
            tokio::select! {
                () = subscription.changed() => {}
                () = tokio::time::sleep_until(deadline) => return Ok(ProgramAsk::Waiting),
            }
        }
    }
}
