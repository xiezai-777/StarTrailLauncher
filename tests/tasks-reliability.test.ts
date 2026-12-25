import { describe, expect, it } from 'vitest';
import { TaskManager, type TaskContext } from '../src/main/tasks';
import type { TaskInfo } from '../src/shared/types';

function gate(): { promise: Promise<void>; release: () => void } {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => { release = resolve; });
  return { promise, release };
}

async function waitFor(pred: () => boolean, timeoutMs = 1500): Promise<void> {
  const start = Date.now();
  while (!pred()) {
    if (Date.now() - start > timeoutMs) throw new Error('等待条件超时');
    await new Promise((r) => setTimeout(r, 5));
  }
}

function terminalEvents(events: TaskInfo[], id: string): TaskInfo[] {
  return events.filter((e) => e.id === id && (e.status === 'done' || e.status === 'error' || e.status === 'cancelled'));
}

describe('TaskManager 可靠性：取消竞态与状态机', () => {
  it('取消运行任务只产生一次终态更新，释放槽位并中止 signal', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    const started = gate();
    const finish = gate();
    let aborted = false;

    const first = mgr.create('asset', 'A', async (ctx) => {
      ctx.signal.addEventListener('abort', () => { aborted = true; });
      started.release();
      await finish.promise;
      // Runner ignores cancellation and keeps reporting after abort.
      ctx.progress(99, 100, '迟到进度');
      ctx.message('迟到消息');
      ctx.setTitle('迟到标题');
    });
    const second = mgr.create('asset', 'B', async () => {});

    await started.promise;
    expect(mgr.cancel(first.id)).toBe(true);
    expect(aborted).toBe(true);
    expect(mgr.get(first.id)).toMatchObject({ status: 'cancelled', message: '已取消', cancellable: false });
    expect(mgr.get(second.id)?.status).toBe('queued');

    finish.release();
    await waitFor(() => mgr.get(second.id)?.status === 'done');

    expect(terminalEvents(events, first.id)).toHaveLength(1);
    expect(terminalEvents(events, first.id)[0].status).toBe('cancelled');
    expect(mgr.get(first.id)).toMatchObject({ progress: 0, message: '已取消', title: 'A' });
    expect(mgr.cancel(first.id)).toBe(false);
  });

  it('取消排队任务不启动 runner，重复取消与终态取消返回 false', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    const release = gate();
    let startedCount = 0;

    const blocker = mgr.create('mod', 'blocker', async () => { await release.promise; });
    const queued = mgr.create('mod', 'queued', async () => { startedCount++; });

    await waitFor(() => mgr.get(blocker.id)?.status === 'running');
    expect(mgr.cancel(queued.id)).toBe(true);
    expect(mgr.cancel(queued.id)).toBe(false);
    expect(events.some((e) => e.id === queued.id && e.status === 'running')).toBe(false);
    expect(events.filter((e) => e.id === queued.id && e.status === 'cancelled')).toHaveLength(1);

    release.release();
    await waitFor(() => mgr.get(blocker.id)?.status === 'done');
    expect(startedCount).toBe(0);
    expect(mgr.cancel(blocker.id)).toBe(false);
    expect(terminalEvents(events, blocker.id).map((e) => e.status)).toEqual(['done']);
  });

  it('清理已取消但仍在收尾的任务后，迟到的终态事件不会复活该任务', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    const finish = gate();

    const task = mgr.create('version', '慢收尾', async () => { await finish.promise; });
    await waitFor(() => mgr.get(task.id)?.status === 'running');
    expect(mgr.cancel(task.id)).toBe(true);
    const countBeforeClear = events.length;
    mgr.clearFinished();
    expect(mgr.get(task.id)).toBeUndefined();

    finish.release();
    await waitFor(() => events.length > countBeforeClear + 2 || mgr.list().length === 0);
    await new Promise((r) => setTimeout(r, 20));
    expect(events.slice(countBeforeClear).some((e) => e.id === task.id)).toBe(false);
    expect(mgr.get(task.id)).toBeUndefined();
    expect(mgr.list()).toEqual([]);
  });

  it('cancelAll 中止所有排队与运行任务，且不会重复取消', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(2);
    const gates = [gate(), gate(), gate(), gate()];
    const signals: AbortSignal[] = [];

    for (let i = 0; i < gates.length; i++) {
      mgr.create('mod', `T${i}`, async (ctx) => {
        signals.push(ctx.signal);
        await gates[i].promise;
      });
    }
    await waitFor(() => mgr.list().filter((t) => t.status === 'running').length === 2);
    mgr.cancelAll();
    expect(mgr.list().every((t) => t.status === 'cancelled')).toBe(true);
    expect(signals.every((s) => s.aborted)).toBe(true);
    for (const g of gates) g.release();
    await new Promise((r) => setTimeout(r, 20));
    expect(mgr.list().every((t) => t.status === 'cancelled')).toBe(true);
  });
});

describe('TaskManager 可靠性：并发与状态不变量', () => {
  it('严格保持并发上限并维护 FIFO 启动顺序', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(2);
    let running = 0;
    let peak = 0;
    const started: number[] = [];
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    const release = gate();

    for (let i = 0; i < 6; i++) {
      mgr.create('library', `L${i}`, async () => {
        running++;
        peak = Math.max(peak, running);
        started.push(i);
        await release.promise;
        running--;
      });
    }

    await waitFor(() => mgr.list().filter((t) => t.status === 'running').length === 2);
    expect(running).toBe(2);
    expect(started).toEqual([0, 1]);
    expect(mgr.list().filter((t) => t.status === 'queued')).toHaveLength(4);

    release.release();
    await waitFor(() => mgr.list().every((t) => t.status === 'done'));
    expect(peak).toBe(2);
    expect(started).toEqual([0, 1, 2, 3, 4, 5]);
    // Deterministic newest-first order for list().
    expect(mgr.list().map((t) => t.title)).toEqual(['L5', 'L4', 'L3', 'L2', 'L1', 'L0']);
    expect(events.filter((e) => e.status === 'done')).toHaveLength(6);
  });

  it('动态调整并发立即生效；NaN/非法值不会使调度器死锁', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const release = gate();
    for (let i = 0; i < 4; i++) {
      mgr.create('asset', `A${i}`, async () => { await release.promise; });
    }
    await waitFor(() => mgr.list().filter((t) => t.status === 'running').length === 1);

    mgr.setConcurrency(Number.NaN);
    expect(mgr.list().filter((t) => t.status === 'running').length).toBe(1);
    mgr.setConcurrency(3);
    await waitFor(() => mgr.list().filter((t) => t.status === 'running').length === 3);
    release.release();
    await waitFor(() => mgr.list().every((t) => t.status === 'done'));

    // Upper clamp to 8 and lower clamp to 1, plus recovery after NaN.
    mgr.setConcurrency(100);
    const release2 = gate();
    for (let i = 0; i < 10; i++) {
      mgr.create('asset', `B${i}`, async () => { await release2.promise; });
    }
    await waitFor(() => mgr.list().filter((t) => t.status === 'running').length === 8);
    mgr.setConcurrency(Number.NaN);
    expect(mgr.list().filter((t) => t.status === 'running').length).toBe(8);
    mgr.setConcurrency(Number.POSITIVE_INFINITY);
    expect(mgr.list().filter((t) => t.status === 'running').length).toBe(8);
    mgr.setConcurrency(-10);
    release2.release();
    await waitFor(() => mgr.list().every((t) => t.status === 'done'));

    const after = mgr.create('asset', 'recovered', async () => {});
    await waitFor(() => mgr.get(after.id)?.status === 'done');
  });

  it('get/list/事件负载均为快照，外部修改不影响内部状态', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const snapshot = gate();
    const finish = gate();
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    const task = mgr.create('mod', '快照', async (ctx) => {
      ctx.progress(20, 100, '20%');
      snapshot.release();
      await finish.promise;
    });
    await snapshot.promise;
    await waitFor(() => mgr.get(task.id)?.progress === 20);

    const leaked = mgr.get(task.id)!;
    leaked.status = 'done';
    leaked.progress = 99;
    leaked.title = '篡改';
    expect(mgr.get(task.id)).toMatchObject({ status: 'running', progress: 20, title: '快照' });

    const listed = mgr.list()[0];
    listed.status = 'error';
    expect(mgr.get(task.id)?.status).toBe('running');

    events[0].status = 'done';
    expect(events[1].status).toBe('running');
    finish.release();
    await waitFor(() => mgr.get(task.id)?.status === 'done');
  });

  it('异常 update 监听器与监听器内重入不会泄漏并发槽位', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(2);
    let peak = 0;
    let running = 0;
    const release = gate();
    let createdFromListener = false;

    mgr.on('update', (t) => {
      if (t.message === '排队中…' && !createdFromListener) {
        createdFromListener = true;
        mgr.create('mod', 'reentrant', async () => {});
      }
      if (t.status === 'running') {
        running++;
        peak = Math.max(peak, running);
      } else if (t.status === 'done' || t.status === 'error' || t.status === 'cancelled') {
        running--;
      }
      throw new Error('listener failure');
    });

    for (let i = 0; i < 4; i++) {
      mgr.create('mod', `M${i}`, async () => { await release.promise; });
    }
    release.release();
    await waitFor(() => mgr.list().length === 5 && mgr.list().every((t) => t.status === 'done'));
    expect(peak).toBeLessThanOrEqual(2);
    expect(running).toBe(0);

    // Scheduler remains usable after listener failures.
    const next = mgr.create('mod', 'after-failure', async () => {});
    await waitFor(() => mgr.get(next.id)?.status === 'done');
  });
});

describe('TaskManager 可靠性：单调校验进度', () => {
  it('过滤 NaN/负数/越界值，并阻止 doneBytes、totalBytes、progress 回退', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    let captured!: TaskContext;

    const task = mgr.create('asset', '进度', async (ctx) => {
      captured = ctx;
      ctx.progress(50, 100, '一半');
      ctx.progress(20, 100, '回退 done'); // retry reset
      ctx.progress(50, 40, '总量缩小');
      ctx.progress(130, 100, '超限');
      ctx.progress(Number.NaN, 100, 'NaN');
      ctx.progress(10, Number.POSITIVE_INFINITY, 'Infinity');
      ctx.progress(-5, -10, '负数');
      ctx.progress(60, 0, '未知总量');
      ctx.message('阶段二');
      ctx.setTitle('进度（阶段二）');
    });
    await waitFor(() => mgr.get(task.id)?.status === 'done');

    const own = events.filter((e) => e.id === task.id);
    for (let i = 1; i < own.length; i++) {
      expect(own[i].progress).toBeGreaterThanOrEqual(own[i - 1].progress);
      expect(own[i].doneBytes).toBeGreaterThanOrEqual(own[i - 1].doneBytes);
      expect(own[i].totalBytes).toBeGreaterThanOrEqual(own[i - 1].totalBytes);
      expect(Number.isFinite(own[i].progress)).toBe(true);
      expect(own[i].progress).toBeGreaterThanOrEqual(0);
      expect(own[i].progress).toBeLessThanOrEqual(100);
      if (own[i].totalBytes > 0) expect(own[i].doneBytes).toBeLessThanOrEqual(own[i].totalBytes);
      expect(own[i].updatedAt >= own[i - 1].updatedAt).toBe(true);
    }
    const final = mgr.get(task.id)!;
    expect(final.progress).toBe(100);
    expect(final.doneBytes).toBeGreaterThanOrEqual(final.totalBytes);
    expect(final.totalBytes).toBe(100);
    expect(final.message).toBe('完成');
    expect(final.title).toBe('进度（阶段二）');

    const countAfterDone = events.length;
    captured.progress(1, 1, '终态后进度');
    captured.message('终态后消息');
    captured.setTitle('终态后标题');
    expect(events.length).toBe(countAfterDone);
    expect(mgr.get(task.id)).toEqual(final);
  });
});

describe('TaskManager 可靠性：重试与失败处理', () => {
  it('retry 创建干净的独立任务并保留 meta，非法重试返回 null', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const events: TaskInfo[] = [];
    mgr.on('update', (t) => events.push(t));
    let attempts = 0;
    const task = mgr.create('mod', '下载', async (ctx) => {
      attempts++;
      if (attempts === 1) throw new Error('网络中断 '.repeat(200));
      ctx.progress(100, 100);
    }, { target: 'example.jar', retryable: true });

    await waitFor(() => mgr.get(task.id)?.status === 'error');
    const failed = mgr.get(task.id)!;
    expect(failed.error?.length).toBeLessThanOrEqual(600);
    expect(failed.message).toBe('失败');
    expect(failed.cancellable).toBe(false);

    const retried = mgr.retry(task.id);
    expect(retried).not.toBeNull();
    expect(retried!.id).not.toBe(task.id);
    const initial = events.find((e) => e.id === retried!.id);
    expect(initial).toMatchObject({
      status: 'queued', progress: 0, doneBytes: 0, totalBytes: 0,
      error: undefined, target: 'example.jar', retryable: true, kind: 'mod', title: '下载',
    });
    expect(mgr.get(task.id)?.status).toBe('error');
    await waitFor(() => mgr.get(retried!.id)?.status === 'done');
    expect(attempts).toBe(2);
    expect(mgr.retry(retried!.id)).toBeNull();
    expect(mgr.retry('missing')).toBeNull();

    const notRetryable = mgr.create('mod', '不可重试', async () => { throw new Error('boom'); }, { retryable: false });
    await waitFor(() => mgr.get(notRetryable.id)?.status === 'error');
    expect(mgr.retry(notRetryable.id)).toBeNull();

    const active = mgr.create('mod', '运行中', async () => { await gate().promise; });
    await waitFor(() => mgr.get(active.id)?.status === 'running');
    expect(mgr.retry(active.id)).toBeNull();
  });

  it('非 Error 抛错与「已取消」文本按约定归类，取消后再重试可成功', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const objErr = mgr.create('asset', '对象错误', async () => { throw { code: 'EIO' }; });
    await waitFor(() => mgr.get(objErr.id)?.status === 'error');
    expect(mgr.get(objErr.id)?.error).toBe('[object Object]');

    const cancelByText = mgr.create('asset', '文本取消', async (ctx) => {
      await new Promise((r) => setTimeout(r, 5));
      throw new Error('已取消');
    });
    await waitFor(() => mgr.get(cancelByText.id)?.status === 'cancelled');
    expect(mgr.get(cancelByText.id)?.error).toBeUndefined();

    let runs = 0;
    const cancellable = mgr.create('version', '可取消重试', async (ctx) => {
      runs++;
      if (runs === 1) {
        await new Promise<void>((resolve) => ctx.signal.addEventListener('abort', resolve, { once: true }));
        throw new Error('已取消');
      }
    });
    await waitFor(() => mgr.get(cancellable.id)?.status === 'running');
    expect(mgr.cancel(cancellable.id)).toBe(true);
    const retried = mgr.retry(cancellable.id);
    expect(retried).not.toBeNull();
    await waitFor(() => mgr.get(retried!.id)?.status === 'done');
    expect(runs).toBe(2);
  });

  it('clearFinished 仅移除终态任务，不影响运行中任务', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(2);
    const hold = gate();
    const finished = mgr.create('asset', 'done', async () => {});
    const running = mgr.create('asset', 'running', async () => { await hold.promise; });
    await waitFor(() => mgr.get(finished.id)?.status === 'done');
    expect(mgr.get(running.id)?.status).toBe('running');

    mgr.clearFinished();
    expect(mgr.get(finished.id)).toBeUndefined();
    expect(mgr.get(running.id)?.status).toBe('running');
    hold.release();
    await waitFor(() => mgr.get(running.id)?.status === 'done');
    mgr.clearFinished();
    expect(mgr.list()).toEqual([]);
  });
});
