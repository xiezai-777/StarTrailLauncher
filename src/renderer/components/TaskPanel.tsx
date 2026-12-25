import React from 'react';
import type { TaskInfo } from '../../shared/types';
import { api } from '../api';
import { Banner, Empty, formatBytes, ProgressBar, StatusDot } from './ui';

const STATUS_TEXT: Record<TaskInfo['status'], string> = {
  queued: '等待中',
  running: '进行中',
  done: '已完成',
  error: '失败',
  cancelled: '已取消',
};

const KIND_TEXT: Record<TaskInfo['kind'], string> = {
  version: '版本',
  asset: '资源',
  library: '依赖库',
  mod: '模组',
  modpack: '整合包',
  installer: '安装器',
  java: 'Java',
};

export const TaskPanel: React.FC<{
  tasks: TaskInfo[];
  onAction: (fn: () => Promise<unknown>) => void;
  compact?: boolean;
}> = ({ tasks, onAction, compact }) => {
  const active = tasks.filter((t) => t.status === 'running' || t.status === 'queued').length;
  const failed = tasks.filter((t) => t.status === 'error').length;

  return (
    <section className="panel">
      <div className="panel-head">
        <span className="panel-title">
          任务队列
          {active > 0 && <span className="badge accent">{active} 进行中</span>}
          {failed > 0 && <span className="badge danger">{failed} 失败</span>}
        </span>
        {tasks.length > 0 && (
          <button type="button" className="btn ghost sm" onClick={() => onAction(() => api.clearFinishedTasks())}>
            清理已结束
          </button>
        )}
      </div>
      <div className="panel-body" style={{ maxHeight: compact ? 340 : 520, overflow: 'auto' }} aria-live="polite">
        {tasks.length === 0 ? (
          <Empty icon="◎" title="暂无下载或安装任务" hint="安装游戏版本、下载模组或导入整合包时，真实进度会显示在这里。" />
        ) : (
          <div className="stack" style={{ gap: 0 }}>
            {failed > 0 && (
              <Banner level="error" actions={
                <button type="button" className="btn sm" onClick={() => onAction(async () => {
                  for (const t of tasks.filter((x) => x.status === 'error' && x.retryable)) {
                    await api.retryTask(t.id);
                  }
                })}>全部重试</button>
              }>
                {failed} 个任务失败。可查看下方错误详情后单独重试，或一键重试全部；失败不会假装成功。
              </Banner>
            )}
            {tasks.map((t) => (
              <div className={`task-item ${t.status}`} key={t.id}>
                <div className="task-title">
                  <StatusDot status={t.status} />
                  <span className="badge">{KIND_TEXT[t.kind] ?? t.kind}</span>
                  <span className="grow" title={t.title}>{t.title}</span>
                  <span className="small faint num">{STATUS_TEXT[t.status]}</span>
                </div>
                <div className="task-msg" title={t.message}>{t.message}</div>
                {(t.status === 'running' || t.status === 'done') && (
                  <ProgressBar value={t.progress} />
                )}
                <div className="row small faint" style={{ marginTop: 5, justifyContent: 'space-between' }}>
                  <span className="num">
                    {t.totalBytes > 0 ? `${formatBytes(t.doneBytes)} / ${formatBytes(t.totalBytes)}` : `${Math.round(t.progress)}%`}
                    {t.target ? ` · ${t.target}` : ''}
                  </span>
                  <span className="row">
                    {(t.status === 'running' || t.status === 'queued') && t.cancellable && (
                      <button type="button" className="btn ghost sm" onClick={() => onAction(() => api.cancelTask(t.id))}>取消</button>
                    )}
                    {(t.status === 'error' || t.status === 'cancelled') && t.retryable && (
                      <button type="button" className="btn sm" onClick={() => onAction(() => api.retryTask(t.id))}>重试</button>
                    )}
                  </span>
                </div>
                {t.error && <div className="task-err" role="alert">错误：{t.error}</div>}
              </div>
            ))}
          </div>
        )}
      </div>
    </section>
  );
};
