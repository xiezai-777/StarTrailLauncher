import React, { useRef, useState } from 'react';
import type { Instance } from '../../shared/types';
import { api } from '../api';
import { TaskPanel } from '../components/TaskPanel';
import { IconCopy, IconEdit, IconFolder, IconPlay, IconPlus, IconStop, IconTrash } from '../components/Icons';
import { Banner, Empty, formatDate, Panel } from '../components/ui';
import { useApp } from '../context';
import { InstanceActionsModal } from '../modals/InstanceActionsModal';

export const HomePage: React.FC = () => {
  const {
    instances, selectedId, setSelectedId, installedVersions, tasks, running, auth,
    setPage, openInstanceModal, run, notify,
  } = useApp();
  const selected = instances.find((i) => i.id === selectedId) ?? instances[0] ?? null;
  const isRunning = selected ? running.some((r) => r.instanceId === selected.id) : false;
  const [action, setAction] = useState<{ mode: 'clone' | 'delete'; instance: Instance } | null>(null);
  const cardRefs = useRef<Array<HTMLDivElement | null>>([]);

  const launch = async (inst: Instance) => {
    try {
      const res = await api.launchInstance(inst.id);
      if (!res.ok) {
        notify('error', res.reason ?? '启动失败');
        if (/登录|Client ID|版本/.test(res.reason ?? '')) setPage('settings');
        return;
      }
      notify('success', `已启动「${inst.name}」${res.warning ? `（${res.warning}）` : ''}`);
    } catch (e) {
      notify('error', e instanceof Error ? e.message : String(e));
    }
  };

  const onCardKeyDown = (e: React.KeyboardEvent, index: number, inst: Instance) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      setSelectedId(inst.id);
      return;
    }
    const cols = window.innerWidth < 1100 ? 1 : 2;
    let next = -1;
    if (e.key === 'ArrowRight') next = index + 1;
    else if (e.key === 'ArrowLeft') next = index - 1;
    else if (e.key === 'ArrowDown') next = index + cols;
    else if (e.key === 'ArrowUp') next = index - cols;
    if (next >= 0 && next < instances.length) {
      e.preventDefault();
      setSelectedId(instances[next].id);
      cardRefs.current[next]?.focus();
    }
  };

  return (
    <div className="grid-home">
      <div className="stack">
        {instances.length === 0 ? (
          <Panel title="开始使用星轨">
            <Empty
              icon="✧"
              title="还没有游戏实例"
              hint="创建一个实例并选择 Minecraft 版本，安装官方游戏文件后即可启动。启动器不捆绑任何游戏文件。"
              actions={<button type="button" className="btn primary" onClick={() => openInstanceModal()}><IconPlus size={14} /> 创建第一个实例</button>}
            />
          </Panel>
        ) : (
          <>
            {selected && (
              <div className="hero" style={{ ['--hero-accent' as string]: selected.accent }}>
                <div className="hero-content">
                  <div>
                    <div className="section-label">当前实例 · SELECTED</div>
                    <div className="hero-name">{selected.name}</div>
                    <div className="hero-meta">
                      <span className="meta-tag">MC {selected.versionId}</span>
                      <span className="meta-tag">{selected.loader === 'vanilla' ? '官方原版' : selected.loader.toUpperCase() + (selected.loaderVersion ? ` ${selected.loaderVersion}` : '')}</span>
                      <span className="meta-tag">{selected.memoryMb} MB 内存</span>
                      <span className="meta-tag">{selected.gameDirMode === 'isolated' ? '独立游戏目录' : '共享 .minecraft'}</span>
                    </div>
                    <div className="small faint" style={{ marginTop: 10 }}>
                      最近启动：{formatDate(selected.lastPlayed)} · {installedVersions.some((v) => v.id === selected.versionId) ? '版本已安装' : '版本尚未安装（待安装）'}
                    </div>
                  </div>
                  <div className="hero-actions">
                    {isRunning ? (
                      <button type="button" className="btn danger lg" onClick={() => run(() => api.stopInstance(selected.id), '已停止游戏进程')}>
                        <IconStop size={15} /> 停止游戏
                      </button>
                    ) : (
                      <button type="button" className="btn primary lg" onClick={() => launch(selected)}>
                        <IconPlay size={15} /> 启动游戏
                      </button>
                    )}
                    <div className="row wrap" style={{ justifyContent: 'flex-end' }}>
                      {!installedVersions.some((v) => v.id === selected.versionId) && (
                        <button type="button" className="btn sm primary" onClick={() => run(() => api.installVersion({
                          versionId: selected.versionId,
                          loader: selected.loader,
                          loaderVersion: selected.loaderVersion,
                        }), '已加入 Minecraft / loader 安装队列')}>安装 Minecraft / loader</button>
                      )}
                      <button type="button" className="btn sm" onClick={() => openInstanceModal(selected)}><IconEdit size={13} /> 编辑</button>
                      <button type="button" className="btn sm" onClick={() => setAction({ mode: 'clone', instance: selected })}><IconCopy size={13} /> 克隆</button>
                      <button type="button" className="btn sm" onClick={() => run(() => api.openInstanceDir(selected.id))}><IconFolder size={13} /> 游戏目录</button>
                      <button type="button" className="btn danger sm" onClick={() => setAction({ mode: 'delete', instance: selected })}><IconTrash size={13} /> 删除</button>
                    </div>
                  </div>
                </div>
              </div>
            )}

            {!auth?.signedIn && (
              <Banner level="warn" actions={
                <button type="button" className="btn sm" onClick={() => setPage('settings')}>前往登录</button>
              }>
                <strong>尚未登录正版微软账号。</strong> 星轨启动器仅支持合法微软认证启动，不绕过 Minecraft 所有权；登录需自行配置 Microsoft Client ID。
              </Banner>
            )}

            <Panel title={`我的实例 (${instances.length})`} actions={
              <div className="row">
                <button type="button" className="btn sm" onClick={() => setPage('download')}>下载中心</button>
                <button type="button" className="btn primary sm" onClick={() => openInstanceModal()}><IconPlus size={13} /> 新建实例</button>
              </div>
            }>
              <div className="instance-grid">
                {instances.map((inst, index) => {
                  const active = running.some((r) => r.instanceId === inst.id);
                  const ready = installedVersions.some((v) => v.id === inst.versionId);
                  return (
                    <div
                      key={inst.id}
                      ref={(el) => { cardRefs.current[index] = el; }}
                      className={`instance-card ${selected?.id === inst.id ? 'selected' : ''}`}
                      style={{ ['--card-accent' as string]: inst.accent }}
                      onClick={() => setSelectedId(inst.id)}
                      onDoubleClick={() => active ? api.stopInstance(inst.id) : launch(inst)}
                      role="group" tabIndex={0}
                      aria-label={`实例 ${inst.name}，${inst.versionId}，${ready ? '版本已安装' : '版本未安装'}`}
                      aria-current={selected?.id === inst.id ? 'true' : undefined}
                      onKeyDown={(e) => onCardKeyDown(e, index, inst)}
                    >
                      <div className="instance-card-name" title={inst.name}>{inst.name}</div>
                      <div className="instance-card-line">
                        <span className="badge">{inst.versionId}</span>
                        <span>{inst.loader === 'vanilla' ? '原版' : inst.loader}</span>
                        {!ready && <span style={{ color: 'var(--warm)' }}>· 未安装</span>}
                      </div>
                      <div className="instance-card-line faint" style={{ marginTop: 4 }}>
                        {active ? <span style={{ color: 'var(--accent)' }}>● 运行中</span> : `内存 ${inst.memoryMb} MB · ${inst.gameDirMode === 'isolated' ? '独立目录' : '共享目录'}`}
                      </div>
                      <div className="card-actions" onClick={(e) => e.stopPropagation()}>
                        <button type="button" className="btn primary sm" onClick={() => active ? run(() => api.stopInstance(inst.id), '已停止') : launch(inst)}>
                          {active ? <IconStop size={12} /> : <IconPlay size={12} />}
                          {active ? '停止' : '启动'}
                        </button>
                        <button type="button" className="btn ghost sm" title="编辑" aria-label={`编辑 ${inst.name}`} onClick={() => openInstanceModal(inst)}><IconEdit size={13} /></button>
                        <button type="button" className="btn ghost sm" title="克隆" aria-label={`克隆 ${inst.name}`} onClick={() => setAction({ mode: 'clone', instance: inst })}><IconCopy size={13} /></button>
                        <button type="button" className="btn ghost sm" title="打开目录" aria-label={`打开 ${inst.name} 目录`} onClick={() => run(() => api.openInstanceDir(inst.id))}><IconFolder size={13} /></button>
                        <button type="button" className="btn ghost sm" title="删除" aria-label={`删除 ${inst.name}`} style={{ color: 'var(--danger)' }}
                          onClick={() => setAction({ mode: 'delete', instance: inst })}><IconTrash size={13} /></button>
                      </div>
                    </div>
                  );
                })}
              </div>
              <div className="small faint" style={{ marginTop: 10 }}>
                提示：使用方向键切换实例，Enter 选中；双击卡片可快速启动或停止。Ctrl+1–5 切换页面。
              </div>
            </Panel>
          </>
        )}
      </div>

      <div className="stack">
        <TaskPanel tasks={tasks} onAction={(fn) => run(fn)} compact />
        <Panel title="快捷入口">
          <div className="stack" style={{ gap: 8 }}>
            <button type="button" className="btn" style={{ justifyContent: 'space-between' }} onClick={() => setPage('versions')}>
              <span>安装新版本 / 加载器</span><span className="faint">→</span>
            </button>
            <button type="button" className="btn" style={{ justifyContent: 'space-between' }} onClick={() => setPage('download')}>
              <span>CurseForge / Modrinth 资源</span><span className="faint">→</span>
            </button>
            <button type="button" className="btn" style={{ justifyContent: 'space-between' }} onClick={() => setPage('logs')}>
              <span>查看启动与游戏日志</span><span className="faint">→</span>
            </button>
          </div>
        </Panel>
      </div>

      {action && <InstanceActionsModal mode={action.mode} instance={action.instance} onClose={() => setAction(null)} />}
    </div>
  );
};
