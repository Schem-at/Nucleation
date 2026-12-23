//! `blockpedia.*` domain — offline Minecraft blockstate property & redstone physics lookup.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::registry::{OpRegistry, OpSpec};

/// Look up one block by id (accepting `"repeater"` or `"minecraft:repeater"`).
pub fn lookup_block_json(raw_id: &str) -> Result<Value, String> {
    let id = if raw_id.contains(':') {
        raw_id.to_string()
    } else {
        format!("minecraft:{raw_id}")
    };
    let facts = nucleation::blockpedia::get_block(&id)
        .ok_or_else(|| format!("unknown Minecraft block {id:?}"))?;
    let props: serde_json::Map<String, Value> = facts
        .properties
        .iter()
        .map(|(k, vals)| (k.to_string(), json!(vals)))
        .collect();
    let defaults: serde_json::Map<String, Value> = facts
        .default_state
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    Ok(json!({
        "id": facts.id,
        "kind": facts.kind,
        "transparent": facts.transparent,
        "redstone_conductor": facts.redstone_conductor(),
        "requires_support": facts.requires_support(),
        "emit_light": facts.emit_light,
        "is_full_cube": facts.is_full_cube(),
        "properties": Value::Object(props),
        "default_state": Value::Object(defaults)
    }))
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "blockpedia",
        "Offline Minecraft blockstate schemas, valid property values, transparency, and redstone conductivity facts.",
    );

    reg.register(OpSpec {
        name: "blockpedia.lookup",
        domain: "blockpedia",
        summary: "Look up valid blockstate properties, defaults, and redstone physics for a Minecraft block ID.",
        tags: &["blockpedia", "blockstate", "redstone", "properties"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["block"],
            "properties": {
                "block": { "type": "string", "description": "Block id such as 'minecraft:repeater' or 'comparator'" }
            }
        }),
        ts_sig: "(args: { block: string }): { id: string; transparent: boolean; redstone_conductor: boolean; properties: Record<string, string[]>; default_state: Record<string, string> }",
        handler: Arc::new(|_sessions, _ws_id, args| {
            let block = args
                .get("block")
                .and_then(Value::as_str)
                .ok_or("missing string `block`")?;
            lookup_block_json(block)
        }),
    });
}
