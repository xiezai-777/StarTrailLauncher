import { spawn, type ChildProcess } from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import type { Instance, LogEntry, RunningProcess } from '../shared/types';
import { buildLaunchCommand, resolveGameDir, type LaunchAuth } from './mc/command';
import { resolveVersionChain } from './mc/version';
import { ensureDir, type DataRoots } from './paths';

const MAX_LOGS = 2500;
const MAX_LINE_BUFFER = 64 * 1024;
const SAFE_ID_RE = /^[A-Za-z0-9._-]{1,128}$/;
const UUID_RE = /^(?:[0-9a-fA-F]{32}|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$/;

const SECRET_KV_RE = /((?:--)?["']?(?:accessToken|access_token|auth_access_token|auth_session|refreshToken|refresh_token|device_code|id_token|RpsTicket|identityToken)["']?\s*(?:[:=]\s*|\s+))(["']?)([^\s"',;&]+)\2/gi;
const BEARER_RE = /(\bBearer\s+)([A-Za-z0-9._~+/=-]{6,})/gi;
const XBL3_RE = /XBL3\.0\s+x=[^\s;]+;\S+/gi;
const JWT_RE = /\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\b/g;

/** Redact known access tokens and common token shapes before anything reaches logs or the renderer. */
export function redactLaunchText(text: string, secrets: Iterable<string> = []): string {
  let out = typeof text === 'string' ? text : String(text);
  const values = [...secrets]
    .filter((s): s is string => typeof s === 'string' && s.length >= 6)
    .sort((a, b) => b.length - a.length);
  for (const secret of values) {
    out = out.split(secret).join('<REDACTED>');
    try {
      out = out.split(encodeURIComponent(secret)).join('<REDACTED>');
    } catch {
      // Ignore lone surrogate pairs in untrusted log lines.
    }
  }
  out = out.replace(SECRET_KV_RE, (_m, prefix: string, quote: string) => `${prefix}${quote}<REDACTED>${quote}`);
  out = out.replace(BEARER_RE, (_m, prefix: string) => `${prefix}<REDACTED>`);
  out = out.replace(XBL3_RE, '<REDACTED>');
  out = out.replace(JWT_RE, '<REDACTED>');
  return out;
}

/** Reject malformed launch credentials before spawning a process with them on the command line. */
export function validateLaunchAuth(auth: LaunchAuth): void {
  if (!auth || typeof auth !== 'object') throw new Error('启动凭据无效，请重新登录');
  if (typeof auth.accessToken !== 'string' || auth.accessToken.length < 8 || auth.accessToken.length > 8192
    || /[\x00-\x1f\x7f]/.test(auth.accessToken)) {
    throw new Error('启动凭据无效，请重新登录');
  }
  if (typeof auth.username !== 'string' || auth.username.trim().length < 1 || auth.username.length > 64
    || /[\x00-\x1f\x7f]/.test(auth.username)) {
    throw new Error('启动凭据无效，请重新登录');
  }
  if (typeof auth.uuid !== 'string' || !UUID_RE.test(auth.uuid)) {
    throw new Error('启动凭据无效，请重新登录');
  }
  if (auth.xuid !== undefined && (typeof auth.xuid !== 'string' || (auth.xuid !== '' && !/^\d{1,32}$/.test(auth.xuid)))) {
    throw new Error('启动凭据无效，请重新登录');
  }
}

interface ProcessRecord {
  child: ChildProcess;
  startedAt: string;
  pid: number;
  secrets: string[];
  settled: boolean;
}

interface LineFeeder {
  push: (buf: Buffer) => void;
  flush: () => void;
}

export class Launcher extends EventEmitter {
  private processes = new Map<string, ProcessRecord>();
  private logs: LogEntry[] = [];
  private nextLogId = 1;
  private logFile: string;

  constructor(private readonly roots: DataRoots) {
    super();
    const day = new Date().toISOString().slice(0, 10);
    this.logFile = path.join(roots.data, 'logs', `startrail-${day}.log`);
    ensureDir(path.dirname(this.logFile));
  }

  private appendLog(
    instanceId: string,
    level: LogEntry['level'],
    source: LogEntry['source'],
    text: string,
    secrets: readonly string[] = [],
  ): void {
    const safe = redactLaunchText(text, secrets).replace(/[\r\n\0]/g, ' ').trim();
    if (!safe) return;
    const entry: LogEntry = {
      id: this.nextLogId++,
      instanceId,
      timestamp: new Date().toISOString(),
      level,
      source,
      text: safe.slice(0, 4000),
    };
    this.logs.push(entry);
    if (this.logs.length > MAX_LOGS) this.logs.splice(0, this.logs.length - MAX_LOGS);
    const safeInstanceId = SAFE_ID_RE.test(instanceId) ? instanceId : instanceId.replace(/[^\w.-]/g, '_').slice(0, 128);
    try {
      fs.appendFileSync(this.logFile, `[${entry.timestamp}] [${safeInstanceId}] [${source}] ${entry.text}\n`);
    } catch {
      // Ignore disk write failures for logs.
    }
    this.emit('log', entry);
  }

  getLogs(instanceId?: string, limit = 500): LogEntry[] {
    const filtered = instanceId ? this.logs.filter((l) => l.instanceId === instanceId) : this.logs;
    return filtered.slice(-Math.min(2000, Math.max(1, limit)));
  }

  clearLogs(): void {
    this.logs = [];
  }

  status(): RunningProcess[] {
    return [...this.processes.entries()].map(([instanceId, p]) => ({
      instanceId,
      pid: p.pid,
      startedAt: p.startedAt,
      running: true,
    }));
  }

  isRunning(instanceId: string): boolean {
    return this.processes.has(instanceId);
  }

  launch(opts: {
    instance: Instance;
    javaPath: string;
    auth: LaunchAuth;
    clientId?: string;
  }): { pid: number; commandPreview: string; warnings: string[] } {
    const { instance, javaPath, auth, clientId } = opts;
    if (!instance || !SAFE_ID_RE.test(instance.id)) throw new Error('实例标识无效');
    if (typeof javaPath !== 'string' || javaPath.trim().length < 1 || javaPath.length > 2048
      || /[\x00-\x1f\x7f]/.test(javaPath)) {
      throw new Error('Java 路径无效');
    }
    validateLaunchAuth(auth);
    if (this.processes.has(instance.id)) {
      throw new Error('该实例已在运行中');
    }

    const secrets = [auth.accessToken];
    const resolved = resolveVersionChain(this.roots, instance.versionId);
    const gameDir = resolveGameDir(this.roots, instance);
    ensureDir(gameDir);
    ensureDir(path.join(gameDir, 'mods'));

    const built = buildLaunchCommand({
      javaPath,
      resolved,
      roots: this.roots,
      gameDir,
      instance,
      auth,
      clientId,
    });

    // command.ts only performs literal replacement of the exact token; fail closed if anything leaks here.
    const safePreview = redactLaunchText(built.safePreview, secrets);
    if (safePreview.includes(auth.accessToken)) {
      throw new Error('启动命令预览脱敏失败，已阻止启动');
    }
    const safeWarnings = built.warnings.map((w) => redactLaunchText(w, secrets));

    for (const w of safeWarnings) this.appendLog(instance.id, 'warn', 'launcher', w, secrets);
    this.appendLog(instance.id, 'info', 'launcher',
      `启动实例「${instance.name}」，版本 ${instance.versionId}，Java ${javaPath}`, secrets);
    this.appendLog(instance.id, 'debug', 'launcher', `命令（已隐藏凭据）：${safePreview}`, secrets);

    let child: ChildProcess;
    try {
      child = spawn(javaPath, built.args, {
        cwd: gameDir,
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (err) {
      const reason = redactLaunchText(err instanceof Error ? err.message : String(err), secrets);
      this.appendLog(instance.id, 'error', 'launcher', `进程错误：${reason}`, secrets);
      throw new Error('无法启动 Java 进程：请检查 Java 路径与权限');
    }
    if (!child.pid) {
      // Attach a handler so a late 'error' event cannot crash the main process.
      child.on('error', () => undefined);
      this.appendLog(instance.id, 'error', 'launcher', '无法启动 Java 进程：未获得进程 PID', secrets);
      throw new Error('无法启动 Java 进程');
    }

    const startedAt = new Date().toISOString();
    const record: ProcessRecord = { child, startedAt, pid: child.pid, secrets, settled: false };
    this.processes.set(instance.id, record);

    const makeFeeder = (source: 'stdout' | 'stderr'): LineFeeder => {
      let pending = '';
      const emitLine = (line: string) => {
        if (!line.trim()) return;
        const text = redactLaunchText(line, secrets);
        const level: LogEntry['level'] = source === 'stderr' && /error|exception|fatal/i.test(text)
          ? 'error'
          : source === 'stderr' ? 'warn' : 'info';
        this.appendLog(instance.id, level, source, text, secrets);
      };
      return {
        push: (buf: Buffer) => {
          pending += buf.toString('utf8').replace(/\0/g, '');
          let nl: number;
          while ((nl = pending.indexOf('\n')) !== -1) {
            const line = pending.slice(0, nl).replace(/\r$/, '');
            pending = pending.slice(nl + 1);
            emitLine(line);
          }
          if (pending.length > MAX_LINE_BUFFER) {
            emitLine(pending);
            pending = '';
          }
        },
        flush: () => {
          if (pending.trim()) emitLine(pending);
          pending = '';
        },
      };
    };

    const stdoutFeeder = makeFeeder('stdout');
    const stderrFeeder = makeFeeder('stderr');
    child.stdout?.on('data', (d: Buffer) => stdoutFeeder.push(d));
    child.stderr?.on('data', (d: Buffer) => stderrFeeder.push(d));

    const finalize = (exitCode: number, reason?: string, signal?: NodeJS.Signals | null) => {
      if (record.settled) return;
      record.settled = true;
      stdoutFeeder.flush();
      stderrFeeder.flush();
      if (this.processes.get(instance.id) === record) this.processes.delete(instance.id);
      if (reason) {
        this.appendLog(instance.id, 'error', 'launcher', `进程错误：${reason}`, secrets);
      } else {
        this.appendLog(instance.id, exitCode === 0 ? 'info' : 'warn', 'launcher',
          `游戏进程已退出，退出码 ${exitCode}${signal ? `，信号 ${signal}` : ''}`, secrets);
      }
      this.emit('exit', { instanceId: instance.id, exitCode, reason });
    };

    child.on('error', (err) => {
      const reason = redactLaunchText(err.message, secrets);
      finalize(-1, reason);
    });
    child.on('close', (code, signal) => {
      finalize(code ?? -1, undefined, signal);
    });

    return { pid: record.pid, commandPreview: safePreview, warnings: safeWarnings };
  }

  stop(instanceId: string): boolean {
    const proc = this.processes.get(instanceId);
    if (!proc) return false;
    try {
      proc.child.kill();
      return true;
    } catch (err) {
      this.appendLog(instanceId, 'warn', 'launcher',
        `停止进程失败：${redactLaunchText(err instanceof Error ? err.message : String(err), proc.secrets)}`, proc.secrets);
      return false;
    }
  }

  stopAll(): void {
    for (const id of [...this.processes.keys()]) this.stop(id);
  }
}
