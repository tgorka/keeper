use super::*;
use tempfile::TempDir;

fn open(root: &TempDir) -> Index {
    Index::open(root.path(), "scope", "local").expect("open scoped index")
}

fn axis(i: usize) -> Vec<f32> {
    let mut vector = vec![0.0; TEST_DIM];
    vector[i] = 1.0;
    vector
}

fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text))
}

#[test]
fn exact_inputs_duplicate_coverage_moves_edits_and_rename() -> Result<(), Error> {
    let root = TempDir::new().expect("temporary index");
    let mut index = open(&root);
    let a = "# Café\r\nalpha one two three four five six seven eight nine ten\r\n";
    let b = "# B\nbeta\n";
    let body = format!("{a}{b}{a}");
    index.apply("a", "9", "T", &body)?;
    let mut inputs = Vec::new();
    let count = index.encode_missing("a", "9", V1, |input| {
        inputs.push(input.to_owned());
        Some(axis(inputs.len()))
    })?;
    assert_eq!(count, 2);
    assert!(inputs == [format!("T › Café\n\n{a}"), format!("T › B\n\n{b}")]);
    assert_eq!(index.db.stats()?.vectors, 3);
    assert_eq!(
        index.encode_missing("a", "9", V1, |_| panic!("duplicate work"))?,
        0
    );
    let expected = index.vectors("a", "9", V1)?;
    assert!(expected.get(&digest(&inputs[0])) == Some(&axis(1)));
    assert!(expected.get(&digest(&inputs[1])) == Some(&axis(2)));
    let hits = index.search("absent", Some((V1, &axis(2))), 1)?;
    assert_eq!(
        (hits[0].ordinal, hits[0].byte_start, hits[0].byte_end),
        (2, a.len(), a.len() + b.len())
    );
    assert_eq!(hits[0].why, MatchWhy::Meaning);
    drop(index);

    let mut index = open(&root);
    let moved = format!("{b}{a}");
    index.apply("a", "10", "T", &moved)?;
    assert!(index.vectors("a", "9", V1)?.is_empty());
    assert!(index.vectors("a", "10", V1)? == expected);
    assert_eq!(index.db.stats()?.vectors, 2);
    let hits = index.search("absent", Some((V1, &axis(2))), 1)?;
    assert_eq!(
        (hits[0].ordinal, hits[0].byte_start, hits[0].byte_end),
        (1, 0, b.len())
    );
    assert_eq!(hits[0].revision, "10");
    assert!(matches!(
        index.install("a", "9", V1, &expected),
        Err(Error::Stale)
    ));
    assert!(matches!(
        index.apply("a", "9", "T", &body),
        Err(Error::Stale)
    ));
    assert!(matches!(
        index.apply("a", "10", "T", &body),
        Err(Error::Stale)
    ));

    index.apply("a", "11", "T", &format!("{a}# B\ngamma"))?;
    assert_eq!(index.vectors("a", "11", V1)?.len(), 1);
    assert!(index.search("beta", None, 5)?.is_empty());
    assert!(index.search("absent", Some((V1, &axis(2))), 5)?.is_empty());
    assert_eq!(index.search("gamma", None, 5)?[0].ordinal, 2);
    assert_eq!(index.encode_missing("a", "11", V1, |_| Some(axis(3)))?, 1);
    index.apply("a", "12", "Renamed", &moved)?;
    assert!(index.vectors("a", "12", V1)?.is_empty());
    assert_eq!(index.search("renamed", None, 5)?.len(), 1);
    Ok(())
}

#[test]
fn switch_and_rollback_only_score_the_active_pair() -> Result<(), Error> {
    let root = TempDir::new().expect("temporary index");
    let mut index = open(&root);
    index.apply("a", "1", "Title", "words")?;
    index.encode_missing("a", "1", V1, |_| Some(axis(0)))?;
    index.encode_missing("a", "1", V2, |_| Some(axis(1)))?;
    let words = index.search("words", None, 1)?;
    assert_eq!(words[0].why, MatchWhy::Words);
    assert_eq!(index.search("words", Some((V2, &axis(1))), 1)?, words);
    assert_eq!(index.search("words", Some((V1, &[1.0])), 1)?, words);
    assert_eq!(
        index.search("words", Some((V1, &axis(0))), 1)?[0].why,
        MatchWhy::Both
    );
    assert!(index.search("absent", Some((V1, &axis(1))), 1)?.is_empty());
    index.activate(V2)?;
    drop(index);
    let mut index = open(&root);
    assert_eq!(index.active_profile()?, V2);
    assert_eq!(index.search("words", None, 1)?, words);
    assert!(index.search("absent", Some((V1, &axis(0))), 1)?.is_empty());
    assert!(index.search("absent", Some((V2, &axis(0))), 1)?.is_empty());
    assert_eq!(index.search("absent", Some((V2, &axis(1))), 1)?.len(), 1);
    assert!(index.activate("unknown").is_err());
    assert_eq!(index.active_profile()?, V2);
    index.activate(V1)?;
    assert_eq!(index.search("absent", Some((V1, &axis(0))), 1)?.len(), 1);
    index.apply("a", "2", "Title", "updated")?;
    assert!(index.vectors("a", "2", V2)?.is_empty());
    Ok(())
}

#[test]
fn projection_switches_width_and_refuses_cross_profile_artifacts() -> Result<(), Error> {
    let mut index = Index::memory("scope", "allowed")?;
    let input = digest("Title\n\nwords");
    let mut e5 = vec![0.0; 384];
    e5[383] = -1.0;
    let production = BTreeMap::from([(input.clone(), e5.clone())]);
    let fixture = BTreeMap::from([(input, axis(0))]);
    index.accept("a", "1", "Title", "words", E5_SMALL, &production)?;
    let projection = |index: &Index| {
        index
            .db
            .conn
            .query_row("SELECT model,dim,length(vec) FROM vectors", [], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, usize>(2)?,
                ))
            })
    };
    assert_eq!(projection(&index)?, (E5_SMALL.into(), 384, 1536));
    assert!(index.install("a", "1", E5_SMALL, &fixture).is_err());
    assert_eq!(index.vectors("a", "1", E5_SMALL)?, production);
    assert_eq!(index.search("absent", Some((E5_SMALL, &e5)), 1)?.len(), 1);
    assert!(index
        .search("absent", Some((E5_SMALL, &axis(0))), 1)?
        .is_empty());
    for profile in [V1, V2] {
        assert!(index.install("a", "1", profile, &production).is_err());
        index.install("a", "1", profile, &fixture)?;
        index.activate(profile)?;
        assert_eq!(projection(&index)?, (profile.into(), 16, 64));
        assert!(index.search("absent", Some((E5_SMALL, &e5)), 1)?.is_empty());
        assert_eq!(
            index.search("absent", Some((profile, &axis(0))), 1)?.len(),
            1
        );
    }
    index.activate(E5_SMALL)?;
    index.apply("a", "2", "Title", "words")?;
    assert_eq!(projection(&index)?, (E5_SMALL.into(), 384, 1536));
    assert_eq!(index.vectors("a", "2", E5_SMALL)?, production);
    Ok(())
}

#[test]
fn failed_replacement_rolls_back_and_omission_removes() -> Result<(), Error> {
    let root = TempDir::new().expect("temporary index");
    let mut index = open(&root);
    let input = digest("Title\n\nwords");
    let mut near_unit = axis(0);
    near_unit[0] = 0.99995;
    let canonical = BTreeMap::from([(input.clone(), near_unit)]);
    index.activate(V2)?;
    index.accept("a", "1", "Title", "words", V1, &canonical)?;
    assert_eq!(index.active_profile()?, V1);
    assert!(index
        .accept("a", "2", "Title", "changed", V1, &canonical)
        .is_err());
    assert_eq!(index.search("words", None, 1)?[0].revision, "1");
    assert!(index.install("a", "1", "unrecognized", &canonical).is_err());
    let mut partial = canonical.clone();
    partial.insert(digest("unbound"), axis(1));
    assert!(index.install("a", "1", V1, &partial).is_err());
    for vector in [
        vec![1.0],
        vec![0.0; TEST_DIM],
        vec![f32::NAN; TEST_DIM],
        vec![f32::INFINITY; TEST_DIM],
        vec![1.0; TEST_DIM],
    ] {
        let invalid = BTreeMap::from([(input.clone(), vector)]);
        assert!(index.install("a", "1", V1, &invalid).is_err());
    }
    assert!(index.vectors("a", "1", V1)? == canonical);
    index.install("a", "1", V1, &BTreeMap::new())?;
    assert!(index.vectors("a", "1", V1)?.is_empty());
    assert!(index.search("absent", Some((V1, &axis(0))), 1)?.is_empty());
    assert_eq!(index.search("words", None, 1)?.len(), 1);
    Ok(())
}

#[test]
fn purge_survives_restart_without_affecting_drafts_or_other_scopes() -> Result<(), Error> {
    let root = TempDir::new().expect("temporary index");
    let mut draft = open(&root);
    let accepted = root.path().join("accepted");
    let mut index = Index::open(&accepted, "scope", "local")?;
    assert!(index.matches_scope("scope", "local"));
    assert!(!index.matches_scope("scope", "other"));
    for db in [&mut index, &mut draft] {
        db.apply("a", "1", "T", "first")?;
        for profile in [V1, V2] {
            db.encode_missing("a", "1", profile, |_| Some(axis(0)))?;
        }
    }
    for (domain, partition) in [("other", "local"), ("scope", "other"), ("scop", "elocal")] {
        let other = Index::open(&accepted, domain, partition)?;
        assert!(other.search("first", None, 5)?.is_empty());
        assert!(other.vectors("a", "1", V1)?.is_empty());
    }
    index.apply("b", "1", "T", "second")?;
    index.purge("a")?;
    drop(index);
    let mut index = Index::open(&accepted, "scope", "local")?;
    assert_eq!(index.search("second", None, 5)?.len(), 1);
    assert!(index.search("first", None, 5)?.is_empty());
    for profile in [V1, V2] {
        let late = draft.vectors("a", "1", profile)?;
        assert_eq!(late.len(), 1);
        assert!(index.vectors("a", "1", profile)?.is_empty());
        assert!(matches!(
            index.install("a", "1", profile, &late),
            Err(Error::Stale)
        ));
        index.activate(profile)?;
        assert!(index
            .search("absent", Some((profile, &axis(0))), 5)?
            .is_empty());
    }
    assert_eq!(draft.search("first", None, 5)?.len(), 1);
    Ok(())
}
