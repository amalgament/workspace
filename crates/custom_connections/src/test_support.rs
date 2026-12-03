//! Fakes the tests share.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use crate::domain::models::{
    AuthKind, AuthSettings, CustomConnection, FetchMethod, ReadPath, Secrets, StoredConnection,
    WriteOperation,
};
use crate::domain::ports::{ConnectionRepo, InsertOutcome, SecretSealer, TeamRoles, TeamStanding};
use crate::domain::service::seal_context;

pub const TEAM: Uuid = Uuid::from_u128(0xa);
pub const OTHER_TEAM: Uuid = Uuid::from_u128(0xb);

/// Connections in memory.
#[derive(Clone, Default)]
pub struct MemoryRepo {
    pub rows: Arc<Mutex<HashMap<Uuid, StoredConnection>>>,
    /// Calls counted per connection.
    pub calls: Arc<Mutex<HashMap<Uuid, i32>>>,
    /// Teams' choice of whether members may make connections.
    pub member_creation: Arc<Mutex<HashMap<Uuid, bool>>>,
}

impl ConnectionRepo for MemoryRepo {
    type Err = Infallible;

    async fn insert(&self, stored: &StoredConnection) -> Result<bool, Infallible> {
        let mut rows = self.rows.lock().unwrap();
        let taken = rows.values().any(|row| {
            row.connection.team_id == stored.connection.team_id
                && row.connection.name.to_lowercase() == stored.connection.name.to_lowercase()
        });
        if taken {
            return Ok(false);
        }
        rows.insert(stored.connection.id, stored.clone());
        Ok(true)
    }

    async fn insert_within(
        &self,
        stored: &StoredConnection,
        max_per_team: usize,
        by_member: bool,
    ) -> Result<InsertOutcome, Infallible> {
        let team = stored.connection.team_id;
        let mut rows = self.rows.lock().unwrap();
        if rows
            .values()
            .filter(|row| row.connection.team_id == team)
            .count()
            >= max_per_team
        {
            return Ok(InsertOutcome::TeamFull);
        }
        if by_member
            && !self
                .member_creation
                .lock()
                .unwrap()
                .get(&team)
                .copied()
                .unwrap_or(true)
        {
            return Ok(InsertOutcome::MembersMayNot);
        }
        let taken = rows.values().any(|row| {
            row.connection.team_id == team
                && row.connection.name.to_lowercase() == stored.connection.name.to_lowercase()
        });
        if taken {
            return Ok(InsertOutcome::NameTaken);
        }
        rows.insert(stored.connection.id, stored.clone());
        Ok(InsertOutcome::Inserted)
    }

    async fn get(&self, id: Uuid) -> Result<Option<StoredConnection>, Infallible> {
        Ok(self.rows.lock().unwrap().get(&id).cloned())
    }

    async fn list(&self, team: Uuid) -> Result<Vec<StoredConnection>, Infallible> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .values()
            .filter(|row| row.connection.team_id == team)
            .cloned()
            .collect())
    }

    async fn set_secrets(
        &self,
        id: Uuid,
        team: Uuid,
        sealed: &[u8],
        token_host: Option<&str>,
    ) -> Result<bool, Infallible> {
        let mut rows = self.rows.lock().unwrap();
        match rows.get_mut(&id).filter(|row| {
            row.connection.team_id == team && row.connection.token_host.as_deref() == token_host
        }) {
            Some(row) => {
                row.sealed = Some(sealed.to_vec());
                row.connection.secret_version += 1;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn take_call(
        &self,
        id: Uuid,
        per_minute: i32,
        per_day: i32,
    ) -> Result<crate::domain::ports::CallSlot, Infallible> {
        use crate::domain::ports::CallSlot;
        let mut calls = self.calls.lock().unwrap();
        let count = calls.entry(id).or_default();
        if *count >= per_minute {
            return Ok(CallSlot::MinuteFull);
        }
        if *count >= per_day {
            return Ok(CallSlot::DayFull);
        }
        *count += 1;
        Ok(CallSlot::Taken)
    }

    async fn set_access(
        &self,
        id: Uuid,
        team: Uuid,
        read_paths: &[ReadPath],
        operations: &[WriteOperation],
        token_host: Option<&str>,
    ) -> Result<bool, Infallible> {
        let mut rows = self.rows.lock().unwrap();
        match rows.get_mut(&id).filter(|row| {
            row.connection.team_id == team && row.connection.token_host.as_deref() == token_host
        }) {
            Some(row) => {
                row.connection.read_paths = read_paths.to_vec();
                row.connection.operations = operations.to_vec();
                row.connection.access_confirmed = true;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn set_token_url(
        &self,
        id: Uuid,
        team: Uuid,
        token_url: &str,
        token_host: Option<&str>,
    ) -> Result<bool, Infallible> {
        let mut rows = self.rows.lock().unwrap();
        match rows
            .get_mut(&id)
            .filter(|row| row.connection.team_id == team)
        {
            Some(row) => {
                if row.connection.token_host.as_deref() != token_host {
                    row.connection.access_confirmed = false;
                    row.sealed = None;
                    row.connection.secret_version += 1;
                }
                row.connection.auth.token_url = Some(token_url.to_owned());
                row.connection.token_host = token_host.map(str::to_owned);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn delete(&self, id: Uuid, team: Uuid) -> Result<bool, Infallible> {
        let mut rows = self.rows.lock().unwrap();
        if rows
            .get(&id)
            .is_some_and(|row| row.connection.team_id == team)
        {
            rows.remove(&id);
            return Ok(true);
        }
        Ok(false)
    }

    async fn members_may_create(&self, team: Uuid) -> Result<bool, Infallible> {
        Ok(self
            .member_creation
            .lock()
            .unwrap()
            .get(&team)
            .copied()
            .unwrap_or(true))
    }

    async fn set_members_may_create(
        &self,
        team: Uuid,
        allowed: bool,
        _by: &str,
    ) -> Result<(), Infallible> {
        self.member_creation.lock().unwrap().insert(team, allowed);
        Ok(())
    }
}

/// Alice manages team A, Bob and Erin are members, Carol manages another
/// team, Dana is on no team.
pub struct Roles;

impl TeamRoles for Roles {
    async fn standing(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<TeamStanding>, rootcause::Report> {
        Ok(match user.as_ref() {
            "macro|alice@test.com" => Some(TeamStanding {
                team: TEAM,
                manages: true,
            }),
            "macro|bob@test.com" => Some(TeamStanding {
                team: TEAM,
                manages: false,
            }),
            "macro|erin@test.com" => Some(TeamStanding {
                team: TEAM,
                manages: false,
            }),
            "macro|carol@test.com" => Some(TeamStanding {
                team: OTHER_TEAM,
                manages: true,
            }),
            _ => None,
        })
    }
}

pub fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

/// The reads every test connection declares.
pub fn test_reads() -> Vec<ReadPath> {
    vec![
        ReadPath {
            path: "/v1/items".to_owned(),
            description: "List the items".to_owned(),
        },
        ReadPath {
            path: "/v1/items/{id}".to_owned(),
            description: "Look up an item".to_owned(),
        },
    ]
}

/// The change a writable test connection declares: add an item, reaching
/// no one.
pub fn test_write() -> WriteOperation {
    WriteOperation {
        method: FetchMethod::Post,
        path: "/v1/items".to_owned(),
        description: "Add an item".to_owned(),
        reaches_people: false,
    }
}

/// A stored connection of `team` on `hosts`, its login sealed by `sealer`,
/// its access confirmed: [`test_reads`], and [`test_write`] when `writes`.
pub fn stored(
    sealer: &Arc<dyn SecretSealer>,
    team: Uuid,
    hosts: &[&str],
    auth: AuthSettings,
    secrets: Option<&Secrets>,
    writes: bool,
) -> StoredConnection {
    let id = Uuid::now_v7();
    // The test sealers never wait on anything, so this needs no runtime.
    let sealed = secrets.map(|secrets| {
        futures::executor::block_on(sealer.seal(
            &seal_context(team, id),
            &serde_json::to_vec(secrets).unwrap(),
        ))
        .unwrap()
    });
    StoredConnection {
        connection: CustomConnection {
            id,
            team_id: team,
            name: format!("conn-{id}"),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            token_host: auth.token_url.as_deref().and_then(|url| {
                let parsed = url::Url::parse(url).ok()?;
                let host = parsed.host_str()?.trim_end_matches('.').to_owned();
                (Some(host.as_str()) != hosts.first().copied()).then_some(host)
            }),
            auth,
            read_paths: test_reads(),
            operations: if writes {
                vec![test_write()]
            } else {
                Vec::new()
            },
            access_confirmed: true,
            field_guides: Vec::new(),
            test_path: None,
            secret_version: 0,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        },
        sealed,
    }
}

pub fn settings(kind: AuthKind) -> AuthSettings {
    AuthSettings {
        kind,
        header_name: None,
        token_url: None,
        scope: None,
    }
}

/// A sealer bound to its context, with no real cipher.
pub struct FakeSealer;

#[async_trait::async_trait]
impl SecretSealer for FakeSealer {
    async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let mut sealed = context.to_vec();
        sealed.push(0);
        sealed.extend(plaintext.iter().map(|byte| byte ^ 0x5a));
        Ok(sealed)
    }

    async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let rest = sealed
            .strip_prefix(context)
            .and_then(|rest| rest.strip_prefix(&[0]))
            .ok_or_else(|| rootcause::report!("wrong context").into_dynamic())?;
        Ok(rest.iter().map(|byte| byte ^ 0x5a).collect())
    }
}

/// Messaging, email and telephony hosts by family, each refused at create
/// and on every call (subdomains included).
pub const DENIED_HOST_FAMILIES: [(&str, &[&str]); 4] = [
    (
        "highlevel",
        &[
            "gohighlevel.com",
            "rest.gohighlevel.com",
            "services.msgsndr.com",
            "msgsndr.com",
        ],
    ),
    (
        "telephony and email vendors",
        &[
            "platform.ringcentral.com",
            "api.openphone.com",
            "dialpad.com",
            "api.aircall.io",
            "rest.textmagic.com",
            "api-app2.simpletexting.com",
            "xyz.api.infobip.com",
            "api.esendex.com",
            "api.mailersend.com",
            "api.zeptomail.com",
        ],
    ),
    (
        "aws dual-stack",
        &["email.us-east-1.api.aws", "sns.eu-west-1.api.aws"],
    ),
    (
        "aws end user messaging",
        &[
            "sms-voice.us-east-1.amazonaws.com",
            "sms-voice.pinpoint.us-west-2.amazonaws.com",
            "pinpoint.us-east-1.amazonaws.com",
        ],
    ),
];

/// Token hosts refused under the API host's rules, each in a disguise the
/// URL's normalization undoes: letter case, a trailing dot, full-width
/// letters, an ideographic full stop, and a soft hyphen IDNA drops.
pub const DISGUISED_TOKEN_URLS: [&str; 18] = [
    "https://api.twilio.com/token",
    "https://API.TWILIO.COM/token",
    "https://api.twilio.com./token",
    "https://api.\u{ff54}\u{ff57}\u{ff49}\u{ff4c}\u{ff49}\u{ff4f}.com/token",
    "https://api.twilio\u{3002}com/token",
    "https://api.twi\u{ad}lio.com/token",
    "https://Services.MSGSNDR.com./token",
    "https://10.0.0.1/token",
    "https://169.254.169.254/token",
    "https://127.1/token",
    "https://0x7f.0.0.1/token",
    "https://[::1]/token",
    "https://\u{ff11}\u{ff12}\u{ff17}.0.0.1/token",
    "https://localhost/token",
    "https://LOCALHOST./token",
    "https://sso.localhost/token",
    "https://login.internal/token",
    "https://intranet/token",
];
