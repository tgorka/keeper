//! Local-only dictation through T3 Code v0.1.17 (`GET /api/voice/status` and
//! `POST /api/voice/transcribe`, CV/AD-14, C2-REQ-19..C2-REQ-21).
//!
//! # Local-only invariant (C2-REQ-19)
//!
//! In T3 Code v0.1.17 (`apps/server/src/speech/http.ts`), local transcription
//! and cloud transcription are distinct endpoints:
//! - `POST /api/voice/transcribe` ALWAYS runs `SpeechService.transcribe` on
//!   this device's native local model and NEVER consults `CloudSpeech` or any
//!   cloud provider setting.
//! - `POST /api/voice/cloud/:provider/transcribe` runs `CloudSpeech.transcribe`.
//! - `POST /api/voice/post-process` calls a text-generation provider.
//!
//! This module hard-codes ONLY `/api/voice/status` and `/api/voice/transcribe`
//! on the owner-checked loopback server discovered for this user, checks that
//! the server advertises `voiceTranscription` in `/.well-known/t3/environment`
//! (failing closed if it cannot be known), follows no redirects, uses no proxy,
//! and never logs audio bytes or transcribed text.

use hyper::body::Bytes;
use keeper_ports::companion::{CompanionError, SpeechFault, SpeechRequest, SpeechStatus};
use serde_json::{json, Value};

use crate::credential::Credential;
use crate::{http, limits, T3Server};

/// Hard-coded local speech status path (never parameterized).
const STATUS_SEGMENTS: &[&str] = &["api", "voice", "status"];

/// Hard-coded local transcription path (never parameterized; never `/api/voice/cloud/*`).
const TRANSCRIBE_SEGMENTS: &[&str] = &["api", "voice", "transcribe"];

/// Environment capability flag proving T3 v0.1.17's local voice route exists.
const CAP_VOICE_TRANSCRIPTION: &str = "voiceTranscription";

/// Environment capability flag allowing 16-bit PCM uploads (halving payload size).
const CAP_VOICE_PCM16: &str = "voicePcm16";

/// Top bit of the 4-byte little-endian options length header marking 16-bit PCM
/// (`PCM16_FLAG` in T3 `packages/shared/src/speech.ts`).
const PCM16_FLAG: u32 = 0x8000_0000;

/// Maximum options JSON byte length T3 accepts (`SPEECH_MAX_OPTIONS_BYTES`).
const MAX_OPTIONS_BYTES: usize = 300_000;

/// Encode a `POST /api/voice/transcribe` binary body matching T3 v0.1.17's
/// `encodeSpeechPcmRequest` / `decodeSpeechPcmRequestRaw` (`packages/shared/src/speech.ts`).
///
/// Format:
/// - `[0..4]`: little-endian `u32` = `options_json.len() | (PCM16_FLAG if use_pcm16 else 0)`
/// - `[4..4+len]`: UTF-8 JSON of `SpeechTranscriptionOptions`
/// - `[4+len..]`: 16 kHz mono little-endian `i16` samples (when `use_pcm16`) or
///   widened `f32` samples (`sample / 32768.0`, matching `speechPcm16ToFloat32`).
pub(crate) fn encode_pcm_request(
    pcm16: &[u8],
    language: Option<&str>,
    use_pcm16: bool,
) -> Result<Bytes, SpeechFault> {
    if pcm16.is_empty() || !pcm16.len().is_multiple_of(2) {
        return Err(SpeechFault::InvalidAudio);
    }
    let speech_language = language
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("auto");
    let options = json!({
        "speechLanguage": speech_language,
        "speechTranslateToEnglish": false,
        "speechCustomWords": [],
        "speechRemoveFillerWords": true,
        "speechSilenceFiltering": true,
    });
    let metadata = serde_json::to_vec(&options).map_err(|_| SpeechFault::InvalidAudio)?;
    if metadata.len() > MAX_OPTIONS_BYTES {
        return Err(SpeechFault::InvalidAudio);
    }
    let metadata_len = u32::try_from(metadata.len()).map_err(|_| SpeechFault::InvalidAudio)?;
    let header = if use_pcm16 {
        metadata_len | PCM16_FLAG
    } else {
        metadata_len
    };
    let audio_len = if use_pcm16 {
        pcm16.len()
    } else {
        pcm16.len().saturating_mul(2)
    };
    let mut body = Vec::with_capacity(4 + metadata.len() + audio_len);
    body.extend_from_slice(&header.to_le_bytes());
    body.extend_from_slice(&metadata);
    if use_pcm16 {
        body.extend_from_slice(pcm16);
    } else {
        for &chunk in pcm16.as_chunks::<2>().0 {
            let sample = i16::from_le_bytes(chunk);
            let float = f32::from(sample) / 32_768.0;
            body.extend_from_slice(&float.to_le_bytes());
        }
    }
    Ok(Bytes::from(body))
}

/// Decode `EnvironmentSpeechStatus` (`packages/contracts/src/speech.ts`).
pub(crate) fn decode_status(body: &[u8]) -> Result<SpeechStatus, SpeechFault> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| SpeechFault::Companion(CompanionError::Protocol))?;
    let supported = value
        .get("supported")
        .and_then(Value::as_bool)
        .ok_or(SpeechFault::Companion(CompanionError::Protocol))?;
    if !supported {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        return Ok(SpeechStatus {
            supported: false,
            unsupported_reason: reason,
            ..SpeechStatus::default()
        });
    }
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let model_id = value
        .get("modelId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let languages = value
        .get("languages")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        });
    let supports_language_detection = value
        .get("supportsLanguageDetection")
        .and_then(Value::as_bool);
    Ok(SpeechStatus {
        supported: true,
        unsupported_reason: None,
        state,
        model,
        model_id,
        languages,
        supports_language_detection,
    })
}

/// Decode `{ "text": "..." }` from `POST /api/voice/transcribe`.
pub(crate) fn decode_transcription(body: &[u8]) -> Result<String, SpeechFault> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| SpeechFault::Companion(CompanionError::Protocol))?;
    value
        .get("text")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or(SpeechFault::Companion(CompanionError::Protocol))
}

/// Map a non-2xx HTTP answer from `/api/voice/*` into [`SpeechFault`], reading
/// T3 v0.1.17's `EnvironmentRequestInvalidError` (`httpApiStatus: 400`,
/// `{ code: "invalid_request", reason: "speech_busy" | "invalid_command" | "speech_unavailable" | "invalid_audio" }`).
fn speech_error_of(status: u16, body: &[u8]) -> SpeechFault {
    if status == 400 {
        let json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        match json.get("reason").and_then(Value::as_str) {
            Some("speech_busy") => return SpeechFault::Busy,
            Some("invalid_command") => return SpeechFault::MissingModel,
            Some("speech_unavailable") => return SpeechFault::Unsupported(None),
            Some("invalid_audio") => return SpeechFault::InvalidAudio,
            _ => {}
        }
    }
    SpeechFault::Companion(http::error_of(status, body))
}

impl T3Server {
    /// Discover the owner-checked loopback T3 server and confirm it advertises
    /// local voice transcription (`voiceTranscription`).
    async fn connected_speech(&self) -> Result<(crate::discover::Found, Credential), SpeechFault> {
        let (found, cred) = self.connected().await.map_err(SpeechFault::Companion)?;
        if !found.base.address().ip().is_loopback() {
            return Err(SpeechFault::Companion(CompanionError::NotYours));
        }
        if !found
            .facts
            .capabilities
            .iter()
            .any(|cap| cap == CAP_VOICE_TRANSCRIPTION)
        {
            return Err(SpeechFault::Unsupported(None));
        }
        Ok((found, cred))
    }

    /// Interpret an HTTP exchange result, updating credential revocation state
    /// on 401 exactly like `T3Server::read_of`.
    async fn speech_answered(
        &self,
        found: &crate::discover::Found,
        session_id: &str,
        answer: Result<http::Answer, CompanionError>,
    ) -> Result<Bytes, SpeechFault> {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                let mapped = match self
                    .answered(found, session_id, Err::<Bytes, _>(error))
                    .await
                {
                    Err(mapped) => mapped,
                    Ok(_) => CompanionError::Protocol,
                };
                return Err(SpeechFault::Companion(mapped));
            }
        };
        if (200..300).contains(&answer.status) {
            return Ok(answer.body);
        }
        let fault = speech_error_of(answer.status, &answer.body);
        if let SpeechFault::Companion(error) = fault {
            let mapped = match self
                .answered(found, session_id, Err::<Bytes, _>(error))
                .await
            {
                Err(mapped) => mapped,
                Ok(_) => CompanionError::Protocol,
            };
            return Err(SpeechFault::Companion(mapped));
        }
        Err(fault)
    }

    /// `GET /api/voice/status` on the owner-checked loopback T3 server.
    pub(crate) async fn local_speech_status(&self) -> Result<SpeechStatus, SpeechFault> {
        let (found, Credential { token, session_id }) = self.connected_speech().await?;
        let url = found.base.url(STATUS_SEGMENTS, None);
        let answer = http::get(
            &self.inner,
            &url,
            Some(&token),
            self.inner.timing.request,
            limits::SMALL_BODY,
        )
        .await;
        drop(token);
        let body = self.speech_answered(&found, &session_id, answer).await?;
        decode_status(&body)
    }

    /// `POST /api/voice/transcribe` on the owner-checked loopback T3 server.
    /// Never calls any cloud route or any non-loopback address.
    pub(crate) async fn local_transcribe(
        &self,
        request: SpeechRequest,
    ) -> Result<String, SpeechFault> {
        let (found, Credential { token, session_id }) = self.connected_speech().await?;
        let use_pcm16 = found
            .facts
            .capabilities
            .iter()
            .any(|cap| cap == CAP_VOICE_PCM16);
        let payload = encode_pcm_request(&request.pcm16, request.language.as_deref(), use_pcm16)?;
        let url = found.base.url(TRANSCRIBE_SEGMENTS, None);
        let answer = http::post_bytes(
            &self.inner,
            &url,
            Some(&token),
            "application/octet-stream",
            payload,
            self.inner.timing.transcribe,
            limits::SMALL_BODY,
        )
        .await;
        drop(token);
        let body = self.speech_answered(&found, &session_id, answer).await?;
        decode_transcription(&body)
    }
}
