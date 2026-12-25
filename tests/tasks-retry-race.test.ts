import { describe, expect, it } from 'vitest';
import { TaskManager } from '../src/main/tasks';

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

describe('TaskManager 取消/重试竞态', () => {
  it('取消后仍有空闲并发槽位时，同谱系重试等待旧 runner 清理完毕再启动', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(4);
    const runnerStarted = gate();
    const cleanup = gate();
    const writes: string[] = [];
    let inFlight = 0;
    let peak = 0;
    let attempts = 0;

    const first = mgr.create('asset', '写入同一输出', async (ctx) => {
      const attempt = ++attempts;
      inFlight++;
      peak = Math.max(peak, inFlight);
      try {
        if (attempt === 1) {
          runnerStarted.release();
          await new Promise<void>((resolve) => {
            ctx.signal.addEventListener('abort', resolve, { once: true });
          });
          await cleanup.promise;
          writes.push('old-cleanup');
        } else {
          writes.push('new-attempt');
        }
      } finally {
        inFlight--;
      }
    }, { target: 'shared-output.bin' });

    await runnerStarted.promise;
    expect(mgr.cancel(first.id)).toBe(true);
    expect(mgr.get(first.id)).toMatchObject({ status: 'cancelled' });

    const retried = mgr.retry(first.id);
    expect(retried).not.toBeNull();
    expect(retried!.id).not.toBe(first.id);
    expect(retried).toMatchObject({ status: 'queued', target: 'shared-output.bin' });
    expect(mgr.list().filter((t) => t.status === 'queued')).toHaveLength(1);

    // Concurrency is 4, so a slot is free; the retry still must not overlap old cleanup.
    await new Promise((r) => setTimeout(r, 25));
    expect(attempts).toBe(1);
    expect(writes).toEqual([]);

    cleanup.release();
    await waitFor(() => mgr.get(retried!.id)?.status === 'done');
    expect(attempts).toBe(2);
    expect(writes).toEqual(['old-cleanup', 'new-attempt']);
    expect(peak).toBe(1);
  });

  it('对同一终态任务连续点击重试只启动一个 runner，且新尝试失败后仍可重试', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(4);
    const runnerStarted = gate();
    const cleanup = gate();
    const writes: string[] = [];
    let inFlight = 0;
    let peak = 0;
    let attempts = 0;

    const first = mgr.create('version', '安装', async (ctx) => {
      const attempt = ++attempts;
      inFlight++;
      peak = Math.max(peak, inFlight);
      try {
        if (attempt === 1) {
          runnerStarted.release();
          await new Promise<void>((resolve) => {
            ctx.signal.addEventListener('abort', resolve, { once: true });
          });
          await cleanup.promise;
          writes.push('cleanup-1');
        } else if (attempt === 2) {
          writes.push('attempt-2');
          throw new Error('第二次失败');
        } else {
          writes.push(`attempt-${attempt}`);
        }
      } finally {
        inFlight--;
      }
    });

    await runnerStarted.promise;
    expect(mgr.cancel(first.id)).toBe(true);

    const clicks = Array.from({ length: 6 }, () => mgr.retry(first.id));
    expect(clicks[0]).not.toBeNull();
    expect(clicks.every((r) => r?.id === clicks[0]?.id)).toBe(true);
    expect(clicks[0]!.id).not.toBe(first.id);
    expect(mgr.list()).toHaveLength(2);
    expect(attempts).toBe(1);

    cleanup.release();
    await waitFor(() => mgr.get(clicks[0]!.id)?.status === 'error');
    expect(attempts).toBe(2);

    // Repeated clicks on the failed attempt and on the original cancelled task
    // converge on one further attempt instead of spawning parallel runners.
    const nextClicks = [
      ...Array.from({ length: 4 }, () => mgr.retry(clicks[0]!.id)),
      ...Array.from({ length: 4 }, () => mgr.retry(first.id)),
    ];
    expect(nextClicks.every((r) => r?.id === nextClicks[0]?.id)).toBe(true);
    expect(nextClicks[0]!.id).not.toBe(clicks[0]!.id);

    await waitFor(() => mgr.get(nextClicks[0]!.id)?.status === 'done');
    expect(attempts).toBe(3);
    expect(peak).toBe(1);
    expect(writes).toEqual(['cleanup-1', 'attempt-2', 'attempt-3']);
  });

  it('在 error 终态事件内立即重试时，重试任务先排队，待旧 runner 收尾后才执行', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(4);
    const cleanup = gate();
    const writes: string[] = [];
    let attempts = 0;
    let retriedId: string | null = null;
    let statusAtRetry: string | undefined;

    mgr.on('update', (t) => {
      if (t.status === 'error' && !retriedId) {
        const retried = mgr.retry(t.id);
        retriedId = retried?.id ?? null;
        statusAtRetry = retried?.status;
      }
    });

    const first = mgr.create('library', '失败后清理', async () => {
      const attempt = ++attempts;
      if (attempt === 1) {
        await cleanup.promise;
        writes.push('error-cleanup');
        throw new Error('下载失败');
      }
      writes.push('retry');
    }, { target: 'lib.jar' });

    expect(retriedId).toBeNull();
    cleanup.release();
    await waitFor(() => mgr.get(first.id)?.status === 'error' && retriedId !== null);
    // Retry was requested synchronously while the failed attempt was still inside run().
    expect(statusAtRetry).toBe('queued');
    await waitFor(() => mgr.get(retriedId!)?.status === 'done');
    expect(attempts).toBe(2);
    expect(writes).toEqual(['error-cleanup', 'retry']);
  });
});
