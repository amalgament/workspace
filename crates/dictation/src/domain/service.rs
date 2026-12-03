//! The transcription use case.

use super::{
    models::{DictationError, LanguageHint, MAX_AUDIO_DURATION, Recording, Transcript},
    ports::{DictationService, RecordingInspector, TranscriptionProvider},
};
use ai_billing::AiAdmissionService;
use ai_usage::{AiFeature, UsageContext, UsageRecorder};
use bytes::Bytes;
use macro_user_id::user_id::MacroUserIdStr;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

/// Upper bound on in-flight inspections/provider requests per service process.
const MAX_CONCURRENT_TRANSCRIPTIONS: usize = 16;

/// Audio one user may transcribe per UTC day. This is a secondary spend limit;
/// credit admission and usage billing still apply.
pub const DEFAULT_DAILY_AUDIO_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Per-user limits, held in this process. They reset when the process
/// restarts and are per replica: a brake on one account's spend, not an
/// exact quota.
#[derive(Default)]
struct PerUser {
    /// Users with a recording in transcription now.
    in_flight: HashSet<String>,
    /// Audio admitted per user for one UTC day: (day number, seconds).
    used: HashMap<String, (u64, f64)>,
}

fn utc_day() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

/// Removes the user from the in-flight set when the transcription ends,
/// however it ends.
struct InFlight<'a> {
    per_user: &'a Mutex<PerUser>,
    user: String,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.per_user.lock() {
            state.in_flight.remove(&self.user);
        }
    }
}
/// Dictation for authenticated users on every plan.
pub struct DictationServiceImpl<P, I> {
    provider: P,
    inspector: I,
    recorder: Arc<dyn UsageRecorder>,
    admission: Arc<dyn AiAdmissionService>,
    capacity: Semaphore,
    per_user: Mutex<PerUser>,
    daily_limit: Duration,
    require_financial: bool,
}

impl<P: TranscriptionProvider, I: RecordingInspector> DictationServiceImpl<P, I> {
    /// Build a service with a bounded number of concurrent provider requests.
    /// `admission` decides, per recording, whether its speaker may pay.
    pub fn new(
        provider: P,
        inspector: I,
        recorder: Arc<dyn UsageRecorder>,
        admission: Arc<dyn AiAdmissionService>,
    ) -> Self {
        Self {
            provider,
            inspector,
            recorder,
            admission,
            capacity: Semaphore::new(MAX_CONCURRENT_TRANSCRIPTIONS),
            per_user: Mutex::new(PerUser::default()),
            daily_limit: DEFAULT_DAILY_AUDIO_LIMIT,
            require_financial: ai_usage::config::requires_prepaid_financial_scope(),
        }
    }

    /// Replace the per-user daily audio allowance.
    pub fn with_daily_limit(mut self, daily_limit: Duration) -> Self {
        self.daily_limit = daily_limit;
        self
    }

    #[cfg(test)]
    fn with_required_financial(mut self, required: bool) -> Self {
        self.require_financial = required;
        self
    }

    /// Admit `seconds` of audio for `user` today, or refuse past the limit.
    fn reserve(&self, user: &str, seconds: f64) -> Result<(), DictationError> {
        let today = utc_day();
        let mut state = self.per_user.lock().map_err(|_| DictationError::Busy)?;
        state.used.retain(|_, (day, _)| *day == today);
        let entry = state.used.entry(user.to_owned()).or_insert((today, 0.0));
        if entry.1 + seconds > self.daily_limit.as_secs_f64() {
            return Err(DictationError::DailyLimitReached);
        }
        entry.1 += seconds;
        Ok(())
    }

    /// Return audio admitted for a transcription that failed.
    fn release(&self, user: &str, seconds: f64) {
        let today = utc_day();
        if let Ok(mut state) = self.per_user.lock()
            && let Some((day, used)) = state.used.get_mut(user)
            && *day == today
        {
            *used = (*used - seconds).max(0.0);
        }
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> &Semaphore {
        &self.capacity
    }
}

impl<P: TranscriptionProvider, I: RecordingInspector> DictationService
    for DictationServiceImpl<P, I>
{
    #[tracing::instrument(name = "dictation.transcribe", skip_all, err, fields(
        user_id = %user,
        audio.bytes = audio.len(),
        audio.format = tracing::field::Empty,
        audio.duration_seconds = tracing::field::Empty,
        dictation.stage = "validation",
        dictation.in_flight = tracing::field::Empty,
    ))]
    async fn transcribe(
        &self,
        user: MacroUserIdStr<'static>,
        audio: Bytes,
        language: Option<LanguageHint>,
    ) -> Result<Transcript, DictationError> {
        let span = tracing::Span::current();
        let recording = Recording::new(audio, language)?;
        span.record("audio.format", recording.format().extension());
        if self.require_financial {
            return Err(DictationError::PrepaidUnavailable);
        }
        span.record("dictation.stage", "admission");
        self.admission.admit(&user, AiFeature::Dictation).await?;
        if !self.recorder.has_price(self.provider.model_id()) {
            return Err(DictationError::Unpriced);
        }
        let _permit = self.capacity.try_acquire().map_err(|_| {
            tracing::warn!(
                limit = MAX_CONCURRENT_TRANSCRIPTIONS,
                "dictation capacity exhausted"
            );
            DictationError::Busy
        })?;
        span.record(
            "dictation.in_flight",
            MAX_CONCURRENT_TRANSCRIPTIONS - self.capacity.available_permits(),
        );
        span.record("dictation.stage", "inspection");
        let duration = self.inspector.duration(recording.clone()).await?;
        span.record("audio.duration_seconds", duration.as_secs_f64());
        if duration.is_zero() {
            return Err(DictationError::InvalidAudio);
        }
        if duration > MAX_AUDIO_DURATION {
            return Err(DictationError::TooLong);
        }
        span.record("dictation.stage", "per_user");
        let key = user.as_ref().to_owned();
        let _in_flight = {
            let mut state = self.per_user.lock().map_err(|_| DictationError::Busy)?;
            if !state.in_flight.insert(key.clone()) {
                return Err(DictationError::Busy);
            }
            InFlight {
                per_user: &self.per_user,
                user: key.clone(),
            }
        };
        let seconds = duration.as_secs_f64();
        self.reserve(&key, seconds)?;
        span.record("dictation.stage", "provider");
        let transcript = match self.provider.transcribe(recording).await {
            Ok(transcript) => transcript,
            Err(error) => {
                self.release(&key, seconds);
                return Err(error);
            }
        };
        span.record("dictation.stage", "usage");
        let duration = Duration::try_from_secs_f32(transcript.duration_seconds)
            .map_err(|_| DictationError::Provider)?;
        self.recorder.record(
            UsageContext::new(AiFeature::Dictation, user)
                .into_audio_event(self.provider.model_id().to_owned(), duration),
        );
        span.record("dictation.stage", "complete");
        Ok(Transcript {
            text: transcript.text.trim().to_owned(),
            duration_seconds: transcript.duration_seconds,
        })
    }
}

#[cfg(test)]
mod test;
