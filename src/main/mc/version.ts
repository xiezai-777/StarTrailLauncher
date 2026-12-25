import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { MOJANG_MANIFEST_URL } from '../../shared/constants';
import type { ReleaseType, VersionManifest } from '../../shared/types';
import { getJson } from '../http';
import { resolveWithin, type DataRoots } from '../paths';

export interface MojangRule {
  action: 'allow' | 'disallow';
  os?: { name?: string; arch?: string; version?: RegExp | string };
  features?: Record<string, boolean>;
}

export interface DownloadSpec {
  sha1: string;
  size: number;
  url: string;
  path?: string;
}

export interface Library {
  name: string;
  downloads?: {
    artifact?: DownloadSpec;
    classifiers?: Record<string, DownloadSpec>;
  };
  natives?: Record<string, string>;
  rules?: MojangRule[];
  extract?: { exclude?: string[] };
  /** Maven repository base URL, or direct artifact URL in legacy/Fabric profile JSONs. */
  url?: string;
  /** Top-level checksum/size used when `downloads` is absent (Fabric profiles, older JSONs). */
  sha1?: string;
  size?: number;
}

export interface ArgumentRule {
  rules?: MojangRule[];
  value: string | string[];
}
export type ArgumentEntry = string | ArgumentRule;

export interface VersionJson {
  id: string;
  inheritsFrom?: string;
  jar?: string;
  type?: ReleaseType | 'modified';
  time?: string;
  releaseTime?: string;
  mainClass?: string;
  minecraftVersion?: string;
  javaVersion?: { component: string; majorVersion: number };
  assetIndex?: { id: string; sha1: string; size: number; totalSize?: number; url: string };
  assets?: string;
  downloads?: {
    client?: DownloadSpec;
    server?: DownloadSpec;
    'client-mappings'?: DownloadSpec;
  };
  libraries?: Library[];
  arguments?: { game?: ArgumentEntry[]; jvm?: ArgumentEntry[] };
  minecraftArguments?: string;
  logging?: {
    client?: {
      argument: string;
      file: { id: string; sha1: string; size: number; url: string };
      type: string;
    };
  };
}

export interface ResolvedVersion {
  id: string;
  chain: string[];
  json: VersionJson;
  jarId: string;
  mainClass: string;
  libraries: Library[];
  assetIndex: { id: string; sha1: string; size: number; totalSize?: number; url: string };
  assets: string;
  gameArguments: string[];
  jvmArguments: string[];
  javaMajor?: number;
  logging?: NonNullable<VersionJson['logging']>['client'];
}

export function osName(): string {
  const p = process.platform;
  if (p === 'win32') return 'windows';
  if (p === 'darwin') return 'osx';
  return 'linux';
}

export function javaArchToken(arch = process.arch): string {
  if (arch === 'ia32') return 'x86';
  if (arch === 'arm64') return 'arm64';
  return 'x64';
}

export interface RuleEnv {
  os?: string;
  arch?: string;
  osVersion?: string;
  features?: Record<string, boolean>;
}

/** Default OS version string for platform-specific version regex rules. */
function defaultOsVersion(targetOs: string): string {
  if (targetOs === 'windows') return process.platform === 'win32' ? os.release() : '10.0.19045';
  if (targetOs === 'osx') return process.platform === 'darwin' ? os.release() : '14.0';
  return process.platform === 'linux' ? os.release() : '';
}

/** Quote-aware tokenizer for legacy `minecraftArguments` strings. */
export function tokenizeArgs(raw: string): string[] {
  const tokens: string[] = [];
  let cur = '';
  let quote: '"' | "'" | null = null;
  let started = false;
  for (const ch of raw) {
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      started = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (started) {
        tokens.push(cur);
        cur = '';
        started = false;
      }
      continue;
    }
    cur += ch;
    started = true;
  }
  if (started) tokens.push(cur);
  return tokens;
}

export function rulesAllow(
  rules: MojangRule[] | undefined,
  opts: RuleEnv = {},
): boolean {
  if (!rules || rules.length === 0) return true;
  const targetOs = opts.os ?? osName();
  const arch = opts.arch ?? javaArchToken();
  const osVersion = opts.osVersion ?? defaultOsVersion(targetOs);
  const features = opts.features ?? {};
  let allowed = false;
  for (const rule of rules) {
    if (rule.os) {
      if (rule.os.name && rule.os.name !== targetOs) continue;
      if (rule.os.arch && rule.os.arch !== arch) {
        // Mojang treats x86 arch rules as "32-bit or generic"; arm64 Windows runs x64 Java.
        if (!(arch === 'arm64' && rule.os.arch === 'x64')) continue;
      }
      if (rule.os.version) {
        const re = typeof rule.os.version === 'string' ? new RegExp(rule.os.version) : rule.os.version;
        if (!re.test(osVersion)) continue;
      }
    }
    if (rule.features) {
      let ok = true;
      for (const [rawKey, v] of Object.entries(rule.features)) {
        const negated = rawKey.startsWith('!');
        const key = negated ? rawKey.slice(1) : rawKey;
        const actual = !!features[key];
        const expected = negated ? !v : v;
        if (actual !== expected) {
          ok = false;
          break;
        }
      }
      if (!ok) continue;
    }
    allowed = rule.action === 'allow';
  }
  return allowed;
}

export function expandArguments(
  entries: ArgumentEntry[] | undefined,
  legacy: string | undefined,
  features: Record<string, boolean> = {},
  env: Omit<RuleEnv, 'features'> = {},
): string[] {
  if (entries) {
    const out: string[] = [];
    for (const entry of entries) {
      const spec = typeof entry === 'string' ? { value: entry } : entry;
      if (!rulesAllow(spec.rules, { ...env, features })) continue;
      const values = Array.isArray(spec.value) ? spec.value : [spec.value];
      out.push(...values);
    }
    return out;
  }
  return legacy ? tokenizeArgs(legacy.trim()) : [];
}

export async function fetchVersionManifest(force = false, cachePath?: string): Promise<VersionManifest> {
  const file = cachePath ?? path.join(MOJANG_MANIFEST_URL.split('/').pop() ?? 'version_manifest_v2.json', '');
  const target = cachePath ?? file;
  if (!force && fs.existsSync(target)) {
    const age = Date.now() - fs.statSync(target).mtimeMs;
    if (age < 1000 * 60 * 30) {
      const cached = JSON.parse(fs.readFileSync(target, 'utf8')) as VersionManifest;
      if (cached.versions?.length) return cached;
    }
  }
  const data = await getJson<VersionManifest>(MOJANG_MANIFEST_URL, { context: '获取官方版本清单' });
  if (!data?.latest?.release || !Array.isArray(data.versions)) {
    throw new Error('官方版本清单格式异常');
  }
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, JSON.stringify(data), 'utf8');
  return data;
}

export function versionJsonPath(roots: DataRoots, id: string): string {
  return resolveWithin(roots.versions, id, `${id}.json`);
}

export function readVersionJson(roots: DataRoots, id: string): VersionJson | null {
  const p = versionJsonPath(roots, id);
  if (!fs.existsSync(p)) return null;
  try {
    return JSON.parse(fs.readFileSync(p, 'utf8')) as VersionJson;
  } catch {
    return null;
  }
}

export function writeVersionJson(roots: DataRoots, id: string, json: VersionJson): void {
  const p = versionJsonPath(roots, id);
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, JSON.stringify(json, null, 2), 'utf8');
}

/** Default feature set advertised by this launcher (custom resolution is always available). */
export const DEFAULT_FEATURES: Record<string, boolean> = {
  has_custom_resolution: true,
  is_demo_user: false,
};

/** Merge an ordered (base → child) chain of version JSONs into launch-ready settings. */
export function mergeVersionChain(
  chainJsons: VersionJson[],
  id: string,
  features: Record<string, boolean> = DEFAULT_FEATURES,
  env: Omit<RuleEnv, 'features'> = {},
): ResolvedVersion {
  if (chainJsons.length === 0) throw new Error('无法解析版本配置');

  // Child overrides parent for scalar fields; libraries and arguments concatenate.
  const merged: VersionJson = { id };
  for (const j of chainJsons) {
    Object.assign(merged, j);
  }
  const envAll: RuleEnv = { ...env, features };
  const gameEntries: ArgumentEntry[] = [];
  const jvmEntries: ArgumentEntry[] = [];
  let legacyGame: string[] | null = null;
  for (const j of chainJsons) {
    if (j.minecraftArguments && !j.arguments) {
      legacyGame = expandArguments(undefined, j.minecraftArguments, features, env);
      // A legacy child replaces the accumulated modern game/JVM arguments.
      if (j === chainJsons[chainJsons.length - 1]) {
        gameEntries.length = 0;
        jvmEntries.length = 0;
      }
    }
    gameEntries.push(...(j.arguments?.game ?? []));
    jvmEntries.push(...(j.arguments?.jvm ?? []));
  }
  const gameArguments = [
    ...(legacyGame ?? []),
    ...expandArguments(gameEntries.length ? gameEntries : undefined, undefined, features, env),
  ];
  const jvmArguments = expandArguments(jvmEntries.length ? jvmEntries : undefined, undefined, features, env);
  if (gameEntries.length || jvmEntries.length || legacyGame) {
    merged.arguments = { game: gameEntries, jvm: jvmEntries };
  }

  const libraries: Library[] = [];
  const seenLibs = new Set<string>();
  for (const j of [...chainJsons].reverse()) {
    for (const lib of j.libraries ?? []) {
      if (!rulesAllow(lib.rules, envAll)) continue;
      // Child overrides a parent library with the same Maven coordinates.
      if (seenLibs.has(lib.name)) continue;
      seenLibs.add(lib.name);
      libraries.push(lib);
    }
  }

  const base = chainJsons[0];
  const jarId = chainJsons.reduce((acc, j) => j.jar ?? acc, base.id);
  const mainClass = merged.mainClass;
  if (!mainClass) throw new Error(`版本 ${id} 缺少 mainClass`);
  if (!merged.assetIndex) throw new Error(`版本 ${id} 缺少 assetIndex`);
  if (!merged.assets) throw new Error(`版本 ${id} 缺少 assets`);

  return {
    id,
    chain: chainJsons.map((j) => j.id),
    json: merged,
    jarId,
    mainClass,
    libraries,
    assetIndex: merged.assetIndex,
    assets: merged.assets,
    gameArguments,
    jvmArguments,
    javaMajor: chainJsons.map((j) => j.javaVersion?.majorVersion).filter((n): n is number => !!n).pop(),
    logging: merged.logging?.client,
  };
}

export function resolveVersionChain(
  roots: DataRoots,
  id: string,
  features: Record<string, boolean> = DEFAULT_FEATURES,
  env: Omit<RuleEnv, 'features'> = {},
): ResolvedVersion {
  const chain: string[] = [];
  const chainJsons: VersionJson[] = [];
  let current: string | undefined = id;
  const visited = new Set<string>();

  while (current) {
    if (visited.has(current)) throw new Error(`版本继承链存在循环：${current}`);
    visited.add(current);
    const json = readVersionJson(roots, current);
    if (!json) throw new Error(`缺少版本配置文件：${current}（请先安装该版本）`);
    chain.unshift(current);
    chainJsons.unshift(json);
    current = json.inheritsFrom;
  }
  const resolved = mergeVersionChain(chainJsons, id, features, env);
  resolved.chain = chain;
  return resolved;
}

/** Plain (classpath) artifact for a library, including legacy Maven-coordinate fallback. */
export function libraryArtifactSpec(
  lib: Library,
  os = osName(),
  arch = javaArchToken(),
): DownloadSpec | null {
  void os;
  void arch;
  const artifact = lib.downloads?.artifact;
  if (artifact?.url && artifact.path) return artifact;
  if (lib.name && !lib.downloads?.classifiers) {
    // Fabric profile / legacy library: direct URL with top-level sha1/size.
    if (lib.url && lib.sha1) {
      const direct = buildMavenUrl(lib.name, 'https://libraries.minecraft.net/');
      if (direct) {
        const relPath = mavenRepoPath(direct, 'https://libraries.minecraft.net/');
        if (relPath) return { url: lib.url, path: relPath, sha1: lib.sha1, size: lib.size ?? 0 };
      }
    }
    const baseUrl = lib.url ?? 'https://libraries.minecraft.net/';
    const mavenFallback = buildMavenUrl(lib.name, baseUrl);
    if (mavenFallback) {
      return { url: mavenFallback, path: mavenRepoPath(mavenFallback, baseUrl), sha1: lib.sha1 ?? '', size: lib.size ?? 0 };
    }
  }
  return null;
}

/** Native classifier matching current OS (and architecture when available). */
export function libraryNativeSpec(
  lib: Library,
  os = osName(),
  arch = javaArchToken(),
): DownloadSpec | null {
  const natives = lib.natives;
  if (!natives) return null;
  const template = natives[`${os}-${arch}`] ?? natives[os]
    ?? Object.entries(natives).find(([k]) => k.startsWith(`${os}-`))?.[1];
  if (!template) return null;
  const classifier = template.replace('${arch}', arch);
  const spec = lib.downloads?.classifiers?.[classifier];
  if (spec?.url && spec.path) return spec;
  return null;
}

/** Build library artifact and native classifier download descriptors for the selected platform. */
export function libraryArtifacts(lib: Library, os = osName(), arch = javaArchToken()): DownloadSpec[] {
  const out: DownloadSpec[] = [];
  const artifact = libraryArtifactSpec(lib, os, arch);
  if (artifact) out.push(artifact);
  const native = libraryNativeSpec(lib, os, arch);
  if (native) out.push(native);
  return out;
}

function mavenRepoPath(fileUrl: string, baseUrl: string): string {
  try {
    const base = new URL(baseUrl);
    const file = new URL(fileUrl);
    const rel = file.pathname.startsWith(base.pathname)
      ? file.pathname.slice(base.pathname.length)
      : file.pathname;
    return rel.replace(/^\/+/, '');
  } catch {
    return fileUrl.split('/').slice(3).join('/');
  }
}

export function buildMavenUrl(coords: string, baseUrl: string): string | null {
  // group:artifact:version[:classifier]@ext
  const [withoutExt, ext] = coords.includes('@') ? coords.split('@') : [coords, 'jar'];
  const parts = withoutExt.split(':');
  if (parts.length < 3) return null;
  const [group, artifact, version, classifier] = parts;
  const base = baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`;
  const file = `${artifact}-${version}${classifier ? `-${classifier}` : ''}.${ext}`;
  return `${base}${group.replace(/\./g, '/')}/${artifact}/${version}/${file}`;
}

export function libraryDestPath(roots: DataRoots, spec: DownloadSpec): string {
  if (!spec.path) throw new Error('依赖缺少 path');
  return resolveWithin(roots.libraries, spec.path);
}

export function filterReleaseVersions(manifest: VersionManifest, kind: 'release' | 'snapshot' | 'all'): VersionManifest['versions'] {
  if (kind === 'all') return manifest.versions;
  if (kind === 'snapshot') return manifest.versions.filter((v) => v.type === 'snapshot');
  return manifest.versions.filter((v) => v.type === 'release');
}
