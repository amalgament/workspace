use super::*;
use crate::domain::models::{AudioFormat, MAX_AUDIO_BYTES};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

/// Minimal Ogg page header, as Firefox's MediaRecorder emits.
const OGG_HEADER: &[u8] = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00";

struct PricedNoOp;

impl UsageRecorder for PricedNoOp {
    fn has_price(&self, price_key: &str) -> bool {
        price_key == "whisper-1"
    }

    fn record(&self, _event: ai_usage::UsageEvent) {}
}

#[tokio::test]
async fn missing_price_refuses_before_transcription() {
    let provider = Arc::new(FakeProvider::default());
    let service = DictationServiceImpl::new(
        provider.clone(),
        FakeInspector(Ok(Duration::from_secs(2))),
        Arc::new(ai_usage::NoOpUsageRecorder),
        Arc::new(ai_billing::DisabledAiAdmissionService),
    );
    let result = service
        .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
        .await;
    assert_eq!(result, Err(DictationError::Unpriced));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn prepaid_mode_refuses_before_whisper() {
    let provider = Arc::new(FakeProvider::default());
    let service = DictationServiceImpl::new(
        provider.clone(),
        FakeInspector(Ok(Duration::from_secs(2))),
        Arc::new(PricedNoOp),
        Arc::new(ai_billing::DisabledAiAdmissionService),
    )
    .with_required_financial(true);
    assert_eq!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await,
        Err(DictationError::PrepaidUnavailable)
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[derive(Default)]
struct FakeProvider {
    fails: bool,
    calls: AtomicUsize,
    seen: Mutex<Vec<(AudioFormat, Option<String>)>>,
}

impl TranscriptionProvider for Arc<FakeProvider> {
    fn model_id(&self) -> &'static str {
        "whisper-1"
    }

    async fn transcribe(&self, recording: Recording) -> Result<Transcript, DictationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fails {
            return Err(DictationError::Provider);
        }
        let (_, format, language) = recording.into_parts();
        self.seen
            .lock()
            .unwrap()
            .push((format, language.map(|hint| hint.to_string())));
        Ok(Transcript {
            text: "  hello world  ".into(),
            duration_seconds: 2.0,
        })
    }
}

struct FakeInspector(Result<Duration, DictationError>);

impl RecordingInspector for FakeInspector {
    async fn duration(&self, _recording: Recording) -> Result<Duration, DictationError> {
        match &self.0 {
            Ok(duration) => Ok(*duration),
            Err(_) => Err(DictationError::InvalidAudio),
        }
    }
}

fn service() -> (
    DictationServiceImpl<Arc<FakeProvider>, FakeInspector>,
    Arc<FakeProvider>,
) {
    let provider = Arc::new(FakeProvider::default());
    (
        DictationServiceImpl::new(
            provider.clone(),
            FakeInspector(Ok(Duration::from_secs(2))),
            Arc::new(PricedNoOp),
            Arc::new(ai_billing::DisabledAiAdmissionService),
        ),
        provider,
    )
}

struct RefusingAdmission;

impl AiAdmissionService for RefusingAdmission {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> ai_billing::AdmissionFuture<'a> {
        assert_eq!(feature, AiFeature::Dictation);
        Box::pin(async {
            Err(ai_billing::AiAdmissionError::Denied(
                ai_billing::DenyReason::AllowanceExhausted,
            ))
        })
    }
}

#[tokio::test]
async fn a_refused_recording_never_reaches_the_provider() {
    let provider = Arc::new(FakeProvider::default());
    let service = DictationServiceImpl::new(
        provider.clone(),
        FakeInspector(Ok(Duration::from_secs(2))),
        Arc::new(PricedNoOp),
        Arc::new(RefusingAdmission),
    );
    let result = service
        .transcribe(user(), Bytes::from_static(OGG_HEADER), language())
        .await;
    assert_eq!(
        result,
        Err(DictationError::Admission(
            ai_billing::AiAdmissionError::Denied(ai_billing::DenyReason::AllowanceExhausted)
        ))
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|dictation-test@example.com".to_owned()).unwrap()
}

fn language() -> Option<LanguageHint> {
    Some("en".parse().unwrap())
}

#[tokio::test]
async fn transcribes_detected_audio_and_trims_text() {
    let (service, provider) = service();
    let transcript = service
        .transcribe(user(), Bytes::from_static(OGG_HEADER), language())
        .await
        .unwrap();
    assert_eq!(transcript.text, "hello world");
    assert_eq!(transcript.duration_seconds, 2.0);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        provider.seen.lock().unwrap().as_slice(),
        [(AudioFormat::Ogg, Some("en".to_owned()))]
    );
}

#[tokio::test]
async fn rejects_empty_or_oversized_audio_before_calling_provider() {
    let (service, provider) = service();
    for bytes in [Bytes::new(), Bytes::from(vec![0; MAX_AUDIO_BYTES + 1])] {
        assert_eq!(
            service.transcribe(user(), bytes, language()).await,
            Err(DictationError::InvalidSize)
        );
    }
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rejects_bytes_that_are_not_a_supported_audio_container() {
    let (service, provider) = service();
    for bytes in [
        Bytes::from_static(b"<!doctype html><html></html>"),
        Bytes::from_static(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
    ] {
        assert_eq!(
            service.transcribe(user(), bytes, None).await,
            Err(DictationError::UnsupportedAudio)
        );
    }
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn capacity_guard_rejects_when_saturated_and_recovers() {
    let (service, provider) = service();
    let permits = service
        .capacity()
        .acquire_many(MAX_CONCURRENT_TRANSCRIPTIONS as u32)
        .await
        .unwrap();
    assert_eq!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await,
        Err(DictationError::Busy)
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    drop(permits);
    assert!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn rejects_invalid_and_long_audio_before_calling_the_provider() {
    for (duration, expected) in [
        (Ok(Duration::ZERO), DictationError::InvalidAudio),
        (
            Err(DictationError::InvalidAudio),
            DictationError::InvalidAudio,
        ),
        (
            Ok(MAX_AUDIO_DURATION + Duration::from_millis(1)),
            DictationError::TooLong,
        ),
    ] {
        let provider = Arc::new(FakeProvider::default());
        let service = DictationServiceImpl::new(
            provider.clone(),
            FakeInspector(duration),
            Arc::new(PricedNoOp),
            Arc::new(ai_billing::DisabledAiAdmissionService),
        );
        assert_eq!(
            service
                .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
                .await,
            Err(expected)
        );
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn accepts_the_exact_duration_limit() {
    let provider = Arc::new(FakeProvider::default());
    let service = DictationServiceImpl::new(
        provider.clone(),
        FakeInspector(Ok(MAX_AUDIO_DURATION)),
        Arc::new(PricedNoOp),
        Arc::new(ai_billing::DisabledAiAdmissionService),
    );
    assert!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await
            .is_ok()
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn language_hint_accepts_only_two_lowercase_letters() {
    assert_eq!("en".parse::<LanguageHint>().unwrap().as_str(), "en");
    for invalid in ["EN", "en-US", "e", "", "1a"] {
        assert_eq!(
            invalid.parse::<LanguageHint>(),
            Err(DictationError::InvalidLanguage)
        );
    }
}

#[test]
fn detects_browser_containers_and_names_upload_by_extension() {
    let webm = [
        0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01, 0x42, 0xF7, 0x81,
    ];
    let mp4 = b"\x00\x00\x00\x1cftypiso5\x00\x00\x02\x00isomiso5";
    let wav = b"RIFF\x24\x00\x00\x00WAVEfmt ";
    let mut ogg_opus = OGG_HEADER.to_vec();
    ogg_opus.resize(28, 0);
    ogg_opus.extend_from_slice(b"OpusHead\x01\x02");
    for (bytes, format) in [
        (&webm[..], AudioFormat::Webm),
        (&mp4[..], AudioFormat::Mp4),
        (&wav[..], AudioFormat::Wav),
        (OGG_HEADER, AudioFormat::Ogg),
        (&ogg_opus[..], AudioFormat::Ogg),
    ] {
        assert_eq!(AudioFormat::detect(bytes), Ok(format), "{format:?}");
    }
    assert_eq!(AudioFormat::Ogg.filename(), "dictation.ogg");
    assert_eq!(
        AudioFormat::detect(b"ID3\x03\x00\x00\x00"),
        Err(DictationError::UnsupportedAudio),
        "mp3 uploads are not produced by browser recorders"
    );
}

#[derive(Default)]
struct FakeRecorder(Mutex<Vec<ai_usage::UsageEvent>>);

impl UsageRecorder for FakeRecorder {
    fn has_price(&self, price_key: &str) -> bool {
        price_key == "whisper-1"
    }

    fn record(&self, event: ai_usage::UsageEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[tokio::test]
async fn records_provider_duration_only_for_successful_transcriptions() {
    let recorder = Arc::new(FakeRecorder::default());
    for fails in [false, true] {
        let provider = Arc::new(FakeProvider {
            fails,
            ..FakeProvider::default()
        });
        let service = DictationServiceImpl::new(
            provider,
            FakeInspector(Ok(Duration::from_secs(3))),
            recorder.clone(),
            Arc::new(ai_billing::DisabledAiAdmissionService),
        );
        let result = service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await;
        assert_eq!(result.is_err(), fails);
        assert!(
            service
                .transcribe(user(), Bytes::new(), None)
                .await
                .is_err()
        );
    }
    let events = recorder.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].user, user());
    assert_eq!(events[0].feature, AiFeature::Dictation);
    assert_eq!(events[0].model, "whisper-1");
    assert_eq!(
        events[0].amount,
        ai_usage::UsageAmount::Audio {
            duration: Duration::from_secs(2)
        }
    );
}

fn service_with(
    duration: Duration,
    limit: Duration,
) -> (
    DictationServiceImpl<Arc<FakeProvider>, FakeInspector>,
    Arc<FakeProvider>,
) {
    let provider = Arc::new(FakeProvider::default());
    (
        DictationServiceImpl::new(
            provider.clone(),
            FakeInspector(Ok(duration)),
            Arc::new(PricedNoOp),
            Arc::new(ai_billing::DisabledAiAdmissionService),
        )
        .with_daily_limit(limit),
        provider,
    )
}

#[tokio::test]
async fn refuses_audio_past_the_daily_limit_without_calling_the_provider() {
    // Four-minute recordings against a ten-minute day: two pass, the third
    // would cross the limit.
    let (service, provider) = service_with(Duration::from_secs(240), Duration::from_secs(600));
    for _ in 0..2 {
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await
            .unwrap();
    }
    assert_eq!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await,
        Err(DictationError::DailyLimitReached)
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    // Another user has their own allowance.
    let other = MacroUserIdStr::try_from("macro|other@example.com".to_owned()).unwrap();
    service
        .transcribe(other, Bytes::from_static(OGG_HEADER), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_transcription_does_not_use_the_allowance() {
    let provider = Arc::new(FakeProvider {
        fails: true,
        ..Default::default()
    });
    let service = DictationServiceImpl::new(
        provider.clone(),
        FakeInspector(Ok(Duration::from_secs(240))),
        Arc::new(PricedNoOp),
        Arc::new(ai_billing::DisabledAiAdmissionService),
    )
    .with_daily_limit(Duration::from_secs(300));
    for _ in 0..3 {
        assert_eq!(
            service
                .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
                .await,
            Err(DictationError::Provider)
        );
    }
    assert_eq!(provider.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn one_user_transcribes_one_recording_at_a_time() {
    let (service, _provider) = service();
    let key = user().as_ref().to_owned();
    service
        .per_user
        .lock()
        .unwrap()
        .in_flight
        .insert(key.clone());
    assert_eq!(
        service
            .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
            .await,
        Err(DictationError::Busy)
    );
    service.per_user.lock().unwrap().in_flight.remove(&key);
    service
        .transcribe(user(), Bytes::from_static(OGG_HEADER), None)
        .await
        .unwrap();
    assert!(service.per_user.lock().unwrap().in_flight.is_empty());
}
