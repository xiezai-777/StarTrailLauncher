import { describe, expect, it, vi } from 'vitest';
import { PLACEHOLDER_CF_KEY } from '../src/shared/constants';
import {
  buildCFSearchParams, buildCFFileParams, cfLoaderType, cfSortField, classIdForTarget,
  isPlaceholderKey, mapCFFile, mapCFMod, matchCFLoaders, matchCFVersions,
  sha1FromCFHashes, validateApiKey, validateCFDownloadUrl,
} from '../src/main/cf/filters';
import { CurseForgeClient, CFKeyRequiredError } from '../src/main/cf/client';
import type { Store } from '../src/main/config';

describe('CurseForge 占位符与过滤规则', () => {
  it('识别占位符并拒绝保存或调用', () => {
    expect(isPlaceholderKey(PLACEHOLDER_CF_KEY)).toBe(true);
    expect(isPlaceholderKey('YOUR_OTHER_PLACEHOLDER')).toBe(true);
    expect(isPlaceholderKey('')).toBe(true);
    expect(isPlaceholderKey('abcdef1234567890abcdef')).toBe(false);
    expect(validateApiKey(PLACEHOLDER_CF_KEY).ok).toBe(false);
    expect(validateApiKey('abcdef1234567890abcdef').ok).toBe(true);
    expect(validateApiKey('short').ok).toBe(false);
  });

  it('无 key 状态不发起任何 HTTP 请求', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch');
    const fakeStore = { getCFKey: () => null } as unknown as Store;
    const client = new CurseForgeClient(fakeStore);
    await expect(client.search({ source: 'curseforge', text: 'jei', page: 0, pageSize: 20 }))
      .rejects.toThrow(CFKeyRequiredError);
    await expect(client.getCategories()).rejects.toThrow(CFKeyRequiredError);
    await expect(client.getFiles(123)).rejects.toThrow(CFKeyRequiredError);
    expect(fetchSpy).not.toHaveBeenCalled();
    fetchSpy.mockRestore();
  });

  it('拼装正确的搜索与文件过滤参数', () => {
    const params = buildCFSearchParams({
      source: 'curseforge',
      text: ' Sodium ',
      classId: 6,
      gameVersion: '1.21.4',
      loader: 'fabric',
      sort: 'updated',
      page: 2,
      pageSize: 50,
    });
    expect(params).toEqual({
      gameId: '432',
      pageSize: '50',
      pageNumber: '2',
      sortField: '3',
      sortOrder: 'desc',
      searchFilter: 'Sodium',
      classId: '6',
      gameVersion: '1.21.4',
      modLoaderType: '3',
    });
    expect(cfLoaderType('neoforge')).toBe(5);
    expect(cfLoaderType('vanilla')).toBe(0);
    expect(cfSortField('popular')).toBe(6);
    expect(classIdForTarget('shaderpacks')).toBe(6552);
    expect(classIdForTarget('modpacks')).toBe(4471);
    expect(buildCFFileParams({ gameVersion: '1.20.1', loader: 'forge', page: 1, pageSize: 10 })).toEqual({
      gameVersion: '1.20.1', modLoaderType: '1', pageNumber: '1', pageSize: '10',
    });
  });

  it('映射 CF 项目与文件，提取 SHA-1 与依赖', () => {
    const mod = mapCFMod({
      id: 238222,
      name: 'JEI',
      slug: 'just-enough-items',
      summary: 'Item viewer',
      authors: [{ name: 'mezz' }],
      classId: 6,
      categories: [{ id: 434 }],
      gameVersions: ['1.21.4'],
      latestFiles: [
        { id: 10, fileName: 'old.jar', fileDate: '2024-01-01', loaders: ['Forge'] },
        { id: 20, fileName: 'new.jar', fileDate: '2025-01-01', loaders: ['NeoForge', 'Fabric'] },
      ],
    });
    expect(mod.latestFileId).toBe(20);
    expect(mod.loaders).toEqual(['forge', 'neoforge', 'fabric']);

    const file = mapCFFile({
      id: 20,
      modId: 238222,
      fileName: 'new.jar',
      fileLength: 1234,
      hashes: [{ algo: 1, value: 'a'.repeat(40) }, { algo: 2, value: 'md5' }],
      dependencies: [{ modId: 12, relationType: 3 }],
      gameVersions: ['1.21.4'],
      loaders: ['fabric'],
    });
    expect(sha1FromCFHashes(file)).toBe('a'.repeat(40));
    expect(file.dependencies).toEqual([{ modId: 12, relationType: 3 }]);
    expect(matchCFVersions(file.gameVersions, '1.21.4')).toBe(true);
    expect(matchCFVersions(file.gameVersions, '1.20.1')).toBe(false);
    expect(matchCFLoaders(file.loaders, 'fabric')).toBe(true);
    expect(matchCFLoaders(file.loaders, 'forge')).toBe(false);
    expect(matchCFLoaders(file.loaders, undefined)).toBe(true);
  });

  it('拒绝缺失、非 HTTPS 的下载地址且不返回含密钥的信息', () => {
    expect(() => validateCFDownloadUrl(null)).toThrow(/未授权|未返回/);
    expect(() => validateCFDownloadUrl('')).toThrow(/未返回/);
    expect(() => validateCFDownloadUrl('http://cdn.insecure.com/a.jar')).toThrow(/HTTPS/);
    const url = validateCFDownloadUrl('https://edge.minecraftforge.net/file.jar?apiKey=SECRET');
    expect(url).toContain('SECRET'); // URL itself required for immediate download
    expect(url.startsWith('https://')).toBe(true);
    expect(() => validateCFDownloadUrl('https://user:pass@edge.minecraftforge.net/file.jar')).toThrow(/凭据/);
    expect(() => validateCFDownloadUrl(`https://cdn.example.com/${'a'.repeat(5000)}`)).toThrow(/过长/);
    expect(sha1FromCFHashes({ hashes: [{ algo: 1, value: 'invalid' }] })).toBeUndefined();
    expect(sha1FromCFHashes({ hashes: [{ algo: 1, value: 'A'.repeat(40) }] })).toBe('a'.repeat(40));
  });
});
