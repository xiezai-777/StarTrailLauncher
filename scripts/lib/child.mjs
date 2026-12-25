// Cross-platform child-process helpers for StarTrail dev/start/pack scripts.
// Uses only Node built-ins and packages already present in package-lock.json.
import { spawn, spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const ROOT = path.resolve(HERE, '../..');
const require = createRequire(path.join(ROOT, 'package.json'));

export function localNodeBin(pkgName, relativeBinPath) {
  const pkgJson = require.resolve(`${pkgName}/package.json`);
  return path.join(path.dirname(pkgJson), relativeBinPath);
}

export function electronBinary() {
  const p = require('electron');
  if (typeof p !== 'string' || !p) {
    throw new Error('无法解析 Electron 可执行文件（node_modules/electron 可能未正确安装）。');
  }
  return p;
}

export function fail(message, hint) {
  console.error(`\n[StarTrail] 错误：${message}`);
  if (hint) console.error(`[StarTrail] 建议：${hint}`);
  process.exitCode = 1;
}

export function runSync(label, cmd, args, options = {}) {
  console.log(`[StarTrail] ${label}`);
  const res = spawnSync(cmd, args, {
    cwd: ROOT,
    stdio: 'inherit',
    ...options,
  });
  if (res.error) {
    throw new Error(`${label} 启动失败：${res.error.message}`);
  }
  if (res.status !== 0) {
    throw new Error(`${label} 失败（退出码 ${res.status ?? 'unknown'}）`);
  }
}

export function killTree(child, signal = 'SIGTERM') {
  if (!child || child.exitCode !== null || child.signalCode !== null || !child.pid) return;
  if (process.platform === 'win32') {
    try {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    } catch {
      try { child.kill(); } catch { /* already gone */ }
    }
    return;
  }
  try {
    // Children are spawned in their own process group (detached on POSIX).
    process.kill(-child.pid, signal);
  } catch (err) {
    if (err?.code !== 'ESRCH') {
      try { child.kill(signal); } catch { /* already gone */ }
    }
  }
}

export function createCleanupRegistry() {
  const children = new Set();
  let closed = false;

  const dispose = (signal = 'SIGTERM') => {
    if (closed) return;
    closed = true;
    for (const child of children) killTree(child, signal);
    children.clear();
  };

  // Graceful shutdown: let direct children (e.g. Vite) close their own subprocesses
  // first, then force-kill any survivors in their process group.
  const shutdown = async (exitCode = 0) => {
    if (closed) return;
    closed = true;
    const list = [...children];
    for (const child of list) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      if (process.platform === 'win32') killTree(child, 'SIGTERM');
      else {
        try { child.kill('SIGTERM'); } catch { /* already gone */ }
      }
    }
    await Promise.race([
      Promise.all(list.map((child) => child.exitCode !== null || child.signalCode !== null
        ? Promise.resolve()
        : new Promise((r) => child.once('exit', r)))),
      new Promise((r) => setTimeout(r, 1200)),
    ]);
    for (const child of list) killTree(child, 'SIGKILL');
    children.clear();
  };

  const signalHandler = (signal) => {
    void shutdown().then(() => process.exit(signal === 'SIGINT' ? 130 : 143));
  };
  for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(sig, () => signalHandler(sig));
  }
  process.on('exit', () => dispose());

  return { add, dispose, shutdown };

  function add(child) {
    if (closed) {
      killTree(child);
      return child;
    }
    children.add(child);
    child.once('exit', () => children.delete(child));
    return child;
  }
}

export function spawnManaged(name, cmd, args, options = {}) {
  const child = spawn(cmd, args, {
    cwd: ROOT,
    // Own process group on POSIX so killTree can terminate grandchildren (e.g. esbuild).
    detached: process.platform !== 'win32',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  });

  const prefix = `[${name}] `;
  const attach = (stream, target) => {
    let buffer = '';
    stream.setEncoding('utf8');
    stream.on('data', (chunk) => {
      buffer += chunk;
      const lines = buffer.split(/\r?\n/);
      buffer = lines.pop() ?? '';
      for (const line of lines) target.write(prefix + line + '\n');
    });
    stream.on('end', () => {
      if (buffer) target.write(prefix + buffer + '\n');
    });
  };
  attach(child.stdout, process.stdout);
  attach(child.stderr, process.stderr);
  return child;
}

export async function waitForHttp(url, { timeoutMs = 30000, intervalMs = 250 } = {}) {
  const deadline = Date.now() + timeoutMs;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(2000) });
      if (res.ok) return true;
      lastError = `HTTP ${res.status}`;
    } catch (err) {
      lastError = err?.message || String(err);
    }
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  throw new Error(`等待 ${url} 就绪超时（${timeoutMs}ms，最后错误：${lastError}）`);
}

export function isNetworkError(text) {
  return /socket hangup|ECONNRESET|ETIMEDOUT|ERR_PROXY_TUNNEL|ENOTFOUND|EAI_AGAIN|EPIPE|ECONNREFUSED|unable to download|cannot download|download failed|network|proxy|getaddrinfo/i.test(String(text));
}

// Strip workspace paths, URL credentials/queries and token-like assignments before
// writing or printing failure logs (safe for public CI artifacts).
export function sanitizeLogText(text, rootDir = ROOT) {
  return String(text ?? '')
    .replaceAll(rootDir, '<ROOT>')
    .replace(/\b([a-zA-Z][a-zA-Z0-9+.-]*):\/\/[^^\s'"<>)[\]]+/g, (match) => {
      const trailing = /[.,;]+$/.exec(match)?.[0] ?? '';
      const candidate = match.slice(0, match.length - trailing.length);
      try {
        const u = new URL(candidate);
        return `${u.protocol}//${u.host}${u.pathname}${trailing}`;
      } catch {
        return `<redacted-url>${trailing}`;
      }
    })
    .replace(/([?&](?:token|access_token|api_key|apikey|key|sig|signature|code|client_secret|password)\s*=)[^&\s'"<>]+/gi, '$1<redacted>')
    .replace(/\b((?:authorization|bearer|x-api-key|api[-_]?key|token|password|secret)\s*[:=]\s*)(?:Bearer\s+)?\S+/gi, '$1<redacted>');
}
