export type LoaderType = 'vanilla' | 'fabric' | 'forge' | 'neoforge';
export type ReleaseType = 'release' | 'snapshot' | 'old_alpha' | 'old_beta';
export type ThemeMode = 'dark' | 'light';
export type TaskStatus = 'queued' | 'running' | 'done' | 'error' | 'cancelled';
export type TaskKind = 'version' | 'asset' | 'library' | 'mod' | 'modpack' | 'installer' | 'java';

export interface VersionManifestEntry {
  id: string;
  type: ReleaseType;
  url: string;
  time: string;
  releaseTime: string;
  sha1?: string;
  complianceLevel?: number;
}

export interface VersionManifest {
  latest: { release: string; snapshot: string };
  versions: VersionManifestEntry[];
}

export interface InstalledVersion {
  id: string;
  type: ReleaseType | 'modified';
  loader: LoaderType;
  loaderVersion?: string;
  inheritsFrom?: string;
  mainClass?: string;
  installedAt: string;
  source: 'mojang' | 'fabric' | 'forge' | 'neoforge' | 'local';
  jarSha1?: string;
  jsonSha1?: string;
}

export interface Instance {
  id: string;
  name: string;
  versionId: string;
  loader: LoaderType;
  loaderVersion?: string;
  gameDirMode: 'isolated' | 'shared';
  gameDirName?: string;
  javaPath?: string;
  memoryMb: number;
  windowWidth: number;
  windowHeight: number;
  fullscreen: boolean;
  jvmArgs: string;
  notes?: string;
  accent: string;
  createdAt: string;
  updatedAt: string;
  lastPlayed?: string;
  modpack?: {
    /** Absent means legacy CurseForge ZIP import. */
    source?: 'curseforge' | 'modrinth';
    name: string;
    version: string;
    projectId?: number;
    fileId?: number;
    /** CurseForge numeric file IDs; empty for Modrinth .mrpack imports. */
    requiredFiles: Array<{ projectID: number; fileID: number; required?: boolean }>;
    /** Present only for Modrinth .mrpack imports. */
    mrpack?: {
      gameVersion: string;
      loaderVersion?: string;
      requiredFiles: number;
      optionalInstalled: string[];
      skippedFiles: number;
      appliedOverrides: number;
    };
  };
}

/** Renderer-safe summary returned by modrinth:pickMrpack before import confirmation. */
export interface MrpackPickSummary {
  token: string;
  fileName: string;
  name: string;
  versionId: string;
  summary?: string;
  loader: LoaderType;
  loaderVersion: string;
  requiredFiles: number;
  requiredBytes: number;
  optionalFiles: Array<{ path: string; fileSize: number }>;
  skippedFiles: number;
  warnings: string[];
  overrides: number;
  ignoredServerEntries: number;
}

export interface LaunchResult {
  ok: boolean;
  pid?: number;
  reason?: string;
  warning?: string;
  commandPreview?: string;
}

export interface RunningProcess {
  instanceId: string;
  pid: number;
  startedAt: string;
  exitCode?: number | null;
  running: boolean;
}

export interface LogEntry {
  id: number;
  instanceId: string;
  timestamp: string;
  level: 'info' | 'warn' | 'error' | 'debug';
  source: 'launcher' | 'stdout' | 'stderr';
  text: string;
}

export interface TaskInfo {
  id: string;
  kind: TaskKind;
  title: string;
  status: TaskStatus;
  progress: number;
  doneBytes: number;
  totalBytes: number;
  message: string;
  error?: string;
  cancellable: boolean;
  retryable: boolean;
  createdAt: string;
  updatedAt: string;
  target?: string;
}

export interface Settings {
  theme: ThemeMode;
  dataDir: string;
  downloadConcurrency: number;
  maxRetries: number;
  javaPath: string;
  memoryMb: number;
  closeOnLaunch: boolean;
  closeAfterGameExit: boolean;
  microsoftClientId: string;
  demoMode: boolean;
  cfKeyStored: boolean;
  cfKeyEncrypted: boolean;
}

export interface JavaInfo {
  path: string;
  version: string;
  major: number;
  architecture: string;
  source: 'registry' | 'env' | 'common' | 'manual';
  valid: boolean;
}

/** Renderer-safe result of an explicitly requested Windows x64 managed Java install. */
export interface JavaRuntimeResolution {
  java: JavaInfo;
  javaPath: string;
  major: number;
  version: string;
  imageType: 'jre' | 'jdk';
  reused: boolean;
}

export interface AuthStatus {
  signedIn: boolean;
  username?: string;
  uuid?: string;
  expiresAt?: string;
  clientIdConfigured: boolean;
  message: string;
}

export interface DeviceCodeSession {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
  message: string;
}

export interface CFMod {
  id: number;
  name: string;
  slug: string;
  summary: string;
  authors: Array<{ name: string; url?: string }>;
  classId: number;
  categoryIds: number[];
  gameVersions: string[];
  loaders: string[];
  downloadCount: number;
  logoUrl?: string;
  dateModified?: string;
  dateCreated?: string;
  allowModDistribution?: boolean;
  latestFileId?: number;
}

export interface CFFileDependency {
  modId: number;
  relationType: number; // 1 Embedded, 2 Optional, 3 Required, 4 Incompatible, 5 Include, 6 Tool
}

export interface CFFile {
  id: number;
  modId: number;
  displayName: string;
  fileName: string;
  releaseType: number; // 1 Release, 2 Beta, 3 Alpha
  fileDate: string;
  fileLength: number;
  gameVersions: string[];
  loaders: string[];
  dependencies: CFFileDependency[];
  downloadUrl?: string | null;
  hashes?: Array<{ value: string; algo: number }>;
}

export interface CFPage<T> {
  items: T[];
  pagination: { page: number; pageSize: number; totalItems: number; totalPages: number };
}

export interface CFKeyStatus {
  configured: boolean;
  isPlaceholder: boolean;
  encrypted: boolean;
  source: 'stored' | 'env' | 'none';
}

export interface SearchQuery {
  source: 'curseforge' | 'modrinth';
  text: string;
  classId?: number;
  gameVersion?: string;
  loader?: LoaderType;
  sort?: 'popular' | 'updated' | 'name';
  page: number;
  pageSize: number;
}

export interface ModrinthProject {
  project_id: string;
  title: string;
  description: string;
  project_type: string;
  downloads: number;
  icon_url?: string;
  author?: string;
  categories?: string[];
  game_versions?: string[];
  loaders?: string[];
  date_modified?: string;
  client_side?: string;
  server_side?: string;
}

export interface ModrinthFile {
  filename: string;
  url: string;
  hashes: { sha1?: string; sha512?: string };
  size: number;
  primary: boolean;
}

export interface ModrinthVersion {
  id: string;
  project_id: string;
  name: string;
  version_number: string;
  game_versions: string[];
  loaders: string[];
  release_type: string;
  date_published: string;
  files: ModrinthFile[];
  dependencies: Array<{ project_id?: string; version_id?: string; dependency_type: string; file_name?: string }>;
}

export interface LocalMod {
  fileName: string;
  size: number;
  enabled: boolean;
  sha1?: string;
  title?: string;
}

export interface InstanceDirSummary {
  exists: boolean;
  fileCount: number;
  totalBytes: number;
  modCount: number;
  hasSaves: boolean;
  truncated: boolean;
}

export interface AppInfo {
  version: string;
  electron: string;
  platform: string;
  architecture?: string;
  dataDir: string;
  safeStorageAvailable: boolean;
  defaultJava?: JavaInfo;
}
