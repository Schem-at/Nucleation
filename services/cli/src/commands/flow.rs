//! `nucleation flow` — inspect, pack, and execute Flow graphs (`.flow` ZIP
//! bundles and `.json` v1/v2 flows) directly from the CLI.
//!
//! `inspect` runs 100% natively in Rust (reading `.flow` PKZIP bundles and
//! `.json` graphs directly). `run` / `pack` execute the portable `@flow/runtime`
//! bundle (`flow-cli.mjs`) via `bun` or `node`, forwarding stdin/stdout so Unix
//! pipelines work seamlessly:
//!
//! ```text
//! nucleation flow inspect tower.flow [--json]
//! nucleation flow tower.flow -i height=12 -o tower.schem
//! nucleation flow tower.flow -o - --to schem | nucleation mesh - -o tower.glb
//! ```

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn flow_usage_and_exit(code: i32) -> ! {
    eprintln!(
        "usage: nucleation flow [run|inspect|pack] <file.flow|file.json|-> [options]\n\
         \n\
         Subcommands:\n\
         \x20 run <file>       Execute a Flow graph (default when omitted)\n\
         \x20 inspect <file>   Inspect inputs, outputs, nodes, and assets (native Rust, no JS runtime)\n\
         \x20 pack <in> -o <out.flow>  Pack a .json flow into a portable .flow ZIP bundle\n\
         \n\
         Options:\n\
         \x20 -i, --input KEY=VALUE     Set a flow input (prefix @path to load a file)\n\
         \x20     --input-file K=PATH   Load a file from disk into input K\n\
         \x20 -o, --out PATH            Write the flow's output to PATH (or '-' for stdout)\n\
         \x20     --output-key NAME     Which output -o writes when the flow has several\n\
         \x20     --out-dir DIR         Write all named outputs into DIR\n\
         \x20     --to, --format FMT    Output format (schem|litematic|mcstructure|snapshot|png|mcfunction|json|txt|zip)\n\
         \x20     --trace               Include per-node timings in --json output\n\
         \x20     --json                Emit machine-readable JSON summary\n\
         \x20     --timeout MS          Execution timeout in milliseconds (default: 30000)\n\
         \x20     --runtime PATH        Explicit path to @flow/runtime's flow-cli.mjs\n\
         \x20     --nucleation PATH     Explicit path to nucleation ESM entrypoint\n\
         \x20 -h, --help                Show this help"
    );
    std::process::exit(code);
}

/// Minimal pure-Rust PKZIP reader supporting STORE (method 0) `.flow` bundles
/// without pulling any extra archive dependency into `nucleation-cli`.
fn read_zip_store_entries(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut entries = BTreeMap::new();
    let mut pos = 0usize;
    while pos + 4 <= bytes.len() {
        let sig = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        if sig == 0x0201_4b50 || sig == 0x0605_4b50 {
            break; // Central directory / EOCD reached
        }
        if sig != 0x0403_4b50 {
            return Err(format!("invalid PKZIP header at offset {pos}"));
        }
        if pos + 30 > bytes.len() {
            return Err("truncated PKZIP local file header".into());
        }
        let method = u16::from_le_bytes([bytes[pos + 8], bytes[pos + 9]]);
        let comp_size = u32::from_le_bytes([
            bytes[pos + 18],
            bytes[pos + 19],
            bytes[pos + 20],
            bytes[pos + 21],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 26], bytes[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| "PKZIP entry size overflow".to_string())?;
        if data_end > bytes.len() {
            return Err("truncated PKZIP entry payload".into());
        }
        if method != 0 {
            return Err(format!(
                "unsupported PKZIP compression method {method} in .flow bundle (expected STORE=0)"
            ));
        }
        let name = String::from_utf8_lossy(&bytes[name_start..name_start + name_len]).into_owned();
        entries.insert(name, bytes[data_start..data_end].to_vec());
        pos = data_end;
    }
    Ok(entries)
}

fn is_zip_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04"
}

fn read_input_bytes(path: &str) -> Result<Vec<u8>, String> {
    if path == "-" {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed to read stdin: {e}"))?;
        Ok(buf)
    } else {
        std::fs::read(path).map_err(|e| format!("failed to read '{path}': {e}"))
    }
}

fn inspect_flow_bytes(bytes: &[u8]) -> Result<Value, String> {
    let (json_bytes, zip_assets): (Vec<u8>, Vec<(String, usize)>) = if is_zip_bytes(bytes) {
        let entries = read_zip_store_entries(bytes)?;
        let flow_json = entries
            .get("flow.json")
            .ok_or_else(|| ".flow bundle is missing flow.json".to_string())?
            .clone();
        let assets = entries
            .iter()
            .filter(|(k, _)| k.starts_with("assets/"))
            .map(|(k, v)| (k.clone(), v.len()))
            .collect();
        (flow_json, assets)
    } else {
        (bytes.to_vec(), Vec::new())
    };

    let doc: Value =
        serde_json::from_slice(&json_bytes).map_err(|e| format!("invalid flow JSON: {e}"))?;
    let nodes = doc
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "flow JSON is missing a `nodes` array".to_string())?;
    let edges = doc
        .get("edges")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);

    let name = doc
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .or_else(|| doc.get("name").and_then(Value::as_str))
        .unwrap_or("Untitled Flow");
    let description = doc
        .pointer("/metadata/description")
        .and_then(Value::as_str)
        .or_else(|| doc.get("description").and_then(Value::as_str));
    let schema_version = doc
        .pointer("/metadata/schemaVersion")
        .and_then(Value::as_u64)
        .unwrap_or(1);

    let mut node_types: BTreeMap<String, usize> = BTreeMap::new();
    let mut inputs: Vec<Value> = Vec::new();
    let mut outputs: Vec<Value> = Vec::new();
    let mut assets: Vec<Value> = Vec::new();

    for node in nodes {
        let ntype = node
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        *node_types.entry(ntype.to_string()).or_default() += 1;
        let id = node.get("id").and_then(Value::as_str).unwrap_or("");
        let data = node.get("data").unwrap_or(&Value::Null);
        let label = data
            .get("inputName")
            .and_then(Value::as_str)
            .or_else(|| data.get("label").and_then(Value::as_str))
            .unwrap_or(id);

        if matches!(
            ntype,
            "input"
                | "static_input"
                | "file_input"
                | "number_input"
                | "text_input"
                | "boolean_input"
                | "select_input"
                | "schematic_input"
        ) && !data
            .get("isConstant")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let kind = data
                .get("dataType")
                .and_then(Value::as_str)
                .or_else(|| data.get("inputType").and_then(Value::as_str))
                .unwrap_or_else(|| ntype.strip_suffix("_input").unwrap_or("string"));
            inputs.push(json!({
                "id": id,
                "name": label,
                "type": kind,
                "defaultValue": data.get("value").cloned().unwrap_or(Value::Null),
            }));
        } else if matches!(ntype, "output" | "file_output" | "schematic_output") {
            outputs.push(json!({
                "id": id,
                "name": label,
                "kind": "output",
                "format": data.get("format").cloned().unwrap_or(Value::Null),
            }));
        } else if ntype == "export" {
            outputs.push(json!({
                "id": id,
                "name": data.get("filename").and_then(Value::as_str).unwrap_or(label),
                "kind": "export",
                "format": data.get("format").and_then(Value::as_str).unwrap_or("schem"),
            }));
        } else if ntype == "asset" {
            assets.push(json!({
                "id": id,
                "label": label,
                "kind": data.get("kind").and_then(Value::as_str).unwrap_or("bytes"),
                "filename": data.get("filename").cloned().unwrap_or(Value::Null),
            }));
        }
    }

    Ok(json!({
        "name": name,
        "description": description,
        "schemaVersion": schema_version,
        "bundle": is_zip_bytes(bytes),
        "nodeCount": nodes.len(),
        "edgeCount": edges,
        "nodeTypes": node_types,
        "inputs": inputs,
        "outputs": outputs,
        "assets": assets,
        "bundleAssets": zip_assets.into_iter().map(|(path, size)| json!({"path": path, "bytes": size})).collect::<Vec<_>>(),
    }))
}

fn print_inspection(info: &Value, json_mode: bool) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(info).unwrap_or_else(|_| "{}".into())
        );
        return;
    }
    let name = info["name"].as_str().unwrap_or("Untitled Flow");
    let ver = info["schemaVersion"].as_u64().unwrap_or(1);
    let kind = if info["bundle"].as_bool().unwrap_or(false) {
        ".flow bundle"
    } else {
        "JSON flow"
    };
    println!("{name} ({kind}, schema v{ver})");
    if let Some(desc) = info["description"].as_str() {
        if !desc.is_empty() {
            println!("  {desc}");
        }
    }
    println!(
        "  nodes: {}, edges: {}",
        info["nodeCount"].as_u64().unwrap_or(0),
        info["edgeCount"].as_u64().unwrap_or(0)
    );
    if let Some(inputs) = info["inputs"].as_array() {
        if !inputs.is_empty() {
            println!("  inputs:");
            for inp in inputs {
                println!(
                    "    - {} ({}) = {}",
                    inp["name"].as_str().unwrap_or(""),
                    inp["type"].as_str().unwrap_or("any"),
                    inp["defaultValue"]
                );
            }
        }
    }
    if let Some(outputs) = info["outputs"].as_array() {
        if !outputs.is_empty() {
            println!("  outputs:");
            for out in outputs {
                let fmt = out["format"]
                    .as_str()
                    .map(|f| format!(" .{f}"))
                    .unwrap_or_default();
                println!(
                    "    - {} ({}{})",
                    out["name"].as_str().unwrap_or(""),
                    out["kind"].as_str().unwrap_or("output"),
                    fmt
                );
            }
        }
    }
    if let Some(assets) = info["bundleAssets"].as_array() {
        if !assets.is_empty() {
            println!("  bundled assets: {}", assets.len());
            for a in assets {
                println!(
                    "    - {} ({} bytes)",
                    a["path"].as_str().unwrap_or(""),
                    a["bytes"].as_u64().unwrap_or(0)
                );
            }
        }
    }
}

fn find_flow_runtime(explicit: Option<&str>) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(env_path) = std::env::var("NUCLEATION_FLOW_RUNTIME") {
        if !env_path.is_empty() {
            candidates.push(PathBuf::from(env_path));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("flow-cli.mjs"));
            candidates.push(dir.join("../share/nucleation/flow-cli.mjs"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("packages/runtime/dist/flow-cli.mjs"));
        candidates.push(cwd.join("flow/packages/runtime/dist/flow-cli.mjs"));
        candidates.push(cwd.join("../flow/packages/runtime/dist/flow-cli.mjs"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        candidates.push(h.join(".nucleation/flow-cli.mjs"));
        candidates.push(h.join(".local/share/nucleation/flow-cli.mjs"));
    }

    for path in &candidates {
        if path.is_file() {
            return Ok(path.clone());
        }
    }

    Err(format!(
        "could not locate @flow/runtime CLI bundle (`flow-cli.mjs`).\n\
         Build it with `bun run --filter @flow/runtime build` and either:\n\
         \x20 - pass `--runtime /path/to/flow-cli.mjs`,\n\
         \x20 - set `NUCLEATION_FLOW_RUNTIME=/path/to/flow-cli.mjs`, or\n\
         \x20 - copy `packages/runtime/dist/*` into `~/.nucleation/`."
    ))
}

fn find_js_engine() -> Result<&'static str, String> {
    for bin in ["bun", "node"] {
        if Command::new(bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return Ok(bin);
        }
    }
    Err("`nucleation flow run` requires `bun` or `node` on PATH (use `nucleation flow inspect` for zero-dependency inspection)".into())
}

fn find_nucleation_esm(explicit: Option<&str>, runtime_path: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(env_p) = std::env::var("NUCLEATION_MODULE") {
        if !env_p.is_empty() {
            candidates.push(PathBuf::from(env_p));
        }
    }
    if let Some(rt_dir) = runtime_path.parent() {
        candidates.push(rt_dir.join("nucleation/index.bundle.mjs"));
        candidates.push(rt_dir.join("nucleation/index.mjs"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("dist/npm/index.bundle.mjs"));
        candidates.push(cwd.join("dist/npm/index.mjs"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub(crate) fn flow_main(args: impl Iterator<Item = String>) {
    let raw: Vec<String> = args.collect();
    if raw.is_empty() || raw.iter().any(|a| a == "-h" || a == "--help") {
        flow_usage_and_exit(if raw.is_empty() { 2 } else { 0 });
    }

    // Determine optional subcommand (`inspect`, `run`, `pack`) or default to `run`
    let (subcmd, rest): (&str, &[String]) = match raw[0].as_str() {
        "inspect" | "run" | "pack" => (raw[0].as_str(), &raw[1..]),
        _ => ("run", &raw[..]),
    };

    let mut file_path: Option<String> = None;
    let mut runtime_override: Option<String> = None;
    let mut nucleation_override: Option<String> = None;
    let mut json_mode = false;
    let mut out_path: Option<String> = None;
    let mut forwarded: Vec<String> = Vec::new();

    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        let next = |idx: &mut usize| -> String {
            if *idx + 1 >= rest.len() {
                eprintln!("nucleation flow: missing value for {arg}");
                flow_usage_and_exit(2);
            }
            *idx += 1;
            rest[*idx].clone()
        };
        match arg {
            "--runtime" => runtime_override = Some(next(&mut i)),
            "--nucleation" => nucleation_override = Some(next(&mut i)),
            "--json" => {
                json_mode = true;
                forwarded.push("--json".into());
            }
            "--to" | "-f" | "--format" => {
                let v = next(&mut i);
                forwarded.push("--format".into());
                forwarded.push(v);
            }
            "-o" | "--out" => {
                let v = next(&mut i);
                out_path = Some(v.clone());
                if subcmd != "pack" {
                    forwarded.push("--out".into());
                    forwarded.push(v);
                }
            }
            "-i" | "--input" | "--input-file" | "--out-dir" | "--output-key" | "--timeout" | "--pack" => {
                let v = next(&mut i);
                forwarded.push(arg.into());
                forwarded.push(v);
            }
            "--trace" => forwarded.push("--trace".into()),
            other if !other.starts_with('-') || other == "-" => {
                if file_path.is_none() {
                    file_path = Some(other.to_string());
                } else {
                    eprintln!("nucleation flow: unexpected argument '{other}'");
                    flow_usage_and_exit(2);
                }
            }
            other => {
                eprintln!("nucleation flow: unknown option '{other}'");
                flow_usage_and_exit(2);
            }
        }
        i += 1;
    }

    let Some(target) = file_path else {
        flow_usage_and_exit(2);
    };

    if subcmd == "inspect" {
        match read_input_bytes(&target).and_then(|b| inspect_flow_bytes(&b)) {
            Ok(info) => {
                print_inspection(&info, json_mode);
                return;
            }
            Err(e) => {
                eprintln!("nucleation flow inspect: {e}");
                std::process::exit(1);
            }
        }
    }

    let runtime = match find_flow_runtime(runtime_override.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("nucleation flow: {e}");
            std::process::exit(2);
        }
    };
    let engine = match find_js_engine() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("nucleation flow: {e}");
            std::process::exit(2);
        }
    };

    let mut cmd = Command::new(engine);
    cmd.arg(&runtime).arg(&target);
    if subcmd == "pack" {
        let Some(dest) = out_path else {
            eprintln!("nucleation flow pack: requires -o <out.flow>");
            flow_usage_and_exit(2);
        };
        cmd.arg("--pack").arg(dest);
    }
    if let Some(nuc_path) = find_nucleation_esm(nucleation_override.as_deref(), &runtime) {
        cmd.arg("--nucleation").arg(nuc_path);
    }
    for f in forwarded {
        cmd.arg(f);
    }

    let status = match cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(s) => s,
        Err(e) => {
            eprintln!("nucleation flow: failed to launch `{engine}`: {e}");
            std::process::exit(1);
        }
    };
    std::process::exit(status.code().unwrap_or(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in entries {
            let nb = name.as_bytes();
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
            out.extend_from_slice(&0u32.to_le_bytes()); // time/date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc (unchecked in inspect)
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(nb);
            out.extend_from_slice(data);
        }
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out
    }

    #[test]
    fn inspects_json_and_flow_zip_bundles_natively() {
        let flow_json = serde_json::to_vec(&json!({
            "metadata": { "name": "Test Castle", "schemaVersion": 2 },
            "nodes": [
                { "id": "in1", "type": "input", "data": { "label": "height", "dataType": "number", "value": 10 } },
                { "id": "s1", "type": "script", "data": { "label": "Build", "code": "return 1;" } },
                { "id": "e1", "type": "export", "data": { "filename": "castle", "format": "schem" } }
            ],
            "edges": [
                { "source": "in1", "target": "s1" },
                { "source": "s1", "target": "e1" }
            ]
        }))
        .unwrap();

        let from_json = inspect_flow_bytes(&flow_json).unwrap();
        assert_eq!(from_json["name"], "Test Castle");
        assert_eq!(from_json["bundle"], false);
        assert_eq!(from_json["nodeCount"], 3);
        assert_eq!(from_json["inputs"][0]["name"], "height");
        assert_eq!(from_json["outputs"][0]["format"], "schem");

        let zip = make_store_zip(&[
            ("flow.json", &flow_json),
            ("assets/ref.png", b"\x89PNG\r\n\x1a\n"),
        ]);
        let from_zip = inspect_flow_bytes(&zip).unwrap();
        assert_eq!(from_zip["name"], "Test Castle");
        assert_eq!(from_zip["bundle"], true);
        assert_eq!(from_zip["bundleAssets"].as_array().unwrap().len(), 1);
        assert_eq!(from_zip["bundleAssets"][0]["path"], "assets/ref.png");
    }
}
