import React, { useEffect, useState } from 'react';
import { PLACEHOLDER_CF_KEY, PLACEHOLDER_MS_CLIENT_ID } from '../../shared/constants';
import { requiredJavaMajor } from '../../shared/java';
import type { JavaInfo } from '../../shared/types';
import { api, events } from '../api';
import { IconFolder, IconKey, IconRefresh, IconUser } from '../components/Icons';
import { Banner, Panel } from '../components/ui';
import { useApp } from '../context';

const INSTALL_MAJORS: Array<{ major: number; label: string }> = [
  { major: 8, label: 'Java 8（MC 1.16.5 及更早 / 旧版 Forge）' },
  { major: 16, label: 'Java 16（MC 1.17）' },
  { major: 17, label: 'Java 17（MC 1.18–1.20.4）' },
  { major: 21, label: 'Java 21（MC 1.20.5–25.x）' },
  { major: 25, label: 'Java 25（MC 26.x+）' },
];

export const SettingsPage: React.FC = () => {
  const {
    settings, info, auth, cfKey, instances, selectedId, javaRevision,
    refreshSettings, refreshAuth, refreshCFKey, run, openAccountModal,
  } = useApp();
  const [javaList, setJavaList] = useState<JavaInfo[]>([]);
  const [managedList, setManagedList] = useState<JavaInfo[]>([]);
  const [cfInput, setCfInput] = useState('');
  const [msInput, setMsInput] = useState('');
  const [detecting, setDetecting] = useState(false);
  const [installMajor, setInstallMajor] = useState(21);
  const [applyInstalled, setApplyInstalled] = useState(false);
  const [installStatus, setInstallStatus] = useState<string | null>(null);

  useEffect(() => {
    void api.detectJava().then(setJavaList).catch(() => setJavaList([]));
    void api.listManagedRuntimes().then((list) => setManagedList(Array.isArray(list) ? list : [])).catch(() => setManagedList([]));
  }, [settings?.javaPath, javaRevision]);

  useEffect(() => {
    const selected = instances.find((i) => i.id === selectedId) ?? instances[0];
    const major = selected ? requiredJavaMajor(selected.versionId) : 21;
    if (INSTALL_MAJORS.some((m) => m.major === major)) setInstallMajor(major);
  }, [instances, selectedId]);

  // Keep manual Java priority: do not check automatic override when a manual path exists.
  useEffect(() => {
    setApplyInstalled(!settings?.javaPath);
  }, [settings?.javaPath]);

  useEffect(() => events.onTaskUpdate((task) => {
    if (task.kind !== 'java') return;
    if (task.status === 'running') setInstallStatus(task.message || '正在准备 Java 运行时…');
    else if (task.status === 'error') setInstallStatus(`安装失败：${task.error ?? '未知错误'}`);
    else if (task.status === 'cancelled') setInstallStatus('已取消 Java 运行时安装；已有目录未被破坏。');
    else if (task.status === 'done') {
      void api.getRuntimeResult(task.id).then((res) => {
        if (res) setInstallStatus(`已${res.reused ? '复用' : '安装'} Java ${res.version}：${res.javaPath}`);
      }).catch(() => setInstallStatus('Java 运行时任务已完成'));
    }
  }), []);

  useEffect(() => {
    if (settings) setMsInput(settings.microsoftClientId || PLACEHOLDER_MS_CLIENT_ID);
  }, [settings?.microsoftClientId]);

  if (!settings || !info) return <Panel title="设置"><div className="muted">正在加载配置…</div></Panel>;

  const runtimeSupported = info.platform === 'win32' && (info.architecture === undefined || info.architecture === 'x64');
  const patch = (p: Parameters<typeof api.updateSettings>[0]) =>
    run(() => api.updateSettings(p).then(() => refreshSettings()));

  return (
    <div className="stack">
      <div className="grid-home" style={{ gridTemplateColumns: 'minmax(0, 1fr) minmax(0, 1fr)' }}>
        <div className="stack">
          <Panel title="外观与交互">
            <div className="stack" style={{ gap: 12 }}>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <div><div style={{ fontWeight: 600 }}>界面主题</div><div className="small faint">深色 / 浅色配色即时切换</div></div>
                <div className="tabs">
                  <button type="button" className={`tab ${settings.theme === 'dark' ? 'active' : ''}`} onClick={() => patch({ theme: 'dark' })}>深色</button>
                  <button type="button" className={`tab ${settings.theme === 'light' ? 'active' : ''}`} onClick={() => patch({ theme: 'light' })}>浅色</button>
                </div>
              </div>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <div><div style={{ fontWeight: 600 }}>显式演示模式（UI 预览）</div><div className="small faint">仅用于界面测试；默认关闭，不以假数据冒充真实下载内容</div></div>
                <label className="row small"><input type="checkbox" checked={settings.demoMode} onChange={(e) => patch({ demoMode: e.target.checked })} /> 开启</label>
              </div>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <div><div style={{ fontWeight: 600 }}>游戏启动后最小化启动器</div><div className="small faint">便于切换回游戏</div></div>
                <label className="row small"><input type="checkbox" checked={settings.closeOnLaunch} onChange={(e) => patch({ closeOnLaunch: e.target.checked })} /> 启用</label>
              </div>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <div><div style={{ fontWeight: 600 }}>游戏退出时关闭启动器</div><div className="small faint">适合便携使用</div></div>
                <label className="row small"><input type="checkbox" checked={settings.closeAfterGameExit} onChange={(e) => patch({ closeAfterGameExit: e.target.checked })} /> 启用</label>
              </div>
            </div>
          </Panel>

          <Panel title="Java 运行时与内存" actions={
            <div className="row">
              <button type="button" className="btn sm" disabled={detecting} onClick={async () => {
                setDetecting(true);
                try { setJavaList(await api.detectJava()); } finally { setDetecting(false); }
              }}><IconRefresh size={13} /> 检测</button>
              <button type="button" className="btn sm" onClick={() => run(async () => {
                const picked = await api.pickJava();
                if (picked) await api.updateSettings({ javaPath: picked.path }).then(() => refreshSettings());
              })}>手动选择 java.exe</button>
            </div>
          }>
            <div className="stack" style={{ gap: 12 }}>
              <div className="field">
                <label>默认 Java 路径（留空则自动选择满足版本要求的最高版本）</label>
                <select className="select" value={settings.javaPath} onChange={(e) => patch({ javaPath: e.target.value })}>
                  <option value="">自动选择</option>
                  {javaList.map((j) => (
                    <option key={j.path} value={j.path}>Java {j.major} ({j.version}) · {j.source} · {j.path}</option>
                  ))}
                </select>
              </div>
              {javaList.length === 0 ? (
                <Banner level="warn">未检测到可用 Java 运行时。Minecraft 1.20.5+ 需要 Java 21，1.18–1.20.4 需要 Java 17，更早版本需要 Java 8。</Banner>
              ) : (
                <div className="row wrap">
                  {javaList.slice(0, 4).map((j) => (
                    <span className="badge" key={j.path} title={j.path}>Java {j.major} · {j.source}</span>
                  ))}
                </div>
              )}
              <div className="field">
                <label>默认分配内存：<strong className="num">{settings.memoryMb} MB</strong></label>
                <input type="range" min={512} max={16384} step={512} value={settings.memoryMb}
                  onChange={(e) => patch({ memoryMb: Number(e.target.value) })} aria-label="默认分配内存" />
              </div>
              <div className="form-grid">
                <div className="field">
                  <label>下载并发数 (1-8)</label>
                  <input className="input num" type="number" min={1} max={8} value={settings.downloadConcurrency}
                    onChange={(e) => patch({ downloadConcurrency: Math.max(1, Math.min(8, Number(e.target.value) || 1)) })} />
                </div>
                <div className="field">
                  <label>单文件重试次数 (0-5)</label>
                  <input className="input num" type="number" min={0} max={5} value={settings.maxRetries}
                    onChange={(e) => patch({ maxRetries: Math.max(0, Math.min(5, Number(e.target.value) || 0)) })} />
                </div>
              </div>
            </div>
          </Panel>

          <Panel title="Windows x64 自动 Java 运行时">
            <div className="stack" style={{ gap: 10 }}>
              {!runtimeSupported ? (
                <Banner level="warn">
                  自动安装仅支持 Windows x64 主机（当前：{info.platform}/{info.architecture ?? '未知架构'}）。请手动安装所需 Java 并在上方选择路径；不会发起下载。
                </Banner>
              ) : (
                <Banner level="info">
                  仅在点击下方按钮时，才会从 Eclipse Adoptium 官方 API 获取 Temurin Windows x64 JRE（无 JRE 时回退 JDK），校验 SHA-256 与安全解压后安装到数据目录 <code className="mono">runtimes</code>。启动器不会自动下载大型 JRE；若已有兼容的托管运行时则直接复用。
                </Banner>
              )}
              {managedList.length > 0 && (
                <div className="stack" style={{ gap: 6 }}>
                  <div className="small muted">已安装的托管运行时（仅显示校验通过的 x64 实例）：</div>
                  <div className="row wrap">
                    {managedList.map((j) => (
                      <button type="button" className="btn sm" key={j.path}
                        title={j.path}
                        onClick={() => patch({ javaPath: j.path })}>
                        使用托管 Java {j.major}（{j.version}）
                      </button>
                    ))}
                  </div>
                </div>
              )}
              <div className="field">
                <label htmlFor="st-runtime-major">要安装的 Java 主版本（与 Minecraft 版本要求精确匹配，不用更新版本替代）</label>
                <select id="st-runtime-major" className="select" disabled={!runtimeSupported}
                  value={installMajor} onChange={(e) => setInstallMajor(Number(e.target.value))}>
                  {INSTALL_MAJORS.map((m) => <option key={m.major} value={m.major}>{m.label}</option>)}
                </select>
              </div>
              <label className="row small">
                <input type="checkbox" disabled={!runtimeSupported} checked={applyInstalled}
                  onChange={(e) => setApplyInstalled(e.target.checked)} />
                安装成功后设为默认 Java（手工路径始终优先，未勾选时不会覆盖当前设置）
              </label>
              <div className="row wrap">
                <button type="button" className="btn primary sm" disabled={!runtimeSupported}
                  onClick={() => run(async () => {
                    setInstallStatus(`正在提交 Java ${installMajor} 运行时安装任务…`);
                    await api.ensureRuntime({
                      major: installMajor,
                      ...(applyInstalled ? { applyTo: 'settings' as const } : {}),
                    });
                  })}>
                  显式安装 Java {installMajor} 托管运行时
                </button>
                <button type="button" className="btn sm" disabled={detecting}
                  onClick={async () => {
                    setDetecting(true);
                    try {
                      const [detected, managed] = await Promise.all([
                        api.detectJava(),
                        api.listManagedRuntimes().catch(() => []),
                      ]);
                      setJavaList(detected);
                      setManagedList(Array.isArray(managed) ? managed : []);
                    } finally { setDetecting(false); }
                  }}><IconRefresh size={13} /> 刷新检测</button>
              </div>
              {settings.javaPath && (
                <div className="small faint">当前默认使用手工 Java 路径：<code className="mono">{settings.javaPath}</code></div>
              )}
              {installStatus && <div className="small muted" role="status">{installStatus}</div>}
            </div>
          </Panel>
        </div>

        <div className="stack">
          <Panel title="CurseForge API v1 下载源" actions={
            <span className={`chip ${cfKey?.configured ? 'ok' : 'warn'}`}>
              <span className="dot" /> {cfKey?.configured ? '已配置' : '未配置'}
            </span>
          }>
            <div className="stack" style={{ gap: 10 }}>
              <div className="small muted">
                密钥占位符：<code className="mono">{PLACEHOLDER_CF_KEY}</code>。未配置或仍为占位符时，不会向 <code className="mono">api.curseforge.com</code> 发出任何请求。
                密钥仅由用户运行时输入，优先使用 Windows DPAPI（Electron safeStorage）加密存储，绝不写入日志或随代码分发。
              </div>
              <div className="field">
                <label>CurseForge API key</label>
                <input className="input mono" type="password" autoComplete="off" spellCheck={false}
                  placeholder={PLACEHOLDER_CF_KEY} value={cfInput} onChange={(e) => setCfInput(e.target.value)} />
              </div>
              <div className="row wrap">
                <button type="button" className="btn primary sm" disabled={!cfInput.trim()} onClick={() => run(async () => {
                  await api.setCFKey(cfInput.trim());
                  setCfInput('');
                  await refreshCFKey();
                }, 'CurseForge API key 已保存')}><IconKey size={13} /> 保存密钥</button>
                <button type="button" className="btn danger sm" disabled={!cfKey?.configured} onClick={() => run(async () => {
                  await api.clearCFKey();
                  await refreshCFKey();
                }, '已清除本机密钥')}>清除密钥</button>
                <span className="small faint">
                  {cfKey?.configured
                    ? `来源：${cfKey.source === 'env' ? '环境变量' : '本机加密存储'} · ${cfKey.encrypted ? '系统加密' : '仅文件权限保护（safeStorage 不可用）'}`
                    : '当前无有效密钥'}
                </span>
              </div>
            </div>
          </Panel>

          <Panel title="微软正版账号" actions={
            <span className={`chip ${auth?.signedIn ? 'ok' : 'warn'}`}><span className="dot" /> {auth?.signedIn ? auth.username ?? '已登录' : '未登录'}</span>
          }>
            <div className="stack" style={{ gap: 10 }}>
              <Banner level="info">
                仅支持通过官方微软 OAuth 设备码流程登录<strong>已拥有 Minecraft Java 版</strong>的账号；不提供离线登录或任何绕过所有权/认证的功能。
                使用前需自行在 Azure Portal 注册「移动和桌面应用程序」，同意微软相关许可条款，并填入你自己的 Client ID。
              </Banner>
              <div className="field">
                <label>Microsoft Client ID（占位符需自行替换）</label>
                <input className="input mono" value={msInput} spellCheck={false}
                  placeholder={PLACEHOLDER_MS_CLIENT_ID} onChange={(e) => setMsInput(e.target.value)} />
              </div>
              <div className="row wrap">
                <button type="button" className="btn sm" onClick={() => patch({ microsoftClientId: msInput.trim() || PLACEHOLDER_MS_CLIENT_ID })}>保存 Client ID</button>
                <button type="button" className="btn primary sm" onClick={openAccountModal}><IconUser size={13} /> {auth?.signedIn ? '查看 / 重新登录' : '开始微软登录'}</button>
                {auth?.signedIn && (
                  <button type="button" className="btn danger sm" onClick={() => run(() => api.logout().then(() => refreshAuth()), '已退出登录')}>退出登录</button>
                )}
              </div>
              <div className="small faint">{auth?.message}</div>
            </div>
          </Panel>

          <Panel title="存储与关于">
            <div className="stack" style={{ gap: 9 }}>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <div className="small muted">数据目录（版本、资源、实例、日志）</div>
                <button type="button" className="btn sm" onClick={() => run(() => api.openDataDir())}><IconFolder size={13} /> 打开目录</button>
              </div>
              <div className="small faint mono" style={{ wordBreak: 'break-all' }}>{info.dataDir}</div>
              <div className="row wrap small faint">
                <span className="badge">StarTrail v{info.version}</span>
                <span className="badge">Electron {info.electron}</span>
                <span className="badge">{info.platform}</span>
                <span className="badge">safeStorage: {info.safeStorageAvailable ? '可用' : '不可用'}</span>
              </div>
              <div className="small faint">
                开源依赖：React、Electron、TypeScript、Vite、axios、zod、yauzl；均遵循各自开源许可。本启动器为原创实现，不复制 PCL2 代码、美术、商标或界面。
              </div>
            </div>
          </Panel>
        </div>
      </div>
    </div>
  );
};
