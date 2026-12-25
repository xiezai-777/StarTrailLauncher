//! 进程生命周期：安全 spawn、独立 stdout/stderr pump、有界日志、redaction、结束回收与精准 stop。
//! 只操作自己 spawn 的 `ProcessHandle`，绝不按 PID 杀其他进程。

use crate::constants::MAX_LOGS;
use crate::launch::command::redact_for_log;
use crate::model::{LogEntry, RunningProcess};
use crate::tasks::now_millis;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

const MAX_RECENT_EXITS: usize = 64;
const MAX_LOG_LINES_PER_CALL: usize = 2000;
const MAX_LOG_LINE_CHARS: usize = 4000;
const OVERLONG_LINE_NOTICE: &str = "[日志行过长，已省略]";
const POLL_INTERVAL_MS: u64 = 25;

/// 外部/pack 可能注入 JVM 参数或配置文件、代理的环境变量；spawn 前一律移除。
const INJECTABLE_JVM_ENV: &[&str] = &[
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "JDK_JAVAC_OPTIONS",
    "CLASSPATH",
    "JAVA_OPTS",
    "JAVA_START_FLAGS",
    "IBM_JAVA_OPTIONS",
    "JAVAC_OPTIONS",
    "OPENJDK_JAVA_OPTIONS",
    "JAVA_VM_OPTIONS",
    "LOG4J_CONFIGURATION_FILE",
    "LOG4J2_CONFIGURATION_FILE",
];

/// 封装真实或测试用子进程句柄；所有方法仅作用于本句柄对应的进程。
pub trait ProcessHandle: Send {
    fn id(&self) -> u32;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    fn kill(&mut self) -> io::Result<()>;
    fn wait(&mut self) -> io::Result<i32>;
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
}

/// 进程创建抽象，测试可注入无害的 fake spawner；生产使用 `RealSpawner`。
pub trait ProcessSpawner: Send + Sync {
    fn spawn(&self, command: &mut Command, cwd: &Path) -> io::Result<Box<dyn ProcessHandle>>;
}

pub struct RealSpawner;

impl ProcessSpawner for RealSpawner {
    fn spawn(&self, cmd: &mut Command, cwd: &Path) -> io::Result<Box<dyn ProcessHandle>> {
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in INJECTABLE_JVM_ENV {
            cmd.env_remove(var);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd.spawn()?;
        Ok(Box::new(RealProcessHandle::new(child)))
    }
}

struct RealProcessHandle {
    child: Child,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

impl RealProcessHandle {
    fn new(mut child: Child) -> Self {
        // 必须立刻取出真实 pipe，否则 pump 无法读到子进程输出，真实 Java 可能阻塞在满 pipe 上。
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Self {
            child,
            stdout,
            stderr,
        }
    }
}

impl Drop for RealProcessHandle {
    fn drop(&mut self) {
        // 只终止自身拥有的 Child（绝不按 PID 杀其他进程），并回收退出状态。
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ProcessHandle for RealProcessHandle {
    fn id(&self) -> u32 {
        self.child.id()
    }
    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        self.child.try_wait().map(|s| s.map(|st| st.code().unwrap_or(-1)))
    }
    fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
    fn wait(&mut self) -> io::Result<i32> {
        if self.stdout.is_none() && self.stderr.is_none() {
            return self.child.wait().map(|s| s.code().unwrap_or(-1));
        }
        // 句柄仍持有 pipe 时先不阻塞 wait，由轮询循环在 pipe 被 take 后回收。
        match self.child.try_wait()? {
            Some(s) => Ok(s.code().unwrap_or(-1)),
            None => Ok(-1),
        }
    }
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stdout.take().map(|v| Box::new(v) as Box<dyn Read + Send>)
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stderr.take().map(|v| Box::new(v) as Box<dyn Read + Send>)
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) struct ProcessRecord {
    pub instance_id: String,
    pub pid: u32,
    pub started_at: u64,
    pub handle: Mutex<Box<dyn ProcessHandle>>,
    pub secrets: Vec<String>,
    pub finished: AtomicBool,
    pub streams_remaining: AtomicUsize,
    pub streams_done: AtomicBool,
    pub reaper_done: AtomicBool,
    pub exit_code: AtomicI32,
}

impl ProcessRecord {
    pub(crate) fn finish_if_ready(self: &Arc<Self>, state: &Arc<Mutex<LaunchState>>) {
        if !self.streams_done.load(Ordering::Acquire) || !self.reaper_done.load(Ordering::Acquire) {
            return;
        }
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let code = {
            let mut h = lock(&self.handle);
            h.wait().unwrap_or_else(|_| self.exit_code.load(Ordering::Acquire))
        };
        let exit_code = if code == -1 && self.exit_code.load(Ordering::Acquire) != -1 {
            self.exit_code.load(Ordering::Acquire)
        } else {
            code
        };
        let mut st = lock(state);
        if st
            .running
            .get(&self.instance_id)
            .map(|cur| Arc::ptr_eq(cur, self))
            .unwrap_or(false)
        {
            st.running.remove(&self.instance_id);
        }
        st.recent.push_back(RunningProcess {
            instance_id: self.instance_id.clone(),
            pid: self.pid,
            started_at: self.started_at,
            exit_code: Some(exit_code),
            running: false,
        });
        while st.recent.len() > MAX_RECENT_EXITS {
            st.recent.pop_front();
        }
        let level = if exit_code == 0 { "info" } else { "warn" };
        st.append_log(
            &self.instance_id,
            level,
            "launcher",
            &format!("游戏进程已退出，退出码 {exit_code}"),
            &self.secrets,
        );
    }
}

pub(crate) struct LaunchState {
    pub running: BTreeMap<String, Arc<ProcessRecord>>,
    pub recent: VecDeque<RunningProcess>,
    pub logs: VecDeque<LogEntry>,
    pub next_log_id: u64,
}

impl Default for LaunchState {
    fn default() -> Self {
        Self {
            running: BTreeMap::new(),
            recent: VecDeque::new(),
            logs: VecDeque::new(),
            next_log_id: 1,
        }
    }
}

impl LaunchState {
    pub fn append_log(
        &mut self,
        instance_id: &str,
        level: &str,
        source: &str,
        text: &str,
        secrets: &[String],
    ) {
        let Some(safe) = sanitize_log(text, secrets) else {
            return;
        };
        let entry = LogEntry {
            id: self.next_log_id,
            instance_id: instance_id.to_owned(),
            timestamp: now_millis(),
            level: level.to_owned(),
            source: source.to_owned(),
            text: safe,
        };
        self.next_log_id += 1;
        self.logs.push_back(entry);
        while self.logs.len() > MAX_LOGS {
            self.logs.pop_front();
        }
    }

    pub fn status(&self) -> Vec<RunningProcess> {
        let mut out: Vec<RunningProcess> = self
            .running
            .values()
            .map(|r| RunningProcess {
                instance_id: r.instance_id.clone(),
                pid: r.pid,
                started_at: r.started_at,
                exit_code: None,
                running: true,
            })
            .collect();
        out.extend(self.recent.iter().cloned());
        out
    }

    pub fn is_running(&self, instance_id: &str) -> bool {
        self.running.contains_key(instance_id)
    }

    pub fn logs(&self, instance_id: Option<&str>, limit: usize) -> Vec<LogEntry> {
        let limit = limit.clamp(1, MAX_LOG_LINES_PER_CALL);
        self.logs
            .iter()
            .rev()
            .filter(|e| instance_id.map(|id| e.instance_id == id).unwrap_or(true))
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    pub fn clear_logs(&mut self) {
        self.logs.clear();
    }
}

/// 先对整行完成安全脱敏，再清理控制字符；超长行宁可整行省略并提示，绝不截断成半行。
pub(crate) fn sanitize_log(text: &str, secrets: &[String]) -> Option<String> {
    let redacted = redact_for_log(text, secrets);
    let cleaned: String = redacted
        .chars()
        .map(|c| if c == '\r' || c == '\n' || c == '\0' { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.chars().count() > MAX_LOG_LINE_CHARS {
        Some(OVERLONG_LINE_NOTICE.to_owned())
    } else {
        Some(trimmed.to_owned())
    }
}

struct LineFeeder {
    instance_id: String,
    source: &'static str,
    secrets: Vec<String>,
    state: Arc<Mutex<LaunchState>>,
    pending: String,
    /// 当前行超过缓冲区上限，丢弃至换行符为止；跨 chunk 的 token 绝不输出。
    dropping: bool,
}

impl LineFeeder {
    fn new(
        instance_id: String,
        source: &'static str,
        secrets: Vec<String>,
        state: Arc<Mutex<LaunchState>>,
    ) -> Self {
        Self {
            instance_id,
            source,
            secrets,
            state,
            pending: String::new(),
            dropping: false,
        }
    }

    fn emit_line(&mut self, line: &str) {
        let Some(text) = sanitize_log(line, &self.secrets) else {
            return;
        };
        let level = if self.source == "stderr"
            && ["error", "exception", "fatal"].iter().any(|k| text.to_ascii_lowercase().contains(k))
        {
            "error"
        } else if self.source == "stderr" {
            "warn"
        } else {
            "info"
        };
        let mut st = lock(&self.state);
        st.append_log(&self.instance_id, level, self.source, &text, &self.secrets);
    }

    fn emit_omitted(&mut self) {
        let mut st = lock(&self.state);
        st.append_log(
            &self.instance_id,
            "warn",
            self.source,
            OVERLONG_LINE_NOTICE,
            &self.secrets,
        );
    }

    fn push(&mut self, chunk: &[u8]) {
        let lossy = String::from_utf8_lossy(chunk);
        let mut text = lossy.as_ref();
        if self.dropping {
            match text.find('\n') {
                Some(pos) => {
                    self.dropping = false;
                    text = &text[pos + 1..];
                    if text.is_empty() {
                        return;
                    }
                }
                None => return,
            }
        }
        self.pending.push_str(&text.replace('\0', ""));
        while let Some(pos) = self.pending.find('\n') {
            let mut line = self.pending[..pos].to_owned();
            if line.ends_with('\r') {
                line.pop();
            }
            self.pending.drain(..pos + 1);
            if line.len() > crate::constants::MAX_LINE_BUFFER {
                self.emit_omitted();
                continue;
            }
            self.emit_line(&line);
        }
        // 尚未遇到换行符但已超长：整行丢弃，并把后续 chunk 丢弃到换行符为止。
        if self.pending.len() > crate::constants::MAX_LINE_BUFFER {
            self.pending.clear();
            self.dropping = true;
            self.emit_omitted();
        }
    }

    fn flush(&mut self) {
        let line = std::mem::take(&mut self.pending);
        self.dropping = false;
        self.emit_line(&line);
    }
}

/// 启动两个独立 pipe pump 与一个回收线程；所有线程仅持有本记录的 Arc。
/// pipe 在 spawn 时取出并传入，避免 pump 与 spawn 竞态丢失输出。
pub(crate) fn attach_pumps_with_readers(
    record: Arc<ProcessRecord>,
    state: Arc<Mutex<LaunchState>>,
    stdout: Option<Box<dyn Read + Send>>,
    stderr: Option<Box<dyn Read + Send>>,
) {
    for (source, reader) in [("stdout", stdout), ("stderr", stderr)] {
        let rec = Arc::clone(&record);
        let st = Arc::clone(&state);
        let name = format!("startrail-{}-{}", source, record.instance_id);
        let spawned = thread::Builder::new().name(name).spawn(move || {
            if let Some(mut reader) = reader {
                let mut feeder = LineFeeder::new(
                    rec.instance_id.clone(),
                    source,
                    rec.secrets.clone(),
                    Arc::clone(&st),
                );
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => feeder.push(&buf[..n]),
                        Err(_) => break,
                    }
                }
                feeder.flush();
            }
            if rec.streams_remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                rec.streams_done.store(true, Ordering::Release);
            }
            rec.finish_if_ready(&st);
        });
        if spawned.is_err() {
            if record.streams_remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                record.streams_done.store(true, Ordering::Release);
            }
            record.finish_if_ready(&state);
        }
    }
    let rec = Arc::clone(&record);
    let st = Arc::clone(&state);
    let name = format!("startrail-reaper-{}", record.instance_id);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        // 轮询 try_wait 而非长期持锁 wait，确保 stop() 始终能取得句柄调用 kill()。
        loop {
            let status = {
                let mut h = lock(&rec.handle);
                h.try_wait()
            };
            match status {
                Ok(Some(code)) => {
                    rec.exit_code.store(code, Ordering::Release);
                    break;
                }
                Err(_) => {
                    rec.exit_code.store(-1, Ordering::Release);
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(POLL_INTERVAL_MS)),
            }
        }
        rec.reaper_done.store(true, Ordering::Release);
        rec.finish_if_ready(&st);
    });
    if spawned.is_err() {
        record.reaper_done.store(true, Ordering::Release);
        record.finish_if_ready(&state);
    }
}

/// 仅终止本实例记录对应的进程句柄，返回是否成功发出终止信号。
pub(crate) fn stop_record(record: &Arc<ProcessRecord>, state: &Arc<Mutex<LaunchState>>) -> bool {
    let res = {
        let mut h = lock(&record.handle);
        h.kill()
    };
    if res.is_err() {
        let mut st = lock(state);
        st.append_log(
            &record.instance_id,
            "warn",
            "launcher",
            "停止进程失败或进程已退出",
            &record.secrets,
        );
        false
    } else {
        true
    }
}
