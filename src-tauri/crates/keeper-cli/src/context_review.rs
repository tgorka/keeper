//! Human review goes directly to the paired Keeper. Only the verb is on argv.
//! The listener owns the review schema, the version and the decision itself.

use std::io::{self, Read};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::Door;
use serde::de::{self, DeserializeSeed, MapAccess, Visitor};
use serde_json::{json, Map, Value};

use crate::{output::Printer, state, EXIT_CONFIG, EXIT_FAILURE, EXIT_OK};

const MAX_INPUT: u64 = 16 * 1024;

#[derive(clap::Subcommand, Clone, Copy)]
pub enum Args {
    /// List pending IDs for execution_id.
    Pending,
    /// Inspect a proposal by execution_id and id.
    Inspect,
    /// Submit an explicit decision with execution_id.
    Decide,
}

pub fn invalid(printer: &Printer) -> u8 {
    printer.line(&json!({"error":"invalid_request"}));
    EXIT_CONFIG
}

pub fn main(verb: Args, printer: &Printer) -> u8 {
    let Some(input) = verb.input(io::stdin().lock()) else {
        return invalid(printer);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime.ok().map(|rt| rt.block_on(verb.call(input))) {
        Some(CallOutcome::Answered(reply)) => {
            printer.line(&reply);
            EXIT_OK
        }
        Some(CallOutcome::Protection(refusal)) => {
            printer.line(&refusal.document());
            refusal.exit
        }
        Some(CallOutcome::Unavailable) | None => {
            // Keep local paths, request contents and transport diagnostics private.
            printer.line(&json!({"error":"context_unavailable"}));
            EXIT_FAILURE
        }
    }
}

enum CallOutcome {
    Answered(Value),
    Protection(crate::modes::Refusal),
    Unavailable,
}

impl Args {
    fn input(self, source: impl Read) -> Option<Value> {
        let mut bytes = Vec::new();
        if source.take(MAX_INPUT + 1).read_to_end(&mut bytes).ok()? as u64 > MAX_INPUT {
            return None;
        }
        let mut decoder = serde_json::Deserializer::from_slice(&bytes);
        let input = Object::Request.deserialize(&mut decoder).ok()?;
        decoder.end().ok()?;
        let fields = input.as_object()?;
        let identifier = |key: &str| input[key].as_str().is_some_and(|s| !s.trim().is_empty());
        let valid = match self {
            Self::Pending => fields.len() == 1,
            Self::Inspect => fields.len() == 2 && identifier("id"),
            Self::Decide => fields.len() == 2 && input["decision"].is_object(),
        };
        (valid && identifier("execution_id")).then_some(input)
    }

    async fn call(self, input: Value) -> CallOutcome {
        let operation = match self {
            Self::Pending => "kce.pending",
            Self::Inspect => "kce.inspect",
            Self::Decide => "kce.decide",
        };
        let Some(data_dir) = state::app_data_dir() else {
            return CallOutcome::Unavailable;
        };
        let client = match Client::connect(&data_dir, "keeper-cli context-review").await {
            Ok(client) => client,
            Err(_) => {
                if let Some(refusal) = crate::modes::Refusal::protection(state::closed(&data_dir)) {
                    return CallOutcome::Protection(refusal);
                }
                return CallOutcome::Unavailable;
            }
        };
        if let Some(refusal) =
            crate::modes::Refusal::protection_from_hello(client.server_hello().state.as_deref())
        {
            client.close().await;
            return CallOutcome::Protection(refusal);
        }
        let options = CallOptions {
            door: Some(Door::Cli),
            ..CallOptions::default()
        };
        let reply = match client.call(operation, input, options).await {
            Ok(reply) => reply,
            Err(error)
                if matches!(
                    error.reason.as_deref(),
                    Some(
                        keeper_wire_api::STATE_LOCKED
                            | keeper_wire_api::STATE_RECOVERY
                            | keeper_private::BEHIND
                            | "marks_moved"
                    )
                ) =>
            {
                return CallOutcome::Protection(crate::modes::Refusal::from_wire(error));
            }
            Err(_) => return CallOutcome::Unavailable,
        };
        let valid = match self {
            Self::Pending => reply["ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().all(Value::is_string)),
            Self::Inspect => reply.is_object(),
            Self::Decide => matches!(reply["status"].as_str(), Some("applied" | "cached")),
        };
        if valid {
            CallOutcome::Answered(reply)
        } else {
            CallOutcome::Unavailable
        }
    }
}

// A repeated action, proposal ID or execution ID must never silently win.
enum Object {
    Request,
    Decision,
}

impl<'de> DeserializeSeed<'de> for Object {
    type Value = Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Object {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object with unique fields")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(de::Error::custom("duplicate field"));
            }
            let value = if matches!(self, Self::Request) && key == "decision" {
                map.next_value_seed(Self::Decision)?
            } else {
                map.next_value()?
            };
            fields.insert(key, value);
        }
        Ok(Value::Object(fields))
    }
}
