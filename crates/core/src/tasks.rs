//! 无 async 运行时的轻量任务管理器：并发上限、取消、重试、单调进度、快照事件。
//! 任务闭包在受控 std::thread 上运行；所有状态变更经由 Mutex 并发出不可变快照。

use crate::error::CoreError;
use crate::http::redact_secrets;
use crate::model::{TaskInfo, TaskKind, TaskStatus};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// 任务闭包可以直接返回 `crate::Result<()>`，不再依赖 panic/unwind 传播错误。
/// release 构建启用 `panic = "abort"`，因此闭包必须返回常规 `Err` 而非 panic。
pub type TaskRunner = Arc<dyn Fn(TaskContext) -> crate::Result<()> + Send + Sync>;
pub type TaskListener = Arc<dyn Fn(TaskInfo) + Send + Sync>;

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct TaskContext {
    id: String,
    cancel: Arc<AtomicBool>,
    manager: Arc<TaskManager>,
}

impl TaskContext {
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check_cancelled(&self) -> Result<(), CoreError> {
        if self.is_cancelled() {
            Err(CoreError::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn progress(&self, done_bytes: u64, total_bytes: u64) {
        self.manager.update_progress(&self.id, done_bytes, total_bytes);
    }
    pub fn message(&self, text: impl Into<String>) {
        self.manager.update_message(&self.id, text.into());
    }
    pub fn set_title(&self, title: impl Into<String>) {
        self.manager.update_title(&self.id, title.into());
    }
    pub fn id(&self) -> &str {
        &self.id
    }
}

struct TaskRecord {
    info: TaskInfo,
    runner: TaskRunner,
    cancel: Arc<AtomicBool>,
    lineage: u64,
    retry_pending: bool,
    rev: u64,
}

struct TaskState {
    tasks: HashMap<String, TaskRecord>,
    order: Vec<String>,
    pending: VecDeque<String>,
    active: usize,
    seq: u64,
    lineage_seq: u64,
    /// 与任务记录分离：即使 clear_finished 删除了记录，仍阻止旧 lineage 的迟到完成污染重试。
    lineage_in_flight: HashMap<u64, bool>,
    /// 同一任务的快照必须按状态变更顺序送达监听器；emit 在解锁后调用，故记录已送达版本。
    emitted_rev: HashMap<String, u64>,
}

pub struct TaskManager {
    state: Mutex<TaskState>,
    listeners: Mutex<Vec<TaskListener>>,
    concurrency: AtomicU32,
}

impl TaskManager {
    pub fn new(concurrency: u32) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TaskState {
                tasks: HashMap::new(),
                order: Vec::new(),
                pending: VecDeque::new(),
                active: 0,
                seq: 0,
            lineage_seq: 0,
            lineage_in_flight: HashMap::new(),
            emitted_rev: HashMap::new(),
        }),
            listeners: Mutex::new(Vec::new()),
            concurrency: AtomicU32::new(concurrency.clamp(1, 8)),
        })
    }

    pub fn set_concurrency(&self, value: u32) {
        if value >= 1 {
            self.concurrency.store(value.min(8), Ordering::Relaxed);
            // 无需额外唤醒：下次任务创建或完成时 pump 会读取新值。
        }
    }

    pub fn on_update(&self, listener: TaskListener) {
        self.listeners.lock().unwrap().push(listener);
    }

    pub fn list(&self) -> Vec<TaskInfo> {
        let state = self.state.lock().unwrap();
        state
            .order
            .iter()
            .filter_map(|id| state.tasks.get(id))
            .map(|r| r.info.clone())
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<TaskInfo> {
        self.state
            .lock()
            .unwrap()
            .tasks
            .get(id)
            .map(|r| r.info.clone())
    }

    pub fn create(
        self: &Arc<Self>,
        kind: TaskKind,
        title: impl Into<String>,
        target: Option<String>,
        runner: TaskRunner,
    ) -> TaskInfo {
        self.create_with_lineage(kind, title, target, runner, None)
    }

    fn create_with_lineage(
        self: &Arc<Self>,
        kind: TaskKind,
        title: impl Into<String>,
        target: Option<String>,
        runner: TaskRunner,
        lineage: Option<u64>,
    ) -> TaskInfo {
        let t = now_millis();
        let mut state = self.state.lock().unwrap();
        state.seq += 1;
        let id = format!("t_{}_{:x}", t, state.seq);
        let lineage = lineage.unwrap_or_else(|| {
            state.lineage_seq += 1;
            state.lineage_seq
        });
        let info = TaskInfo {
            id: id.clone(),
            kind,
            title: title.into(),
            status: TaskStatus::Queued,
            progress: 0.0,
            done_bytes: 0,
            total_bytes: 0,
            message: "排队中".into(),
            error: None,
            cancellable: true,
            retryable: true,
            created_at: t,
            updated_at: t,
            target,
        };
        state.order.push(id.clone());
        state.tasks.insert(
            id.clone(),
            TaskRecord {
                info: info.clone(),
                runner,
                cancel: Arc::new(AtomicBool::new(false)),
                lineage,
                retry_pending: false,
                rev: 1,
            },
        );
        state.pending.push_back(id.clone());
        let snapshot = info.clone();
        drop(state);
        self.emit(&id, 1, snapshot.clone());
        self.pump();
        snapshot
    }

    pub fn cancel(&self, id: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(rec) = state.tasks.get_mut(id) else {
            return false;
        };
        if !matches!(rec.info.status, TaskStatus::Queued | TaskStatus::Running) {
            return false;
        }
        rec.cancel.store(true, Ordering::Relaxed);
        rec.rev += 1;
        let rev = rec.rev;
        if rec.info.status == TaskStatus::Queued {
            rec.info.status = TaskStatus::Cancelled;
            rec.info.message = "已取消".into();
            rec.info.updated_at = now_millis();
            let snapshot = rec.info.clone();
            state.pending.retain(|x| x != id);
            drop(state);
            self.emit(id, rev, snapshot);
            true
        } else {
            rec.info.message = "正在取消…".into();
            rec.info.updated_at = now_millis();
            let snapshot = rec.info.clone();
            drop(state);
            self.emit(id, rev, snapshot);
            true
        }
    }

    pub fn cancel_all(&self) {
        let ids: Vec<String> = self.list().iter().map(|t| t.id.clone()).collect();
        for id in ids {
            self.cancel(&id);
        }
    }

    pub fn retry(self: &Arc<Self>, id: &str) -> Option<TaskInfo> {
        let mut state = self.state.lock().unwrap();
        let (kind, title, target, runner, lineage) = {
            let rec = state.tasks.get(id)?;
            if !rec.info.retryable
                || !matches!(rec.info.status, TaskStatus::Error | TaskStatus::Cancelled)
                || rec.retry_pending
                || state.lineage_in_flight.get(&rec.lineage).copied().unwrap_or(false)
            {
                return None;
            }
            (
                rec.info.kind,
                rec.info.title.clone(),
                rec.info.target.clone(),
                rec.runner.clone(),
                rec.lineage,
            )
        };
        if let Some(rec) = state.tasks.get_mut(id) {
            rec.retry_pending = true;
        }
        drop(state);
        Some(self.create_with_lineage(kind, title, target, runner, Some(lineage)))
    }

    pub fn clear_finished(&self) {
        let mut state = self.state.lock().unwrap();
        let finished: Vec<String> = state
            .tasks
            .iter()
            .filter(|(_, r)| {
                matches!(
                    r.info.status,
                    TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
                ) && !state.lineage_in_flight.get(&r.lineage).copied().unwrap_or(false)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for id in finished {
            state.tasks.remove(&id);
            state.order.retain(|x| x != &id);
            state.emitted_rev.remove(&id);
        }
    }

    fn pump(self: &Arc<Self>) {
        let mut guard = self.state.lock().unwrap();
        let mut extra_emits: Vec<(String, u64, TaskInfo)> = Vec::new();
        let limit = self.concurrency.load(Ordering::Relaxed) as usize;
        loop {
            let prepared = {
                let state = &mut *guard;
                if state.active >= limit {
                    break;
                }
                let Some(id) = pop_runnable(state) else {
                    break;
                };
                let Some(mut rec) = state.tasks.remove(&id) else {
                    continue;
                };
                if rec.cancel.load(Ordering::Relaxed) {
                    rec.rev += 1;
                    let rev = rec.rev;
                    rec.info.status = TaskStatus::Cancelled;
                    rec.info.message = "已取消".into();
                    rec.info.error = None;
                    rec.info.updated_at = now_millis();
                    extra_emits.push((id.clone(), rev, rec.info.clone()));
                    state.tasks.insert(id, rec);
                    continue;
                }
                rec.rev += 1;
                let rev = rec.rev;
                rec.info.status = TaskStatus::Running;
                rec.info.message = "进行中".into();
                rec.info.error = None;
                rec.info.updated_at = now_millis();
                let snapshot = rec.info.clone();
                let runner = rec.runner.clone();
                let cancel = rec.cancel.clone();
                let lineage = rec.lineage;
                state.tasks.insert(id.clone(), rec);
                state.active += 1;
                state.lineage_in_flight.insert(lineage, true);
                let ctx = TaskContext {
                    id: id.clone(),
                    cancel: cancel.clone(),
                    manager: self.clone(),
                };
                Some((id, rev, snapshot, runner, cancel, lineage, ctx))
            };
            // 必须在 emit 回调与 spawn 之前释放状态锁，避免监听器重入死锁。
            drop(guard);
            for (id, rev, s) in extra_emits.drain(..) {
                self.emit(&id, rev, s);
            }
            if let Some((id, rev, snapshot, runner, cancel, lineage, ctx)) = prepared {
                self.emit(&id, rev, snapshot);
                let mgr = self.clone();
                std::thread::spawn(move || {
                    let err = match runner(ctx) {
                        Ok(()) if cancel.load(Ordering::Relaxed) => Some(CoreError::Cancelled),
                        Ok(()) => None,
                        Err(CoreError::Cancelled) => Some(CoreError::Cancelled),
                        Err(e) => Some(e),
                    };
                    mgr.finish(&id, lineage, err);
                });
            }
            guard = self.state.lock().unwrap();
        }
        drop(guard);
        for (id, rev, s) in extra_emits {
            self.emit(&id, rev, s);
        }
    }

    fn finish(self: &Arc<Self>, id: &str, lineage: u64, err: Option<CoreError>) {
        let mut state = self.state.lock().unwrap();
        state.active = state.active.saturating_sub(1);
        let snapshot = if let Some(rec) = state.tasks.get_mut(id) {
            // 终态幂等：已终结的任务不再被迟到的结果改写。
            if !matches!(
                rec.info.status,
                TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
            ) {
                rec.rev += 1;
                if rec.cancel.load(Ordering::Relaxed)
                    || matches!(err, Some(CoreError::Cancelled))
                {
                    rec.info.status = TaskStatus::Cancelled;
                    rec.info.message = "已取消".into();
                    rec.info.error = None;
                } else if let Some(e) = err.as_ref() {
                    rec.info.status = TaskStatus::Error;
                    rec.info.message = "失败".into();
                    rec.info.error = Some(redact_task_error(e));
                } else {
                    rec.info.status = TaskStatus::Done;
                    rec.info.progress = 100.0;
                    rec.info.message = "完成".into();
                    rec.info.error = None;
                }
                rec.info.updated_at = now_millis();
            }
            Some((rec.rev, rec.info.clone()))
        } else {
            None
        };
        // 允许同 lineage 的下一个任务启动（先清除 in-flight）。
        let still_active = state
            .tasks
            .values()
            .any(|r| r.lineage == lineage && r.info.status == TaskStatus::Running);
        if !still_active {
            state.lineage_in_flight.insert(lineage, false);
        }
        drop(state);
        if let Some((rev, s)) = snapshot {
            self.emit(id, rev, s);
        }
        self.pump();
    }

    fn emit(&self, id: &str, rev: u64, snapshot: TaskInfo) {
        {
            let mut state = self.state.lock().unwrap();
            let last = state.emitted_rev.entry(id.to_owned()).or_insert(0);
            if rev <= *last {
                return;
            }
            *last = rev;
        }
        let listeners = self.listeners.lock().unwrap().clone();
        for l in listeners {
            l(snapshot.clone());
        }
    }

    fn update_progress(&self, id: &str, done: u64, total: u64) {
        let mut state = self.state.lock().unwrap();
        let Some(rec) = state.tasks.get_mut(id) else {
            return;
        };
        if rec.info.status != TaskStatus::Running {
            return;
        }
        rec.info.done_bytes = rec.info.done_bytes.max(done);
        rec.info.total_bytes = rec.info.total_bytes.max(total);
        let pct = if rec.info.total_bytes > 0 {
            (rec.info.done_bytes as f64 / rec.info.total_bytes as f64) * 100.0
        } else {
            0.0
        };
        if pct.is_finite() {
            rec.info.progress = rec.info.progress.max(pct.min(100.0) as f32);
        }
        rec.rev += 1;
        let rev = rec.rev;
        rec.info.updated_at = now_millis();
        let s = rec.info.clone();
        drop(state);
        self.emit(id, rev, s);
    }

    fn update_message(&self, id: &str, message: String) {
        let mut state = self.state.lock().unwrap();
        if let Some(rec) = state.tasks.get_mut(id) {
            if rec.info.status == TaskStatus::Running {
                rec.rev += 1;
                let rev = rec.rev;
                rec.info.message = message.chars().take(600).collect();
                rec.info.updated_at = now_millis();
                let s = rec.info.clone();
                drop(state);
                self.emit(id, rev, s);
            }
        }
    }

    fn update_title(&self, id: &str, title: String) {
        let mut state = self.state.lock().unwrap();
        if let Some(rec) = state.tasks.get_mut(id) {
            if rec.info.status == TaskStatus::Running {
                rec.rev += 1;
                let rev = rec.rev;
                rec.info.title = title.chars().take(512).collect();
                rec.info.updated_at = now_millis();
                let s = rec.info.clone();
                drop(state);
                self.emit(id, rev, s);
            }
        }
    }
}

/// 错误落盘/上报前统一脱敏：URL 查询密钥 + Bearer 令牌，并按字符数限长。
fn redact_task_error(err: &CoreError) -> String {
    let text = err.to_string();
    let mut known = Vec::new();
    let needle = b"bearer ";
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let start = i + needle.len();
            let mut end = start;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b',' | b'"' | b'\'')
            {
                end += 1;
            }
            if end - start >= 6 {
                if let Ok(token) = std::str::from_utf8(&bytes[start..end]) {
                    known.push(token.to_owned());
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    let redacted = redact_secrets(&text, &known);
    redacted.chars().take(600).collect()
}

fn pop_runnable(state: &mut TaskState) -> Option<String> {
    while let Some(id) = state.pending.pop_front() {
        if let Some(rec) = state.tasks.get(&id) {
            if rec.info.status == TaskStatus::Queued && !rec.cancel.load(Ordering::Relaxed) {
                return Some(id);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn concurrency_limit_and_progress() {
        let mgr = TaskManager::new(2);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for i in 0..5 {
            let a = active.clone();
            let p = peak.clone();
            tasks.push(mgr.create(
                TaskKind::Asset,
                format!("task-{i}"),
                None,
                Arc::new(move |ctx| {
                    let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
                    p.fetch_max(cur, Ordering::SeqCst);
                    ctx.progress(10, 100);
                    ctx.progress(50, 100);
                    ctx.progress(30, 100); // 单调过滤
                    assert_eq!(ctx.manager.get(ctx.id()).unwrap().done_bytes, 50);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    a.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }),
            ));
        }
        // 等待全部完成
        for _ in 0..200 {
            if mgr.list().iter().all(|t| t.status == TaskStatus::Done) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(mgr.list().len(), 5);
        assert!(mgr.list().iter().all(|t| t.status == TaskStatus::Done));
        assert_eq!(mgr.get(&tasks[0].id).unwrap().done_bytes, 50);
        assert_eq!(mgr.get(&tasks[0].id).unwrap().progress, 100.0); // 完成后置 100%
    }

    #[test]
    fn cancel_and_retry() {
        let mgr = TaskManager::new(1);
        let gate = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let g = gate.clone();
        let r = runs.clone();
        let task = mgr.create(
            TaskKind::Version,
            "download",
            None,
            Arc::new(move |ctx| {
                r.fetch_add(1, Ordering::SeqCst);
                while !g.load(Ordering::Relaxed) && !ctx.is_cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                ctx.check_cancelled()
            }),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(mgr.cancel(&task.id));
        gate.store(true, Ordering::SeqCst);
        for _ in 0..100 {
            if mgr.get(&task.id).unwrap().status == TaskStatus::Cancelled {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(mgr.get(&task.id).unwrap().status, TaskStatus::Cancelled);

        gate.store(true, Ordering::SeqCst); // 让重试立即完成
        let retried = mgr.retry(&task.id).unwrap();
        assert_ne!(retried.id, task.id);
        for _ in 0..100 {
            if mgr.get(&retried.id).unwrap().status == TaskStatus::Done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(mgr.get(&retried.id).unwrap().status, TaskStatus::Done);
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    fn wait_terminal(mgr: &Arc<TaskManager>, id: &str) -> TaskInfo {
        for _ in 0..200 {
            if let Some(info) = mgr.get(id) {
                if matches!(
                    info.status,
                    TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
                ) {
                    return info;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("task {id} never reached a terminal status");
    }

    #[test]
    fn runner_error_is_redacted_and_retry_succeeds() {
        let mgr = TaskManager::new(1);
        let attempts = Arc::new(AtomicUsize::new(0));
        let a = attempts.clone();
        let task = mgr.create(
            TaskKind::Asset,
            "download",
            None,
            Arc::new(move |_ctx| {
                if a.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(CoreError::Http(
                        "https://x.test/f?apiKey=FAKEKEYVALUE123&token=FAKETOKEN999 Bearer FAKEBEARERTOKEN456".into(),
                    ))
                } else {
                    Ok(())
                }
            }),
        );
        let failed = wait_terminal(&mgr, &task.id);
        assert_eq!(failed.status, TaskStatus::Error);
        assert_eq!(failed.message, "失败");
        let err = failed.error.expect("error message should be stored");
        assert!(err.contains("<REDACTED>"));
        for secret in ["FAKEKEYVALUE123", "FAKETOKEN999", "FAKEBEARERTOKEN456"] {
            assert!(!err.contains(secret), "secret leaked into task error: {err}");
        }
        assert!(err.chars().count() <= 600);

        let retried = mgr.retry(&task.id).expect("error task must be retryable");
        assert_ne!(retried.id, task.id);
        let done = wait_terminal(&mgr, &retried.id);
        assert_eq!(done.status, TaskStatus::Done);
        assert_eq!(done.error, None);
        assert_eq!(done.progress, 100.0);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn cancellation_wins_over_late_runner_error_and_retry_is_clean() {
        let mgr = TaskManager::new(1);
        let gate = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let g = gate.clone();
        let r = runs.clone();
        let task = mgr.create(
            TaskKind::Version,
            "cancel-then-error",
            None,
            Arc::new(move |ctx| {
                if r.fetch_add(1, Ordering::SeqCst) > 0 {
                    return Ok(());
                }
                while !g.load(Ordering::Relaxed) && !ctx.is_cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                ctx.check_cancelled()?;
                Err(CoreError::Http("late error that must not overwrite cancel".into()))
            }),
        );
        for _ in 0..100 {
            if mgr.get(&task.id).unwrap().status == TaskStatus::Running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(mgr.cancel(&task.id));
        gate.store(true, Ordering::SeqCst);
        let cancelled = wait_terminal(&mgr, &task.id);
        assert_eq!(cancelled.status, TaskStatus::Cancelled);
        assert_eq!(cancelled.message, "已取消");
        assert_eq!(cancelled.error, None);

        let retried = mgr.retry(&task.id).expect("cancelled task must be retryable");
        let done = wait_terminal(&mgr, &retried.id);
        assert_eq!(done.status, TaskStatus::Done);
        assert_eq!(done.error, None);
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn explicit_cancelled_result_is_terminal_cancelled() {
        let mgr = TaskManager::new(1);
        let task = mgr.create(
            TaskKind::Mod,
            "downstream-cancel",
            None,
            Arc::new(|_ctx| Err(CoreError::Cancelled)),
        );
        let info = wait_terminal(&mgr, &task.id);
        assert_eq!(info.status, TaskStatus::Cancelled);
        assert_eq!(info.error, None);
        assert!(mgr.retry(&task.id).is_some());
    }

    #[test]
    fn no_deadlock_with_reentrant_listener_and_concurrent_churn() {
        let mgr = TaskManager::new(2);
        let mgr_reentrant = mgr.clone();
        mgr.on_update(Arc::new(move |snap| {
            let _ = mgr_reentrant.list();
            let _ = mgr_reentrant.get(&snap.id);
            mgr_reentrant.set_concurrency(2);
        }));
        let terminal = Arc::new(AtomicUsize::new(0));
        let term = terminal.clone();
        mgr.on_update(Arc::new(move |snap| {
            if matches!(
                snap.status,
                TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
            ) {
                term.fetch_add(1, Ordering::SeqCst);
            }
        }));

        let (tx, rx) = std::sync::mpsc::channel();
        let mgr_churn = mgr.clone();
        let churn = std::thread::spawn(move || {
            for _ in 0..10 {
                mgr_churn.clear_finished();
                let _ = mgr_churn.list();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = tx.send(());
        });

        for i in 0..8 {
            let fail = i % 3 == 0;
            mgr.create(
                TaskKind::Asset,
                format!("churn-{i}"),
                None,
                Arc::new(move |ctx| {
                    ctx.progress(1, 2);
                    ctx.message("step");
                    ctx.set_title("renamed");
                    if fail {
                        Err(CoreError::Http("fake task failure".into()))
                    } else {
                        Ok(())
                    }
                }),
            );
        }
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "manager churn deadlocked"
        );
        churn.join().unwrap();
        for _ in 0..200 {
            if terminal.load(Ordering::SeqCst) == 8 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(terminal.load(Ordering::SeqCst), 8);
        assert!(mgr.list().iter().all(|t| matches!(
            t.status,
            TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
        )));
    }
    #[test]
    fn listener_reentrancy_does_not_deadlock() {
        let mgr = TaskManager::new(2);
        let mgr2 = mgr.clone();
        mgr.on_update(Arc::new(move |_| {
            let _ = mgr2.list(); // 监听器重入读取任务列表
        }));
        for i in 0..4 {
            mgr.create(TaskKind::Asset, format!("x{i}"), None, Arc::new(|_| Ok(())));
        }
        for _ in 0..200 {
            if mgr.list().iter().all(|t| t.status == TaskStatus::Done) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(mgr.list().len(), 4);
    }

    #[test]
    fn listener_never_receives_stale_queued_snapshot_after_completion() {
        use std::time::Duration;
        let mgr = TaskManager::new(1);
        let gate = Arc::new(AtomicBool::new(false));
        let g = gate.clone();
        let blocker = mgr.create(
            TaskKind::Asset,
            "blocker",
            None,
            Arc::new(move |ctx| {
                while !g.load(Ordering::Relaxed) && !ctx.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                ctx.check_cancelled()
            }),
        );
        for _ in 0..200 {
            if mgr.get(&blocker.id).unwrap().status == TaskStatus::Running {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(mgr.get(&blocker.id).unwrap().status, TaskStatus::Running);

        let recorded = Arc::new(Mutex::new(Vec::<TaskInfo>::new()));
        let rec = recorded.clone();
        let (tx_done, rx_done) = std::sync::mpsc::channel();
        mgr.on_update(Arc::new(move |snap| {
            rec.lock().unwrap().push(snap.clone());
            if snap.title == "late-queued" && snap.status == TaskStatus::Done {
                let _ = tx_done.send(());
            }
        }));
        let gate2 = gate.clone();
        let rx_done = Mutex::new(rx_done);
        mgr.on_update(Arc::new(move |snap| {
            if snap.title == "late-queued" && snap.status == TaskStatus::Queued {
                gate2.store(true, Ordering::Relaxed);
                assert!(
                    rx_done.lock().unwrap().recv_timeout(Duration::from_secs(3)).is_ok(),
                    "late-queued task never completed while create() was inside emit"
                );
            }
        }));

        let created = mgr.create(TaskKind::Asset, "late-queued", None, Arc::new(|_| Ok(())));
        let last = recorded
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|s| s.id == created.id)
            .unwrap()
            .clone();
        assert_eq!(last.status, TaskStatus::Done);
        assert_eq!(mgr.get(&created.id).unwrap().status, TaskStatus::Done);
    }
}
