//! `companion.speech_status` (`secret`) and `companion.transcribe` (`decide`,
//! CV/AD-14, CV/AD-3, C2-REQ-19..C2-REQ-21): local-only dictation through T3
//! Code on this device.
//!
//! - `companion.transcribe` is `Effect::Decide`, so it belongs to keeper's own
//!   windows alone and is `NOT_FOUND` through the CLI, MCP and Web doors.
//! - Audio length and language tag are strictly bounded before touching the
//!   companion server.
//! - Before sending audio, keeper reads `GET /api/voice/status` so a missing
//!   model, busy transcriber, unsupported device, or an English-only model when
//!   Polish (or another unsupported language) is chosen is refused with a clear
//!   sentence rather than silently producing wrong output.
//! - Neither audio bytes nor transcribed text are written to disk, a drive, or
//!   any log.

use base64::Engine as _;
use keeper_companion_api::{
    CompanionSpeechStatusVm, TranscribeInput, TranscriptTextVm, SPEECH_BUSY, SPEECH_MAX_B64_BYTES,
    SPEECH_MAX_DURATION_SECS, SPEECH_MAX_PCM16_BYTES, SPEECH_NOTHING_HEARD, SPEECH_NO_MODEL,
    SPEECH_TOO_LONG, SPEECH_UNAVAILABLE, SPEECH_UNSUPPORTED_LANGUAGE,
};
use keeper_ports::companion::{SpeechFault, SpeechRequest, SpeechStatus};

use crate::{Companion, Fault};

/// Maximum length of a language tag accepted by `companion.transcribe`
/// (matching T3 `SpeechLanguage` max 16 chars).
const LANGUAGE_MAX: usize = 16;

pub const BUSY_SENTENCE: &str =
    "T3 Code's local transcriber is busy right now — wait a moment and try again.";
pub const NO_MODEL_SENTENCE: &str =
    "No local speech model is installed in T3 Code yet — download one in T3 Code's Settings → Voice.";
pub const UNAVAILABLE_SENTENCE: &str = "T3 Code cannot run local dictation on this device.";
pub const NOTHING_HEARD_SENTENCE: &str =
    "Nothing was heard — speak a bit louder or check your microphone and try again.";
pub const TOO_LONG_SENTENCE: &str =
    "That recording is too long — dictate up to 60 seconds at a time and try again.";

/// Machine-readable reason categories for local speech refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechRefusal {
    Busy,
    NoModel,
    UnsupportedLanguage,
    Unavailable,
    NothingHeard,
    TooLong,
}

impl SpeechRefusal {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Busy => SPEECH_BUSY,
            Self::NoModel => SPEECH_NO_MODEL,
            Self::UnsupportedLanguage => SPEECH_UNSUPPORTED_LANGUAGE,
            Self::Unavailable => SPEECH_UNAVAILABLE,
            Self::NothingHeard => SPEECH_NOTHING_HEARD,
            Self::TooLong => SPEECH_TOO_LONG,
        }
    }
}

fn speech_fault(companion: &Companion, fault: SpeechFault) -> Fault {
    match fault {
        SpeechFault::Companion(error) => companion.fault(error),
        SpeechFault::Busy => Fault::Speech {
            kind: SpeechRefusal::Busy,
            sentence: BUSY_SENTENCE.to_owned(),
        },
        SpeechFault::MissingModel => Fault::Speech {
            kind: SpeechRefusal::NoModel,
            sentence: NO_MODEL_SENTENCE.to_owned(),
        },
        SpeechFault::Unsupported(_) => Fault::Speech {
            kind: SpeechRefusal::Unavailable,
            sentence: UNAVAILABLE_SENTENCE.to_owned(),
        },
        SpeechFault::InvalidAudio => Fault::Invalid {
            field: "audioPcm16B64",
            detail: "T3 Code could not read the recorded audio".to_owned(),
        },
    }
}

/// Normalize a BCP-47 / ISO-639 tag into its lowercase primary language subtag
/// (e.g. `"pl-PL"` or `"pl_PL"` -> `"pl"`).
fn primary_tag(tag: &str) -> String {
    let lower = tag.trim().to_ascii_lowercase().replace('_', "-");
    lower.split('-').next().unwrap_or_default().to_owned()
}

/// Human-readable English name for common language codes, falling back to the
/// tag itself.
fn language_name(tag: &str) -> String {
    match primary_tag(tag).as_str() {
        "en" => "English".to_owned(),
        "pl" => "Polish".to_owned(),
        "de" => "German".to_owned(),
        "fr" => "French".to_owned(),
        "es" => "Spanish".to_owned(),
        "it" => "Italian".to_owned(),
        "pt" => "Portuguese".to_owned(),
        "nl" => "Dutch".to_owned(),
        "uk" => "Ukrainian".to_owned(),
        "cs" => "Czech".to_owned(),
        "sk" => "Slovak".to_owned(),
        "sv" => "Swedish".to_owned(),
        "ja" => "Japanese".to_owned(),
        "ko" => "Korean".to_owned(),
        "zh" => "Chinese".to_owned(),
        _ => tag.trim().to_owned(),
    }
}

fn check_language(raw: Option<&str>) -> Result<Option<String>, Fault> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    if trimmed.len() < 2
        || trimmed.len() > LANGUAGE_MAX
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(Fault::Invalid {
            field: "language",
            detail: "must be a valid language tag such as \"en\" or \"pl\"".to_owned(),
        });
    }
    Ok(Some(trimmed.to_owned()))
}

fn language_supported(advertised: &[String], requested: &str) -> bool {
    let wanted_full = requested.to_ascii_lowercase().replace('_', "-");
    let wanted_primary = primary_tag(requested);
    advertised.iter().any(|entry| {
        let entry_full = entry.trim().to_ascii_lowercase().replace('_', "-");
        entry_full == wanted_full || primary_tag(&entry_full) == wanted_primary
    })
}

fn is_english_only(advertised: &[String]) -> bool {
    !advertised.is_empty() && advertised.iter().all(|entry| primary_tag(entry) == "en")
}

fn unsupported_language_sentence(
    companion: &Companion,
    status: &SpeechStatus,
    requested: &str,
) -> String {
    let chosen = language_name(requested);
    let model_label = status
        .model
        .as_deref()
        .map(|m| companion.clean(m))
        .filter(|m| !m.trim().is_empty());
    let Some(languages) = status.languages.as_deref().filter(|list| !list.is_empty()) else {
        return format!(
            "keeper cannot tell which languages T3 Code's active local model supports, so it cannot dictate in {chosen} — check T3 Code's Settings → Voice."
        );
    };
    if is_english_only(languages) {
        match model_label {
            Some(model) => format!(
                "T3 Code's active local model ({model}) supports English only, not {chosen} — choose a multilingual model in T3 Code's Settings → Voice."
            ),
            None => format!(
                "T3 Code's active local model supports English only, not {chosen} — choose a multilingual model in T3 Code's Settings → Voice."
            ),
        }
    } else {
        match model_label {
            Some(model) => format!(
                "T3 Code's active local model ({model}) does not support {chosen} — choose a model for {chosen} in T3 Code's Settings → Voice."
            ),
            None => format!(
                "T3 Code's active local model does not support {chosen} — choose a model for {chosen} in T3 Code's Settings → Voice."
            ),
        }
    }
}

fn status_vm(companion: &Companion, status: &SpeechStatus) -> CompanionSpeechStatusVm {
    let model = status.model.as_deref().map(|m| companion.clean(m));
    let languages = status.languages.clone().unwrap_or_default();
    if !status.supported {
        return CompanionSpeechStatusVm {
            ready: false,
            model,
            languages,
            max_duration_secs: SPEECH_MAX_DURATION_SECS,
            reason: Some(SPEECH_UNAVAILABLE.to_owned()),
            sentence: Some(UNAVAILABLE_SENTENCE.to_owned()),
        };
    }
    match status.state.as_deref() {
        Some("ready") => CompanionSpeechStatusVm {
            ready: true,
            model,
            languages,
            max_duration_secs: SPEECH_MAX_DURATION_SECS,
            reason: None,
            sentence: None,
        },
        Some("missing-model") => CompanionSpeechStatusVm {
            ready: false,
            model,
            languages,
            max_duration_secs: SPEECH_MAX_DURATION_SECS,
            reason: Some(SPEECH_NO_MODEL.to_owned()),
            sentence: Some(NO_MODEL_SENTENCE.to_owned()),
        },
        Some("transcribing") => CompanionSpeechStatusVm {
            ready: false,
            model,
            languages,
            max_duration_secs: SPEECH_MAX_DURATION_SECS,
            reason: Some(SPEECH_BUSY.to_owned()),
            sentence: Some(BUSY_SENTENCE.to_owned()),
        },
        _ => CompanionSpeechStatusVm {
            ready: false,
            model,
            languages,
            max_duration_secs: SPEECH_MAX_DURATION_SECS,
            reason: Some(SPEECH_UNAVAILABLE.to_owned()),
            sentence: Some(UNAVAILABLE_SENTENCE.to_owned()),
        },
    }
}

async fn read_status(companion: &Companion) -> Result<SpeechStatus, Fault> {
    let server = companion.server().map_err(Fault::Unavailable)?;
    let result = companion
        .until_off(server.speech_status())
        .await
        .map_err(Fault::Unavailable)?;
    result.map_err(|err| speech_fault(companion, err))
}

/// `companion.speech_status` (`secret`): report whether T3's local transcriber
/// on this device is ready for dictation.
pub async fn speech_status(companion: &Companion) -> Result<CompanionSpeechStatusVm, Fault> {
    let status = read_status(companion).await?;
    Ok(status_vm(companion, &status))
}

/// `companion.transcribe` (`decide`): validate bounded 16 kHz mono PCM16 audio,
/// check local model readiness and language compatibility on this device's T3,
/// and transcribe through T3's local route alone.
pub async fn transcribe(
    companion: &Companion,
    input: TranscribeInput,
) -> Result<TranscriptTextVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let language = check_language(input.language.as_deref())?;
    let raw_b64 = input.audio_pcm16_b64.trim();
    if raw_b64.is_empty() {
        return Err(Fault::Speech {
            kind: SpeechRefusal::NothingHeard,
            sentence: NOTHING_HEARD_SENTENCE.to_owned(),
        });
    }
    if raw_b64.len() > SPEECH_MAX_B64_BYTES {
        return Err(Fault::Speech {
            kind: SpeechRefusal::TooLong,
            sentence: TOO_LONG_SENTENCE.to_owned(),
        });
    }
    let pcm16 = base64::engine::general_purpose::STANDARD
        .decode(raw_b64)
        .map_err(|_| Fault::Invalid {
            field: "audioPcm16B64",
            detail: "must be valid base64-encoded 16-bit PCM audio".to_owned(),
        })?;
    if pcm16.is_empty() {
        return Err(Fault::Speech {
            kind: SpeechRefusal::NothingHeard,
            sentence: NOTHING_HEARD_SENTENCE.to_owned(),
        });
    }
    if !pcm16.len().is_multiple_of(2) {
        return Err(Fault::Invalid {
            field: "audioPcm16B64",
            detail: "audio must be 16-bit PCM (even byte length)".to_owned(),
        });
    }
    if pcm16.len() > SPEECH_MAX_PCM16_BYTES {
        return Err(Fault::Speech {
            kind: SpeechRefusal::TooLong,
            sentence: TOO_LONG_SENTENCE.to_owned(),
        });
    }

    // Pre-flight local status: catches missing model, busy server, unsupported
    // device, and language mismatch (e.g. English-only model with Polish chosen)
    // before uploading audio.
    let status = read_status(companion).await?;
    if !status.supported {
        return Err(Fault::Speech {
            kind: SpeechRefusal::Unavailable,
            sentence: UNAVAILABLE_SENTENCE.to_owned(),
        });
    }
    match status.state.as_deref() {
        Some("missing-model") => {
            return Err(Fault::Speech {
                kind: SpeechRefusal::NoModel,
                sentence: NO_MODEL_SENTENCE.to_owned(),
            });
        }
        Some("transcribing") => {
            return Err(Fault::Speech {
                kind: SpeechRefusal::Busy,
                sentence: BUSY_SENTENCE.to_owned(),
            });
        }
        Some("ready") => {}
        _ => {
            return Err(Fault::Speech {
                kind: SpeechRefusal::Unavailable,
                sentence: UNAVAILABLE_SENTENCE.to_owned(),
            });
        }
    }
    if let Some(requested) = language.as_deref() {
        let supported = status
            .languages
            .as_deref()
            .is_some_and(|langs| !langs.is_empty() && language_supported(langs, requested));
        if !supported {
            return Err(Fault::Speech {
                kind: SpeechRefusal::UnsupportedLanguage,
                sentence: unsupported_language_sentence(companion, &status, requested),
            });
        }
    }

    let server = companion.server().map_err(Fault::Unavailable)?;
    let request = SpeechRequest {
        pcm16,
        language: language.map(|lang| primary_tag(&lang)),
    };
    let text = companion
        .until_off(server.transcribe_local(request))
        .await
        .map_err(Fault::Unavailable)?
        .map_err(|err| speech_fault(companion, err))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Fault::Speech {
            kind: SpeechRefusal::NothingHeard,
            sentence: NOTHING_HEARD_SENTENCE.to_owned(),
        });
    }
    Ok(TranscriptTextVm {
        text: trimmed.to_owned(),
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::{Arc, Mutex};

    use keeper_companion_api::{CompanionReason, SPEECH_MAX_PCM16_BYTES};
    use keeper_ports::companion::{CompanionError, SpeechFault, SpeechStatus};
    use keeper_testkit::companion::{
        Command, FakeClock, FakeCompanionServer, FakeSwitch, FixedDrives, MemoryHistory, Script,
    };

    use super::*;
    use crate::bench::Planted;
    use crate::Lent;

    fn companion_with(server: FakeCompanionServer, on: bool) -> Arc<Companion> {
        Companion::new(Lent {
            server: Some(Arc::new(server)),
            switch: Arc::new(FakeSwitch::new(on)),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(FakeClock::at(1_700_000_000_000)),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::new(FixedDrives::default()),
        })
    }

    fn b64_pcm16(samples: usize) -> String {
        let mut bytes = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let sample = ((i % 32) as i16) * 200;
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[tokio::test]
    async fn transcribes_polish_with_multilingual_model_and_writes_no_logs_or_history() {
        #[derive(Clone, Default)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("lock").extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let transcript_sentinel = "SENTINEL-POLISH-ZAŻÓŁĆ";
        let server = FakeCompanionServer::new(Script {
            speech_result: Ok(format!("  {transcript_sentinel}  ")),
            ..Script::connected()
        });
        let companion = companion_with(server.clone(), true);

        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let audio = b64_pcm16(320);
        let answer = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: audio.clone(),
                language: Some("pl-PL".to_owned()),
            },
        )
        .await
        .expect("transcribed");
        assert_eq!(answer.text, transcript_sentinel);
        assert_eq!(
            server.commands(),
            vec![Command::Transcribe {
                pcm16_len: 640,
                language: Some("pl".to_owned()),
            }]
        );
        let logs = String::from_utf8_lossy(&capture.0.lock().expect("lock")).into_owned();
        assert!(
            !logs.contains(transcript_sentinel),
            "transcript leaked: {logs}"
        );
        assert!(!logs.contains(&audio), "audio leaked: {logs}");
    }

    /// C2-REQ-21: English-only model with Polish chosen refuses with a clear
    /// sentence and does not send the audio.
    #[tokio::test]
    async fn refuses_english_only_model_when_polish_is_chosen() {
        let server = FakeCompanionServer::new(Script {
            speech_status: Ok(SpeechStatus {
                supported: true,
                unsupported_reason: None,
                state: Some("ready".to_owned()),
                model: Some("Parakeet Unified EN 0.6B".to_owned()),
                model_id: Some("handy-computer/parakeet-unified-en-0.6b-gguf".to_owned()),
                languages: Some(vec!["en".to_owned()]),
                supports_language_detection: Some(false),
            }),
            ..Script::connected()
        });
        let companion = companion_with(server.clone(), true);

        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: Some("pl".to_owned()),
            },
        )
        .await
        .expect_err("must refuse Polish on English-only model");
        match err {
            Fault::Speech { kind, sentence } => {
                assert_eq!(kind, SpeechRefusal::UnsupportedLanguage);
                assert!(sentence.contains("English only"), "{sentence}");
                assert!(sentence.contains("Polish"), "{sentence}");
                assert!(sentence.contains("Settings → Voice"), "{sentence}");
            }
            other => panic!("unexpected fault: {other:?}"),
        }
        assert!(
            server.commands().is_empty(),
            "audio must not be sent when model cannot run chosen language"
        );
    }

    /// Refuses when the model's supported languages cannot be known and a
    /// specific language was chosen.
    #[tokio::test]
    async fn refuses_when_model_languages_unknown_and_polish_chosen() {
        let server = FakeCompanionServer::new(Script {
            speech_status: Ok(SpeechStatus {
                supported: true,
                unsupported_reason: None,
                state: Some("ready".to_owned()),
                model: Some("Unknown".to_owned()),
                model_id: None,
                languages: None,
                supports_language_detection: None,
            }),
            ..Script::connected()
        });
        let companion = companion_with(server.clone(), true);

        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: Some("pl".to_owned()),
            },
        )
        .await
        .expect_err("must refuse unknown languages");
        assert!(matches!(
            err,
            Fault::Speech {
                kind: SpeechRefusal::UnsupportedLanguage,
                ..
            }
        ));
        assert!(server.commands().is_empty());
    }

    /// C2-REQ-21: missing model, busy server, nothing heard, too long, and
    /// T3 not running / not connected each produce their own clear refusal.
    #[tokio::test]
    async fn distinct_sentences_for_missing_model_busy_nothing_heard_too_long_and_disconnected() {
        // 1. Missing model (pre-flight status)
        let server = FakeCompanionServer::new(Script {
            speech_status: Ok(SpeechStatus {
                supported: true,
                unsupported_reason: None,
                state: Some("missing-model".to_owned()),
                model: Some("Parakeet".to_owned()),
                model_id: None,
                languages: Some(vec!["en".to_owned()]),
                supports_language_detection: Some(false),
            }),
            ..Script::connected()
        });
        let companion = companion_with(server.clone(), true);
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: None,
            },
        )
        .await
        .expect_err("missing model");
        assert_eq!(
            err,
            Fault::Speech {
                kind: SpeechRefusal::NoModel,
                sentence: NO_MODEL_SENTENCE.to_owned(),
            }
        );
        assert!(server.commands().is_empty());

        // 2. Busy server (both pre-flight and transcribe response)
        server.script(|s| {
            s.speech_status = Ok(SpeechStatus {
                supported: true,
                unsupported_reason: None,
                state: Some("ready".to_owned()),
                model: Some("Whisper".to_owned()),
                model_id: None,
                languages: Some(vec!["en".to_owned(), "pl".to_owned()]),
                supports_language_detection: Some(true),
            });
            s.speech_result = Err(SpeechFault::Busy);
        });
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: None,
            },
        )
        .await
        .expect_err("busy");
        assert_eq!(
            err,
            Fault::Speech {
                kind: SpeechRefusal::Busy,
                sentence: BUSY_SENTENCE.to_owned(),
            }
        );

        // 3. Nothing heard (empty transcript returned)
        server.script(|s| s.speech_result = Ok("   ".to_owned()));
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: None,
            },
        )
        .await
        .expect_err("nothing heard");
        assert_eq!(
            err,
            Fault::Speech {
                kind: SpeechRefusal::NothingHeard,
                sentence: NOTHING_HEARD_SENTENCE.to_owned(),
            }
        );

        // 4. Too long (over 60 seconds -> refused before calling server)
        let before = server.calls().len();
        let oversized =
            base64::engine::general_purpose::STANDARD.encode(vec![0u8; SPEECH_MAX_PCM16_BYTES + 2]);
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: oversized,
                language: None,
            },
        )
        .await
        .expect_err("too long");
        assert_eq!(
            err,
            Fault::Speech {
                kind: SpeechRefusal::TooLong,
                sentence: TOO_LONG_SENTENCE.to_owned(),
            }
        );
        assert_eq!(
            server.calls().len(),
            before,
            "oversized audio never hits server"
        );

        // 5. T3 not running / not connected
        server
            .script(|s| s.speech_status = Err(SpeechFault::Companion(CompanionError::NotRunning)));
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: None,
            },
        )
        .await
        .expect_err("not running");
        assert_eq!(err, Fault::Unavailable(CompanionReason::NotRunning));

        server.script(|s| {
            s.speech_status = Err(SpeechFault::Companion(CompanionError::NotConnected));
        });
        let err = transcribe(
            &companion,
            TranscribeInput {
                audio_pcm16_b64: b64_pcm16(160),
                language: None,
            },
        )
        .await
        .expect_err("not connected");
        assert_eq!(err, Fault::Unavailable(CompanionReason::NotConnected));
    }

    #[tokio::test]
    async fn rejects_odd_byte_length_and_invalid_language_tag() {
        let server = FakeCompanionServer::new(Script::connected());
        let companion = companion_with(server.clone(), true);

        let odd = base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3]);
        assert!(matches!(
            transcribe(
                &companion,
                TranscribeInput {
                    audio_pcm16_b64: odd,
                    language: None,
                },
            )
            .await,
            Err(Fault::Invalid {
                field: "audioPcm16B64",
                ..
            })
        ));

        assert!(matches!(
            transcribe(
                &companion,
                TranscribeInput {
                    audio_pcm16_b64: b64_pcm16(160),
                    language: Some("en; DROP TABLE".to_owned()),
                },
            )
            .await,
            Err(Fault::Invalid {
                field: "language",
                ..
            })
        ));
        assert!(server.calls().is_empty());
    }
}
