//! Local multilingual E5 inference. The profile fixes both artifacts, the
//! query/passage prefixes, and the treatment of inputs longer than one window.

use std::fs;
use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, ensure, Context, Result};
use lru::LruCache;
use ort::{logging::LogLevel, session::Session, value::Tensor};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokenizers::{
    AddedToken, DecoderWrapper, ModelWrapper, NormalizerWrapper, PostProcessorWrapper,
    PreTokenizerWrapper, Tokenizer, TokenizerBuilder,
};

mod server;
#[cfg(test)]
mod tests;
mod windows;
pub use server::{serve, serve_pool};

pub const PROFILE: &str = "kce-e5-small-384-v1";
pub const DIM: usize = 384;
const MODEL_SHA256: &str = "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665";
const TOKENIZER_SHA256: &str = "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39";
const MAX_TOKENS: usize = 512;
const OVERLAP: usize = 64;
const MAX_TEXT_BYTES: usize = 32 * 1024;
const MAX_TEXTS: usize = 8;
const CACHE_SIZE: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Query,
    Passage,
}

impl Kind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Query => "query:",
            Self::Passage => "passage:",
        }
    }
}

fn verified(dir: &Path, name: &str, size: u64, digest: &str) -> Result<Vec<u8>> {
    let path = dir.join(name);
    let meta = fs::metadata(&path)?;
    ensure!(meta.is_file() && meta.len() == size, "{name} size mismatch");
    let data = fs::read(path)?;
    ensure!(
        hex::encode(Sha256::digest(&data)) == digest,
        "{name} checksum mismatch"
    );
    Ok(data)
}

fn initialize_runtime(lib: &Path) -> Result<()> {
    // ort loads a single library for the lifetime of the process. Never let a
    // subsequent caller silently use a different runtime than it requested.
    static LOADED: Mutex<Option<PathBuf>> = Mutex::new(None);
    let path = lib.canonicalize().context("locating ONNX Runtime")?;
    let meta = path.metadata()?;
    let uid = rustix::process::geteuid().as_raw();
    ensure!(
        meta.is_file() && (meta.uid() == uid || meta.uid() == 0) && meta.mode() & 0o022 == 0,
        "unsafe ONNX Runtime library"
    );
    let mut loaded = LOADED
        .lock()
        .map_err(|_| anyhow!("ONNX Runtime initialization failed"))?;
    if let Some(current) = loaded.as_ref() {
        ensure!(current == &path, "different ONNX Runtime already loaded");
    } else {
        let env = ort::init_from(&path).context("loading ONNX Runtime")?;
        ensure!(
            env.with_telemetry(false).commit(),
            "ONNX Runtime already configured"
        );
        *loaded = Some(path);
    }
    Ok(())
}

fn session(model: &[u8]) -> ort::Result<Session> {
    Session::builder()?
        .with_execution_providers([ort::ep::CPU::default().build()])?
        .with_parallel_execution(false)?
        .with_intra_threads(3)?
        .with_inter_threads(1)?
        .with_deterministic_compute(true)?
        .with_log_level(LogLevel::Fatal)?
        .commit_from_memory(model)
}

#[derive(Deserialize)]
struct RawAddedToken {
    id: u32,
    #[serde(flatten)]
    token: AddedToken,
}

#[derive(Deserialize)]
struct RawTokenizer {
    version: String,
    #[serde(default)]
    added_tokens: Vec<RawAddedToken>,
    #[serde(default)]
    normalizer: Option<NormalizerWrapper>,
    #[serde(default)]
    pre_tokenizer: Option<PreTokenizerWrapper>,
    #[serde(default)]
    post_processor: Option<PostProcessorWrapper>,
    #[serde(default)]
    decoder: Option<DecoderWrapper>,
    model: ModelWrapper,
}

/// Deserialize a tokenizer JSON and disable its Unigram word cache in place.
/// `Tokenizer` only exposes `&ModelWrapper` after construction, so disabling
/// the cache via `get_model().clone()` would duplicate the entire 250k-token
/// Unigram trie while the first copy is still live.
fn load_tokenizer(bytes: &[u8]) -> Result<Tokenizer> {
    let mut raw: RawTokenizer =
        serde_json::from_slice(bytes).map_err(|_| anyhow!("invalid E5 tokenizer"))?;
    ensure!(raw.version == "1.0", "unsupported E5 tokenizer version");
    // Unigram otherwise retains pieces of the source text in its word cache.
    raw.model.resize_cache(0);
    let mut tokenizer: Tokenizer = TokenizerBuilder::new()
        .with_model(raw.model)
        .with_normalizer(raw.normalizer)
        .with_pre_tokenizer(raw.pre_tokenizer)
        .with_post_processor(raw.post_processor)
        .with_decoder(raw.decoder)
        .build()
        .map_err(|_| anyhow!("invalid E5 tokenizer"))?
        .into();
    tokenizer
        .with_truncation(None)
        .map_err(|_| anyhow!("invalid E5 truncation"))?;
    tokenizer.with_padding(None);
    let mut expected_ids = Vec::with_capacity(raw.added_tokens.len());
    let mut added_tokens = Vec::with_capacity(raw.added_tokens.len());
    for entry in raw.added_tokens {
        if let Some(existing) = tokenizer.token_to_id(&entry.token.content) {
            ensure!(existing == entry.id, "unexpected E5 added token id");
        }
        expected_ids.push(entry.id);
        added_tokens.push(entry.token);
    }
    if !added_tokens.is_empty() {
        tokenizer.add_tokens(&added_tokens);
        for (token, expected_id) in added_tokens.iter().zip(expected_ids) {
            ensure!(
                tokenizer.token_to_id(&token.content) == Some(expected_id),
                "unexpected E5 added token id"
            );
        }
    }
    Ok(tokenizer)
}

/// A single-owner CPU session. Only passage embeddings are memoized.
pub struct Encoder {
    tokenizer: Tokenizer,
    session: Session,
    token_types: bool,
    passages: LruCache<[u8; 32], Vec<f32>>,
}

impl Encoder {
    /// Load the two pinned artifacts and an explicitly selected, trusted local
    /// runtime. Deserialize the checked bytes directly, without model sidecars.
    pub fn load(model_dir: &Path, lib: &Path) -> Result<Self> {
        tokenizers::utils::parallelism::set_parallelism(false);
        let tokenizer = {
            let bytes = verified(model_dir, "tokenizer.json", 17_082_730, TOKENIZER_SHA256)?;
            load_tokenizer(&bytes)?
        };

        initialize_runtime(lib)?;
        let session = session(&verified(
            model_dir,
            "model.onnx",
            470_268_510,
            MODEL_SHA256,
        )?)?;
        let names: Vec<_> = session.inputs().iter().map(|i| i.name()).collect();
        let token_types = names.contains(&"token_type_ids");
        ensure!(
            names.contains(&"input_ids")
                && names.contains(&"attention_mask")
                && names.len() == 2 + usize::from(token_types)
                && session
                    .outputs()
                    .iter()
                    .any(|o| o.name() == "last_hidden_state"),
            "unexpected E5 model interface"
        );
        Ok(Self {
            tokenizer,
            session,
            token_types,
            passages: LruCache::new(NonZeroUsize::new(CACHE_SIZE).context("invalid cache size")?),
        })
    }

    pub fn query(&mut self, text: &str) -> Result<Vec<f32>> {
        self.encode_one(Kind::Query, text)
    }

    pub fn passage(&mut self, text: &str) -> Result<Vec<f32>> {
        ensure!(
            text.len() <= MAX_TEXT_BYTES,
            "passage exceeds E5 input limit"
        );
        let key: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        if let Some(vector) = self.passages.get(&key) {
            return Ok(vector.clone());
        }
        let vector = self.encode_one(Kind::Passage, text)?;
        self.passages.put(key, vector.clone());
        Ok(vector)
    }

    fn encode(&mut self, kind: Kind, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        ensure!((1..=MAX_TEXTS).contains(&texts.len()), "invalid E5 batch");
        texts
            .iter()
            .map(|text| match kind {
                Kind::Query => self.query(text),
                Kind::Passage => self.passage(text),
            })
            .collect()
    }

    fn encode_one(&mut self, kind: Kind, text: &str) -> Result<Vec<f32>> {
        ensure!(text.len() <= MAX_TEXT_BYTES, "text exceeds E5 input limit");
        let prefix = kind.prefix();
        let encoding = self
            .tokenizer
            .encode(format!("{prefix} {text}"), true)
            .map_err(|_| anyhow!("E5 tokenization failed"))?;
        let ids = encoding.get_ids();
        let mask = encoding.get_attention_mask();
        ensure!(
            !ids.is_empty() && ids.len() == mask.len(),
            "invalid E5 tokens"
        );
        let mut total = [0_f64; DIM];
        if ids.len() <= MAX_TOKENS {
            total = self.window(ids, mask)?;
        } else {
            // Split the original token IDs, preserving the whitespace boundary,
            // leading special token, prefix and trailing end-of-sequence token.
            let header = self
                .tokenizer
                .encode(prefix, true)
                .map_err(|_| anyhow!("E5 prefix tokenization failed"))?;
            let (eos, prefix_ids) = header.get_ids().split_last().context("empty E5 prefix")?;
            ensure!(
                ids.starts_with(prefix_ids) && ids.last() == Some(eos),
                "unexpected E5 prefix"
            );
            let first = prefix_ids.len();
            let last = ids.len() - 1;
            ensure!(first + 1 + OVERLAP < MAX_TOKENS, "oversized E5 prefix");
            let capacity = MAX_TOKENS - first - 1;
            let mut start = first;
            let mut previous_end = first;
            while previous_end < last {
                let end = (start + capacity).min(last);
                let slice = |values: &[u32]| {
                    [&values[..first], &values[start..end], &values[last..]].concat()
                };
                let vector = self.window(&slice(ids), &slice(mask))?;
                // Overlap supplies context. Weight only newly covered tokens.
                let weight = (end - previous_end) as f64;
                for (sum, value) in total.iter_mut().zip(vector) {
                    *sum += weight * value;
                }
                previous_end = end;
                start = end - OVERLAP;
            }
        }
        normalize(&mut total)?;
        Ok(total.into_iter().map(|v| v as f32).collect())
    }

    fn window(&mut self, ids: &[u32], mask: &[u32]) -> Result<[f64; DIM]> {
        let shape = [1, ids.len()];
        let tensor = |data: &[u32]| {
            Tensor::from_array((
                shape,
                data.iter().copied().map(i64::from).collect::<Vec<_>>(),
            ))
        };
        let mut inputs =
            ort::inputs!["input_ids" => tensor(ids)?, "attention_mask" => tensor(mask)?];
        if self.token_types {
            let zeros = Tensor::from_array((shape, vec![0_i64; ids.len()]))?;
            inputs.push(("token_type_ids".into(), zeros.into()));
        }
        let outputs = self
            .session
            .run(inputs)
            .map_err(|_| anyhow!("E5 inference failed"))?;
        let hidden = outputs
            .get("last_hidden_state")
            .context("missing E5 hidden state")?;
        let (dims, values) = hidden.try_extract_tensor::<f32>()?;
        ensure!(
            **dims == [1, ids.len() as i64, DIM as i64],
            "invalid E5 hidden shape"
        );
        pool(values, mask)
    }
}

fn pool(values: &[f32], mask: &[u32]) -> Result<[f64; DIM]> {
    let (rows, remainder) = values.as_chunks::<DIM>();
    ensure!(
        remainder.is_empty() && rows.len() == mask.len(),
        "invalid E5 hidden state"
    );
    let mut mean = [0_f64; DIM];
    let mut count = 0;
    for (token, &visible) in rows.iter().zip(mask) {
        if visible != 0 {
            count += 1;
            for (sum, value) in mean.iter_mut().zip(token) {
                *sum += f64::from(*value);
            }
        }
    }
    ensure!(count > 0, "empty E5 attention mask");
    for value in &mut mean {
        *value /= f64::from(count);
    }
    normalize(&mut mean)?;
    Ok(mean)
}

fn normalize(vector: &mut [f64; DIM]) -> Result<()> {
    let norm = vector.iter().map(|x| x * x).sum::<f64>().sqrt();
    ensure!(norm.is_finite() && norm > 0., "invalid E5 embedding");
    for v in vector {
        *v /= norm;
    }
    Ok(())
}
