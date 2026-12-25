import crypto from 'node:crypto';
import { EventEmitter } from 'node:events';
import type { TaskInfo, TaskKind, TaskStatus } from '../shared/types';

export interface TaskContext {
  signal: AbortSignal;
  progress: (done: number, total: number, message?: string) => void;
  message: (text: string) => void;
  setTitle: (title: string) => void;
}

type TaskRunner = (ctx: TaskContext) => Promise<void>;

interface InternalTask {
  info: TaskInfo;
  runner: TaskRunner;
  controller: AbortController;
  seq: number;
  lineage: string;
  finalized: boolean;
}

const TERMINAL_STATUSES = new Set<TaskStatus>(['done', 'error', 'cancelled']);
const CANCELLED_MESSAGE = '已取消';

function isTerminal(status: TaskStatus): boolean {
  return TERMINAL_STATUSES.has(status);
}

/** Only accept finite, non-negative byte counts; reject NaN, Infinity and negatives. */
function finiteNonNegative(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : null;
}

export class TaskManager extends EventEmitter {
  private tasks = new Map<string, InternalTask>();
  // Count of attempts per lineage still inside run() (including runner cleanup).
  // Survives clearFinished() so a cancelled task's late cleanup still blocks its retry.
  private lineageInFlight = new Map<string, number>();
  private active = 0;
  private concurrency = 4;
  private seq = 0;

  setConcurrency(n: number): void {
    if (Number.isNaN(n)) return;
    this.concurrency = Math.max(1, Math.min(8, Math.floor(n)));
    this.pump();
  }

  list(): TaskInfo[] {
    return [...this.tasks.values()]
      .sort((a, b) => b.seq - a.seq)
      .map((t) => ({ ...t.info }));
  }

  get(id: string): TaskInfo | undefined {
    const info = this.tasks.get(id)?.info;
    return info ? { ...info } : undefined;
  }

  create(kind: TaskKind, title: string, runner: TaskRunner, opts: { target?: string; retryable?: boolean } = {}): TaskInfo {
    const id = crypto.randomUUID();
    const now = new Date().toISOString();
    const info: TaskInfo = {
      id,
      kind,
      title,
      status: 'queued',
      progress: 0,
      doneBytes: 0,
      totalBytes: 0,
      message: '排队中…',
      cancellable: true,
      retryable: opts.retryable ?? true,
      createdAt: now,
      updatedAt: now,
      target: opts.target,
    };
    const task: InternalTask = {
      info,
      runner,
      controller: new AbortController(),
      seq: ++this.seq,
      lineage: id,
      finalized: false,
    };
    this.tasks.set(id, task);
    this.emitOne(task);
    this.pump();
    return { ...info };
  }

  /** Emit an immutable snapshot only while the task is still registered. */
  private emitOne(task: InternalTask): void {
    if (this.tasks.get(task.info.id) !== task) return;
    try {
      this.emit('update', { ...task.info });
    } catch {
      // A failing IPC/UI listener must never leak an active slot or corrupt state.
    }
  }

  private lineageBusy(lineage: string): boolean {
    return (this.lineageInFlight.get(lineage) ?? 0) > 0;
  }

  private pump(): void {
    while (this.active < this.concurrency) {
      const next = [...this.tasks.values()].find(
        (t) => t.info.status === 'queued' && !this.lineageBusy(t.lineage),
      );
      if (!next) break;
      this.active++;
      void this.run(next);
    }
  }

  /** True only while the task can still legitimately mutate its own state. */
  private canMutate(task: InternalTask): boolean {
    const { info, controller } = task;
    return (
      this.tasks.get(info.id) === task &&
      !task.finalized &&
      info.status === 'running' &&
      !controller.signal.aborted
    );
  }

  /** Perform exactly one terminal transition per registered task. */
  private finalize(task: InternalTask, status: TaskStatus, message: string, error?: string): boolean {
    if (task.finalized || !isTerminal(status) || this.tasks.get(task.info.id) !== task) return false;
    const { info, controller } = task;
    task.finalized = true;
    if (status === 'cancelled') controller.abort();
    info.status = status;
    info.message = message;
    info.error = error;
    info.cancellable = false;
    info.updatedAt = new Date().toISOString();
    if (status === 'done') {
      if (info.totalBytes > 0) info.doneBytes = Math.max(info.doneBytes, info.totalBytes);
      info.progress = 100;
    }
    this.emitOne(task);
    return true;
  }

  private async run(task: InternalTask): Promise<void> {
    const { info, runner, controller } = task;
    this.lineageInFlight.set(task.lineage, (this.lineageInFlight.get(task.lineage) ?? 0) + 1);
    try {
      if (this.tasks.get(info.id) !== task || task.finalized || info.status !== 'queued') return;
      if (controller.signal.aborted) {
        this.finalize(task, 'cancelled', CANCELLED_MESSAGE);
        return;
      }

      info.status = 'running';
      info.updatedAt = new Date().toISOString();
      info.cancellable = true;
      this.emitOne(task);
      if (!this.canMutate(task)) return;

      const ctx: TaskContext = {
        signal: controller.signal,
        progress: (done, total, message) => {
          if (!this.canMutate(task)) return;
          const safeDone = finiteNonNegative(done);
          const safeTotal = finiteNonNegative(total);
          if (safeDone === null || safeTotal === null) return;
          // Bytes and progress never decrease, even when a runner retries internally.
          const nextTotal = Math.max(info.totalBytes, safeTotal);
          const rawDone = Math.max(info.doneBytes, safeDone);
          const nextDone = nextTotal > 0 ? Math.min(nextTotal, rawDone) : rawDone;
          const computed = nextTotal > 0
            ? Math.min(100, Math.max(0, Math.round((nextDone / nextTotal) * 100)))
            : info.progress;
          const nextProgress = Math.max(info.progress, Math.min(100, computed));
          const nextMessage = message ? message : info.message;
          if (
            nextDone === info.doneBytes &&
            nextTotal === info.totalBytes &&
            nextProgress === info.progress &&
            nextMessage === info.message
          ) return;
          info.doneBytes = nextDone;
          info.totalBytes = nextTotal;
          info.progress = nextProgress;
          info.message = nextMessage;
          info.updatedAt = new Date().toISOString();
          this.emitOne(task);
        },
        message: (text) => {
          if (!this.canMutate(task) || text === info.message) return;
          info.message = text;
          info.updatedAt = new Date().toISOString();
          this.emitOne(task);
        },
        setTitle: (title) => {
          if (!this.canMutate(task) || title === info.title) return;
          info.title = title;
          info.updatedAt = new Date().toISOString();
          this.emitOne(task);
        },
      };

      try {
        await runner(ctx);
      } catch (err) {
        if (this.canMutate(task)) {
          const text = err instanceof Error ? err.message : String(err);
          if (text === CANCELLED_MESSAGE) {
            this.finalize(task, 'cancelled', CANCELLED_MESSAGE);
          } else {
            this.finalize(task, 'error', '失败', (text || '未知错误').slice(0, 600));
          }
        }
      }
      if (this.canMutate(task)) {
        this.finalize(task, 'done', '完成');
      }
    } finally {
      // Runs on every exit path (including listener exceptions) so slots never leak.
      this.active--;
      const remaining = (this.lineageInFlight.get(task.lineage) ?? 1) - 1;
      if (remaining > 0) this.lineageInFlight.set(task.lineage, remaining);
      else this.lineageInFlight.delete(task.lineage);
      this.pump();
    }
  }

  cancel(id: string): boolean {
    const task = this.tasks.get(id);
    if (!task || task.finalized || (task.info.status !== 'queued' && task.info.status !== 'running')) {
      return false;
    }
    return this.finalize(task, 'cancelled', CANCELLED_MESSAGE);
  }

  retry(id: string): TaskInfo | null {
    const task = this.tasks.get(id);
    if (!task || !task.info.retryable) return null;
    if (task.info.status !== 'error' && task.info.status !== 'cancelled') return null;
    // Repeated clicks on the same terminal task (or another attempt of its lineage)
    // reuse the single queued/running retry instead of spawning parallel runners.
    const pending = [...this.tasks.values()].find(
      (t) => t !== task && t.lineage === task.lineage &&
        (t.info.status === 'queued' || t.info.status === 'running'),
    );
    if (pending) return { ...pending.info };
    const now = new Date().toISOString();
    const fresh: InternalTask = {
      info: {
        ...task.info,
        id: crypto.randomUUID(),
        status: 'queued',
        progress: 0,
        doneBytes: 0,
        totalBytes: 0,
        message: '重试排队中…',
        error: undefined,
        cancellable: true,
        createdAt: now,
        updatedAt: now,
      },
      runner: task.runner,
      controller: new AbortController(),
      seq: ++this.seq,
      lineage: task.lineage,
      finalized: false,
    };
    this.tasks.set(fresh.info.id, fresh);
    this.emitOne(fresh);
    this.pump();
    return { ...fresh.info };
  }

  clearFinished(): void {
    for (const [id, t] of this.tasks) {
      if (t.finalized && isTerminal(t.info.status)) this.tasks.delete(id);
    }
  }

  cancelAll(): void {
    for (const id of [...this.tasks.keys()]) this.cancel(id);
  }
}
