//! End-to-end integration tests for the `mc-lab-cli --serve` JSONL worker bridge.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn send_req(
    stdin: &mut impl Write,
    reader: &mut BufReader<impl std::io::Read>,
    payload: Value,
) -> Value {
    serde_json::to_writer(&mut *stdin, &payload).expect("write json");
    stdin.write_all(b"\n").expect("write newline");
    stdin.flush().expect("flush");
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read response");
    assert!(n > 0, "unexpected EOF from mc-lab-cli");
    serde_json::from_str(&line).expect("parse response json")
}

fn repeater_chain_circuit() -> Value {
    json!({
        "blocks": [
            {"pos": [1, 0, 1], "state": "minecraft:stone"},
            {"pos": [2, 0, 1], "state": "minecraft:stone"},
            {"pos": [3, 0, 1], "state": "minecraft:stone"},
            {"pos": [4, 0, 1], "state": "minecraft:stone"},
            {"pos": [5, 0, 1], "state": "minecraft:stone"},
            {"pos": [1, 1, 1], "state": "minecraft:lever[face=floor,facing=east,powered=false]"},
            {"pos": [2, 1, 1], "state": "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"},
            {"pos": [3, 1, 1], "state": "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"},
            {"pos": [4, 1, 1], "state": "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"},
            {"pos": [5, 1, 1], "state": "minecraft:redstone_lamp[lit=false]"}
        ],
        "bounds": {"min": [0, 0, 0], "max": [6, 2, 2]},
        "origin": [0, 0, 0]
    })
}

fn dropper_catch_circuit() -> Value {
    let mut blocks = Vec::new();
    for x in 0..=5 {
        for z in 0..=4 {
            blocks.push(json!({"pos": [x, 0, z], "state": "minecraft:stone"}));
        }
    }
    blocks.push(json!({"pos": [0, 1, 2], "state": "minecraft:stone"}));
    blocks.push(json!({"pos": [0, 2, 2], "state": "minecraft:lever[face=floor,facing=east,powered=false]"}));
    blocks.push(json!({"pos": [1, 2, 2], "state": "minecraft:dropper[facing=east,triggered=false]"}));
    blocks.push(json!({"pos": [3, 1, 2], "state": "minecraft:hopper[enabled=true,facing=down]"}));

    json!({
        "blocks": blocks,
        "bounds": {"min": [0, 0, 0], "max": [5, 4, 4]},
        "origin": [0, 0, 0],
        "inventories": [
            {
                "pos": [1, 2, 2],
                "slots": 9,
                "stacks": [{"slot": 0, "id": "minecraft:white_shulker_box", "count": 1}]
            },
            {
                "pos": [3, 1, 2],
                "slots": 5,
                "stacks": [],
                "ticker": true
            }
        ]
    })
}

#[test]
fn mc_lab_cli_serve_handles_info_eval_evolve_and_fuzz() {
    let bin = env!("CARGO_BIN_EXE_mc-lab-cli");
    let mut child = Command::new(bin)
        .arg("--serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mc-lab-cli --serve");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 1. info
    let info = send_req(&mut stdin, &mut reader, json!({"id": 1, "cmd": "info"}));
    assert_eq!(info["ok"], true);
    assert_eq!(info["id"], 1);
    assert!(info["result"]["cpu_threads"].as_u64().unwrap() >= 1);
    assert_eq!(info["result"]["gpu_compiled"], cfg!(feature = "gpu"));

    // 2. eval_batch (combinational input vectors)
    let circuit = repeater_chain_circuit();
    let comb = send_req(
        &mut stdin,
        &mut reader,
        json!({
            "id": 2,
            "cmd": "eval_batch",
            "circuit": circuit,
            "input_vectors": [[0], [1], [1], [0]],
            "ticks": 20
        }),
    );
    assert_eq!(comb["ok"], true, "comb response: {comb}");
    assert_eq!(comb["result"]["batch_size"], 4);
    assert_eq!(
        comb["result"]["outputs"],
        json!([[false], [true], [true], [false]])
    );

    // 3. eval_batch (delay-gene population matrix with 8-tick deadline)
    // Alleles 0 => delay=1 (3*2=6gt <= 8gt PASS), alleles 3 => delay=4 (3*8=24gt > 8gt FAIL)
    let pop = send_req(
        &mut stdin,
        &mut reader,
        json!({
            "id": 3,
            "cmd": "eval_batch",
            "circuit": circuit,
            "population": [
                [0, 0, 0],
                [3, 3, 3],
                [0, 1, 0]
            ],
            "timed_inputs": [{"tick": 0, "input_index": 0, "powered": true}],
            "expected_outputs": [{"output_index": 0, "expected_on": true}],
            "ticks": 8,
            "require_settle": true
        }),
    );
    assert_eq!(pop["ok"], true, "pop response: {pop}");
    assert_eq!(pop["result"]["passed"], json!([true, false, true]));
    assert_eq!(pop["result"]["passed_count"], 2);

    // 4. eval_batch automatic fallback to pooled mc-tick on dynamic piston/dropper circuit
    let dyn_eval = send_req(
        &mut stdin,
        &mut reader,
        json!({
            "id": 4,
            "cmd": "eval_batch",
            "circuit": dropper_catch_circuit(),
            "inputs": [[0, 2, 2]],
            "outputs": [[0, 2, 2]],
            "input_vectors": [[0], [1]],
            "ticks": 20,
            "require_settle": false
        }),
    );
    assert_eq!(dyn_eval["ok"], true, "dyn_eval: {dyn_eval}");
    assert_eq!(dyn_eval["result"]["backend"], "mc_tick_pooled");
    assert_eq!(dyn_eval["result"]["outputs"], json!([[false], [true]]));

    // 5. evolve_structural
    let evo = send_req(
        &mut stdin,
        &mut reader,
        json!({
            "id": 5,
            "cmd": "evolve_structural",
            "circuit": circuit,
            "scenarios": [{
                "origin": [0, 0, 0],
                "warmup_ticks": 0,
                "actions": [{"tick": 0, "kind": "use_block", "pos": [1, 1, 1]}],
                "settle_ticks": 30,
                "stop_on_quiescent": true
            }],
            "checks": [
                {"kind": "no_refusal"},
                {"kind": "must_settle"},
                {"kind": "output_powered", "pos": [5, 1, 1], "expected": true}
            ],
            "config": {
                "population": 20,
                "generations": 6,
                "threads": 4,
                "include_wires": false
            }
        }),
    );
    assert_eq!(evo["ok"], true, "evo response: {evo}");
    let fastest = &evo["result"]["fastest_passing"];
    assert!(!fastest.is_null());
    assert!(
        fastest["objectives"]["settle_ticks"].as_u64().unwrap()
            < evo["result"]["baseline"]["objectives"]["settle_ticks"]
                .as_u64()
                .unwrap()
    );
    assert_eq!(fastest["objectives"]["delay_sum"].as_u64().unwrap(), 0);

    // 6. fuzz_seeds
    let fuzz = send_req(
        &mut stdin,
        &mut reader,
        json!({
            "id": 6,
            "cmd": "fuzz_seeds",
            "circuit": dropper_catch_circuit(),
            "scenario": {
                "origin": [0, 0, 0],
                "warmup_ticks": 2,
                "actions": [{"tick": 0, "kind": "use_block", "pos": [0, 2, 2]}],
                "settle_ticks": 60,
                "stop_on_quiescent": false
            },
            "start_seed": 0,
            "count": 64,
            "checks": [
                {"kind": "no_refusal"},
                {"kind": "item_conservation"},
                {"kind": "no_lingering_items", "max_allowed": 0}
            ],
            "config": {
                "threads": 4
            }
        }),
    );
    assert_eq!(fuzz["ok"], true, "fuzz response: {fuzz}");
    assert_eq!(fuzz["result"]["total_runs"], 64);
    assert!(fuzz["result"]["passed"].as_u64().unwrap() > 0);
    assert!(fuzz["result"]["failed"].as_u64().unwrap() > 0);
    assert!(fuzz["result"]["failure_rate_ci_95"]["upper"].as_f64().unwrap() > 0.0);

    // 7. shutdown
    let bye = send_req(&mut stdin, &mut reader, json!({"id": 7, "cmd": "shutdown"}));
    assert_eq!(bye["ok"], true);

    drop(stdin);
    let status = child.wait().expect("wait mc-lab-cli");
    assert!(status.success());
}
