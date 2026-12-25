import path from 'node:path';
import { MODRINTH_API } from '../../shared/constants';
import type { ModrinthProject, ModrinthVersion, SearchQuery } from '../../shared/types';
import { downloadFile, getJson } from '../http';
import { resolveWithin, sanitizeFileName, type DataRoots } from '../paths';
import type { TaskContext, TaskManager } from '../tasks';

export interface ModrinthSearchResult {
  items: ModrinthProject[];
  total: number;
  page: number;
  pageSize: number;
}

const MODRINTH_CDN_HOST = 'cdn.modrinth.com';

function projectTypeForClass(classId?: number): string {
  if (classId === 4471) return 'modpack';
  if (classId === 12) return 'resourcepack';
  if (classId === 6552) return 'shader';
  return 'mod';
}

/** Reject spoofed CDN URLs (redirects are additionally restricted to this host). */
export function validateModrinthDownloadUrl(raw: string): string {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new Error('Modrinth 下载地址无效');
  }
  if (url.protocol !== 'https:' || url.hostname.toLowerCase() !== MODRINTH_CDN_HOST) {
    throw new Error('只允许从官方 cdn.modrinth.com 下载文件');
  }
  if (url.username || url.password) throw new Error('Modrinth 下载地址不得包含内嵌凭据');
  return url.toString();
}

export class ModrinthClient {
  async search(query: SearchQuery): Promise<ModrinthSearchResult> {
    const facets: string[][] = [[`project_type:${projectTypeForClass(query.classId)}`]];
    if (query.gameVersion) facets.push([`versions:${query.gameVersion}`]);
    if (query.loader && query.loader !== 'vanilla') facets.push([`categories:${query.loader}`]);
    const sort = query.sort === 'updated' ? 'updated' : query.sort === 'name' ? 'name' : 'downloads';
    const params = new URLSearchParams({
      query: query.text.trim(),
      facets: JSON.stringify(facets),
      sort,
      limit: String(Math.min(50, Math.max(1, query.pageSize))),
      offset: String(Math.max(0, query.page) * Math.min(50, Math.max(1, query.pageSize))),
    });
    const res = await getJson<{ hits: ModrinthProject[]; total_hits: number }>(
      `${MODRINTH_API}/search?${params.toString()}`,
      { context: '搜索 Modrinth' },
    );
    return {
      items: res.hits ?? [],
      total: res.total_hits ?? 0,
      page: query.page,
      pageSize: query.pageSize,
    };
  }

  async getVersions(
    projectId: string,
    opts: { gameVersion?: string; loader?: string } = {},
  ): Promise<ModrinthVersion[]> {
    // /project/{id}/version filters with JSON-array query params, not search facets.
    const params = new URLSearchParams();
    if (opts.gameVersion) params.set('game_versions', JSON.stringify([opts.gameVersion]));
    if (opts.loader && opts.loader !== 'vanilla') params.set('loaders', JSON.stringify([opts.loader]));
    const qs = params.toString() ? `?${params}` : '';
    return getJson<ModrinthVersion[]>(
      `${MODRINTH_API}/project/${encodeURIComponent(projectId)}/version${qs}`,
      { context: '获取 Modrinth 版本列表' },
    );
  }

  async getProject(projectId: string): Promise<ModrinthProject> {
    return getJson<ModrinthProject>(
      `${MODRINTH_API}/project/${encodeURIComponent(projectId)}`,
      { context: '获取 Modrinth 项目详情' },
    );
  }

  downloadTo(
    tasks: TaskManager,
    roots: DataRoots,
    opts: {
      version: ModrinthVersion;
      targetDir: 'mods' | 'resourcepacks' | 'shaderpacks' | 'modpacks' | 'cache';
      instanceId?: string;
    },
  ) {
    const primary = opts.version.files.find((f) => f.primary) ?? opts.version.files[0];
    if (!primary) throw new Error('该版本没有可下载文件');
    const fileName = sanitizeFileName(path.basename(primary.filename.replace(/\\/g, '/')));
    const url = validateModrinthDownloadUrl(primary.url);
    const sha1 = typeof primary.hashes?.sha1 === 'string' && /^[a-fA-F0-9]{40}$/.test(primary.hashes.sha1.trim())
      ? primary.hashes.sha1.trim().toLowerCase()
      : undefined;
    if (!sha1) throw new Error(`文件 ${fileName} 缺少有效 SHA-1 校验值，拒绝下载`);
    if (!Number.isSafeInteger(primary.size) || primary.size <= 0) {
      throw new Error(`文件 ${fileName} 缺少有效大小信息，拒绝下载`);
    }
    return tasks.create('mod', `下载 ${fileName}`, async (ctx: TaskContext) => {
      const destDir = opts.instanceId && ['mods', 'resourcepacks', 'shaderpacks'].includes(opts.targetDir)
        ? resolveWithin(roots.instances, opts.instanceId, 'game', opts.targetDir)
        : resolveWithin(roots.downloads, opts.targetDir);
      const dest = resolveWithin(destDir, fileName);
      await downloadFile({
        url,
        dest,
        expectedSha1: sha1,
        expectedSize: primary.size,
        allowedHosts: [MODRINTH_CDN_HOST],
        signal: ctx.signal,
        retries: 2,
        context: `下载 ${fileName}`,
        onProgress: (done, total) => ctx.progress(done, total, `下载 ${fileName}`),
      });
      ctx.message(`已保存：${path.basename(dest)}（SHA-1 已校验）`);
    }, { target: fileName });
  }
}
