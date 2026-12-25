import { describe, expect, it } from 'vitest';
import { TaskManager } from '../src/main/tasks';

describe('任务队列', () => {
  it('并发调度、进度事件与取消', async () => {
    const mgr = new TaskManager();
    mgr.setConcurrency(1);
    const updates: string[] = [];
    mgr.on('update', (t) => updates.push(`${t.id}:${t.status}`));

    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const first = mgr.create('mod', '任务 A', async (ctx) => {
      ctx.progress(10, 100, '进行中');
      await gate;
      ctx.progress(100, 100, '完成');
    });
    const second = mgr.create('mod', '任务 B', async () => {});
    expect(mgr.get(second.id)?.status).toBe('queued');
    release();
    await new Promise((r) => setTimeout(r, 30));
    expect(mgr.get(first.id)?.status).toBe('done');
    expect(mgr.get(second.id)?.status).toBe('done');
    expect(updates.length).toBeGreaterThan(3);
  });

  it('可取消运行中的任务并重试失败任务', async () => {
    const mgr = new TaskManager();
    let attempts = 0;
    const task = mgr.create('version', '可重试', async (ctx) => {
      attempts++;
      if (attempts === 1) {
        await new Promise((r) => setTimeout(r, 30));
        throw new Error('网络错误');
      }
      ctx.progress(100, 100);
    });
    await new Promise((r) => setTimeout(r, 70));
    expect(mgr.get(task.id)?.status).toBe('error');
    expect(mgr.get(task.id)?.error).toContain('网络错误');
    const retried = mgr.retry(task.id);
    expect(retried?.id).not.toBe(task.id);
    await new Promise((r) => setTimeout(r, 30));
    expect(mgr.get(retried!.id)?.status).toBe('done');
    expect(attempts).toBe(2);

    const slow = mgr.create('asset', '慢任务', async (ctx) => {
      await new Promise<void>((resolve) => {
        ctx.signal.addEventListener('abort', resolve, { once: true });
      });
      throw new Error('已取消');
    });
    await new Promise((r) => setTimeout(r, 10));
    expect(mgr.cancel(slow.id)).toBe(true);
    await new Promise((r) => setTimeout(r, 20));
    expect(mgr.get(slow.id)?.status).toBe('cancelled');
  });
});
