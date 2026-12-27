//! Skills over MCP (`io.modelcontextprotocol/skills`, SEP-2640).
//!
//! Exposes curated Nucleation playbooks (`redstone-hdl`, `mc-tick-debug`, `voxel-studio`,
//! `code-mode`, `slimestone`) via `skills/list`, `skills/get`, `resources/read` (`skill://...`), and
//! `resources/directory/read`.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// One embedded file inside a skill directory.
#[derive(Clone, Copy, Debug)]
pub struct SkillFile {
    /// Relative path inside the skill folder (e.g. `"SKILL.md"`, `"examples/dataloop.js"`).
    pub rel_path: &'static str,
    pub mime_type: &'static str,
    pub content: &'static str,
}

/// One embedded Agent Skill packaged with `nucleation-mcp`.
#[derive(Clone, Copy, Debug)]
pub struct SkillEntry {
    pub name: &'static str,
    pub description: &'static str,
    pub files: &'static [SkillFile],
}

const REDSTONE_HDL_FILES: &[SkillFile] = &[
    SkillFile {
        rel_path: "SKILL.md",
        mime_type: "text/markdown",
        content: include_str!("../skills/redstone-hdl/SKILL.md"),
    },
    SkillFile {
        rel_path: "REFERENCE.md",
        mime_type: "text/markdown",
        content: include_str!("../skills/redstone-hdl/REFERENCE.md"),
    },
    SkillFile {
        rel_path: "examples/branch-and-timing.js",
        mime_type: "text/javascript",
        content: include_str!("../skills/redstone-hdl/examples/branch-and-timing.js"),
    },
];

const MC_TICK_DEBUG_FILES: &[SkillFile] = &[SkillFile {
    rel_path: "SKILL.md",
    mime_type: "text/markdown",
    content: include_str!("../skills/mc-tick-debug/SKILL.md"),
}];

const VOXEL_STUDIO_FILES: &[SkillFile] = &[SkillFile {
    rel_path: "SKILL.md",
    mime_type: "text/markdown",
    content: include_str!("../skills/voxel-studio/SKILL.md"),
}];

const CODE_MODE_FILES: &[SkillFile] = &[
    SkillFile {
        rel_path: "SKILL.md",
        mime_type: "text/markdown",
        content: include_str!("../skills/code-mode/SKILL.md"),
    },
    SkillFile {
        rel_path: "examples/dataloop.js",
        mime_type: "text/javascript",
        content: include_str!("../skills/code-mode/examples/dataloop.js"),
    },
];

const SLIMESTONE_FILES: &[SkillFile] = &[
    SkillFile {
        rel_path: "SKILL.md",
        mime_type: "text/markdown",
        content: include_str!("../skills/slimestone/SKILL.md"),
    },
    SkillFile {
        rel_path: "REFERENCE.md",
        mime_type: "text/markdown",
        content: include_str!("../skills/slimestone/REFERENCE.md"),
    },
    SkillFile {
        rel_path: "recipes/first-flight.js",
        mime_type: "text/javascript",
        content: include_str!("../skills/slimestone/recipes/first-flight.js"),
    },
    SkillFile {
        rel_path: "recipes/shuttle.js",
        mime_type: "text/javascript",
        content: include_str!("../skills/slimestone/recipes/shuttle.js"),
    },
    SkillFile {
        rel_path: "recipes/repair.js",
        mime_type: "text/javascript",
        content: include_str!("../skills/slimestone/recipes/repair.js"),
    },
];

/// All embedded Nucleation skills.
pub const SKILLS: &[SkillEntry] = &[
    SkillEntry {
        name: "redstone-hdl",
        description: "Plan physical layouts, route grouped buses, protect branch taps and match glass riser and spiral drop timing in Nucleation.",
        files: REDSTONE_HDL_FILES,
    },
    SkillEntry {
        name: "mc-tick-debug",
        description: "Simulate, step, poke levers/buses, trace dead nets, and verify clocked redstone circuits in Nucleation's vanilla-accurate mc-tick engine.",
        files: MC_TICK_DEBUG_FILES,
    },
    SkillEntry {
        name: "voxel-studio",
        description: "Load, inspect, edit, diff, transform, and export Minecraft schematics (.schem, .litematic, .snbt, .png, .glb, .usdz) with full undo/checkpoint support.",
        files: VOXEL_STUDIO_FILES,
    },
    SkillEntry {
        name: "code-mode",
        description: "Write compact, atomic sandboxed JavaScript (`exec`) scripts against Nucleation's live in-process `nuc` SDK to orchestrate multi-bit wiring, loops, and multi-cycle simulations in one turn.",
        files: CODE_MODE_FILES,
    },
    SkillEntry {
        name: "slimestone",
        description: "Design, place, test-fly and debug slime and honey flying machines: push limits, adhesion, observer timing, verified engine modules and return stations with `nuc.slime.*`.",
        files: SLIMESTONE_FILES,
    },
];

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn skill_digest(skill: &SkillEntry) -> String {
    let mut hasher = Sha256::new();
    for f in skill.files {
        hasher.update(f.rel_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(f.content.as_bytes());
        hasher.update(b"\0");
    }
    let digest = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Handle `skills/list` (SEP-2640).
pub fn handle_skills_list() -> Value {
    let items: Vec<Value> = SKILLS
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "description": s.description,
                "uri": format!("skill://{}/SKILL.md", s.name),
                "baseUri": format!("skill://{}/", s.name),
                "digest": format!("sha256:{}", skill_digest(s)),
                "fileCount": s.files.len()
            })
        })
        .collect();
    json!({ "skills": items })
}

/// Handle `skills/get` (`params: { uri | name }`).
pub fn handle_skills_get(params: Option<&Value>) -> Result<Value, String> {
    let key = params
        .and_then(|p| {
            p.get("name")
                .and_then(Value::as_str)
                .or_else(|| p.get("uri").and_then(Value::as_str))
        })
        .ok_or_else(|| "skills/get requires `name` or `uri`".to_string())?;
    let name = key
        .strip_prefix("skill://")
        .unwrap_or(key)
        .split('/')
        .next()
        .unwrap_or(key);
    let skill = SKILLS
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("unknown skill: {key}"))?;
    let files: Vec<Value> = skill
        .files
        .iter()
        .map(|f| {
            json!({
                "uri": format!("skill://{}/{}", skill.name, f.rel_path),
                "path": f.rel_path,
                "mimeType": f.mime_type,
                "size": f.content.len(),
                "digest": format!("sha256:{}", sha256_hex(f.content.as_bytes()))
            })
        })
        .collect();
    Ok(json!({
        "name": skill.name,
        "description": skill.description,
        "uri": format!("skill://{}/SKILL.md", skill.name),
        "baseUri": format!("skill://{}/", skill.name),
        "digest": format!("sha256:{}", skill_digest(skill)),
        "files": files
    }))
}

/// List all `skill://` files as standard MCP resources (also makes `openai/mcpfs` mount them cleanly!).
pub fn skill_resources() -> Vec<Value> {
    let mut out = Vec::new();
    for s in SKILLS {
        for f in s.files {
            out.push(json!({
                "uri": format!("skill://{}/{}", s.name, f.rel_path),
                "name": format!("{}/{}", s.name, f.rel_path),
                "description": s.description,
                "mimeType": f.mime_type
            }));
        }
    }
    out
}

/// Read a `skill://<name>/<rel_path>` resource.
pub fn read_skill_uri(uri: &str) -> Option<Value> {
    let rest = uri.strip_prefix("skill://")?;
    let (name, rel) = rest.split_once('/')?;
    let rel = if rel.is_empty() { "SKILL.md" } else { rel };
    let skill = SKILLS.iter().find(|s| s.name == name)?;
    let file = skill.files.iter().find(|f| f.rel_path == rel)?;
    Some(json!({
        "contents": [{
            "uri": uri,
            "mimeType": file.mime_type,
            "text": file.content
        }]
    }))
}

/// Handle `resources/directory/read` for `skill://` directories (`directoryRead: true`).
pub fn read_skill_directory(uri: &str) -> Option<Value> {
    let rest = uri.strip_prefix("skill://")?;
    let trimmed = rest.trim_matches('/');
    if trimmed.is_empty() {
        let entries: Vec<Value> = SKILLS
            .iter()
            .map(|s| {
                json!({
                    "uri": format!("skill://{}/", s.name),
                    "name": s.name,
                    "kind": "directory"
                })
            })
            .collect();
        return Some(json!({ "entries": entries }));
    }
    let (name, sub) = trimmed.split_once('/').unwrap_or((trimmed, ""));
    let skill = SKILLS.iter().find(|s| s.name == name)?;
    let prefix = if sub.is_empty() {
        String::new()
    } else {
        format!("{sub}/")
    };
    let entries: Vec<Value> = skill
        .files
        .iter()
        .filter(|f| f.rel_path.starts_with(&prefix))
        .map(|f| {
            json!({
                "uri": format!("skill://{}/{}", skill.name, f.rel_path),
                "name": f.rel_path.strip_prefix(&prefix).unwrap_or(f.rel_path),
                "kind": "file",
                "mimeType": f.mime_type,
                "size": f.content.len()
            })
        })
        .collect();
    Some(json!({ "entries": entries }))
}
