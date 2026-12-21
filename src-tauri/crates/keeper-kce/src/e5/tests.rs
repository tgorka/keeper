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
