//! An in-memory [`SandboxBilling`]: stretches with the first stop winning,
//! as the database's do, and refusals a test can switch on.

use std::sync::Mutex;

use agent_session::domain::model::AgentSessionId;
use ai_billing::domain::sandbox_time::{
    SandboxFundingError, SessionActivity, StopReason, StretchRecord,
};
use chrono::{DateTime, Utc};
use macro_uuid::Uuid;

use crate::domain::sandbox_billing::SandboxBilling;

/// One stretch as the fake holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeStretch {
    /// Its run id.
    pub run_id: Uuid,
    /// Its session.
    pub session: AgentSessionId,
    /// Its instance, once started.
    pub instance_id: Option<String>,
    /// When the provider was asked to start it.
    pub started_at: Option<DateTime<Utc>>,
    /// The last heartbeat.
    pub last_alive_at: DateTime<Utc>,
    /// The minutes held.
    pub funded_minutes: u64,
    /// The first stop recorded: when, why, and the minutes billed.
    pub stop: Option<(DateTime<Utc>, StopReason, u64)>,
    /// How many times it was settled.
    pub settlements: usize,
    /// Whether its work was saved back when it stopped.
    pub work_saved: Option<bool>,
}

/// What a refused call answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refuse {
    /// The session is not billable.
    NotBillable,
    /// The owner has no credit.
    OutOfCredit,
    /// The stretch holds as many slices as one message may.
    Full,
}

impl Refuse {
    fn error(self) -> SandboxFundingError {
        match self {
            Self::NotBillable => SandboxFundingError::NotBillable,
            Self::OutOfCredit => SandboxFundingError::OutOfCredit,
            Self::Full => SandboxFundingError::StretchFull,
        }
    }
}

/// Stretches in memory.
#[derive(Debug, Default)]
pub struct FakeSandboxBilling {
    stretches: Mutex<Vec<FakeStretch>>,
    refuse_open: Mutex<Option<Refuse>>,
    refuse_extend: Mutex<Option<Refuse>>,
}

impl FakeSandboxBilling {
    fn stretches(&self) -> std::sync::MutexGuard<'_, Vec<FakeStretch>> {
        self.stretches.lock().expect("fake billing lock")
    }

    /// Add a stretch, as an earlier process left it.
    pub fn seed(&self, stretch: FakeStretch) {
        self.stretches().push(stretch);
    }

    /// The stretch `run_id`.
    pub fn get(&self, run_id: Uuid) -> FakeStretch {
        self.stretches()
            .iter()
            .find(|stretch| stretch.run_id == run_id)
            .cloned()
            .expect("the stretch exists")
    }

    /// Every stretch, in the order opened.
    pub fn all(&self) -> Vec<FakeStretch> {
        self.stretches().clone()
    }

    /// Refuse every open from now on.
    pub fn refuse_open(&self, refuse: Refuse) {
        *self.refuse_open.lock().expect("fake billing lock") = Some(refuse);
    }

    /// Accept opens again.
    pub fn allow_open(&self) {
        *self.refuse_open.lock().expect("fake billing lock") = None;
    }

    /// Refuse every extension from now on.
    pub fn refuse_extend(&self, refuse: Refuse) {
        *self.refuse_extend.lock().expect("fake billing lock") = Some(refuse);
    }

    fn record(stretch: &FakeStretch) -> StretchRecord {
        StretchRecord {
            run_id: stretch.run_id,
            session_id: stretch.session.as_uuid(),
            instance_id: stretch.instance_id.clone(),
            started_at: stretch.started_at,
            last_alive_at: stretch.last_alive_at,
            stopped_at: stretch.stop.map(|(at, _, _)| at),
            billed_minutes: stretch.stop.map(|(_, _, billed)| billed),
            funded_minutes: stretch.funded_minutes,
        }
    }

    fn with<T>(&self, run_id: Uuid, change: impl FnOnce(&mut FakeStretch) -> T) -> T {
        let mut stretches = self.stretches();
        let stretch = stretches
            .iter_mut()
            .find(|stretch| stretch.run_id == run_id)
            .expect("the stretch exists");
        change(stretch)
    }
}

#[async_trait::async_trait]
impl SandboxBilling for FakeSandboxBilling {
    async fn open(
        &self,
        session: AgentSessionId,
        run_id: Uuid,
        _minute_cost_nanos: u64,
        slice_minutes: u64,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        if let Some(refuse) = *self.refuse_open.lock().expect("fake billing lock") {
            return Err(refuse.error());
        }
        self.seed(FakeStretch {
            run_id,
            session,
            instance_id: None,
            started_at: None,
            last_alive_at: at,
            funded_minutes: slice_minutes,
            stop: None,
            settlements: 0,
            work_saved: None,
        });
        Ok(())
    }

    async fn started(
        &self,
        run_id: Uuid,
        instance_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        self.with(run_id, |stretch| {
            stretch.started_at.get_or_insert(at);
            stretch.instance_id = Some(instance_id.to_owned());
        });
        Ok(())
    }

    async fn extend(&self, run_id: Uuid, slice_minutes: u64) -> Result<(), SandboxFundingError> {
        if let Some(refuse) = *self.refuse_extend.lock().expect("fake billing lock") {
            return Err(refuse.error());
        }
        self.with(run_id, |stretch| {
            if stretch.stop.is_some() {
                return Err(SandboxFundingError::Stopped);
            }
            stretch.funded_minutes += slice_minutes;
            Ok(())
        })
    }

    async fn alive(&self, run_ids: &[Uuid], at: DateTime<Utc>) -> Result<(), SandboxFundingError> {
        for stretch in self.stretches().iter_mut() {
            if run_ids.contains(&stretch.run_id) && stretch.stop.is_none() {
                stretch.last_alive_at = stretch.last_alive_at.max(at);
            }
        }
        Ok(())
    }

    async fn stop(
        &self,
        run_id: Uuid,
        at: DateTime<Utc>,
        reason: StopReason,
        billed_minutes: u64,
    ) -> Result<(), SandboxFundingError> {
        self.with(run_id, |stretch| {
            stretch.stop.get_or_insert((at, reason, billed_minutes));
        });
        Ok(())
    }

    async fn settle(&self, run_id: Uuid) -> Result<u64, SandboxFundingError> {
        self.with(run_id, |stretch| {
            let (_, _, billed) = stretch.stop.ok_or(SandboxFundingError::Stopped)?;
            stretch.settlements += 1;
            Ok(billed.min(stretch.funded_minutes))
        })
    }

    async fn open_stretch(
        &self,
        session: AgentSessionId,
    ) -> Result<Option<StretchRecord>, SandboxFundingError> {
        Ok(self
            .stretches()
            .iter()
            .find(|stretch| stretch.session == session && stretch.stop.is_none())
            .map(Self::record))
    }

    async fn unsettled(
        &self,
        alive_before: DateTime<Utc>,
        _limit: u16,
    ) -> Result<Vec<StretchRecord>, SandboxFundingError> {
        Ok(self
            .stretches()
            .iter()
            .filter(|stretch| stretch.settlements == 0)
            .filter(|stretch| stretch.stop.is_some() || stretch.last_alive_at < alive_before)
            .map(Self::record)
            .collect())
    }

    async fn record_work(&self, run_id: Uuid, saved: bool) -> Result<(), SandboxFundingError> {
        self.with(run_id, |stretch| stretch.work_saved = Some(saved));
        Ok(())
    }

    async fn session_activity(
        &self,
        sessions: &[AgentSessionId],
    ) -> Result<Vec<SessionActivity>, SandboxFundingError> {
        // The latest stretch per session: the last one opened.
        let stretches = self.stretches();
        Ok(sessions
            .iter()
            .filter_map(|session| {
                stretches
                    .iter()
                    .rev()
                    .find(|stretch| stretch.session == *session)
                    .map(|stretch| SessionActivity {
                        session_id: session.as_uuid(),
                        open: stretch.stop.is_none(),
                        last_active: stretch.stop.map_or(stretch.last_alive_at, |(at, _, _)| at),
                        work_saved: stretch.work_saved,
                    })
            })
            .collect())
    }
}
