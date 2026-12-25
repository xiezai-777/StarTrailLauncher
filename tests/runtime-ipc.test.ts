import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';
import type { JavaInfo } from '../src/shared/types';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  downloadCalls: [] as Array<{ url: string; dest: string; allowedHosts?: readonly string[] }>,
  metadataCalls: [] as string[],
  failDownload: false,
  hangDownload: false,
  zipByMajor: new Map<number, Buffer>(),
}));

vi.mock('electron', () => ({
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
  dialog: { showOpenDialog: async () => ({ canceled: true, filePaths: [] }) },
  shell: { openPath: async () => '' },
  safeStorage: { isEncryptionAvailable: () => false },
  app: { getPath: () => process.cwd() },
}));

// Offline HTTP boundary: exact official metadata + tiny synthetic Temurin ZIP fixtures.
vi.mock('axios', async () => {
  const actual = await vi.importActual<typeof import('axios')>('axios');
  const request = vi.fn(async (cfg: any) => {
    ipcState.metadataCalls.push(String(cfg.url));
    const match = String(cfg.url).match(/\/v3\/assets\/latest\/(\d+)\/hotspot/);
    const major = Number(match?.[1]);
    const zip = ipcState.zipByMajor.get(major);
    if (!zip) return { status: 404, data: [], headers: {}, config: cfg };
    return { status: 200, data: officialAssetFixture(major, zip), headers: {}, config: cfg };
  });
  return { ...actual, request, default: { ...actual.default, request } };
});

vi.mock('../src/main/http', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/http')>();
  return {
    ...actual,
    downloadFile: vi.fn(async (req: any) => {
      ipcState.downloadCalls.push({ url: req.url, dest: req.dest, allowedHosts: req.allowedHosts });
      if (req.signal?.aborted) throw new Error('已取消');
      if (ipcState.failDownload) throw new Error('模拟下载失败');
      if (ipcState.hangDownload) {
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(resolve, 60_000);
          req.signal?.addEventListener('abort', () => { clearTimeout(timer); reject(new Error('已取消')); }, { once: true });
        });
      }
      const major = Number(String(req.url).match(/temurin(\d+)-binaries/)?.[1]);
      const zip = ipcState.zipByMajor.get(major);
      if (!zip) throw new Error(`unexpected download url: ${req.url}`);
      if (req.allowedHosts && !req.allowedHosts.includes(new URL(req.url).hostname)) {
        throw new Error('host not allowed');
      }
      fs.writeFileSync(req.dest, zip);
      req.onProgress?.(zip.length, zip.length);
    }),
  };
});

// Deterministic `java -version` inspector: no real java.exe is ever executed.
vi.mock('../src/main/mc/java', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/mc/java')>();
  const inspect = vi.fn(async (binPath: string, source: JavaInfo['source']): Promise<JavaInfo | null> => {
    const hit = binPath.match(/(?:java|jdk)-(\d+)/i);
    const major = hit ? Number(hit[1]) : 21;
    return {
      path: binPath,
      version: major === 8 ? '1.8.0_452' : `${major}.0.5`,
      major,
      architecture: 'x64',
      source,
      valid: true,
    };
  });
  return {
    ...actual,
    inspectJava: inspect,
    // detectJava calls inspectJava internally, so provide the same offline seam.
    detectJava: vi.fn(async (manualPath?: string): Promise<JavaInfo[]> => {
      if (!manualPath?.trim()) return [];
      const info = await inspect(manualPath.trim(), 'manual');
      return info ? [info] : [];
    }),
  };
});

function sha256(buf: Buffer): string {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

async function makeRuntimeZip(major: number): Promise<Buffer> {
  const zip = new yazl.ZipFile();
  const root = `jdk-${major}.0.5+11-jre/`;
  zip.addEmptyDirectory(root);
  zip.addBuffer(Buffer.from(`JAVA_VERSION="${major}.0.5"`), `${root}release`);
  zip.addEmptyDirectory(`${root}bin/`);
  zip.addBuffer(Buffer.from('MZ-synthetic-java-binary'), `${root}bin/java.exe`);
  zip.end();
  return new Promise<Buffer>((resolve, reject) => {
    const chunks: Buffer[] = [];
    zip.outputStream.on('data', (c: Buffer) => chunks.push(c));
    zip.outputStream.on('error', reject);
    zip.outputStream.on('end', () => resolve(Buffer.concat(chunks)));
  });
}

function fixtureVersion(major: number) {
  if (major === 8) {
    return { semver: '8.0.452', openjdkVersion: '1.8.0_452-b08', releaseName: 'jdk8u452-b08', core: '8u452b08' };
  }
  return {
    semver: `${major}.0.5`,
    openjdkVersion: `${major}.0.5+11`,
    releaseName: `jdk-${major}.0.5+11`,
    core: `${major}.0.5_11`,
  };
}

function officialAssetFixture(major: number, zip: Buffer) {
  const v = fixtureVersion(major);
  const fileName = `OpenJDK${major}U-jre_x64_windows_hotspot_${v.core}.zip`;
  const tag = encodeURIComponent(v.releaseName);
  const link = `https://github.com/adoptium/temurin${major}-binaries/releases/download/${tag}/${fileName}`;
  return [{
    vendor: 'eclipse',
    release_name: v.releaseName,
    release_link: `https://github.com/adoptium/temurin${major}-binaries/releases/tag/${tag}`,
    binary: {
      os: 'windows',
      architecture: 'x64',
      image_type: 'jre',
      jvm_impl: 'hotspot',
      project: 'jdk',
      package: {
        name: fileName,
        link,
        size: zip.length,
        checksum: sha256(zip),
      },
    },
    version: { major, semver: v.semver, openjdk_version: v.openjdkVersion },
  }];
}

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'runtime-ipc');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { IpcChannels } = await import('../src/shared/ipc');
const { requiredJavaMajor } = await import('../src/shared/java');
import type { Instance, TaskInfo } from '../src/shared/types';

const invoke = (channel: string, payload?: unknown) => {
  const handler = ipcState.handlers.get(channel);
  if (!handler) throw new Error(`未注册 IPC 通道：${channel}`);
  return handler({}, payload) as Promise<any>;
};

async function waitForTask(tasks: TaskManager, id: string): Promise<TaskInfo> {
  for (let i = 0; i < 400; i++) {
    const t = tasks.get(id);
    if (t && ['done', 'error', 'cancelled'].includes(t.status)) return t;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error(`任务 ${id} 未在预期时间内结束`);
}

const realPlatform = process.platform;
const realArch = process.arch;
function setHost(platform: NodeJS.Platform, arch: string): void {
  Object.defineProperty(process, 'platform', { value: platform, configurable: true });
  Object.defineProperty(process, 'arch', { value: arch, configurable: true });
}

const store = new Store(path.join(TMP, 'data'));
const tasks = new TaskManager();
const launched: Array<{ instanceId: string; javaPath: string }> = [];
const launcher = {
  isRunning: () => false,
  launch: vi.fn((opts: { instance: Instance; javaPath: string }) => {
    launched.push({ instanceId: opts.instance.id, javaPath: opts.javaPath });
    return { pid: 4242, warnings: [], commandPreview: 'synthetic' };
  }),
  stop: () => false,
  status: () => [],
  getLogs: () => [],
  clearLogs: () => {},
};

registerIpc({
  store, tasks, launcher: launcher as any,
  cf: {} as any, modrinth: {} as any, discovery: {} as any,
  getWindow: () => null,
});

const INSTANCE: Instance = {
  id: 'i_runtime1',
  name: 'Java 连线测试实例',
  versionId: '1.21.4',
  loader: 'vanilla',
  gameDirMode: 'isolated',
  memoryMb: 2048,
  windowWidth: 1280,
  windowHeight: 720,
  fullscreen: false,
  jvmArgs: '',
  accent: '#5ec8c8',
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:00.000Z',
};

// Synthetic offline auth fixture; no real Microsoft account or token is used.
const fakeAuth = {
  username: 'FixturePlayer',
  uuid: '00000000-0000-4000-8000-000000000000',
  accessToken: 'synthetic-offline-fixture-token',
  xuid: '0000000000000001',
  expiresAt: new Date(Date.now() + 3600_000).toISOString(),
};

beforeAll(async () => {
  setHost('win32', 'x64');
  for (const major of [8, 17, 21, 25]) ipcState.zipByMajor.set(major, await makeRuntimeZip(major));
  vi.spyOn(store, 'getAuthStatus').mockReturnValue({
    signedIn: true,
    username: fakeAuth.username,
    uuid: fakeAuth.uuid,
    expiresAt: fakeAuth.expiresAt,
    clientIdConfigured: true,
    message: 'synthetic offline fixture',
  });
  vi.spyOn(store, 'getAuth').mockReturnValue(fakeAuth);
  store.saveInstances([INSTANCE]);
  store.saveInstalledVersions([{
    id: INSTANCE.versionId,
    type: 'release',
    loader: 'vanilla',
    installedAt: '2026-01-01T00:00:00.000Z',
    source: 'mojang',
  }]);
});

afterAll(() => {
  setHost(realPlatform, realArch);
});

beforeEach(() => {
  ipcState.metadataCalls.length = 0;
  ipcState.downloadCalls.length = 0;
  ipcState.failDownload = false;
  ipcState.hangDownload = false;
  launched.length = 0;
  launcher.launch.mockClear();
  store.updateSettings({ javaPath: '' });
  store.saveInstances([{ ...INSTANCE, javaPath: undefined }]);
  tasks.clearFinished();
  // Isolate managed runtime installations across tests.
  fs.rmSync(path.join(store.roots.data, 'runtimes'), { recursive: true, force: true });
  fs.rmSync(path.join(store.roots.cache, 'runtimes'), { recursive: true, force: true });
});

afterEach(() => {
  tasks.cancelAll();
});

describe('Windows x64 自动 Java 运行时 IPC 连线（离线 mock，无真实下载/账号/密钥）', () => {
  it('非 Windows x64 明确拒绝安装并返回空托管列表，不发起任何请求', async () => {
    vi.spyOn(store, 'getCFKeyStatus');
    setHost('linux', 'x64');
    try {
      const info = await invoke(IpcChannels.appGetInfo);
      expect(info.platform).toBe('linux');
      expect(info.architecture).toBe('x64');
      expect(await invoke(IpcChannels.javaManagedList)).toEqual([]);
      await expect(invoke(IpcChannels.javaEnsureRuntime, { major: 21 }))
        .rejects.toThrow(/仅支持 Windows x64/);
      expect(ipcState.metadataCalls).toHaveLength(0);
      expect(ipcState.downloadCalls).toHaveLength(0);
    } finally {
      setHost('win32', 'x64');
    }
  });

  it('检测、托管列表与启动流程绝不隐式下载 JRE', async () => {
    const detected = await invoke(IpcChannels.javaDetect);
    expect(Array.isArray(detected)).toBe(true);
    expect(await invoke(IpcChannels.javaManagedList)).toEqual([]);
    expect(await invoke(IpcChannels.cfGetKeyStatus)).toMatchObject({ configured: false });
    // Missing Java 21 yields an actionable message; never triggers a download.
    const res = await invoke(IpcChannels.instancesLaunch, { id: INSTANCE.id });
    expect(res.ok).toBe(false);
    expect(res.reason).toContain('Java 21');
    expect(res.reason).toContain('显式安装');
    expect(ipcState.metadataCalls).toHaveLength(0);
    expect(ipcState.downloadCalls).toHaveLength(0);
    expect(launcher.launch).not.toHaveBeenCalled();
  });

  it('精确按 MC 版本要求请求 major（Java 8 / 17 / 21），allowNewerMajor:false 不复用更高版本', async () => {
    // Pre-install a managed Java 21 runtime, then explicitly request Java 8 and 17.
    const first = await invoke(IpcChannels.javaEnsureRuntime, { major: 21 });
    const firstDone = await waitForTask(tasks, first.id);
    expect(firstDone.kind).toBe('java');
    expect(firstDone.status).toBe('done');
    expect(firstDone.progress).toBe(100);
    expect(ipcState.metadataCalls.some((u) => u.includes('/v3/assets/latest/21/hotspot'))).toBe(true);
    expect(ipcState.downloadCalls).toHaveLength(1);

    ipcState.metadataCalls.length = 0;
    ipcState.downloadCalls.length = 0;
    const java8 = await invoke(IpcChannels.javaEnsureRuntime, { major: requiredJavaMajor('1.16.5') });
    const java8Done = await waitForTask(tasks, java8.id);
    expect(java8Done.status).toBe('done');
    expect(ipcState.metadataCalls.some((u) => u.includes('/v3/assets/latest/8/hotspot'))).toBe(true);
    expect(ipcState.downloadCalls).toHaveLength(1);
    const result8 = await invoke(IpcChannels.javaRuntimeResult, { taskId: java8.id });
    expect(result8).toMatchObject({ major: 8, reused: false });
    expect(result8.java).toMatchObject({ major: 8, architecture: 'x64', source: 'common', valid: true });
    expect(fs.existsSync(result8.javaPath)).toBe(true);
    expect(result8.javaPath).toBe(result8.java.path);

    const java17 = await invoke(IpcChannels.javaEnsureRuntime, { major: requiredJavaMajor('1.20.4') });
    await waitForTask(tasks, java17.id);
    expect(ipcState.metadataCalls.some((u) => u.includes('/v3/assets/latest/17/hotspot'))).toBe(true);
    const result17 = await invoke(IpcChannels.javaRuntimeResult, { taskId: java17.id });
    expect(result17.major).toBe(17);

    // Managed list discovers all three verified exact-major runtimes.
    const managed = await invoke(IpcChannels.javaManagedList);
    expect(new Set(managed.map((j: JavaInfo) => j.major))).toEqual(new Set([8, 17, 21]));
  });

  it('显式复用已有兼容托管运行时，零网络请求，返回的 javaPath 直接用于设置与启动', async () => {
    const installed = await invoke(IpcChannels.javaEnsureRuntime, { major: 21, applyTo: 'settings' });
    await waitForTask(tasks, installed.id);
    const resolution = await invoke(IpcChannels.javaRuntimeResult, { taskId: installed.id });
    expect(store.getSettings().javaPath).toBe(resolution.javaPath);
    expect(resolution.javaPath).toBe(resolution.java.path);

    ipcState.metadataCalls.length = 0;
    ipcState.downloadCalls.length = 0;
    const reusedTask = await invoke(IpcChannels.javaEnsureRuntime, { major: 21 });
    await waitForTask(tasks, reusedTask.id);
    const reused = await invoke(IpcChannels.javaRuntimeResult, { taskId: reusedTask.id });
    expect(reused.reused).toBe(true);
    expect(reused.javaPath).toBe(resolution.javaPath);
    expect(ipcState.metadataCalls).toHaveLength(0);
    expect(ipcState.downloadCalls).toHaveLength(0);

    // Launch uses the verified managed javaPath returned by discovery, not a joined path.
    store.updateSettings({ javaPath: '' });
    const launchedRes = await invoke(IpcChannels.instancesLaunch, { id: INSTANCE.id });
    expect(launchedRes.ok).toBe(true);
    expect(launched).toEqual([{ instanceId: INSTANCE.id, javaPath: resolution.javaPath }]);
  });

  it('旧版 Java 8 不被更高托管运行时替代：明确提示安装 Java 8，安装后精确复用', async () => {
    const java21 = await invoke(IpcChannels.javaEnsureRuntime, { major: 21 });
    await waitForTask(tasks, java21.id);
    const res21 = await invoke(IpcChannels.javaRuntimeResult, { taskId: java21.id });
    const oldInstance: Instance = { ...INSTANCE, id: 'i_legacy', name: '旧版 1.16.5', versionId: '1.16.5' };
    store.saveInstalledVersions([
      ...store.getInstalledVersions(),
      { id: '1.16.5', type: 'release', loader: 'vanilla', installedAt: '2026-01-01T00:00:00.000Z', source: 'mojang' },
    ]);
    store.saveInstances([...store.getInstances(), oldInstance]);

    ipcState.metadataCalls.length = 0;
    ipcState.downloadCalls.length = 0;
    const blocked = await invoke(IpcChannels.instancesLaunch, { id: oldInstance.id });
    expect(blocked.ok).toBe(false);
    expect(blocked.reason).toContain('Java 8');
    expect(blocked.reason).toContain('不以更高主版本替代');
    expect(launcher.launch).not.toHaveBeenCalled();
    expect(ipcState.downloadCalls).toHaveLength(0);
    expect(await invoke(IpcChannels.javaManagedList)).toHaveLength(1);
    expect((await invoke(IpcChannels.javaManagedList))[0].major).toBe(21);

    const java8 = await invoke(IpcChannels.javaEnsureRuntime, {
      major: requiredJavaMajor(oldInstance.versionId),
      applyTo: 'instance',
      instanceId: oldInstance.id,
    });
    await waitForTask(tasks, java8.id);
    const res8 = await invoke(IpcChannels.javaRuntimeResult, { taskId: java8.id });
    expect(res8.major).toBe(8);
    expect(res8.javaPath).not.toBe(res21.javaPath);
    expect(store.getInstances().find((i) => i.id === oldInstance.id)?.javaPath).toBe(res8.javaPath);

    const ok = await invoke(IpcChannels.instancesLaunch, { id: oldInstance.id });
    expect(ok.ok).toBe(true);
    expect(launched.at(-1)).toEqual({ instanceId: oldInstance.id, javaPath: res8.javaPath });
  });

  it('手工 Java 路径始终优先；不兼容时明确报错且不自动下载', async () => {
    const installed = await invoke(IpcChannels.javaEnsureRuntime, { major: 21 });
    await waitForTask(tasks, installed.id);
    const managed = await invoke(IpcChannels.javaRuntimeResult, { taskId: installed.id });

    const manualPath = path.join(TMP, 'manual-java-21', 'bin', 'java.exe');
    fs.mkdirSync(path.dirname(manualPath), { recursive: true });
    fs.writeFileSync(manualPath, 'manual');
    store.updateSettings({ javaPath: manualPath });

    const detected = await invoke(IpcChannels.javaDetect);
    expect(detected[0]).toMatchObject({ path: manualPath, source: 'manual', major: 21 });

    ipcState.metadataCalls.length = 0;
    ipcState.downloadCalls.length = 0;
    expect((await invoke(IpcChannels.instancesLaunch, { id: INSTANCE.id })).ok).toBe(true);
    expect(launched.at(-1)?.javaPath).toBe(manualPath);
    expect(launched.at(-1)?.javaPath).not.toBe(managed.javaPath);

    // Incompatible manual path (Java 8 for MC 1.21.4) is reported instead of silently replaced.
    const oldManual = path.join(TMP, 'manual-java-8', 'bin', 'java.exe');
    fs.mkdirSync(path.dirname(oldManual), { recursive: true });
    fs.writeFileSync(oldManual, 'manual');
    store.saveInstances([{ ...INSTANCE, javaPath: oldManual }]);
    const blocked = await invoke(IpcChannels.instancesLaunch, { id: INSTANCE.id });
    expect(blocked.ok).toBe(false);
    expect(blocked.reason).toContain('Java 21');
    expect(blocked.reason).toContain('手工指定');
    expect(ipcState.downloadCalls).toHaveLength(0);
    expect(launcher.launch).toHaveBeenCalledTimes(1);
  });

  it('显式安装成功后可将返回 javaPath 写入指定实例', async () => {
    const task = await invoke(IpcChannels.javaEnsureRuntime, {
      major: requiredJavaMajor(INSTANCE.versionId),
      applyTo: 'instance',
      instanceId: INSTANCE.id,
    });
    await waitForTask(tasks, task.id);
    const res = await invoke(IpcChannels.javaRuntimeResult, { taskId: task.id });
    expect(store.getInstances()[0].javaPath).toBe(res.javaPath);
    expect(res.javaPath).toBe(res.java.path);
  });

  it('下载失败与取消都保留已有运行时目录，不残留 staging/backup', async () => {
    const good = await invoke(IpcChannels.javaEnsureRuntime, { major: 21 });
    await waitForTask(tasks, good.id);
    const goodRes = await invoke(IpcChannels.javaRuntimeResult, { taskId: good.id });
    const goodBytes = fs.readFileSync(goodRes.javaPath);
    // Ensure a fresh (not reused) 17 install is attempted.
    fs.rmSync(path.join(store.roots.data, 'runtimes', 'java-17-win-x64'), { recursive: true, force: true });

    // Force a fresh 17 install to fail mid-download; existing 21 install is untouched.
    ipcState.failDownload = true;
    const failed = await invoke(IpcChannels.javaEnsureRuntime, { major: 17 });
    const failedTask = await waitForTask(tasks, failed.id);
    expect(failedTask.status).toBe('error');
    expect(failedTask.error).toContain('模拟下载失败');
    expect(fs.readFileSync(goodRes.javaPath)).toEqual(goodBytes);
    expect(await invoke(IpcChannels.javaRuntimeResult, { taskId: failed.id })).toBeNull();

    // Cancellation of an in-flight install leaves existing directories intact.
    ipcState.failDownload = false;
    ipcState.hangDownload = true;
    const slow = await invoke(IpcChannels.javaEnsureRuntime, { major: 25 });
    await new Promise((r) => setTimeout(r, 30));
    expect(tasks.cancel(slow.id)).toBe(true);
    const cancelled = await waitForTask(tasks, slow.id);
    expect(cancelled.status).toBe('cancelled');
    expect(fs.readFileSync(goodRes.javaPath)).toEqual(goodBytes);
    expect(await invoke(IpcChannels.javaRuntimeResult, { taskId: slow.id })).toBeNull();

    const runtimeRoot = path.join(store.roots.data, 'runtimes');
    expect(fs.readdirSync(runtimeRoot).filter((n) => n.startsWith('.stage-') || n.startsWith('.old-'))).toEqual([]);
    const managed = await invoke(IpcChannels.javaManagedList);
    expect(managed.map((j: JavaInfo) => j.major)).toEqual([21]);
  });

  it('新增通道与既有 .mrpack / CF 通道共存且符合 preload 通道格式', () => {
    for (const channel of Object.values(IpcChannels)) {
      expect(channel).toMatch(/^[a-zA-Z]+:[a-zA-Z]+$/);
      // Pre-existing declarations outside registerIpc / unused aliases.
      if (['app:openMsVerification', 'modrinth:search', 'cf:exportModpackZip'].includes(channel)) continue;
      if (!ipcState.handlers.has(channel)) throw new Error(`未注册通道：${channel}`);
    }
    expect(ipcState.handlers.has('modpack:pickImport')).toBe(true);
    expect(ipcState.handlers.has('modpack:downloadMods')).toBe(true);
  });
});
