//! Local dictation wire tests against a scripted T3 v0.1.17 loopback server
//! (CV/AD-14, C2-REQ-19..C2-REQ-21).
//!
//! Every fixture shape matches T3 Code v0.1.17's `packages/contracts/src/speech.ts`,
//! `packages/contracts/src/environmentHttp.ts`, `packages/shared/src/speech.ts`,
//! and `apps/server/src/speech/http.ts`.

use std::sync::{Arc, Mutex};

use keeper_ports::companion::{CompanionError, CompanionServer, SpeechFault, SpeechRequest};
use serde_json::{json, Value};

use super::connected;
use super::fake::{body, Resp, TOKEN};

/// Generate a deterministic 16 kHz mono PCM16 sine wave fixture (`duration_ms` ms at 440 Hz).
fn sine_pcm16(duration_ms: usize) -> Vec<u8> {
    let samples = (16_000 * duration_ms) / 1000;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let t = i as f32 / 16_000.0;
        let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Decode a T3 `encodeSpeechPcmRequest` body exactly as T3 v0.1.17's
/// `decodeSpeechPcmRequestRaw` (`packages/shared/src/speech.ts`) does.
fn decode_t3_request(body: &[u8]) -> (bool, Value, Vec<u8>) {
    assert!(body.len() >= 4, "missing 4-byte framing header");
    let header = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let pcm16 = (header & 0x8000_0000) != 0;
    let len = (header & !0x8000_0000) as usize;
    assert!(4 + len < body.len(), "framing length {len} exceeds body");
    let options: Value = serde_json::from_slice(&body[4..4 + len]).expect("options json");
    let audio = body[4 + len..].to_vec();
    (pcm16, options, audio)
}

/// C2-REQ-19: `transcribe_local` sends PCM16 framed identically to T3 v0.1.17's
/// `encodeSpeechPcmRequest` ONLY to loopback `POST /api/voice/transcribe`, and
/// NEVER to `/api/voice/cloud/*` or `/api/voice/post-process`.
#[tokio::test]
async fn transcribe_local_uses_only_loopback_local_route_with_t3_pcm16_framing() {
    let (scene, provider) = connected().await;
    let pcm = sine_pcm16(100);
    let expected_pcm = pcm.clone();
    scene
        .server
        .on_http(move |req| match (req.method.as_str(), req.path()) {
            ("GET", "/.well-known/t3/environment") => Resp::recorded("environment"),
            ("POST", "/api/voice/transcribe") => {
                assert_eq!(
                    req.header("authorization"),
                    Some(format!("Bearer {TOKEN}").as_str())
                );
                assert_eq!(req.header("x-t3-orchestration-protocol"), Some("2"));
                assert_eq!(req.header("content-type"), Some("application/octet-stream"));
                let (is_pcm16, options, audio) = decode_t3_request(&req.body);
                assert!(is_pcm16, "voicePcm16 capability sets top bit");
                assert_eq!(options["speechLanguage"], "pl");
                assert_eq!(options["speechTranslateToEnglish"], false);
                assert_eq!(options["speechCustomWords"], json!([]));
                assert_eq!(options["speechRemoveFillerWords"], true);
                assert_eq!(options["speechSilenceFiltering"], true);
                assert_eq!(audio, expected_pcm);
                Resp::json(200, &json!({ "text": "Cześć, sprawdź budowanie." }))
            }
            other => panic!("unexpected route called: {other:?}"),
        });

    let text = provider
        .transcribe_local(SpeechRequest {
            pcm16: pcm,
            language: Some("pl".to_owned()),
        })
        .await
        .expect("transcribed");
    assert_eq!(text, "Cześć, sprawdź budowanie.");

    // Verify no cloud route or post-process route was ever requested.
    let paths: Vec<String> = scene
        .server
        .requests()
        .into_iter()
        .map(|req| format!("{} {}", req.method, req.path()))
        .collect();
    assert!(
        paths
            .iter()
            .all(|p| !p.contains("/cloud/") && !p.contains("post-process")),
        "cloud/post-process route was called: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p == "POST /api/voice/transcribe"),
        "expected POST /api/voice/transcribe, got {paths:?}"
    );
}

/// Older server without `voicePcm16` capability: keeper widens PCM16 to Float32
/// (`sample / 32768.0`, top bit 0) exactly matching T3's `uploadablePcm`.
#[tokio::test]
async fn transcribe_local_widens_to_float32_when_voice_pcm16_capability_is_absent() {
    let (scene, provider) = connected().await;
    let mut env_body = body("environment");
    env_body["capabilities"]["voicePcm16"] = json!(false);
    let samples: [i16; 3] = [0, 16_384, -32_768];
    let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();

    scene
        .server
        .on_http(move |req| match (req.method.as_str(), req.path()) {
            ("GET", "/.well-known/t3/environment") => Resp::json(200, &env_body),
            ("POST", "/api/voice/transcribe") => {
                let (is_pcm16, options, audio) = decode_t3_request(&req.body);
                assert!(!is_pcm16, "without voicePcm16 top bit must be 0");
                assert_eq!(options["speechLanguage"], "auto");
                assert_eq!(audio.len(), samples.len() * 4);
                let floats: Vec<f32> = audio
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&b| f32::from_le_bytes(b))
                    .collect();
                assert_eq!(floats, vec![0.0, 0.5, -1.0]);
                Resp::json(200, &json!({ "text": "ok" }))
            }
            other => panic!("unexpected route called: {other:?}"),
        });

    let text = provider
        .transcribe_local(SpeechRequest {
            pcm16: pcm,
            language: None,
        })
        .await
        .expect("transcribed");
    assert_eq!(text, "ok");
}

/// C2-REQ-19: refuses if `voiceTranscription` capability cannot be confirmed,
/// and refuses HTTP redirects to any other address (no audio leaves loopback).
#[tokio::test]
async fn refuses_when_voice_capability_missing_or_server_redirects() {
    let (scene, provider) = connected().await;
    let mut env_body = body("environment");
    env_body["capabilities"]["voiceTranscription"] = json!(false);
    scene.server.on_http(move |req| match req.path() {
        "/.well-known/t3/environment" => Resp::json(200, &env_body),
        other => panic!("must not call {other} without voiceTranscription capability"),
    });

    assert_eq!(
        provider.speech_status().await,
        Err(SpeechFault::Unsupported(None))
    );
    assert_eq!(
        provider
            .transcribe_local(SpeechRequest {
                pcm16: sine_pcm16(20),
                language: None,
            })
            .await,
        Err(SpeechFault::Unsupported(None))
    );

    // Now advertise capability, but respond with a redirect to a cloud URL.
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/voice/transcribe" => Resp::redirect("https://cloud.example/transcribe"),
        other => panic!("unexpected path: {other}"),
    });
    assert_eq!(
        provider
            .transcribe_local(SpeechRequest {
                pcm16: sine_pcm16(20),
                language: None,
            })
            .await,
        Err(SpeechFault::Companion(CompanionError::NotYours))
    );
}

/// C2-REQ-21: `speech_status` decodes T3 v0.1.17 `EnvironmentSpeechStatus`
/// shapes (`ready`, `missing-model`, `transcribing`, `supported: false`), and
/// `transcribe_local` maps T3 v0.1.17 HTTP 400 `EnvironmentRequestInvalidError`
/// reasons (`speech_busy`, `invalid_command`, `speech_unavailable`, `invalid_audio`).
#[tokio::test]
async fn decodes_t3_status_and_error_fixtures() {
    let (scene, provider) = connected().await;

    // 1. English-only ready model status (Parakeet Unified EN 0.6B).
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/voice/status" => Resp::json(
            200,
            &json!({
                "supported": true,
                "state": "ready",
                "modelId": "handy-computer/parakeet-unified-en-0.6b-gguf",
                "model": "Parakeet Unified EN 0.6B",
                "size": 640_000_000,
                "supportsStreaming": true,
                "supportsTranslation": false,
                "languages": ["en"],
                "supportsLanguageDetection": false,
                "acceleration": "cpu",
                "benchmarkTier": "cpu",
                "modelUnloadTimeout": "min_15",
                "gpuDevices": []
            }),
        ),
        other => panic!("unexpected path: {other}"),
    });
    let status = provider.speech_status().await.expect("status");
    assert!(status.supported);
    assert_eq!(status.state.as_deref(), Some("ready"));
    assert_eq!(status.model.as_deref(), Some("Parakeet Unified EN 0.6B"));
    assert_eq!(status.languages, Some(vec!["en".to_owned()]));

    // 2. Unsupported platform status.
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/voice/status" => Resp::json(
            200,
            &json!({
                "supported": false,
                "reason": "voice transcription is not available on linux-riscv64"
            }),
        ),
        other => panic!("unexpected path: {other}"),
    });
    let status = provider.speech_status().await.expect("unsupported status");
    assert!(!status.supported);
    assert_eq!(
        status.unsupported_reason.as_deref(),
        Some("voice transcription is not available on linux-riscv64")
    );

    // 3. HTTP 400 error codes from `apps/server/src/speech/http.ts`.
    for (reason, expected) in [
        ("speech_busy", SpeechFault::Busy),
        ("invalid_command", SpeechFault::MissingModel),
        ("speech_unavailable", SpeechFault::Unsupported(None)),
        ("invalid_audio", SpeechFault::InvalidAudio),
    ] {
        let reason_str = reason.to_owned();
        scene.server.on_http(move |req| match req.path() {
            "/.well-known/t3/environment" => Resp::recorded("environment"),
            "/api/voice/transcribe" => Resp::json(
                400,
                &json!({
                    "code": "invalid_request",
                    "reason": reason_str,
                    "traceId": "trace-test"
                }),
            ),
            other => panic!("unexpected path: {other}"),
        });
        let got = provider
            .transcribe_local(SpeechRequest {
                pcm16: sine_pcm16(20),
                language: None,
            })
            .await;
        assert_eq!(got, Err(expected), "reason={reason}");
    }
}

/// Privacy invariant: neither audio sentinel bytes nor transcribed text ever
/// appear in tracing logs during a speech exchange.
#[tokio::test]
async fn speech_exchange_logs_no_audio_or_transcript_text() {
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

    let (scene, provider) = connected().await;
    let transcript_sentinel = "SENTINEL-TRANSCRIPT-SECRET-991";
    let audio_sentinel = b"SENTINEL-AUDIO-RAW-BYTES".to_vec();
    scene.server.on_http(move |req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/voice/transcribe" => Resp::json(200, &json!({ "text": transcript_sentinel })),
        other => panic!("unexpected path: {other}"),
    });

    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let got = provider
        .transcribe_local(SpeechRequest {
            pcm16: audio_sentinel,
            language: Some("en".to_owned()),
        })
        .await
        .expect("transcribed");
    assert_eq!(got, transcript_sentinel);

    let logs = String::from_utf8_lossy(&capture.0.lock().expect("lock")).into_owned();
    assert!(
        !logs.contains(transcript_sentinel),
        "transcript leaked into logs: {logs}"
    );
    assert!(
        !logs.contains("SENTINEL-AUDIO"),
        "audio leaked into logs: {logs}"
    );
}
