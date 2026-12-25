import fs from 'node:fs';
import path from 'node:path';
import yauzl from 'yauzl';
import type { InstalledVersion, LoaderType, VersionManifestEntry } from '../../shared/types';
import { downloadFile, getJson, sha1File, type DownloadResult } from '../http';
import { resolveWithin, type DataRoots } from '../paths';
import type { TaskContext } from '../tasks';
import {
  fetchVersionManifest,
  libraryArtifactSpec,
  libraryDestPath,
  libraryNativeSpec,
  mergeVersionChain,
  osName,
  readVersionJson,
  resolveVersionChain,
  rulesAllow,
  writeVersionJson,
  type DownloadSpec,
  type RuleEnv,
  type VersionJson,
} from './version';

export interface InstallRequest {
  versionId: string;
  loader: LoaderType;
  loaderVersion?: string;
  deriveId?: string;
  jsonUrl?: string;
  /** Pre-fetched derived version JSON (e.g. Fabric profile) written only on success. */
  profileJson?: VersionJson;
}

export interface InstallOutcome {
  versionId: string;
  installed: InstalledVersion;
}

interface WorkItem {
  url: string;
  dest: string;
  sha1?: string;
  size?: number;
  label: string;
  nativeTarget?: string;
  nativeExcludes?: string[];
  nativeExtensions?: string[];
  reported?: number;
  result?: DownloadResult;
}

/** Extensions extracted from a native jar for the given OS (Windows DLLs by default). */
export function nativeExtensionsFor(os = osName()): string[] {
  if (os === 'windows') return ['.dll'];
  if (os === 'osx') return ['.dylib', '.jnilib', '.so'];
  return ['.so'];
}

/** Extract native binaries from a native jar; ignores META-INF and configured excludes. */
export async function extractNatives(
  jarPath: string,
  targetDir: string,
  excludes: string[] = [],
  extensions: string[] = ['.dll'],
): Promise<void> {
  fs.mkdirSync(targetDir, { recursive: true });
  await new Promise<void>((resolve, reject) => {
    yauzl.open(jarPath, { lazyEntries: true, autoClose: true }, (err, zipfile) => {
      if (err || !zipfile) return reject(err ?? new Error('无法读取原生库压缩包'));
      zipfile.on('error', reject);
      zipfile.on('end', resolve);
      zipfile.readEntry();
      zipfile.on('entry', (entry) => {
        const name = entry.fileName.replace(/\\/g, '/');
        const shouldExtract =
          !name.endsWith('/') &&
          extensions.some((ext) => name.toLowerCase().endsWith(ext)) &&
          !name.toLowerCase().startsWith('meta-inf/') &&
          !excludes.some((ex) => name.toLowerCase().includes(ex.toLowerCase()));
        if (!shouldExtract) return zipfile.readEntry();
        const base = path.basename(name);
        if (!base || base === '..' || base === '.') return zipfile.readEntry();
        zipfile.openReadStream(entry, (sErr, stream) => {
          if (sErr || !stream) return reject(sErr ?? new Error('无法读取原生库条目'));
          stream.on('error', reject);
          const out = fs.createWriteStream(resolveWithin(targetDir, base));
          stream.pipe(out);
          out.on('error', reject);
          out.on('finish', () => zipfile.readEntry());
        });
      });
    });
  });
}

async function runPool(items: WorkItem[], concurrency: number, ctx: TaskContext): Promise<void> {
  let doneBytes = 0;
  const totalBytes = items.reduce((sum, it) => sum + (it.size ?? 0), 0);
  let index = 0;
  const failures: Error[] = [];
  let finishedFiles = 0;

  // Abort sibling downloads as soon as one item fails so a bad checksum does not
  // continue pulling the rest of the version.
  const poolAbort = new AbortController();
  const forwardAbort = () => poolAbort.abort();
  ctx.signal.addEventListener('abort', forwardAbort, { once: true });
  if (ctx.signal.aborted) poolAbort.abort();

  const worker = async () => {
    while (index < items.length) {
      if (poolAbort.signal.aborted) return;
      const item = items[index++];
      try {
        const result = await downloadFile({
          url: item.url,
          dest: item.dest,
          expectedSha1: item.sha1 || undefined,
          expectedSize: item.size && item.size > 0 ? item.size : undefined,
          signal: poolAbort.signal,
          retries: 2,
          context: item.label,
          onProgress: (done, total) => {
            const cap = item.size && item.size > 0 ? item.size : total || done;
            const delta = Math.max(0, Math.min(done, cap) - (item.reported ?? 0));
            item.reported = (item.reported ?? 0) + delta;
            doneBytes += delta;
            ctx.progress(doneBytes, totalBytes, item.label);
          },
        });
        item.result = result;
        if (item.nativeTarget) {
          await extractNatives(
            result.path,
            item.nativeTarget,
            item.nativeExcludes ?? [],
            item.nativeExtensions ?? nativeExtensionsFor(),
          );
        }
        finishedFiles++;
        ctx.message(`已校验 ${finishedFiles}/${items.length}：${item.label}`);
      } catch (err) {
        if (poolAbort.signal.aborted) return;
        const failure = err instanceof Error ? err : new Error(String(err));
        failures.push(failure);
        poolAbort.abort();
        return;
      }
    }
  };

  try {
    await Promise.all(Array.from({ length: Math.max(1, Math.min(8, concurrency)) }, () => worker()));
  } finally {
    ctx.signal.removeEventListener('abort', forwardAbort);
  }
  if (ctx.signal.aborted) throw new Error('已取消');
  if (failures.length) throw failures[0];
  ctx.progress(totalBytes, totalBytes, '完整性校验完成');
}

export function collectLibraryWork(
  roots: DataRoots,
  libraries: VersionJson['libraries'],
  nativesDir: string,
  env: Omit<RuleEnv, 'features'>,
): WorkItem[] {
  const items: WorkItem[] = [];
  const seen = new Set<string>();
  const push = (item: WorkItem) => {
    if (seen.has(item.dest)) return;
    seen.add(item.dest);
    items.push(item);
  };
  for (const lib of libraries ?? []) {
    if (!rulesAllow(lib.rules, env)) continue;
    const artifact = libraryArtifactSpec(lib, env.os, env.arch);
    if (artifact) {
      push({
        url: artifact.url,
        dest: libraryDestPath(roots, artifact),
        sha1: artifact.sha1 || undefined,
        size: artifact.size || undefined,
        label: `依赖 ${lib.name}`,
      });
    }
    const native = libraryNativeSpec(lib, env.os, env.arch);
    if (native) {
      push({
        url: native.url,
        dest: resolveWithin(roots.temp, 'native-jars', path.basename(native.path ?? 'native.jar')),
        sha1: native.sha1 || undefined,
        size: native.size || undefined,
        label: `原生库 ${lib.name}`,
        nativeTarget: nativesDir,
        nativeExcludes: lib.extract?.exclude ?? [],
        nativeExtensions: nativeExtensionsFor(env.os),
      });
    }
  }
  return items;
}

function manifestCachePath(roots: DataRoots): string {
  return path.join(roots.cache, 'version_manifest_v2.json');
}

async function ensureManifestEntry(
  roots: DataRoots,
  versionId: string,
): Promise<VersionManifestEntry | undefined> {
  const cachePath = manifestCachePath(roots);
  const cachedMtime = fs.existsSync(cachePath) ? fs.statSync(cachePath).mtimeMs : 0;
  if (cachedMtime) {
    try {
      const cached = JSON.parse(fs.readFileSync(cachePath, 'utf8')) as {
        versions?: VersionManifestEntry[];
      };
      const hit = cached.versions?.find((v) => v.id === versionId);
      if (hit) return hit;
    } catch {
      // Ignore corrupt manifest cache and refresh.
    }
  }
  const manifest = await fetchVersionManifest(false, cachePath);
  let hit = manifest.versions.find((v) => v.id === versionId);
  // A fresh (cached) manifest can predate a newly released version: refresh once.
  if (!hit && cachedMtime && Date.now() - cachedMtime < 1000 * 60 * 30) {
    const fresh = await fetchVersionManifest(true, cachePath);
    hit = fresh.versions.find((v) => v.id === versionId);
  }
  return hit;
}

async function ensureBaseJson(
  roots: DataRoots,
  versionId: string,
  entry: VersionManifestEntry | undefined,
  ctx: TaskContext,
): Promise<{ json: VersionJson; newlyFetched: boolean }> {
  const existing = readVersionJson(roots, versionId);
  if (existing) {
    const jsonPath = path.join(roots.versions, versionId, `${versionId}.json`);
    if (entry?.sha1) {
      const actual = await sha1File(jsonPath);
      if (actual.toLowerCase() !== entry.sha1.toLowerCase()) {
        if (ctx.signal.aborted) throw new Error('已取消');
        // Cached JSON does not match the official manifest checksum: replace it.
        const rawTarget = path.join(roots.cache, 'version-json', `${versionId}.json`);
        await downloadFile({
          url: entry.url,
          dest: rawTarget,
          expectedSha1: entry.sha1,
          signal: ctx.signal,
          retries: 2,
          context: '版本 JSON 校验',
        });
        const refreshed = JSON.parse(fs.readFileSync(rawTarget, 'utf8')) as VersionJson;
        if (typeof refreshed.mainClass !== 'string') {
          throw new Error(`${versionId} 版本配置格式异常（缺少 mainClass）`);
        }
        writeVersionJson(roots, versionId, refreshed);
        return { json: refreshed, newlyFetched: false };
      }
    }
    return { json: existing, newlyFetched: false };
  }
  if (!entry) throw new Error(`官方清单中不存在版本 ${versionId}`);
  ctx.message(`下载 ${versionId} 版本配置…`);
  let json: VersionJson;
  if (entry.sha1) {
    const rawTarget = path.join(roots.cache, 'version-json', `${versionId}.json`);
    await downloadFile({
      url: entry.url,
      dest: rawTarget,
      expectedSha1: entry.sha1,
      signal: ctx.signal,
      retries: 2,
      context: '版本 JSON 校验',
    });
    json = JSON.parse(fs.readFileSync(rawTarget, 'utf8')) as VersionJson;
  } else {
    json = await getJson<VersionJson>(entry.url, { signal: ctx.signal, context: '下载版本 JSON' });
  }
  if (!json || typeof json !== 'object' || typeof json.mainClass !== 'string') {
    throw new Error(`${versionId} 版本配置格式异常（缺少 mainClass）`);
  }
  return { json, newlyFetched: true };
}

export async function installVersion(
  roots: DataRoots,
  request: InstallRequest,
  ctx: TaskContext,
  concurrency: number,
  addInstalled: (v: InstalledVersion) => void,
): Promise<InstallOutcome> {
  const { versionId, loader, loaderVersion, deriveId } = request;
  const targetId = deriveId ?? versionId;
  const isDerived = targetId !== versionId;

  const writtenJsonPaths: string[] = [];
  const createdFiles = new Set<string>();
  const downloadItems: WorkItem[] = [];
  const nativesDir = resolveWithin(roots.natives, isDerived ? targetId : versionId, 'lib');

  try {
    ctx.message('获取官方版本清单…');
    let entry: VersionManifestEntry | undefined;
    try {
      entry = await ensureManifestEntry(roots, versionId);
    } catch (err) {
      // A cached version JSON can still be installed offline; otherwise surface the error.
      if (!readVersionJson(roots, versionId)) throw err;
    }
    const { json: baseJson, newlyFetched } = await ensureBaseJson(roots, versionId, entry, ctx);

    let derivedJson: VersionJson | null = null;
    let derivedNew = false;
    if (isDerived) {
      derivedJson = readVersionJson(roots, targetId);
      if (!derivedJson) {
        derivedJson = request.profileJson ?? null;
        if (!derivedJson && request.jsonUrl) {
          ctx.message(`获取加载器配置 ${targetId}…`);
          derivedJson = await getJson<VersionJson>(request.jsonUrl, {
            signal: ctx.signal,
            context: '下载加载器 JSON',
          });
        }
        if (!derivedJson || typeof derivedJson.mainClass !== 'string') {
          throw new Error(`缺少或无效的加载器配置：${targetId}`);
        }
        derivedJson.id = targetId;
        if (!derivedJson.inheritsFrom) derivedJson.inheritsFrom = versionId;
        derivedNew = true;
      }
    }

    const effectiveId = isDerived && derivedJson ? targetId : versionId;
    const overrides = new Map<string, VersionJson>([[versionId, baseJson]]);
    if (derivedJson) overrides.set(targetId, derivedJson);

    // Build the effective (rules-filtered, merged) version before downloading anything.
    const chainJsons: VersionJson[] = [];
    const visited = new Set<string>();
    let current: string | undefined = effectiveId;
    while (current) {
      if (visited.has(current)) throw new Error(`版本继承链存在循环：${current}`);
      visited.add(current);
      const json: VersionJson | null = overrides.get(current) ?? readVersionJson(roots, current);
      if (!json) throw new Error(`缺少版本配置文件：${current}（请先安装该版本）`);
      chainJsons.unshift(json);
      current = json.inheritsFrom;
    }
    const resolved = mergeVersionChain(chainJsons, effectiveId);
    const jarId = resolved.jarId;
    const work: WorkItem[] = [];

    const clientSpec: DownloadSpec | undefined = resolved.json.downloads?.client;
    if (clientSpec) {
      work.push({
        url: clientSpec.url,
        dest: path.join(roots.versions, jarId, `${jarId}.jar`),
        sha1: clientSpec.sha1,
        size: clientSpec.size,
        label: `客户端 ${jarId}.jar`,
      });
    }

    const assetIndex = resolved.assetIndex;
    let indexObjects: Record<string, { hash: string; size: number }> = {};
    if (assetIndex) {
      work.push({
        url: assetIndex.url,
        dest: path.join(roots.assetIndexes, `${assetIndex.id}.json`),
        sha1: assetIndex.sha1,
        size: assetIndex.size,
        label: `资源索引 ${assetIndex.id}`,
      });
    }

    // Remove stale extracted natives so old DLLs cannot leak into this version.
    fs.rmSync(nativesDir, { recursive: true, force: true });
    work.push(...collectLibraryWork(roots, resolved.libraries, nativesDir, {}));

    const logging = resolved.logging;
    if (logging) {
      work.push({
        url: logging.file.url,
        dest: path.join(roots.logConfigs, logging.file.id),
        sha1: logging.file.sha1,
        size: logging.file.size,
        label: `日志配置 ${logging.file.id}`,
      });
    }

    const trackCreated = (items: WorkItem[]) => {
      for (const item of items) {
        if (item.result && !item.result.cached) createdFiles.add(item.dest);
      }
    };

    // Asset objects depend on the downloaded index; resolve it first (usually cached).
    if (assetIndex) {
      const indexPath = path.join(roots.assetIndexes, `${assetIndex.id}.json`);
      const indexItem = work.find((w) => w.dest === indexPath)!;
      const indexBatch = [indexItem];
      downloadItems.push(...indexBatch);
      await runPool(indexBatch, 1, ctx);
      trackCreated(indexBatch);
      work.splice(work.indexOf(indexItem), 1);
      const index = JSON.parse(fs.readFileSync(indexPath, 'utf8')) as {
        objects?: Record<string, { hash: string; size: number }>;
      };
      indexObjects = index.objects ?? {};
      const assetDests = new Set<string>();
      for (const [key, obj] of Object.entries(indexObjects)) {
        const dest = path.join(roots.assetObjects, obj.hash.slice(0, 2), obj.hash);
        if (assetDests.has(dest)) continue;
        assetDests.add(dest);
        work.push({
          url: `https://resources.download.minecraft.net/${obj.hash.slice(0, 2)}/${obj.hash}`,
          dest,
          sha1: obj.hash,
          size: obj.size,
          label: `资源 ${key}`,
        });
      }
    }

    downloadItems.push(...work);
    await runPool(work, concurrency, ctx);
    trackCreated(work);

    // Pre-1.7 versions reference assets/virtual/legacy via ${game_assets}.
    if (resolved.assets === 'legacy' || resolved.gameArguments.some((a) => a.includes('${game_assets}'))) {
      const virtual = resolveWithin(roots.assets, 'virtual', 'legacy');
      for (const [key, obj] of Object.entries(indexObjects)) {
        const src = path.join(roots.assetObjects, obj.hash.slice(0, 2), obj.hash);
        const dst = resolveWithin(virtual, key);
        if (!fs.existsSync(dst)) {
          fs.mkdirSync(path.dirname(dst), { recursive: true });
          fs.copyFileSync(src, dst);
          createdFiles.add(dst);
        }
      }
    }

    // Persist version JSON only after every download passed SHA-1/size verification.
    if (newlyFetched) {
      const p = path.join(roots.versions, versionId, `${versionId}.json`);
      writeVersionJson(roots, versionId, baseJson);
      writtenJsonPaths.push(p);
    }
    if (derivedJson && derivedNew) {
      const p = path.join(roots.versions, targetId, `${targetId}.json`);
      writeVersionJson(roots, targetId, derivedJson);
      writtenJsonPaths.push(p);
    }
    const chainCheck = resolveVersionChain(roots, effectiveId);
    if (chainCheck.mainClass !== resolved.mainClass || chainCheck.jarId !== jarId) {
      throw new Error(`版本 ${effectiveId} 继承链校验不一致`);
    }
    if (ctx.signal.aborted) throw new Error('已取消');
    const check = await verifyVersionFiles(roots, effectiveId);
    if (!check.ok) {
      throw new Error(`版本 ${effectiveId} 完整性校验失败：${check.problems.slice(0, 3).join('；')}`);
    }

    const clientJar = path.join(roots.versions, jarId, `${jarId}.jar`);
    const jarSha1 = fs.existsSync(clientJar) ? await sha1File(clientJar) : undefined;
    const installed: InstalledVersion = {
      id: effectiveId,
      type: resolved.json.type ?? 'release',
      loader,
      loaderVersion,
      inheritsFrom: derivedJson?.inheritsFrom ?? baseJson.inheritsFrom,
      mainClass: resolved.mainClass,
      installedAt: new Date().toISOString(),
      source: loader === 'fabric' ? 'fabric' : loader === 'forge' ? 'forge' : loader === 'neoforge' ? 'neoforge' : 'mojang',
      jarSha1,
      jsonSha1: isDerived ? undefined : entry?.sha1,
    };
    if (ctx.signal.aborted) throw new Error('已取消');
    addInstalled(installed);
    ctx.progress(100, 100, `已安装 ${effectiveId}`);
    return { versionId: effectiveId, installed };
  } catch (err) {
    // Roll back partial downloads and version JSON so a failed install never looks complete.
    for (const item of downloadItems) {
      if (item.result && !item.result.cached) createdFiles.add(item.dest);
      try { fs.rmSync(`${item.dest}.part`, { force: true }); } catch { /* ignore */ }
    }
    for (const created of createdFiles) {
      try { fs.rmSync(created, { force: true }); } catch { /* ignore */ }
    }
    for (const written of writtenJsonPaths) {
      try { fs.rmSync(written, { force: true }); } catch { /* ignore */ }
    }
    fs.rmSync(nativesDir, { recursive: true, force: true });
    throw err;
  }
}

export async function verifyVersionFiles(
  roots: DataRoots,
  versionId: string,
): Promise<{ ok: boolean; problems: string[] }> {
  const problems: string[] = [];
  try {
    const resolved = resolveVersionChain(roots, versionId);
    const jar = path.join(roots.versions, resolved.jarId, `${resolved.jarId}.jar`);
    if (!fs.existsSync(jar)) problems.push(`缺少客户端 JAR：${path.basename(jar)}`);
    else if (resolved.json.downloads?.client?.sha1) {
      const actual = await sha1File(jar);
      if (actual.toLowerCase() !== resolved.json.downloads.client.sha1.toLowerCase()) {
        problems.push('客户端 JAR SHA-1 不匹配');
      }
    }
    const indexPath = path.join(roots.assetIndexes, `${resolved.assetIndex.id}.json`);
    if (!fs.existsSync(indexPath)) problems.push('缺少资源索引');
    else {
      const indexActual = await sha1File(indexPath);
      if (resolved.assetIndex.sha1 && indexActual.toLowerCase() !== resolved.assetIndex.sha1.toLowerCase()) {
        problems.push('资源索引 SHA-1 不匹配');
      }
      const index = JSON.parse(fs.readFileSync(indexPath, 'utf8')) as {
        objects: Record<string, { hash: string; size: number }>;
      };
      for (const obj of Object.values(index.objects ?? {})) {
        const p = path.join(roots.assetObjects, obj.hash.slice(0, 2), obj.hash);
        if (!fs.existsSync(p) || fs.statSync(p).size !== obj.size) {
          problems.push(`资源文件异常：${obj.hash.slice(0, 8)}…`);
        } else {
          const actual = await sha1File(p);
          if (actual.toLowerCase() !== obj.hash.toLowerCase()) {
            problems.push(`资源文件 SHA-1 不匹配：${obj.hash.slice(0, 8)}…`);
          }
        }
        if (problems.length > 10) break;
      }
    }
    if (resolved.logging) {
      const logPath = path.join(roots.logConfigs, resolved.logging.file.id);
      if (!fs.existsSync(logPath)) problems.push(`缺少日志配置：${resolved.logging.file.id}`);
      else if (resolved.logging.file.sha1) {
        const actual = await sha1File(logPath);
        if (actual.toLowerCase() !== resolved.logging.file.sha1.toLowerCase()) {
          problems.push(`日志配置 SHA-1 不匹配：${resolved.logging.file.id}`);
        }
      }
    }
    const nativesDir = resolveWithin(roots.natives, resolved.id, 'lib');
    for (const lib of resolved.libraries) {
      const artifact = libraryArtifactSpec(lib);
      if (artifact) {
        const p = libraryDestPath(roots, artifact);
        if (!fs.existsSync(p)) problems.push(`缺少依赖：${lib.name}`);
        else if (artifact.sha1) {
          const actual = await sha1File(p);
          if (actual.toLowerCase() !== artifact.sha1.toLowerCase()) {
            problems.push(`依赖校验失败：${lib.name}`);
          }
        }
      }
      const native = libraryNativeSpec(lib);
      if (native) {
        // Native jars are cached in temp/native-jars and extracted into natives/<id>/lib,
        // not stored under libraries/<path>.
        const jarPath = resolveWithin(roots.temp, 'native-jars', path.basename(native.path ?? 'native.jar'));
        if (!fs.existsSync(jarPath)) problems.push(`缺少原生库：${lib.name}`);
        else if (native.sha1) {
          const actual = await sha1File(jarPath);
          if (actual.toLowerCase() !== native.sha1.toLowerCase()) {
            problems.push(`原生库校验失败：${lib.name}`);
          }
        }
        const extensions = nativeExtensionsFor();
        const extracted = fs.existsSync(nativesDir)
          ? fs.readdirSync(nativesDir).some((f) => extensions.some((ext) => f.toLowerCase().endsWith(ext)))
          : false;
        if (!extracted) problems.push(`缺少已提取原生库：${lib.name}`);
      }
    }
  } catch (err) {
    problems.push(err instanceof Error ? err.message : String(err));
  }
  return { ok: problems.length === 0, problems };
}
