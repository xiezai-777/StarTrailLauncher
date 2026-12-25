import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { dialog, ipcMain, safeStorage, shell, type BrowserWindow, type OpenDialogOptions } from 'electron';
import yauzl, { type ZipFile } from 'yauzl';
import { z } from 'zod';
import {
  ACCENT_COLORS,
  LAUNCHER_VERSION,
  PLACEHOLDER_MS_CLIENT_ID,
} from '../shared/constants';
import {
  CFKeySchema,
  DownloadFileSchema,
  IpcChannels,
  InstanceCloneSchema,
  InstanceCreateSchema,
  InstanceIdSchema,
  InstanceUpdateSchema,
  InstallVersionSchema,
  JavaEnsureRuntimeSchema,
  MrpackImportSchema,
  SearchQuerySchema,
  SettingsPatchSchema,
  TaskIdSchema,
  VersionIdSchema,
} from '../shared/ipc';
import type { AuthStatus, Instance, InstalledVersion, JavaRuntimeResolution, LocalMod, MrpackPickSummary, TaskInfo } from '../shared/types';
import { CurseForgeClient, CFKeyRequiredError } from './cf/client';
import { isPlaceholderKey } from './cf/filters';
import { importModpackZip, ModpackManifestSchema } from './cf/import';
import { assertPlainDirectory, assertRealWithin, pathExists, type Store } from './config';
import type { Launcher } from './launcher';
import { LoaderDiscovery } from './mc/loaders';
import { cancelDeviceCode, refreshAuth, startDeviceCode, pollDeviceCode } from './mc/auth';
import { inspectJava } from './mc/java';
import { discoverManagedRuntimes, ensureWindowsRuntime } from './mc/runtime';
import { isWindowsX64Host, listJavaCandidates, selectJavaForVersion } from './mc/runtime-service';
import { fetchVersionManifest } from './mc/version';
import { installVersion, verifyVersionFiles } from './mc/install';
import { ModrinthClient } from './modrinth/client';
import { importMrpack, inspectMrpack, type MrpackInspection, type MrpackProgress } from './modrinth/import';
import { assertRelativeSafe, ensureDir, resolveWithin, sanitizeFileName } from './paths';
import type { TaskContext, TaskManager } from './tasks';

export interface IpcContext {
  store: Store;
  tasks: TaskManager;
  launcher: Launcher;
  cf: CurseForgeClient;
  modrinth: ModrinthClient;
  discovery: LoaderDiscovery;
  getWindow: () => BrowserWindow | null;
}

function openFileDialog(getWindow: () => BrowserWindow | null, options: OpenDialogOptions) {
  const win = getWindow();
  return win ? dialog.showOpenDialog(win, options) : dialog.showOpenDialog(options);
}

const MAX_MANIFEST_BYTES = 4 * 1024 * 1024;

/** Peek manifest.json with strict byte limits, always closing the ZIP and read stream. */
function peekModpackManifest(zipPath: string, signal?: AbortSignal): Promise<unknown> {
  return new Promise<unknown>((resolve, reject) => {
    let zip: ZipFile | null = null;
    let activeStream: { destroy?: () => void } | null = null;
    let settled = false;
    const fail = (err: unknown) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener('abort', onAbort);
      try { activeStream?.destroy?.(); } catch { /* ignore */ }
      try { zip?.close(); } catch { /* ignore */ }
      reject(err instanceof Error ? err : new Error(String(err)));
    };
    const succeed = (value: unknown) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener('abort', onAbort);
      try { activeStream?.destroy?.(); } catch { /* ignore */ }
      try { zip?.close(); } catch { /* ignore */ }
      resolve(value);
    };
    const onAbort = () => fail(new Error('已取消'));
    if (signal?.aborted) return fail(new Error('已取消'));
    signal?.addEventListener('abort', onAbort, { once: true });

    yauzl.open(zipPath, { lazyEntries: true, autoClose: true, validateEntrySizes: true }, (err, opened) => {
      if (err || !opened) return fail(err ?? new Error('无法打开 ZIP'));
      zip = opened;
      if (settled) { try { opened.close(); } catch { /* ignore */ } return; }
      zip.on('error', fail);
      zip.on('end', () => fail(new Error('整合包缺少 manifest.json')));
      zip.on('entry', (entry) => {
        if (settled) return;
        if (entry.fileName.replace(/\\/g, '/').toLowerCase() !== 'manifest.json') {
          zip?.readEntry();
          return;
        }
        if (entry.uncompressedSize > MAX_MANIFEST_BYTES) {
          return fail(new Error('manifest.json 过大'));
        }
        zip?.openReadStream(entry, (sErr, stream) => {
          if (settled) { try { stream?.destroy?.(); } catch { /* ignore */ } return; }
          if (sErr || !stream) return fail(sErr ?? new Error('无法读取 manifest.json'));
          activeStream = stream as unknown as { destroy?: () => void };
          const chunks: Buffer[] = [];
          let bytes = 0;
          stream.on('data', (c: Buffer) => {
            if (settled) return;
            bytes += c.length;
            if (bytes > MAX_MANIFEST_BYTES) {
              fail(new Error('manifest.json 过大'));
              return;
            }
            chunks.push(c);
          });
          stream.on('error', (e) => { if (!settled) fail(e); });
          stream.on('end', () => {
            if (settled) return;
            try { succeed(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
            catch { fail(new Error('manifest.json 不是有效 JSON')); }
          });
        });
      });
      zip.readEntry();
    });
  });
}

/** Replace runtime CF key material in error text; never log or return the key itself. */
function redactSecrets(text: string, store: Store): string {
  let safe = text;
  const runtimeKey = store.getCFKey();
  const envKey = process.env.CURSEFORGE_API_KEY?.trim();
  const secrets = [runtimeKey, envKey].filter(
    (s): s is string => !!s && s.length >= 8 && !isPlaceholderKey(s),
  );
  for (const secret of new Set(secrets)) safe = safe.split(secret).join('<REDACTED>');
  safe = safe.replace(/(x-api-key\s*[:=]\s*)[^\s,;"'`]+/gi, '$1<REDACTED>');
  safe = safe.replace(/([?&](?:api[_-]?key|key|token)=)[^&\s"'`]+/gi, '$1<REDACTED>');
  return safe.slice(0, 800);
}

/**
 * Require target to stay inside a trusted root with no symlinks along any
 * existing component. When kind is given and target exists, it must be a plain
 * directory or file (never a symlink, junction, or special file).
 */
function assertInside(root: string, target: string, kind: 'dir' | 'file' | 'any' = 'any'): void {
  assertRealWithin(root, target);
  if (!pathExists(target)) return;
  const st = fs.lstatSync(target);
  if (st.isSymbolicLink()) throw new Error('拒绝操作符号链接');
  if (kind === 'dir' && !st.isDirectory()) throw new Error('目标不是普通目录，已拒绝操作');
  if (kind === 'file' && !st.isFile()) throw new Error('目标不是普通文件，已拒绝操作');
}

/**
 * One-shot tokens bind a renderer import confirmation to a .mrpack path
 * inspected by this main process; the renderer never supplies a filesystem path.
 */
const mrpackSelections = new Map<string, { zipPath: string; inspection: MrpackInspection }>();
const MAX_MRPACK_SELECTIONS = 8;

function rememberMrpackSelection(zipPath: string, inspection: MrpackInspection): string {
  const token = crypto.randomBytes(16).toString('hex');
  if (mrpackSelections.size >= MAX_MRPACK_SELECTIONS) {
    const oldest = mrpackSelections.keys().next().value;
    if (oldest !== undefined) mrpackSelections.delete(oldest);
  }
  mrpackSelections.set(token, { zipPath, inspection });
  return token;
}

function instanceRoot(roots: Store['roots'], inst: Instance): string {
  return inst.gameDirMode === 'shared' ? roots.data : roots.instances;
}

/** Resolve the game mods directory for an instance (isolated or shared) with strict containment. */
function instanceModsDir(roots: Store['roots'], inst: Instance): string {
  const root = instanceRoot(roots, inst);
  const dir = inst.gameDirMode === 'shared'
    ? resolveWithin(roots.data, 'mods')
    : resolveWithin(roots.instances, inst.id, 'game', 'mods');
  assertInside(root, dir, 'dir');
  return dir;
}

/** Resolve a single mod filename strictly inside the instance mods directory. */
function resolveModFile(root: string, dir: string, rawName: string): string {
  const name = assertRelativeSafe(rawName);
  if (name.includes(path.sep) || rawName.replace(/\\/g, '/').includes('/')) {
    throw new Error('模组文件名不能包含路径分隔符');
  }
  const full = resolveWithin(dir, name);
  if (path.dirname(full) !== path.resolve(dir)) throw new Error('模组路径超出允许目录');
  assertInside(root, full, 'file');
  return full;
}

export function registerIpc(ctx: IpcContext): void {
  const { store, tasks, launcher, cf, modrinth, discovery, getWindow } = ctx;
  const roots = store.roots;

  const wrap = (handler: (...args: any[]) => unknown) => {
    return async (_event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => {
      try {
        return await handler(...args);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        if (err instanceof CFKeyRequiredError) throw new Error(message);
        throw new Error(redactSecrets(message, store));
      }
    };
  };

  /** Redact secrets from errors that would otherwise surface as task messages in the UI. */
  const safeRunner = (runner: (ctx: TaskContext) => Promise<void>) => async (ctx: TaskContext): Promise<void> => {
    try {
      await runner(ctx);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      throw new Error(redactSecrets(message, store));
    }
  };

  const addInstalled = (v: InstalledVersion) => {
    const list = store.getInstalledVersions().filter((x) => x.id !== v.id);
    list.push(v);
    store.saveInstalledVersions(list);
  };

  const findInstance = (id: string): Instance => {
    const inst = store.getInstances().find((i) => i.id === id);
    if (!inst) throw new Error(`实例不存在：${id}`);
    return inst;
  };
  const saveInstance = (inst: Instance) => {
    const list = store.getInstances();
    const idx = list.findIndex((i) => i.id === inst.id);
    if (idx >= 0) list[idx] = inst;
    else list.push(inst);
    store.saveInstances(list);
  };

  const redactAuthCheck = async (): Promise<{ username: string; uuid: string; accessToken: string; xuid?: string }> => {
    let auth = store.getAuth();
    const status = store.getAuthStatus();
    if (!status.signedIn) throw new Error(
      status.clientIdConfigured
        ? '未登录有效的微软正版账号，无法启动 Minecraft。请先在「账号」中完成合法的微软设备码登录。'
        : `未配置 Microsoft Client ID（当前为 ${PLACEHOLDER_MS_CLIENT_ID}），无法进行正版认证。请自行在 Azure 注册应用并填写；启动器不绕过微软认证或 Minecraft 所有权。`,
    );
    if (!auth) throw new Error('登录凭据缺失，请重新登录');
    if (new Date(auth.expiresAt).getTime() <= Date.now() + 60_000) {
      auth = await refreshAuth(store);
    }
    return {
      username: auth.username,
      uuid: auth.uuid,
      accessToken: auth.accessToken,
      xuid: auth.xuid,
    };
  };

  ipcMain.handle(IpcChannels.appGetInfo, wrap(() => ({
    version: LAUNCHER_VERSION,
    electron: process.versions.electron,
    platform: process.platform,
    architecture: process.arch,
    dataDir: roots.data,
    safeStorageAvailable: safeStorage.isEncryptionAvailable(),
  })));

  ipcMain.handle(IpcChannels.appGetSettings, wrap(() => store.getSettings()));
  ipcMain.handle(IpcChannels.appUpdateSettings, wrap((patch: unknown) => {
    const parsed = SettingsPatchSchema.parse(patch);
    const previousClientId = store.getSettings().microsoftClientId;
    const next = store.updateSettings(parsed);
    // A changed Client ID invalidates any in-flight device-code session so an
    // old poll can never exchange tokens under the new configuration.
    if (parsed.microsoftClientId !== undefined && next.microsoftClientId !== previousClientId) {
      cancelDeviceCode(store);
    }
    if (parsed.downloadConcurrency) tasks.setConcurrency(parsed.downloadConcurrency);
    return next;
  }));
  ipcMain.handle(IpcChannels.appGetDefaultDataDir, wrap(() => roots.data));
  ipcMain.handle(IpcChannels.appOpenDataDir, wrap(async () => {
    ensureDir(roots.data);
    const err = await shell.openPath(roots.data);
    if (err) throw new Error(`打开目录失败：${err}`);
    return true;
  }));
  ipcMain.handle(IpcChannels.appOpenInstanceDir, wrap(async (payload: unknown) => {
    const { id } = InstanceIdSchema.parse(payload);
    const inst = findInstance(id);
    const root = instanceRoot(roots, inst);
    const dir = inst.gameDirMode === 'shared'
      ? path.resolve(roots.data)
      : resolveWithin(roots.instances, id, 'game');
    // Validate all existing ancestors before mkdir; never create through a symlink.
    assertInside(root, dir, 'dir');
    ensureDir(dir);
    assertInside(root, dir, 'dir');
    const err = await shell.openPath(dir);
    if (err) throw new Error(`打开目录失败：${err}`);
    return true;
  }));
  ipcMain.handle('app:pickJava', wrap(async () => {
    const res = await openFileDialog(getWindow, {
      title: '选择 java.exe / java',
      properties: ['openFile'],
      filters: [{ name: 'Java 可执行文件', extensions: ['exe', ''] }],
    });
    if (res.canceled || !res.filePaths[0]) return null;
    const info = await inspectJava(res.filePaths[0], 'manual');
    if (!info) throw new Error('所选文件不是可用的 Java 运行时（无法执行 java -version）');
    return info;
  }));

  ipcMain.handle(IpcChannels.javaDetect, wrap(async () =>
    listJavaCandidates(roots, store.getSettings().javaPath)));

  ipcMain.handle(IpcChannels.javaManagedList, wrap(async () => {
    if (!isWindowsX64Host()) return [];
    return discoverManagedRuntimes(roots);
  }));

  // Resolutions of explicit java:ensureRuntime tasks, keyed by task ID.
  // Retried tasks run the same runner and store their own resolution.
  const javaTaskResults = new Map<string, { info: JavaRuntimeResolution | null }>();
  const rememberJavaResult = (taskId: string, holder: { info: JavaRuntimeResolution | null }) => {
    if (javaTaskResults.size >= 32) {
      const oldest = javaTaskResults.keys().next().value;
      if (oldest !== undefined) javaTaskResults.delete(oldest);
    }
    javaTaskResults.set(taskId, holder);
  };

  ipcMain.handle(IpcChannels.javaEnsureRuntime, wrap((payload: unknown) => {
    const req = JavaEnsureRuntimeSchema.parse(payload);
    if (!isWindowsX64Host()) {
      throw new Error(`自动安装 Java 运行时仅支持 Windows x64；当前为 ${process.platform}/${process.arch}，请手动安装并指定 Java 路径。`);
    }
    if (req.applyTo === 'instance') {
      if (!req.instanceId) throw new Error('将运行时应用到实例需要指定 instanceId');
      const inst = findInstance(req.instanceId);
      if (launcher.isRunning(inst.id)) throw new Error('实例正在运行，请先停止游戏后再安装运行时');
    }
    const holder: { info: JavaRuntimeResolution | null } = { info: null };
    const task = tasks.create('java', `安装托管 Java ${req.major} 运行时（Windows x64）`, safeRunner(async (ctx) => {
      ctx.message(`检查 Java ${req.major} 托管运行时…`);
      // Explicit opt-in only; never called during startup, detection or launch.
      const resolution = await ensureWindowsRuntime(roots, {
        major: req.major,
        allowNewerMajor: false,
      }, ctx);
      if (ctx.signal.aborted) throw new Error('已取消');
      const info: JavaRuntimeResolution = {
        java: resolution.java,
        javaPath: resolution.javaPath,
        major: resolution.major,
        version: resolution.version,
        imageType: resolution.imageType,
        reused: resolution.reused,
      };
      // Use the verified javaPath/JavaInfo returned by the runtime module directly.
      if (req.applyTo === 'settings') {
        store.updateSettings({ javaPath: resolution.javaPath });
      } else if (req.applyTo === 'instance' && req.instanceId) {
        const inst = findInstance(req.instanceId);
        saveInstance({ ...inst, javaPath: resolution.javaPath, updatedAt: new Date().toISOString() });
      }
      holder.info = info;
      ctx.message(`已${resolution.reused ? '复用' : '安装'} Java ${info.version}（${info.java.architecture}）：${resolution.javaPath}`);
      getWindow()?.webContents.send('event:toast', {
        level: 'success',
        text: `已${resolution.reused ? '复用' : '安装'} Java ${info.major}（${info.version}）`,
      });
    }), { target: `java-${req.major}-win-x64` });
    rememberJavaResult(task.id, holder);
    return task;
  }));

  ipcMain.handle(IpcChannels.javaRuntimeResult, wrap((payload: unknown) => {
    const { taskId } = z.object({ taskId: z.string().uuid() }).parse(payload);
    return javaTaskResults.get(taskId)?.info ?? null;
  }));

  ipcMain.handle(IpcChannels.manifestGet, wrap(async (payload: unknown) => {
    const force = z.object({ force: z.boolean().optional() }).parse(payload ?? {}).force ?? false;
    return fetchVersionManifest(force, path.join(roots.cache, 'version_manifest_v2.json'));
  }));
  ipcMain.handle(IpcChannels.versionsGetInstalled, wrap(() => store.getInstalledVersions()));
  ipcMain.handle(IpcChannels.versionsGetLoaders, wrap(async (payload: unknown) => {
    const { versionId } = VersionIdSchema.parse(payload);
    return discovery.list(versionId);
  }));
  ipcMain.handle(IpcChannels.versionsInstall, wrap((payload: unknown) => {
    const req = InstallVersionSchema.parse(payload);
    const deriveId = req.loader === 'fabric' && req.loaderVersion
      ? `fabric-${req.versionId}-${req.loaderVersion}`
      : req.deriveId;
    const title = req.loader === 'vanilla'
      ? `安装 Minecraft ${req.versionId}`
      : `安装 ${req.loader} ${req.loaderVersion ?? ''} (${req.versionId})`;
    return tasks.create('version', title, safeRunner(async (ctx) => {
      if (req.loader === 'fabric') {
        if (!req.loaderVersion) throw new Error('安装 Fabric 需要选择加载器版本');
        await discovery.installFabric(req.versionId, req.loaderVersion, ctx, store.getSettings().downloadConcurrency, addInstalled);
        return;
      }
      if (req.loader === 'forge' || req.loader === 'neoforge') {
        const loaders = await discovery.list(req.versionId);
        const pool = req.loader === 'forge' ? loaders.forge : loaders.neoforge;
        const option = pool.find((o) => o.version === req.loaderVersion);
        if (!option) throw new Error(`找不到 ${req.loader} ${req.loaderVersion} 对应的官方安装器`);
        const java = await pickJava(store, option.mcVersion);
        await discovery.installWithOfficialInstaller(option, java, ctx, (text, level) => {
          getWindow()?.webContents.send('event:logAppend', {
            id: -1,
            instanceId: req.versionId,
            timestamp: new Date().toISOString(),
            level: level ?? 'info',
            source: 'launcher',
            text,
          });
        }, () => scanLocalLoaderVersions(store));
        return;
      }
      await installVersion(roots, {
        versionId: req.versionId,
        loader: 'vanilla',
        deriveId,
      }, ctx, store.getSettings().downloadConcurrency, addInstalled);
    }), { target: deriveId ?? req.versionId });
  }));

  ipcMain.handle(IpcChannels.versionsDelete, wrap(async (payload: unknown) => {
    const { versionId } = VersionIdSchema.parse(payload);
    const used = store.getInstances().filter((i) => i.versionId === versionId);
    if (used.length) throw new Error(`版本 ${versionId} 正被实例「${used.map((i) => i.name).join('、')}」使用，无法删除`);
    const versionDir = resolveWithin(roots.versions, versionId);
    const nativesDir = resolveWithin(roots.natives, versionId);
    for (const [root, dir] of [[roots.versions, versionDir], [roots.natives, nativesDir]] as const) {
      assertInside(root, dir, 'dir');
      if (pathExists(dir)) {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
    store.saveInstalledVersions(store.getInstalledVersions().filter((v) => v.id !== versionId));
    return { ok: true };
  }));

  ipcMain.handle('versions:verify', wrap(async (payload: unknown) => {
    const { versionId } = VersionIdSchema.parse(payload);
    return verifyVersionFiles(roots, versionId);
  }));
  ipcMain.handle('versions:scanLocal', wrap(() => scanLocalLoaderVersions(store)));

  ipcMain.handle(IpcChannels.instancesList, wrap(() => store.getInstances()));
  ipcMain.handle(IpcChannels.instancesCreate, wrap((payload: unknown) => {
    const data = InstanceCreateSchema.parse(payload);
    const now = new Date().toISOString();
    const inst: Instance = {
      id: `i_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`,
      name: data.name,
      versionId: data.versionId,
      loader: data.loader,
      loaderVersion: data.loaderVersion,
      gameDirMode: data.gameDirMode,
      javaPath: data.javaPath || undefined,
      memoryMb: data.memoryMb,
      windowWidth: data.windowWidth,
      windowHeight: data.windowHeight,
      fullscreen: data.fullscreen,
      jvmArgs: data.jvmArgs,
      notes: data.notes,
      accent: data.accent ?? ACCENT_COLORS[store.getInstances().length % ACCENT_COLORS.length],
      createdAt: now,
      updatedAt: now,
      modpack: data.modpack,
    };
    const gameMods = resolveWithin(roots.instances, inst.id, 'game', 'mods');
    assertRealWithin(roots.instances, gameMods);
    ensureDir(gameMods);
    assertPlainDirectory(roots.instances, gameMods);
    saveInstance(inst);
    return inst;
  }));
  ipcMain.handle(IpcChannels.instancesUpdate, wrap((payload: unknown) => {
    const data = InstanceUpdateSchema.parse(payload);
    const { id, ...patch } = data;
    const inst = findInstance(id);
    const updated: Instance = {
      ...inst,
      ...patch,
      // Only normalize javaPath when the patch actually carries it; an omitted
      // key must preserve the stored value while '' clears it.
      ...('javaPath' in patch ? { javaPath: patch.javaPath || undefined } : {}),
      updatedAt: new Date().toISOString(),
    };
    saveInstance(updated);
    return updated;
  }));
  ipcMain.handle(IpcChannels.instancesClone, wrap((payload: unknown) => {
    const req = InstanceCloneSchema.parse(payload);
    const inst = findInstance(req.id);
    if (launcher.isRunning(req.id)) throw new Error('实例正在运行，请先停止游戏');
    if (req.copyGameFiles && inst.gameDirMode === 'shared') {
      throw new Error('共享目录实例不包含独立游戏数据；如需复制存档请手动复制共享 .minecraft 目录');
    }
    return store.cloneInstance(inst, req.name, req.copyGameFiles);
  }));
  ipcMain.handle(IpcChannels.instancesGetDirSummary, wrap((payload: unknown) => {
    const { id } = InstanceIdSchema.parse(payload);
    return store.getInstanceDirSummary(findInstance(id));
  }));
  ipcMain.handle(IpcChannels.instancesDelete, wrap(async (payload: unknown) => {
    const parsed = InstanceIdSchema.extend({
      confirm: z.literal(true, { error: '必须确认删除' }),
      removeFiles: z.boolean().default(true),
    }).parse(payload);
    const inst = findInstance(parsed.id);
    if (launcher.isRunning(inst.id)) throw new Error('实例正在运行，请先停止游戏');
    let removedFiles = false;
    if (parsed.removeFiles && inst.gameDirMode === 'isolated') {
      const dir = resolveWithin(roots.instances, inst.id);
      assertInside(roots.instances, dir, 'dir');
      if (pathExists(dir)) {
        fs.rmSync(dir, { recursive: true, force: true });
        removedFiles = true;
      }
    }
    store.saveInstances(store.getInstances().filter((i) => i.id !== inst.id));
    return { ok: true, removedFiles };
  }));
  ipcMain.handle(IpcChannels.instancesLaunch, wrap(async (payload: unknown) => {
    const { id } = InstanceIdSchema.parse(payload);
    const inst = findInstance(id);
    if (launcher.isRunning(id)) return { ok: false, reason: '该实例已在运行中' };
    const installed = store.getInstalledVersions();
    if (!installed.some((v) => v.id === inst.versionId)) {
      return { ok: false, reason: `版本 ${inst.versionId} 尚未安装。请先在「版本管理」中安装该版本。` };
    }
    const selection = await selectJavaForVersion(
      roots,
      inst.versionId,
      inst.javaPath || store.getSettings().javaPath,
    );
    if (!selection.java) {
      return { ok: false, reason: selection.reason ?? '未找到可用的 Java 运行时。' };
    }
    const chosen = selection.java;
    try {
      const auth = await redactAuthCheck();
      const result = launcher.launch({
        instance: inst,
        javaPath: chosen.path,
        auth,
        clientId: store.getMicrosoftClientId() ?? undefined,
      });
      saveInstance({ ...inst, lastPlayed: new Date().toISOString() });
      return { ok: true, pid: result.pid, warning: result.warnings.join('；') || undefined, commandPreview: result.commandPreview };
    } catch (err) {
      return { ok: false, reason: err instanceof Error ? err.message : String(err) };
    }
  }));
  ipcMain.handle(IpcChannels.instancesStop, wrap((payload: unknown) => {
    const { id } = InstanceIdSchema.parse(payload);
    return launcher.stop(id);
  }));
  ipcMain.handle(IpcChannels.instancesGetStatus, wrap(() => launcher.status()));

  ipcMain.handle(IpcChannels.logsGet, wrap((payload: unknown) => {
    const { instanceId, limit } = z.object({
      instanceId: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/).optional(),
      limit: z.number().int().min(1).max(2000).optional(),
    }).parse(payload ?? {});
    return launcher.getLogs(instanceId, limit);
  }));
  ipcMain.handle(IpcChannels.logsClear, wrap(() => {
    launcher.clearLogs();
    return true;
  }));

  ipcMain.handle(IpcChannels.tasksList, wrap(() => tasks.list()));
  ipcMain.handle(IpcChannels.tasksCancel, wrap((payload: unknown) => {
    const { id } = TaskIdSchema.parse(payload);
    return tasks.cancel(id);
  }));
  ipcMain.handle(IpcChannels.tasksRetry, wrap((payload: unknown) => {
    const { id } = TaskIdSchema.parse(payload);
    return tasks.retry(id);
  }));
  ipcMain.handle(IpcChannels.tasksClearFinished, wrap(() => {
    tasks.clearFinished();
    return true;
  }));

  ipcMain.handle(IpcChannels.authGetStatus, wrap((): AuthStatus => store.getAuthStatus()));
  ipcMain.handle(IpcChannels.authStartDevice, wrap(async () => {
    // Keep the existing account until the new device-code flow fully succeeds;
    // startDeviceCode invalidates any older pending session by itself.
    return startDeviceCode(store);
  }));
  ipcMain.handle(IpcChannels.authPollDevice, wrap(async () => {
    // Persist inside pollDeviceCode's final active-session boundary so a
    // concurrent logout or Client ID change cannot let a stale poll write back.
    await pollDeviceCode(store, undefined, (verified) => store.setAuth(verified));
    return store.getAuthStatus();
  }));
  ipcMain.handle(IpcChannels.authLogout, wrap(() => {
    cancelDeviceCode(store);
    store.clearAuth();
    return store.getAuthStatus();
  }));

  ipcMain.handle(IpcChannels.cfGetKeyStatus, wrap(() => store.getCFKeyStatus()));
  ipcMain.handle(IpcChannels.cfSetKey, wrap((payload: unknown) => {
    const { apiKey } = CFKeySchema.parse(payload);
    return store.setCFKey(apiKey);
  }));
  ipcMain.handle(IpcChannels.cfClearKey, wrap(() => store.clearCFKey()));
  ipcMain.handle(IpcChannels.cfGetCategories, wrap(() => cf.getCategories()));
  ipcMain.handle(IpcChannels.cfGetGameVersions, wrap(() => cf.getGameVersions()));
  ipcMain.handle(IpcChannels.cfSearch, wrap(async (payload: unknown) => {
    const query = SearchQuerySchema.parse(payload);
    if (query.source === 'curseforge') return cf.search(query);
    return modrinth.search(query);
  }));
  ipcMain.handle(IpcChannels.cfGetFiles, wrap((payload: unknown) => {
    const p = z.object({
      modId: z.number().int().positive(),
      gameVersion: z.string().max(64).optional(),
      loader: z.enum(['vanilla', 'fabric', 'forge', 'neoforge']).optional(),
      page: z.number().int().min(0).max(1000).default(0),
      pageSize: z.number().int().min(1).max(50).default(20),
    }).parse(payload);
    return cf.getFiles(p.modId, p);
  }));
  ipcMain.handle(IpcChannels.cfGetFile, wrap((payload: unknown) => {
    const { fileId } = z.object({ fileId: z.number().int().positive() }).parse(payload);
    return cf.getFile(fileId);
  }));
  ipcMain.handle(IpcChannels.cfGetModsByIds, wrap((payload: unknown) => {
    const { modIds } = z.object({ modIds: z.array(z.number().int().positive()).max(50) }).parse(payload);
    return cf.getModsByIds(modIds);
  }));
  ipcMain.handle(IpcChannels.modrinthGetVersions, wrap((payload: unknown) => {
    const p = z.object({
      projectId: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
      gameVersion: z.string().max(64).optional(),
      loader: z.string().max(32).optional(),
    }).parse(payload);
    return modrinth.getVersions(p.projectId, p);
  }));

  ipcMain.handle(IpcChannels.downloadFile, wrap((payload: unknown) => {
    const req = DownloadFileSchema.parse(payload);
    const fileName = sanitizeFileName(req.fileName);
    // Mirror CurseForgeClient.resolveTargetDir so both download sources share
    // the same strict ancestor validation before any file is created.
    const instanceId = req.instanceId;
    const forInstance = !!instanceId && ['mods', 'resourcepacks', 'shaderpacks'].includes(req.targetDir);
    const destRoot = forInstance ? roots.instances : roots.downloads;
    const destDir = forInstance
      ? resolveWithin(roots.instances, instanceId!, 'game', req.targetDir)
      : resolveWithin(roots.downloads, req.targetDir);
    const dest = resolveWithin(destDir, fileName);
    assertInside(destRoot, path.dirname(dest), 'dir');
    assertInside(destRoot, dest, 'file');

    if (req.source === 'curseforge') {
      if (!req.fileId) throw new Error('CurseForge 下载需要 fileId');
      return cf.downloadTo(tasks, roots, {
        fileId: req.fileId,
        fileName,
        expectedSha1: req.sha1,
        expectedSize: req.size,
        targetDir: req.targetDir,
        instanceId: req.instanceId,
      });
    }
    if (!req.url) throw new Error('Modrinth 下载需要文件地址');
    let parsed: URL;
    try {
      parsed = new URL(req.url);
    } catch {
      throw new Error('下载地址无效');
    }
    if (parsed.protocol !== 'https:' || parsed.hostname !== 'cdn.modrinth.com') {
      throw new Error('只允许从官方 cdn.modrinth.com 下载文件');
    }
    return tasks.create('mod', `下载 ${fileName}`, safeRunner(async (ctx) => {
      const { downloadFile } = await import('./http');
      await downloadFile({
        url: req.url!,
        dest,
        expectedSha1: req.sha1,
        expectedSize: req.size,
        signal: ctx.signal,
        retries: 2,
        context: `下载 ${fileName}`,
        onProgress: (done, total) => ctx.progress(done, total, `下载 ${fileName}`),
      });
    }), { target: req.fileName });
  }));

  ipcMain.handle(IpcChannels.modsList, wrap(async (payload: unknown) => {
    const { instanceId } = z.object({
      instanceId: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/),
    }).parse(payload);
    const inst = findInstance(instanceId);
    const root = instanceRoot(roots, inst);
    const dir = instanceModsDir(roots, inst);
    if (!pathExists(dir)) return [] as LocalMod[];
    const out: LocalMod[] = [];
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (!entry.isFile()) continue;
      const isDisabled = entry.name.toLowerCase().endsWith('.disabled');
      if (!/\.(jar|zip)(\.disabled)?$/i.test(entry.name)) continue;
      const full = resolveModFile(root, dir, entry.name);
      const stat = fs.lstatSync(full);
      out.push({
        fileName: entry.name,
        size: stat.size,
        enabled: !isDisabled,
        title: entry.name.replace(/(\.disabled)$/i, '').replace(/\.(jar|zip)$/i, ''),
      });
    }
    return out.sort((a, b) => a.fileName.localeCompare(b.fileName));
  }));
  ipcMain.handle(IpcChannels.modsToggle, wrap((payload: unknown) => {
    const p = InstanceIdSchema.extend({
      fileName: z.string().min(1).max(255),
      enabled: z.boolean(),
    }).parse(payload);
    const inst = findInstance(p.id);
    if (launcher.isRunning(p.id)) throw new Error('实例正在运行，请先停止游戏');
    const root = instanceRoot(roots, inst);
    const dir = instanceModsDir(roots, inst);
    const current = p.fileName;
    if (!/\.(jar|zip)(\.disabled)?$/i.test(current)) throw new Error('仅支持启用/禁用 .jar 或 .zip 模组');
    const src = resolveModFile(root, dir, current);
    if (!pathExists(src)) throw new Error('文件不存在');
    const dstName = p.enabled
      ? current.replace(/\.disabled$/i, '')
      : (current.toLowerCase().endsWith('.disabled') ? current : `${current}.disabled`);
    const dst = resolveModFile(root, dir, dstName);
    if (src !== dst) {
      if (pathExists(dst)) throw new Error('目标文件名已存在，请先处理冲突');
      fs.renameSync(src, dst);
    }
    return true;
  }));
  ipcMain.handle(IpcChannels.modsDelete, wrap((payload: unknown) => {
    const p = InstanceIdSchema.extend({
      fileName: z.string().min(1).max(255),
      confirm: z.literal(true),
    }).parse(payload);
    const inst = findInstance(p.id);
    if (launcher.isRunning(p.id)) throw new Error('实例正在运行，请先停止游戏');
    const root = instanceRoot(roots, inst);
    const dir = instanceModsDir(roots, inst);
    const file = resolveModFile(root, dir, p.fileName);
    if (!pathExists(file)) throw new Error('文件不存在');
    if (!/\.(jar|zip)(\.disabled)?$/i.test(p.fileName)) throw new Error('仅允许删除实例模组文件（.jar / .zip）');
    fs.unlinkSync(file);
    return true;
  }));

  // Modpack ZIP import with zip-slip protection and override extraction.
  ipcMain.handle('modpack:pickImport', wrap(async () => {
    const res = await openFileDialog(getWindow, {
      title: '选择 CurseForge 整合包 ZIP',
      properties: ['openFile'],
      filters: [{ name: '整合包 ZIP', extensions: ['zip'] }],
    });
    if (res.canceled || !res.filePaths[0]) return null;
    const zipPath = res.filePaths[0];
    if (!zipPath.toLowerCase().endsWith('.zip')) throw new Error('仅支持 .zip 整合包');
    return tasks.create('modpack', `导入整合包 ${path.basename(zipPath)}`, safeRunner(async (ctx) => {
      // Peek manifest without extracting anything.
      const manifest = await peekModpackManifest(zipPath, ctx.signal);
      if (ctx.signal.aborted) throw new Error('已取消');
      const parsed = ModpackManifestSchema.parse(manifest);
      const primary = parsed.minecraft.modLoaders.find((m) => m.primary) ?? parsed.minecraft.modLoaders[0];
      const now = new Date().toISOString();
      const inst: Instance = {
        id: `i_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`,
        name: `${parsed.name} ${parsed.version}`.slice(0, 64),
        versionId: parsed.minecraft.version,
        loader: primary.id.startsWith('fabric-') ? 'fabric'
          : primary.id.startsWith('neoforge-') ? 'neoforge'
          : primary.id.startsWith('forge-') ? 'forge' : 'vanilla',
        loaderVersion: primary.id.replace(/^(fabric|neoforge|forge)-/, ''),
        gameDirMode: 'isolated',
        memoryMb: store.getSettings().memoryMb,
        windowWidth: 1280,
        windowHeight: 720,
        fullscreen: false,
        jvmArgs: '',
        accent: ACCENT_COLORS[store.getInstances().length % ACCENT_COLORS.length],
        createdAt: now,
        updatedAt: now,
        notes: `导入自 ${path.basename(zipPath)}，作者：${parsed.author ?? '未知'}`,
        modpack: {
          name: parsed.name,
          version: parsed.version,
          requiredFiles: parsed.files,
        },
      };
      const instRoot = resolveWithin(roots.instances, inst.id);
      const gameDir = resolveWithin(instRoot, 'game');
      assertRealWithin(roots.instances, instRoot);
      if (pathExists(instRoot) || store.getInstances().some((i) => i.id === inst.id)) {
        throw new Error('新实例目录已存在，请重试');
      }
      ensureDir(gameDir);
      assertPlainDirectory(roots.instances, instRoot);
      try {
        if (ctx.signal.aborted) throw new Error('已取消');
        ctx.message('校验 ZIP 并解压 overrides…');
        const result = await importModpackZip(zipPath, gameDir);
        if (ctx.signal.aborted) throw new Error('已取消');
        saveInstance(inst);
        ctx.message(`已导入「${inst.name}」，解压 ${result.extractedFiles} 个覆盖文件，待下载模组 ${parsed.files.length} 个`);
      } catch (err) {
        // Roll back only the freshly created instance directory; never touch
        // existing instances or shared data.
        try {
          assertPlainDirectory(roots.instances, instRoot);
          fs.rmSync(instRoot, { recursive: true, force: true });
        } catch { /* cleanup best effort */ }
        throw err;
      }
    }), { target: path.basename(zipPath) });
  }));

  ipcMain.handle('modpack:downloadMods', wrap((payload: unknown) => {
    const { id } = InstanceIdSchema.parse(payload);
    const inst = findInstance(id);
    if (!inst.modpack?.requiredFiles.length) throw new Error('该实例没有关联的 CurseForge 模组列表');
    if (launcher.isRunning(id)) throw new Error('实例正在运行，请先停止游戏');
    // Reject missing or placeholder keys before creating any tasks or requests.
    const key = store.getCFKey();
    if (!key || isPlaceholderKey(key)) throw new CFKeyRequiredError();
    const modsDir = resolveWithin(roots.instances, id, 'game', 'mods');
    const created: TaskInfo[] = [];
    for (const f of inst.modpack.requiredFiles) {
      const fileName = `project-${f.projectID}-file-${f.fileID}.jar`;
      assertInside(roots.instances, modsDir, 'dir');
      assertInside(roots.instances, resolveWithin(modsDir, fileName), 'file');
      created.push(cf.downloadTo(tasks, roots, {
        fileId: f.fileID,
        fileName,
        targetDir: 'mods',
        instanceId: id,
      }));
    }
    return created;
  }));

  // Modrinth .mrpack import: offline inspection -> explicit confirmation ->
  // staged download with progress/cancellation and full rollback.
  ipcMain.handle(IpcChannels.modrinthPickMrpack, wrap(async (): Promise<MrpackPickSummary | null> => {
    const res = await openFileDialog(getWindow, {
      title: '选择 Modrinth .mrpack 整合包',
      properties: ['openFile'],
      filters: [{ name: 'Modrinth 整合包', extensions: ['mrpack'] }],
    });
    if (res.canceled || !res.filePaths[0]) return null;
    const zipPath = res.filePaths[0];
    if (!zipPath.toLowerCase().endsWith('.mrpack')) throw new Error('仅支持 .mrpack 整合包');
    const inspection = await inspectMrpack(zipPath);
    const token = rememberMrpackSelection(zipPath, inspection);
    return {
      token,
      fileName: path.basename(zipPath),
      name: inspection.metadata.name,
      versionId: inspection.loader.gameVersion,
      summary: inspection.metadata.summary,
      loader: inspection.loader.loader,
      loaderVersion: inspection.loader.loaderVersion,
      requiredFiles: inspection.requiredFiles.length,
      requiredBytes: inspection.requiredFiles.reduce((sum, f) => sum + f.fileSize, 0),
      optionalFiles: inspection.optionalFiles.map((f) => ({ path: f.path, fileSize: f.fileSize })),
      skippedFiles: inspection.skippedFiles.length,
      warnings: inspection.warnings,
      overrides: inspection.overrides.effectiveFileCount,
      ignoredServerEntries: inspection.overrides.ignoredServerEntries,
    };
  }));

  ipcMain.handle(IpcChannels.modrinthImportMrpack, wrap((payload: unknown) => {
    const req = MrpackImportSchema.parse(payload);
    const selection = mrpackSelections.get(req.token);
    if (!selection) throw new Error('整合包选择已失效，请重新选择 .mrpack 文件');
    mrpackSelections.delete(req.token);
    const { zipPath, inspection } = selection;

    const now = new Date().toISOString();
    const inst: Instance = {
      id: `i_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`,
      name: (req.name ?? `${inspection.metadata.name} ${inspection.loader.gameVersion}`).slice(0, 64),
      versionId: inspection.loader.gameVersion,
      loader: inspection.loader.loader,
      loaderVersion: inspection.loader.loaderVersion || undefined,
      gameDirMode: 'isolated',
      memoryMb: store.getSettings().memoryMb,
      windowWidth: 1280,
      windowHeight: 720,
      fullscreen: false,
      jvmArgs: '',
      accent: ACCENT_COLORS[store.getInstances().length % ACCENT_COLORS.length],
      createdAt: now,
      updatedAt: now,
      notes: `导入自 ${path.basename(zipPath)}（Modrinth .mrpack）`,
      modpack: {
        source: 'modrinth',
        name: inspection.metadata.name,
        version: inspection.loader.gameVersion,
        requiredFiles: [],
        mrpack: {
          gameVersion: inspection.loader.gameVersion,
          loaderVersion: inspection.loader.loaderVersion || undefined,
          requiredFiles: inspection.requiredFiles.length,
          optionalInstalled: [],
          skippedFiles: inspection.skippedFiles.length,
          appliedOverrides: inspection.overrides.effectiveFileCount,
        },
      },
    };
    const instRoot = resolveWithin(roots.instances, inst.id);
    const gameDir = resolveWithin(instRoot, 'game');
    assertRealWithin(roots.instances, instRoot);
    if (pathExists(instRoot) || store.getInstances().some((i) => i.id === inst.id)) {
      throw new Error('新实例目录已存在，请重试');
    }
    ensureDir(instRoot);
    assertPlainDirectory(roots.instances, instRoot);

    return tasks.create('modpack', `导入 Modrinth 整合包 ${inspection.metadata.name}`, safeRunner(async (ctx) => {
      try {
        if (ctx.signal.aborted) throw new Error('已取消');
        ctx.message('预检并下载必需文件…');
        const result = await importMrpack(zipPath, {
          targetDir: gameDir,
          selectedOptionalPaths: req.selectedOptionalPaths,
          signal: ctx.signal,
          onProgress: (p: MrpackProgress) => {
            if (p.phase === 'download') {
              ctx.progress(p.done, p.total, `下载整合包文件 ${p.path ?? ''}`);
            } else if (p.phase === 'overrides') {
              ctx.message(`解压覆盖文件 ${p.done}/${p.total}${p.path ? `：${p.path}` : ''}`);
            } else {
              ctx.message('提交实例目录…');
            }
          },
        });
        if (ctx.signal.aborted) throw new Error('已取消');
        if (inst.modpack?.mrpack) inst.modpack.mrpack.optionalInstalled = result.optionalInstalled;
        saveInstance(inst);
        const installed = store.getInstalledVersions().some((v) => v.id === inst.versionId);
        ctx.message(installed
          ? `已导入「${inst.name}」，下载 ${result.installedFiles.length} 个文件、解压 ${result.appliedOverrides} 个覆盖文件`
          : `已导入「${inst.name}」，Minecraft ${inst.versionId}${inst.loader !== 'vanilla' ? ` / ${inst.loader}` : ''} 待安装`);
      } catch (err) {
        // Only remove the freshly created instance directory; importMrpack already
        // rolled back its isolated staging area without touching user data.
        try {
          assertPlainDirectory(roots.instances, instRoot);
          fs.rmSync(instRoot, { recursive: true, force: true });
        } catch { /* cleanup best effort */ }
        throw err;
      }
    }), { target: path.basename(zipPath) });
  }));
}

async function pickJava(store: Store, mcVersion: string): Promise<string> {
  const selection = await selectJavaForVersion(store.roots, mcVersion, store.getSettings().javaPath);
  if (!selection.java) {
    throw new Error(selection.reason ?? '未找到合适的 Java 运行时，无法执行 Forge/NeoForge 安装器');
  }
  return selection.java.path;
}

/** Scan versions directory for Forge/NeoForge versions installed manually or by official installers. */
export function scanLocalLoaderVersions(store: Store): InstalledVersion[] {
  const roots = store.roots;
  const existing = new Map(store.getInstalledVersions().map((v) => [v.id, v]));
  const versionsDir = roots.versions;
  if (!fs.existsSync(versionsDir)) return [...existing.values()];
  for (const entry of fs.readdirSync(versionsDir, { withFileTypes: true })) {
    if (!entry.isDirectory() || existing.has(entry.name)) continue;
    const jsonPath = resolveWithin(versionsDir, entry.name, `${entry.name}.json`);
    if (!fs.existsSync(jsonPath)) continue;
    try {
      const json = JSON.parse(fs.readFileSync(jsonPath, 'utf8')) as {
        id?: string; inheritsFrom?: string; mainClass?: string; type?: string;
      };
      const id = json.id ?? entry.name;
      const isForge = /forge/i.test(json.mainClass ?? '') || /-forge-/.test(id);
      const isNeoForge = /neoforge/i.test(json.mainClass ?? '') || /-neoforge-/.test(id);
      existing.set(id, {
        id,
        type: (json.type as InstalledVersion['type']) ?? 'release',
        loader: isNeoForge ? 'neoforge' : isForge ? 'forge' : 'vanilla',
        inheritsFrom: json.inheritsFrom,
        mainClass: json.mainClass,
        installedAt: new Date().toISOString(),
        source: isNeoForge ? 'neoforge' : isForge ? 'forge' : 'local',
      });
    } catch {
      // skip malformed version JSON
    }
  }
  const list = [...existing.values()];
  store.saveInstalledVersions(list);
  return list;
}
