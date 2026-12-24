use keeper_core::notes::{chunk, derivation};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[test]
fn notes_match_the_shared_derivation_cases() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../../../syncular/context-derivation.vectors.json"
    ))
    .expect("valid derivation cases");
    assert_eq!(cases["version"], 1);
    assert_eq!(cases["profiles"], json!([derivation::V1, derivation::V2]));
    for case in cases["cases"].as_array().expect("reference list") {
        let title = case["title"].as_str().expect("case title");
        let body = case["body"].as_str().expect("case body");
        let actual = chunk::chunk_body(body)
            .iter()
            .map(|part| {
                let text = chunk::embedding_text(title, part);
                json!({
                    "ordinal": part.ordinal,
                    "byte_start": part.byte_start,
                    "byte_end": part.byte_end,
                    "input_digest": format!("{:x}", Sha256::digest(text.as_bytes()))
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(json!(actual), case["bindings"], "{title}");
    }
}
