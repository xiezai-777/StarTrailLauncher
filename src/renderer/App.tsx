import React, { useCallback, useEffect, useState } from 'react';
import type {
  AppInfo, AuthStatus, CFKeyStatus, Instance, InstalledVersion,
  LogEntry, RunningProcess, Settings, TaskInfo, VersionManifest,
} from '../shared/types';
import { api, events } from './api';
import {
  IconDownload, IconHome, IconLayers, IconMoon, IconSettings,
  IconSun, IconTerminal, IconUser, BrandMark,
} from './components/Icons';
import { AppContext, type PageId } from './context';
import { HomePage } from './pages/Home';
import { DownloadPage } from './pages/Download';
import { VersionsPage } from './pages/Versions';
import { LogsPage } from './pages/Logs';
import { SettingsPage } from './pages/Settings';
import { InstanceModal } from './modals/InstanceModal';
import { AccountModal } from './modals/AccountModal';

const NAV: Array<{ id: PageId; label: string; icon: React.FC<{ size?: number }> }> = [
  { id: 'home', label: '首页', icon: IconHome },
  { id: 'download', label: '下载中心', icon: IconDownload },
  { id: 'versions', label: '版本管理', icon: IconLayers },
  { id: 'logs', label: '日志', icon: IconTerminal },
  { id: 'settings', label: '设置', icon: IconSettings },
];

const PAGE_TITLES: Record<PageId, { title: string; sub: string }> = {
  home: { title: '首页', sub: '实例总览与快速启动' },
  download: { title: '下载中心', sub: 'CurseForge API v1 / Modrinth / 整合包导入' },
  versions: { title: '版本管理', sub: '官方版本清单、加载器与完整性校验' },
  logs: { title: '运行日志', sub: '启动命令与游戏输出实时追踪' },
  settings: { title: '设置', sub: '密钥、账号、Java 与外观' },
};

export const App: React.FC = () => {
  const [page, setPage] = useState<PageId>('home');
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [installedVersions, setInstalledVersions] = useState<InstalledVersion[]>([]);
  const [manifest, setManifest] = useState<VersionManifest | null>(null);
  const [tasks, setTasks] = useState<TaskInfo[]>([]);
  const [javaRevision, setJavaRevision] = useState(0);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [auth, setAuth] = useState<AuthStatus | null>(null);
  const [cfKey, setCfKey] = useState<CFKeyStatus | null>(null);
  const [running, setRunning] = useState<RunningProcess[]>([]);
  const [instanceModal, setInstanceModal] = useState<Instance | null | undefined>(undefined);
  const [accountModal, setAccountModal] = useState(false);
  const [toasts, setToasts] = useState<Array<{ id: number; level: 'info' | 'success' | 'warn' | 'error'; text: string }>>([]);

  const notify = useCallback((level: 'info' | 'success' | 'warn' | 'error', text: string) => {
    const id = Date.now() + Math.random();
    setToasts((t) => [...t.slice(-4), { id, level, text }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 6000);
  }, []);

  const run = useCallback(async (fn: () => Promise<unknown>, successText?: string) => {
    try {
      await fn();
      if (successText) notify('success', successText);
    } catch (e) {
      notify('error', e instanceof Error ? e.message : String(e));
    }
  }, [notify]);

  const refreshInstances = useCallback(async () => {
    const list = await api.listInstances();
    setInstances(list);
    setSelectedId((cur) => (cur && list.some((i) => i.id === cur) ? cur : list[0]?.id ?? null));
  }, []);
  const refreshVersions = useCallback(async () => setInstalledVersions(await api.getInstalledVersions()), []);
  const refreshTasks = useCallback(async () => setTasks(await api.listTasks()), []);
  const refreshLogs = useCallback(async () => setLogs(await api.getLogs(undefined, 600)), []);
  const refreshAuth = useCallback(async () => setAuth(await api.getAuthStatus()), []);
  const refreshCFKey = useCallback(async () => setCfKey(await api.getCFKeyStatus()), []);
  const refreshSettings = useCallback(async () => setSettings(await api.getSettings()), []);

  const refreshAll = useCallback(async () => {
    await Promise.all([
      api.getInfo().then(setInfo),
      refreshSettings(),
      refreshInstances(),
      refreshVersions(),
      api.getManifest(false).then(setManifest).catch(() => setManifest(null)),
      refreshTasks(),
      refreshLogs(),
      refreshAuth(),
      refreshCFKey(),
      api.getRunningStatus().then(setRunning),
    ]);
  }, [refreshInstances, refreshVersions, refreshTasks, refreshLogs, refreshAuth, refreshCFKey, refreshSettings]);

  useEffect(() => {
    void refreshAll();
    const offTask = events.onTaskUpdate((task) => {
      setTasks((prev) => {
        const idx = prev.findIndex((t) => t.id === task.id);
        if (idx >= 0) {
          const next = [...prev];
          next[idx] = task;
          return next;
        }
        return [task, ...prev].slice(0, 120);
      });
      if (task.status === 'done' && task.kind === 'version') void refreshVersions();
      if (task.status === 'done' && task.kind === 'modpack') void refreshInstances();
      if (['done', 'error', 'cancelled'].includes(task.status) && task.kind === 'java') {
        setJavaRevision((r) => r + 1);
        if (task.status === 'done') void refreshSettings();
      }
    });
    const offLog = events.onLogAppend((entry) => {
      if (entry.id < 0) return;
      setLogs((prev) => [...prev.slice(-1999), entry]);
    });
    const offExit = events.onInstanceExit((info) => {
      void api.getRunningStatus().then(setRunning);
      notify(info.exitCode === 0 ? 'info' : 'warn', `游戏进程已退出（退出码 ${info.exitCode}）`);
      if (settings?.closeAfterGameExit) window.close();
    });
    const offToast = events.onToast((t) => notify(t.level as 'info' | 'success' | 'warn' | 'error', t.text));
    return () => { offTask(); offLog(); offExit(); offToast(); };
  }, [notify, refreshAll, refreshInstances, refreshVersions, settings?.closeAfterGameExit]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key >= '1' && e.key <= '5') {
        e.preventDefault();
        setPage(NAV[Number(e.key) - 1].id);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const activeTasks = tasks.filter((t) => t.status === 'running' || t.status === 'queued').length;
  const title = PAGE_TITLES[page];

  const ctx = {
    info, settings, instances, selectedId, setSelectedId, installedVersions, manifest,
    tasks, javaRevision, logs, auth, cfKey, running, page, setPage,
    refreshAll, refreshInstances, refreshVersions, refreshTasks, refreshLogs,
    refreshAuth, refreshCFKey, refreshSettings, notify, run,
    openInstanceModal: (inst?: Instance) => setInstanceModal(inst ?? null),
    openAccountModal: () => setAccountModal(true),
  };

  return (
    <AppContext.Provider value={ctx}>
      <div className={`app-shell theme-${settings?.theme ?? 'dark'}`}>
        <aside className="sidebar">
          <div className="brand">
            <BrandMark size={36} />
            <div>
              <div className="brand-title">星轨启动器</div>
              <div className="brand-sub">StarTrail</div>
            </div>
          </div>
          <nav className="nav" aria-label="主导航">
            {NAV.map((n) => {
              const Icon = n.icon;
              return (
                <button type="button" key={n.id} className={`nav-btn ${page === n.id ? 'active' : ''}`}
                  aria-current={page === n.id ? 'page' : undefined} onClick={() => setPage(n.id)}>
                  <Icon size={17} />
                  <span className="nav-label">{n.label}</span>
                  {n.id === 'download' && activeTasks > 0 && <span className="nav-badge num">{activeTasks}</span>}
                </button>
              );
            })}
          </nav>
          <div className="sidebar-spacer" />
          <div className="sidebar-foot">
            <button type="button" className="account-pill" onClick={() => setAccountModal(true)} title="微软账号登录">
              <span className={`account-dot ${auth?.signedIn ? 'on' : ''}`} />
              <span className="account-name">{auth?.signedIn ? auth.username : '未登录 · 点击登录'}</span>
              <IconUser size={14} />
            </button>
            <div className="sidebar-foot-text">
              <span>v{info?.version ?? '0.1.0'}</span>
              <span><span className="kbd">Ctrl</span>+1–5</span>
            </div>
          </div>
        </aside>

        <main className="main">
          <header className="topbar">
            <div>
              <div className="page-title">{title.title}</div>
              <div className="page-sub">{title.sub}</div>
            </div>
            <div className="topbar-spacer" />
            <span className={`chip ${auth?.signedIn ? 'ok' : 'warn'}`}><span className="dot" />{auth?.signedIn ? '正版已登录' : '未登录'}</span>
            <span className={`chip ${cfKey?.configured ? 'ok' : 'warn'}`}><span className="dot" />CF {cfKey?.configured ? '就绪' : '需密钥'}</span>
            <button type="button" className="icon-btn" title="切换明暗主题" aria-label="切换明暗主题"
              onClick={() => run(() => api.updateSettings({ theme: settings?.theme === 'dark' ? 'light' : 'dark' }).then(() => refreshSettings()))}>
              {settings?.theme === 'dark' ? <IconSun size={16} /> : <IconMoon size={16} />}
            </button>
          </header>
          <div className="content">
            {page === 'home' && <HomePage />}
            {page === 'download' && <DownloadPage />}
            {page === 'versions' && <VersionsPage />}
            {page === 'logs' && <LogsPage />}
            {page === 'settings' && <SettingsPage />}
          </div>
        </main>
      </div>

      {instanceModal !== undefined && <InstanceModal editing={instanceModal} onClose={() => setInstanceModal(undefined)} />}
      {accountModal && <AccountModal onClose={() => setAccountModal(false)} />}

      <div className="toasts" aria-live="polite">
        {toasts.map((t) => <div key={t.id} className={`toast ${t.level}`}>{t.text}</div>)}
      </div>
    </AppContext.Provider>
  );
};
