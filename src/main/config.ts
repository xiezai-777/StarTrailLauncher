import fs from 'node:fs';
import path from 'node:path';
import { app, safeStorage } from 'electron';
import { PLACEHOLDER_CF_KEY, PLACEHOLDER_MS_CLIENT_ID } from '../shared/constants';
import type { AuthStatus, CFKeyStatus, Instance, InstanceDirSummary, InstalledVersion, Settings } from '../shared/types';
import { ensureDir, initRoots, resolveWithin, type DataRoots } from './paths';

export const MAX_CLONE_FILE_BYTES = 512 * 1024 * 1024;
export const MAX_CLONE_TOTAL_BYTES = 8 * 1024 * 1024 * 1024;
export const MAX_CLONE_FILES = 20_000;
const MAX_SCAN_ENTRIES = 50_000;
const MAX_SCAN_DEPTH = 16;

export interface StoredAuth {
  accessToken: string;
  refreshToken?: string;
  username: string;
  uuid: string;
  xuid?: string;
  expiresAt: string;
}

interface SecretsFile {
  cfApiKey?: { encrypted: boolean; value: string };
  msClientId?: { encrypted: boolean; value: string };
  auth?: { encrypted: boolean; value: string };
}

export function defaultDataDir(): string {
  const custom = process.env.STARTRAIL_DATA_DIR?.trim();
  if (custom && path.isAbsolute(custom)) return path.resolve(custom);
  return path.join(app.getPath('userData'), 'startrail-data');
}

const DEFAULT_SETTINGS: Settings = {
  theme: 'dark',
  dataDir: '',
  downloadConcurrency: 4,
  maxRetries: 3,
  javaPath: '',
  memoryMb: 2048,
  closeOnLaunch: false,
  closeAfterGameExit: false,
  microsoftClientId: PLACEHOLDER_MS_CLIENT_ID,
  demoMode: false,
  cfKeyStored: false,
  cfKeyEncrypted: false,
};

const ESCAPE_MESSAGE = '目录包含指向允许范围之外的符号链接，已中止操作';

/**
 * Verify every existing path component from a trusted root to target is a real
 * directory (no symlinks or junctions), and that the deepest existing real path
 * stays inside the root. Target itself may not exist yet so callers can safely
 * validate ancestors before creating directories.
 */
export function assertRealWithin(root: string, target: string): void {
  const absRoot = path.resolve(root);
  const absTarget = path.resolve(target);
  const rel = path.relative(absRoot, absTarget);
  if (rel.startsWith('..') || path.isAbsolute(rel)) throw new Error(ESCAPE_MESSAGE);
  if (!pathExists(absRoot)) throw new Error('可信根目录不存在，已中止操作');
  const rootStat = fs.lstatSync(absRoot);
  if (rootStat.isSymbolicLink()) throw new Error(ESCAPE_MESSAGE);
  if (!rootStat.isDirectory()) throw new Error('可信根目录不是普通目录，已中止操作');
  const realRoot = fs.realpathSync(absRoot);
  let current = realRoot;
  const segments = rel ? rel.split(path.sep).filter(Boolean) : [];
  for (let i = 0; i < segments.length; i++) {
    const next = path.join(current, segments[i]);
    let st: fs.Stats;
    try {
      st = fs.lstatSync(next);
    } catch (err: unknown) {
      if ((err as NodeJS.ErrnoException)?.code === 'ENOENT') break;
      throw err;
    }
    if (st.isSymbolicLink()) throw new Error(ESCAPE_MESSAGE);
    if (i < segments.length - 1 && !st.isDirectory()) throw new Error('路径组件不是普通目录，已中止操作');
    current = next;
  }
  const realRel = path.relative(realRoot, fs.realpathSync(current));
  if (realRel.startsWith('..') || path.isAbsolute(realRel)) throw new Error(ESCAPE_MESSAGE);
}

export function pathExists(target: string): boolean {
  try {
    fs.lstatSync(target);
    return true;
  } catch {
    return false;
  }
}

/** Require an existing plain directory (never a symlink or file) inside a trusted root. */
export function assertPlainDirectory(root: string, target: string): void {
  assertRealWithin(root, target);
  if (!pathExists(target)) throw new Error('目录不存在');
  const st = fs.lstatSync(target);
  if (st.isSymbolicLink() || !st.isDirectory()) throw new Error('目录不是普通目录，已拒绝操作');
}

/** Require an existing plain file (never a symlink or directory) inside a trusted root. */
export function assertPlainFile(root: string, target: string): void {
  assertRealWithin(root, target);
  if (!pathExists(target)) throw new Error('文件不存在');
  const st = fs.lstatSync(target);
  if (st.isSymbolicLink() || !st.isFile()) throw new Error('文件不是普通文件，已拒绝操作');
}

interface CopyStats {
  files: number;
  bytes: number;
  skippedSymlinks: number;
}

/**
 * Inspect a child with lstat before resolveWithin. resolveWithin now rejects any
 * symlink below its root, so read-only walks must detect and skip links on their
 * own while still validating every non-link child through resolveWithin.
 * Returns null for symlinks so the caller can skip them without dereferencing.
 */
function lstatSafeChild(parent: string, name: string): { path: string; stat: fs.Stats } | null {
  const raw = path.join(parent, name);
  const lst = fs.lstatSync(raw);
  if (lst.isSymbolicLink()) return null;
  return { path: resolveWithin(parent, name), stat: lst };
}

/** Copy a confined instance game directory without following symlinks or overwriting existing files. */
export function copyConfinedDirectory(
  src: string,
  dst: string,
  srcRoot = path.dirname(src),
  dstRoot = path.dirname(dst),
): CopyStats {
  const stats: CopyStats = { files: 0, bytes: 0, skippedSymlinks: 0 };
  assertPlainDirectory(srcRoot, src);
  // Validate all existing ancestors before mkdir so no directory is ever created through a link.
  assertRealWithin(dstRoot, dst);
  ensureDir(dst);
  assertPlainDirectory(dstRoot, dst);

  const walk = (currentSrc: string, currentDst: string, depth: number): void => {
    if (depth > MAX_SCAN_DEPTH) throw new Error('实例目录层级过深，已中止复制');
    for (const entry of fs.readdirSync(currentSrc, { withFileTypes: true })) {
      const child = lstatSafeChild(currentSrc, entry.name);
      if (!child) {
        stats.skippedSymlinks++;
        continue;
      }
      const from = child.path;
      const to = resolveWithin(currentDst, entry.name);
      const st = child.stat;
      if (st.isDirectory()) {
        assertRealWithin(dstRoot, to);
        ensureDir(to);
        assertPlainDirectory(dstRoot, to);
        walk(from, to, depth + 1);
      } else if (st.isFile()) {
        if (stats.files >= MAX_CLONE_FILES) throw new Error(`文件数超过上限（${MAX_CLONE_FILES}），已中止复制`);
        if (st.size > MAX_CLONE_FILE_BYTES) {
          throw new Error(`单个文件超过 ${Math.round(MAX_CLONE_FILE_BYTES / 1024 / 1024)} MB，已中止复制`);
        }
        if (stats.bytes + st.size > MAX_CLONE_TOTAL_BYTES) {
          throw new Error(`实例数据总量超过 ${Math.round(MAX_CLONE_TOTAL_BYTES / 1024 / 1024 / 1024)} GB，已中止复制`);
        }
        if (pathExists(to)) throw new Error(`目标文件已存在：${entry.name}`);
        fs.copyFileSync(from, to, fs.constants.COPYFILE_EXCL);
        stats.files++;
        stats.bytes += st.size;
      }
      // Skip sockets, FIFOs, and other special files.
    }
  };
  walk(src, dst, 0);
  return stats;
}

export function summarizeConfinedDirectory(dir: string, root = path.dirname(dir)): InstanceDirSummary {
  const empty: InstanceDirSummary = { exists: false, fileCount: 0, totalBytes: 0, modCount: 0, hasSaves: false, truncated: false };
  if (!pathExists(dir)) {
    assertRealWithin(root, dir);
    return empty;
  }
  const st = fs.lstatSync(dir);
  if (st.isSymbolicLink() || !st.isDirectory()) {
    throw new Error('游戏目录不是普通目录，已拒绝读取');
  }
  assertPlainDirectory(root, dir);
  const summary: InstanceDirSummary = { ...empty, exists: true };
  let seen = 0;

  const walk = (current: string, base: string, depth: number): void => {
    if (depth > MAX_SCAN_DEPTH) { summary.truncated = true; return; }
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (++seen > MAX_SCAN_ENTRIES) { summary.truncated = true; return; }
      const child = lstatSafeChild(current, entry.name);
      if (!child) continue;
      const full = child.path;
      const rel = path.relative(base, full).replace(/\\/g, '/');
      const lst = child.stat;
      if (lst.isDirectory()) {
        walk(full, base, depth + 1);
        if (summary.truncated) return;
      } else if (lst.isFile()) {
        summary.fileCount++;
        summary.totalBytes += lst.size;
        if (rel.startsWith('mods/') && /\.(jar|zip)(\.disabled)?$/i.test(entry.name)) summary.modCount++;
        if (rel === 'saves' || rel.startsWith('saves/')) summary.hasSaves = true;
      }
    }
  };
  walk(dir, dir, 0);
  return summary;
}

export class Store {
  readonly dataDir: string;
  readonly roots: DataRoots;
  private settings: Settings;
  private secrets: SecretsFile = {};

  constructor(dataDir?: string) {
    this.dataDir = dataDir ? path.resolve(dataDir) : defaultDataDir();
    this.roots = initRoots(this.dataDir);
    this.settings = { ...DEFAULT_SETTINGS, dataDir: this.dataDir };
    this.load();
  }

  private settingsPath(): string {
    return path.join(this.roots.data, 'settings.json');
  }
  private secretsPath(): string {
    return path.join(this.roots.data, 'secrets.json');
  }
  private instancesPath(): string {
    return path.join(this.roots.data, 'instances.json');
  }
  private versionsPath(): string {
    return path.join(this.roots.data, 'installed-versions.json');
  }

  private load(): void {
    try {
      if (fs.existsSync(this.settingsPath())) {
        const parsed = JSON.parse(fs.readFileSync(this.settingsPath(), 'utf8')) as Partial<Settings>;
        const { cfKeyStored, cfKeyEncrypted, dataDir: _ignored, ...rest } = parsed;
        this.settings = { ...this.settings, ...rest, dataDir: this.dataDir };
      }
    } catch {
      // Keep defaults on corrupt settings.
    }
    try {
      if (fs.existsSync(this.secretsPath())) {
        this.secrets = JSON.parse(fs.readFileSync(this.secretsPath(), 'utf8')) as SecretsFile;
      }
    } catch {
      this.secrets = {};
    }
    this.settings.cfKeyStored = this.getCFKey() !== null;
    this.settings.cfKeyEncrypted = this.secrets.cfApiKey?.encrypted ?? false;
  }

  private writeJsonAtomic(file: string, data: unknown): void {
    ensureDir(path.dirname(file));
    const tmp = `${file}.tmp-${process.pid}`;
    fs.writeFileSync(tmp, JSON.stringify(data, null, 2), { mode: 0o600 });
    fs.renameSync(tmp, file);
  }

  getSettings(): Settings {
    return { ...this.settings };
  }

  updateSettings(patch: Partial<Settings>): Settings {
    const allowed: (keyof Settings)[] = [
      'theme', 'downloadConcurrency', 'maxRetries', 'javaPath', 'memoryMb',
      'closeOnLaunch', 'closeAfterGameExit', 'microsoftClientId', 'demoMode',
    ];
    for (const key of allowed) {
      if (patch[key] !== undefined) {
        (this.settings as unknown as Record<string, unknown>)[key] = patch[key];
      }
    }
    this.writeJsonAtomic(this.settingsPath(), this.settings);
    return this.getSettings();
  }

  private seal(value: string): { encrypted: boolean; value: string } {
    if (safeStorage.isEncryptionAvailable()) {
      return { encrypted: true, value: safeStorage.encryptString(value).toString('base64') };
    }
    return { encrypted: false, value };
  }

  private unseal(entry?: { encrypted: boolean; value: string }): string | null {
    if (!entry?.value) return null;
    try {
      if (entry.encrypted) {
        if (!safeStorage.isEncryptionAvailable()) return null;
        return safeStorage.decryptString(Buffer.from(entry.value, 'base64'));
      }
      return entry.value;
    } catch {
      return null;
    }
  }

  private saveSecrets(): void {
    this.writeJsonAtomic(this.secretsPath(), this.secrets);
    try {
      fs.chmodSync(this.secretsPath(), 0o600);
    } catch {
      // Windows ignores POSIX mode; safeStorage DPAPI still protects values when available.
    }
  }

  getCFKey(): string | null {
    const stored = this.unseal(this.secrets.cfApiKey);
    if (stored && stored.trim() !== PLACEHOLDER_CF_KEY) return stored.trim();
    const env = process.env.CURSEFORGE_API_KEY?.trim();
    if (env && env !== PLACEHOLDER_CF_KEY) return env;
    return null;
  }

  getCFKeyStatus(): CFKeyStatus {
    const stored = this.unseal(this.secrets.cfApiKey);
    const env = process.env.CURSEFORGE_API_KEY?.trim();
    const isPlaceholder =
      (stored === PLACEHOLDER_CF_KEY) ||
      (env === PLACEHOLDER_CF_KEY) ||
      (!!stored && stored.includes('YOUR_'));
    const configured = this.getCFKey() !== null;
    return {
      configured,
      isPlaceholder,
      encrypted: this.secrets.cfApiKey?.encrypted ?? false,
      source: configured ? (stored && stored !== PLACEHOLDER_CF_KEY ? 'stored' : 'env') : 'none',
    };
  }

  setCFKey(apiKey: string): CFKeyStatus {
    if (!apiKey || apiKey === PLACEHOLDER_CF_KEY || apiKey.includes('YOUR_')) {
      throw new Error('拒绝保存占位符密钥；请在设置中填写真实 CurseForge API key');
    }
    this.secrets.cfApiKey = this.seal(apiKey);
    this.saveSecrets();
    this.settings.cfKeyStored = true;
    this.settings.cfKeyEncrypted = this.secrets.cfApiKey.encrypted;
    this.writeJsonAtomic(this.settingsPath(), this.settings);
    return this.getCFKeyStatus();
  }

  clearCFKey(): CFKeyStatus {
    delete this.secrets.cfApiKey;
    this.saveSecrets();
    this.settings.cfKeyStored = false;
    this.settings.cfKeyEncrypted = false;
    this.writeJsonAtomic(this.settingsPath(), this.settings);
    return this.getCFKeyStatus();
  }

  getMicrosoftClientId(): string | null {
    const configured = this.settings.microsoftClientId?.trim();
    if (configured && configured !== PLACEHOLDER_MS_CLIENT_ID && !configured.includes('YOUR_')) {
      return configured;
    }
    const env = process.env.MICROSOFT_CLIENT_ID?.trim();
    if (env && env !== PLACEHOLDER_MS_CLIENT_ID && !env.includes('YOUR_')) return env;
    return null;
  }

  getAuth(): StoredAuth | null {
    const raw = this.unseal(this.secrets.auth);
    if (!raw) return null;
    try {
      return JSON.parse(raw) as StoredAuth;
    } catch {
      return null;
    }
  }

  setAuth(auth: StoredAuth): void {
    this.secrets.auth = this.seal(JSON.stringify(auth));
    this.saveSecrets();
  }

  clearAuth(): void {
    delete this.secrets.auth;
    this.saveSecrets();
  }

  getAuthStatus(): AuthStatus {
    const clientIdConfigured = this.getMicrosoftClientId() !== null;
    const auth = this.getAuth();
    if (!auth) {
      return {
        signedIn: false,
        clientIdConfigured,
        message: clientIdConfigured
          ? '尚未登录。请使用合法的微软设备码流程登录已拥有 Minecraft 的账号。'
          : '未配置 Microsoft Client ID。请先在 Azure 注册应用并填写占位符，登录功能不会在未配置时发起请求。',
      };
    }
    const expired = new Date(auth.expiresAt).getTime() <= Date.now() + 60_000;
    if (expired && !auth.refreshToken) {
      return { signedIn: false, clientIdConfigured, message: '登录已过期，请重新登录。' };
    }
    return {
      signedIn: true,
      username: auth.username,
      uuid: auth.uuid,
      expiresAt: auth.expiresAt,
      clientIdConfigured,
      message: '已通过微软账号验证（正版账号）',
    };
  }

  getInstances(): Instance[] {
    try {
      const raw = JSON.parse(fs.readFileSync(this.instancesPath(), 'utf8'));
      return Array.isArray(raw) ? (raw as Instance[]) : [];
    } catch {
      return [];
    }
  }

  saveInstances(list: Instance[]): void {
    this.writeJsonAtomic(this.instancesPath(), list);
  }

  /** Clone an instance with a fresh ID; game files are only copied within roots.instances. */
  cloneInstance(source: Instance, name: string, copyGameFiles: boolean): Instance {
    const srcRoot = resolveWithin(this.roots.instances, source.id);
    const srcGame = resolveWithin(srcRoot, 'game');
    // Validate the full source chain before deciding whether game data exists.
    assertRealWithin(this.roots.instances, srcGame);

    const existingIds = new Set(this.getInstances().map((i) => i.id));
    let newId = '';
    let dstRoot = '';
    for (let attempt = 0; attempt < 8; attempt++) {
      const candidate = `i_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 9)}`;
      const candidateDir = resolveWithin(this.roots.instances, candidate);
      assertRealWithin(this.roots.instances, candidateDir);
      if (!pathExists(candidateDir) && !existingIds.has(candidate)) {
        newId = candidate;
        dstRoot = candidateDir;
        break;
      }
    }
    if (!newId) throw new Error('无法分配新实例目录，请重试');

    const now = new Date().toISOString();
    const inst: Instance = {
      ...source,
      id: newId,
      name,
      createdAt: now,
      updatedAt: now,
      lastPlayed: undefined,
    };
    const shouldCopyFiles = copyGameFiles && source.gameDirMode === 'isolated';
    // Validate existing ancestors of both destination branches before creating anything.
    const gameMods = resolveWithin(dstRoot, 'game', 'mods');
    assertRealWithin(this.roots.instances, gameMods);
    assertRealWithin(this.roots.instances, resolveWithin(dstRoot, 'game'));
    ensureDir(dstRoot);
    assertPlainDirectory(this.roots.instances, dstRoot);
    try {
      if (shouldCopyFiles && pathExists(srcGame)) {
        copyConfinedDirectory(srcGame, resolveWithin(dstRoot, 'game'), this.roots.instances, this.roots.instances);
      } else {
        assertRealWithin(this.roots.instances, gameMods);
        ensureDir(gameMods);
        assertPlainDirectory(this.roots.instances, gameMods);
      }
      const list = this.getInstances();
      if (list.some((i) => i.id === newId)) throw new Error('实例 ID 冲突，请重试');
      list.push(inst);
      this.saveInstances(list);
      return inst;
    } catch (err) {
      // Only remove the directory we just created, after confirming it is a plain dir.
      try {
        assertPlainDirectory(this.roots.instances, dstRoot);
        fs.rmSync(dstRoot, { recursive: true, force: true });
      } catch { /* cleanup best effort */ }
      throw err;
    }
  }

  getInstanceDirSummary(inst: Instance): InstanceDirSummary {
    if (inst.gameDirMode !== 'isolated') {
      return { exists: false, fileCount: 0, totalBytes: 0, modCount: 0, hasSaves: false, truncated: false };
    }
    return summarizeConfinedDirectory(resolveWithin(this.roots.instances, inst.id, 'game'), this.roots.instances);
  }

  getInstalledVersions(): InstalledVersion[] {
    try {
      const raw = JSON.parse(fs.readFileSync(this.versionsPath(), 'utf8'));
      return Array.isArray(raw) ? (raw as InstalledVersion[]) : [];
    } catch {
      return [];
    }
  }

  saveInstalledVersions(list: InstalledVersion[]): void {
    this.writeJsonAtomic(this.versionsPath(), list);
  }
}
