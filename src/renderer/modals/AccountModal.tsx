import React, { useState } from 'react';
import type { DeviceCodeSession } from '../../shared/types';
import { PLACEHOLDER_MS_CLIENT_ID } from '../../shared/constants';
import { api } from '../api';
import { Banner, Modal } from '../components/ui';
import { useApp } from '../context';

export const AccountModal: React.FC<{ onClose: () => void }> = ({ onClose }) => {
  const { auth, refreshAuth, setPage, notify } = useApp();
  const [session, setSession] = useState<DeviceCodeSession | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      setSession(await api.startDeviceCode());
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const finish = async () => {
    setBusy(true);
    setError(null);
    try {
      const status = await api.pollDeviceCode();
      await refreshAuth();
      notify('success', `已登录：${status.username ?? '微软账号'}`);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="微软账号登录（正版验证）" onClose={onClose}
      footer={<button type="button" className="btn" onClick={onClose}>关闭</button>}>
      <div className="stack">
        <Banner level="info">
          使用微软官方 OAuth 2.0 设备码流程。需提前在 Azure Portal 注册自己的「移动和桌面应用程序」并遵守微软许可与 Minecraft 所有权要求。
          未配置 Client ID 时不会发起任何认证请求，也不存在任何离线绕过登录。
        </Banner>
        {!auth?.clientIdConfigured && (
          <Banner level="warn" actions={
            <button type="button" className="btn sm" onClick={() => { onClose(); setPage('settings'); }}>去设置</button>
          }>
            当前 Microsoft Client ID 仍为占位符 <code className="mono">{PLACEHOLDER_MS_CLIENT_ID}</code>，请先填写你注册的 Client ID。
          </Banner>
        )}
        {auth?.signedIn && <Banner level="info">当前已登录：<strong>{auth.username}</strong>（UUID：{auth.uuid}）。获取设备码不会提前清除现有凭据，仅在新登录验证成功后替换。</Banner>}
        {error && <Banner level="error">{error}</Banner>}

        {!session ? (
          <button type="button" className="btn primary" disabled={!auth?.clientIdConfigured || busy} onClick={() => void start()}>
            {busy ? '正在获取设备码…' : '获取设备码并登录'}
          </button>
        ) : (
          <div className="stack" style={{ gap: 12 }}>
            <div className="panel" style={{ textAlign: 'center', padding: 20 }}>
              <div className="section-label">请在浏览器输入以下验证码</div>
              <div className="mono" style={{ fontSize: 30, fontWeight: 800, letterSpacing: '.18em', color: 'var(--accent)' }}>
                {session.userCode}
              </div>
              <div className="small muted" style={{ marginTop: 8 }}>
                验证地址：<button type="button" className="btn ghost sm" onClick={() => void api.openMsVerification(session.verificationUri)}>
                  {session.verificationUri}
                </button>
              </div>
              <div className="small faint">有效期约 {Math.round(session.expiresIn / 60)} 分钟 · 轮询间隔 {session.interval} 秒</div>
            </div>
            <div className="row">
              <button type="button" className="btn" onClick={() => void api.openMsVerification(session.verificationUri)}>打开微软验证页面</button>
              <button type="button" className="btn primary" disabled={busy} onClick={() => void finish()}>
                {busy ? '正在验证账号与 Minecraft 所有权…' : '我已完成授权，验证并登录'}
              </button>
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
};
