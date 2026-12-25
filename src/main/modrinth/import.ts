import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Transform, Writable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import yauzl from 'yauzl';
import { z } from 'zod';
import type { LoaderType } from '../../shared/types';
import { isUnsafeEntryType, safeZipRelativePath } from '../cf/import';
import { downloadFile, sanitizeUrlForLog } from '../http';
import { assertRelativeSafe, isSubpath, PathSafetyError, resolveWithin } from '../paths';

export const MRPACK_INDEX_NAME = 'modrinth.index.json';

/** Exact first-hop hosts permitted by the Modrinth modpack format. */
export const MRPACK_FIRST_HOP_HOSTS = Object.freeze([
  'cdn.modrinth.com',
  'github.com',
  'raw.githubusercontent.com',
  'gitlab.com',
] as const);

/**
 * Every hop (including redirects) is checked against this list by downloadFile.
 * The additional hosts are official GitHub release-asset redirect targets.
 */
export const MRPACK_REDIRECT_HOSTS = Object.freeze([
  ...MRPACK_FIRST_HOP_HOSTS,
  'release-assets.githubusercontent.com',
  'objects.githubusercontent.com',
  'user-images.githubusercontent.com',
] as const);

export const MRPACK_LIMITS = Object.freeze({
  maxArchiveBytes: 2 * 1024 * 1024 * 1024,
  maxEntries: 20_000,
  maxTotalUncompressedBytes: 2 * 1024 * 1024 * 1024,
  maxFileBytes: 256 * 1024 * 1024,
  maxManifestBytes: 4 * 1024 * 1024,
  maxCompressionRatio: 200,
  ratioMinUncompressedBytes: 1024 * 1024,
  maxTotalCompressionRatio: 400,
  totalRatioMinUncompressedBytes: 16 * 1024 * 1024,
  maxFiles: 4_000,
  maxDownloadsPerFile: 16,
  maxDownloadFileBytes: 512 * 1024 * 1024,
  maxUrlLength: 2048,
});

export type MrpackErrorCode =
  | 'INVALID_ARCHIVE'
  | 'INVALID_MANIFEST'
  | 'UNSUPPORTED_FORMAT'
  | 'UNSUPPORTED_LOADER'
  | 'UNSAFE_PATH'
  | 'UNSAFE_ENTRY'
  | 'ARCHIVE_LIMIT'
  | 'UNSAFE_URL'
  | 'INTEGRITY_MISMATCH'
  | 'DOWNLOAD_FAILED'
  | 'INVALID_OPTION'
  | 'TARGET_NOT_EMPTY'
  | 'CANCELLED'
  | 'IO_ERROR';

export class MrpackError extends Error {
  readonly code: MrpackErrorCode;
  constructor(message: string, code: MrpackErrorCode) {
    super(message);
    this.name = 'MrpackError';
    this.code = code;
  }
}

export function isMrpackError(err: unknown): err is MrpackError {
  return err instanceof MrpackError;
}

export type MrpackEnvValue = 'required' | 'optional' | 'unsupported';
export type MrpackLayerName = 'overrides' | 'client-overrides';
export type MrpackAllLayerName = MrpackLayerName | 'server-overrides';
export type MrpackLoaderId = 'fabric-loader' | 'forge' | 'neoforge';

const SHA1_RE = /^[a-fA-F0-9]{40}$/;
const SHA512_RE = /^[a-fA-F0-9]{128}$/;
const SAFE_VERSION_RE = /^[A-Za-z0-9._+-]{1,96}$/;
const ENV_VALUE = z.enum(['required', 'optional', 'unsupported']);
/**
 * Compatibility policy (strict): the Modrinth .mrpack spec requires `env` to carry
 * both `client` and `server` when present. Legacy single-field env objects are
 * rejected rather than guessed, so no file is silently misclassified.
 */
const MrpackEnvSchema = z.object({ client: ENV_VALUE, server: ENV_VALUE });

const MrpackFileSchema = z.object({
  path: z.string().min(1).max(2048),
  hashes: z.object({
    sha1: z.string().regex(SHA1_RE),
    sha512: z.string().regex(SHA512_RE),
  }),
  fileSize: z.number().int().min(0).max(MRPACK_LIMITS.maxDownloadFileBytes),
  env: MrpackEnvSchema.optional(),
  // Legacy pre-env packs marked optional files with a per-file boolean.
  optional: z.boolean().optional(),
  downloads: z
    .array(z.string().min(1).max(MRPACK_LIMITS.maxUrlLength))
    .min(1)
    .max(MRPACK_LIMITS.maxDownloadsPerFile),
});

export const MrpackIndexSchema = z.object({
  formatVersion: z.literal(1),
  game: z.literal('minecraft'),
  versionId: z.string().min(1).max(256),
  name: z.string().min(1).max(256),
  summary: z.string().max(4096).optional(),
  files: z.array(MrpackFileSchema).max(MRPACK_LIMITS.maxFiles),
  dependencies: z.record(z.string().min(1).max(128), z.string().min(1).max(128)),
});

export type MrpackIndex = z.infer<typeof MrpackIndexSchema>;

export interface MrpackManifestFile {
  /** Safe normalized POSIX path relative to the Minecraft instance directory. */
  path: string;
  hashes: { sha1: string; sha512: string };
  fileSize: number;
  env?: { client: MrpackEnvValue; server: MrpackEnvValue };
  /** True when env.client === 'optional' (or legacy file.optional without env.client). */
  optional: boolean;
  /** Strict RFC 3986 HTTPS URLs, first hop validated against MRPACK_FIRST_HOP_HOSTS. */
  downloads: string[];
}

export interface MrpackMetadata {
  formatVersion: 1;
  game: 'minecraft';
  versionId: string;
  name: string;
  summary?: string;
  files: MrpackManifestFile[];
  dependencies: Record<string, string>;
}

export interface MrpackLoader {
  /** 'vanilla' when dependencies declare only `minecraft` (official .mrpack allows this). */
  loader: LoaderType;
  /** null for vanilla; mod-loader key otherwise. */
  loaderId: MrpackLoaderId | null;
  /** '' for vanilla; declared loader version otherwise. */
  loaderVersion: string;
  gameVersion: string;
}

export interface MrpackOverrideEntry {
  /** Safe normalized POSIX path relative to the Minecraft instance directory. */
  path: string;
  layer: MrpackLayerName;
  size: number;
  compressedSize: number;
}

export interface MrpackOverridesInfo {
  common: 'overrides' | null;
  client: 'client-overrides' | null;
  /** Present in the archive, validated for safety, but never extracted for a client install. */
  server: 'server-overrides' | null;
  /** Apply order: later layers legitimately overwrite earlier ones. */
  priority: readonly MrpackLayerName[];
  /** Effective entries to apply on the client (common first, client-overrides winning). */
  entries: MrpackOverrideEntry[];
  overriddenByClient: string[];
  ignoredServerEntries: number;
  effectiveFileCount: number;
}

export interface MrpackInspection {
  filePath: string;
  metadata: MrpackMetadata;
  loader: MrpackLoader;
  /** Client-required files: installed by default. */
  requiredFiles: MrpackManifestFile[];
  /** Client-optional files: NOT installed unless explicitly selected by the caller/UI. */
  optionalFiles: MrpackManifestFile[];
  /** Client-unsupported files: never installed on a client. */
  skippedFiles: MrpackManifestFile[];
  warnings: string[];
  overrides: MrpackOverridesInfo;
}

export interface MrpackDownloadRequest {
  url: string;
  dest: string;
  expectedSha1: string;
  expectedSha512: string;
  expectedSize: number;
  allowedHosts: readonly string[];
  signal?: AbortSignal;
  onProgress?: (done: number, total: number) => void;
  context?: string;
}

export type MrpackDownloader = (req: MrpackDownloadRequest) => Promise<void>;

export interface MrpackProgress {
  phase: 'download' | 'overrides' | 'commit';
  done: number;
  total: number;
  path?: string;
}

export interface ImportMrpackOptions {
  /** Must be a new or empty real directory; existing user data is never overwritten. */
  targetDir: string;
  /** Normalized paths from inspection.optionalFiles to install. Defaults to none. */
  selectedOptionalPaths?: readonly string[];
  signal?: AbortSignal;
  /** Injectable downloader for tests; defaults to createHttpMrpackDownloader(). */
  downloader?: MrpackDownloader;
  onProgress?: (progress: MrpackProgress) => void;
  /** Optional parent directory for the isolated staging area (must be a real directory). */
  stagingRoot?: string;
}

export interface MrpackImportResult {
  inspection: MrpackInspection;
  targetDir: string;
  installedFiles: MrpackManifestFile[];
  optionalInstalled: string[];
  appliedOverrides: number;
  totalDownloadBytes: number;
}

const UNRESERVED = 'A-Za-z0-9\\-._~';
const SUB_DELIMS = "!$&'()*+,;=";
const PCT_ENCODED = '%[0-9A-Fa-f]{2}';
const PCHAR = `(?:[${UNRESERVED}${SUB_DELIMS}:@]|${PCT_ENCODED})`;
const REG_NAME = `(?:[${UNRESERVED}${SUB_DELIMS}]|${PCT_ENCODED})*`;
// RFC 3986 https URI: no unencoded spaces, no userinfo, no fragment, no non-default port.
const STRICT_HTTPS_URL_RE = new RegExp(
  `^https://${REG_NAME}(?::443)?(?:/${PCHAR}*)*(?:\\?(?:${PCHAR}|/|\\?)*)?$`,
);

/**
 * downloadFile applies allowedHosts to every hop, so each candidate gets the
 * narrowest host set for its own first hop plus any official redirect targets.
 */
export function allowedRedirectHostsForFirstHop(firstHopHost: string): readonly string[] {
  const host = firstHopHost.toLowerCase();
  if (host === 'github.com') return MRPACK_REDIRECT_HOSTS;
  if ((MRPACK_FIRST_HOP_HOSTS as readonly string[]).includes(host)) return [host];
  throw new MrpackError(`不允许的下载地址主机：${host}`, 'UNSAFE_URL');
}

/** Validate strict RFC 3986 HTTPS URL and exact first-hop/allowed hostname. */
export function validateMrpackDownloadUrl(raw: string, allowedHosts: readonly string[] = MRPACK_FIRST_HOP_HOSTS): string {
  if (typeof raw !== 'string' || raw.length > MRPACK_LIMITS.maxUrlLength || !STRICT_HTTPS_URL_RE.test(raw)) {
    throw new MrpackError('下载地址不符合严格 RFC 3986 HTTPS 格式', 'UNSAFE_URL');
  }
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new MrpackError('下载地址无效', 'UNSAFE_URL');
  }
  const host = url.hostname.toLowerCase();
  if (url.protocol !== 'https:' || url.username || url.password || (url.port && url.port !== '443')) {
    throw new MrpackError('下载地址不允许内嵌凭据、明文协议或非标准端口', 'UNSAFE_URL');
  }
  if (!allowedHosts.some((h) => h.toLowerCase() === host)) {
    throw new MrpackError(`不允许的下载地址主机：${host}`, 'UNSAFE_URL');
  }
  return raw;
}

function lstatOrNull(target: string): fs.Stats | null {
  try {
    return fs.lstatSync(target);
  } catch {
    return null;
  }
}

function fold(value: string): string {
  return value.toLowerCase();
}

function sanitizeErrorText(text: string): string {
  return text.replace(/https?:\/\/[^\s"'<>]+/g, (raw) => sanitizeUrlForLog(raw));
}

function toError(err: unknown): Error {
  return err instanceof Error ? err : new Error(String(err));
}

function isCancelled(err: unknown): boolean {
  if (err instanceof MrpackError && err.code === 'CANCELLED') return true;
  return err instanceof Error && /^已取消$/.test(err.message);
}

/** Reuse the CF ZIP path validator plus paths.ts Windows-name checks; return normalized POSIX. */
function safeArchivePath(rawName: string): string {
  if (!rawName || rawName.length > 2048) {
    throw new MrpackError('ZIP 条目名称无效', 'UNSAFE_PATH');
  }
  for (const seg of rawName.replace(/\\/g, '/').split('/')) {
    if (seg === '.' || seg === '..') {
      throw new MrpackError(`ZIP 包含目录穿越或当前目录段：${rawName}`, 'UNSAFE_PATH');
    }
  }
  try {
    const native = safeZipRelativePath(rawName);
    assertRelativeSafe(native);
    return native.split(path.sep).join('/');
  } catch (err) {
    if (err instanceof MrpackError) throw err;
    if (err instanceof PathSafetyError) {
      throw new MrpackError(`ZIP 包含不安全路径：${err.message}`, 'UNSAFE_PATH');
    }
    throw new MrpackError(`ZIP 包含不安全路径：${toError(err).message}`, 'UNSAFE_PATH');
  }
}

interface ZipCounters {
  entries: number;
  totalBytes: number;
  totalCompressedBytes: number;
}

function newZipCounters(): ZipCounters {
  return { entries: 0, totalBytes: 0, totalCompressedBytes: 0 };
}

function checkEntryLimits(entry: yauzl.Entry, counters: ZipCounters): void {
  if (++counters.entries > MRPACK_LIMITS.maxEntries) {
    throw new MrpackError('ZIP 条目过多，疑似压缩炸弹', 'ARCHIVE_LIMIT');
  }
  if (entry.compressionMethod !== 0 && entry.compressionMethod !== 8) {
    throw new MrpackError(`ZIP 条目使用不允许的压缩方式：${entry.fileName}`, 'UNSAFE_ENTRY');
  }
  if (entry.uncompressedSize > MRPACK_LIMITS.maxFileBytes) {
    throw new MrpackError(`ZIP 条目超过单文件大小上限：${entry.fileName}`, 'ARCHIVE_LIMIT');
  }
  if (
    entry.compressedSize > 0 &&
    entry.uncompressedSize > MRPACK_LIMITS.ratioMinUncompressedBytes &&
    entry.uncompressedSize > entry.compressedSize * MRPACK_LIMITS.maxCompressionRatio
  ) {
    throw new MrpackError(`ZIP 压缩比异常，疑似压缩炸弹：${entry.fileName}`, 'ARCHIVE_LIMIT');
  }
  counters.totalBytes += entry.uncompressedSize;
  counters.totalCompressedBytes += entry.compressedSize;
  if (counters.totalBytes > MRPACK_LIMITS.maxTotalUncompressedBytes) {
    throw new MrpackError('ZIP 解压总大小超出限制', 'ARCHIVE_LIMIT');
  }
  if (
    counters.totalCompressedBytes > 0 &&
    counters.totalBytes > MRPACK_LIMITS.totalRatioMinUncompressedBytes &&
    counters.totalBytes > counters.totalCompressedBytes * MRPACK_LIMITS.maxTotalCompressionRatio
  ) {
    throw new MrpackError('ZIP 整体压缩比异常，疑似压缩炸弹', 'ARCHIVE_LIMIT');
  }
}

interface ArchiveFingerprint {
  size: number;
  mtimeMs: number;
  ino: number;
}

function archiveFingerprint(zipPath: string): ArchiveFingerprint {
  const stat = fs.lstatSync(zipPath);
  if (!stat.isFile() || stat.isSymbolicLink()) {
    throw new MrpackError('整合包文件无效或为符号链接', 'INVALID_ARCHIVE');
  }
  if (stat.size > MRPACK_LIMITS.maxArchiveBytes) {
    throw new MrpackError('整合包文件过大', 'ARCHIVE_LIMIT');
  }
  return { size: stat.size, mtimeMs: stat.mtimeMs, ino: stat.ino };
}

function assertSameArchive(zipPath: string, expected: ArchiveFingerprint): void {
  const current = archiveFingerprint(zipPath);
  if (current.size !== expected.size || current.mtimeMs !== expected.mtimeMs || current.ino !== expected.ino) {
    throw new MrpackError('整合包文件在导入过程中发生变化，已中止', 'INVALID_ARCHIVE');
  }
}

interface ZipEntryContext {
  openReadStream(): Promise<NodeJS.ReadableStream>;
}

/** Sequential lazy ZIP scan; closes the archive and destroys an active stream on any error. */
async function scanZip(
  zipPath: string,
  onEntry: (entry: yauzl.Entry, ctx: ZipEntryContext) => Promise<void>,
  signal?: AbortSignal,
): Promise<void> {
  if (signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');
  const zipfile = await new Promise<yauzl.ZipFile>((resolve, reject) => {
    yauzl.open(zipPath, { lazyEntries: true, autoClose: true, validateEntrySizes: true }, (err, zf) => {
      if (err || !zf) reject(err ?? new MrpackError('无法打开 .mrpack ZIP 文件', 'INVALID_ARCHIVE'));
      else resolve(zf);
    });
  });
  let activeStream: NodeJS.ReadableStream | undefined;
  await new Promise<void>((resolve, reject) => {
    let done = false;
    const finish = (err?: Error) => {
      if (done) return;
      done = true;
      try { (activeStream as unknown as { destroy?: () => void } | undefined)?.destroy?.(); } catch { /* ignore */ }
      try { zipfile.close(); } catch { /* ignore */ }
      if (err) reject(err);
      else resolve();
    };
    zipfile.on('error', (e) => {
      if (e instanceof MrpackError) return finish(e);
      const code: MrpackErrorCode = /invalid relative path|absolute path/i.test(e.message) ? 'UNSAFE_PATH' : 'INVALID_ARCHIVE';
      finish(new MrpackError(`ZIP 解析失败：${e.message}`, code));
    });
    zipfile.on('end', () => finish());
    zipfile.on('entry', (entry) => {
      if (done) return;
      if (signal?.aborted) {
        finish(new MrpackError('已取消', 'CANCELLED'));
        return;
      }
      const ctx: ZipEntryContext = {
        openReadStream: () => new Promise<NodeJS.ReadableStream>((res, rej) => {
          zipfile.openReadStream(entry, (err, stream) => {
            if (err || !stream) {
              rej(err ?? new MrpackError('无法读取 ZIP 条目', 'INVALID_ARCHIVE'));
              return;
            }
            activeStream = stream;
            res(stream);
          });
        }),
      };
      void onEntry(entry, ctx).then(
        () => { if (!done) zipfile.readEntry(); },
        (err) => finish(toError(err)),
      );
    });
    zipfile.readEntry();
  });
}

const LAYER_NAMES = ['overrides', 'client-overrides', 'server-overrides'] as const;
type AllLayerName = typeof LAYER_NAMES[number];

interface ScannedLayerEntry {
  zipName: string;
  dest: string;
  layer: AllLayerName;
  size: number;
  compressedSize: number;
  isDirectory: boolean;
}

interface ScanResult {
  manifestRaw: Buffer;
  layers: Record<AllLayerName, ScannedLayerEntry[]>;
  layerDirs: Record<AllLayerName, string[]>;
}

function detectLayer(posixName: string, isDirectory: boolean): { layer: AllLayerName; dest: string } | null {
  for (const layer of LAYER_NAMES) {
    if (posixName.startsWith(`${layer}/`)) {
      return { layer, dest: posixName.slice(layer.length + 1) };
    }
    if (isDirectory && posixName === layer) {
      return { layer, dest: '' };
    }
  }
  return null;
}

function emptyLayers<T>(): Record<AllLayerName, T[]> {
  return { overrides: [], 'client-overrides': [], 'server-overrides': [] };
}

async function readArchiveMetadata(zipPath: string): Promise<ScanResult> {
  archiveFingerprint(zipPath);
  let manifestRaw: Buffer | null = null;
  let manifestCount = 0;
  const counters = newZipCounters();
  const seenArchiveNames = new Set<string>();
  const layers = emptyLayers<ScannedLayerEntry>();
  const layerDirs = emptyLayers<string>();

  await scanZip(zipPath, async (entry, ctx) => {
    checkEntryLimits(entry, counters);
    if (isUnsafeEntryType(entry)) {
      throw new MrpackError(`ZIP 包含符号链接、重解析点或特殊文件：${entry.fileName}`, 'UNSAFE_ENTRY');
    }
    const posix = safeArchivePath(entry.fileName);
    const isDirectory = entry.fileName.endsWith('/') || posix.endsWith('/');
    const nameKey = fold(posix);
    if (seenArchiveNames.has(nameKey)) {
      throw new MrpackError(`ZIP 包含重复条目：${posix}`, 'UNSAFE_ENTRY');
    }
    seenArchiveNames.add(nameKey);

    if (nameKey === fold(MRPACK_INDEX_NAME)) {
      if (isDirectory) throw new MrpackError('modrinth.index.json 不能是目录', 'INVALID_MANIFEST');
      if (++manifestCount > 1) throw new MrpackError('ZIP 包含重复的 modrinth.index.json', 'INVALID_MANIFEST');
      if (entry.uncompressedSize > MRPACK_LIMITS.maxManifestBytes) {
        throw new MrpackError('modrinth.index.json 过大', 'ARCHIVE_LIMIT');
      }
      const stream = await ctx.openReadStream();
      const chunks: Buffer[] = [];
      let bytes = 0;
      const sink = new Writable({
        write(chunk: Buffer, _enc, cb) {
          bytes += chunk.length;
          if (bytes > MRPACK_LIMITS.maxManifestBytes) {
            return cb(new MrpackError('modrinth.index.json 过大', 'ARCHIVE_LIMIT'));
          }
          chunks.push(Buffer.from(chunk));
          cb();
        },
      });
      await pipeline(stream, sink);
      if (bytes !== entry.uncompressedSize) {
        throw new MrpackError('modrinth.index.json 大小校验失败', 'INVALID_ARCHIVE');
      }
      manifestRaw = Buffer.concat(chunks);
      return;
    }

    const layerInfo = detectLayer(posix, isDirectory);
    if (!layerInfo) return;
    if (layerInfo.dest) {
      layers[layerInfo.layer].push({
        zipName: entry.fileName,
        dest: layerInfo.dest,
        layer: layerInfo.layer,
        size: entry.uncompressedSize,
        compressedSize: entry.compressedSize,
        isDirectory,
      });
      if (isDirectory) layerDirs[layerInfo.layer].push(layerInfo.dest);
    }
  });

  if (manifestCount === 0 || manifestRaw === null) {
    throw new MrpackError('整合包缺少根目录 modrinth.index.json', 'INVALID_MANIFEST');
  }
  return { manifestRaw, layers, layerDirs };
}

function parseIndex(raw: Buffer): MrpackIndex {
  let text: string;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(raw);
  } catch {
    throw new MrpackError('modrinth.index.json 必须为 UTF-8 编码', 'INVALID_MANIFEST');
  }
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    throw new MrpackError('modrinth.index.json 不是合法 JSON', 'INVALID_MANIFEST');
  }
  const parsed = MrpackIndexSchema.safeParse(json);
  if (!parsed.success) {
    const first = parsed.error.issues[0];
    throw new MrpackError(
      `modrinth.index.json 格式无效：${first?.path.join('.') || 'root'} ${first?.message ?? ''}`.trim(),
      'INVALID_MANIFEST',
    );
  }
  return parsed.data;
}

const SUPPORTED_LOADERS: Record<string, { loader: Exclude<LoaderType, 'vanilla'>; loaderId: MrpackLoaderId }> = {
  'fabric-loader': { loader: 'fabric', loaderId: 'fabric-loader' },
  forge: { loader: 'forge', loaderId: 'forge' },
  neoforge: { loader: 'neoforge', loaderId: 'neoforge' },
};

function resolveLoader(dependencies: Record<string, string>): MrpackLoader {
  const mcVersion = dependencies.minecraft;
  if (!mcVersion || !SAFE_VERSION_RE.test(mcVersion)) {
    throw new MrpackError('dependencies 必须包含合法的 minecraft 版本', 'INVALID_MANIFEST');
  }
  if ('quilt-loader' in dependencies) {
    throw new MrpackError('当前启动器不支持 Quilt 加载器（quilt-loader）', 'UNSUPPORTED_LOADER');
  }
  const loaderKeys = Object.keys(dependencies).filter((k) => k in SUPPORTED_LOADERS);
  if (loaderKeys.length > 1) {
    throw new MrpackError(`整合包声明了多个加载器：${loaderKeys.join(', ')}，拒绝安装`, 'UNSUPPORTED_LOADER');
  }
  // Unknown keys may designate an unsupported mod loader; never ignore them or
  // misclassify such a pack as vanilla.
  const unknownKeys = Object.keys(dependencies).filter((k) => k !== 'minecraft' && !(k in SUPPORTED_LOADERS));
  if (unknownKeys.length > 0) {
    throw new MrpackError(
      `整合包包含未识别的依赖（可能是未支持的加载器）：${unknownKeys.join(', ')}，拒绝安装`,
      'UNSUPPORTED_LOADER',
    );
  }
  if (loaderKeys.length === 0) {
    // Official .mrpack dependencies may legally contain only `minecraft`: treat as vanilla.
    return { loader: 'vanilla', loaderId: null, loaderVersion: '', gameVersion: mcVersion };
  }
  const loaderId = loaderKeys[0];
  const loaderVersion = dependencies[loaderId];
  if (!SAFE_VERSION_RE.test(loaderVersion)) {
    throw new MrpackError(`加载器版本无效：${loaderId}=${loaderVersion}`, 'INVALID_MANIFEST');
  }
  return {
    ...SUPPORTED_LOADERS[loaderId],
    loaderVersion,
    gameVersion: mcVersion,
  };
}

function classifyFiles(index: MrpackIndex, warnings: string[]): {
  metadata: MrpackMetadata;
  required: MrpackManifestFile[];
  optional: MrpackManifestFile[];
  skipped: MrpackManifestFile[];
} {
  const seen = new Set<string>();
  const files: MrpackManifestFile[] = [];
  const required: MrpackManifestFile[] = [];
  const optional: MrpackManifestFile[] = [];
  const skipped: MrpackManifestFile[] = [];

  for (const raw of index.files) {
    let posix: string;
    try {
      posix = safeArchivePath(raw.path);
    } catch (err) {
      throw new MrpackError(`files[].path 不安全：${toError(err).message}`, 'UNSAFE_PATH');
    }
    const key = fold(posix);
    if (seen.has(key)) {
      throw new MrpackError(`modrinth.index.json 包含重复文件路径：${posix}`, 'INVALID_MANIFEST');
    }
    seen.add(key);

    for (const download of raw.downloads) {
      validateMrpackDownloadUrl(download, MRPACK_FIRST_HOP_HOSTS);
    }

    const clientEnv = raw.env?.client;
    const isOptional = clientEnv === 'optional' || (clientEnv === undefined && raw.optional === true);
    const file: MrpackManifestFile = {
      path: posix,
      hashes: { sha1: raw.hashes.sha1.toLowerCase(), sha512: raw.hashes.sha512.toLowerCase() },
      fileSize: raw.fileSize,
      env: raw.env,
      optional: isOptional,
      downloads: raw.downloads,
    };
    files.push(file);
    if (clientEnv === 'unsupported') {
      skipped.push(file);
      if (raw.env?.server === 'required') warnings.push(`客户端不支持的文件已跳过：${posix}`);
    } else if (isOptional) {
      optional.push(file);
    } else {
      required.push(file);
    }
  }
  return {
    metadata: {
      formatVersion: index.formatVersion,
      game: index.game,
      versionId: index.versionId,
      name: index.name,
      summary: index.summary,
      files,
      dependencies: index.dependencies,
    },
    required,
    optional,
    skipped,
  };
}

/** Validate one override layer internally (duplicates + file/directory conflicts). */
function validateLayerInternally(entries: ScannedLayerEntry[], dirs: string[], label: string): void {
  const files = new Map<string, ScannedLayerEntry>();
  const dirSet = new Set<string>();
  for (const dir of dirs) dirSet.add(fold(dir));
  for (const entry of entries) {
    if (entry.isDirectory) {
      dirSet.add(fold(entry.dest));
      continue;
    }
    const key = fold(entry.dest);
    if (files.has(key)) {
      throw new MrpackError(`${label} 存在重复或 Windows 大小写冲突条目：${entry.dest}`, 'UNSAFE_ENTRY');
    }
    files.set(key, entry);
    let parent = path.posix.dirname(entry.dest);
    while (parent && parent !== '.') {
      dirSet.add(fold(parent));
      parent = path.posix.dirname(parent);
    }
  }
  for (const dir of dirSet) {
    if (files.has(dir)) {
      throw new MrpackError(`${label} 存在文件与目录冲突：${dir}`, 'UNSAFE_ENTRY');
    }
  }
}

function buildOverridesInfo(scan: ScanResult, manifestFiles: MrpackManifestFile[]): MrpackOverridesInfo {
  validateLayerInternally(scan.layers['server-overrides'], scan.layerDirs['server-overrides'], 'server-overrides');
  validateLayerInternally(scan.layers.overrides, scan.layerDirs.overrides, 'overrides');
  validateLayerInternally(scan.layers['client-overrides'], scan.layerDirs['client-overrides'], 'client-overrides');

  const effective = new Map<string, MrpackOverrideEntry>();
  const foldedToExact = new Map<string, string>();
  const overriddenByClient: string[] = [];
  const addEntries = (layer: MrpackLayerName) => {
    for (const raw of scan.layers[layer]) {
      if (raw.isDirectory) continue;
      const key = fold(raw.dest);
      const existingExact = foldedToExact.get(key);
      if (existingExact !== undefined) {
        if (existingExact !== raw.dest) {
          throw new MrpackError(`overrides 与 client-overrides 存在 Windows 大小写冲突：${raw.dest}`, 'UNSAFE_ENTRY');
        }
        if (layer === 'client-overrides') {
          effective.set(raw.dest, {
            path: raw.dest,
            layer,
            size: raw.size,
            compressedSize: raw.compressedSize,
          });
          overriddenByClient.push(raw.dest);
        }
        continue;
      }
      foldedToExact.set(key, raw.dest);
      effective.set(raw.dest, {
        path: raw.dest,
        layer,
        size: raw.size,
        compressedSize: raw.compressedSize,
      });
    }
  };
  addEntries('overrides');
  addEntries('client-overrides');

  // File/directory conflicts across downloaded files and all applied override layers.
  const allFiles = new Map<string, string>();
  const allDirs = new Set<string>();
  const addFilePath = (p: string, label: string) => {
    const key = fold(p);
    const prev = allFiles.get(key);
    if (prev && prev !== p) {
      throw new MrpackError(`安装内容存在 Windows 大小写冲突：${prev} / ${p}（${label}）`, 'UNSAFE_ENTRY');
    }
    allFiles.set(key, p);
    let parent = path.posix.dirname(p);
    while (parent && parent !== '.') {
      allDirs.add(fold(parent));
      parent = path.posix.dirname(parent);
    }
  };
  for (const file of manifestFiles) addFilePath(file.path, 'modrinth.index.json');
  for (const entry of effective.values()) addFilePath(entry.path, entry.layer);
  for (const layer of ['overrides', 'client-overrides'] as const) {
    for (const dir of scan.layerDirs[layer]) allDirs.add(fold(dir));
  }
  for (const dir of allDirs) {
    if (allFiles.has(dir)) {
      throw new MrpackError(`安装内容存在文件与目录冲突：${dir}`, 'UNSAFE_ENTRY');
    }
  }

  const entries = [
    ...[...effective.values()].filter((e) => e.layer === 'overrides'),
    ...[...effective.values()].filter((e) => e.layer === 'client-overrides'),
  ];
  const present = (name: AllLayerName): boolean =>
    scan.layers[name].length > 0 || scan.layerDirs[name].length > 0;

  return {
    common: present('overrides') ? 'overrides' : null,
    client: present('client-overrides') ? 'client-overrides' : null,
    server: present('server-overrides') ? 'server-overrides' : null,
    priority: ['overrides', 'client-overrides'],
    entries,
    overriddenByClient: [...new Set(overriddenByClient)],
    ignoredServerEntries: scan.layers['server-overrides'].filter((e) => !e.isDirectory).length,
    effectiveFileCount: entries.length,
  };
}

/** Inspect a local .mrpack without any network access. */
export async function inspectMrpack(zipPath: string): Promise<MrpackInspection> {
  const scan = await readArchiveMetadata(zipPath);
  const index = parseIndex(scan.manifestRaw);
  const warnings: string[] = [];
  const loader = resolveLoader(index.dependencies);
  const classified = classifyFiles(index, warnings);
  const overrides = buildOverridesInfo(scan, classified.metadata.files);
  return {
    filePath: path.resolve(zipPath),
    metadata: classified.metadata,
    loader,
    requiredFiles: classified.required,
    optionalFiles: classified.optional,
    skippedFiles: classified.skipped,
    warnings,
    overrides,
  };
}

/** Production downloader: downloadFile enforces SHA-1, size and every-hop host restrictions. */
export function createHttpMrpackDownloader(): MrpackDownloader {
  return async (req) => {
    const validated = validateMrpackDownloadUrl(req.url, MRPACK_FIRST_HOP_HOSTS);
    const firstHopHost = new URL(validated).hostname;
    await downloadFile({
      url: validated,
      dest: req.dest,
      expectedSha1: req.expectedSha1,
      expectedSize: req.expectedSize,
      allowedHosts: [...allowedRedirectHostsForFirstHop(firstHopHost)],
      signal: req.signal,
      onProgress: req.onProgress,
      retries: 2,
      context: req.context ?? '下载整合包文件',
      maxBytes: MRPACK_LIMITS.maxDownloadFileBytes,
    });
  };
}

function assertSafeDirectoryChain(root: string, targetDir: string, createdDirs: string[]): void {
  const absRoot = path.resolve(root);
  const rel = path.relative(absRoot, path.resolve(targetDir));
  if (rel.startsWith('..') || path.isAbsolute(rel)) {
    throw new MrpackError('解压目标超出允许目录', 'UNSAFE_PATH');
  }
  let current = absRoot;
  for (const seg of rel ? rel.split(path.sep) : []) {
    current = path.join(current, seg);
    const stat = lstatOrNull(current);
    if (!stat) {
      fs.mkdirSync(current);
      createdDirs.push(current);
    } else if (!stat.isDirectory() || stat.isSymbolicLink()) {
      throw new MrpackError(`目标目录包含符号链接或非目录：${rel}`, 'UNSAFE_PATH');
    }
  }
}

async function verifyDownloadedFile(dest: string, file: MrpackManifestFile): Promise<void> {
  const stat = lstatOrNull(dest);
  if (!stat || stat.isSymbolicLink() || !stat.isFile()) {
    throw new MrpackError(`下载结果不是普通文件：${file.path}`, 'INTEGRITY_MISMATCH');
  }
  if (stat.nlink > 1) {
    throw new MrpackError(`下载结果存在硬链接：${file.path}`, 'INTEGRITY_MISMATCH');
  }
  if (stat.size !== file.fileSize) {
    throw new MrpackError(`文件大小校验失败（期望 ${file.fileSize}，实际 ${stat.size}）：${file.path}`, 'INTEGRITY_MISMATCH');
  }
  const sha1 = crypto.createHash('sha1');
  const sha512 = crypto.createHash('sha512');
  let bytes = 0;
  const limiter = new Transform({
    transform(chunk: Buffer, _enc, cb) {
      bytes += chunk.length;
      if (bytes > MRPACK_LIMITS.maxDownloadFileBytes) {
        return cb(new MrpackError('下载文件超出大小上限', 'ARCHIVE_LIMIT'));
      }
      sha1.update(chunk);
      sha512.update(chunk);
      cb(null, chunk);
    },
  });
  await pipeline(fs.createReadStream(dest), limiter, new Writable({
    write(_chunk: Buffer, _enc, cb) { cb(); },
  }));
  if (bytes !== file.fileSize) {
    throw new MrpackError(`文件大小校验失败：${file.path}`, 'INTEGRITY_MISMATCH');
  }
  const actualSha1 = sha1.digest('hex');
  const actualSha512 = sha512.digest('hex');
  if (actualSha1 !== file.hashes.sha1 || actualSha512 !== file.hashes.sha512) {
    throw new MrpackError(`SHA-1 或 SHA-512 校验失败：${file.path}`, 'INTEGRITY_MISMATCH');
  }
}

async function downloadManifestFiles(
  files: MrpackManifestFile[],
  workDir: string,
  opts: { signal?: AbortSignal; downloader: MrpackDownloader; onProgress?: (p: MrpackProgress) => void },
): Promise<number> {
  let totalBytes = 0;
  const expectedTotalBytes = files.reduce((n, f) => n + f.fileSize, 0);
  for (const file of files) {
    if (opts.signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');
    let dest: string;
    try {
      dest = resolveWithin(workDir, ...file.path.split('/'));
      assertSafeDirectoryChain(workDir, path.dirname(dest), []);
    } catch (err) {
      throw new MrpackError(`目标路径不安全：${file.path}（${toError(err).message}）`, 'UNSAFE_PATH');
    }
    let lastErr: Error | undefined;
    for (const url of file.downloads) {
      if (opts.signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');
      const firstHopHost = new URL(url).hostname;
      const allowedHosts = allowedRedirectHostsForFirstHop(firstHopHost);
      try { fs.unlinkSync(dest); } catch { /* ignore */ }
      try {
        await opts.downloader({
          url,
          dest,
          expectedSha1: file.hashes.sha1,
          expectedSha512: file.hashes.sha512,
          expectedSize: file.fileSize,
          allowedHosts,
          signal: opts.signal,
          onProgress: (done, _total) => opts.onProgress?.({
            phase: 'download',
            done: totalBytes + done,
            total: expectedTotalBytes,
            path: file.path,
          }),
          context: `下载 ${file.path}`,
        });
        await verifyDownloadedFile(dest, file);
        totalBytes += file.fileSize;
        opts.onProgress?.({ phase: 'download', done: totalBytes, total: expectedTotalBytes, path: file.path });
        lastErr = undefined;
        break;
      } catch (err) {
        try { fs.unlinkSync(dest); } catch { /* ignore */ }
        if (isCancelled(err)) throw new MrpackError('已取消', 'CANCELLED');
        lastErr = toError(err);
      }
    }
    if (lastErr) {
      const code = lastErr instanceof MrpackError && lastErr.code === 'INTEGRITY_MISMATCH'
        ? 'INTEGRITY_MISMATCH'
        : 'DOWNLOAD_FAILED';
      throw new MrpackError(
        `文件 ${file.path} 下载失败（已尝试 ${file.downloads.length} 个候选地址）：${sanitizeErrorText(lastErr.message)}`,
        code,
      );
    }
  }
  return totalBytes;
}

async function extractLayer(
  zipPath: string,
  layer: MrpackLayerName,
  workDir: string,
  effectiveEntries: MrpackOverrideEntry[],
  signal?: AbortSignal,
  onProgress?: (p: MrpackProgress) => void,
): Promise<number> {
  const wanted = new Set(effectiveEntries.filter((e) => e.layer === layer).map((e) => e.path));
  if (wanted.size === 0) return 0;
  const counters = newZipCounters();
  let extracted = 0;

  await scanZip(zipPath, async (entry, ctx) => {
    checkEntryLimits(entry, counters);
    if (isUnsafeEntryType(entry)) {
      throw new MrpackError(`ZIP 包含符号链接、重解析点或特殊文件：${entry.fileName}`, 'UNSAFE_ENTRY');
    }
    const posix = safeArchivePath(entry.fileName);
    const info = detectLayer(posix, entry.fileName.endsWith('/') || posix.endsWith('/'));
    if (!info || info.layer !== layer || !info.dest || !wanted.has(info.dest)) return;

    let dest: string;
    try {
      dest = resolveWithin(workDir, ...info.dest.split('/'));
      assertSafeDirectoryChain(workDir, path.dirname(dest), []);
    } catch (err) {
      throw new MrpackError(`覆盖文件路径不安全：${info.dest}（${toError(err).message}）`, 'UNSAFE_PATH');
    }
    const existing = lstatOrNull(dest);
    if (existing) {
      if (existing.isSymbolicLink() || !existing.isFile() || existing.nlink > 1) {
        throw new MrpackError(`覆盖目标为符号链接、硬链接或非普通文件，拒绝写入：${info.dest}`, 'UNSAFE_PATH');
      }
    }
    const tmp = `${dest}.${crypto.randomBytes(6).toString('hex')}.mrpackpart`;
    let bytes = 0;
    const stream = await ctx.openReadStream();
    const limiter = new Transform({
      transform(chunk: Buffer, _enc, cb) {
        bytes += chunk.length;
        if (bytes > MRPACK_LIMITS.maxFileBytes || counters.totalBytes > MRPACK_LIMITS.maxTotalUncompressedBytes) {
          return cb(new MrpackError('解压数据超出大小限制', 'ARCHIVE_LIMIT'));
        }
        cb(null, chunk);
      },
    });
    try {
      const out = fs.createWriteStream(tmp, { flags: 'wx', mode: 0o600 });
      await pipeline(stream, limiter, out);
      if (bytes !== entry.uncompressedSize) {
        throw new MrpackError(`ZIP 条目大小校验失败：${info.dest}`, 'INVALID_ARCHIVE');
      }
      const after = lstatOrNull(dest);
      if (after?.isSymbolicLink() || (after && (after.nlink > 1 || !after.isFile()))) {
        throw new MrpackError(`覆盖目标为符号链接、硬链接或非普通文件，拒绝写入：${info.dest}`, 'UNSAFE_PATH');
      }
      fs.renameSync(tmp, dest);
      extracted++;
      onProgress?.({ phase: 'overrides', done: extracted, total: wanted.size, path: info.dest });
    } catch (err) {
      try { fs.unlinkSync(tmp); } catch { /* ignore */ }
      throw err;
    }
  }, signal);

  return extracted;
}

function assertCleanTargetDir(targetDir: string): string {
  const abs = path.resolve(targetDir);
  const parent = path.dirname(abs);
  const parentStat = lstatOrNull(parent);
  if (!parentStat || !parentStat.isDirectory() || parentStat.isSymbolicLink()) {
    throw new MrpackError('目标目录的父目录不存在、不是目录或为符号链接', 'TARGET_NOT_EMPTY');
  }
  let safeTarget: string;
  try {
    safeTarget = resolveWithin(parent, path.basename(abs));
  } catch (err) {
    throw new MrpackError(`目标目录不安全：${toError(err).message}`, 'UNSAFE_PATH');
  }
  const existing = lstatOrNull(safeTarget);
  if (existing) {
    if (existing.isSymbolicLink() || !existing.isDirectory()) {
      throw new MrpackError('目标目录已存在，且不是普通空目录', 'TARGET_NOT_EMPTY');
    }
    try {
      if (fs.readdirSync(safeTarget).length > 0) {
        throw new MrpackError('目标目录已存在且非空，拒绝覆盖用户数据', 'TARGET_NOT_EMPTY');
      }
    } catch (err) {
      if (err instanceof MrpackError) throw err;
      throw new MrpackError('无法读取目标目录', 'IO_ERROR');
    }
  }
  return safeTarget;
}

/**
 * fs.renameSync cannot move a directory across filesystems (EXDEV). Checking
 * device IDs before commit avoids removing an existing empty target at all.
 */
function assertSameFilesystem(workDir: string, target: string): void {
  const stageDev = fs.statSync(workDir).dev;
  const targetDev = fs.statSync(path.dirname(target)).dev;
  if (stageDev !== targetDev) {
    throw new MrpackError(
      `staging 目录 (${path.dirname(workDir)}) 与目标目录 (${target}) 位于不同文件系统，无法原子提交；请将 stagingRoot 设置在目标父目录所在文件系统`,
      'IO_ERROR',
    );
  }
}

function selectOptionalFiles(
  inspection: MrpackInspection,
  selected: readonly string[] | undefined,
): MrpackManifestFile[] {
  const requested = selected ?? [];
  if (!Array.isArray(requested)) {
    throw new MrpackError('selectedOptionalPaths 必须是路径数组', 'INVALID_OPTION');
  }
  const byPath = new Map(inspection.optionalFiles.map((f) => [f.path, f]));
  const chosen = new Map<string, MrpackManifestFile>();
  for (const raw of requested) {
    if (typeof raw !== 'string' || !byPath.has(raw)) {
      throw new MrpackError(`未知的可选文件路径：${String(raw)}`, 'INVALID_OPTION');
    }
    chosen.set(raw, byPath.get(raw)!);
  }
  return [...chosen.values()];
}

/** Explicitly start an .mrpack install into a new/empty directory with full rollback. */
export async function importMrpack(
  zipPath: string,
  options: ImportMrpackOptions,
): Promise<MrpackImportResult> {
  const fingerprint = archiveFingerprint(zipPath);
  const inspection = await inspectMrpack(zipPath);
  assertSameArchive(zipPath, fingerprint);
  const target = assertCleanTargetDir(options.targetDir);
  const extraFiles = selectOptionalFiles(inspection, options.selectedOptionalPaths);
  const signal = options.signal;
  if (signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');

  const stageParent = options.stagingRoot ? path.resolve(options.stagingRoot) : path.dirname(target);
  const parentStat = lstatOrNull(stageParent);
  if (!parentStat || !parentStat.isDirectory() || parentStat.isSymbolicLink()) {
    throw new MrpackError('staging 父目录不存在、不是目录或为符号链接', 'IO_ERROR');
  }
  const stageRoot = fs.mkdtempSync(path.join(stageParent, '.mrpack-stage-'));
  if (!isSubpath(fs.realpathSync(stageParent), fs.realpathSync(stageRoot))) {
    fs.rmSync(stageRoot, { recursive: true, force: true });
    throw new MrpackError('staging 目录超出允许范围', 'UNSAFE_PATH');
  }
  const workDir = path.join(stageRoot, 'work');

  try {
    fs.mkdirSync(workDir);
    // Phase 1: download required (+ explicitly selected optional) files into isolated staging.
    const downloadFiles = [...inspection.requiredFiles, ...extraFiles];
    const totalDownloadBytes = await downloadManifestFiles(downloadFiles, workDir, {
      signal,
      downloader: options.downloader ?? createHttpMrpackDownloader(),
      onProgress: options.onProgress,
    });

    // Phase 2: apply common overrides, then client-overrides (client layer wins).
    assertSameArchive(zipPath, fingerprint);
    let appliedOverrides = 0;
    appliedOverrides += await extractLayer(zipPath, 'overrides', workDir, inspection.overrides.entries, signal, options.onProgress);
    assertSameArchive(zipPath, fingerprint);
    appliedOverrides += await extractLayer(zipPath, 'client-overrides', workDir, inspection.overrides.entries, signal, options.onProgress);
    if (appliedOverrides !== inspection.overrides.effectiveFileCount) {
      throw new MrpackError('覆盖层文件数量与检查结果不一致', 'INVALID_ARCHIVE');
    }
    options.onProgress?.({ phase: 'commit', done: 1, total: 1 });

    // Phase 3: final check then atomic commit of the staging directory.
    if (signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');
    assertSameFilesystem(workDir, target);
    let removedEmptyTarget = false;
    try {
      const beforeCommit = lstatOrNull(target);
      if (beforeCommit) {
        if (beforeCommit.isSymbolicLink() || !beforeCommit.isDirectory() || fs.readdirSync(target).length > 0) {
          throw new MrpackError('目标目录在导入期间已发生变化且非空，拒绝覆盖', 'TARGET_NOT_EMPTY');
        }
        fs.rmdirSync(target);
        removedEmptyTarget = true;
      }
      if (signal?.aborted) throw new MrpackError('已取消', 'CANCELLED');
      fs.renameSync(workDir, target);
      removedEmptyTarget = false;
    } catch (err) {
      // Restore the pre-existing empty target only when it is still absent;
      // never overwrite a concurrent user file/directory created at that path.
      if (removedEmptyTarget && !lstatOrNull(target)) {
        try { fs.mkdirSync(target); } catch { /* ignore: target appeared concurrently */ }
      }
      if (err instanceof MrpackError) throw err;
      throw new MrpackError(`提交目录失败：${toError(err).message}`, 'IO_ERROR');
    }
    return {
      inspection,
      targetDir: target,
      installedFiles: downloadFiles,
      optionalInstalled: extraFiles.map((f) => f.path),
      appliedOverrides,
      totalDownloadBytes,
    };
  } catch (err) {
    if (isCancelled(err)) throw new MrpackError('已取消', 'CANCELLED');
    if (err instanceof MrpackError) throw err;
    throw new MrpackError(`导入失败：${toError(err).message}`, 'IO_ERROR');
  } finally {
    // Complete rollback: staging only; target is untouched on any failure.
    try { fs.rmSync(stageRoot, { recursive: true, force: true }); } catch { /* ignore */ }
  }
}
