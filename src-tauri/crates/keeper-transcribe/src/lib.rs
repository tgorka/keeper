//! The engine of a computer without a window (D-117): what the Mac's on-device
//! engine answers through [`keeper_recordings::transcription::SpeechEngine`],
//! from ONNX models on the processor.
//!
//! - [`decode`]: a media file's audio tracks as 16 kHz mono;
//! - [`features`]: the two log-mel front ends the models were trained behind;
//! - [`vad`]: where in a track somebody is talking;
//! - [`speech`]: Parakeet TDT, words with their times and how sure they are;
//! - [`speakers`]: who spoke when, and a vector for each voice;
//! - [`honest`]: what is taken back before it is written;
//! - [`models`]: which files the models are, checked before they are opened.
//!
//! It opens no socket, asks for no token and writes only where its caller says.

pub mod decode;
pub mod engine;
pub mod features;
pub mod honest;
pub mod models;
pub mod speakers;
pub mod speech;
pub mod vad;

pub use engine::OnnxEngine;

/// The rate every model here hears at.
pub const RATE: usize = 16_000;
