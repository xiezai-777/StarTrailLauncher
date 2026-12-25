import { createContext, useContext } from 'react';
import type {
  AppInfo, AuthStatus, CFKeyStatus, Instance, InstalledVersion,
  LogEntry, RunningProcess, Settings, TaskInfo, VersionManifest,
} from '../shared/types';

export type PageId = 'home' | 'download' | 'versions' | 'logs' | 'settings';

export interface AppContextValue {
  info: AppInfo | null;
  settings: Settings | null;
  instances: Instance[];
  selectedId: string | null;
  setSelectedId: (id: string | null) => void;
  installedVersions: InstalledVersion[];
  manifest: VersionManifest | null;
  tasks: TaskInfo[];
  /** Increments when a managed Java install/reuse task finishes so Java pickers refresh. */
  javaRevision: number;
  logs: LogEntry[];
  auth: AuthStatus | null;
  cfKey: CFKeyStatus | null;
  running: RunningProcess[];
  page: PageId;
  setPage: (p: PageId) => void;
  refreshAll: () => Promise<void>;
  refreshInstances: () => Promise<void>;
  refreshVersions: () => Promise<void>;
  refreshTasks: () => Promise<void>;
  refreshLogs: () => Promise<void>;
  refreshAuth: () => Promise<void>;
  refreshCFKey: () => Promise<void>;
  refreshSettings: () => Promise<void>;
  notify: (level: 'info' | 'success' | 'warn' | 'error', text: string) => void;
  run: (fn: () => Promise<unknown>, successText?: string) => Promise<void>;
  openInstanceModal: (instance?: Instance) => void;
  openAccountModal: () => void;
}

export const AppContext = createContext<AppContextValue | null>(null);

export function useApp(): AppContextValue {
  const ctx = useContext(AppContext);
  if (!ctx) throw new Error('AppContext 未初始化');
  return ctx;
}
