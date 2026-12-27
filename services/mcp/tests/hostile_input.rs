//! Broken arguments must come back as errors: no panic, no hang, and a server that still works.
//!
//! `story` supplies a valid call for every operation. Each argument in it, at any depth, is
//! replaced in turn by values a confused or hostile client could send.
#![cfg(all(feature = "code-js", feature = "redstone-jit"))]
mod common;

use std::time::{Duration, Instant};

use common::{request, story, tool, TempDir, WORKSPACES};
use nucleation_mcp::{McpServer, ServerConfig};
use serde_json::{json, Value};

/// Slower than this for one call is a hang as far as a client can tell.
const TOO_SLOW: Duration = Duration::from_secs(10);

fn hostile_values() -> Vec<Value> {
    vec![
        Value::Null,
        json!(true),
        json!(0),
        json!(-1),
        json!(2),
        json!(0.5),
        json!(i32::MAX),
        json!(i32::MIN),
        json!(i64::MAX),
        json!(i64::MIN),
        json!(u64::MAX),
        json!(1e300),
        json!(-1e-300),
        json!(""),
        json!("\0"),
        json!("minecraft:"),
        json!("[[[=,"),
        json!("é\u{202e}😀[a=b"),
        json!("a".repeat(5000)),
        json!([]),
        json!([[]]),
        json!({}),
        json!([i32::MAX, i32::MAX, i32::MAX]),
        json!([i32::MIN, i32::MIN, i32::MIN]),
        json!([[i32::MIN, 0, 0], [i32::MAX, 0, 0]]),
        json!([0, 0]),
        json!(vec![json!([0, 1, 0]); 70]),
    ]
}

/// Paths to every value inside `v`, `v` itself first. Long lists are sampled.
fn paths(v: &Value, at: String, out: &mut Vec<String>) {
    out.push(at.clone());
    match v {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate().take(2) {
                paths(item, format!("{at}/{i}"), out);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                paths(item, format!("{at}/{}", key.replace('~', "~0").replace('/', "~1")), out);
            }
        }
        _ => {}
    }
}

/// Every broken version of `args`. File paths only become ones that cannot be written, so a
/// call that wrongly succeeds leaves nothing behind.
fn mutants(args: &Value) -> Vec<(String, Value)> {
    let mut at = Vec::new();
    paths(args, String::new(), &mut at);
    let mut out = Vec::new();
    for path in at {
        let key = path.rsplit('/').next().unwrap().to_string();
        for bad in hostile_values() {
            if key == "path" && bad.as_str().is_some_and(|s| !s.is_empty() && s != "\0") {
                continue;
            }
            let mut broken = args.clone();
            *broken.pointer_mut(&path).unwrap() = bad;
            out.push((path.clone(), broken));
        }
        if let Some((parent, key)) = path.rsplit_once('/') {
            let mut broken = args.clone();
            if let Some(fields) = broken.pointer_mut(parent).and_then(Value::as_object_mut) {
                fields.remove(key);
                out.push((format!("{path} (missing)"), broken));
            }
        }
    }
    out
}

fn short(v: &Value) -> String {
    v.to_string().chars().take(300).collect()
}

/// The story, cut where no later call needs an earlier one, so the parts run side by side.
#[tokio::test(flavor = "multi_thread")]
async fn building_and_scenes_survive_broken_arguments() {
    survives(&["land", "other"], |op| !op.starts_with("scene.") && !op.starts_with("collab.")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scenes_and_notes_survive_broken_arguments() {
    survives(&["land", "other"], |op| op.starts_with("scene.") || op.starts_with("collab.")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn simulation_and_panels_survive_broken_arguments() {
    survives(&["lamp"], |_| true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn flying_machines_survive_broken_arguments() {
    survives(&["flyer"], |_| true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wiring_survives_broken_arguments() {
    survives(&["board"], |_| true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn buses_layouts_and_synthesis_survive_broken_arguments() {
    survives(&["bus", "source", "sink", "layout", "reg"], |_| true).await;
}

/// Break the arguments of the operations `attack` picks; make every other call as it is.
async fn survives(workspaces: &[&str], attack: fn(&str) -> bool) {
    let tmp = TempDir::new("hostile");
    let server = McpServer::new(ServerConfig::default());
    for (id, kind) in WORKSPACES {
        tool(&server, "workspace", json!({"action":"create","id":id,"kind":kind,"overwrite":true}))
            .await
            .unwrap();
    }
    let (mut calls, mut accepted) = (0, 0);
    let mut failures = Vec::new();
    let mut handle = Value::Null;
    for call in story(&tmp.0) {
        // The live operations open real connections, and have their own argument checks.
        if call.op.starts_with("live.") || !workspaces.contains(&call.workspace) {
            continue;
        }
        let mut args = call.args.clone();
        if args["handle"] == "$handle" {
            args["handle"] = handle.clone();
        }
        let id = call.workspace;
        tool(&server, "workspace", json!({"action":"snapshot","id":id,"label":"before"})).await.unwrap();
        let started = Instant::now();
        for (path, broken) in mutants(&args).into_iter().filter(|_| attack(call.op)) {
            let what = || format!("{} with {path} broken: {}", call.op, short(&broken));
            let run = json!({"workspace":id,"op":call.op,"args":broken});
            let Ok(got) = tokio::time::timeout(TOO_SLOW, tool(&server, "run", run)).await else {
                // The call holds its thread, so the test could not end normally.
                eprintln!("HANG {}", what());
                std::process::exit(1);
            };
            calls += 1;
            match got {
                Ok(_) => {
                    accepted += 1;
                    if server.registry.get(call.op).unwrap().mutates {
                        tool(&server, "workspace", json!({"action":"restore","id":id,"label":"before"})).await.unwrap();
                    }
                }
                Err(e) if e.starts_with("JSON-RPC error") || e.contains("internal error") => {
                    failures.push(format!("{} -> {e}", what()));
                }
                Err(e) if e.is_empty() => failures.push(format!("{} -> empty error", what())),
                Err(_) => {}
            }
        }
        if started.elapsed().as_millis() > 1000 {
            eprintln!("SLOW {} {:?}", call.op, started.elapsed());
        }
        // The valid call still works afterwards, so the rest of the story is reached.
        let got = tool(&server, "run", json!({"workspace":id,"op":call.op,"args":args})).await;
        match got {
            Ok(v) => {
                if let Some(h) = v.get("handle") {
                    handle = h.clone();
                }
            }
            Err(_) if call.op == "collab.merge" => {}
            Err(e) => failures.push(format!("{} no longer works: {e}", call.op)),
        }
    }
    eprintln!("{calls} broken calls, {accepted} accepted");
    assert!(calls > 500 && accepted < calls);
    assert!(failures.is_empty(), "{} failures\n{}", failures.len(), failures.join("\n"));
    let listed = request(&server, "tools/list", json!({})).await;
    assert!(listed.error.is_none());
}

/// Valid calls of the tools themselves, which read their arguments before any operation does.
fn tool_calls(tmp: &TempDir) -> Vec<(&'static str, Value)> {
    vec![
        ("workspace", json!({"action":"create","id":"t","kind":"schematic","overwrite":true,"owner_agent":"a","description":"d"})),
        ("workspace", json!({"action":"snapshot","id":"w","label":"one"})),
        ("workspace", json!({"action":"restore","id":"w","label":"one"})),
        ("workspace", json!({"action":"undo","id":"w"})),
        ("workspace", json!({"action":"redo","id":"w"})),
        ("workspace", json!({"action":"save_session","id":"w","path":tmp.file("session")})),
        ("workspace", json!({"action":"load_session","id":"w","path":tmp.file("session"),"overwrite":true})),
        ("workspace", json!({"action":"open","id":"o","path":tmp.file("tetra.obj")})),
        ("workspace", json!({"action":"post_note","id":"w","body":"b","topic":"t","author":"a","status":"s","snapshot":"one","meta":{"a":[1]}})),
        ("workspace", json!({"action":"list_notes","id":"w","topic":"t","limit":5})),
        ("workspace", json!({"action":"lineage","id":"w"})),
        ("catalog", json!({"action":"search","query":"fill","domain":"schematic","limit":3})),
        ("catalog", json!({"action":"describe","ops":["schematic.fill"]})),
        ("catalog", json!({"action":"enable_toolset","domains":["schematic"]})),
        ("exec", json!({"workspace":"w","lang":"js","code":"return nuc.schematic.palette({top_n:1});","atomic":true,"timeout_ms":500})),
        ("batch", json!({"workspace":"w","atomic":true,"steps":[{"id":"a","op":"schematic.palette","args":{"top_n":1}},{"op":"collab.post_note","args":{"body":"b","meta":{"x":"$steps.a.top"}}}]})),
        ("inspect", json!({"workspace":"w","kind":"box","min":[0,0,0],"max":[3,3,3],"limit":2,"cursor":"0"})),
        ("inspect", json!({"workspace":"w","kind":"palette","top_n":2})),
        ("inspect", json!({"workspace":"w","kind":"slice","y":0,"limit":2})),
        ("inspect", json!({"workspace":"w","kind":"history","agent_id":"a","limit":2})),
        ("sim", json!({"workspace":"w","action":"read","args":{"pos":[0,0,0]}})),
        ("export", json!({"workspace":"w","kind":"schematic","args":{"path":tmp.file("w.schem"),"format":"schem","live_sim":false}})),
        ("schematic_fill", json!({"workspace":"w","min":[0,0,0],"max":[1,1,1],"state":"stone"})),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tools_survive_broken_arguments() {
    let tmp = TempDir::new("tools");
    let server = McpServer::new(ServerConfig::default());
    tool(&server, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    let mut failures = Vec::new();
    for (name, args) in tool_calls(&tmp) {
        for (path, broken) in mutants(&args) {
            let call = json!({"name":name,"arguments":broken});
            let resp = tokio::time::timeout(TOO_SLOW, request(&server, "tools/call", call)).await;
            let text = resp.map_or("HANG".into(), |r| serde_json::to_string(&r).unwrap());
            if text == "HANG" || text.contains("-32603") || text.contains("internal error") {
                failures.push(format!("{name} with {path} broken: {} -> {}", short(&broken), short(&json!(text))));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures\n{}", failures.len(), failures.join("\n"));
}

/// Requests with bytes changed, cut and repeated. The parser sees most of them as malformed;
/// those that still parse reach the dispatcher.
#[tokio::test(flavor = "multi_thread")]
async fn corrupted_messages_are_answered() {
    let tmp = TempDir::new("corrupted");
    let server = McpServer::new(ServerConfig::default());
    tool(&server, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    // Repeatable: a failure names the message that caused it.
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut parsed = 0;
    for (name, args) in tool_calls(&tmp) {
        // These would write to whatever path the corruption spells.
        if name == "export" || args["path"].is_string() {
            continue;
        }
        let whole = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
        for _ in 0..400 {
            let mut bytes = whole.clone().into_bytes();
            for _ in 0..=next(3) {
                let at = next(bytes.len().max(1));
                match next(4) {
                    0 => bytes[at] = b"0123456789-.\"{}[],:eE\\nu\xff\x00"[next(26)],
                    1 if bytes.len() > 1 => drop(bytes.remove(at)),
                    2 => bytes.insert(at, bytes[at]),
                    _ => bytes.truncate(at.max(1)),
                }
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let Ok(req) = nucleation_mcp::protocol::parse_request(&bytes) else { continue };
            parsed += 1;
            let has_id = req.id.is_some();
            let resp = tokio::time::timeout(TOO_SLOW, server.handle_request(req)).await.expect(&text);
            assert_eq!(resp.is_some(), has_id, "{text}");
            let reply = serde_json::to_string(&resp).unwrap();
            assert!(!reply.contains("-32603") && !reply.contains("internal error"), "{text} -> {reply}");
        }
    }
    assert!(parsed > 500, "only {parsed} messages got past the parser");
}

/// Every file and folder below `dir`, as paths relative to it.
fn files(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            out.push(entry.path().strip_prefix(dir).unwrap().display().to_string());
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            }
        }
    }
    out.sort();
    out
}

/// A panel with an engine to film. `film` takes its path from the form, `raw` its whole request.
async fn film_panel(tmp: &TempDir) -> McpServer {
    let server = McpServer::new(ServerConfig { state_dir: Some(tmp.0.join("state")), ..Default::default() });
    tool(&server, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    let steps = json!([
        {"op":"slime.from_layers","args":{"view":"front","layers":[["<O >S S S","S S <S >O"]]}},
        {"op":"ui.define","args":{"id":"p","title":"P",
            "controls":[{"id":"path","kind":"text","label":"Path","default":"a.gif"}],
            "actions":[
                {"id":"film","mode":"simulation","label":"Film","code":"
                    const shot = {ticks:4, width:64, height:64, fps:5, trigger:{pos:[-1,1,0]}};
                    return {out: nuc.slime.render_flight({...shot, path:params.path}).path};"},
                {"id":"raw","mode":"simulation","label":"Raw","code":"
                    try { nuc.slime.render_flight(JSON.parse(params.path)); } catch (e) {}
                    return {out:'caught'};"},
                {"id":"twice","mode":"simulation","label":"Twice","code":"
                    nuc.slime.render_flight({path:'one.gif'}); nuc.slime.render_flight({path:'two.gif'});"},
                {"id":"escape","mode":"simulation","label":"Escape","code":"nuc.call(params.path, {path:'x.gif'});"},
                {"id":"built","mode":"build","label":"Built","code":"nuc.call('slime.render_flight', {path:'x.gif'});"}],
            "outputs":[{"id":"out","kind":"value","label":"Out"}]}}
    ]);
    tool(&server, "batch", json!({"workspace":"w","steps":steps})).await.unwrap();
    server
}

async fn click(server: &McpServer, action: &str, path: &str) -> Result<Value, String> {
    let op = if action == "built" { "ui.build" } else { "ui.simulate" };
    let args = json!({"id":"p","action":action,"values":{"path":path}});
    tool(server, "run", json!({"workspace":"w","op":op,"args":args})).await
}

/// A panel button writes films, and nothing it is given may make it write anywhere but in the
/// session's render folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_cannot_film_outside_the_render_folder() {
    let tmp = TempDir::new("panel-paths");
    let server = film_panel(&tmp).await;
    let renders = tmp.0.join("exports/renders");
    std::fs::create_dir_all(renders.join("folder.gif")).unwrap();
    std::fs::write(renders.join("file"), "mine").unwrap();
    std::fs::write(tmp.0.join("victim.gif"), "mine").unwrap();
    let inside = |rest: &str| format!("{}/{rest}", renders.display());
    let mut paths: Vec<String> = [
        "", ".", "./", "/", "..", "../a.gif", "../../victim.gif", "a/../../a.gif", "a/../b.gif", "./../a.gif",
        "//a.gif", "/a.gif", "/etc/a.gif", "~/../../a.gif", "..\\a.gif", "a\\..\\..\\a.gif", "C:\\a.gif", "C:a.gif",
        "a.gif:stream", "\\\\host\\share\\a.gif", "a\0.gif", "a\n.gif", "folder.gif", "file/a.gif",
    ]
    .map(String::from)
    .to_vec();
    paths.extend([
        tmp.file("victim.gif"),
        tmp.file("exports/a.gif"),
        tmp.file("exports/renders-not/a.gif"),
        renders.display().to_string(),
        inside("../a.gif"),
        inside("../../victim.gif"),
        inside("x/../../a.gif"),
        std::env::temp_dir().join("a.gif").display().to_string(),
        std::env::temp_dir().join("nucleation-renders/../a.gif").display().to_string(),
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&tmp.0, renders.join("out")).unwrap();
        symlink(tmp.0.join("victim.gif"), renders.join("link.gif")).unwrap();
        symlink(tmp.0.join("nowhere.gif"), renders.join("dangling.gif")).unwrap();
        paths.extend(["out/victim.gif", "out/new.gif", "link.gif", "dangling.gif"].map(String::from));
        paths.push(inside("out/victim.gif"));
    }
    server.sessions.persist_state().unwrap();
    let before = files(&tmp.0);
    for path in &paths {
        let e = click(&server, "film", path).await.expect_err(path);
        assert!(e.contains("a panel may not write") || e.contains("a panel cannot write"), "{path:?}: {e}");
        // Swallowing the error in the action does not turn it into a success.
        let raw = json!({"path":path,"ticks":4}).to_string();
        assert!(click(&server, "raw", &raw).await.is_err(), "{path:?}");
    }
    for raw in [json!({}), json!({"path":null}), json!({"path":7}), json!({"path":["a.gif"]}), json!([])] {
        assert!(click(&server, "raw", &raw.to_string()).await.is_err(), "{raw}");
    }
    assert_eq!(files(&tmp.0), before);
    assert_eq!(std::fs::read(tmp.0.join("victim.gif")).unwrap(), b"mine");
    assert_eq!(std::fs::read(renders.join("file")).unwrap(), b"mine");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_films_once_and_reaches_no_other_writer() {
    let tmp = TempDir::new("panel-writers");
    let server = film_panel(&tmp).await;
    server.sessions.persist_state().unwrap();
    let before = files(&tmp.0);
    let e = click(&server, "twice", "").await.unwrap_err();
    assert!(e.contains("one flight"), "{e}");
    let writers = ["export.schematic", "export.mesh", "export.render", "render.screenshot", "schematic.load", "slime.from_layers", "ui.simulate"];
    for op in writers {
        let e = click(&server, "escape", op).await.unwrap_err();
        assert!(e.contains("unknown op"), "{op}: {e}");
    }
    assert!(click(&server, "built", "").await.unwrap_err().contains("unknown op"));
    assert_eq!(files(&tmp.0), before);
}

#[cfg(feature = "render")]
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_films_inside_the_render_folder() {
    let tmp = TempDir::new("panel-films");
    let server = film_panel(&tmp).await;
    let renders = tmp.0.join("exports/renders");
    let absolute = renders.join("sub/b.gif");
    // Clicking again replaces the film.
    for (path, at) in [
        ("a.gif", "a.gif"),
        ("./a.gif", "a.gif"),
        ("sub/dir/c.gif", "sub/dir/c.gif"),
        (absolute.to_str().unwrap(), "sub/b.gif"),
    ] {
        let r = click(&server, "film", path).await.unwrap();
        assert_eq!((&r["outputs"]["out"], &r["film"]["path"]), (&json!(renders.join(at)), &json!(renders.join(at))));
        assert!(std::fs::read(renders.join(at)).unwrap().starts_with(b"GIF89a"));
    }
    let films = ["a.gif", "sub", "sub/b.gif", "sub/dir", "sub/dir/c.gif"];
    assert_eq!(files(&renders), films);
    // What cannot be filmed leaves the film from before, and no draft.
    let old = std::fs::read(renders.join("a.gif")).unwrap();
    for (request, needle) in [
        (json!({"path":"a.gif","ticks":0}), "ticks"),
        (json!({"path":"a.gif","trigger":{"kind":"use","pos":[0,9,0]}}), "nothing to use"),
        (json!({"path":"a.txt"}), ".gif"),
        (json!({"path":"noextension"}), ".gif"),
    ] {
        let e = click(&server, "raw", &request.to_string()).await.unwrap_err();
        assert!(e.contains(needle), "{request}: {e}");
    }
    assert_eq!(files(&renders), films);
    assert_eq!(std::fs::read(renders.join("a.gif")).unwrap(), old);
}
