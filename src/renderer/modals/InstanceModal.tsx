import React, { useEffect, useState } from 'react';
import { requiredJavaMajor } from '../../shared/java';
import type { Instance, JavaInfo, LoaderType } from '../../shared/types';
import { api, events } from '../api';
import { Banner, Modal } from '../components/ui';
import { useApp } from '../context';

const ACCENTS = ['#5ec8c8', '#e5a34e', '#8fa6ff', '#d87c9a', '#7bc47f', '#c39bff'];

const LOADER_LABEL: Record<LoaderType, string> = {
  vanilla: '官方原版', fabric: 'Fabric', forge: 'Forge', neoforge: 'NeoForge',
};

export const InstanceModal: React.FC<{ editing?: Instance | null; onClose: () => void }> = ({ editing, onClose }) => {
  const { installedVersions, manifest, info, javaRevision, setPage, notify, refreshInstances } = useApp();
  const [name, setName] = useState(editing?.name ?? '');
  const [versionId, setVersionId] = useState(editing?.versionId ?? installedVersions[0]?.id ?? manifest?.latest.release ?? '');
  const [loader, setLoader] = useState<LoaderType>(editing?.loader ?? 'vanilla');
  const [loaderVersion, setLoaderVersion] = useState(editing?.loaderVersion ?? '');
  const [gameDirMode, setGameDirMode] = useState<'isolated' | 'shared'>(editing?.gameDirMode ?? 'isolated');
  const [memoryMb, setMemoryMb] = useState(editing?.memoryMb ?? 2048);
  const [javaPath, setJavaPath] = useState(editing?.javaPath ?? '');
  const [windowWidth, setWindowWidth] = useState(editing?.windowWidth ?? 1280);
  const [windowHeight, setWindowHeight] = useState(editing?.windowHeight ?? 720);
  const [fullscreen, setFullscreen] = useState(editing?.fullscreen ?? false);
  const [jvmArgs, setJvmArgs] = useState(editing?.jvmArgs ?? '');
  const [notes, setNotes] = useState(editing?.notes ?? '');
  const [accent, setAccent] = useState(editing?.accent ?? ACCENTS[0]);
  const [javaList, setJavaList] = useState<JavaInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [applyInstalled, setApplyInstalled] = useState(!editing?.javaPath);
  const [installTaskId, setInstallTaskId] = useState<string | null>(null);
  const [installStatus, setInstallStatus] = useState<string | null>(null);

  useEffect(() => {
    void api.detectJava().then((list) => setJavaList(Array.isArray(list) ? list : [])).catch(() => setJavaList([]));
  }, [javaRevision]);

  useEffect(() => {
    setApplyInstalled(!javaPath);
  }, [javaPath]);

  useEffect(() => {
    if (!installTaskId) return;
    return events.onTaskUpdate((task) => {
      if (task.id !== installTaskId || task.kind !== 'java') return;
      if (task.status === 'running') {
        setInstallStatus(task.message || '正在准备 Java 运行时…');
        return;
      }
      if (task.status === 'error') {
        setInstallStatus(`Java 安装失败：${task.error ?? '未知错误'}`);
        setInstallTaskId(null);
        return;
      }
      if (task.status === 'cancelled') {
        setInstallStatus('已取消 Java 运行时安装；已有目录未被破坏。');
        setInstallTaskId(null);
        return;
      }
      if (task.status === 'done') {
        setInstallTaskId(null);
        void api.getRuntimeResult(task.id).then((res) => {
          if (!res) return;
          setInstallStatus(`已${res.reused ? '复用' : '安装'} Java ${res.version}：${res.javaPath}`);
          // Use the verified javaPath from the runtime module, never a joined path.
          if (applyInstalled) setJavaPath(res.javaPath);
          void api.detectJava().then((list) => setJavaList(Array.isArray(list) ? list : [])).catch(() => {});
        }).catch(() => setInstallStatus('Java 运行时任务已完成'));
      }
    });
  }, [installTaskId, applyInstalled]);

  const requiredMajor = requiredJavaMajor(versionId);
  const runtimeSupported = info?.platform === 'win32' && (info.architecture === undefined || info.architecture === 'x64');

  const versionOptions = Array.from(new Set([
    ...installedVersions.map((v) => v.id),
    ...(manifest?.versions.filter((v) => v.type === 'release').slice(0, 40).map((v) => v.id) ?? []),
    versionId,
  ].filter(Boolean)));

  const matchedInstalled = installedVersions.find((v) => v.id === versionId);
  const loaderMismatch = !!matchedInstalled && matchedInstalled.loader !== loader;

  const pickInstalled = (id: string) => {
    if (!id) return;
    const found = installedVersions.find((v) => v.id === id);
    setVersionId(id);
    if (found) {
      setLoader(found.loader);
      setLoaderVersion(found.loaderVersion ?? '');
    }
  };

  const submit = async () => {
    if (busy || !name.trim() || !versionId.trim()) return;
    setBusy(true);
    setError(null);
    const data = {
      name: name.trim(),
      versionId: versionId.trim(),
      loader,
      // In edit mode explicit empty strings clear optional fields; omitting them
      // would leave the previous values untouched.
      loaderVersion: loader === 'vanilla' ? undefined : loaderVersion.trim(),
      gameDirMode,
      memoryMb,
      javaPath: editing ? javaPath : (javaPath || undefined),
      windowWidth,
      windowHeight,
      fullscreen,
      jvmArgs: jvmArgs.trim(),
      notes: notes.trim(),
      accent,
    };
    try {
      if (editing) await api.updateInstance({ ...data, id: editing.id });
      else await api.createInstance(data);
      await refreshInstances();
      notify('success', editing ? '实例已更新' : '实例已创建');
      setBusy(false);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  return (
    <Modal title={editing ? `编辑实例 · ${editing.name}` : '新建游戏实例'} onClose={() => { if (!busy) onClose(); }}
      footer={<>
        <button type="button" className="btn" disabled={busy} onClick={() => { if (!busy) onClose(); }}>取消</button>
        <button type="button" className="btn primary" disabled={busy || !name.trim() || !versionId.trim()} onClick={() => void submit()}>
          {busy ? '保存中…' : editing ? '保存更改' : '创建实例'}
        </button>
      </>}>
      <div className="form-grid">
        {error && <div className="field full"><Banner level="error">{error}</Banner></div>}
        <div className="field full">
          <label htmlFor="st-instance-name">实例名称 *</label>
          <input id="st-instance-name" className="input" maxLength={64} value={name} placeholder="例如：主力 1.21.4 · Fabric" onChange={(e) => setName(e.target.value)} />
        </div>
        {installedVersions.length > 0 && (
          <div className="field full">
            <label htmlFor="st-installed-version">从已安装版本快速填入（自动匹配加载器）</label>
            <select id="st-installed-version" className="select" value={matchedInstalled?.id ?? ''}
              onChange={(e) => pickInstalled(e.target.value)}>
              <option value="">自定义版本…</option>
              {installedVersions.map((v) => (
                <option key={v.id} value={v.id}>
                  {v.id} · {LOADER_LABEL[v.loader]}{v.loaderVersion ? ` ${v.loaderVersion}` : ''}
                </option>
              ))}
            </select>
          </div>
        )}
        <div className="field">
          <label htmlFor="st-version-id">Minecraft 版本 ID *</label>
          <input id="st-version-id" className="input mono" list="st-version-list" value={versionId} onChange={(e) => setVersionId(e.target.value)} />
          <datalist id="st-version-list">{versionOptions.map((v) => <option key={v} value={v} />)}</datalist>
        </div>
        <div className="field">
          <label htmlFor="st-loader">加载器</label>
          <select id="st-loader" className="select" value={loader} onChange={(e) => setLoader(e.target.value as LoaderType)}>
            {(['vanilla', 'fabric', 'forge', 'neoforge'] as LoaderType[]).map((l) => (
              <option key={l} value={l}>{LOADER_LABEL[l]}</option>
            ))}
          </select>
        </div>
        {loader !== 'vanilla' && (
          <div className="field full">
            <label htmlFor="st-loader-version">加载器版本（若版本 ID 已包含加载器，如 fabric-1.21.4-0.16.9，可留空）</label>
            <input id="st-loader-version" className="input mono" value={loaderVersion} placeholder="例如 0.16.9" onChange={(e) => setLoaderVersion(e.target.value)} />
          </div>
        )}
        <div className="field full">
          {matchedInstalled ? (
            <Banner level={loaderMismatch ? 'warn' : 'info'} actions={
              loaderMismatch ? (
                <button type="button" className="btn sm" onClick={() => {
                  setLoader(matchedInstalled.loader);
                  setLoaderVersion(matchedInstalled.loaderVersion ?? '');
                }}>匹配已安装加载器</button>
              ) : (
                <button type="button" className="btn sm" onClick={() => { onClose(); setPage('versions'); }}>版本管理</button>
              )
            }>
              {loaderMismatch
                ? `已安装版本 ${versionId} 实际为 ${LOADER_LABEL[matchedInstalled.loader]}，与当前选择的 ${LOADER_LABEL[loader]} 不一致，启动时会找不到版本。`
                : `版本 ${versionId} 已安装（${LOADER_LABEL[matchedInstalled.loader]}），可直接用于启动。加载器版本请与已安装版本保持一致。`}
            </Banner>
          ) : (
            <Banner level="warn" actions={
              <button type="button" className="btn sm" onClick={() => { onClose(); setPage('versions'); }}>去安装版本 / 加载器</button>
            }>
              版本 <code className="mono">{versionId || '（未填写）'}</code> 尚未安装。实例可先创建，但需先在「版本管理」安装对应版本（含加载器）才能启动。
            </Banner>
          )}
        </div>
        <div className="field">
          <label htmlFor="st-dir-mode">游戏目录隔离</label>
          <select id="st-dir-mode" className="select" value={gameDirMode} onChange={(e) => setGameDirMode(e.target.value as 'isolated' | 'shared')}>
            <option value="isolated">独立目录（推荐，存档与模组互不干扰）</option>
            <option value="shared">共享 .minecraft 目录（多实例共用）</option>
          </select>
        </div>
        <div className="field">
          <label htmlFor="st-memory">内存分配 (MB)</label>
          <input id="st-memory" className="input num" type="number" min={512} max={65536} step={256} value={memoryMb} onChange={(e) => setMemoryMb(Number(e.target.value) || 2048)} />
        </div>
        <div className="field full">
          <label className="small faint">
            {gameDirMode === 'isolated'
              ? '独立目录位于数据目录的 instances/<实例 ID>/game；克隆可复制其中数据，删除时可选择是否一并清除。'
              : '共享模式使用数据目录根作为游戏目录；模组启停作用于共享 mods 目录，删除实例不会删除共享存档。'}
          </label>
        </div>
        <div className="field full">
          <label htmlFor="st-java">Java 路径（当前版本要求 Java {requiredMajor}+，手工路径始终优先）</label>
          <select id="st-java" className="select" value={javaPath} onChange={(e) => setJavaPath(e.target.value)}>
            <option value="">自动选择（按版本要求）</option>
            {javaList.map((j) => <option key={j.path} value={j.path}>
              Java {j.major} · {j.version} · {j.source} · {j.path}
            </option>)}
          </select>
        </div>
        <div className="field full">
          {!runtimeSupported ? (
            <Banner level="warn">
              自动安装仅支持 Windows x64 主机（当前：{info?.platform ?? '未知'}/{info?.architecture ?? '未知架构'}），请手动安装并指定 Java {requiredMajor}+ 路径。
            </Banner>
          ) : (
            <div className="stack" style={{ gap: 8 }}>
              <Banner level="info">
                仅 Windows x64 支持显式安装官方 Temurin 运行时；按 MC {versionId || '（未填写）'} 精确请求 Java {requiredMajor}，不用更高的主版本替代，已有兼容托管运行时会直接复用。任务进度与取消见任务面板；失败不会破坏已有目录。
              </Banner>
              <label className="row small">
                <input type="checkbox" checked={applyInstalled} onChange={(e) => setApplyInstalled(e.target.checked)} />
                安装成功后使用此运行时（手工路径不会被自动覆盖）
              </label>
              <div className="row wrap">
                <button type="button" className="btn sm primary" disabled={busy || !!installTaskId}
                  onClick={() => void (async () => {
                    setError(null);
                    setInstallStatus(`正在提交 Java ${requiredMajor} 运行时安装任务…`);
                    try {
                      const task = await api.ensureRuntime({
                        major: requiredMajor,
                        ...(applyInstalled && editing ? { applyTo: 'instance' as const, instanceId: editing.id } : {}),
                      });
                      setInstallTaskId(task.id);
                    } catch (e) {
                      const msg = e instanceof Error ? e.message : String(e);
                      setError(msg);
                      setInstallStatus(null);
                    }
                  })()}>
                  显式安装所需 Java {requiredMajor} 运行时
                </button>
              </div>
              {installStatus && <div className="small muted" role="status">{installStatus}</div>}
            </div>
          )}
        </div>
        <div className="field">
          <label htmlFor="st-width">窗口宽度</label>
          <input id="st-width" className="input num" type="number" min={320} max={7680} value={windowWidth} onChange={(e) => setWindowWidth(Number(e.target.value) || 1280)} />
        </div>
        <div className="field">
          <label htmlFor="st-height">窗口高度</label>
          <input id="st-height" className="input num" type="number" min={240} max={4320} value={windowHeight} onChange={(e) => setWindowHeight(Number(e.target.value) || 720)} />
        </div>
        <div className="field full">
          <label className="row"><input type="checkbox" checked={fullscreen} onChange={(e) => setFullscreen(e.target.checked)} /> 全屏启动</label>
        </div>
        <div className="field full">
          <label htmlFor="st-jvm">附加 JVM 参数（禁止 -jar / -cp / -javaagent / -Xmx / -Xms）</label>
          <textarea id="st-jvm" className="textarea" value={jvmArgs} placeholder="-Dfml.ignoreInvalidMinecraftCertificates=true" onChange={(e) => setJvmArgs(e.target.value)} />
        </div>
        <div className="field full">
          <label htmlFor="st-notes">备注</label>
          <input id="st-notes" className="input" maxLength={2000} value={notes} onChange={(e) => setNotes(e.target.value)} />
        </div>
        <div className="field full">
          <label>标识色</label>
          <div className="row">
            {ACCENTS.map((c) => (
              <button type="button" key={c} aria-label={`选择颜色 ${c}`} aria-pressed={accent === c}
                onClick={() => setAccent(c)}
                style={{
                  width: 26, height: 26, borderRadius: 7, border: accent === c ? '2px solid var(--text)' : '1px solid var(--border)',
                  background: c, padding: 0,
                }} />
            ))}
          </div>
        </div>
      </div>
    </Modal>
  );
};
