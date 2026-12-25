import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import axios, { type AxiosRequestConfig, type AxiosResponse } from 'axios';
import yauzl from 'yauzl';
import type { JavaInfo } from '../../shared/types';
import {
  downloadFile as defaultDownloadFile,
  type DownloadOptions,
  type DownloadResult,
} from '../http';
import { assertRelativeSafe, ensureDir, resolveWithin, type DataRoots } from '../paths';
import type { TaskContext } from '../tasks';
import { inspectJava as defaultInspectJava } from './java';

/** Official Eclipse Adoptium binary metadata API (v3). */
export const ADOPTIUM_API_ORIGIN = 'https://api.adoptium.net';
export const ADOPTIUM_API_HOST = 'api.adoptium.net';

/**
 * Only official Adoptium API and GitHub release-asset hosts are allowed.
 * GitHub asset downloads commonly redirect to one of the CDN hosts below;
 * every hop is checked against this list by the HTTP downloader.
 */
export const OFFICIAL_DISTRIBUTION_HOSTS = Object.freeze([
  'api.adoptium.net',
  'github.com',
  'objects.githubusercontent.com',
  'github-releases.githubusercontent.com',
  'release-assets.githubusercontent.com',
]);

const SHA256_RE = /^[a-fA-F0-9]{64}$/;
/** Known stable official Vendor enum value; no unverified aliases are accepted. */
const ADOPTIUM_VENDOR = 'eclipse';
const ADOPTIUM_API_V3_ASSETS_RE = /^\/v3\/assets\/latest\/\d+\/hotspot\/?$/;
const ADOPTIUM_METADATA_MAX_BYTES = 4 * 1024 * 1024;
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MIN_JAVA_MAJOR = 8;
const MAX_JAVA_MAJOR = 30;

function assetPathPattern(major: number): RegExp {
  return new RegExp(`^/adoptium/temurin${major}-binaries/releases/download/`, 'i');
}

function releasePagePattern(major: number): RegExp {
  return new RegExp(`^/adoptium/temurin${major}-binaries/releases/tag/`, 'i');
}

export interface RuntimeLimits {
  maxDownloadBytes: number;
  maxEntryBytes: number;
  maxTotalUncompressedBytes: number;
  maxEntries: number;
}

/** Conservative defaults for a Windows x64 Temurin JRE/JDK zip. */
export const DEFAULT_RUNTIME_LIMITS: Readonly<RuntimeLimits> = Object.freeze({
  maxDownloadBytes: 600 * 1024 * 1024,
  maxEntryBytes: 300 * 1024 * 1024,
  maxTotalUncompressedBytes: 1024 * 1024 * 1024,
  maxEntries: 20_000,
});

export type RuntimeImageType = 'jre' | 'jdk';

export interface RuntimeRelease {
  major: number;
  version: string;
  imageType: RuntimeImageType;
  os: 'windows';
  architecture: 'x64';
  vendor: 'eclipse';
  format: 'zip';
  checksumType: 'sha256';
  sha256: string;
  size: number;
  url: string;
  fileName?: string;
}

/** Injectable test seams; defaults use the existing HTTP and Java inspectors. */
export interface RuntimeAdapter {
  getJson: (
    url: string,
    opts?: { signal?: AbortSignal; timeout?: number; context?: string; allowedHosts?: readonly string[] },
  ) => Promise<unknown>;
  downloadFile: (opts: DownloadOptions) => Promise<DownloadResult>;
  inspectJava: (binPath: string, source: JavaInfo['source']) => Promise<JavaInfo | null>;
}

export interface RuntimeRequest {
  /** Required Java feature major (e.g. 8, 17, 21). */
  major: number;
  /** Preferred image type; 'jre' by default, with official-API-only JDK fallback. */
  imageType?: RuntimeImageType;
  /** Reuse a managed runtime whose major is newer than requested. Default true. */
  allowNewerMajor?: boolean;
  /** Allow selecting a JDK when the official API has no JRE for this major. Default true. */
  allowJdkFallback?: boolean;
  /** Skip reuse and install a fresh managed runtime. Default false. */
  forceInstall?: boolean;
  adapter?: Partial<RuntimeAdapter>;
  /** Production is Windows x64 only; other values exist for fixture simulation. */
  platform?: NodeJS.Platform;
  architecture?: string;
  limits?: Partial<RuntimeLimits>;
  extractionProgress?: (done: number, total: number) => void;
}

export interface RuntimeResolution {
  /** Verified managed Java; source is always 'common' (existing shared JavaInfo union). */
  java: JavaInfo;
  javaPath: string;
  major: number;
  version: string;
  architecture: 'x64';
  imageType: RuntimeImageType;
  installDir: string;
  /** True when an already installed valid managed runtime was reused. */
  reused: boolean;
  /** Metadata of the release used for a fresh install; absent on reuse. */
  release?: RuntimeRelease;
}

export interface RuntimeExtractionResult {
  entries: number;
  files: number;
  bytes: number;
}

export class RuntimeProvisionError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.name = 'RuntimeProvisionError';
    this.code = code;
  }
}

export class RuntimeMetadataError extends RuntimeProvisionError {
  constructor(message: string) {
    super('METADATA_INVALID', message);
    this.name = 'RuntimeMetadataError';
  }
}

/** Official API returned 404 for the requested image type: no assets, not a security/malformed error. */
export class RuntimeNoAssetError extends RuntimeProvisionError {
  constructor(message = '官方 API 未提供该版本资产（HTTP 404）') {
    super('NO_ASSET', message);
    this.name = 'RuntimeNoAssetError';
  }
}

export class RuntimeIntegrityError extends RuntimeProvisionError {
  constructor(message: string) {
    super('INTEGRITY_FAILED', message);
    this.name = 'RuntimeIntegrityError';
  }
}

export class RuntimeSecurityError extends RuntimeProvisionError {
  constructor(message: string) {
    super('SECURITY_REJECTED', message);
    this.name = 'RuntimeSecurityError';
  }
}

export class RuntimeExtractionError extends RuntimeProvisionError {
  constructor(message: string) {
    super('EXTRACTION_FAILED', message);
    this.name = 'RuntimeExtractionError';
  }
}

/** Message is exactly '已取消' so TaskManager finalizes the task as cancelled. */
export class RuntimeCancelledError extends RuntimeProvisionError {
  constructor() {
    super('CANCELLED', '已取消');
    this.name = 'RuntimeCancelledError';
  }
}

function throwIfCancelled(signal?: AbortSignal): void {
  if (signal?.aborted) throw new RuntimeCancelledError();
}

/** Normalize cancellation from the default HTTP adapter to RuntimeCancelledError. */
async function asCancellable<T>(promise: Promise<T>, signal?: AbortSignal): Promise<T> {
  try {
    return await promise;
  } catch (err) {
    if (signal?.aborted) throw new RuntimeCancelledError();
    throw err;
  }
}

function clampLimits(overrides?: Partial<RuntimeLimits>): RuntimeLimits {
  if (!overrides) return { ...DEFAULT_RUNTIME_LIMITS };
  const clamp = (value: number | undefined, cap: number): number => {
    if (value === undefined) return cap;
    if (!Number.isSafeInteger(value) || value <= 0) {
      throw new RuntimeProvisionError('LIMITS_INVALID', '运行时资源上限无效');
    }
    return Math.min(value, cap);
  };
  return {
    maxDownloadBytes: clamp(overrides.maxDownloadBytes, DEFAULT_RUNTIME_LIMITS.maxDownloadBytes),
    maxEntryBytes: clamp(overrides.maxEntryBytes, DEFAULT_RUNTIME_LIMITS.maxEntryBytes),
    maxTotalUncompressedBytes: clamp(
      overrides.maxTotalUncompressedBytes,
      DEFAULT_RUNTIME_LIMITS.maxTotalUncompressedBytes,
    ),
    maxEntries: clamp(overrides.maxEntries, DEFAULT_RUNTIME_LIMITS.maxEntries),
  };
}

/**
 * Scoped official Adoptium metadata request. http.ts does not expose allowedHosts,
 * so this pins the expected host/path, disables redirects, caps the response at
 * 4 MiB and honors caller cancellation without modifying the shared HTTP adapter.
 */
async function defaultAdoptiumGetJson(
  url: string,
  opts?: { signal?: AbortSignal; timeout?: number; context?: string; allowedHosts?: readonly string[] },
): Promise<unknown> {
  throwIfCancelled(opts?.signal);
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new RuntimeMetadataError('Eclipse Adoptium 官方元数据地址无效');
  }
  if (
    parsed.protocol !== 'https:' || parsed.hostname.toLowerCase() !== ADOPTIUM_API_HOST ||
    parsed.username || parsed.password || parsed.hash || !ADOPTIUM_API_V3_ASSETS_RE.test(parsed.pathname)
  ) {
    throw new RuntimeSecurityError(`官方元数据请求主机或路径不受信任：${parsed.hostname}${parsed.pathname}`);
  }
  if (opts?.allowedHosts && !opts.allowedHosts.some((h) => h.toLowerCase() === ADOPTIUM_API_HOST)) {
    throw new RuntimeSecurityError(`官方元数据请求主机不在白名单内：${ADOPTIUM_API_HOST}`);
  }
  const timeout = opts?.timeout ?? 20_000;
  const deadline = opts?.signal
    ? AbortSignal.any([opts.signal, AbortSignal.timeout(timeout)])
    : AbortSignal.timeout(timeout);
  const cfg: AxiosRequestConfig = {
    url: parsed.toString(),
    method: 'GET',
    headers: { Accept: 'application/json' },
    signal: deadline,
    timeout,
    responseType: 'json',
    maxRedirects: 0,
    maxContentLength: ADOPTIUM_METADATA_MAX_BYTES,
    validateStatus: () => true,
  };
  let res: AxiosResponse;
  try {
    res = await axios.request(cfg);
  } catch (err) {
    if (opts?.signal?.aborted) throw new RuntimeCancelledError();
    throw new RuntimeProvisionError(
      'METADATA_REQUEST_FAILED',
      `获取 Eclipse Adoptium 官方元数据失败：${err instanceof Error ? err.message : String(err)}`,
    );
  }
  if (opts?.signal?.aborted) throw new RuntimeCancelledError();
  if (REDIRECT_STATUSES.has(res.status)) {
    throw new RuntimeSecurityError('官方元数据响应要求重定向，已拒绝跨源跳转');
  }
  if (res.status === 404) throw new RuntimeNoAssetError();
  if (res.status < 200 || res.status >= 300) {
    throw new RuntimeProvisionError(
      'METADATA_REQUEST_FAILED',
      `获取 Eclipse Adoptium 官方元数据失败（HTTP ${res.status}）`,
    );
  }
  return res.data as unknown;
}

function resolveAdapter(custom?: Partial<RuntimeAdapter>): RuntimeAdapter {
  return {
    getJson: custom?.getJson ?? defaultAdoptiumGetJson,
    downloadFile: custom?.downloadFile ?? defaultDownloadFile,
    inspectJava: custom?.inspectJava ?? defaultInspectJava,
  };
}

function assertFeatureMajor(major: number): void {
  if (!Number.isSafeInteger(major) || major < MIN_JAVA_MAJOR || major > MAX_JAVA_MAJOR) {
    throw new RuntimeMetadataError(`不支持的 Java 主版本号：${String(major)}`);
  }
}

function assertImageType(imageType: RuntimeImageType): void {
  if (imageType !== 'jre' && imageType !== 'jdk') {
    throw new RuntimeMetadataError(`不支持的 Java 镜像类型：${String(imageType)}`);
  }
}

/** Build the official Adoptium v3 latest-assets query for Windows x64 Temurin builds. */
export function adoptiumAssetsUrl(major: number, imageType: RuntimeImageType = 'jre'): string {
  assertFeatureMajor(major);
  assertImageType(imageType);
  const url = new URL(`${ADOPTIUM_API_ORIGIN}/v3/assets/latest/${major}/hotspot`);
  url.searchParams.set('vendor', 'eclipse');
  url.searchParams.set('os', 'windows');
  url.searchParams.set('architecture', 'x64');
  url.searchParams.set('image_type', imageType);
  return url.toString();
}

function assertOfficialUrl(raw: string, pathPattern: RegExp, label: string): URL {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new RuntimeMetadataError(`${label}地址无效`);
  }
  if (url.protocol !== 'https:' || url.username || url.password || url.hash || url.search) {
    throw new RuntimeSecurityError(`${label}必须使用无凭据、无查询参数的 HTTPS 官方地址`);
  }
  if (!OFFICIAL_DISTRIBUTION_HOSTS.includes(url.hostname.toLowerCase())) {
    throw new RuntimeSecurityError(`${label}主机不在官方白名单内：${url.hostname}`);
  }
  if (!pathPattern.test(url.pathname)) {
    throw new RuntimeSecurityError(`${label}路径不是 Eclipse Adoptium 官方发布路径`);
  }
  return url;
}

function majorFromVersion(text: unknown): number | null {
  if (typeof text !== 'string') return null;
  const match = text.trim().match(/^(\d+)(?:[._+-]|$)/);
  if (!match) return null;
  const major = Number(match[1]);
  return Number.isSafeInteger(major) && major > 0 ? major : null;
}

function asRecord(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new RuntimeMetadataError(`${label}格式无效`);
  }
  return value as Record<string, unknown>;
}

function decodePathSegment(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    throw new RuntimeSecurityError('官方地址包含无效的路径编码');
  }
}

function officialReleaseTag(url: URL): string {
  const parts = url.pathname.split('/').filter(Boolean);
  // /adoptium/temurin<N>-binaries/releases/{download|tag}/<tag>[/<file>]
  if (parts.length < 5 || parts[2] !== 'releases' || (parts[3] !== 'download' && parts[3] !== 'tag')) {
    throw new RuntimeSecurityError('官方发布路径格式无效');
  }
  return decodePathSegment(parts[4]);
}

function versionMatchesOpenjdk(semver: string, openjdkVersion: string, major: number): boolean {
  if (majorFromVersion(semver) !== major) return false;
  if (numericVersion(semver) !== numericVersion(openjdkVersion)) return false;
  const semverBuild = semver.match(/\+(\d+)/)?.[1];
  const openjdkBuild = openjdkVersion.match(/(?:\+|-b)(\d+)/)?.[1];
  return !(semverBuild && openjdkBuild && Number(semverBuild) !== Number(openjdkBuild));
}

/**
 * Strictly validate one official Adoptium v3 BinaryAssetView entry.
 * Official schema: asset.{binary, release_name, release_link, vendor, version}
 * with binary.{os, architecture, image_type, jvm_impl, heap_size, project, package}
 * and package.{name, link, size, checksum, checksum_link?, ...}; version is
 * VersionData {major, semver, openjdk_version, ...} and checksum is always SHA-256.
 * Throws RuntimeSecurityError or RuntimeMetadataError on any untrusted host/path,
 * wrong OS/arch/major/type, inconsistent name/path/version, bad checksum/size
 * or malformed metadata. binary.installer is intentionally ignored: only portable
 * zip packages are provisioned (JDK fallback covers JDK-only distributions).
 */
export function validateAdoptiumAsset(
  raw: unknown,
  opts: { major: number; imageType: RuntimeImageType; limits?: Partial<RuntimeLimits> },
): RuntimeRelease {
  const limits = clampLimits(opts.limits);
  assertFeatureMajor(opts.major);
  assertImageType(opts.imageType);
  const asset = asRecord(raw, 'Adoptium 资产');
  const binary = asRecord(asset.binary, 'binary');
  const pkg = asRecord(binary.package, 'binary.package');
  const versionData = asRecord(asset.version, 'version');

  const os = typeof binary.os === 'string' ? binary.os.toLowerCase() : '';
  const architecture = typeof binary.architecture === 'string' ? binary.architecture.toLowerCase() : '';
  const imageType = typeof binary.image_type === 'string' ? binary.image_type.toLowerCase() : '';
  const jvmImpl = typeof binary.jvm_impl === 'string' ? binary.jvm_impl.toLowerCase() : '';
  const project = typeof binary.project === 'string' ? binary.project.toLowerCase() : '';
  const vendor = typeof asset.vendor === 'string' ? asset.vendor.toLowerCase() : '';
  if (os !== 'windows') throw new RuntimeMetadataError(`运行时操作系统不匹配：${os || '缺失'}`);
  if (architecture !== 'x64') throw new RuntimeMetadataError(`运行时架构不匹配：${architecture || '缺失'}`);
  if (imageType !== opts.imageType) {
    throw new RuntimeMetadataError(`运行时镜像类型不匹配：期望 ${opts.imageType}，实际 ${imageType || '缺失'}`);
  }
  if (jvmImpl !== 'hotspot') throw new RuntimeMetadataError(`运行时 JVM 实现不匹配：${jvmImpl || '缺失'}`);
  if (project !== 'jdk') throw new RuntimeMetadataError(`运行时项目不匹配：${project || '缺失'}`);
  if (vendor !== ADOPTIUM_VENDOR) throw new RuntimeSecurityError(`运行时发布方不可信：${vendor || '缺失'}`);

  const declaredMajor = versionData.major;
  if (declaredMajor !== opts.major) {
    throw new RuntimeMetadataError(`运行时主版本不匹配：期望 ${opts.major}，实际 ${String(declaredMajor)}`);
  }
  const semver = typeof versionData.semver === 'string' ? versionData.semver.trim() : '';
  const openjdkVersion = typeof versionData.openjdk_version === 'string'
    ? versionData.openjdk_version.trim() : '';
  if (!semver || !openjdkVersion) throw new RuntimeMetadataError('运行时缺少官方版本号');
  if (!versionMatchesOpenjdk(semver, openjdkVersion, opts.major)) {
    throw new RuntimeMetadataError(`运行时版本与主版本或 openjdk_version 不一致：${semver} / ${openjdkVersion}`);
  }
  const releaseName = typeof asset.release_name === 'string' ? asset.release_name.trim() : '';
  if (!releaseName) throw new RuntimeMetadataError('运行时缺少发布名称');

  // Official package checksum is always SHA-256 (64 hex); format comes from the .zip name/link.
  const checksum = typeof pkg.checksum === 'string' ? pkg.checksum.trim().toLowerCase() : '';
  if (!SHA256_RE.test(checksum)) throw new RuntimeSecurityError('官方 SHA-256 校验和格式无效');

  const size = pkg.size;
  if (!Number.isSafeInteger(size) || (size as number) <= 0 || (size as number) > limits.maxDownloadBytes) {
    throw new RuntimeMetadataError('官方文件大小无效或超出上限');
  }
  const fileName = typeof pkg.name === 'string' ? pkg.name.trim() : '';
  if (!fileName || fileName.includes('/') || fileName.includes('\\') || fileName.includes('\0')) {
    throw new RuntimeSecurityError('官方文件名包含路径分隔符或无效');
  }
  if (!fileName.toLowerCase().endsWith('.zip')) {
    throw new RuntimeMetadataError(`不支持的压缩包格式：${fileName}`);
  }
  const expectedPrefix = `openjdk${opts.major}u-${opts.imageType}_x64_windows_hotspot_`;
  if (!fileName.toLowerCase().startsWith(expectedPrefix)) {
    throw new RuntimeMetadataError(`官方文件名与 Java ${opts.major} ${opts.imageType} Windows x64 构建不匹配：${fileName}`);
  }

  if (typeof pkg.link !== 'string' || pkg.link.length === 0) {
    throw new RuntimeMetadataError('官方下载链接缺失');
  }
  const url = assertOfficialUrl(pkg.link, assetPathPattern(opts.major), '运行时下载');
  const linkName = decodePathSegment(url.pathname.slice(url.pathname.lastIndexOf('/') + 1));
  if (linkName !== fileName) {
    throw new RuntimeSecurityError('官方文件名与下载链接路径不一致');
  }
  if (officialReleaseTag(url).toLowerCase() !== releaseName.toLowerCase()) {
    throw new RuntimeSecurityError('官方发布标签与 release_name 不一致');
  }
  if (typeof pkg.checksum_link === 'string' && pkg.checksum_link.length > 0) {
    const checksumUrl = assertOfficialUrl(pkg.checksum_link, assetPathPattern(opts.major), '校验和链接');
    const checksumName = decodePathSegment(
      checksumUrl.pathname.slice(checksumUrl.pathname.lastIndexOf('/') + 1),
    );
    if (checksumName !== `${fileName}.sha256.txt`) {
      throw new RuntimeSecurityError('官方校验和链接与下载地址不一致');
    }
  }
  if (typeof asset.release_link === 'string' && asset.release_link.length > 0) {
    const releaseUrl = assertOfficialUrl(asset.release_link, releasePagePattern(opts.major), '发布页面');
    if (officialReleaseTag(releaseUrl).toLowerCase() !== releaseName.toLowerCase()) {
      throw new RuntimeSecurityError('官方发布页面标签与 release_name 不一致');
    }
  }

  return {
    major: opts.major,
    version: semver,
    imageType: opts.imageType,
    os: 'windows',
    architecture: 'x64',
    vendor: ADOPTIUM_VENDOR,
    format: 'zip',
    checksumType: 'sha256',
    sha256: checksum,
    size: size as number,
    url: url.toString(),
    fileName,
  };
}

/** Pick a validated release, preferring JRE and falling back to JDK from the official API only. */
export function selectRuntimeRelease(
  releases: readonly RuntimeRelease[],
  opts: { major: number; imageType?: RuntimeImageType; allowJdkFallback?: boolean },
): RuntimeRelease {
  const preferred = opts.imageType ?? 'jre';
  assertImageType(preferred);
  const sameMajor = releases.filter((r) => r.major === opts.major);
  const primary = sameMajor.find((r) => r.imageType === preferred);
  if (primary) return primary;
  if (preferred === 'jre' && opts.allowJdkFallback !== false) {
    const fallback = sameMajor.find((r) => r.imageType === 'jdk');
    if (fallback) return fallback;
  }
  throw new RuntimeMetadataError(
    `官方 API 未提供 Java ${opts.major} 的 ${preferred}${opts.allowJdkFallback === false ? '' : '/jdk'} Windows x64 构建`,
  );
}

/** Fetch and strictly validate official Adoptium metadata for one image type. */
export async function fetchAdoptiumReleases(
  major: number,
  imageType: RuntimeImageType = 'jre',
  opts: { adapter?: Partial<RuntimeAdapter>; signal?: AbortSignal; limits?: Partial<RuntimeLimits> } = {},
): Promise<RuntimeRelease[]> {
  const adapter = resolveAdapter(opts.adapter);
  const url = adoptiumAssetsUrl(major, imageType);
  throwIfCancelled(opts.signal);
  let raw: unknown;
  try {
    raw = await asCancellable(adapter.getJson(url, {
      signal: opts.signal,
      timeout: 20_000,
      context: '获取 Eclipse Adoptium 官方元数据',
      allowedHosts: [ADOPTIUM_API_HOST],
    }), opts.signal);
  } catch (err) {
    throwIfCancelled(opts.signal);
    // Official 404 means "no assets for this query", not a malformed/security error.
    const status = err && typeof err === 'object' && 'status' in err
      ? (err as { status?: number }).status : undefined;
    if (err instanceof RuntimeNoAssetError || status === 404) return [];
    throw err;
  }
  throwIfCancelled(opts.signal);
  if (!Array.isArray(raw)) {
    throw new RuntimeMetadataError('Eclipse Adoptium 官方元数据格式无效');
  }
  return raw.map((item) => validateAdoptiumAsset(item, { major, imageType, limits: opts.limits }));
}

/**
 * Resolve a validated JRE (or safe JDK fallback) from the official API.
 * JDK fallback is attempted only after a successful empty response (or official
 * 404) for JRE; any malformed, security or transport error propagates directly.
 */
export async function resolveAdoptiumRelease(
  major: number,
  opts: {
    imageType?: RuntimeImageType;
    allowJdkFallback?: boolean;
    limits?: Partial<RuntimeLimits>;
    adapter?: Partial<RuntimeAdapter>;
    signal?: AbortSignal;
  } = {},
): Promise<RuntimeRelease> {
  const preferred = opts.imageType ?? 'jre';
  if (preferred !== 'jre' || opts.allowJdkFallback === false) {
    return selectRuntimeRelease(await fetchAdoptiumReleases(major, preferred, opts), {
      major,
      imageType: preferred,
      allowJdkFallback: false,
    });
  }
  const jre = await fetchAdoptiumReleases(major, 'jre', opts);
  const primary = jre.find((r) => r.imageType === 'jre');
  if (primary) return primary;
  const jdk = await fetchAdoptiumReleases(major, 'jdk', opts);
  return selectRuntimeRelease(jdk, { major, imageType: 'jdk', allowJdkFallback: false });
}

export async function sha256File(
  filePath: string,
  signal?: AbortSignal,
  maxBytes: number = DEFAULT_RUNTIME_LIMITS.maxDownloadBytes,
): Promise<string> {
  throwIfCancelled(signal);
  const hash = crypto.createHash('sha256');
  let read = 0;
  await new Promise<void>((resolve, reject) => {
    const stream = fs.createReadStream(filePath);
    const onAbort = () => stream.destroy(new RuntimeCancelledError());
    signal?.addEventListener('abort', onAbort, { once: true });
    const cleanup = () => signal?.removeEventListener('abort', onAbort);
    stream.on('data', (chunk: string | Buffer) => {
      read += chunk.length;
      if (read > maxBytes) {
        cleanup();
        stream.destroy(new RuntimeIntegrityError('校验文件大小超出上限'));
        return;
      }
      hash.update(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    });
    stream.on('error', (err) => {
      cleanup();
      reject(signal?.aborted ? new RuntimeCancelledError() : err);
    });
    stream.on('end', () => {
      cleanup();
      resolve();
    });
  });
  return hash.digest('hex');
}

export function managedRuntimesRoot(roots: DataRoots): string {
  return resolveWithin(roots.data, 'runtimes');
}

function targetDirForMajor(roots: DataRoots, major: number): string {
  return resolveWithin(managedRuntimesRoot(roots), `java-${major}-win-x64`);
}

function managedInstallDirFor(runtimeRoot: string, javaPath: string): string {
  let current = path.dirname(javaPath);
  while (current !== runtimeRoot && path.dirname(current) !== current) {
    const parent = path.dirname(current);
    if (parent === runtimeRoot) return current;
    current = parent;
  }
  return path.dirname(javaPath);
}

const RUNTIME_MARKER = '.startrail-runtime.json';

function writeRuntimeMarker(stagingDir: string, release: RuntimeRelease): void {
  const marker = resolveWithin(stagingDir, RUNTIME_MARKER);
  fs.writeFileSync(marker, JSON.stringify({
    imageType: release.imageType,
    major: release.major,
    version: release.version,
    sha256: release.sha256,
  }), { mode: 0o600, flag: 'wx' });
}

function readRuntimeImageType(installDir: string, major: number): RuntimeImageType {
  try {
    const raw = JSON.parse(fs.readFileSync(resolveWithin(installDir, RUNTIME_MARKER), 'utf8')) as unknown;
    const record = asRecord(raw, '运行时标记');
    if (record.major === major && (record.imageType === 'jre' || record.imageType === 'jdk')) {
      return record.imageType;
    }
  } catch {
    // Managed directories created by older versions have no marker.
  }
  return 'jre';
}

function downloadCachePath(roots: DataRoots, release: RuntimeRelease): string {
  return resolveWithin(roots.cache, 'runtimes', `${release.sha256}.zip`);
}

/**
 * Reject absolute/drive/UNC/traversal, Windows reserved names, illegal chars and
 * backslash-obfuscated paths for any zip entry, on both Windows and Linux.
 */
export function validateRuntimeEntryPath(rawName: string): {
  rel: string;
  segments: string[];
  isDirectory: boolean;
} {
  if (typeof rawName !== 'string' || rawName.length === 0 || rawName.length > 4096) {
    throw new RuntimeSecurityError('压缩包条目路径无效');
  }
  if (rawName.includes('\0')) throw new RuntimeSecurityError('压缩包条目包含空字符');
  const normalized = rawName.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[A-Za-z]:/.test(normalized)) {
    throw new RuntimeSecurityError(`压缩包包含绝对路径或盘符：${rawName}`);
  }
  const isDirectory = normalized.endsWith('/');
  const trimmed = isDirectory ? normalized.slice(0, -1) : normalized;
  const rawSegments = trimmed.split('/');
  if (rawSegments.some((s) => s === '' || s === '.' || s === '..')) {
    throw new RuntimeSecurityError(`压缩包包含非法路径段：${rawName}`);
  }
  const rel = assertRelativeSafe(trimmed).split(path.sep).join('/');
  const segments = rel.split('/');
  if (segments.some((s) => !s || s === '.' || s === '..')) {
    throw new RuntimeSecurityError(`压缩包包含非法路径段：${rawName}`);
  }
  return { rel: isDirectory ? `${rel}/` : rel, segments, isDirectory };
}

interface ZipEntryPlan {
  fileName: string;
  rel: string;
  segments: string[];
  isDirectory: boolean;
  uncompressedSize: number;
  compressedSize: number;
}

function assertSafeZipEntryType(entry: yauzl.Entry): void {
  if (entry.isEncrypted()) throw new RuntimeSecurityError(`压缩包条目已加密：${entry.fileName}`);
  if (entry.compressionMethod !== 0 && entry.compressionMethod !== 8) {
    throw new RuntimeSecurityError(`不支持的压缩包压缩方式：${entry.fileName}`);
  }
  // Unix-hosted zips store the mode in the high 16 bits of externalFileAttributes.
  const unixMadeBy = (entry.versionMadeBy >> 8) === 3;
  const mode = (entry.externalFileAttributes >>> 16) & 0xffff;
  if (unixMadeBy && mode !== 0) {
    const fileType = mode & 0o170000;
    if (fileType !== 0 && fileType !== 0o100000 && fileType !== 0o040000) {
      throw new RuntimeSecurityError(`压缩包包含符号链接或特殊文件：${entry.fileName}`);
    }
    if (!entry.fileName.endsWith('/') && fileType === 0o040000 && entry.uncompressedSize !== 0) {
      throw new RuntimeSecurityError(`目录条目包含数据：${entry.fileName}`);
    }
  }
  // DOS directory attribute (0x10) on Windows-created archives.
  if ((entry.externalFileAttributes & 0x10) !== 0 && entry.uncompressedSize !== 0) {
    throw new RuntimeSecurityError(`目录条目包含数据：${entry.fileName}`);
  }
}

const ZIP_OPTS = Object.freeze({
  lazyEntries: true,
  autoClose: true,
  validateEntrySizes: true,
  decodeStrings: true,
  strictFileNames: false,
});

function openZip(zipSource: string | Buffer): Promise<yauzl.ZipFile> {
  return new Promise((resolve, reject) => {
    const cb = (err: Error | null, zipfile?: yauzl.ZipFile) => {
      if (err || !zipfile) reject(err ?? new RuntimeExtractionError('无法打开 Java 压缩包'));
      else resolve(zipfile);
    };
    if (Buffer.isBuffer(zipSource)) yauzl.fromBuffer(zipSource, ZIP_OPTS, cb);
    else yauzl.open(zipSource, ZIP_OPTS, cb);
  });
}

interface ZipIdentity {
  size: number;
  mtimeMs: number;
  ctimeMs: number;
  ino: number;
  dev: number;
}

function zipIdentity(zipPath: string): ZipIdentity {
  const stat = fs.lstatSync(zipPath);
  return {
    size: stat.size,
    mtimeMs: stat.mtimeMs,
    ctimeMs: stat.ctimeMs,
    ino: stat.ino,
    dev: stat.dev,
  };
}

function inspectZip(zipSource: string | Buffer, limits: RuntimeLimits, signal?: AbortSignal): Promise<ZipEntryPlan[]> {
  return new Promise<ZipEntryPlan[]>((resolve, reject) => {
    let zipfile: yauzl.ZipFile | undefined;
    let settled = false;
    const fail = (err: unknown) => {
      if (settled) return;
      settled = true;
      try { zipfile?.close(); } catch { /* ignore */ }
      reject(err);
    };
    void openZip(zipSource).then((z) => {
      zipfile = z;
      const plans: ZipEntryPlan[] = [];
      const seen = new Set<string>();
      const dirs = new Set<string>();
      const files = new Set<string>();
      let total = 0;
      z.on('error', fail);
      z.on('end', () => {
        if (settled) return;
        if (plans.length === 0) return fail(new RuntimeExtractionError('Java 压缩包为空'));
        for (const p of plans) {
          if (!p.isDirectory && dirs.has(p.rel.toLowerCase())) {
            return fail(new RuntimeSecurityError(`压缩包路径与目录冲突：${p.rel}`));
          }
          if (p.isDirectory && files.has(p.rel.toLowerCase())) {
            return fail(new RuntimeSecurityError(`压缩包目录与文件冲突：${p.rel}`));
          }
        }
        settled = true;
        resolve(plans);
      });
      z.on('entry', (entry) => {
        try {
          throwIfCancelled(signal);
          if (plans.length >= limits.maxEntries) {
            throw new RuntimeExtractionError(`压缩包条目数超出上限（${limits.maxEntries}）`);
          }
          assertSafeZipEntryType(entry);
          const { rel, segments, isDirectory } = validateRuntimeEntryPath(entry.fileName);
          const isDir = isDirectory || (entry.externalFileAttributes & 0x10) !== 0;
          const key = `${rel}${isDir ? '/' : ''}`.toLowerCase();
          if (seen.has(key)) {
            throw new RuntimeSecurityError(`压缩包包含重复路径（不区分大小写）：${rel}`);
          }
          seen.add(key);
          const uncompressedSize = entry.uncompressedSize;
          const compressedSize = entry.compressedSize;
          if (!Number.isSafeInteger(uncompressedSize) || uncompressedSize < 0 || uncompressedSize > limits.maxEntryBytes) {
            throw new RuntimeExtractionError(`压缩包条目解压大小无效或超出上限：${rel}`);
          }
          if (!Number.isSafeInteger(compressedSize) || compressedSize < 0) {
            throw new RuntimeExtractionError(`压缩包条目压缩大小无效：${rel}`);
          }
          if (isDir && uncompressedSize !== 0) {
            throw new RuntimeExtractionError(`目录条目包含数据：${rel}`);
          }
          total += uncompressedSize;
          if (total > limits.maxTotalUncompressedBytes) {
            throw new RuntimeExtractionError(`压缩包总解压大小超出上限（${limits.maxTotalUncompressedBytes}）`);
          }
          for (let i = 1; i < segments.length; i++) {
            dirs.add(segments.slice(0, i).join('/').toLowerCase());
          }
          if (isDir) dirs.add(rel.toLowerCase());
          else files.add(rel.toLowerCase());
          plans.push({ fileName: entry.fileName, rel, segments, isDirectory: isDir, uncompressedSize, compressedSize });
          z.readEntry();
        } catch (err) {
          fail(err);
        }
      });
      z.readEntry();
    }, fail);
  });
}

function openEntryStream(zipfile: yauzl.ZipFile, entry: yauzl.Entry): Promise<NodeJS.ReadableStream> {
  return new Promise((resolve, reject) => {
    zipfile.openReadStream(entry, (err, stream) => {
      if (err || !stream) reject(err ?? new RuntimeExtractionError('无法读取压缩包条目'));
      else resolve(stream);
    });
  });
}

/**
 * Extract a Temurin zip into a controlled staging directory with strict path,
 * symlink, duplicate, size and resource-limit checks. No entry can overwrite
 * another file, and actual bytes written must match central-directory metadata.
 */
export async function extractRuntimeZip(
  zipSource: string | Buffer,
  destDir: string,
  opts: {
    signal?: AbortSignal;
    limits?: Partial<RuntimeLimits>;
    onProgress?: (done: number, total: number) => void;
  } = {},
): Promise<RuntimeExtractionResult> {
  const limits = clampLimits(opts.limits);
  throwIfCancelled(opts.signal);
  const zipBytes = Buffer.isBuffer(zipSource) ? zipSource.length : (() => {
    let stat: fs.Stats;
    try {
      stat = fs.lstatSync(zipSource);
    } catch {
      throw new RuntimeExtractionError('Java 压缩包不存在');
    }
    if (!stat.isFile() || stat.isSymbolicLink()) {
      throw new RuntimeSecurityError('Java 压缩包必须是普通文件');
    }
    return stat.size;
  })();
  if (zipBytes <= 0 || zipBytes > limits.maxDownloadBytes) {
    throw new RuntimeExtractionError('Java 压缩包大小无效或超出上限');
  }

  const before = Buffer.isBuffer(zipSource) ? null : zipIdentity(zipSource);
  const plans = await inspectZip(zipSource, limits, opts.signal);
  throwIfCancelled(opts.signal);
  if (before && !Buffer.isBuffer(zipSource)) {
    const after = zipIdentity(zipSource);
    if (JSON.stringify(before) !== JSON.stringify(after)) {
      throw new RuntimeSecurityError('Java 压缩包在安全校验期间发生变化');
    }
  }
  const plannedTotal = plans.reduce((sum, p) => sum + p.uncompressedSize, 0);
  ensureDir(destDir);
  const byName = new Map<string, ZipEntryPlan>(plans.map((p) => [p.fileName, p]));

  let writtenTotal = 0;
  let extractedFiles = 0;
  const stageAbort = new AbortController();
  const onCancel = () => stageAbort.abort();
  opts.signal?.addEventListener('abort', onCancel, { once: true });

  try {
    const zipfile = await openZip(zipSource);
    try {
      await new Promise<void>((resolve, reject) => {
        let settled = false;
        const fail = (err: unknown) => {
          if (settled) return;
          settled = true;
          stageAbort.abort();
          try { zipfile.close(); } catch { /* ignore */ }
          reject(opts.signal?.aborted ? new RuntimeCancelledError() : err);
        };
        zipfile.on('error', fail);
        zipfile.on('end', () => {
          if (!settled) {
            settled = true;
            resolve();
          }
        });
        zipfile.on('entry', (entry) => {
          void (async () => {
            try {
              throwIfCancelled(opts.signal);
              const plan = byName.get(entry.fileName);
              if (!plan) throw new RuntimeSecurityError(`压缩包条目在校验后发生变化：${entry.fileName}`);
              if (plan.isDirectory) {
                resolveWithin(destDir, ...plan.segments);
                fs.mkdirSync(resolveWithin(destDir, ...plan.segments), { recursive: true });
              } else {
                const dest = resolveWithin(destDir, ...plan.segments);
                fs.mkdirSync(path.dirname(dest), { recursive: true });
                // O_EXCL guarantees we never overwrite an existing file or symlink.
                const fd = fs.openSync(dest, 'wx', 0o600);
                const out = fs.createWriteStream(dest, { fd, autoClose: true });
                let entryBytes = 0;
                const limiter = new Transform({
                  transform(chunk: Buffer, _enc, cb) {
                    entryBytes += chunk.length;
                    writtenTotal += chunk.length;
                    if (entryBytes > plan.uncompressedSize || writtenTotal > limits.maxTotalUncompressedBytes) {
                      return cb(new RuntimeExtractionError(`解压输出大小超出上限：${plan.rel}`));
                    }
                    if (opts.signal?.aborted) return cb(new RuntimeCancelledError());
                    try { opts.onProgress?.(writtenTotal, plannedTotal); } catch { /* ignore UI errors */ }
                    cb(null, chunk);
                  },
                });
                const readStream = await openEntryStream(zipfile, entry);
                await pipeline(readStream, limiter, out, { signal: stageAbort.signal });
                throwIfCancelled(opts.signal);
                const outStat = fs.lstatSync(dest);
                if (!outStat.isFile() || outStat.isSymbolicLink() || outStat.size !== plan.uncompressedSize) {
                  throw new RuntimeExtractionError(`解压输出实际大小不符：${plan.rel}`);
                }
                extractedFiles++;
              }
              zipfile.readEntry();
            } catch (err) {
              fail(err);
            }
          })();
        });
        zipfile.readEntry();
      });
    } finally {
      try { zipfile.close(); } catch { /* ignore */ }
    }
  } finally {
    opts.signal?.removeEventListener('abort', onCancel);
  }
  return { entries: plans.length, files: extractedFiles, bytes: writtenTotal };
}

/** Locate exactly one nested bin/java(.exe) executable in an extracted JRE/JDK tree. */
export function findStagedJavaBinary(stagingDir: string, platform: NodeJS.Platform = process.platform): string {
  const exeName = platform === 'win32' ? 'java.exe' : 'java';
  const matches: string[] = [];
  const walk = (dir: string, depth: number): void => {
    if (depth > 6) return;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isSymbolicLink() || entry.name.includes('\0')) {
        throw new RuntimeSecurityError(`解压目录包含符号链接或非法名称：${entry.name}`);
      }
      if (entry.isDirectory()) {
        resolveWithin(stagingDir, path.relative(stagingDir, full));
        walk(full, depth + 1);
      } else if (entry.isFile() && (platform === 'win32'
        ? entry.name.toLowerCase() === exeName
        : entry.name === exeName)) {
        matches.push(full);
      }
    }
  };
  walk(stagingDir, 0);
  if (matches.length !== 1) {
    throw new RuntimeExtractionError(
      `JRE/JDK 压缩包中必须恰好包含一个 ${exeName}（找到 ${matches.length} 个）`,
    );
  }
  const candidate = matches[0];
  const rel = path.relative(stagingDir, candidate).split(path.sep);
  if (rel.length < 3 || path.basename(rel[rel.length - 2]).toLowerCase() !== 'bin') {
    throw new RuntimeExtractionError(`${exeName} 必须位于 JRE/JDK 发行目录的 bin 子目录中`);
  }
  const safe = resolveWithin(stagingDir, ...rel);
  const stat = fs.lstatSync(safe);
  if (!stat.isFile() || stat.isSymbolicLink()) {
    throw new RuntimeSecurityError('Java 可执行文件不是普通文件');
  }
  return safe;
}

/** Normalize legacy 1.8.0_452 -> 8.0.452 and modern 21.0.5+11 -> 21.0.5. */
function numericVersion(text: string): string | null {
  const match = text.trim().match(/^(?:1\.)?(\d+(?:\.\d+)*(?:_\d+)?)/);
  return match ? match[1].replace('_', '.') : null;
}

function versionCompatible(javaVersion: string, releaseVersion: string): boolean {
  const a = numericVersion(javaVersion);
  const b = numericVersion(releaseVersion);
  return Boolean(a && b && a === b);
}

/** Inspect the staged binary and require matching version, x64 architecture and validity. */
export async function verifyStagedJava(
  javaPath: string,
  release: RuntimeRelease,
  requiredMajor: number,
  opts: {
    inspector?: RuntimeAdapter['inspectJava'];
    signal?: AbortSignal;
  } = {},
): Promise<JavaInfo> {
  const inspector = opts.inspector ?? defaultInspectJava;
  throwIfCancelled(opts.signal);
  const info = await inspector(javaPath, 'common');
  throwIfCancelled(opts.signal);
  if (!info || !info.valid) {
    throw new RuntimeExtractionError('解压后的 Java 运行时未通过 java -version 校验');
  }
  if (info.architecture !== 'x64') {
    throw new RuntimeExtractionError(`Java 架构不匹配：期望 x64，实际 ${info.architecture}`);
  }
  if (info.major !== release.major || info.major < requiredMajor) {
    throw new RuntimeExtractionError(
      `Java 主版本不匹配：期望 ${release.major}，实际 ${info.major}`,
    );
  }
  if (!versionCompatible(info.version, release.version)) {
    throw new RuntimeExtractionError(
      `Java 版本与官方发布不一致：期望 ${release.version}，实际 ${info.version}`,
    );
  }
  fs.chmodSync(javaPath, 0o700);
  return { ...info, path: javaPath, source: 'common' };
}

/** Discover valid managed Windows x64 runtimes installed under <dataDir>/runtimes. */
export async function discoverManagedRuntimes(
  roots: DataRoots,
  opts: { platform?: NodeJS.Platform; inspector?: RuntimeAdapter['inspectJava'] } = {},
): Promise<JavaInfo[]> {
  const runtimeRoot = managedRuntimesRoot(roots);
  if (!fs.existsSync(runtimeRoot)) return [];
  const platform = opts.platform ?? process.platform;
  const inspector = opts.inspector ?? defaultInspectJava;
  const found: JavaInfo[] = [];
  for (const entry of fs.readdirSync(runtimeRoot, { withFileTypes: true })) {
    if (entry.isSymbolicLink() || entry.name.startsWith('.')) continue;
    if (!entry.isDirectory()) continue;
    const dir = path.join(runtimeRoot, entry.name);
    try {
      resolveWithin(runtimeRoot, entry.name);
      const binary = findStagedJavaBinary(dir, platform);
      const info = await inspector(binary, 'common');
      if (
        info && info.valid && info.architecture === 'x64' && info.major >= MIN_JAVA_MAJOR &&
        info.path === binary
      ) {
        found.push({ ...info, path: binary, source: 'common' });
      }
    } catch {
      // Ignore damaged or foreign directories inside the managed runtime root.
    }
  }
  found.sort((a, b) => b.major - a.major || a.version.localeCompare(b.version));
  return found;
}

/** Reuse an acceptable managed runtime without touching the network or filesystem. */
export async function findAcceptableManagedRuntime(
  roots: DataRoots,
  requiredMajor: number,
  opts: {
    allowNewerMajor?: boolean;
    platform?: NodeJS.Platform;
    inspector?: RuntimeAdapter['inspectJava'];
  } = {},
): Promise<JavaInfo | null> {
  assertFeatureMajor(requiredMajor);
  const all = await discoverManagedRuntimes(roots, opts);
  return all.find((info) => opts.allowNewerMajor === false
    ? info.major === requiredMajor
    : info.major >= requiredMajor) ?? null;
}

function removeIfPresent(target: string): void {
  try {
    if (fs.lstatSync(target)) fs.rmSync(target, { recursive: true, force: true });
  } catch { /* absent */ }
}

/** Publish a validated staging directory via rename with rollback of any prior installation. */
function publishStagedRuntime(stagingDir: string, targetDir: string, signal?: AbortSignal): void {
  throwIfCancelled(signal);
  const existing = fs.existsSync(targetDir) ? fs.lstatSync(targetDir) : null;
  if (existing && !existing.isDirectory()) {
    throw new RuntimeSecurityError('已有运行时安装目标不是普通目录，拒绝覆盖');
  }
  let backup: string | null = null;
  if (existing) {
    backup = path.join(
      path.dirname(targetDir),
      `.old-${path.basename(targetDir)}-${crypto.randomBytes(6).toString('hex')}`,
    );
    fs.renameSync(targetDir, backup);
  }
  try {
    throwIfCancelled(signal);
    fs.renameSync(stagingDir, targetDir);
  } catch (err) {
    if (backup) {
      try { removeIfPresent(targetDir); } catch { /* ignore */ }
      try {
        fs.renameSync(backup, targetDir);
        backup = null;
      } catch (restoreErr) {
        throw new RuntimeProvisionError(
          'ROLLBACK_FAILED',
          `发布失败且无法恢复旧运行时（备份位于 ${backup}）：${restoreErr instanceof Error ? restoreErr.message : String(restoreErr)}`,
        );
      }
    }
    throw err;
  }
  if (backup) removeIfPresent(backup);
}

async function downloadAndVerifyArchive(
  adapter: RuntimeAdapter,
  release: RuntimeRelease,
  destZip: string,
  limits: RuntimeLimits,
  signal?: AbortSignal,
  onProgress?: (done: number, total: number) => void,
): Promise<void> {
  for (let attempt = 0; attempt < 2; attempt++) {
    throwIfCancelled(signal);
    try {
      await asCancellable(adapter.downloadFile({
        url: release.url,
        dest: destZip,
        expectedSize: release.size,
        maxBytes: Math.min(release.size, limits.maxDownloadBytes),
        allowedHosts: [...OFFICIAL_DISTRIBUTION_HOSTS],
        signal,
        retries: 1,
        context: '下载 Java 运行时',
        onProgress,
      }), signal);
    } catch (err) {
      if (signal?.aborted) throw new RuntimeCancelledError();
      // A stale/corrupt cached archive is removed once before a clean retry.
      const retryable = err instanceof Error && /校验失败|大小不符|不完整|SHA-256/.test(err.message);
      if (attempt === 0 && retryable) {
        removeIfPresent(destZip);
        continue;
      }
      throw err;
    }
    throwIfCancelled(signal);
    let stat: fs.Stats;
    try {
      stat = fs.lstatSync(destZip);
    } catch {
      if (attempt === 0) continue;
      throw new RuntimeIntegrityError('下载后未找到 Java 压缩包');
    }
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size !== release.size) {
      removeIfPresent(destZip);
      if (attempt === 0) continue;
      throw new RuntimeIntegrityError('下载文件大小与官方元数据不符');
    }
    const actualSha256 = await sha256File(destZip, signal, release.size);
    if (actualSha256.toLowerCase() !== release.sha256.toLowerCase()) {
      removeIfPresent(destZip);
      if (attempt === 0) continue;
      throw new RuntimeIntegrityError(
        `Java 压缩包 SHA-256 校验失败（期望 ${release.sha256}，实际 ${actualSha256}）`,
      );
    }
    return;
  }
}

interface InFlightRequest {
  promise: Promise<RuntimeResolution>;
  controller: AbortController;
  waiters: Set<TaskContext | undefined>;
  detachAbort: Map<TaskContext, () => void>;
}

const inFlight = new Map<string, InFlightRequest>();

function notifyWaiters(entry: InFlightRequest, notify: (ctx: TaskContext) => void): void {
  for (const ctx of entry.waiters) {
    if (!ctx) continue;
    try { notify(ctx); } catch { /* UI/progress callback must never corrupt install */ }
  }
}

function attachCallerAbort(entry: InFlightRequest, ctx: TaskContext | undefined, controller: AbortController): void {
  if (!ctx?.signal) return;
  const onAbort = () => controller.abort();
  ctx.signal.addEventListener('abort', onAbort, { once: true });
  entry.detachAbort.set(ctx, onAbort);
  if (ctx.signal.aborted) controller.abort();
}

function releaseCaller(entry: InFlightRequest, ctx: TaskContext | undefined, key: string): void {
  const onAbort = ctx ? entry.detachAbort.get(ctx) : undefined;
  if (onAbort && ctx?.signal) {
    ctx.signal.removeEventListener('abort', onAbort);
    entry.detachAbort.delete(ctx);
  }
  entry.waiters.delete(ctx);
  if (inFlight.get(key) === entry && entry.waiters.size === 0) inFlight.delete(key);
}

/**
 * Ensure a valid managed Windows x64 Java runtime for `major` is available.
 *
 * Order: reuse existing managed install -> official Adoptium metadata (JRE,
 * safe JDK fallback) -> HTTPS download with size + SHA-256 verification ->
 * safe staging extraction -> single nested java binary + version/arch check ->
 * transactional publication with rollback and staging cleanup.
 *
 * Concurrent calls with identical semantics share one in-flight request and
 * receive its progress; cancellation by any participant aborts that shared work.
 * Calls differing in major, image policy, reuse policy, forceInstall or limits
 * have independent controllers, so one caller's cancellation never aborts another.
 */
export async function ensureWindowsRuntime(
  roots: DataRoots,
  request: RuntimeRequest,
  ctx?: TaskContext,
): Promise<RuntimeResolution> {
  const major = request.major;
  assertFeatureMajor(major);
  const preferred = request.imageType ?? 'jre';
  assertImageType(preferred);
  const platform = request.platform ?? process.platform;
  const architecture = request.architecture ?? process.arch;
  if (platform !== 'win32' || architecture !== 'x64') {
    throw new RuntimeProvisionError('UNSUPPORTED_HOST', '自动 Java 运行时仅支持 Windows x64 生产环境');
  }
  const limits = clampLimits(request.limits);
  const adapter = resolveAdapter(request.adapter);
  // Java 8 (older Forge/Minecraft) requires an exact major by default; newer
  // versions may default to reusing a compatible newer managed runtime.
  const allowNewerMajor = request.allowNewerMajor ?? (major > 8);
  throwIfCancelled(ctx?.signal);

  const key = JSON.stringify([
    path.resolve(roots.data), major, preferred, allowNewerMajor,
    request.allowJdkFallback !== false, request.forceInstall === true,
    limits, platform, architecture,
  ]);
  const existing = inFlight.get(key);
  if (existing) {
    if (ctx) existing.waiters.add(ctx);
    attachCallerAbort(existing, ctx, existing.controller);
    try {
      return await existing.promise;
    } finally {
      releaseCaller(existing, ctx, key);
    }
  }

  const controller = new AbortController();
  const signal = controller.signal;
  const entry: InFlightRequest = {
    promise: undefined as unknown as Promise<RuntimeResolution>,
    controller,
    waiters: new Set([ctx]),
    detachAbort: new Map(),
  };
  attachCallerAbort(entry, ctx, controller);

  entry.promise = (async (): Promise<RuntimeResolution> => {
    const runtimeRoot = managedRuntimesRoot(roots);
    ensureDir(runtimeRoot);
    ensureDir(resolveWithin(roots.cache, 'runtimes'));

    if (!request.forceInstall) {
      const found = await findAcceptableManagedRuntime(roots, major, {
        allowNewerMajor,
        platform,
        inspector: adapter.inspectJava,
      });
      throwIfCancelled(signal);
      if (found) {
        const installDir = managedInstallDirFor(runtimeRoot, found.path);
        const imageType = readRuntimeImageType(installDir, found.major);
        notifyWaiters(entry, (c) => {
          c.message(`复用已安装的 Java ${found.version}（${found.architecture}）`);
          c.progress(0, 0, `复用 Java ${found.version}`);
        });
        return {
          java: found,
          javaPath: found.path,
          major: found.major,
          version: found.version,
          architecture: 'x64',
          imageType,
          installDir,
          reused: true,
        };
      }
    }
    throwIfCancelled(signal);

    notifyWaiters(entry, (c) => c.message('获取 Eclipse Adoptium 官方 Java 运行时元数据…'));
    const release = await resolveAdoptiumRelease(major, {
      imageType: preferred,
      allowJdkFallback: request.allowJdkFallback,
      limits,
      adapter,
      signal,
    });
    throwIfCancelled(signal);

    const cacheFile = downloadCachePath(roots, release);
    const targetDir = targetDirForMajor(roots, major);
    notifyWaiters(entry, (c) => c.message(`下载 Temurin ${release.imageType} ${release.version}（Windows x64）…`));
    await downloadAndVerifyArchive(
      adapter,
      release,
      cacheFile,
      limits,
      signal,
      (done, total) => notifyWaiters(entry, (c) =>
        c.progress(done, total || release.size, `下载 Java ${release.version}…`)),
    );
    throwIfCancelled(signal);
    notifyWaiters(entry, (c) => c.message('校验 Java 压缩包 SHA-256…'));

    const stagingDir = fs.mkdtempSync(path.join(runtimeRoot, '.stage-'));
    try {
      notifyWaiters(entry, (c) => c.message('安全解压 Java 运行时…'));
      await extractRuntimeZip(cacheFile, stagingDir, {
        signal,
        limits,
        onProgress: (done, total) => {
          notifyWaiters(entry, (c) => c.progress(done, total, '安全解压 Java 运行时…'));
          request.extractionProgress?.(done, total);
        },
      });
      throwIfCancelled(signal);
      const javaPath = findStagedJavaBinary(stagingDir, platform);
      notifyWaiters(entry, (c) => c.message('验证 Java 版本与架构…'));
      const java = await verifyStagedJava(javaPath, release, major, {
        inspector: adapter.inspectJava,
        signal,
      });
      throwIfCancelled(signal);
      writeRuntimeMarker(stagingDir, release);
      notifyWaiters(entry, (c) => c.message('安装 Java 运行时…'));
      publishStagedRuntime(stagingDir, targetDir, signal);
      const publishedJavaPath = resolveWithin(targetDir, ...path.relative(stagingDir, java.path).split(path.sep));
      const publishedStat = fs.lstatSync(publishedJavaPath);
      if (!publishedStat.isFile() || publishedStat.isSymbolicLink()) {
        throw new RuntimeSecurityError('发布后的 Java 可执行文件异常');
      }
      const publishedJava: JavaInfo = { ...java, path: publishedJavaPath, source: 'common' };
      notifyWaiters(entry, (c) => c.progress(release.size, release.size, `已安装 Java ${java.version}`));
      return {
        java: publishedJava,
        javaPath: publishedJavaPath,
        major: publishedJava.major,
        version: publishedJava.version,
        architecture: 'x64',
        imageType: release.imageType,
        installDir: targetDir,
        reused: false,
        release,
      };
    } finally {
      removeIfPresent(stagingDir);
    }
  })();

  inFlight.set(key, entry);
  try {
    return await entry.promise;
  } finally {
    releaseCaller(entry, ctx, key);
  }
}

/** Alias for callers that prefer explicit provisioning wording. */
export const provisionWindowsRuntime = ensureWindowsRuntime;
