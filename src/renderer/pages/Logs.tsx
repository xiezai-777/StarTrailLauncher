import React, { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { IconRefresh, IconSearch, IconTrash } from '../components/Icons';
import { Banner, Empty, Panel } from '../components/ui';
import { useApp } from '../context';

export const LogsPage: React.FC = () => {
  const { logs, instances, refreshLogs, run } = useApp();
  const [instanceId, setInstanceId] = useState('');
  const [level, setLevel] = useState('all');
  const [text, setText] = useState('');
  const [autoScroll, setAutoScroll] = useState(true);
  const endRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (autoScroll) endRef.current?.scrollIntoView({ behavior: 'auto' });
  }, [logs.length, autoScroll]);

  const filtered = logs.filter((l) =>
    (!instanceId || l.instanceId === instanceId) &&
    (level === 'all' || l.level === level) &&
    (!text || l.text.toLowerCase().includes(text.toLowerCase()) || l.instanceId.includes(text)),
  );

  return (
    <div className="stack">
      <Panel title={`日志 (${filtered.length})`} actions={
        <div className="row wrap">
          <select className="select" style={{ width: 160 }} aria-label="按实例筛选" value={instanceId} onChange={(e) => setInstanceId(e.target.value)}>
            <option value="">全部实例</option>
            {instances.map((i) => <option key={i.id} value={i.id}>{i.name}</option>)}
          </select>
          <select className="select" style={{ width: 100 }} aria-label="按级别筛选" value={level} onChange={(e) => setLevel(e.target.value)}>
            <option value="all">全部级别</option>
            <option value="info">信息</option>
            <option value="warn">警告</option>
            <option value="error">错误</option>
            <option value="debug">调试</option>
          </select>
          <div className="input" style={{ display: 'flex', alignItems: 'center', gap: 6, width: 180 }}>
            <IconSearch size={14} />
            <input style={{ flex: 1, border: 'none', background: 'transparent', outline: 'none' }}
              aria-label="搜索日志" placeholder="搜索关键字…" value={text} onChange={(e) => setText(e.target.value)} />
          </div>
          <label className="row small muted" style={{ gap: 4 }}>
            <input type="checkbox" checked={autoScroll} onChange={(e) => setAutoScroll(e.target.checked)} /> 自动滚动
          </label>
          <button type="button" className="btn sm" onClick={() => run(() => refreshLogs())}><IconRefresh size={13} /> 刷新</button>
          <button type="button" className="btn danger sm" onClick={() => {
            if (window.confirm('确定清空当前内存中的日志记录？已写入磁盘的历史日志不受影响。')) {
              run(() => api.clearLogs(), '日志已清空');
            }
          }}><IconTrash size={13} /> 清空</button>
        </div>
      }>
        <Banner level="info">
          日志中已自动隐藏访问令牌与 CurseForge API key；命令预览仅用于排查，不含凭据。历史日志保存在数据目录的 <code className="mono">logs/</code> 下。
        </Banner>
        {filtered.length === 0 ? (
          <Empty icon="⌨" title="暂无日志" hint="启动游戏或安装版本后，输出会实时显示在这里。" />
        ) : (
          <div className="log-view" role="log" aria-live="polite">
            {filtered.map((l) => (
              <div key={l.id} className={`log-line ${l.level}`}>
                <span className="log-time">{l.timestamp.slice(11, 23)}</span>
                <span className="log-time">[{l.source}/{l.level}]</span>
                <span>{l.text}</span>
              </div>
            ))}
            <div ref={endRef} />
          </div>
        )}
      </Panel>
    </div>
  );
};
