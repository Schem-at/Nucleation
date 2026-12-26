//! MCP Tasks Extension (`io.modelcontextprotocol/tasks`, 2026 GA).
//!
//! Supports asynchronous execution of long-running Nucleation jobs (heavy `mc-tick` runs,
//! GPU renders, multi-step scripts) with:
//! - `CreateTaskResult` (`resultType: "task"`, `taskId`, `status`, `ttlMs`, `pollIntervalMs`)
//! - `tasks/get` (unified polling AND terminal result retrieval)
//! - `tasks/update` (mid-flight `input_required` input delivery)
//! - `tasks/cancel` (cooperative cancellation via `AtomicBool`)

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::protocol::ToolCallResult;

/// Task lifecycle states per `io.modelcontextprotocol/tasks` (2026 GA).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::InputRequired => "input_required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

struct TaskRecord {
    task_id: String,
    label: String,
    status: TaskStatus,
    status_message: Option<String>,
    created_at: Instant,
    /// When the task reached a terminal state; the TTL counts from here so a
    /// long task's result does not expire the moment it is ready.
    finished_at: Option<Instant>,
    ttl_ms: u64,
    poll_interval_ms: u64,
    cancel_flag: Arc<AtomicBool>,
    result: Option<ToolCallResult>,
    error: Option<String>,
    input_requests: Vec<Value>,
}

/// The message a panic was raised with.
pub(crate) fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("unknown cause")
}

/// Thread-safe background task registry for `nucleation-mcp`.
#[derive(Clone, Default)]
pub struct TaskManager {
    inner: Arc<Mutex<HashMap<String, TaskRecord>>>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently active (`working` / `input_required`) tasks.
    pub fn active_count(&self) -> usize {
        let g = self.inner.lock();
        g.values().filter(|t| !t.status.is_terminal()).count()
    }

    /// Spawn a background blocking task on Tokio's blocking pool and immediately return
    /// a 2026 GA `CreateTaskResult` JSON payload.
    pub fn spawn_blocking<F>(&self, label: impl Into<String>, work: F) -> Value
    where
        F: FnOnce(Arc<AtomicBool>) -> Result<ToolCallResult, String> + Send + 'static,
    {
        self.prune_expired();
        let task_id = format!("task_{}", Uuid::new_v4().simple());
        let label = label.into();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let ttl_ms = 300_000u64;
        let poll_interval_ms = 250u64;

        {
            let mut g = self.inner.lock();
            g.insert(
                task_id.clone(),
                TaskRecord {
                    task_id: task_id.clone(),
                    label: label.clone(),
                    status: TaskStatus::Working,
                    status_message: Some(format!("running {label}")),
                    created_at: Instant::now(),
                    finished_at: None,
                    ttl_ms,
                    poll_interval_ms,
                    cancel_flag: cancel_flag.clone(),
                    result: None,
                    error: None,
                    input_requests: Vec::new(),
                },
            );
        }

        let store = self.inner.clone();
        let tid = task_id.clone();
        let cf = cancel_flag.clone();
        tokio::task::spawn_blocking(move || {
            // A panic must still finish the task, or clients poll it forever.
            let outcome = catch_unwind(AssertUnwindSafe(|| work(cf.clone())))
                .unwrap_or_else(|p| Err(format!("task panicked: {}", panic_text(&*p))));
            let mut g = store.lock();
            if let Some(rec) = g.get_mut(&tid) {
                rec.finished_at = Some(Instant::now());
                if cf.load(Ordering::Relaxed) || rec.status == TaskStatus::Cancelled {
                    rec.status = TaskStatus::Cancelled;
                    rec.status_message = Some(
                        if outcome.is_ok() {
                            "cancelled too late: the work had finished and its changes were kept"
                        } else {
                            "cancelled"
                        }
                        .into(),
                    );
                    return;
                }
                match outcome {
                    Ok(res) => {
                        rec.status = TaskStatus::Completed;
                        rec.status_message = Some("completed".into());
                        rec.result = Some(res);
                    }
                    Err(e) => {
                        rec.status = TaskStatus::Failed;
                        rec.status_message = Some(e.clone());
                        rec.error = Some(e);
                    }
                }
            }
        });

        json!({
            "resultType": "task",
            "task": {
                "taskId": task_id,
                "status": "working",
                "statusMessage": format!("started {label}"),
                "ttlMs": ttl_ms,
                "pollIntervalMs": poll_interval_ms
            }
        })
    }

    /// Handle `tasks/get` (`params: { taskId }`).
    /// Per the 2026 GA spec, terminal states return the final `result` / `error` directly.
    pub fn get(&self, task_id: &str) -> Result<Value, String> {
        self.prune_expired();
        let g = self.inner.lock();
        let rec = g
            .get(task_id)
            .ok_or_else(|| format!("unknown or expired taskId: {task_id}"))?;
        let mut obj = json!({
            "taskId": rec.task_id,
            "label": rec.label,
            "status": rec.status.as_str(),
            "statusMessage": rec.status_message,
            "elapsedMs": rec.created_at.elapsed().as_millis() as u64,
            "ttlMs": rec.ttl_ms,
            "pollIntervalMs": rec.poll_interval_ms
        });
        if rec.status == TaskStatus::InputRequired {
            obj["inputRequests"] = json!(rec.input_requests);
        }
        if let Some(res) = &rec.result {
            obj["result"] = serde_json::to_value(res).unwrap_or(Value::Null);
        }
        if let Some(err) = &rec.error {
            obj["error"] = json!({ "message": err });
        }
        Ok(obj)
    }

    /// Handle `tasks/update` (`params: { taskId, inputResponses }`).
    pub fn update(&self, task_id: &str, _input_responses: Option<&Value>) -> Result<Value, String> {
        let mut g = self.inner.lock();
        let rec = g
            .get_mut(task_id)
            .ok_or_else(|| format!("unknown taskId: {task_id}"))?;
        if rec.status == TaskStatus::InputRequired {
            rec.input_requests.clear();
            rec.status = TaskStatus::Working;
            rec.status_message = Some("resumed with input".into());
        }
        Ok(json!({
            "taskId": rec.task_id,
            "status": rec.status.as_str(),
            "statusMessage": rec.status_message
        }))
    }

    /// Handle `tasks/cancel` (`params: { taskId }`).
    pub fn cancel(&self, task_id: &str) -> Result<Value, String> {
        let mut g = self.inner.lock();
        let rec = g
            .get_mut(task_id)
            .ok_or_else(|| format!("unknown taskId: {task_id}"))?;
        rec.cancel_flag.store(true, Ordering::Relaxed);
        if !rec.status.is_terminal() {
            rec.status = TaskStatus::Cancelled;
            rec.status_message = Some("cancelled by client".into());
        }
        Ok(json!({
            "taskId": rec.task_id,
            "status": rec.status.as_str(),
            "statusMessage": rec.status_message
        }))
    }

    fn prune_expired(&self) {
        let mut g = self.inner.lock();
        g.retain(|_, rec| {
            rec.finished_at
                .is_none_or(|at| at.elapsed() < Duration::from_millis(rec.ttl_ms))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_task_ends_as_failed() {
        let tasks = TaskManager::new();
        let created = tasks.spawn_blocking("boom", |_| panic!("bad input"));
        let id = created["task"]["taskId"].as_str().unwrap().to_string();
        for _ in 0..200 {
            if tasks.active_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let got = tasks.get(&id).unwrap();
        assert_eq!(got["status"], "failed");
        assert!(got["error"]["message"].as_str().unwrap().contains("bad input"));
    }
}
