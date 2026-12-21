//! A single bounded scan against an isolated synthetic source. The integration
//! harness pairs each replica, restarts it on the same state directory and
//! compares opaque checksums of the installed artifacts across devices.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io::Write;
use std::path::PathBuf;

use keeper_core::notes::derivation::{V1, V2};
use keeper_core::notes::derivation_sync::{reconcile, Error, Grant};
use keeper_ports::{Link, ReplicaSpec};
use keeper_replica::SyncularReplica;
use serde_json::json;
use sha2::{Digest, Sha256};

fn setting(key: &str) -> String {
    std::env::var(format!("KEEPER_VECTOR_{key}")).unwrap_or_else(|_| panic!("missing {key}"))
}

// A symmetric, profile-specific feature hash for this fixture alone.
fn encode(profile: &str, input: &str) -> Vec<f32> {
    assert!(matches!(profile, V1 | V2));
    let mut features = vec![0.0_f32; 16];
    for word in input.split_whitespace() {
        let hash = Sha256::new()
            .chain_update(profile)
            .chain_update([0])
            .chain_update(word)
            .finalize();
        features[usize::from(hash[0] % 16)] += 1.0;
    }
    let norm = features.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!(norm > 0.0);
    features.iter_mut().for_each(|v| *v /= norm);
    features
}

#[test]
fn derivation_profiles_match_reference_bytes() {
    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../syncular/context-derivation.vectors.json"
    ))
    .expect("derivation contract");
    for case in contract["encoder_cases"]
        .as_array()
        .expect("encoder examples")
    {
        for (i, profile) in [V1, V2].into_iter().enumerate() {
            let bytes: Vec<_> = encode(profile, case["text"].as_str().expect("input"))
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            assert_eq!(bytes.len(), 64);
            assert_eq!(format!("{:x}", Sha256::digest(bytes)), case["digests"][i]);
        }
    }
}

#[test]
#[ignore = "requires independently paired replicas and a synthetic execution grant"]
fn vector_scan() {
    let root = PathBuf::from(setting("STATE"));
    let grant = Grant {
        domain: setting("DOMAIN"),
        partition: setting("PARTITION"),
        entry_id: setting("ENTRY"),
        execution_id: setting("EXECUTION"),
        profile: setting("PROFILE"),
    };
    let revision = setting("REVISION");
    let budget: usize = setting("BUDGET").parse().expect("scan budget");
    let phone = setting("ROLE") == "phone";
    let spec = ReplicaSpec {
        database: grant.domain.clone(),
        path: root.join("replica.sqlite"),
        client_id: Some(setting("CLIENT")),
        link: Some(Link {
            base_url: format!("{}/{}", setting("URL"), grant.domain),
            token: setting("TOKEN"),
            store: Default::default(),
        }),
        units: Vec::new(),
        watch_presence: None,
    };
    let replica = if phone {
        SyncularReplica::open_pull_only(spec)
    } else {
        SyncularReplica::open(spec)
    }
    .unwrap_or_else(|_| panic!("replica open failed"));

    let open = || grant.open_accepted(&root).expect("accepted index");
    let mut index = open();
    let before = index
        .vectors(&grant.entry_id, &revision, &grant.profile)
        .expect("prior artifacts")
        .len();
    let mut calls = 0;
    let result = reconcile(&replica, &mut index, &grant, budget, |input| {
        calls += 1;
        assert!(!phone && calls <= budget);
        Some(encode(&grant.profile, input))
    });
    drop(replica);
    drop(index);
    let reopened = open();
    let lexical = reopened.search("amber", None, 1).expect("offline words");
    let report = if setting("OFFLINE") == "1" {
        assert!(matches!(result, Err(Error::Offline)) && calls == 0 && before == 3);
        assert_eq!(lexical.len(), 1);
        assert_eq!(
            reopened
                .vectors(&grant.entry_id, &revision, &grant.profile)
                .expect("last confirmed vectors")
                .len(),
            before
        );
        json!({"before":before,"offline":true})
    } else if setting("DENIED") == "1" {
        assert!(matches!(result, Err(Error::Refused)) && calls == 0 && before > 0);
        assert!(lexical.is_empty());
        for profile in [V1, V2] {
            assert!(reopened
                .vectors(&grant.entry_id, &revision, profile)
                .expect("purged index")
                .is_empty());
        }
        json!({"before": before, "denied": true})
    } else {
        let scan = result.expect("scan");
        assert_eq!(calls, scan.encoded);
        assert_eq!(
            reopened.active_profile().expect("selected profile"),
            grant.profile
        );
        assert_eq!(lexical.len(), 1);
        let edited = setting("EDITED") == "1";
        let amber_start = if edited {
            "# Coral\nNoon west\n".len()
        } else {
            0
        };
        assert_eq!(lexical[0].ordinal, if edited { 2 } else { 1 });
        assert_eq!(lexical[0].byte_start, amber_start);
        assert_eq!(
            lexical[0].byte_end,
            amber_start + "# Amber\nŁódź north\n".len()
        );
        for (word, expected) in [("dawn", !edited), ("dusk", edited)] {
            let hits = reopened
                .search(word, None, 1)
                .expect("revision-specific terms");
            assert_eq!(!hits.is_empty(), expected);
        }
        assert!(lexical[0].entry_id == grant.entry_id && lexical[0].revision == revision);
        let installed = reopened
            .vectors(&grant.entry_id, &revision, &grant.profile)
            .unwrap_or_else(|_| panic!("accepted revision unavailable"));
        // Each section in this fixture has a unique input. The checksum covers
        // the binding as well as the exact bytes, in stable input order.
        assert_eq!(installed.len(), scan.ready);
        // Use one imported vector as the query, even on a device without an
        // encoder. Labelling those same bytes with the other profile must
        // leave no semantic match.
        if let Some(query) = installed.values().next() {
            let hits = |profile: &str| {
                reopened
                    .search("", Some((profile, query)), 1)
                    .expect("offline semantic lookup")
            };
            assert_eq!(hits(&grant.profile).len(), 1);
            assert!(hits(if grant.profile == V1 { V2 } else { V1 }).is_empty());
        }
        let mut checksum = Sha256::new();
        for (input_digest, vector) in installed {
            assert_eq!(vector.len(), 16);
            checksum.update(input_digest);
            for component in vector {
                checksum.update(component.to_le_bytes());
            }
        }
        json!({
            "before": before,
            "encoded": scan.encoded,
            "published": scan.published,
            "ready": scan.ready,
            "missing": scan.missing,
            "quarantined": scan.quarantined,
            "downloaded_bytes": scan.downloaded_bytes,
            "can_publish": scan.can_publish,
            "checksum": format!("{:x}", checksum.finalize()),
        })
    };
    writeln!(std::io::stdout().lock(), "VECTOR_SCAN {report}").expect("scan report");
}
