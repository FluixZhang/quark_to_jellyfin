use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::RwLock;

use crate::state::AppState;
use crate::util::{new_id, now_unix};

pub struct TaskTracker {
    cancelled: RwLock<HashSet<String>>,
}

impl TaskTracker {
    pub fn new() -> Self {
        Self {
            cancelled: RwLock::new(HashSet::new()),
        }
    }

    pub async fn mark_cancelled(&self, task_id: &str) {
        self.cancelled.write().await.insert(task_id.to_string());
    }

    pub async fn is_cancelled(&self, task_id: &str) -> bool {
        self.cancelled.read().await.contains(task_id)
    }

    pub async fn clear_flag(&self, task_id: &str) {
        self.cancelled.write().await.remove(task_id);
    }
}

pub async fn start_task(
    state: &Arc<AppState>,
    task_type: &str,
    title: impl Into<String>,
    trigger_source: &str,
    total: i64,
) -> String {
    let id = new_id();
    let title = title.into();
    let now = now_unix();
    let _ = sqlx::query(
        "INSERT INTO bg_tasks (id, task_type, title, status, trigger_source, progress_current, progress_total, current_step, created_at, started_at)
         VALUES (?, ?, ?, 'running', ?, 0, ?, '初始化...', ?, ?)",
    )
    .bind(&id)
    .bind(task_type)
    .bind(&title)
    .bind(trigger_source)
    .bind(total)
    .bind(now)
    .bind(now)
    .execute(&state.db)
    .await;
    log_task(state, &id, "info", format!("任务开始：{title}")).await;
    id
}

pub async fn update_progress(
    state: &Arc<AppState>,
    task_id: &str,
    current: i64,
    total: i64,
    step: impl Into<String>,
) {
    let step = step.into();
    let _ = sqlx::query(
        "UPDATE bg_tasks SET progress_current = ?, progress_total = ?, current_step = ? WHERE id = ?",
    )
    .bind(current)
    .bind(total)
    .bind(&step)
    .bind(task_id)
    .execute(&state.db)
    .await;
}

pub async fn log_task(state: &Arc<AppState>, task_id: &str, level: &str, message: impl Into<String>) {
    let msg = message.into();
    let now = now_unix();
    let _ = sqlx::query(
        "INSERT INTO task_logs (task_id, timestamp, level, message) VALUES (?, ?, ?, ?)",
    )
    .bind(task_id)
    .bind(now)
    .bind(level)
    .bind(&msg)
    .execute(&state.db)
    .await;
    match level {
        "error" => tracing::error!(task_id = %task_id, "{msg}"),
        "warn" => tracing::warn!(task_id = %task_id, "{msg}"),
        _ => tracing::info!(task_id = %task_id, "{msg}"),
    }
    state.push_log(level, "task", msg).await;
}

pub async fn finish_task(state: &Arc<AppState>, task_id: &str, summary: impl Into<String>) {
    let summary = summary.into();
    let now = now_unix();
    let _ = sqlx::query(
        "UPDATE bg_tasks SET status = 'done', progress_current = CASE WHEN progress_total > 0 THEN progress_total ELSE progress_current END, current_step = '已完成', summary = ?, finished_at = ? WHERE id = ?",
    )
    .bind(&summary)
    .bind(now)
    .bind(task_id)
    .execute(&state.db)
    .await;
    log_task(state, task_id, "info", format!("任务完成：{summary}")).await;
    state.tasks.clear_flag(task_id).await;
}

pub async fn fail_task(state: &Arc<AppState>, task_id: &str, err: impl Into<String>) {
    let err = err.into();
    let now = now_unix();
    let _ = sqlx::query(
        "UPDATE bg_tasks SET status = 'failed', current_step = '失败', error_message = ?, finished_at = ? WHERE id = ?",
    )
    .bind(&err)
    .bind(now)
    .bind(task_id)
    .execute(&state.db)
    .await;
    log_task(state, task_id, "error", format!("任务失败：{err}")).await;
    state.tasks.clear_flag(task_id).await;
}

pub async fn cancel_task(state: &Arc<AppState>, task_id: &str) {
    state.tasks.mark_cancelled(task_id).await;
    let now = now_unix();
    let _ = sqlx::query(
        "UPDATE bg_tasks SET status = 'cancelled', current_step = '已取消', finished_at = ? WHERE id = ? AND status IN ('queued', 'running')",
    )
    .bind(now)
    .bind(task_id)
    .execute(&state.db)
    .await;
    log_task(state, task_id, "warn", "任务已请求取消").await;
}
