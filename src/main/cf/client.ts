import path from 'node:path';
import { CURSEFORGE_API, CURSEFORGE_GAME_ID } from '../../shared/constants';
import type { CFFile, CFMod, CFPage, SearchQuery, TaskKind } from '../../shared/types';
import type { Store } from '../config';
import { describeHttpError, downloadFile, getJson, postJson, redactSecrets, sanitizeUrlForLog } from '../http';
import { resolveWithin, sanitizeFileName, type DataRoots } from '../paths';
import type { TaskContext, TaskManager } from '../tasks';
import {
  buildCFSearchParams,
  buildCFFileParams,
  isPlaceholderKey,
  mapCFFile,
  mapCFMod,
  sha1FromCFHashes,
  validateCFDownloadUrl,
  type CFRawFile,
  type CFRawMod,
} from './filters';

export class CFKeyRequiredError extends Error {
  constructor() {
    super('尚未配置 CurseForge API key（或仍为占位符）。请在「设置 → CurseForge」中填写自己的密钥；未配置时不会调用 CurseForge 接口。');
    this.name = 'CFKeyRequiredError';
  }
}

interface CFPaged<T> {
  data: T[];
  pagination: { page: number; pageSize: number; totalItems: number; totalPages: number };
}

export class CurseForgeClient {
  constructor(private readonly store: Store) {}

  private headers(): Record<string, string> {
    const key = this.store.getCFKey();
    if (!key || isPlaceholderKey(key)) throw new CFKeyRequiredError();
    return { 'x-api-key': key, Accept: 'application/json' };
  }

  private async get<T>(
    endpoint: string,
    params?: Record<string, string>,
    context = 'CurseForge 请求',
    signal?: AbortSignal,
  ): Promise<T> {
    const headers = this.headers();
    const url = new URL(`${CURSEFORGE_API}${endpoint}`);
    for (const [k, v] of Object.entries(params ?? {})) url.searchParams.set(k, v);
    try {
      return await getJson<T>(url.toString(), { headers, context, signal });
    } catch (err) {
      const e = describeHttpError(err, context);
      const safe = redactSecrets(e.message, [headers['x-api-key']]);
      if (e.status === 403 && endpoint.endsWith('/download-url')) {
        throw new Error(`${safe}（作者未授权通过 CurseForge API 分发该文件，或密钥无下载权限；请前往 CurseForge 网页下载，不会绕过作者授权）`);
      }
      if (e.status === 403) {
        e.message = `${safe}（请确认 API key 有效、已绑定应用，且内容获得作者分发授权）`;
        throw e;
      }
      e.message = safe;
      throw e;
    }
  }

  private async post<T>(endpoint: string, body: unknown, context: string, signal?: AbortSignal): Promise<T> {
    const headers = this.headers();
    try {
      return await postJson<T>(`${CURSEFORGE_API}${endpoint}`, body, { headers, context, signal });
    } catch (err) {
      throw new Error(redactSecrets(describeHttpError(err, context).message, [headers['x-api-key']]));
    }
  }

  async getCategories(): Promise<Array<{ id: number; name: string; classId: number; slug: string }>> {
    const res = await this.get<{ data: Array<{ id: number; name: string; classId: number; slug: string }> }>(
      '/categories',
      { gameId: String(CURSEFORGE_GAME_ID) },
      '获取 CurseForge 分类',
    );
    return res.data ?? [];
  }

  async getGameVersions(): Promise<string[]> {
    const res = await this.get<{ data: Array<{ gameVersion: string }> }>(
      `/games/${CURSEFORGE_GAME_ID}/versions`,
      undefined,
      '获取 CurseForge 游戏版本列表',
    );
    return (res.data ?? []).map((v) => v.gameVersion);
  }

  async search(query: SearchQuery): Promise<CFPage<CFMod>> {
    const res = await this.get<CFPaged<CFRawMod>>(
      '/mods/search',
      buildCFSearchParams(query),
      '搜索 CurseForge 模组',
    );
    return {
      items: (res.data ?? []).map(mapCFMod),
      pagination: res.pagination ?? { page: query.page, pageSize: query.pageSize, totalItems: 0, totalPages: 0 },
    };
  }

  async getMod(modId: number): Promise<CFMod> {
    const res = await this.get<{ data: CFRawMod }>(`/mods/${modId}`, undefined, '获取 CurseForge 项目详情');
    return mapCFMod(res.data);
  }

  async getModsByIds(modIds: number[]): Promise<CFMod[]> {
    if (!modIds.length) return [];
    const ids = [...new Set(modIds)].slice(0, 50);
    const raw = await this.post<{ data: CFRawMod[] }>('/mods', { modIds: ids }, '批量获取项目信息');
    return (raw.data ?? []).map(mapCFMod);
  }

  async getFiles(
    modId: number,
    opts: { gameVersion?: string; loader?: SearchQuery['loader']; page?: number; pageSize?: number } = {},
  ): Promise<CFPage<CFFile>> {
    const res = await this.get<CFPaged<CFRawFile>>(
      `/mods/${modId}/files`,
      buildCFFileParams(opts),
      '获取 CurseForge 文件列表',
    );
    return {
      items: (res.data ?? []).map((f) => mapCFFile({ ...f, modId })),
      pagination: res.pagination ?? { page: opts.page ?? 0, pageSize: opts.pageSize ?? 20, totalItems: 0, totalPages: 0 },
    };
  }

  async getFile(fileId: number, signal?: AbortSignal): Promise<CFFile> {
    const res = await this.get<{ data: CFRawFile }>(`/mods/files/${fileId}`, undefined, '获取 CurseForge 文件详情', signal);
    return mapCFFile(res.data);
  }

  /** CurseForge requires fetching a short-lived download URL at download time; never cache it. */
  private async resolveDownloadUrl(fileId: number, signal?: AbortSignal): Promise<string> {
    const res = await this.get<{ data: unknown }>(
      `/mods/files/${fileId}/download-url`,
      undefined,
      '获取 CurseForge 下载地址',
      signal,
    );
    return validateCFDownloadUrl(res.data);
  }

  downloadTo(
    tasks: TaskManager,
    roots: DataRoots,
    opts: {
      fileId: number;
      fileName: string;
      expectedSha1?: string;
      expectedSize?: number;
      targetDir: 'mods' | 'resourcepacks' | 'shaderpacks' | 'modpacks' | 'cache';
      instanceId?: string;
      kind?: TaskKind;
    },
  ) {
    const fileName = sanitizeFileName(path.basename(opts.fileName));
    return tasks.create(opts.kind ?? 'mod', `下载 ${fileName}`, async (ctx: TaskContext) => {
      const file = await this.getFile(opts.fileId, ctx.signal);
      ctx.message('请求临时下载地址…');
      const downloadUrl = await this.resolveDownloadUrl(opts.fileId, ctx.signal);
      const destDir = this.resolveTargetDir(roots, opts.targetDir, opts.instanceId);
      const dest = resolveWithin(destDir, fileName);
      // Do NOT send x-api-key to the CDN; the short-lived URL contains the required signed query.
      await downloadFile({
        url: downloadUrl,
        dest,
        expectedSha1: opts.expectedSha1 ?? sha1FromCFHashes(file),
        expectedSize: opts.expectedSize ?? (file.fileLength || undefined),
        signal: ctx.signal,
        retries: 1,
        context: `下载 ${fileName}`,
        onProgress: (done, total) => ctx.progress(done, total, `下载 ${fileName}`),
      });
      ctx.message(`已保存：${path.basename(dest)}（地址：${sanitizeUrlForLog(downloadUrl)}）`);
    }, { target: fileName });
  }

  private resolveTargetDir(
    roots: DataRoots,
    targetDir: 'mods' | 'resourcepacks' | 'shaderpacks' | 'modpacks' | 'cache',
    instanceId?: string,
  ): string {
    if (instanceId && ['mods', 'resourcepacks', 'shaderpacks'].includes(targetDir)) {
      return resolveWithin(roots.instances, instanceId, 'game', targetDir);
    }
    return resolveWithin(roots.downloads, targetDir);
  }
}
