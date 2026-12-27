//! Sandboxed "Code Execution with MCP" runtime (`exec` tool) powered by QuickJS (`rquickjs`).
//!
//! Binds every domain and op in [`OpRegistry`] onto a live in-process `nuc` JS object:
//!   `nuc.hdl.generate(...)`, `nuc.hdl.place_tile(...)`, `nuc.hdl.route_path(...)`, `nuc.sim.step(...)`, etc.
//!
//! Features:
//! - Strict sandbox (no filesystem, network, or OS access — ONLY `nuc.*` + pure ES2023 JS)
//! - Deterministic memory cap (32 MB) and wall-clock timeout guard
//! - Automatic atomic workspace snapshot & rollback on any JS exception or layout collision!

use std::sync::{atomic::AtomicBool, Arc};
#[cfg(feature = "code-js")]
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[cfg(feature = "code-js")]
use serde_json::json;
use serde_json::Value;

use crate::registry::OpRegistry;
use crate::session::SessionManager;

/// Twice QuickJS's own default. Scripts run on threads with 2 MiB of stack, which the
/// operations they call need as well. A larger limit lets a runaway recursion reach the end
/// of the thread's stack first, and that aborts the whole server.
#[cfg(feature = "code-js")]
const JS_STACK: usize = 512 * 1024;

/// Execute a sandboxed JS script against `workspace` with optional atomic rollback.
#[cfg(feature = "code-js")]
pub fn run_js_exec(
    registry: &OpRegistry,
    sessions: &SessionManager,
    workspace: &str,
    code: &str,
    atomic: bool,
    timeout_ms: u64,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<Value, String> {
    use rquickjs::{CatchResultExt, Context, Function, Runtime};

    if atomic && !sessions.deferred {
        return registry
            .transaction(sessions, workspace, "exec", true, |tx| {
                run_js_exec(registry, tx, workspace, code, true, timeout_ms, cancel)
            })
            .map_err(|e| format!("{e} (workspace rolled back atomically)"));
    }

    let rt = Runtime::new().map_err(|e| format!("QuickJS init: {e}"))?;
    rt.set_memory_limit(32 * 1024 * 1024); // 32 MB strict sandbox cap
    rt.set_max_stack_size(JS_STACK);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(100, 120_000));
    let cancel_clone = cancel.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if Instant::now() > deadline {
            return true;
        }
        cancel_clone
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
    })));

    let ctx = Context::full(&rt).map_err(|e| format!("QuickJS context: {e}"))?;
    let reg_clone = registry.clone();
    let sess_clone = sessions.clone();
    let ws_name = workspace.to_string();

    let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let call_count_host = call_count.clone();
    let logs = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let logs_host = logs.clone();
    let failure = Arc::new(std::sync::OnceLock::new());
    let host_failure = failure.clone();

    let eval_res: Result<Value, String> = ctx.with(|ctx| {
        let globals = ctx.globals();

        // Host bridge: `__nuc_call(op_name, args_json) -> result_json`
        let host_call = Function::new(ctx.clone(), move |op: String, args_json: String| -> String {
            call_count_host.fetch_add(1, Ordering::Relaxed);
            let args: Value = match serde_json::from_str(&args_json) {
                Ok(v) => v,
                Err(e) => {
                    return json!({ "__nuc_err": format!("invalid args JSON for {op}: {e}") })
                        .to_string();
                }
            };
            match reg_clone.invoke(&sess_clone, &ws_name, &op, &args, false) {
                Ok(val) => json!({ "__nuc_ok": val }).to_string(),
                Err(e) => {
                    if atomic {let _=host_failure.set(e.clone());}
                    json!({ "__nuc_err": e }).to_string()
                },
            }
        })
        .map_err(|e| format!("bind __nuc_call: {e}"))?;
        globals
            .set("__nuc_call", host_call)
            .map_err(|e| format!("set __nuc_call: {e}"))?;

        let host_log = Function::new(ctx.clone(), move |msg: String| {
            let mut g = logs_host.lock();
            if g.len() < 200 {
                g.push(msg);
            }
        })
        .map_err(|e| format!("bind __nuc_log: {e}"))?;
        globals
            .set("__nuc_log", host_log)
            .map_err(|e| format!("set __nuc_log: {e}"))?;

        // Build clean `nuc.<domain>.<op>(args)` JS proxies dynamically from OpRegistry!
        let mut bootstrap = String::from(
            "const console = { log: (...a) => __nuc_log(a.map(x => typeof x === 'string' ? x : JSON.stringify(x)).join(' ')) };\n\
             function __invoke(op, args) {\n\
               const raw = __nuc_call(op, JSON.stringify(args === undefined ? {} : args));\n\
               const parsed = JSON.parse(raw);\n\
               if (parsed.__nuc_err !== undefined) throw new Error(op + ': ' + parsed.__nuc_err);\n\
               return parsed.__nuc_ok;\n\
             }\n\
             const nuc = {};\n",
        );
        let mut seen_domains = std::collections::BTreeSet::new();
        for op in registry.all_ops() {
            if seen_domains.insert(op.domain) {
                bootstrap.push_str(&format!("nuc.{} = {{}};\n", op.domain));
            }
            let short = op
                .name
                .strip_prefix(&format!("{}.", op.domain))
                .unwrap_or(op.name);
            bootstrap.push_str(&format!(
                "nuc.{}.{} = (args) => __invoke({:?}, args);\n",
                op.domain, short, op.name
            ));
        }
        bootstrap.push_str("nuc.call = (op, args) => __invoke(op, args);\n");

        // Wrap user code inside an IIFE so `return ...;` works naturally!
        let script = format!(
            "{bootstrap}\n\
             const __result = (function() {{\n{code}\n}})();\n\
             JSON.stringify(__result === undefined ? null : __result);"
        );

        let raw: String = ctx
            .eval(script)
            .catch(&ctx)
            .map_err(|e| format!("JS execution error: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("decode JS return JSON: {e}"))
    });

    match eval_res {
        Ok(value) => {
            if let Some(e) = failure.get() {
                return Err(e.clone());
            }
            let summary = sessions.with_ws(workspace, |ws| Ok(ws.summary_json()))?;
            let captured_logs = logs.lock().clone();
            Ok(json!({
                "ok": true,
                "opsCalled": call_count.load(Ordering::Relaxed),
                "logs": captured_logs,
                "return": value,
                "workspace": summary
            }))
        }
        Err(e) => Err(e),
    }
}

#[cfg(not(feature = "code-js"))]
pub fn run_js_exec(
    _registry: &OpRegistry,
    _sessions: &SessionManager,
    _workspace: &str,
    _code: &str,
    _atomic: bool,
    _timeout_ms: u64,
    _cancel: Option<Arc<AtomicBool>>,
) -> Result<Value, String> {
    Err("JS Code Mode is compiled out; rebuild nucleation-mcp with feature `code-js`".into())
}

/// Validate that a dynamic tile generator's JS source compiles cleanly in QuickJS
/// without executing its body.
#[cfg(feature = "code-js")]
pub fn validate_generator_js(code: &str) -> Result<(), String> {
    use rquickjs::{CatchResultExt, Context, Runtime};

    let rt = Runtime::new().map_err(|e| format!("QuickJS init: {e}"))?;
    rt.set_memory_limit(16 * 1024 * 1024);
    rt.set_max_stack_size(JS_STACK);

    let ctx = Context::full(&rt).map_err(|e| format!("QuickJS context: {e}"))?;
    // Parse the body as data. Interpolation could close the wrapper and run
    // arbitrary code during validation, before the execution timer starts.
    let wrapped = format!("new Function('params', {});", json!(code));
    ctx.with(|ctx| {
        ctx.eval::<(), _>(wrapped)
            .catch(&ctx)
            .map_err(|e| format!("generator JS syntax error: {e}"))
    })
}

#[cfg(not(feature = "code-js"))]
pub fn validate_generator_js(_code: &str) -> Result<(), String> {
    Err(
        "JS generator runtime is compiled out; rebuild nucleation-mcp with feature `code-js`"
            .into(),
    )
}

/// Execute a dynamic tile generator JS script inside a sandboxed QuickJS runtime with
/// `params` injected and a `cell(x, y, z, state, label?)` helper available.
///
/// Supports BOTH:
/// - A function body returning `{ cells, inputs?, outputs? }` (or `{ path, inputs?, outputs? }`), AND
/// - Defining `function generate(params) { ... }` (called automatically when the top-level body returns `undefined`).
#[cfg(feature = "code-js")]
pub fn run_generator_js(code: &str, params: &Value) -> Result<Value, String> {
    use rquickjs::{CatchResultExt, Context, Runtime};

    let rt = Runtime::new().map_err(|e| format!("QuickJS init: {e}"))?;
    rt.set_memory_limit(32 * 1024 * 1024);
    rt.set_max_stack_size(JS_STACK);

    let deadline = Instant::now() + Duration::from_millis(15_000);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));

    let ctx = Context::full(&rt).map_err(|e| format!("QuickJS context: {e}"))?;
    let params_json =
        serde_json::to_string(params).map_err(|e| format!("serialize generator params: {e}"))?;

    ctx.with(|ctx| {
        let globals = ctx.globals();
        globals
            .set("__PARAMS_JSON__", params_json)
            .map_err(|e| format!("set __PARAMS_JSON__: {e}"))?;

        let script = format!(
            "const __PARAMS__ = JSON.parse(__PARAMS_JSON__);\n\
             const params = __PARAMS__;\n\
             function cell(x, y, z, state, label) {{\n\
               return label !== undefined ? {{ pos: [x, y, z], state, label }} : {{ pos: [x, y, z], state }};\n\
             }}\n\
             const __fn = (function(params) {{\n\
             {code}\n\
             ;\n\
             if (typeof generate === \"function\") return generate(params);\n\
             }});\n\
             const __r = __fn(__PARAMS__);\n\
             if (__r === undefined || __r === null) {{\n\
               throw new Error(\"generator returned null/undefined (expected {{ cells, inputs?, outputs? }} or {{ path, inputs?, outputs? }})\");\n\
             }}\n\
             JSON.stringify(__r);"
        );

        let raw: String = ctx
            .eval(script)
            .catch(&ctx)
            .map_err(|e| format!("generator JS execution error: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("decode generator output JSON: {e}"))
    })
}

#[cfg(not(feature = "code-js"))]
pub fn run_generator_js(_code: &str, _params: &Value) -> Result<Value, String> {
    Err(
        "JS generator runtime is compiled out; rebuild nucleation-mcp with feature `code-js`"
            .into(),
    )
}
