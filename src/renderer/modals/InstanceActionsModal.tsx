import React, { useEffect, useState } from 'react';
import type { Instance, InstanceDirSummary } from '../../shared/types';
import { api } from '../api';
import { Banner, formatBytes, Modal } from '../components/ui';
import { useApp } from '../context';

const EMPTY_SUMMARY: InstanceDirSummary = {
  exists: false, fileCount: 0, totalBytes: 0, modCount: 0, hasSaves: false, truncated: false,
};

export const InstanceActionsModal: React.FC<{
  mode: 'clone' | 'delete';
  instance: Instance;
  onClose: () => void;
}> = ({ mode, instance, onClose }) => {
  const { running, refreshInstances, setSelectedId, notify } = useApp();
  const isolated = instance.gameDirMode === 'isolated';
  const isRunning = running.some((r) => r.instanceId === instance.id);
  const [name, setName] = useState(`${instance.name} 副本`.slice(0, 64));
  const [copyGameFiles, setCopyGameFiles] = useState(isolated);
  const [removeFiles, setRemoveFiles] = useState(isolated);
  const [summary, setSummary] = useState<InstanceDirSummary>(EMPTY_SUMMARY);
  const [summaryError, setSummaryError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!isolated) return;
    let active = true;
    void api.getInstanceDirSummary(instance.id)
      .then((s) => { if (active) setSummary(s); })
      .catch((e) => { if (active) setSummaryError(e instanceof Error ? e.message : String(e)); });
    return () => { active = false; };
  }, [instance.id, isolated]);

  const confirm = async () => {
    setBusy(true);
    setError(null);
    try {
      if (mode === 'clone') {
        const created = await api.cloneInstance(instance.id, name.trim(), isolated && copyGameFiles);
        await refreshInstances();
        setSelectedId(created.id);
        notify('success', `已克隆实例「${created.name}」`);
      } else {
        await api.deleteInstance(instance.id, isolated && removeFiles);
        await refreshInstances();
        setSelectedId(null);
        notify('success', `已删除实例「${instance.name}」`);
      }
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const dataLine = summary.exists
    ? `检测到 ${summary.fileCount} 个文件 · ${formatBytes(summary.totalBytes)} · ${summary.modCount} 个模组文件${summary.hasSaves ? ' · 含存档' : ''}${summary.truncated ? '（统计已截断）' : ''}`
    : '独立游戏目录暂无数据';

  return (
    <Modal
      title={mode === 'clone' ? `克隆实例 · ${instance.name}` : `删除实例 · ${instance.name}`}
      onClose={onClose}
      footer={<>
        <button type="button" className="btn" onClick={onClose} disabled={busy}>取消</button>
        <button type="button" className={`btn ${mode === 'delete' ? 'danger' : 'primary'}`}
          disabled={busy || isRunning || (mode === 'clone' && !name.trim())}
          onClick={() => void confirm()}>
          {busy ? '处理中…' : mode === 'clone' ? '确认克隆' : '确认删除'}
        </button>
      </>}
    >
      <div className="stack">
        {isRunning && <Banner level="error">该实例的游戏进程正在运行，请先停止游戏后再执行此操作。</Banner>}
        {error && <Banner level="error" role="alert">{error}</Banner>}
        {summaryError && <Banner level="warn">无法读取实例目录统计：{summaryError}</Banner>}

        {mode === 'clone' ? (
          <>
            <Banner level="info">
              克隆会创建新的实例 ID 与配置，不会修改原实例。仅可从本启动器的实例目录内复制数据，绝不读取任意外部路径；符号链接会被跳过，单文件超过 512 MB 或总量超过 8 GB 时会中止并回滚。
            </Banner>
            <div className="field">
              <label htmlFor="st-clone-name">新实例名称 *</label>
              <input id="st-clone-name" className="input" maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
            </div>
            {isolated ? (
              <div className="stack" style={{ gap: 8 }}>
                <label className="row"><input type="checkbox" checked={copyGameFiles} onChange={(e) => setCopyGameFiles(e.target.checked)} />
                  复制独立游戏目录数据（模组、配置、存档与资源包）</label>
                <div className="small muted">{dataLine}</div>
                {copyGameFiles && summary.totalBytes > 0 && (
                  <div className="small faint">将复制 {formatBytes(summary.totalBytes)} 数据，请留出足够磁盘空间；若中途失败会自动清理新目录。</div>
                )}
              </div>
            ) : (
              <Banner level="warn">该实例使用共享 .minecraft 目录，没有独立游戏数据可复制；克隆仅复制实例配置（版本、内存、JVM 参数等）。</Banner>
            )}
          </>
        ) : (
          <>
            <Banner level="error">
              <strong>删除操作不可撤销。</strong> 实例「{instance.name}」（MC {instance.versionId} · {instance.loader}）将从启动器列表中移除。
            </Banner>
            {isolated ? (
              <div className="stack" style={{ gap: 8 }}>
                <label className="row"><input type="checkbox" checked={removeFiles} onChange={(e) => setRemoveFiles(e.target.checked)} />
                  同时删除独立游戏目录（含存档、模组与配置）</label>
                <div className="small muted">{dataLine}</div>
                {!removeFiles && (
                  <div className="small faint">不勾选时仅移除实例配置，游戏目录仍保留在数据目录中，可通过手动方式恢复。</div>
                )}
              </div>
            ) : (
              <Banner level="info">该实例使用共享 .minecraft 目录；删除实例配置不会清理共享目录中的存档、模组或配置。</Banner>
            )}
          </>
        )}
      </div>
    </Modal>
  );
};
