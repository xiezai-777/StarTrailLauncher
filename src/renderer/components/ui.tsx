import React, { useEffect, useRef } from 'react';
import { IconClose } from './Icons';

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  let i = 0;
  let v = bytes;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(i === 0 ? 0 : v >= 100 ? 0 : 1)} ${units[i]}`;
}

export function formatDate(iso?: string): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return d.toLocaleString('zh-CN', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' });
}

export const Panel: React.FC<{
  title?: string;
  actions?: React.ReactNode;
  children: React.ReactNode;
  className?: string;
}> = ({ title, actions, children, className = '' }) => (
  <section className={`panel ${className}`}>
    {title && (
      <div className="panel-head">
        <span className="panel-title">{title}</span>
        {actions && <div className="row">{actions}</div>}
      </div>
    )}
    <div className="panel-body">{children}</div>
  </section>
);

export const Banner: React.FC<{
  level?: 'info' | 'warn' | 'error';
  children: React.ReactNode;
  actions?: React.ReactNode;
  role?: 'alert' | 'status';
}> = ({ level = 'warn', children, actions, role }) => (
  <div className={`banner ${level}`} role={role ?? (level === 'error' ? 'alert' : 'status')}>
    <div className="grow">{children}</div>
    {actions && <div className="row">{actions}</div>}
  </div>
);

export const Empty: React.FC<{ icon?: string; title: string; hint?: string; actions?: React.ReactNode }> = ({
  icon = '✦', title, hint, actions,
}) => (
  <div className="empty">
    <div className="empty-icon" aria-hidden="true">{icon}</div>
    <div className="empty-title">{title}</div>
    {hint && <div className="small" style={{ maxWidth: 380 }}>{hint}</div>}
    {actions && <div className="row" style={{ marginTop: 6 }}>{actions}</div>}
  </div>
);

export const ProgressBar: React.FC<{ value: number; error?: boolean }> = ({ value, error }) => (
  <div className={`progress ${error ? 'error' : ''}`} role="progressbar"
    aria-valuenow={Math.round(value)} aria-valuemin={0} aria-valuemax={100}>
    <span style={{ width: `${Math.max(0, Math.min(100, value))}%` }} />
  </div>
);

const FOCUSABLE = 'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

export const Modal: React.FC<{
  title: string;
  onClose: () => void;
  children: React.ReactNode;
  footer?: React.ReactNode;
  wide?: boolean;
}> = ({ title, onClose, children, footer, wide }) => {
  const dialogRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const dialog = dialogRef.current;
    const body = dialog?.querySelector<HTMLElement>('.modal-body');
    const first = body?.querySelector<HTMLElement>(FOCUSABLE) ?? dialog?.querySelector<HTMLElement>(FOCUSABLE);
    (first ?? dialog)?.focus();

    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
        return;
      }
      if (e.key !== 'Tab' || !dialog) return;
      const items = [...dialog.querySelectorAll<HTMLElement>(FOCUSABLE)];
      if (!items.length) return;
      const head = items[0];
      const tail = items[items.length - 1];
      if (e.shiftKey && document.activeElement === head) {
        e.preventDefault();
        tail.focus();
      } else if (!e.shiftKey && document.activeElement === tail) {
        e.preventDefault();
        head.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      previous?.focus?.();
    };
  }, [onClose]);

  return (
    <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div ref={dialogRef} tabIndex={-1} className={`modal ${wide ? 'wide' : ''}`} role="dialog" aria-modal="true" aria-label={title}>
        <div className="modal-head">
          <span className="modal-title">{title}</span>
          <button type="button" className="icon-btn" onClick={onClose} aria-label="关闭"><IconClose size={15} /></button>
        </div>
        <div className="modal-body">{children}</div>
        {footer && <div className="modal-foot">{footer}</div>}
      </div>
    </div>
  );
};

export const StatusDot: React.FC<{ status: string }> = ({ status }) => (
  <span className={`status-dot ${status}`} aria-hidden="true" />
);
