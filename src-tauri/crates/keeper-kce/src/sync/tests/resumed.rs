//! A refresh that is interrupted: what it brought is not asked for again, and
//! nobody reads it before the whole is here.

use super::*;

/// The server's side of a refresh: `docs` under `generation`, where the answer to
/// the batch number `stops` (from 1) is `how`. The files each batch asked for.
struct Server<'a> {
    generation: &'a str,
    epoch: &'a str,
    docs: &'a [Value],
    stops: Option<usize>,
    how: fn() -> anyhow::Error,
}

fn busy() -> anyhow::Error {
    anyhow::Error::new(Interrupted)
}

fn refused() -> anyhow::Error {
    anyhow::anyhow!("forbidden")
}

impl Server<'_> {
    fn asked(&self, path: &Path) -> (Result<()>, Vec<Vec<String>>) {
        let mut batches: Vec<Vec<String>> = Vec::new();
        let done = refresh(path, CLIENT, false, &mut |request| {
            if request["kind"] == "manifest" {
                let same = request["known"] == hash(self.generation);
                let mut reply = manifest(self.generation, same);
                reply["epoch"] = json!(self.epoch);
                if !same {
                    reply["files"] = Value::Array(self.docs.iter().map(pin).collect());
                }
                return Ok(reply);
            }
            assert!(open(path, CLIENT).is_err(), "a part of it is read");
            assert!(!path.join("lease").exists());
            let ids: Vec<String> = serde_json::from_value(request["ids"].clone())?;
            batches.push(ids.clone());
            if self.stops == Some(batches.len()) {
                return Err((self.how)());
            }
            let files: Vec<_> = ids
                .iter()
                .map(|id| self.docs.iter().find(|doc| doc["entry_id"] == **id))
                .collect();
            Ok(json!({"version":2,"profile":PROFILE,"epoch":self.epoch,"files":files}))
        });
        (done, batches)
    }
}

fn docs(texts: impl IntoIterator<Item = (usize, &'static str)>) -> Vec<Value> {
    texts
        .into_iter()
        .map(|(n, text)| document(&format!("f{n:03}"), &format!("{text} {n}")))
        .collect()
}

fn texts(path: &Path) -> Result<Vec<(String, String)>> {
    let db = open(path, CLIENT)?;
    let mut all = db.prepare("SELECT entry_id,text FROM files ORDER BY entry_id")?;
    let rows = all.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn left(path: &Path) -> bool {
    path.join("staging.sqlite").exists()
}

const FIRST: Server<'_> = Server {
    generation: "one",
    epoch: EPOCH,
    docs: &[],
    stops: None,
    how: busy,
};

/// The first transfer has hundreds of batches: one that the server is too busy for
/// must not send it back to the first.
#[test]
fn goes_on_where_it_was_interrupted() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let all = docs((0..80).map(|n| (n, "text")));
    let server = |stops| Server {
        docs: &all,
        stops,
        ..FIRST
    };
    let (done, asked) = server(Some(4)).asked(path);
    assert!(done.is_err_and(|error| error.is::<Interrupted>()));
    assert_eq!(asked.len(), 4);
    assert!(open(path, CLIENT).is_err() && left(path));
    // Interrupted again at its first question: what is here stays.
    let (done, again) = server(Some(1)).asked(path);
    assert!(done.is_err());
    assert_eq!(again, asked[3..]);
    let offline = refresh(path, CLIENT, false, &mut |_| Err(busy()));
    assert!(offline.is_err() && left(path));

    let (done, rest) = server(None).asked(path);
    done?;
    assert_eq!(rest[0], asked[3]);
    assert_eq!(rest.concat().len(), 80 - 48, "only what was missing");
    assert_eq!(texts(path)?.len(), 80);
    assert!(!left(path));
    Ok(())
}

/// Meanwhile the drive went on: what was changed is asked for, and what was taken
/// away is not in the snapshot, though it had been brought.
#[test]
fn takes_what_is_here_by_its_pin_whatever_the_generation() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let before = docs((0..40).map(|n| (n, "text")));
    let (done, _) = Server {
        docs: &before,
        stops: Some(3),
        ..FIRST
    }
    .asked(path);
    assert!(done.is_err());
    let after = docs((1..40).map(|n| (n, if n == 5 { "new" } else { "text" })));
    let (done, asked) = Server {
        generation: "two",
        docs: &after,
        ..FIRST
    }
    .asked(path);
    done?;
    let asked = asked.concat();
    assert!(asked.contains(&"f005".to_owned()), "{asked:?}");
    assert_eq!(asked.len(), 1 + 8);
    let held = texts(path)?;
    assert_eq!(held.len(), 39);
    assert!(held.iter().all(|(id, _)| id != "f000"));
    assert!(held.contains(&("f005".to_owned(), "new 5".to_owned())));
    Ok(())
}

/// A snapshot that could be read is not read again once a change is known, and a
/// refresh interrupted on the way to the next one goes on from both.
#[test]
fn an_interrupted_change_shows_nothing_and_loses_nothing() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let one = docs((0..20).map(|n| (n, "text")));
    Server {
        docs: &one,
        ..FIRST
    }
    .asked(path)
    .0?;
    assert_eq!(texts(path)?.len(), 20);
    let two = docs((1..60).map(|n| (n, "text")));
    let next = |stops| Server {
        generation: "two",
        docs: &two,
        stops,
        ..FIRST
    };
    assert!(next(Some(2)).asked(path).0.is_err());
    assert!(open(path, CLIENT).is_err());
    assert!(!path.join("active.sqlite").exists(), "the old one had f000");
    let (done, asked) = next(None).asked(path);
    done?;
    assert_eq!(asked.concat().len(), 60 - 20 - 16);
    assert_eq!(texts(path)?.len(), 59);
    Ok(())
}

/// Lost access takes away at once what an interrupted refresh had left, and so does
/// anything that is not as it was agreed on.
#[test]
fn a_refusal_leaves_nothing_to_go_on_from() -> Result<()> {
    let all = docs((0..40).map(|n| (n, "text")));
    let interrupted = || -> Result<TempDir> {
        let dir = root()?;
        let (done, _) = Server {
            docs: &all,
            stops: Some(2),
            ..FIRST
        }
        .asked(dir.path());
        assert!(done.is_err() && left(dir.path()));
        Ok(dir)
    };
    // At a batch, at the first question, and from outside.
    let dir = interrupted()?;
    let (done, _) = Server {
        docs: &all,
        stops: Some(1),
        how: refused,
        ..FIRST
    }
    .asked(dir.path());
    assert!(done.is_err() && !left(dir.path()));
    let dir = interrupted()?;
    assert!(refresh(dir.path(), CLIENT, false, &mut |_| Err(refused())).is_err());
    assert!(!left(dir.path()));
    let dir = interrupted()?;
    deny(dir.path());
    assert!(!left(dir.path()));
    // Refused by the transport itself, which then says only that it heard nothing.
    let dir = interrupted()?;
    let told = refresh(dir.path(), CLIENT, false, &mut |_| {
        deny(dir.path());
        Err(busy())
    });
    assert!(told.is_err() && !left(dir.path()));
    Ok(())
}

/// A refusal while the first question was on its way counts, though the stage was
/// made after it and only an interruption is heard then.
#[test]
fn a_refusal_from_elsewhere_is_not_forgotten() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let all = docs((0..40).map(|n| (n, "text")));
    let mut batches = 0;
    let done = refresh(path, CLIENT, false, &mut |request| {
        if request["kind"] == "manifest" {
            deny(path);
            let mut reply = manifest("one", false);
            reply["files"] = Value::Array(all.iter().map(pin).collect());
            return Ok(reply);
        }
        batches += 1;
        if batches == 2 {
            return Err(busy());
        }
        let ids: Vec<String> = serde_json::from_value(request["ids"].clone())?;
        let files: Vec<_> = all
            .iter()
            .filter(|doc| ids.iter().any(|id| doc["entry_id"] == **id))
            .collect();
        Ok(json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":files}))
    });
    assert!(done.is_err());
    assert!(!left(path));
    Ok(())
}

/// What was brought lies here for a day at most, also while no server is heard.
#[test]
fn an_old_stage_goes_without_a_server() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let all = docs((0..40).map(|n| (n, "text")));
    let (done, _) = Server {
        docs: &all,
        stops: Some(2),
        ..FIRST
    }
    .asked(path);
    assert!(done.is_err() && left(path));
    let stage = std::fs::File::options()
        .write(true)
        .open(path.join("staging.sqlite"))?;
    let hours = |n: u64| std::time::SystemTime::now() - Duration::from_secs(n * 3_600);
    stage.set_modified(hours(23))?;
    assert!(refresh(path, CLIENT, false, &mut |_| Err(busy())).is_err());
    assert!(left(path));
    stage.set_modified(hours(25))?;
    assert!(refresh(path, CLIENT, false, &mut |_| Err(busy())).is_err());
    assert!(!left(path));
    Ok(())
}

/// A stage with rules came from a server that knows them: where that refuses their
/// version it means the device, whatever is heard after.
#[test]
fn a_stage_with_rules_goes_when_their_version_is_refused() -> Result<()> {
    for version in [2, 3] {
        let dir = root()?;
        let path = dir.path();
        let all = docs((0..40).map(|n| (n, "text")));
        let done = refresh(path, CLIENT, version == 3, &mut |request| {
            if request["kind"] == "files" {
                return Err(busy());
            }
            let mut reply = manifest("one", false);
            reply["version"] = json!(version);
            if version == 3 {
                reply["rules"] = json!([]);
            }
            reply["files"] = Value::Array(all.iter().map(pin).collect());
            Ok(reply)
        });
        assert!(done.is_err() && left(path));
        let done = refresh(path, CLIENT, true, &mut |request| {
            Err(if request["version"] == 3 {
                anyhow::Error::new(Refused)
            } else {
                busy()
            })
        });
        assert!(done.is_err());
        assert_eq!(left(path), version == 2, "of version {version}");
    }
    Ok(())
}

/// Another epoch, another device, a write cut off in the middle, and a stage older
/// than any lease: all is asked for anew.
#[test]
fn does_not_go_on_from_what_is_not_its_own() -> Result<()> {
    let all = docs((0..40).map(|n| (n, "text")));
    for reason in ["epoch", "client", "journal", "old", "link"] {
        let dir = root()?;
        let path = dir.path();
        let (done, _) = Server {
            docs: &all,
            stops: Some(3),
            ..FIRST
        }
        .asked(path);
        assert!(done.is_err());
        let stage = path.join("staging.sqlite");
        let mut next = Server {
            docs: &all,
            ..FIRST
        };
        match reason {
            "epoch" => next.epoch = "9007199254740994",
            "client" => {
                let db = Connection::open(&stage)?;
                db.execute("UPDATE meta SET value='other' WHERE key='client'", [])?;
            }
            "journal" => std::fs::write(path.join("staging.sqlite-journal"), b"cut off")?,
            "old" => {
                let day = Duration::from_secs(86_400 + 60);
                std::fs::File::options()
                    .write(true)
                    .open(&stage)?
                    .set_modified(std::time::SystemTime::now() - day)?;
            }
            _ => std::fs::hard_link(&stage, path.join("elsewhere"))?,
        }
        let (done, asked) = next.asked(path);
        done?;
        assert_eq!(asked.concat().len(), 40, "{reason}");
        assert_eq!(texts(path)?.len(), 40, "{reason}");
    }
    Ok(())
}
