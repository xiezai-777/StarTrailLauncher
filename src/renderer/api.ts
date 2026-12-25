import { IpcChannels } from '../shared/ipc';
import type {
  AppInfo,
  AuthStatus,
  CFFile,
  CFKeyStatus,
  CFMod,
  CFPage,
  DeviceCodeSession,
  Instance,
  InstanceDirSummary,
  InstalledVersion,
  JavaInfo,
  JavaRuntimeResolution,
  LoaderType,
  LocalMod,
  LogEntry,
  ModrinthProject,
  ModrinthVersion,
  MrpackPickSummary,
  RunningProcess,
  SearchQuery,
  Settings,
  TaskInfo,
  VersionManifest,
} from '../shared/types';

declare global {
  interface Window {
    startrail: {
      invoke: (channel: string, ...args: unknown[]) => Promise<unknown>;
      onTaskUpdate: (listener: (task: TaskInfo) => void) => () => void;
      onLogAppend: (listener: (entry: LogEntry) => void) => () => void;
      onInstanceExit: (listener: (info: { instanceId: string; exitCode: number; reason?: string }) => void) => () => void;
      onToast: (listener: (toast: { level: string; text: string }) => void) => () => void;
    };
  }
}

const call = <T>(channel: string, payload?: unknown): Promise<T> =>
  window.startrail.invoke(channel, payload) as Promise<T>;

export interface LoaderListResult {
  fabric: Array<{ loader: LoaderType; version: string; mcVersion: string; recommended?: boolean }>;
  forge: Array<{ loader: LoaderType; version: string; mcVersion: string; recommended?: boolean; installerUrl?: string }>;
  neoforge: Array<{ loader: LoaderType; version: string; mcVersion: string; recommended?: boolean; installerUrl?: string }>;
  warnings: string[];
}

export interface ModpackPickResult {
  task: TaskInfo;
}

export const api = {
  getInfo: () => call<AppInfo>(IpcChannels.appGetInfo),
  getSettings: () => call<Settings>(IpcChannels.appGetSettings),
  updateSettings: (patch: Partial<Settings>) => call<Settings>(IpcChannels.appUpdateSettings, patch),
  openDataDir: () => call<boolean>(IpcChannels.appOpenDataDir),
  openInstanceDir: (id: string) => call<boolean>(IpcChannels.appOpenInstanceDir, { id }),
  pickJava: () => call<JavaInfo | null>('app:pickJava'),
  openMsVerification: (url: string) => call<boolean>('app:openMsVerification', url),

  detectJava: () => call<JavaInfo[]>(IpcChannels.javaDetect),
  listManagedRuntimes: () => call<JavaInfo[]>(IpcChannels.javaManagedList),
  ensureRuntime: (req: { major: number; applyTo?: 'settings' | 'instance'; instanceId?: string }) =>
    call<TaskInfo>(IpcChannels.javaEnsureRuntime, req),
  getRuntimeResult: (taskId: string) =>
    call<JavaRuntimeResolution | null>(IpcChannels.javaRuntimeResult, { taskId }),
  getManifest: (force = false) => call<VersionManifest>(IpcChannels.manifestGet, { force }),
  getInstalledVersions: () => call<InstalledVersion[]>(IpcChannels.versionsGetInstalled),
  getLoaders: (versionId: string) => call<LoaderListResult>(IpcChannels.versionsGetLoaders, { versionId }),
  installVersion: (req: { versionId: string; loader: LoaderType; loaderVersion?: string; deriveId?: string }) =>
    call<TaskInfo>(IpcChannels.versionsInstall, req),
  deleteVersion: (versionId: string) => call<{ ok: boolean }>(IpcChannels.versionsDelete, { versionId }),
  verifyVersion: (versionId: string) => call<{ ok: boolean; problems: string[] }>('versions:verify', { versionId }),
  scanLocalVersions: () => call<InstalledVersion[]>('versions:scanLocal'),

  listInstances: () => call<Instance[]>(IpcChannels.instancesList),
  createInstance: (data: Omit<Instance, 'id' | 'createdAt' | 'updatedAt' | 'lastPlayed' | 'accent'> & { accent?: string }) =>
    call<Instance>(IpcChannels.instancesCreate, data),
  updateInstance: (data: Partial<Instance> & { id: string }) =>
    call<Instance>(IpcChannels.instancesUpdate, data),
  cloneInstance: (id: string, name: string, copyGameFiles: boolean) =>
    call<Instance>(IpcChannels.instancesClone, { id, name, copyGameFiles }),
  getInstanceDirSummary: (id: string) => call<InstanceDirSummary>(IpcChannels.instancesGetDirSummary, { id }),
  deleteInstance: (id: string, removeFiles = true) =>
    call<{ ok: boolean; removedFiles?: boolean }>(IpcChannels.instancesDelete, { id, confirm: true, removeFiles }),
  launchInstance: (id: string) =>
    call<{ ok: boolean; pid?: number; reason?: string; warning?: string; commandPreview?: string }>(
      IpcChannels.instancesLaunch, { id },
    ),
  stopInstance: (id: string) => call<boolean>(IpcChannels.instancesStop, { id }),
  getRunningStatus: () => call<RunningProcess[]>(IpcChannels.instancesGetStatus),

  getLogs: (instanceId?: string, limit = 500) => call<LogEntry[]>(IpcChannels.logsGet, { instanceId, limit }),
  clearLogs: () => call<boolean>(IpcChannels.logsClear),

  listTasks: () => call<TaskInfo[]>(IpcChannels.tasksList),
  cancelTask: (id: string) => call<boolean>(IpcChannels.tasksCancel, { id }),
  retryTask: (id: string) => call<TaskInfo | null>(IpcChannels.tasksRetry, { id }),
  clearFinishedTasks: () => call<boolean>(IpcChannels.tasksClearFinished),

  getAuthStatus: () => call<AuthStatus>(IpcChannels.authGetStatus),
  startDeviceCode: () => call<DeviceCodeSession>(IpcChannels.authStartDevice),
  pollDeviceCode: () => call<AuthStatus>(IpcChannels.authPollDevice),
  logout: () => call<AuthStatus>(IpcChannels.authLogout),

  getCFKeyStatus: () => call<CFKeyStatus>(IpcChannels.cfGetKeyStatus),
  setCFKey: (apiKey: string) => call<CFKeyStatus>(IpcChannels.cfSetKey, { apiKey }),
  clearCFKey: () => call<CFKeyStatus>(IpcChannels.cfClearKey),
  getCFCategories: () => call<Array<{ id: number; name: string; classId: number; slug: string }>>(IpcChannels.cfGetCategories),
  getCFGameVersions: () => call<string[]>(IpcChannels.cfGetGameVersions),
  search: (query: SearchQuery) =>
    call<CFPage<CFMod> | { items: ModrinthProject[]; total: number; page: number; pageSize: number }>(
      IpcChannels.cfSearch, query,
    ),
  getCFFiles: (modId: number, opts?: { gameVersion?: string; loader?: LoaderType; page?: number; pageSize?: number }) =>
    call<CFPage<CFFile>>(IpcChannels.cfGetFiles, { modId, ...opts }),
  getCFFile: (fileId: number) => call<CFFile>(IpcChannels.cfGetFile, { fileId }),
  getCFModsByIds: (modIds: number[]) => call<CFMod[]>(IpcChannels.cfGetModsByIds, { modIds }),
  getModrinthVersions: (projectId: string, opts?: { gameVersion?: string; loader?: string }) =>
    call<ModrinthVersion[]>(IpcChannels.modrinthGetVersions, { projectId, ...opts }),

  downloadFile: (opts: {
    source: 'curseforge' | 'modrinth';
    fileId?: number;
    fileName: string;
    url?: string;
    sha1?: string;
    size?: number;
    instanceId?: string;
    targetDir?: 'mods' | 'resourcepacks' | 'shaderpacks' | 'modpacks' | 'cache';
  }) => call<TaskInfo>(IpcChannels.downloadFile, { targetDir: 'mods', ...opts }),

  listMods: (instanceId: string) => call<LocalMod[]>(IpcChannels.modsList, { instanceId }),
  toggleMod: (instanceId: string, fileName: string, enabled: boolean) =>
    call<boolean>(IpcChannels.modsToggle, { id: instanceId, fileName, enabled }),
  deleteMod: (instanceId: string, fileName: string) =>
    call<boolean>(IpcChannels.modsDelete, { id: instanceId, fileName, confirm: true }),

  pickImportModpack: () => call<TaskInfo | null>('modpack:pickImport'),
  downloadModpackMods: (instanceId: string) => call<TaskInfo[]>('modpack:downloadMods', { id: instanceId }),

  pickMrpack: () => call<MrpackPickSummary | null>(IpcChannels.modrinthPickMrpack),
  importMrpack: (req: {
    token: string;
    name?: string;
    selectedOptionalPaths?: string[];
  }) => call<TaskInfo>(IpcChannels.modrinthImportMrpack, req),
};

export const events = {
  onTaskUpdate: window.startrail.onTaskUpdate,
  onLogAppend: window.startrail.onLogAppend,
  onInstanceExit: window.startrail.onInstanceExit,
  onToast: window.startrail.onToast,
};
