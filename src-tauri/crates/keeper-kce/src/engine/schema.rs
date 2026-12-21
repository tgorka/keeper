//! The embedded catalogue is the single source of scalar and object constraints.
//! Cross-field rules for the fixed set of tools are checked in validate.
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

use super::DENIED;

pub(super) fn catalogue() -> &'static Value {
    static CATALOGUE: OnceLock<Value> = OnceLock::new();
    CATALOGUE
        .get_or_init(|| serde_json::from_str(include_str!("../tools.json")).unwrap_or_default())
}

// Only patterns from the fixed catalogue are cached. A full set of approved
// memories reuses the same constraints for every row on every evidence call.
fn matches_pattern(pattern: &str, text: &str) -> Result<bool> {
    thread_local! {
        static PATTERNS: RefCell<HashMap<String, Regex>> = RefCell::default();
    }
    PATTERNS.with_borrow_mut(|patterns| {
        if let Some(regex) = patterns.get(pattern) {
            return Ok(regex.is_match(text));
        }
        let regex = Regex::new(pattern)?;
        let matches = regex.is_match(text);
        patterns.insert(pattern.to_owned(), regex);
        Ok(matches)
    })
}

fn fields(value: &Value, schema: &Value, root: &Value) -> Result<()> {
    let schema = match schema["$ref"].as_str() {
        Some(reference) => root
            .pointer(reference.strip_prefix('#').context(DENIED)?)
            .context(DENIED)?,
        None => schema,
    };
    match schema["type"].as_str() {
        Some("object") => {
            let object = value.as_object().context(DENIED)?;
            for (key, item) in object {
                fields(item, schema["properties"].get(key).context(DENIED)?, root)?;
            }
            let required = |keys: &Value| -> Result<()> {
                for key in keys.as_array().context(DENIED)? {
                    ensure!(object.contains_key(key.as_str().context(DENIED)?), DENIED);
                }
                Ok(())
            };
            if let Some(keys) = schema.get("required") {
                required(keys)?;
            }
            if let Some(deps) = schema["dependentRequired"].as_object() {
                for (key, keys) in deps {
                    if object.contains_key(key) {
                        required(keys)?;
                    }
                }
            }
        }
        Some("integer") => {
            let n = value.as_u64().context(DENIED)?;
            ensure!(
                n >= schema["minimum"].as_u64().context(DENIED)?
                    && n <= schema["maximum"].as_u64().unwrap_or(u32::MAX.into()),
                DENIED
            );
        }
        Some("string") => {
            let s = value.as_str().context(DENIED)?;
            ensure!(
                !s.trim().is_empty() && !s.contains(char::is_control),
                DENIED
            );
            ensure!(s.len() <= 131072, DENIED);
            if let Some(max) = schema["maxLength"].as_u64() {
                ensure!(s.chars().count() <= max as usize, DENIED);
            }
            if let Some(pattern) = schema["pattern"].as_str() {
                ensure!(matches_pattern(pattern, s)?, DENIED);
            }
            if let Some(options) = schema["enum"].as_array() {
                ensure!(options.contains(value), DENIED);
            }
            if let Some(constant) = schema.get("const") {
                ensure!(value == constant, DENIED);
            }
        }
        _ => anyhow::bail!(DENIED),
    }
    Ok(())
}

fn tool(name: &str) -> Result<&'static Value> {
    catalogue()
        .as_array()
        .context(DENIED)?
        .iter()
        .find(|t| t["name"] == name)
        .context(DENIED)
}

pub(super) fn approved_memory(value: &Value) -> Result<()> {
    let schema = &tool("context_assemble")?["outputSchema"];
    fields(value, &schema["$defs"]["Memory"], schema)?;
    let statement = value["statement"].as_str().context(DENIED)?;
    ensure!(
        statement.len() <= 512 && statement.trim() == statement,
        DENIED
    );
    Ok(())
}

pub(super) fn validate(name: &str, args: &Value) -> Result<()> {
    let schema = &tool(name)?["inputSchema"];
    fields(args, schema, schema)?;
    let has = |key: &str| args.get(key).is_some();
    for field in ["query", "statement"] {
        if let Some(text) = args[field].as_str() {
            ensure!(text.len() <= 512, DENIED);
        }
    }
    if let Some(relation) = args["predicate"]["relation"].as_str() {
        ensure!(relation.len() <= 128, DENIED);
    }
    match name {
        "context_map" => {
            ensure!(
                !has("revision") || !(has("select") || has("offset")),
                DENIED
            );
            if let Some(depth) = args["depth"].as_u64() {
                ensure!(has("root") == (depth > 0), DENIED);
            }
            if let Some(select) = args["select"].as_str() {
                ensure!(select.encode_utf16().count() <= 512, DENIED);
            }
        }
        "context_assemble" => {
            ensure!(has("query") != has("predicate"), DENIED);
            ensure!(!(has("predicate") && has("limit")), DENIED);
        }
        "memory_propose" => {
            let s = args["statement"].as_str().context(DENIED)?;
            let c = &args["citation"];
            ensure!(
                s.trim() == s && c["byte_start"].as_u64() < c["byte_end"].as_u64(),
                DENIED
            );
        }
        _ => {}
    }
    Ok(())
}
