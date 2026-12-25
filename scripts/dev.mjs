// Cross-platform development launcher (Windows / macOS / Linux).
// Electron main is compiled TypeScript (dist-electron/main/index.js), NOT a tsx entry:
//   1. build main + preload once with tsc
//   2. start Vite dev server (renderer with HMR) and optionally tsc --watch
//   3. launch Electron with VITE_DEV_SERVER_URL so main.loadURL() hits Vite
//   4. terminate every child process on exit / Ctrl+C / error
import {
  ROOT,
  createCleanupRegistry,
  electronBinary,
  fail,
  localNodeBin,
  runSync,
  spawnManaged,
  waitForHttp,
} from './lib/child.mjs';

const args = process.argv.slice(2);
if (args.includes('--help') || args.includes('-h')) {
  console.log(`用法：node scripts/dev.mjs [--no-watch] [--port=5173]
  --no-watch      不启动主进程 tsc --watch（仅首次编译）
  --port=<number> Vite 开发服务器端口（默认 5173）`);
  process.exit(0);
}

const watch = !args.includes('--no-watch');
const portArg = args.find((a) => a.startsWith('--port='));
const port = portArg ? Number(portArg.slice('--port='.length)) : 5173;
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  fail(`无效端口：${portArg}`);
  process.exit(1);
}

const tsc = localNodeBin('typescript', 'bin/tsc');
const vite = localNodeBin('vite', 'bin/vite.js');
const cleanup = createCleanupRegistry();

function onUnexpectedExit(child, label, isSettled) {
  return new Promise((_, reject) => {
    child.once('exit', (code, signal) => {
      if (!isSettled()) reject(new Error(`${label} 提前退出（退出码 ${code ?? 'null'}，信号 ${signal ?? 'none'}）`));
    });
    child.once('error', (err) => {
      if (!isSettled()) reject(new Error(`${label} 启动失败：${err.message}`));
    });
  });
}

async function main() {
  try {
    runSync('编译 Electron 主进程 / preload → dist-electron', process.execPath, [
      tsc, '-p', 'tsconfig.node.json',
    ], { cwd: ROOT });
  } catch (err) {
    fail(err.message, '先运行 npm ci，再检查 TypeScript 报错；不要直接用 tsx 运行 Electron 主进程。');
    process.exit(1);
  }

  if (watch) {
    const watcher = cleanup.add(spawnManaged('main:watch', process.execPath, [
      tsc, '-p', 'tsconfig.node.json', '--watch', '--preserveWatchOutput',
    ]));
    watcher.once('exit', (code) => {
      if (code && code !== 0) console.error(`[StarTrail] 主进程 watch 编译退出，退出码 ${code}`);
    });
  }

  const url = `http://127.0.0.1:${port}/`;
  const renderer = cleanup.add(spawnManaged('vite', process.execPath, [
    vite, '--host', '127.0.0.1', '--port', String(port), '--strictPort',
  ]));
  let ready = false;
  const earlyExit = onUnexpectedExit(renderer, 'Vite 开发服务器', () => ready);

  try {
    await Promise.race([waitForHttp(url, { timeoutMs: 45000 }), earlyExit]);
    ready = true;
  } catch (err) {
    await cleanup.shutdown();
    fail(`Vite 开发服务器未就绪：${err.message}`, `检查端口 ${port} 是否被占用，或运行 npm run build:renderer 排查构建问题。`);
    process.exit(1);
  }

  let electronPath;
  try {
    electronPath = electronBinary();
  } catch (err) {
    await cleanup.shutdown();
    fail(err.message, '先运行 npm ci；新版 Electron 若未下载二进制，可执行 npx install-electron --no，然后重试。');
    process.exit(1);
  }

  console.log(`[StarTrail] 启动 Electron（开发模式，渲染层：${url}）`);
  const electron = cleanup.add(spawnManaged('electron', electronPath, ['.'], {
    env: {
      ...process.env,
      VITE_DEV_SERVER_URL: url,
      ELECTRON_ENABLE_LOGGING: '1',
    },
  }));

  electron.once('error', async (err) => {
    await cleanup.shutdown();
    fail(`Electron 启动失败：${err.message}`, '在 Linux 无图形环境下需要 Xvfb / 显示服务；GUI 未实测成功时请勿宣称可运行。');
    process.exit(1);
  });
  electron.once('exit', async (code, signal) => {
    await cleanup.shutdown();
    if (code !== 0 || signal) {
      console.error(`[StarTrail] Electron 异常退出：code=${code ?? 'null'} signal=${signal ?? 'none'}（子进程已清理）`);
      console.error('[StarTrail] 常见原因：Linux 无图形显示/沙箱禁止 Unix socket、缺少系统库或 app.requestSingleInstanceLock 失败。');
      process.exitCode = typeof code === 'number' && code !== 0 ? code : 1;
    } else {
      console.log('[StarTrail] 开发会话已结束，子进程已清理。');
    }
  });
}

void main();
