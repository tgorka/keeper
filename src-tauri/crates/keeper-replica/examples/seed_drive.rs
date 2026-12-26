//! Writes rows into a replica that has no server, for a live test's map:
//! `seed_drive <replica> <database> <client id>`, with a JSON list of
//! `[table, {column: value}]` on standard input. The replica is opened without
//! a link, so nothing is sent from here.

use std::error::Error;
use std::path::PathBuf;

use keeper_ports::{Replica as _, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{Map, Value};

fn main() -> Result<(), Box<dyn Error>> {
    let mut words = std::env::args().skip(1);
    let mut word = || {
        words
            .next()
            .ok_or("seed_drive <replica> <database> <client id>")
    };
    let (path, database, client) = (PathBuf::from(word()?), word()?, word()?);
    let rows: Vec<(String, Map<String, Value>)> = serde_json::from_reader(std::io::stdin())?;
    let replica = SyncularReplica::open(ReplicaSpec {
        database,
        path,
        client_id: Some(client),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })?;
    let rows = rows.into_iter().map(|(table, values)| RowOp::Upsert {
        table,
        values,
        base_version: None,
    });
    replica.mutate(rows.collect())?;
    replica.close();
    if replica.join() {
        Ok(())
    } else {
        Err("the replica did not close".into())
    }
}
