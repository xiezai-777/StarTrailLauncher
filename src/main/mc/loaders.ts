import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import axios from 'axios';
import {
  FABRIC_META,
  FORGE_MAVEN,
  NEFORGE_MAVEN,
} from '../../shared/constants';
import type { InstalledVersion, LoaderType } from '../../shared/types';
import { downloadFile, getJson } from '../http';
import { resolveWithin, type DataRoots } from '../paths';
import type { TaskContext } from '../tasks';
import { inspectJava, requiredJavaMajor } from './java';
import { installVersion } from './install';
import type { VersionJson } from './version';

export interface LoaderOption {
  loader: LoaderType;
  version: string;
  mcVersion: string;
  recommended?: boolean;
  profileUrl?: string;
  installerUrl?: string;
  note?: string;
}

export interface LoaderListResult {
  fabric: LoaderOption[];
  forge: LoaderOption[];
  neoforge: LoaderOption[];
  warnings: string[];
}

function parseMavenVersions(xml: string): string[] {
  const match = xml.match(/<versions>([\s\S]*?)<\/versions>/);
  if (!match) return [];
  return [...match[1].matchAll(/<version>([^<]+)<\/version>/g)].map((m) => m[1].trim());
}

export function neoForgeToMcVersion(neoVersion: string): string | null {
  // NeoForge 20.4.x -> 1.20.4 ; 21.1.x -> 1.21.1 ; 21.0.x -> 1.21
  const m = neoVersion.match(/^(\d{2})\.(\d{1,2})(?:\.(\d+))?/);
  if (!m) return null;
  const major = Number(m[1]);
  const minor = Number(m[2]);
  if (major === 20) return `1.20.${minor}`;
  if (major === 21) return minor === 0 ? '1.21' : `1.21.${minor}`;
  // NeoForge 26.x tracks Mojang's modern version numbering (26.1.x, 26.4.1.x).
  if (major >= 22) return `${major}.${minor}`;
  return `1.${major}.${minor}`;
}

export class LoaderDiscovery {
  constructor(private readonly roots: DataRoots) {}

  async list(mcVersion: string): Promise<LoaderListResult> {
    const warnings: string[] = [];
    let fabric: LoaderOption[] = [];
    let forge: LoaderOption[] = [];
    let neoforge: LoaderOption[] = [];

    try {
      // Fabric meta returns entries with a nested `loader` object (version/stable/maven).
      const list: unknown = await getJson(
        `${FABRIC_META}/versions/loader/${mcVersion}`,
        { context: '获取 Fabric 加载器列表' },
      );
      if (!Array.isArray(list)) throw new Error('Fabric 加载器列表格式异常（应为数组）');
      fabric = (list as Array<{
        loader?: { version?: unknown; stable?: unknown; maven?: unknown };
        intermediary?: { version?: unknown };
        game?: { id?: unknown };
      }>)
        .filter((v) => typeof v?.loader?.version === 'string')
        .slice(0, 40)
        .map((v) => ({
          loader: 'fabric' as const,
          version: v.loader!.version as string,
          mcVersion,
          recommended: v.loader!.stable === true,
          profileUrl: `${FABRIC_META}/versions/loader/${mcVersion}/${v.loader!.version}/profile/json`,
          note: typeof v.intermediary?.version === 'string'
            ? `intermediary ${v.intermediary.version}`
            : undefined,
        }));
    } catch (err) {
      warnings.push(`Fabric：${err instanceof Error ? err.message : String(err)}`);
    }

    try {
      const forgeVersions = await this.fetchXmlVersions(FORGE_MAVEN);
      forge = forgeVersions
        .filter((v) => v.startsWith(`${mcVersion}-`))
        .map((v): LoaderOption => ({
          loader: 'forge',
          version: v.slice(mcVersion.length + 1),
          mcVersion,
          installerUrl: `https://maven.minecraftforge.net/net/minecraftforge/forge/${v}/forge-${v}-installer.jar`,
        }))
        .reverse()
        .slice(0, 40);
    } catch (err) {
      warnings.push(`Forge 元数据：${err instanceof Error ? err.message : String(err)}`);
    }

    try {
      const neoVersions = await this.fetchXmlVersions(NEFORGE_MAVEN);
      neoforge = neoVersions
        .filter((v) => neoForgeToMcVersion(v) === mcVersion)
        .map((v): LoaderOption => ({
          loader: 'neoforge',
          version: v,
          mcVersion,
          installerUrl: `https://maven.neoforged.net/releases/net/neoforged/neoforge/${v}/neoforge-${v}-installer.jar`,
        }))
        .reverse()
        .slice(0, 40);
    } catch (err) {
      warnings.push(`NeoForge 元数据：${err instanceof Error ? err.message : String(err)}`);
    }

    return { fabric, forge, neoforge, warnings };
  }

  private async fetchXmlVersions(url: string): Promise<string[]> {
    const res = await axios.get<string>(url, { responseType: 'text', timeout: 20000 });
    return parseMavenVersions(res.data);
  }

  /** Install Fabric by generating a derived version JSON from official Fabric metadata. */
  async installFabric(
    mcVersion: string,
    loaderVersion: string,
    ctx: TaskContext,
    concurrency: number,
    addInstalled: (v: InstalledVersion) => void,
  ): Promise<string> {
    const deriveId = `fabric-${mcVersion}-${loaderVersion}`;
    const profileUrl = `${FABRIC_META}/versions/loader/${mcVersion}/${loaderVersion}/profile/json`;
    ctx.message(`获取 Fabric ${loaderVersion} 配置…`);
    const profile = await getJson<VersionJson>(profileUrl, {
      signal: ctx.signal,
      context: '获取 Fabric profile',
    });
    if (!profile || typeof profile !== 'object' || typeof profile.mainClass !== 'string') {
      throw new Error(`Fabric profile 格式异常：${deriveId}`);
    }
    profile.id = deriveId;
    profile.inheritsFrom = mcVersion;
    if (ctx.signal.aborted) throw new Error('已取消');

    await installVersion(
      this.roots,
      {
        versionId: mcVersion,
        loader: 'fabric',
        loaderVersion,
        deriveId,
        profileJson: profile,
      },
      ctx,
      concurrency,
      addInstalled,
    );
    return deriveId;
  }

  /**
   * Attempt official Forge/NeoForge client installer with --installClient.
   * Not every legacy installer supports silent client install; errors are surfaced honestly.
   */
  async installWithOfficialInstaller(
    option: LoaderOption,
    javaPath: string,
    ctx: TaskContext,
    onLog: (text: string, level?: 'info' | 'error') => void,
    detectInstalled: () => void,
  ): Promise<string> {
    if (!option.installerUrl) throw new Error('缺少官方安装器地址');
    let installerName: string;
    try {
      const url = new URL(option.installerUrl);
      const loopback = ['127.0.0.1', 'localhost', '::1'].includes(url.hostname);
      if (url.protocol !== 'https:' && !(url.protocol === 'http:' && loopback)) {
        throw new Error('安装器地址必须使用 HTTPS');
      }
      installerName = path.basename(url.pathname);
    } catch {
      throw new Error('官方安装器地址无效');
    }
    const mcParts = option.mcVersion.split('.').map((n) => parseInt(n, 10));
    if (option.loader === 'forge' && ((mcParts[0] ?? 1) < 1 || ((mcParts[0] ?? 1) === 1 && (mcParts[1] ?? 0) < 13))) {
      throw new Error(
        `Minecraft ${option.mcVersion} 的 Forge 安装器不支持无人值守 --installClient；请手动运行官方安装器并选择「Install client」，完成后点击「刷新已安装版本」。`,
      );
    }
    const java = await inspectJava(javaPath, 'manual');
    if (!java) throw new Error(`无法执行所选 Java（${javaPath}），不能运行官方安装器`);
    const required = requiredJavaMajor(option.mcVersion);
    if (java.major < required) {
      throw new Error(`${option.loader} 安装器对应 Minecraft ${option.mcVersion} 需要 Java ${required}+，当前 Java 为 ${java.version}（${javaPath}）`);
    }
    if (required >= 17 && java.architecture === 'x86') {
      throw new Error(`Minecraft ${option.mcVersion} 需要 64 位 Java，当前检测到 32 位 Java（${javaPath}）`);
    }

    // Official Forge/NeoForge SimpleInstaller refuses to install a client unless
    // launcher_profiles.json exists in the target directory.
    const profilesFile = path.join(this.roots.data, 'launcher_profiles.json');
    if (!fs.existsSync(profilesFile)) {
      fs.writeFileSync(profilesFile, JSON.stringify({ profiles: {} }, null, 2), 'utf8');
    }

    let installerSha1: string | undefined;
    try {
      const sha1Res = await axios.get<string>(`${option.installerUrl}.sha1`, {
        responseType: 'text',
        timeout: 15_000,
      });
      const match = String(sha1Res.data).match(/\b([a-fA-F0-9]{40})\b/);
      if (match) installerSha1 = match[1];
    } catch {
      onLog('无法获取安装器 .sha1 校验文件，本次跳过安装器哈希校验', 'info');
    }

    const installerPath = resolveWithin(this.roots.temp, 'installers', installerName);
    ctx.message(`下载官方安装器 ${installerName}…`);
    await downloadFile({
      url: option.installerUrl,
      dest: installerPath,
      expectedSha1: installerSha1,
      signal: ctx.signal,
      retries: 2,
      context: '下载加载器安装器',
    });
    if (ctx.signal.aborted) throw new Error('已取消');

    ctx.message(`运行 ${option.loader} 官方安装器（客户端安装）…`);
    await new Promise<void>((resolve, reject) => {
      const child = spawn(javaPath, ['-jar', installerPath, '--installClient', this.roots.data], {
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      const timeout = setTimeout(() => {
        child.kill();
        reject(new Error('官方安装器超时（5 分钟）'));
      }, 5 * 60 * 1000);
      const onAbort = () => child.kill();
      ctx.signal.addEventListener('abort', onAbort, { once: true });
      const cleanup = () => {
        clearTimeout(timeout);
        ctx.signal.removeEventListener('abort', onAbort);
      };
      child.stdout?.on('data', (d: Buffer) => onLog(d.toString('utf8').trimEnd(), 'info'));
      child.stderr?.on('data', (d: Buffer) => onLog(d.toString('utf8').trimEnd(), 'error'));
      child.on('error', (err) => {
        cleanup();
        reject(new Error(`无法启动官方安装器：${err.message}`));
      });
      child.on('close', (code) => {
        cleanup();
        if (ctx.signal.aborted) reject(new Error('已取消'));
        else if (code === 0) resolve();
        else reject(new Error(
          `官方安装器退出码 ${code}。部分旧版 Forge 不支持无人值守 --installClient，请手动运行安装器并选择「Install client」，安装后点击「刷新已安装版本」。`,
        ));
      });
    });
    // Verify the generated version JSON before registering it as installed.
    const installedId = this.findInstalledLoaderVersion(option);
    detectInstalled();
    return installedId;
  }

  findInstalledLoaderVersion(option: LoaderOption): string {
    const versionsDir = this.roots.versions;
    if (!fs.existsSync(versionsDir)) throw new Error('未检测到安装器生成的版本目录');
    const mc = option.mcVersion.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const ver = option.version.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    // Forge uses <mc>-forge-<forgeVersion>; NeoForge uses neoforge-<version>
    // (some installers/launchers also write <mc>-neoforge-<version>).
    // Require the exact requested loader version so a pre-existing different
    // version is never mistaken for a successful install.
    const patterns = option.loader === 'neoforge'
      ? [new RegExp(`^neoforge-${ver}$`), new RegExp(`^${mc}-neoforge-${ver}$`)]
      : [new RegExp(`^${mc}-forge-${ver}$`)];
    const dirs = fs.readdirSync(versionsDir, { withFileTypes: true })
      .filter((e) => e.isDirectory())
      .map((e) => e.name)
      .sort()
      .reverse();
    const candidates: string[] = [];
    for (const pattern of patterns) {
      candidates.push(...dirs.filter((d) => pattern.test(d) && !candidates.includes(d)));
    }
    const marker = option.loader === 'neoforge' ? /neoforge/i : /forge/i;
    for (const dir of candidates) {
      const jsonPath = path.join(versionsDir, dir, `${dir}.json`);
      if (!fs.existsSync(jsonPath)) continue;
      try {
        const json = JSON.parse(fs.readFileSync(jsonPath, 'utf8')) as {
          id?: string; inheritsFrom?: string; mainClass?: string; minecraftVersion?: string;
        };
        if (json.id && json.id !== dir) continue;
        if (json.inheritsFrom && json.inheritsFrom !== option.mcVersion) continue;
        if (json.minecraftVersion && json.minecraftVersion !== option.mcVersion) continue;
        if (!json.mainClass) continue;
        if (!marker.test(json.mainClass) && !marker.test(json.id ?? dir)) continue;
        return dir;
      } catch {
        // Skip malformed version JSON.
      }
    }
    throw new Error(
      `安装器未生成可识别的 ${option.loader} ${option.version} 版本（对应 Minecraft ${option.mcVersion}）；请确认安装器已选择 Install client，或手动安装后点击「刷新已安装版本」。`,
    );
  }
}
