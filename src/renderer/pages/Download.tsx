import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { CF_CLASSES, CF_RELEASE_LABELS, CF_RELATION_LABELS, PLACEHOLDER_CF_KEY } from '../../shared/constants';
import type { CFFile, CFMod, LocalMod, LoaderType, ModrinthProject, ModrinthVersion, MrpackPickSummary } from '../../shared/types';
import { api } from '../api';
import { IconArchive, IconDownload, IconFolder, IconKey, IconPackage, IconRefresh, IconSearch, IconTrash } from '../components/Icons';
import { TaskPanel } from '../components/TaskPanel';
import { Banner, Empty, formatBytes, formatDate, Modal, Panel } from '../components/ui';
import { useApp } from '../context';

type Source = 'curseforge' | 'modrinth';
type ClassKey = 'mods' | 'modpacks' | 'resourcepacks' | 'shaderpacks';

const CLASSES: Array<{ key: ClassKey; label: string; id: number }> = [
  { key: 'mods', label: '模组', id: CF_CLASSES.mods },
  { key: 'modpacks', label: '整合包', id: CF_CLASSES.modpacks },
  { key: 'resourcepacks', label: '资源包', id: CF_CLASSES.resourcePacks },
  { key: 'shaderpacks', label: '光影', id: CF_CLASSES.shaders },
];

const TARGET_FOR_CLASS: Record<ClassKey, 'mods' | 'modpacks' | 'resourcepacks' | 'shaderpacks'> = {
  mods: 'mods', modpacks: 'modpacks', resourcepacks: 'resourcepacks', shaderpacks: 'shaderpacks',
};

function baseMcVersion(versionId: string): string {
  return versionId
    .replace(/^fabric-/, '')
    .replace(/^(\d+\.\d+(?:\.\d+)?)-forge-.*$/, '$1')
    .replace(/^(\d+\.\d+(?:\.\d+)?)-neoforge-.*$/, '$1');
}

export const DownloadPage: React.FC = () => {
  const { instances, selectedId, setSelectedId, installedVersions, manifest, cfKey, tasks, setPage, run, notify } = useApp();
  const [source, setSource] = useState<Source>('curseforge');
  const [cls, setCls] = useState<ClassKey>('mods');
  const [text, setText] = useState('');
  const [queryText, setQueryText] = useState('');
  const [gameVersion, setGameVersion] = useState('');
  const [loader, setLoader] = useState<LoaderType | ''>('');
  const [sort, setSort] = useState<'popular' | 'updated' | 'name'>('popular');
  const [page, setPageNum] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [results, setResults] = useState<Array<CFMod | ModrinthProject>>([]);
  const [total, setTotal] = useState(0);
  const [detail, setDetail] = useState<CFMod | ModrinthProject | null>(null);
  const [files, setFiles] = useState<Array<CFFile | ModrinthVersion>>([]);
  const [filesLoading, setFilesLoading] = useState(false);
  const [mods, setMods] = useState<LocalMod[]>([]);
  const [modsLoading, setModsLoading] = useState(false);
  const [modsError, setModsError] = useState<string | null>(null);
  const [modQuery, setModQuery] = useState('');
  const [modState, setModState] = useState<'all' | 'enabled' | 'disabled'>('all');
  const [modDeleteTarget, setModDeleteTarget] = useState<LocalMod | null>(null);
  const [mrpackPick, setMrpackPick] = useState<MrpackPickSummary | null>(null);
  const [mrpackOptional, setMrpackOptional] = useState<string[]>([]);
  const [mrpackName, setMrpackName] = useState('');
  const [mrpackBusy, setMrpackBusy] = useState(false);
  const [cfVersions, setCfVersions] = useState<string[]>([]);
  const [categoryNames, setCategoryNames] = useState<Map<number, string>>(new Map());
  const targetInstance = instances.find((i) => i.id === selectedId) ?? instances[0] ?? null;
  const targetVersionInstalled = !!targetInstance && installedVersions.some((v) => v.id === targetInstance.versionId);
  const activeTaskCount = tasks.filter((t) => t.status === 'running' || t.status === 'queued').length;

  const pickMrpack = async () => {
    try {
      const pick = await api.pickMrpack();
      if (!pick) return;
      setMrpackPick(pick);
      setMrpackOptional([]);
      setMrpackName(`${pick.name} ${pick.versionId}`.slice(0, 64));
    } catch (e) {
      notify('error', e instanceof Error ? e.message : String(e));
    }
  };

  const confirmMrpack = async () => {
    if (!mrpackPick) return;
    setMrpackBusy(true);
    try {
      await api.importMrpack({
        token: mrpackPick.token,
        name: mrpackName.trim() || undefined,
        selectedOptionalPaths: mrpackOptional,
      });
      const name = mrpackPick.name;
      setMrpackPick(null);
      setMrpackOptional([]);
      notify('success', `已创建 .mrpack 导入任务：${name}（默认未下载可选文件）`);
    } catch (e) {
      setMrpackPick(null);
      notify('error', e instanceof Error ? e.message : String(e));
    } finally {
      setMrpackBusy(false);
    }
  };

  const manifestVersions = manifest?.versions.filter((v) => v.type === 'release').slice(0, 40).map((v) => v.id) ?? [];
  const versionOptions = source === 'curseforge' && cfVersions.length > 0 ? cfVersions.slice(0, 120) : manifestVersions;

  useEffect(() => {
    if (source !== 'curseforge' || !cfKey?.configured) return;
    let active = true;
    void Promise.all([
      api.getCFGameVersions().catch(() => [] as string[]),
      api.getCFCategories().catch(() => [] as Array<{ id: number; name: string }>),
    ]).then(([vers, cats]) => {
      if (!active) return;
      setCfVersions(vers);
      setCategoryNames(new Map(cats.map((c) => [c.id, c.name])));
    });
    return () => { active = false; };
  }, [source, cfKey?.configured]);

  const doSearch = useCallback(async () => {
    if (source === 'curseforge' && !cfKey?.configured) {
      setResults([]);
      setTotal(0);
      setError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const res = await api.search({
        source,
        text: queryText,
        classId: CLASSES.find((c) => c.key === cls)!.id,
        gameVersion: gameVersion || undefined,
        loader: loader || undefined,
        sort,
        page,
        pageSize: 20,
      });
      setResults(res.items as Array<CFMod | ModrinthProject>);
      setTotal('total' in res ? res.total : res.pagination.totalItems);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setResults([]);
      setTotal(0);
    } finally {
      setLoading(false);
    }
  }, [source, cfKey?.configured, queryText, cls, gameVersion, loader, sort, page]);

  useEffect(() => { void doSearch(); }, [doSearch]);

  const refreshMods = useCallback(async () => {
    if (!targetInstance) { setMods([]); setModsError(null); return; }
    setModsLoading(true);
    setModsError(null);
    try {
      setMods(await api.listMods(targetInstance.id));
    } catch (e) {
      setMods([]);
      setModsError(e instanceof Error ? e.message : String(e));
    } finally {
      setModsLoading(false);
    }
  }, [targetInstance?.id]);

  useEffect(() => { void refreshMods(); }, [refreshMods, activeTaskCount]);

  const visibleMods = useMemo(() => mods.filter((m) =>
    (modState === 'all' || (modState === 'enabled' ? m.enabled : !m.enabled)) &&
    (!modQuery.trim() || m.fileName.toLowerCase().includes(modQuery.trim().toLowerCase())),
  ), [mods, modState, modQuery]);
  const enabledMods = mods.filter((m) => m.enabled).length;

  const openDetail = async (item: CFMod | ModrinthProject, ignoreFilters = false) => {
    setDetail(item);
    setFiles([]);
    setFilesLoading(true);
    try {
      if (source === 'curseforge' && 'slug' in item) {
        const res = await api.getCFFiles(item.id, ignoreFilters
          ? { pageSize: 40 }
          : { gameVersion: gameVersion || undefined, loader: loader || undefined, pageSize: 40 });
        setFiles(res.items);
      } else if ('project_id' in item) {
        const res = await api.getModrinthVersions(item.project_id, ignoreFilters
          ? {}
          : { gameVersion: gameVersion || undefined, loader: loader || undefined });
        setFiles(res);
      }
    } catch (e) {
      notify('error', e instanceof Error ? e.message : String(e));
    } finally {
      setFilesLoading(false);
    }
  };

  const downloadCFFile = (file: CFFile, item: CFMod) => {
    run(() => api.downloadFile({
      source: 'curseforge',
      fileId: file.id,
      fileName: file.fileName,
      sha1: file.hashes?.find((h) => h.algo === 1)?.value,
      size: file.fileLength || undefined,
      instanceId: targetInstance?.id,
      targetDir: TARGET_FOR_CLASS[cls],
    }), `已加入下载队列：${item.name} · ${file.displayName}`);
  };

  const downloadModrinthVersion = (version: ModrinthVersion, item: ModrinthProject) => {
    const primary = version.files.find((f) => f.primary) ?? version.files[0];
    if (!primary) return;
    run(() => api.downloadFile({
      source: 'modrinth',
      fileName: primary.filename,
      url: primary.url,
      sha1: primary.hashes.sha1,
      size: primary.size,
      instanceId: targetInstance?.id,
      targetDir: TARGET_FOR_CLASS[cls],
    }), `已加入下载队列：${item.title} · ${version.version_number}`);
  };

  const activeFilters = [
    queryText && `关键词「${queryText}」`,
    gameVersion && `MC ${gameVersion}`,
    loader && `加载器 ${loader}`,
  ].filter(Boolean) as string[];

  return (
    <div className="stack">
      {source === 'curseforge' && !cfKey?.configured && (
        <Banner level="warn" actions={
          <button type="button" className="btn sm" onClick={() => setPage('settings')}><IconKey size={13} /> 配置 API key</button>
        }>
          <strong>CurseForge 下载源未配置 API key。</strong> 占位符 <code className="mono">{PLACEHOLDER_CF_KEY}</code> 不会发起任何接口请求。
          请在「设置 → CurseForge」中填写你从 CurseForge 开发者门户申请的密钥；密钥经系统加密存储且不会写入日志。你也可以切换到无需密钥的 Modrinth 公开源。
        </Banner>
      )}

      <Panel title="下载中心" actions={
        <div className="row wrap">
          <button type="button" className="btn sm" onClick={() => run(() => api.pickImportModpack(), '已选择整合包，正在校验导入')}>
            <IconArchive size={13} /> 导入整合包 ZIP
          </button>
          <button type="button" className="btn sm" onClick={() => void pickMrpack()}>
            <IconArchive size={13} /> 导入 Modrinth .mrpack
          </button>
          {targetInstance && targetInstance.modpack && (targetInstance.modpack.source ?? 'curseforge') === 'curseforge' && cfKey?.configured && (
            <button type="button" className="btn sm" onClick={() => run(() => api.downloadModpackMods(targetInstance.id), '已加入模组下载队列')}>
              下载整合包所需模组 ({targetInstance.modpack.requiredFiles.length})
            </button>
          )}
        </div>
      }>
        <div className="stack" style={{ gap: 12 }}>
          <div className="row wrap" style={{ justifyContent: 'space-between' }}>
            <div className="tabs" role="tablist" aria-label="下载源">
              <button type="button" role="tab" aria-selected={source === 'curseforge'}
                className={`tab ${source === 'curseforge' ? 'active' : ''}`} onClick={() => { setSource('curseforge'); setPageNum(0); }}>
                CurseForge API v1
              </button>
              <button type="button" role="tab" aria-selected={source === 'modrinth'}
                className={`tab ${source === 'modrinth' ? 'active' : ''}`} onClick={() => { setSource('modrinth'); setPageNum(0); }}>
                Modrinth 公开源
              </button>
            </div>
            <div className="tabs" role="tablist" aria-label="内容分类">
              {CLASSES.map((c) => (
                <button type="button" key={c.key} role="tab" aria-selected={cls === c.key}
                  className={`tab ${cls === c.key ? 'active' : ''}`} onClick={() => { setCls(c.key); setPageNum(0); }}>
                  {c.label}
                </button>
              ))}
            </div>
          </div>

          <form className="row wrap" onSubmit={(e) => { e.preventDefault(); setPageNum(0); setQueryText(text.trim()); }}>
            <div className="input" style={{ display: 'flex', alignItems: 'center', gap: 8, flex: '2 1 220px', padding: 0 }}>
              <span style={{ paddingLeft: 10, color: 'var(--text-faint)' }}><IconSearch size={14} /></span>
              <input aria-label="搜索内容" style={{ flex: 1, border: 'none', background: 'transparent', outline: 'none', padding: '7px 4px' }}
                placeholder={source === 'curseforge' ? '搜索模组、整合包或资源包…' : '搜索 Modrinth 项目…'}
                value={text} onChange={(e) => setText(e.target.value)} />
              {text && <button type="button" className="btn ghost sm" aria-label="清空搜索词" onClick={() => { setText(''); setQueryText(''); setPageNum(0); }}>×</button>}
            </div>
            <select className="select" style={{ flex: '1 1 120px' }} aria-label="Minecraft 版本" value={gameVersion}
              onChange={(e) => { setGameVersion(e.target.value); setPageNum(0); }}>
              <option value="">全部版本</option>
              {versionOptions.map((v) => <option key={v} value={v}>{v}</option>)}
            </select>
            <select className="select" style={{ flex: '0 1 130px' }} aria-label="加载器" value={loader}
              onChange={(e) => { setLoader(e.target.value as LoaderType | ''); setPageNum(0); }}>
              <option value="">全部加载器</option>
              <option value="fabric">Fabric</option>
              <option value="forge">Forge</option>
              <option value="neoforge">NeoForge</option>
            </select>
            <select className="select" style={{ flex: '0 1 110px' }} aria-label="排序" value={sort}
              onChange={(e) => { setSort(e.target.value as typeof sort); setPageNum(0); }}>
              <option value="popular">下载量</option>
              <option value="updated">最近更新</option>
              <option value="name">名称</option>
            </select>
            <button type="submit" className="btn primary"><IconSearch size={13} /> 搜索</button>
          </form>

          <div className="row wrap small faint" style={{ justifyContent: 'space-between' }}>
            <div className="row wrap">
              {activeFilters.length ? (
                <>
                  <span>当前筛选：{activeFilters.join(' · ')}</span>
                  <button type="button" className="btn ghost sm" onClick={() => {
                    setText(''); setQueryText(''); setGameVersion(''); setLoader(''); setPageNum(0);
                  }}>清除筛选</button>
                </>
              ) : <span>未设置筛选条件 · 显示 {CLASSES.find((c) => c.key === cls)?.label} 分类</span>}
            </div>
            {targetInstance && (
              <button type="button" className="btn ghost sm" onClick={() => {
                setGameVersion(baseMcVersion(targetInstance.versionId));
                setLoader(targetInstance.loader === 'vanilla' ? '' : targetInstance.loader);
                setPageNum(0);
              }}>跟随当前实例（{baseMcVersion(targetInstance.versionId)} / {targetInstance.loader}）</button>
            )}
          </div>

          {error && <Banner level="error" actions={
            <button type="button" className="btn sm" onClick={() => void doSearch()}>重试查询</button>
          }>{error}</Banner>}

          {loading ? (
            <Empty icon="◌" title="正在查询公开目录…" hint="请求由当前配置的下载源直接发起，未使用任何演示数据。" />
          ) : source === 'curseforge' && !cfKey?.configured ? (
            <Empty icon="⚿" title="CurseForge 需要 API key" hint="填写你自己的密钥后即可搜索、查看文件并下载；未配置时不发送任何请求。" />
          ) : results.length === 0 ? (
            <Empty icon="✧" title="未找到匹配结果" hint="尝试调整关键词、Minecraft 版本或加载器筛选条件。" />
          ) : (
            <>
              <div className="result-grid">
                {results.map((item) => {
                  const isCF = 'slug' in item;
                  const name = isCF ? item.name : item.title;
                  const summary = isCF ? item.summary : item.description;
                  const logo = isCF ? item.logoUrl : item.icon_url;
                  const downloads = isCF ? item.downloadCount : item.downloads;
                  const author = isCF ? item.authors?.[0]?.name : item.author;
                  const updated = isCF ? item.dateModified : item.date_modified;
                  const badges: string[] = isCF
                    ? item.categoryIds.map((id) => categoryNames.get(id)).filter((v): v is string => Boolean(v)).slice(0, 3)
                    : (item.categories ?? []).slice(0, 3);
                  return (
                    <article className="result-card" key={isCF ? `cf-${item.id}` : `mr-${item.project_id}`}>
                      <div className="result-head">
                        {logo ? (
                          <img className="result-icon" src={logo} alt="" loading="lazy" referrerPolicy="no-referrer" />
                        ) : (
                          <div className="result-icon result-icon-fallback">{(name[0] ?? '?').toUpperCase()}</div>
                        )}
                        <div className="grow" style={{ minWidth: 0 }}>
                          <div className="result-name" title={name}>{name}</div>
                          <div className="small faint">{author ?? '未知作者'} · {formatBytes(downloads)} 次下载</div>
                        </div>
                      </div>
                      <div className="result-summary">{summary || '暂无简介'}</div>
                      <div className="row wrap" style={{ gap: 4 }}>
                        {badges.length ? badges.map((l) => (
                          <span className="badge" key={l}>{l}</span>
                        )) : (isCF ? item.loaders : []).slice(0, 3).map((l) => <span className="badge" key={l}>{l}</span>)}
                        {updated && <span className="small faint" style={{ marginLeft: 'auto' }}>{formatDate(updated)}</span>}
                      </div>
                      <div className="result-foot">
                        <span className="small faint num">{isCF ? `ID ${item.id}` : item.project_type}</span>
                        <button type="button" className="btn sm primary" onClick={() => void openDetail(item)}>
                          <IconPackage size={12} /> 查看文件
                        </button>
                      </div>
                    </article>
                  );
                })}
              </div>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <span className="small faint num">共 {total} 项 · 第 {page + 1} 页</span>
                <div className="row">
                  <button type="button" className="btn sm" disabled={page === 0} onClick={() => setPageNum((p) => p - 1)}>上一页</button>
                  <button type="button" className="btn sm" disabled={(page + 1) * 20 >= total} onClick={() => setPageNum((p) => p + 1)}>下一页</button>
                </div>
              </div>
            </>
          )}
        </div>
      </Panel>

      <div className="grid-home" style={{ gridTemplateColumns: 'minmax(0, 1fr) 326px' }}>
        <Panel title={`本地模组管理${targetInstance ? ` · ${targetInstance.name}` : ''}`} actions={
          <div className="row wrap">
            <select className="select" style={{ width: 190 }} aria-label="目标实例" value={targetInstance?.id ?? ''}
              onChange={(e) => setSelectedId(e.target.value)}>
              {instances.length === 0 && <option value="">无实例</option>}
              {instances.map((i) => <option key={i.id} value={i.id}>{i.name}</option>)}
            </select>
            {targetInstance && (
              <button type="button" className="btn ghost sm" title="打开实例游戏目录" aria-label="打开实例游戏目录"
                onClick={() => run(() => api.openInstanceDir(targetInstance.id))}><IconFolder size={13} /></button>
            )}
            <button type="button" className="btn ghost sm" title="刷新模组列表" aria-label="刷新模组列表"
              onClick={() => void refreshMods()} disabled={!targetInstance || modsLoading}><IconRefresh size={13} /></button>
          </div>
        }>
          {!targetInstance ? (
            <Empty title="请先创建实例" hint="下载的文件将保存到所选实例的 mods / resourcepacks / shaderpacks 目录。" />
          ) : (
            <div className="stack" style={{ gap: 10 }}>
              <div className="row wrap" style={{ justifyContent: 'space-between' }}>
                <div className="row wrap">
                  <div className="input" style={{ display: 'flex', alignItems: 'center', gap: 6, width: 200 }}>
                    <IconSearch size={14} />
                    <input aria-label="筛选模组文件" style={{ flex: 1, border: 'none', background: 'transparent', outline: 'none' }}
                      placeholder="按文件名筛选…" value={modQuery} onChange={(e) => setModQuery(e.target.value)} />
                  </div>
                  <select className="select" style={{ width: 110 }} aria-label="模组状态筛选" value={modState}
                    onChange={(e) => setModState(e.target.value as typeof modState)}>
                    <option value="all">全部状态</option>
                    <option value="enabled">已启用</option>
                    <option value="disabled">已禁用</option>
                  </select>
                </div>
                <span className="small faint num">{enabledMods} 启用 / {mods.length} 个文件</span>
              </div>
              <div className="small faint">
                仅列出该实例{targetInstance.gameDirMode === 'isolated' ? '独立目录' : '共享目录'} mods 下的 .jar / .zip 文件；启停通过添加或移除 .disabled 后缀实现，不操作符号链接。
              </div>
              {modsError && <Banner level="error" actions={
                <button type="button" className="btn sm" onClick={() => void refreshMods()}>重试读取</button>
              }>{modsError}</Banner>}
              {modsLoading ? (
                <Empty icon="◌" title="正在读取模组目录…" />
              ) : mods.length === 0 ? (
                <Empty icon="▤" title="该实例暂无模组文件" hint="从上方下载模组或手动放入游戏目录的 mods 文件夹。" />
              ) : visibleMods.length === 0 ? (
                <Empty icon="⌕" title="没有符合筛选条件的模组" hint="尝试清空文件名或切换状态筛选。" />
              ) : (
                <div className="scroll-box">
                  <table className="table">
                    <thead><tr><th>文件</th><th>大小</th><th>状态</th><th style={{ textAlign: 'right' }}>操作</th></tr></thead>
                    <tbody>
                      {visibleMods.map((m) => (
                        <tr key={m.fileName}>
                          <td className="mono" title={m.fileName}>{m.fileName}</td>
                          <td className="num small muted">{formatBytes(m.size)}</td>
                          <td><span className={`badge ${m.enabled ? 'accent' : ''}`}>{m.enabled ? '已启用' : '已禁用'}</span></td>
                          <td style={{ textAlign: 'right' }}>
                            <div className="row" style={{ justifyContent: 'flex-end' }}>
                              <button type="button" className="btn sm" aria-label={`${m.enabled ? '禁用' : '启用'} ${m.fileName}`}
                                onClick={() => run(() => api.toggleMod(targetInstance.id, m.fileName, !m.enabled), m.enabled ? '已禁用模组' : '已启用模组')}>
                                {m.enabled ? '禁用' : '启用'}
                              </button>
                              <button type="button" className="btn ghost sm" style={{ color: 'var(--danger)' }} aria-label={`删除 ${m.fileName}`}
                                onClick={() => setModDeleteTarget(m)}>
                                <IconTrash size={13} />
                              </button>
                            </div>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
        </Panel>

        <div className="stack">
          <TaskPanel tasks={tasks} onAction={(fn) => run(fn)} compact />
          <Panel title="下载说明">
            <div className="stack small muted" style={{ gap: 9 }}>
              <div>• CurseForge 下载需在运行时填写 API key（占位符：<code className="mono">{PLACEHOLDER_CF_KEY}</code>），并遵守作者分发授权与平台政策。</div>
              <div>• 临时下载地址即时获取、不缓存、不写入日志；下载后校验 SHA-1 与文件大小。</div>
              <div>• CurseForge 整合包 ZIP 导入会校验 manifest.json、加载器与模组文件 ID，并防御 zip-slip 与符号链接。</div>
              <div>• Modrinth .mrpack 无需密钥：离线预检后确认导入，默认不下载可选文件，下载校验 SHA-1/SHA-512，失败自动回滚。</div>
              <div>• Modrinth 使用公开 API，无需密钥，同样进行 SHA-1 校验。</div>
            </div>
          </Panel>
        </div>
      </div>

      {detail && (
        <Modal title={('slug' in detail ? detail.name : detail.title) + ' · 文件列表'} onClose={() => setDetail(null)} wide
          footer={<button type="button" className="btn" onClick={() => setDetail(null)}>关闭</button>}>
          {('summary' in detail ? detail.allowModDistribution === false : false) && (
            <Banner level="warn">该项目的作者未授权通过 API 分发，临时下载地址可能不可用；请前往 CurseForge 网页下载。</Banner>
          )}
          {!targetInstance && <Banner level="warn">尚未选择实例，下载将保存到数据目录的 downloads 中。</Banner>}
          {filesLoading ? <Empty icon="◌" title="正在获取文件列表…" /> : files.length === 0 ? (
            <Empty title="没有匹配的文件" hint="尝试清除上方 Minecraft 版本或加载器筛选后重新打开。"
              actions={<button type="button" className="btn sm" onClick={() => void openDetail(detail, true)}>忽略筛选重新获取</button>} />
          ) : (
            <div className="stack" style={{ gap: 8 }}>
              <div className="row" style={{ justifyContent: 'space-between' }}>
                <span className="small faint num">{files.length} 个文件</span>
                <button type="button" className="btn ghost sm" onClick={() => void openDetail(detail, true)}>显示全部文件（忽略筛选）</button>
              </div>
              <div className="scroll-box" style={{ maxHeight: 420 }}>
                <table className="table">
                  <thead><tr><th>文件</th><th>游戏版本 / 加载器</th><th>大小</th><th>依赖</th><th style={{ textAlign: 'right' }}>操作</th></tr></thead>
                  <tbody>
                    {files.map((f) => {
                      const isCF = 'displayName' in f;
                      const deps = f.dependencies;
                      return (
                        <tr key={isCF ? `cf-${f.id}` : `mr-${f.id}`}>
                          <td>
                            <div style={{ fontWeight: 600 }}>{isCF ? f.displayName : f.name}</div>
                            <div className="small faint mono">{isCF ? f.fileName : f.version_number} · {formatDate(isCF ? f.fileDate : f.date_published)}</div>
                          </td>
                          <td className="small muted">
                            {(isCF ? f.gameVersions : f.game_versions ?? []).slice(0, 3).join(', ') || '—'}
                            <div className="faint">{(f.loaders ?? []).join(', ')}</div>
                          </td>
                          <td className="num small">{formatBytes(isCF ? f.fileLength : f.files[0]?.size ?? 0)}</td>
                          <td className="small">
                            {deps.length === 0 ? <span className="faint">无</span> : deps.map((d, idx) => (
                              <span className="badge" key={idx} title={CF_RELATION_LABELS[('relationType' in d ? d.relationType : 3)] ?? ('dependency_type' in d ? d.dependency_type : undefined)}>
                                {('relationType' in d ? CF_RELATION_LABELS[d.relationType] : d.dependency_type) ?? '依赖'} #{('modId' in d ? d.modId : d.project_id)}
                              </span>
                            ))}
                          </td>
                          <td style={{ textAlign: 'right' }}>
                            {isCF ? (
                              <span className="badge">{CF_RELEASE_LABELS[f.releaseType] ?? '正式版'}</span>
                            ) : <span className="badge">{f.release_type}</span>}
                            {' '}
                            <button type="button" className="btn primary sm" disabled={!targetInstance}
                              onClick={() => isCF ? downloadCFFile(f, detail as CFMod) : downloadModrinthVersion(f, detail as ModrinthProject)}>
                              <IconDownload size={12} /> 下载
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </Modal>
      )}

      {modDeleteTarget && targetInstance && (
        <Modal title="确认删除模组文件" onClose={() => setModDeleteTarget(null)}
          footer={<>
            <button type="button" className="btn" onClick={() => setModDeleteTarget(null)}>取消</button>
            <button type="button" className="btn danger" onClick={() => run(async () => {
              await api.deleteMod(targetInstance.id, modDeleteTarget.fileName);
              setModDeleteTarget(null);
              await refreshMods();
            }, '模组文件已删除')}>确认删除</button>
          </>}>
          <div className="stack">
            <Banner level="error">
              将从实例「{targetInstance.name}」的 mods 目录永久删除 <code className="mono">{modDeleteTarget.fileName}</code>（{formatBytes(modDeleteTarget.size)}），此操作不可撤销。
            </Banner>
            <div className="small faint">仅允许删除该实例模组目录下的 .jar / .zip（含 .disabled）普通文件，拒绝符号链接与路径穿越。</div>
          </div>
        </Modal>
      )}

      {mrpackPick && (
        <Modal title="确认导入 Modrinth .mrpack" onClose={() => !mrpackBusy && setMrpackPick(null)}
          footer={<>
            <button type="button" className="btn" disabled={mrpackBusy} onClick={() => setMrpackPick(null)}>取消</button>
            <button type="button" className="btn primary" disabled={mrpackBusy} onClick={() => void confirmMrpack()}>
              {mrpackBusy ? '正在创建导入任务…' : '确认导入'}
            </button>
          </>}>
          <div className="stack" style={{ gap: 12 }}>
            <Banner level="info">
              <strong>{mrpackPick.name}</strong> · Minecraft {mrpackPick.versionId} · {mrpackPick.loader === 'vanilla' ? '原版' : `${mrpackPick.loader}${mrpackPick.loaderVersion ? ` ${mrpackPick.loaderVersion}` : ''}`}
              <div className="small faint" style={{ marginTop: 4 }}>
                来源文件：{mrpackPick.fileName} · 必需文件 {mrpackPick.requiredFiles} 个（{formatBytes(mrpackPick.requiredBytes)}）· 覆盖文件 {mrpackPick.overrides} 个 · 跳过客户端不支持 {mrpackPick.skippedFiles} 个
              </div>
            </Banner>
            {mrpackPick.summary && <div className="small muted">{mrpackPick.summary}</div>}
            {mrpackPick.warnings.length > 0 && (
              <Banner level="warn">{mrpackPick.warnings.join('；')}</Banner>
            )}
            <div className="field">
              <label>新实例名称</label>
              <input className="input" value={mrpackName} maxLength={64} onChange={(e) => setMrpackName(e.target.value)} />
            </div>
            <div className="stack" style={{ gap: 6 }}>
              <div className="section-label">可选文件（默认不下载，勾选后才会安装）</div>
              {mrpackPick.optionalFiles.length === 0 ? (
                <div className="small faint">该整合包没有客户端可选文件。</div>
              ) : (
                <div className="scroll-box" style={{ maxHeight: 220 }}>
                  {mrpackPick.optionalFiles.map((f) => {
                    const checked = mrpackOptional.includes(f.path);
                    return (
                      <label className="row small" key={f.path} style={{ padding: '4px 0' }}>
                        <input type="checkbox" checked={checked} onChange={(e) => setMrpackOptional((prev) =>
                          e.target.checked ? [...prev, f.path] : prev.filter((p) => p !== f.path))} />
                        <span className="mono" style={{ wordBreak: 'break-all' }}>{f.path}</span>
                        <span className="faint num" style={{ marginLeft: 'auto' }}>{formatBytes(f.fileSize)}</span>
                      </label>
                    );
                  })}
                </div>
              )}
            </div>
            <div className="small faint">
              导入将创建独立目录、预检安全路径并校验文件哈希；下载或解压失败会完整回滚，不影响现有实例。导入完成后若 Minecraft / loader 尚未安装，界面会标示「待安装」并提供安装入口。
            </div>
            {mrpackPick.ignoredServerEntries > 0 && (
              <div className="small faint">已忽略 {mrpackPick.ignoredServerEntries} 个 server-overrides 条目，仅应用客户端覆盖层。</div>
            )}
          </div>
        </Modal>
      )}

      {targetInstance?.modpack?.source === 'modrinth' && (
        <Banner level={targetVersionInstalled ? 'info' : 'warn'} actions={!targetVersionInstalled ? (
          <button type="button" className="btn sm primary" onClick={() => run(() => api.installVersion({
            versionId: targetInstance.versionId,
            loader: targetInstance.loader,
            loaderVersion: targetInstance.loaderVersion,
          }), '已加入 Minecraft / loader 安装队列')}>安装 Minecraft / loader</button>
        ) : undefined}>
          当前实例来自 Modrinth .mrpack「{targetInstance.modpack.name} {targetInstance.modpack.version}」，
          {targetInstance.modpack.mrpack
            ? `已安装 ${targetInstance.modpack.mrpack.requiredFiles} 个必需文件、${targetInstance.modpack.mrpack.optionalInstalled.length} 个可选文件与 ${targetInstance.modpack.mrpack.appliedOverrides} 个覆盖文件。`
            : ''}
          {targetVersionInstalled
            ? '所需 Minecraft / loader 已安装。'
            : ' 所需 Minecraft / loader 尚未安装（待安装），请点击右侧按钮或前往「版本管理」安装后再启动。'}
        </Banner>
      )}
      {targetInstance?.modpack && (targetInstance.modpack.source ?? 'curseforge') === 'curseforge' && (
        <Banner level="info">
          当前实例来自 CurseForge 整合包「{targetInstance.modpack.name} {targetInstance.modpack.version}」，包含 {targetInstance.modpack.requiredFiles.length} 个 CurseForge 模组文件引用。
          可在上方点击「下载整合包所需模组」逐一获取（需配置 API key）。
        </Banner>
      )}
    </div>
  );
};
