// Cross-platform production launcher: build if needed, then Electron loads dist-renderer/index.html.
import fs from 'node:fs';
import path from 'node:path';
import {
  ROOT,
  createCleanupRegistry,
  electronBinary,
  fail,
  localNodeBin,
  runSync,
  spawnManaged,
} from './lib/child.mjs';

const args = process.argv.slice(2);
const forceBuild = args.includes('--build');
const mainJs = path.join(ROOT, 'dist-electron', 'main', 'index.js');
const rendererHtml = path.join(ROOT, 'dist-renderer', 'index.html');

const tsc = localNodeBin('typescript', 'bin/tsc');
const vite = localNodeBin('vite', 'bin/vite.js');

if (forceBuild || !fs.existsSync(mainJs) || !fs.existsSync(rendererHtml)) {
  try {
    runSync('类型检查（node）', process.execPath, [tsc, '-p', 'tsconfig.node.json', '--noEmit']);
    runSync('类型检查（renderer）', process.execPath, [tsc, '-p', 'tsconfig.web.json', '--noEmit']);
    runSync('构建渲染层 → dist-renderer', process.execPath, [vite, 'build']);
    runSync('构建主进程 → dist-electron', process.execPath, [tsc, '-p', 'tsconfig.node.json']);
  } catch (err) {
    fail(err.message, '先运行 npm ci，再检查 TypeScript / Vite 报错。');
    process.exit(1);
  }
}

let electronPath;
try {
  electronPath = electronBinary();
} catch (err) {
  fail(err.message, '先运行 npm ci；新版 Electron 若未下载二进制，可执行 npx install-electron --no，然后重试。');
  process.exit(1);
}

const env = { ...process.env, ELECTRON_ENABLE_LOGGING: '1' };
delete env.VITE_DEV_SERVER_URL; // production mode: main/index.ts loads dist-renderer/index.html

const cleanup = createCleanupRegistry();
console.log('[StarTrail] 启动 Electron（生产模式，加载 dist-renderer/index.html）');
const electron = cleanup.add(spawnManaged('electron', electronPath, ['.'], { env }));

electron.once('error', async (err) => {
  await cleanup.shutdown();
  fail(`Electron 启动失败：${err.message}`, 'Linux 无图形环境需要 Xvfb / 显示服务；本脚本不保证 GUI 实际启动成功。');
  process.exit(1);
});
electron.once('exit', async (code, signal) => {
  await cleanup.shutdown();
  if (code !== 0 || signal) {
    console.error(`[StarTrail] Electron 异常退出：code=${code ?? 'null'} signal=${signal ?? 'none'}（子进程已清理）`);
    process.exitCode = typeof code === 'number' && code !== 0 ? code : 1;
  } else {
    console.log('[StarTrail] 生产会话已结束，子进程已清理。');
  }
});
