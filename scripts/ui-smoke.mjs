// Cross-platform, offline, non-browser UI smoke entry point.
// Runs the declared local Vitest + JSDOM renderer UI test file directly (no Playwright,
// no external browser, no Linux-specific paths, no screenshots, no network calls).
// This only simulates renderer interactions with an explicit IPC test double; it does
// NOT verify a real Windows GUI or an actual Electron window launch.
import { spawnSync } from 'node:child_process';
import { ROOT, localNodeBin } from './lib/child.mjs';

const args = process.argv.slice(2);
if (args.includes('--help') || args.includes('-h')) {
  console.log(`用法：node scripts/ui-smoke.mjs
  离线执行本地 Vitest（JSDOM）渲染层交互冒烟测试：tests/renderer-ui.test.ts。
  跨平台，不需要 Playwright、外部浏览器或图形显示；仅模拟交互，不代表真实 Windows GUI/Electron 启动。`);
  process.exit(0);
}

const vitest = localNodeBin('vitest', 'vitest.mjs');
const res = spawnSync(process.execPath, [vitest, 'run', 'tests/renderer-ui.test.ts'], {
  cwd: ROOT,
  stdio: 'inherit',
});

if (res.error) {
  console.error(`[StarTrail] UI 冒烟测试启动失败：${res.error.message}`);
  process.exit(1);
}
if (res.signal || res.status !== 0) {
  console.error(`[StarTrail] UI 冒烟测试失败（退出码 ${res.status ?? 'null'}，信号 ${res.signal ?? 'none'}）。`);
  process.exit(typeof res.status === 'number' && res.status !== 0 ? res.status : 1);
}
console.log('[StarTrail] UI 冒烟测试通过（JSDOM 模拟交互，非真实 Windows GUI / Electron 启动）。');
