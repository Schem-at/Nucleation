//! Typed client stubs from an IO contract.
//!
//! The JSON Schema describes what a circuit accepts and returns. The Python and
//! TypeScript modules wrap the same types around `schem-bench serve`, which
//! keeps one simulated world alive and answers one JSON step per line. The
//! generated code uses only each language's standard library.

use super::{IoLayout, IoMapping, IoType};
use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fmt::Write;

/// What to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubLanguage {
    Python,
    TypeScript,
    JsonSchema,
}

impl StubLanguage {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "python" | "py" => Some(StubLanguage::Python),
            "typescript" | "ts" => Some(StubLanguage::TypeScript),
            "json-schema" | "jsonschema" | "json" => Some(StubLanguage::JsonSchema),
            _ => None,
        }
    }
}

/// The circuit a stub is generated for.
#[derive(Debug, Clone, Copy)]
pub struct StubSource<'a> {
    pub name: &'a str,
    pub about: &'a str,
    pub layout: &'a IoLayout,
}

/// Generate a client for `source`.
///
/// Errors on a port type with no JSON form, on names that collide once made
/// into identifiers, and on outputs TypeScript numbers cannot hold exactly.
pub fn generate(source: &StubSource, language: StubLanguage) -> Result<String, String> {
    match language {
        StubLanguage::Python => python(source),
        StubLanguage::TypeScript => typescript(source),
        StubLanguage::JsonSchema => Ok(format!("{:#}\n", json_schema(source)?)),
    }
}

fn sorted(ports: &HashMap<String, IoMapping>) -> BTreeMap<&str, &IoType> {
    ports
        .iter()
        .map(|(n, p)| (n.as_str(), &p.io_type))
        .collect()
}

/// Inclusive integer range of a type, when it is an integer.
fn integer_range(ty: &IoType) -> Option<(i128, i128)> {
    match ty {
        IoType::UnsignedInt { bits } => Some((0, (1i128 << (*bits).min(64)) - 1)),
        IoType::SignedInt { bits } => {
            let half = 1i128 << (*bits).clamp(1, 64).saturating_sub(1);
            Some((-half, half - 1))
        }
        _ => None,
    }
}

fn describe(ty: &IoType) -> String {
    match ty {
        IoType::Boolean => "one wire".to_string(),
        IoType::UnsignedInt { bits } => format!("unsigned, {bits} bits"),
        IoType::SignedInt { bits } => format!("signed, {bits} bits"),
        IoType::Float32 => "32-bit float".to_string(),
        IoType::Ascii { chars } => format!("up to {chars} ASCII characters"),
        IoType::BitArray { bits } => format!("{bits} separate wires"),
        IoType::Array { length, .. } => format!("{length} elements"),
        IoType::Matrix { rows, cols, .. } => format!("{rows} by {cols}"),
        other => format!("{other:?}"),
    }
}

// ------------------------------------------------------------- JSON Schema

fn schema_of(ty: &IoType) -> Result<Json, String> {
    let list =
        |items: Json, n: usize| json!({"type":"array","items":items,"minItems":n,"maxItems":n});
    let number = |n: i128| {
        u64::try_from(n)
            .map(Json::from)
            .unwrap_or_else(|_| Json::from(n as i64))
    };
    if let Some((min, max)) = integer_range(ty) {
        return Ok(json!({
            "type": "integer", "minimum": number(min), "maximum": number(max),
        }));
    }
    Ok(match ty {
        IoType::Boolean => json!({"type":"boolean"}),
        IoType::Float32 => json!({"type":"number"}),
        IoType::Ascii { chars } => {
            json!({"type":"string","maxLength":chars,"pattern":"^[\\x00-\\x7F]*$"})
        }
        IoType::BitArray { bits } => list(json!({"type":"boolean"}), *bits),
        IoType::Array {
            element_type,
            length,
        } => list(schema_of(element_type)?, *length),
        IoType::Matrix {
            element_type,
            rows,
            cols,
        } => list(list(schema_of(element_type)?, *cols), *rows),
        other => return Err(format!("{other:?} has no JSON form")),
    })
}

/// JSON Schema (2020-12) with `inputs`, `outputs`, and `$defs` for each.
pub fn json_schema(source: &StubSource) -> Result<Json, String> {
    let object = |ports: &HashMap<String, IoMapping>, all_required: bool| {
        let mut properties = Map::new();
        for (name, ty) in sorted(ports) {
            let mut schema = schema_of(ty).map_err(|e| format!("port `{name}`: {e}"))?;
            schema["description"] = describe(ty).into();
            properties.insert(name.to_string(), schema);
        }
        let mut object = json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        });
        if all_required {
            object["required"] = sorted(ports).into_keys().collect();
        }
        Ok::<_, String>(object)
    };
    Ok(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": source.name,
        "description": source.about,
        "type": "object",
        "properties": {
            "inputs": {"$ref": "#/$defs/Inputs"},
            "outputs": {"$ref": "#/$defs/Outputs"},
        },
        "$defs": {
            // An input left out keeps its level.
            "Inputs": object(&source.layout.inputs, false)?,
            "Outputs": object(&source.layout.outputs, true)?,
        },
    }))
}

// ------------------------------------------------------------- identifiers

/// `alu8` → `Alu8`, `d_flip_flop` → `DFlipFlop`.
fn pascal(name: &str) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric());
    let mut out: String = words
        .filter(|w| !w.is_empty())
        .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
        .collect();
    if !out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out.insert_str(0, "Circuit");
    }
    out
}

const PYTHON_RESERVED: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield", "self", "pulse", "wait",
];

fn python_name(port: &str) -> String {
    let mut name: String = port
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert(0, '_');
    }
    if PYTHON_RESERVED.contains(&name.as_str()) {
        name.push('_');
    }
    name
}

/// Port names with their Python spelling, rejecting two ports with one.
fn python_names<'a>(
    ports: &BTreeMap<&'a str, &IoType>,
) -> Result<BTreeMap<&'a str, String>, String> {
    let mut taken = HashMap::new();
    for port in ports.keys() {
        if let Some(other) = taken.insert(python_name(port), *port) {
            return Err(format!("ports `{other}` and `{port}` share a Python name"));
        }
    }
    Ok(taken.into_iter().map(|(py, port)| (port, py)).collect())
}

/// A string literal valid in both languages.
fn quoted(text: &str) -> String {
    Json::from(text).to_string()
}

/// Text safe inside a doc comment of either language.
fn comment(text: &str) -> String {
    text.replace('\\', "/")
        .replace("\"\"\"", "'''")
        .replace("*/", "* /")
        .replace(['\n', '\r'], " ")
}

// ------------------------------------------------------------------ Python

fn python_type(ty: &IoType) -> Result<String, String> {
    Ok(match ty {
        IoType::Boolean => "bool".into(),
        IoType::UnsignedInt { .. } | IoType::SignedInt { .. } => "int".into(),
        IoType::Float32 => "float".into(),
        IoType::Ascii { .. } => "str".into(),
        IoType::BitArray { .. } => "list[bool]".into(),
        IoType::Array { element_type, .. } => format!("list[{}]", python_type(element_type)?),
        IoType::Matrix { element_type, .. } => {
            format!("list[list[{}]]", python_type(element_type)?)
        }
        other => return Err(format!("{other:?} has no Python form")),
    })
}

fn python(source: &StubSource) -> Result<String, String> {
    let inputs = sorted(&source.layout.inputs);
    let outputs = sorted(&source.layout.outputs);
    let in_names = python_names(&inputs)?;
    let out_names = python_names(&outputs)?;
    let class = pascal(source.name);
    let mut fields = String::new();
    let mut build = String::new();
    for (port, ty) in &outputs {
        let name = &out_names[port];
        let _ = writeln!(
            fields,
            "    {name}: {}  # {}",
            python_type(ty)?,
            describe(ty)
        );
        let _ = writeln!(build, "            {name}=outputs[{}],", quoted(port));
    }
    let mut params = String::new();
    let mut levels = String::new();
    let mut ranges = String::new();
    for (port, ty) in &inputs {
        let name = &in_names[port];
        let _ = writeln!(
            params,
            "        {name}: Optional[{}] = None,",
            python_type(ty)?
        );
        let _ = writeln!(levels, "            {}: {name},", quoted(port));
        if let Some((min, max)) = integer_range(ty) {
            let _ = writeln!(ranges, "    {}: ({min}, {max}),", quoted(port));
        }
    }
    let about = comment(source.about);
    let name = quoted(source.name);
    Ok(format!(
        r#""""{class}: {about}

Generated by `schem-bench codegen`. Do not edit.
"""

from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from typing import Any, Dict, Optional, Sequence, Tuple

CIRCUIT = {name}

_RANGES: Dict[str, Tuple[int, int]] = {{
{ranges}}}


@dataclass(frozen=True)
class {class}Outputs:
{fields}

class {class}:
    """The circuit in one running world. Use as a context manager.

    `command` starts the runner; the path of the schematic is added to it.
    """

    def __init__(
        self,
        schematic: str,
        command: Sequence[str] = ("schem-bench", "serve"),
    ) -> None:
        self._process = subprocess.Popen(
            [*command, schematic],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        #: Ticks from the last stimulus to the last output change.
        self.settle_ticks = 0
        served = self._read()["circuit"]
        if served != CIRCUIT:
            self.close()
            raise ValueError(f"expected {{CIRCUIT}}, the schematic holds {{served}}")

    def step(
        self,
        *,
{params}        pulse: Optional[Dict[str, int]] = None,
        wait: Optional[int] = None,
    ) -> {class}Outputs:
        """Drive inputs, run, and read every output.

        An input left out keeps its level. `pulse` holds boolean inputs high for
        a number of ticks. `wait` runs exactly that many ticks; without it the
        circuit runs until nothing is scheduled.
        """
        levels: Dict[str, Any] = {{
{levels}        }}
        levels = {{k: v for k, v in levels.items() if v is not None}}
        for port, value in levels.items():
            low, high = _RANGES.get(port, (value, value))
            if not low <= value <= high:
                raise ValueError(f"{{port}}={{value}} is outside {{low}}..{{high}}")
        request: Dict[str, Any] = {{"in": levels}}
        if pulse:
            request["pulse"] = pulse
        if wait is not None:
            request["wait"] = wait
        outputs = self._request(request)["outputs"]
        return {class}Outputs(
{build}        )

    def reset(self) -> None:
        """Return to the saved state of the schematic."""
        self._request({{"reset": True}})

    def close(self) -> None:
        if self._process.stdin:
            self._process.stdin.close()
        self._process.wait()
        if self._process.stdout:
            self._process.stdout.close()

    def __enter__(self) -> "{class}":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def _request(self, message: Dict[str, Any]) -> Dict[str, Any]:
        assert self._process.stdin
        self._process.stdin.write(json.dumps(message) + "\n")
        self._process.stdin.flush()
        reply = self._read()
        self.settle_ticks = reply.get("settle_ticks", 0)
        return reply

    def _read(self) -> Dict[str, Any]:
        assert self._process.stdout
        line = self._process.stdout.readline()
        if not line:
            raise RuntimeError("the runner exited")
        reply: Dict[str, Any] = json.loads(line)
        if "error" in reply:
            raise RuntimeError(reply["error"])
        return reply
"#
    ))
}

// -------------------------------------------------------------- TypeScript

/// Bits a JavaScript number holds exactly.
const SAFE_BITS: usize = 53;

fn typescript_type(ty: &IoType, output: bool) -> Result<String, String> {
    Ok(match ty {
        IoType::Boolean => "boolean".into(),
        IoType::UnsignedInt { bits } | IoType::SignedInt { bits } if *bits > SAFE_BITS => {
            if output {
                return Err(format!(
                    "a TypeScript number cannot hold a {bits}-bit output exactly"
                ));
            }
            "bigint".into()
        }
        IoType::UnsignedInt { .. } | IoType::SignedInt { .. } | IoType::Float32 => "number".into(),
        IoType::Ascii { .. } => "string".into(),
        IoType::BitArray { .. } => "boolean[]".into(),
        IoType::Array { element_type, .. } => {
            format!("{}[]", typescript_type(element_type, output)?)
        }
        IoType::Matrix { element_type, .. } => {
            format!("{}[][]", typescript_type(element_type, output)?)
        }
        other => return Err(format!("{other:?} has no TypeScript form")),
    })
}

fn typescript(source: &StubSource) -> Result<String, String> {
    let class = pascal(source.name);
    let (mut inputs, mut outputs, mut ranges) = (String::new(), String::new(), String::new());
    let mut pulses = Vec::new();
    for (port, ty) in sorted(&source.layout.inputs) {
        let ts = typescript_type(ty, false).map_err(|e| format!("port `{port}`: {e}"))?;
        let _ = writeln!(
            inputs,
            "  /** {} */\n  {}?: {ts};",
            describe(ty),
            quoted(port)
        );
        if let Some((min, max)) = integer_range(ty) {
            let n = if ts == "bigint" { "n" } else { "" };
            let _ = writeln!(ranges, "  {}: [{min}{n}, {max}{n}],", quoted(port));
        }
        if *ty == IoType::Boolean {
            pulses.push(quoted(port));
        }
    }
    for (port, ty) in sorted(&source.layout.outputs) {
        let ts = typescript_type(ty, true).map_err(|e| format!("port `{port}`: {e}"))?;
        let _ = writeln!(
            outputs,
            "  /** {} */\n  {}: {ts};",
            describe(ty),
            quoted(port)
        );
    }
    let pulse = if pulses.is_empty() {
        "never".to_string()
    } else {
        pulses.join(" | ")
    };
    let about = comment(source.about);
    let name = quoted(source.name);
    Ok(format!(
        r#"/**
 * {class}: {about}
 *
 * Generated by `schem-bench codegen`. Do not edit.
 */

import {{ type ChildProcess, spawn }} from "node:child_process";
import {{ createInterface }} from "node:readline";

export const CIRCUIT = {name};

/** An input left out keeps its level. */
export interface {class}Inputs {{
{inputs}}}

export interface {class}Outputs {{
{outputs}}}

export interface {class}StepOptions {{
  /** Hold boolean inputs high for a number of ticks. */
  pulse?: Partial<Record<{pulse}, number>>;
  /** Run exactly this many ticks. Without it, run until nothing is scheduled. */
  wait?: number;
}}

const RANGES: Record<string, [number | bigint, number | bigint]> = {{
{ranges}}};

// deno-lint-ignore no-explicit-any
type Reply = Record<string, any>;

/** The circuit in one running world. Call `close()` when done. */
export class {class} {{
  /** Ticks from the last stimulus to the last output change. */
  settleTicks = 0;
  readonly #process: ChildProcess;
  readonly #waiting: {{ resolve: (r: Reply) => void; reject: (e: Error) => void }}[] = [];
  #failed?: Error;

  private constructor(command: string[], schematic: string) {{
    this.#process = spawn(command[0], [...command.slice(1), schematic], {{
      stdio: ["pipe", "pipe", "inherit"],
    }});
    const fail = (error: Error) => {{
      this.#failed = error;
      for (const waiter of this.#waiting.splice(0)) waiter.reject(error);
    }};
    this.#process.on("error", fail);
    createInterface({{ input: this.#process.stdout! }})
      .on("line", (line: string) => {{
        const reply: Reply = JSON.parse(line);
        const waiter = this.#waiting.shift();
        if (reply.error) waiter?.reject(new Error(reply.error));
        else waiter?.resolve(reply);
      }})
      .on("close", () => fail(new Error("the runner exited")));
  }}

  /** Start the runner. The path of the schematic is added to `command`. */
  static async open(
    schematic: string,
    command: string[] = ["schem-bench", "serve"],
  ): Promise<{class}> {{
    const client = new {class}(command, schematic);
    const {{ circuit }} = await client.#reply();
    if (circuit !== CIRCUIT) {{
      client.close();
      throw new Error(`expected ${{CIRCUIT}}, the schematic holds ${{circuit}}`);
    }}
    return client;
  }}

  /** Drive inputs, run, and read every output. */
  async step(
    inputs: {class}Inputs = {{}},
    options: {class}StepOptions = {{}},
  ): Promise<{class}Outputs> {{
    for (const [port, value] of Object.entries(inputs)) {{
      const range = RANGES[port];
      if (range && value !== undefined && !(value >= range[0] && value <= range[1])) {{
        throw new RangeError(`${{port}}=${{value}} is outside ${{range[0]}}..${{range[1]}}`);
      }}
    }}
    const reply = await this.#request({{ in: inputs, ...options }});
    this.settleTicks = reply.settle_ticks;
    return reply.outputs as {class}Outputs;
  }}

  /** Return to the saved state of the schematic. */
  async reset(): Promise<void> {{
    await this.#request({{ reset: true }});
  }}

  close(): void {{
    this.#process.stdin!.end();
  }}

  #reply(): Promise<Reply> {{
    if (this.#failed) return Promise.reject(this.#failed);
    return new Promise((resolve, reject) => this.#waiting.push({{ resolve, reject }}));
  }}

  #request(message: object): Promise<Reply> {{
    const reply = this.#reply();
    // JSON has no bigint; the runner reads decimal strings.
    const line = JSON.stringify(
      message,
      (_key, value) => typeof value === "bigint" ? value.toString() : value,
    );
    this.#process.stdin!.write(line + "\n");
    return reply;
  }}
}}
"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io_contract::{IoLayoutBuilder, LayoutFunction};

    fn layout(ports: &[(&str, bool, IoType, usize)]) -> IoLayout {
        let mut builder = IoLayoutBuilder::new();
        for (i, (name, input, ty, wires)) in ports.iter().enumerate() {
            let at = (0..*wires).map(|w| (w as i32, i as i32, 0)).collect();
            let kind = LayoutFunction::OneToOne;
            builder = if *input {
                builder.add_input(*name, ty.clone(), kind, at).unwrap()
            } else {
                builder.add_output(*name, ty.clone(), kind, at).unwrap()
            };
        }
        builder.build()
    }

    fn unsigned(bits: usize) -> IoType {
        IoType::UnsignedInt { bits }
    }

    fn stub(layout: &IoLayout, language: StubLanguage) -> Result<String, String> {
        let source = StubSource {
            name: "toy_cpu4",
            about: "Four bits */ of \"\"\"computer\\",
            layout,
        };
        generate(&source, language)
    }

    #[test]
    fn schema_states_ranges_and_required_outputs() {
        let layout = layout(&[
            ("a", true, unsigned(8), 8),
            ("clk", true, IoType::Boolean, 1),
            ("d", true, IoType::SignedInt { bits: 4 }, 4),
            ("y", false, unsigned(64), 64),
        ]);
        let text = stub(&layout, StubLanguage::JsonSchema).unwrap();
        let schema: Json = serde_json::from_str(&text).unwrap();
        let inputs = &schema["$defs"]["Inputs"];
        assert_eq!(inputs["properties"]["a"]["maximum"], json!(255));
        assert_eq!(inputs["properties"]["d"]["minimum"], json!(-8));
        assert_eq!(inputs["properties"]["clk"]["type"], json!("boolean"));
        assert!(inputs.get("required").is_none());
        let outputs = &schema["$defs"]["Outputs"];
        assert_eq!(outputs["required"], json!(["y"]));
        assert_eq!(outputs["properties"]["y"]["maximum"], json!(u64::MAX));
    }

    #[test]
    fn python_escapes_keywords_and_documentation() {
        let layout = layout(&[("in", true, unsigned(4), 4), ("out", false, unsigned(4), 4)]);
        let text = stub(&layout, StubLanguage::Python).unwrap();
        assert!(text.contains("class ToyCpu4:"));
        assert!(text.contains("in_: Optional[int] = None"));
        assert!(text.contains("\"in\": in_"));
        assert!(text.contains("\"in\": (0, 15)"));
        assert_eq!(text.matches("\"\"\"").count() % 2, 0);
    }

    #[test]
    fn colliding_python_names_are_an_error() {
        let layout = layout(&[
            ("a.b", true, IoType::Boolean, 1),
            ("a_b", true, IoType::Boolean, 1),
        ]);
        assert!(stub(&layout, StubLanguage::Python).is_err());
    }

    #[test]
    fn typescript_never_rounds() {
        let wide_in = layout(&[("prog", true, unsigned(64), 64)]);
        let text = stub(&wide_in, StubLanguage::TypeScript).unwrap();
        assert!(text.contains("\"prog\"?: bigint;"));
        assert!(text.contains("\"prog\": [0n, 18446744073709551615n]"));
        let wide_out = layout(&[("y", false, unsigned(64), 64)]);
        assert!(stub(&wide_out, StubLanguage::TypeScript).is_err());
    }
}
