import { CF_CLASSES, CF_LOADER_TYPES, PLACEHOLDER_CF_KEY } from '../../shared/constants';
import type { CFFile, CFMod, LoaderType, SearchQuery } from '../../shared/types';

export function isPlaceholderKey(key: string | undefined | null): boolean {
  if (!key) return true;
  const k = key.trim();
  return !k || k === PLACEHOLDER_CF_KEY || /^YOUR_[A-Z0-9_]+$/i.test(k) || k.includes('YOUR_');
}

export function validateApiKey(key: string): { ok: boolean; reason?: string } {
  if (isPlaceholderKey(key)) {
    return { ok: false, reason: '仍为占位符，请在设置中填写从 CurseForge 开发者门户获取的 API key' };
  }
  if (!/^[A-Za-z0-9_-]{16,128}$/.test(key)) {
    return { ok: false, reason: 'API key 格式疑似无效（应为 16-128 位字母、数字、下划线或连字符）' };
  }
  return { ok: true };
}

export function classIdForTarget(target: 'mods' | 'resourcepacks' | 'shaderpacks' | 'modpacks' | 'cache'): number {
  if (target === 'resourcepacks') return CF_CLASSES.resourcePacks;
  if (target === 'shaderpacks') return CF_CLASSES.shaders;
  if (target === 'modpacks') return CF_CLASSES.modpacks;
  return CF_CLASSES.mods;
}

export function cfLoaderType(loader?: LoaderType | 'any'): number {
  return CF_LOADER_TYPES[loader ?? 'any'] ?? 0;
}

export function cfSortField(sort?: SearchQuery['sort']): number {
  // CF v1: 2=Popularity, 3=Last Updated, 4=Name, 6=Total Downloads
  if (sort === 'updated') return 3;
  if (sort === 'name') return 4;
  return 6;
}

export function buildCFSearchParams(query: SearchQuery): Record<string, string> {
  const params: Record<string, string> = {
    gameId: '432',
    pageSize: String(Math.min(50, Math.max(1, query.pageSize))),
    pageNumber: String(Math.max(0, query.page)),
    sortField: String(cfSortField(query.sort)),
    sortOrder: 'desc',
  };
  if (query.text.trim()) params.searchFilter = query.text.trim().slice(0, 100);
  if (query.classId && query.classId > 0) params.classId = String(query.classId);
  if (query.gameVersion) params.gameVersion = query.gameVersion;
  if (query.loader && query.loader !== 'vanilla') params.modLoaderType = String(cfLoaderType(query.loader));
  return params;
}

export function buildCFFileParams(opts: {
  gameVersion?: string;
  loader?: LoaderType;
  page?: number;
  pageSize?: number;
}): Record<string, string> {
  const params: Record<string, string> = {
    pageNumber: String(Math.max(0, opts.page ?? 0)),
    pageSize: String(Math.min(50, Math.max(1, opts.pageSize ?? 20))),
  };
  if (opts.gameVersion) params.gameVersion = opts.gameVersion;
  if (opts.loader && opts.loader !== 'vanilla') params.modLoaderType = String(cfLoaderType(opts.loader));
  return params;
}

export interface CFRawMod {
  id: number;
  name: string;
  slug: string;
  summary: string;
  authors?: Array<{ name: string; url?: string }>;
  classId?: number;
  categories?: Array<{ id: number; name?: string }>;
  gameVersions?: string[];
  logo?: { url?: string };
  downloads?: number;
  dateCreated?: string;
  dateModified?: string;
  allowModDistribution?: boolean;
  latestFiles?: CFRawFile[];
}

export interface CFRawFile {
  id: number;
  modId?: number;
  displayName?: string;
  fileName: string;
  releaseType?: number;
  fileDate?: string;
  fileLength?: number;
  gameVersions?: string[];
  loaders?: string[];
  dependencies?: Array<{ modId: number; relationType: number }>;
  hashes?: Array<{ value: string; algo: number }>;
  downloadUrl?: string | null;
}

export function mapCFMod(raw: CFRawMod): CFMod {
  const loaders = new Set<string>();
  for (const f of raw.latestFiles ?? []) {
    for (const l of f.loaders ?? []) loaders.add(l.toLowerCase());
  }
  const latest = [...(raw.latestFiles ?? [])].sort((a, b) =>
    (b.fileDate ?? '').localeCompare(a.fileDate ?? ''),
  )[0];
  return {
    id: raw.id,
    name: raw.name,
    slug: raw.slug,
    summary: raw.summary ?? '',
    authors: raw.authors ?? [],
    classId: raw.classId ?? CF_CLASSES.mods,
    categoryIds: (raw.categories ?? []).map((c) => c.id),
    gameVersions: raw.gameVersions ?? [],
    loaders: [...loaders],
    downloadCount: raw.downloads ?? 0,
    logoUrl: raw.logo?.url,
    dateCreated: raw.dateCreated,
    dateModified: raw.dateModified,
    allowModDistribution: raw.allowModDistribution,
    latestFileId: latest?.id,
  };
}

export function mapCFFile(raw: CFRawFile): CFFile {
  return {
    id: raw.id,
    modId: raw.modId ?? 0,
    displayName: raw.displayName || raw.fileName,
    fileName: raw.fileName,
    releaseType: raw.releaseType ?? 1,
    fileDate: raw.fileDate ?? '',
    fileLength: raw.fileLength ?? 0,
    gameVersions: raw.gameVersions ?? [],
    loaders: (raw.loaders ?? []).map((l) => l.toLowerCase()),
    dependencies: raw.dependencies ?? [],
    downloadUrl: raw.downloadUrl ?? null,
    hashes: raw.hashes,
  };
}

export function sha1FromCFHashes(file: Pick<CFFile, 'hashes'>): string | undefined {
  const value = file.hashes?.find((h) => h.algo === 1)?.value;
  return typeof value === 'string' && /^[a-fA-F0-9]{40}$/.test(value.trim()) ? value.trim().toLowerCase() : undefined;
}

/** CurseForge requires download URLs to be used immediately and never cached or logged. */
export function validateCFDownloadUrl(raw: unknown): string {
  if (typeof raw !== 'string' || !raw.trim()) {
    throw new Error('CurseForge 未返回下载地址：作者可能未授权 API 分发，请前往 CurseForge 网页下载');
  }
  if (raw.length > 4096) throw new Error('CurseForge 返回的下载地址过长');
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    throw new Error('CurseForge 返回了无效的下载地址');
  }
  if (url.protocol !== 'https:') throw new Error('拒绝非 HTTPS 的下载地址');
  if (url.username || url.password) throw new Error('拒绝包含内嵌凭据的下载地址');
  return url.toString();
}

export function matchCFVersions(gameVersions: string[], target?: string): boolean {
  if (!target) return true;
  return gameVersions.includes(target);
}

export function matchCFLoaders(loaders: string[], target?: LoaderType): boolean {
  if (!target || target === 'vanilla') return true;
  if (target === 'neoforge') return loaders.includes('neoforge');
  return loaders.includes(target);
}
