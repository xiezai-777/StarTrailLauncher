import React, { useMemo, useState } from 'react';
import type { LoaderType, VersionManifestEntry } from '../../shared/types';
import { api, type LoaderListResult } from '../api';
import { IconRefresh, IconSearch } from '../components/Icons';
import { Banner, Empty, Modal, Panel, formatDate } from '../components/ui';
import { useApp } from '../context';

const LOADER_LABEL: Record<LoaderType, string> = {
  vanilla: '官方原版', fabric: 'Fabric', forge: 'Forge', neoforge: 'NeoForge',
};

export const VersionsPage: React.FC = () => {
  const { manifest, installedVersions, refreshVersions, run, notify } = useApp();
  const [kind, setKind] = useState<'release' | 'snapshot' | 'all'>('release');
  const [filter, setFilter] = useState('');
  const [installTarget, setInstallTarget] = useState<VersionManifestEntry | null>(null);
  const [loader, setLoader] = useState<LoaderType>('vanilla');
  const [loaderInfo, setLoaderInfo] = useState<LoaderListResult | null>(null);
  const [loaderVersion, setLoaderVersion] = useState('');
  const [loadingLoaders, setLoadingLoaders] = useState(false);
  const [loaderError, setLoaderError] = useState<string | null>(null);

  const entries = useMemo(() => {
    const all = manifest?.versions ?? [];
    const filtered = kind === 'all' ? all : all.filter((v) => v.type === kind);
    const q = filter.trim().toLowerCase();
    return q ? filtered.filter((v) => v.id.toLowerCase().includes(q)) : filtered;
  }, [manifest, kind, filter]);

  const loadLoaderInfo = async (mcVersion: string, next: LoaderType) => {
    if (next === 'vanilla') { setLoaderInfo(null); return; }
    setLoadingLoaders(true);
    setLoaderError(null);
    setLoaderVersion('');
    setLoaderInfo(null);
    try {
      const info = await api.getLoaders(mcVersion);
      setLoaderInfo(info);
      const pool = next === 'fabric' ? info.fabric : next === 'forge' ? info.forge : info.neoforge;
      const preferred = pool.find((o) => o.recommended) ?? pool[0];
      if (preferred) setLoaderVersion(preferred.version);
    } catch (e) {
      setLoaderError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoadingLoaders(false);
    }
  };

  const openInstall = async (entry: VersionManifestEntry) => {
    setInstallTarget(entry);
    setLoader('vanilla');
    setLoaderVersion('');
    setLoaderInfo(null);
    setLoaderError(null);
  };

  const changeLoader = async (next: LoaderType) => {
    setLoader(next);
    setLoaderError(null);
    setLoaderInfo(null);
    setLoaderVersion('');
    if (!installTarget || next === 'vanilla') return;
    await loadLoaderInfo(installTarget.id, next);
  };

  const loaderOptions = loaderInfo
    ? loader === 'fabric' ? loaderInfo.fabric : loader === 'forge' ? loaderInfo.forge : loaderInfo.neoforge
    : [];

  const confirmInstall = () => {
    if (!installTarget) return;
    run(async () => {
      await api.installVersion({
        versionId: installTarget.id,
        loader,
        loaderVersion: loader === 'vanilla' ? undefined : loaderVersion || undefined,
      });
      await refreshVersions();
    }, `已加入安装队列：${installTarget.id}`);
    setInstallTarget(null);
  };

  const installDisabled = loadingLoaders || !installTarget || (loader !== 'vanilla' && !loaderVersion);

  return (
    <div className="stack">
      <Panel title="官方版本清单" actions={
        <div className="row">
          <div className="tabs" role="tablist" aria-label="版本类型">
            {([['release', '正式版'], ['snapshot', '快照'], ['all', '全部']] as const).map(([k, label]) => (
              <button type="button" key={k} role="tab" aria-selected={kind === k}
                className={`tab ${kind === k ? 'active' : ''}`} onClick={() => setKind(k)}>{label}</button>
            ))}
          </div>
          <button type="button" className="btn sm" onClick={() => run(() => api.getManifest(true).then(() => refreshVersions()), '已刷新官方清单')}>
            <IconRefresh size={13} /> 刷新
          </button>
        </div>
      }>
        <div className="stack" style={{ gap: 10 }}>
          <div className="input" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <IconSearch size={14} />
            <input style={{ flex: 1, border: 'none', background: 'transparent', outline: 'none' }}
              aria-label="筛选版本" placeholder="按版本号筛选，如 1.21.4、26.4.1…" value={filter} onChange={(e) => setFilter(e.target.value)} />
            <span className="small faint num">{entries.length} 个版本</span>
          </div>
          <div className="scroll-box" style={{ maxHeight: 400 }}>
            <table className="table">
              <thead><tr><th>版本号</th><th>类型</th><th>发布时间</th><th>清单摘要</th><th style={{ textAlign: 'right' }}>操作</th></tr></thead>
              <tbody>
                {entries.slice(0, 200).map((v) => {
                  const installed = installedVersions.some((x) => x.id === v.id);
                  return (
                    <tr key={v.id}>
                      <td className="mono" style={{ fontWeight: 700 }}>{v.id}</td>
                      <td><span className={`badge ${v.type === 'release' ? 'accent' : ''}`}>{v.type}</span></td>
                      <td className="small muted num">{formatDate(v.releaseTime)}</td>
                      <td className="small faint mono">{v.sha1 ? v.sha1.slice(0, 12) + '…' : '—'}</td>
                      <td style={{ textAlign: 'right' }}>
                        <button type="button" className="btn sm" onClick={() => void openInstall(v)}>
                          {installed ? '重装 / 加载器' : '安装'}
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {entries.length === 0 && <Empty title="没有匹配的版本" hint="尝试清空筛选词或切换版本类型。" />}
            {entries.length > 200 && <div className="small faint" style={{ padding: 8 }}>仅展示前 200 项，请使用筛选缩小范围。</div>}
          </div>
        </div>
      </Panel>

      <Panel title={`已安装版本 (${installedVersions.length})`} actions={
        <button type="button" className="btn sm" onClick={() => run(() => api.scanLocalVersions().then(() => refreshVersions()), '已扫描本地版本目录')}>
          <IconRefresh size={13} /> 扫描本地版本
        </button>
      }>
        {installedVersions.length === 0 ? (
          <Empty icon="▤" title="尚未安装任何版本" hint="从上方官方清单选择版本，安装客户端 JAR、资源索引、依赖库与原生库，全部进行 SHA-1 校验。" />
        ) : (
          <div className="scroll-box" style={{ maxHeight: 360 }}>
            <table className="table">
              <thead><tr><th>版本 ID</th><th>加载器</th><th>主类</th><th>来源</th><th>安装时间</th><th style={{ textAlign: 'right' }}>操作</th></tr></thead>
              <tbody>
                {installedVersions.map((v) => (
                  <tr key={v.id}>
                    <td className="mono" style={{ fontWeight: 700 }}>{v.id}</td>
                    <td><span className="badge accent">{v.loader === 'vanilla' ? '原版' : `${v.loader} ${v.loaderVersion ?? ''}`}</span></td>
                    <td className="small faint mono" title={v.mainClass ?? ''}>{(v.mainClass ?? '—').split('.').pop()}</td>
                    <td className="small muted">{v.source}</td>
                    <td className="small muted num">{formatDate(v.installedAt)}</td>
                    <td style={{ textAlign: 'right' }}>
                      <div className="row" style={{ justifyContent: 'flex-end' }}>
                        <button type="button" className="btn sm" onClick={() => run(async () => {
                          const res = await api.verifyVersion(v.id);
                          if (res.ok) notify('success', `版本 ${v.id} 完整性校验通过`);
                          else notify('warn', `发现 ${res.problems.length} 项问题：${res.problems.slice(0, 3).join('；')}`);
                        })}>校验</button>
                        <button type="button" className="btn danger sm" onClick={() => {
                          if (window.confirm(`确定删除已安装版本 ${v.id}？\n若被实例使用将无法删除。`)) {
                            run(() => api.deleteVersion(v.id), '版本已删除');
                          }
                        }}>删除</button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Panel>

      {installTarget && (
        <Modal title={`安装 ${installTarget.id}`} onClose={() => setInstallTarget(null)}
          footer={<>
            <button type="button" className="btn" onClick={() => setInstallTarget(null)}>取消</button>
            <button type="button" className="btn primary" disabled={installDisabled} onClick={confirmInstall}>
              开始安装
            </button>
          </>}>
          <div className="stack">
            <div className="banner info">
              将从 Mojang 官方接口获取版本 JSON、客户端 JAR、资产索引、资产对象、依赖库与原生库；逐项校验 SHA-1，支持取消与断点缓存。启动器不捆绑任何游戏文件。
            </div>
            <div className="field">
              <label>加载器</label>
              <div className="tabs" role="tablist" aria-label="选择加载器">
                {(['vanilla', 'fabric', 'forge', 'neoforge'] as LoaderType[]).map((l) => (
                  <button type="button" key={l} role="tab" aria-selected={loader === l}
                    className={`tab ${loader === l ? 'active' : ''}`} onClick={() => void changeLoader(l)}>
                    {LOADER_LABEL[l]}
                  </button>
                ))}
              </div>
            </div>
            {loader !== 'vanilla' && (
              <div className="field">
                <label htmlFor="st-loader-choice">{LOADER_LABEL[loader]} 版本（从官方元数据获取）</label>
                {loadingLoaders ? (
                  <Empty icon="◌" title="正在查询加载器版本…" />
                ) : loaderError ? (
                  <Banner level="error" actions={
                    <button type="button" className="btn sm" onClick={() => void loadLoaderInfo(installTarget.id, loader)}>重试</button>
                  }>{loaderError}</Banner>
                ) : loaderOptions.length === 0 ? (
                  <Banner level="warn">{loaderInfo?.warnings.join('；') || `该 Minecraft 版本暂无可用 ${LOADER_LABEL[loader]} 构建`}</Banner>
                ) : (
                  <select id="st-loader-choice" className="select" value={loaderVersion} onChange={(e) => setLoaderVersion(e.target.value)}>
                    <option value="">请选择版本…</option>
                    {loaderOptions.map((o) => <option key={o.version} value={o.version}>{o.version}{o.recommended ? '（推荐稳定版）' : ''}</option>)}
                  </select>
                )}
                {loaderInfo && loaderInfo.warnings.length > 0 && (
                  <Banner level="warn">部分元数据获取失败：{loaderInfo.warnings.join('；')}</Banner>
                )}
                {(loader === 'forge' || loader === 'neoforge') && (
                  <div className="small faint">
                    Forge / NeoForge 通过运行官方安装器尝试静默安装客户端；部分旧版安装器不支持无人值守参数，届时会给出明确错误与手动安装指引，并可通过「扫描本地版本」识别。
                  </div>
                )}
                {loader === 'fabric' && loaderVersion && (
                  <div className="small faint">将生成派生版本 ID：<code className="mono">fabric-{installTarget.id}-{loaderVersion}</code>，可在创建实例时直接选择。</div>
                )}
              </div>
            )}
          </div>
        </Modal>
      )}
    </div>
  );
};
