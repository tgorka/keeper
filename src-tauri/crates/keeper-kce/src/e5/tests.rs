use super::*;

#[test]
fn artifacts_require_both_size_and_sha256() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("example");
    let digest = hex::encode(Sha256::digest(b"abc"));
    fs::write(&path, b"abc")?;
    assert_eq!(verified(dir.path(), "example", 3, &digest)?, b"abc");
    assert!(verified(dir.path(), "example", 2, &digest).is_err());
    fs::write(&path, b"abd")?;
    assert!(verified(dir.path(), "example", 3, &digest).is_err());
    Ok(())
}

#[test]
fn pooling_ignores_masked_tokens_and_normalizes() -> Result<()> {
    let mut hidden = vec![0.; DIM * 3];
    hidden[0] = 3.;
    hidden[DIM] = f32::NAN;
    hidden[2 * DIM + 1] = 4.;
    let vector = pool(&hidden, &[1, 0, 1])?;
    assert_eq!(&vector[..2], &[0.6, 0.8]);
    assert!(vector[2..].iter().all(|&v| v == 0.));
    assert!(pool(&hidden, &[1, 1, 1]).is_err());
    assert!(pool(&hidden, &[0, 0, 0]).is_err());
    assert!(pool(&hidden, &[1]).is_err());
    assert!(pool(&[0.; DIM], &[1]).is_err());
    Ok(())
}

#[test]
#[ignore = "requires KCE_E5_MODEL_DIR and KCE_E5_LIB pointing at local E5 assets"]
fn pinned_model_matches_reference_and_preserves_tails() -> Result<()> {
    let dir = std::env::var_os("KCE_E5_MODEL_DIR").context("missing model directory")?;
    let lib = std::env::var_os("KCE_E5_LIB").context("missing runtime library")?;
    let mut encoder = Encoder::load(Path::new(&dir), Path::new(&lib))?;
    // Each word is exactly one token. The tokenizer assigns the separator
    // to the following word. No model prefix or special token uses a slot.
    let words = |n| vec!["water"; n].join(" ");
    assert!(encoder.windows("")?.is_empty());
    assert_eq!(encoder.windows(&words(416))?, [[0, 2495]]);
    assert_eq!(encoder.windows(&words(417))?, [[0, 2495], [2111, 2501]]);
    assert_eq!(
        encoder.windows(&words(1120))?,
        [[0, 2495], [2111, 4607], [4223, 6719]]
    );
    for text in [
        "🌙".repeat(16_384),
        " ".repeat(65_536),
        "水 a\n".repeat(3000),
    ] {
        super::windows::check_coverage(&text, &encoder.windows(&text)?);
    }
    assert!(encoder.windows(&"a".repeat(65_537)).is_err());
    let question = "How do stars form?";
    let query = encoder.query(question)?;
    assert_eq!(encoder.query(question)?, query);
    assert!(encoder.passages.is_empty());
    let common = "water ".repeat(540);
    let texts = [
        question.to_owned(),
        format!("{common}science"),
        format!("{common}music"),
        format!("{}ice", "星 ".repeat(1200)),
    ];
    let passages = encoder.encode(Kind::Passage, &texts)?;
    assert_ne!(passages[1], passages[2]);
    assert_eq!(encoder.passage(question)?, passages[0]);
    assert_eq!(encoder.passages.len(), texts.len());
    assert_eq!(encoder.query(question)?, query);

    // Coordinates from the reference CPU encoder. Allow small differences
    // across runtime versions and instruction sets.
    for (vector, expected) in [
        (&query, [0.06638828, -0.00164477]),
        (&passages[0], [0.06628007, 0.01475386]),
        (&passages[1], [0.0430951, 0.00834047]),
        (&passages[2], [0.04453707, 0.00821443]),
        (&passages[3], [0.05082237, 0.00080578]),
    ] {
        assert_eq!(vector.len(), DIM);
        let norm = vector
            .iter()
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!((norm - 1.).abs() < 1e-6);
        assert!(vector
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-5));
    }

    let prompts = ["Wie entstehen Sterne?", "¿Cómo se hornea el pan?"];
    let stars = encoder.passage("Stars form when clouds of gas collapse under gravity.")?;
    let bread = encoder.passage("Bread dough is baked in a hot oven.")?;
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    let a = encoder.query(prompts[0])?;
    let b = encoder.query(prompts[1])?;
    assert!(dot(&a, &stars) > dot(&a, &bread));
    assert!(dot(&b, &bread) > dot(&b, &stars));
    let too_long = "é".repeat(MAX_TEXT_BYTES / 2 + 1);
    assert!(encoder.query(&too_long).is_err());
    assert!(encoder.passage(&too_long).is_err());
    Ok(())
}

/// Reference loader matching the previous `Tokenizer::from_bytes` + clone path.
fn reference_tokenizer(bytes: &[u8]) -> Result<Tokenizer> {
    let mut tokenizer = Tokenizer::from_bytes(bytes).map_err(|_| anyhow!("invalid tokenizer"))?;
    tokenizer
        .with_truncation(None)
        .map_err(|_| anyhow!("invalid truncation"))?;
    tokenizer.with_padding(None);
    let mut model = tokenizer.get_model().clone();
    model.resize_cache(0);
    tokenizer.with_model(model);
    Ok(tokenizer)
}

fn synthetic_unigram_tokenizer_json() -> serde_json::Value {
    serde_json::json!({
        "version": "1.0",
        "truncation": {
            "direction": "Right",
            "max_length": 4,
            "strategy": "LongestFirst",
            "stride": 0
        },
        "padding": {
            "strategy": { "Fixed": 8 },
            "direction": "Right",
            "pad_to_multiple_of": null,
            "pad_id": 1,
            "pad_type_id": 0,
            "pad_token": "<pad>"
        },
        "added_tokens": [
            { "id": 0, "content": "<s>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true },
            { "id": 1, "content": "<pad>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true },
            { "id": 2, "content": "</s>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true },
            { "id": 3, "content": "<unk>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true },
            { "id": 15, "content": "<mask>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true },
            { "id": 16, "content": "[EXTRA]", "single_word": false, "lstrip": false, "rstrip": false, "normalized": true, "special": false },
            { "id": 17, "content": "[A  B]", "single_word": false, "lstrip": false, "rstrip": false, "normalized": true, "special": false }
        ],
        "normalizer": {
            "type": "Sequence",
            "normalizers": [
                { "type": "Replace", "pattern": { "Regex": " {2,}" }, "content": " " }
            ]
        },
        "pre_tokenizer": {
            "type": "Metaspace",
            "replacement": "▁",
            "add_prefix_space": true
        },
        "post_processor": {
            "type": "TemplateProcessing",
            "single": [
                { "SpecialToken": { "id": "<s>", "type_id": 0 } },
                { "Sequence": { "id": "A", "type_id": 0 } },
                { "SpecialToken": { "id": "</s>", "type_id": 0 } }
            ],
            "pair": [
                { "SpecialToken": { "id": "<s>", "type_id": 0 } },
                { "Sequence": { "id": "A", "type_id": 0 } },
                { "SpecialToken": { "id": "</s>", "type_id": 0 } },
                { "SpecialToken": { "id": "</s>", "type_id": 0 } },
                { "Sequence": { "id": "B", "type_id": 0 } },
                { "SpecialToken": { "id": "</s>", "type_id": 0 } }
            ],
            "special_tokens": {
                "<s>": { "id": "<s>", "ids": [0], "tokens": ["<s>"] },
                "</s>": { "id": "</s>", "ids": [2], "tokens": ["</s>"] }
            }
        },
        "decoder": {
            "type": "Metaspace",
            "replacement": "▁",
            "add_prefix_space": true
        },
        "model": {
            "type": "Unigram",
            "unk_id": 3,
            "vocab": [
                ["<s>", 0.0],
                ["<pad>", 0.0],
                ["</s>", 0.0],
                ["<unk>", 0.0],
                ["▁", -1.0],
                ["▁hello", -0.5],
                ["▁world", -0.5],
                ["▁za", -1.5],
                ["żółć", -1.2],
                ["星", -1.1],
                ["🌙", -1.3],
                ["a", -2.0],
                ["b", -2.0],
                ["ab", -0.8],
                ["▁query:", -0.4],
                ["<mask>", 0.0]
            ]
        }
    })
}

fn assert_same_encoding(lhs: &Tokenizer, rhs: &Tokenizer, input: &str, add_special_tokens: bool) {
    let a = lhs
        .encode(input, add_special_tokens)
        .expect("zero-clone encode");
    let b = rhs
        .encode(input, add_special_tokens)
        .expect("reference encode");
    assert_eq!(a.get_ids(), b.get_ids(), "ids differ for {input:?}");
    assert_eq!(
        a.get_attention_mask(),
        b.get_attention_mask(),
        "attention_mask differs for {input:?}"
    );
    assert_eq!(
        a.get_tokens(),
        b.get_tokens(),
        "tokens differ for {input:?}"
    );
    assert_eq!(
        a.get_offsets(),
        b.get_offsets(),
        "offsets differ for {input:?}"
    );
    assert_eq!(
        a.get_special_tokens_mask(),
        b.get_special_tokens_mask(),
        "special_tokens_mask differs for {input:?}"
    );
    assert_eq!(
        a.get_type_ids(),
        b.get_type_ids(),
        "type_ids differ for {input:?}"
    );
}

#[test]
fn zero_clone_tokenizer_matches_from_bytes_and_rejects_bad_manifests() -> Result<()> {
    let manifest = synthetic_unigram_tokenizer_json();
    let bytes = serde_json::to_vec(&manifest)?;
    let ours = load_tokenizer(&bytes)?;
    let reference = reference_tokenizer(&bytes)?;

    assert!(ours.get_truncation().is_none(), "truncation cleared");
    assert!(ours.get_padding().is_none(), "padding cleared");

    for (token, expected_id) in [
        ("<s>", 0_u32),
        ("<pad>", 1),
        ("</s>", 2),
        ("<unk>", 3),
        ("<mask>", 15),
        ("[EXTRA]", 16),
        ("[A  B]", 17),
    ] {
        assert_eq!(ours.token_to_id(token), Some(expected_id));
        assert_eq!(ours.token_to_id(token), reference.token_to_id(token));
        assert_eq!(
            ours.id_to_token(expected_id),
            reference.id_to_token(expected_id)
        );
    }

    for sample in [
        "query: hello   world",
        "passage: zażółć   星 🌙 abab",
        "<s> hello <mask> [EXTRA] [A  B] [A   B] </s>",
        "hello world hello world hello world hello world",
        "",
    ] {
        assert_same_encoding(&ours, &reference, sample, true);
        assert_same_encoding(&ours, &reference, sample, false);
    }

    assert!(load_tokenizer(b"{not json").is_err());

    let mut bad_version = manifest.clone();
    bad_version["version"] = serde_json::json!("2.0");
    assert!(load_tokenizer(&serde_json::to_vec(&bad_version)?).is_err());

    let mut bad_id = manifest;
    bad_id["added_tokens"][0]["id"] = serde_json::json!(999);
    assert!(load_tokenizer(&serde_json::to_vec(&bad_id)?).is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
fn proc_status_bytes(key: &str) -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn process_rss_anon_bytes() -> Option<u64> {
    proc_status_bytes("RssAnon:")
}

#[cfg(target_os = "linux")]
fn process_vm_hwm_bytes() -> Option<u64> {
    proc_status_bytes("VmHWM:")
}

/// Reset the process high-water mark so subsequent `VmHWM:` readings cover
/// only the next phase (Linux `proc(5)` `clear_refs` mode 5).
#[cfg(target_os = "linux")]
fn forget_peak() -> Result<()> {
    fs::write("/proc/self/clear_refs", "5").context("resetting VmHWM via /proc/self/clear_refs")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn process_rss_anon_bytes() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let kb: u64 = std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()?;
    Some(kb * 1024)
}

/// Proves the privacy invariant that `load_tokenizer` truly disables Unigram's
/// internal word cache (`capacity = 0`) so encoded source-text pieces are never
/// retained in memory. A negative control with default `Tokenizer::from_bytes`
/// proves the measurement catches an enabled cache.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn unigram_word_cache_stays_disabled_after_zero_clone_load() -> Result<()> {
    let manifest = serde_json::json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": [],
        "normalizer": null,
        "pre_tokenizer": null,
        "post_processor": null,
        "decoder": null,
        "model": {
            "type": "Unigram",
            "unk_id": 0,
            "vocab": [
                ["<unk>", 0.0],
                ["a", -1.0],
                ["b", -1.0]
            ]
        }
    });
    let bytes = serde_json::to_vec(&manifest)?;

    // Provably injective for 0..65_536: the first 16 bytes carry `i`'s bits
    // directly, followed by 224 mixed bytes (total 240 < MAX_LENGTH = 256).
    // Each input splits into 240 one-byte String pieces (~10-14 KiB per entry).
    let make_input = |i: usize| -> String {
        let mut s = String::with_capacity(240);
        for bit in 0..16 {
            s.push(if (i >> bit) & 1 == 0 { 'a' } else { 'b' });
        }
        let mut state = (i as u64)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        for _ in 16..240 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            s.push(if (state >> 63) == 0 { 'a' } else { 'b' });
        }
        s
    };

    const SAMPLES: usize = 3_500;
    const MIB: u64 = 1024 * 1024;

    // Positive check: our zero-clone loader keeps cache capacity at 0.
    let disabled = load_tokenizer(&bytes)?;
    for i in 0..16 {
        let _ = disabled
            .encode(make_input(10_000 + i), false)
            .map_err(|_| anyhow!("warmup encode failed"))?;
    }
    let before_disabled = process_rss_anon_bytes().context("rss before disabled")?;
    for i in 0..SAMPLES {
        let _ = disabled
            .encode(make_input(i), false)
            .map_err(|_| anyhow!("disabled encode failed"))?;
    }
    let after_disabled = process_rss_anon_bytes().context("rss after disabled")?;
    let disabled_growth = after_disabled.saturating_sub(before_disabled);
    assert!(
        disabled_growth < 12 * MIB,
        "Unigram word cache retained memory despite resize_cache(0): grew by {} MiB",
        disabled_growth / MIB
    );
    drop(disabled);

    // Negative control: raw Tokenizer::from_bytes keeps default cache (10,000),
    // proving the same 3,500 distinct inputs retain > 20 MiB when cache is on.
    let cached = Tokenizer::from_bytes(&bytes).map_err(|_| anyhow!("cached load failed"))?;
    let before_cached = process_rss_anon_bytes().context("rss before cached")?;
    for i in 0..SAMPLES {
        let _ = cached
            .encode(make_input(i), false)
            .map_err(|_| anyhow!("cached encode failed"))?;
    }
    let after_cached = process_rss_anon_bytes().context("rss after cached")?;
    let cached_growth = after_cached.saturating_sub(before_cached);
    std::hint::black_box(&cached);
    assert!(
        cached_growth > 20 * MIB,
        "negative control did not observe Unigram cache retention: grew by only {} MiB",
        cached_growth / MIB
    );
    Ok(())
}

#[test]
#[ignore = "requires KCE_E5_MODEL_DIR and KCE_E5_LIB pointing at local E5 assets"]
fn pinned_zero_clone_tokenizer_and_vectors_are_bit_identical() -> Result<()> {
    let dir = std::env::var_os("KCE_E5_MODEL_DIR").context("missing model directory")?;
    let lib = std::env::var_os("KCE_E5_LIB").context("missing runtime library")?;
    let dir = Path::new(&dir);
    let lib = Path::new(&lib);

    tokenizers::utils::parallelism::set_parallelism(false);
    let tok_bytes = verified(dir, "tokenizer.json", 17_082_730, TOKENIZER_SHA256)?;
    let ours = load_tokenizer(&tok_bytes)?;
    let reference = reference_tokenizer(&tok_bytes)?;
    drop(tok_bytes);

    let long_passage = format!("passage: {} science", "water ".repeat(540));
    let samples = [
        "query: How do stars form?",
        "query: Wie entstehen Sterne?",
        "query: ¿Cómo se hornea el pan?",
        "passage: Zażółć gęślą jaźń — notatki i wyszukiwanie.",
        "passage: 星と音楽と🌙  multiple   spaces",
        "passage: <s> special <mask> tokens </s>",
        long_passage.as_str(),
    ];
    for sample in samples {
        assert_same_encoding(&ours, &reference, sample, true);
        assert_same_encoding(&ours, &reference, sample, false);
    }
    drop(ours);

    let queries = ["How do stars form?", "Zażółć gęślą jaźń", "星と音楽"];
    let long_input = format!("{}science", "water ".repeat(540));
    let passages = [
        "Stars form when clouds of gas collapse under gravity.",
        "Bread dough is baked in a hot oven.",
        long_input.as_str(),
    ];

    // Compute reference vectors first and drop the reference encoder before
    // loading our encoder so both sessions do not sit in RAM simultaneously.
    initialize_runtime(lib)?;
    let (want_queries, want_passages) = {
        let model_bytes = verified(dir, "model.onnx", 470_268_510, MODEL_SHA256)?;
        let ref_session = session(&model_bytes)?;
        let names: Vec<_> = ref_session.inputs().iter().map(|i| i.name()).collect();
        let token_types = names.contains(&"token_type_ids");
        drop(model_bytes);
        let mut ref_encoder = Encoder {
            tokenizer: reference,
            session: ref_session,
            token_types,
            passages: LruCache::new(NonZeroUsize::new(CACHE_SIZE).context("invalid cache size")?),
        };
        let want_queries: Vec<Vec<u32>> = queries
            .iter()
            .map(|q| {
                Ok(ref_encoder
                    .query(q)?
                    .into_iter()
                    .map(f32::to_bits)
                    .collect())
            })
            .collect::<Result<_>>()?;
        let want_passages: Vec<Vec<u32>> = passages
            .iter()
            .map(|p| {
                Ok(ref_encoder
                    .passage(p)?
                    .into_iter()
                    .map(f32::to_bits)
                    .collect())
            })
            .collect::<Result<_>>()?;
        (want_queries, want_passages)
    };

    let mut our_encoder = Encoder::load(dir, lib)?;
    for (q, want) in queries.iter().zip(&want_queries) {
        let got: Vec<u32> = our_encoder
            .query(q)?
            .into_iter()
            .map(f32::to_bits)
            .collect();
        assert_eq!(&got, want, "query vector bits differ for {q:?}");
    }
    for (p, want) in passages.iter().zip(&want_passages) {
        let got: Vec<u32> = our_encoder
            .passage(p)?
            .into_iter()
            .map(f32::to_bits)
            .collect();
        assert_eq!(&got, want, "passage vector bits differ");
    }
    Ok(())
}

/// Guards tokenizer load peak and 3-cycle reload peak/residual RSS on the
/// pinned E5 artifacts. Run under `cargo nextest` (or `--exact`) so each test
/// executes in a fresh process with clean allocator arenas.
#[test]
#[ignore = "requires KCE_E5_MODEL_DIR and KCE_E5_LIB pointing at local E5 assets"]
fn pinned_model_three_reload_cycles_bound_rss_and_keep_results() -> Result<()> {
    let dir =
        PathBuf::from(std::env::var_os("KCE_E5_MODEL_DIR").context("missing model directory")?);
    let lib = PathBuf::from(std::env::var_os("KCE_E5_LIB").context("missing runtime library")?);

    #[cfg(target_os = "linux")]
    struct CycleRss {
        peak: u64,
        loaded: u64,
        after_drop: u64,
    }

    struct ReloadRun {
        vectors: Vec<Vec<Vec<u32>>>,
        #[cfg(target_os = "linux")]
        tok_peak: u64,
        #[cfg(target_os = "linux")]
        rss: Vec<CycleRss>,
    }

    // Run on one dedicated worker thread, matching the daemon's single model
    // loader thread. Measure the tokenizer-only peak first (directly guarding
    // against reintroducing the ~235 MiB Unigram clone), then 3 full
    // Encoder::load -> embed -> drop cycles.
    let run = std::thread::Builder::new()
        .name("e5-rss-regression".to_owned())
        .spawn(move || -> Result<ReloadRun> {
            #[cfg(target_os = "linux")]
            forget_peak()?;
            let tok_bytes = verified(&dir, "tokenizer.json", 17_082_730, TOKENIZER_SHA256)?;
            tokenizers::utils::parallelism::set_parallelism(false);
            let tok = load_tokenizer(&tok_bytes)?;
            drop(tok_bytes);
            std::hint::black_box(&tok);
            #[cfg(target_os = "linux")]
            let tok_peak = process_vm_hwm_bytes().context("reading tokenizer VmHWM")?;
            #[cfg(target_os = "macos")]
            let tok_rss = process_rss_anon_bytes().context("reading tokenizer RSS")?;
            drop(tok);
            #[cfg(target_os = "linux")]
            eprintln!(
                "e5-reload-rss phase=tokenizer_only peak_mib={:.1}",
                tok_peak as f64 / (1024.0 * 1024.0)
            );
            #[cfg(target_os = "macos")]
            eprintln!(
                "e5-reload-rss phase=tokenizer_only rss_mib={:.1}",
                tok_rss as f64 / (1024.0 * 1024.0)
            );

            let queries = [
                "How do stars form?",
                "Wie entstehen Sterne?",
                "¿Cómo se hornea el pan?",
            ];
            let passages = [
                "Stars form when clouds of gas collapse under gravity.",
                "Bread dough is baked in a hot oven.",
            ];
            let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
            let mut vectors = Vec::with_capacity(3);
            #[cfg(target_os = "linux")]
            let mut rss = Vec::with_capacity(3);
            for cycle in 1..=3 {
                #[cfg(target_os = "linux")]
                forget_peak()?;
                let mut enc = Encoder::load(&dir, &lib)?;
                let mut q_vecs = Vec::with_capacity(queries.len());
                for q in queries {
                    q_vecs.push(enc.query(q)?);
                }
                let mut p_vecs = Vec::with_capacity(passages.len());
                for p in passages {
                    p_vecs.push(enc.passage(p)?);
                }
                // Search ranking on the pinned queries stays invariant on every cycle.
                assert!(dot(&q_vecs[0], &p_vecs[0]) > dot(&q_vecs[0], &p_vecs[1]));
                assert!(dot(&q_vecs[1], &p_vecs[0]) > dot(&q_vecs[1], &p_vecs[1]));
                assert!(dot(&q_vecs[2], &p_vecs[1]) > dot(&q_vecs[2], &p_vecs[0]));

                let vecs: Vec<Vec<u32>> = q_vecs
                    .into_iter()
                    .chain(p_vecs)
                    .map(|v| v.into_iter().map(f32::to_bits).collect())
                    .collect();
                #[cfg(target_os = "linux")]
                let loaded = process_rss_anon_bytes().context("reading loaded RssAnon")?;
                #[cfg(target_os = "linux")]
                let peak = process_vm_hwm_bytes().context("reading cycle VmHWM")?;
                #[cfg(target_os = "macos")]
                let loaded = process_rss_anon_bytes().context("reading loaded RSS")?;
                drop(enc);
                #[cfg(target_os = "linux")]
                {
                    let after_drop =
                        process_rss_anon_bytes().context("reading post-drop RssAnon")?;
                    eprintln!(
                        "e5-reload-rss cycle={cycle} peak_mib={:.1} loaded_mib={:.1} after_drop_mib={:.1}",
                        peak as f64 / (1024.0 * 1024.0),
                        loaded as f64 / (1024.0 * 1024.0),
                        after_drop as f64 / (1024.0 * 1024.0)
                    );
                    rss.push(CycleRss {
                        peak,
                        loaded,
                        after_drop,
                    });
                }
                #[cfg(target_os = "macos")]
                {
                    let after_drop = process_rss_anon_bytes().context("reading post-drop RSS")?;
                    eprintln!(
                        "e5-reload-rss cycle={cycle} loaded_mib={:.1} after_drop_mib={:.1}",
                        loaded as f64 / (1024.0 * 1024.0),
                        after_drop as f64 / (1024.0 * 1024.0)
                    );
                }
                vectors.push(vecs);
            }
            Ok(ReloadRun {
                vectors,
                #[cfg(target_os = "linux")]
                tok_peak,
                #[cfg(target_os = "linux")]
                rss,
            })
        })?
        .join()
        .map_err(|_| anyhow!("reload worker panicked"))??;

    // Bit-for-bit identical embeddings across all 3 reload cycles.
    for (idx, vecs) in run.vectors.iter().enumerate().skip(1) {
        assert_eq!(
            vecs,
            &run.vectors[0],
            "cycle {} vectors differed from cycle 1",
            idx + 1
        );
    }

    // Without the Unigram model clone, tokenizer-only peak stays near ~305 MiB
    // (versus ~565 MiB when cloning the model). Post-drop residual RssAnon
    // after 3 cycles stays near ~288 MiB with fixed MALLOC_MMAP_THRESHOLD_
    // and ~392-426 MiB under default glibc dynamic mmap thresholds (versus
    // > 500-650 MiB when cloning the Unigram model).
    #[cfg(target_os = "linux")]
    {
        const MIB: u64 = 1024 * 1024;
        const MAX_TOKENIZER_PEAK_MIB: u64 = 400;
        const MAX_CYCLE_PEAK_MIB: u64 = 1_850;
        const MAX_RESIDUAL_MIB: u64 = 470;
        const MAX_PEAK_DRIFT_MIB: u64 = 80;
        const MAX_LOADED_DRIFT_MIB: u64 = 60;
        const MAX_RESIDUAL_DRIFT_MIB: u64 = 45;
        assert!(run.tok_peak > 0, "tokenizer VmHWM must be non-zero");
        assert!(
            run.tok_peak < MAX_TOKENIZER_PEAK_MIB * MIB,
            "tokenizer-only peak VmHWM {:.1} MiB exceeded {} MiB regression ceiling",
            run.tok_peak as f64 / MIB as f64,
            MAX_TOKENIZER_PEAK_MIB
        );
        for (idx, sample) in run.rss.iter().enumerate() {
            assert!(
                sample.loaded > 0 && sample.after_drop > 0 && sample.peak > 0,
                "cycle {} RSS measurements must be non-zero",
                idx + 1
            );
            assert!(
                sample.peak < MAX_CYCLE_PEAK_MIB * MIB,
                "cycle {} peak VmHWM {:.1} MiB exceeded {} MiB regression ceiling",
                idx + 1,
                sample.peak as f64 / MIB as f64,
                MAX_CYCLE_PEAK_MIB
            );
            assert!(
                sample.after_drop < MAX_RESIDUAL_MIB * MIB,
                "cycle {} post-drop RssAnon {:.1} MiB exceeded {} MiB regression ceiling",
                idx + 1,
                sample.after_drop as f64 / MIB as f64,
                MAX_RESIDUAL_MIB
            );
        }
        let peak_drift = run.rss[2].peak.saturating_sub(run.rss[0].peak);
        assert!(
            peak_drift < MAX_PEAK_DRIFT_MIB * MIB,
            "cycle peak VmHWM grew by {:.1} MiB from cycle 1 to cycle 3 (limit {} MiB)",
            peak_drift as f64 / MIB as f64,
            MAX_PEAK_DRIFT_MIB
        );
        let loaded_drift = run.rss[2].loaded.saturating_sub(run.rss[0].loaded);
        assert!(
            loaded_drift < MAX_LOADED_DRIFT_MIB * MIB,
            "loaded RssAnon grew by {:.1} MiB from cycle 1 to cycle 3 (limit {} MiB)",
            loaded_drift as f64 / MIB as f64,
            MAX_LOADED_DRIFT_MIB
        );
        let residual_drift = run.rss[2].after_drop.saturating_sub(run.rss[0].after_drop);
        assert!(
            residual_drift < MAX_RESIDUAL_DRIFT_MIB * MIB,
            "residual RssAnon grew by {:.1} MiB from cycle 1 to cycle 3 (limit {} MiB)",
            residual_drift as f64 / MIB as f64,
            MAX_RESIDUAL_DRIFT_MIB
        );
    }

    Ok(())
}
