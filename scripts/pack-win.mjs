// Reproducible Windows packaging entry point (Windows / macOS / Linux).
// Strategy:
//   --dir (default/recommended): electron-builder --win --dir --x64 -c.win.signAndEditExecutable=false
//     then a deterministic full ZIP of release/win-unpacked (yazl, sorted, fixed mtime).
//   --portable / --nsis / --all: unsigned NSIS-based builds for normal Windows hosts.
// Network downloads are attempted AT MOST ONCE per invocation (no retry loop): a proxy/socket
// hangup is recorded in a sanitized release/pack-win-*-failure.log and an honest source-bundle
// fallback ZIP can be produced with --fallback. No code signing, no publish, no secrets.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import {
  ROOT,
  fail,
  isNetworkError,
  localNodeBin,
  runSync,
  sanitizeLogText,
} from './lib/child.mjs';
import { createDeterministicZip } from './lib/zip.mjs';

const require = createRequire(path.join(ROOT, 'package.json'));
const yauzl = require('yauzl');

const args = process.argv.slice(2);
if (args.includes('--help') || args.includes('-h')) {
  console.log(`用法：node scripts/pack-win.mjs [--dir|--portable|--nsis|--all] [选项]
  --dir           默认：--win --dir --x64 -c.win.signAndEditExecutable=false，并打包完整 ZIP
  --portable      生成未签名便携 exe（Windows 本机）
  --nsis          生成未签名 NSIS 安装程序（Windows 本机）
  --all           Windows 本机一次构建 dir + portable + nsis（仅下载一次 Electron）
  --no-build      跳过构建步骤（需已存在 dist-electron 与 dist-renderer）
  --fallback      网络失败时生成「源码构建包」ZIP（非 Windows 可执行文件）
  --no-fallback   禁用上述 fallback
  --try-cross     在非 Windows 主机上仍尝试一次 portable/nsis 交叉构建（通常不推荐）
  --timeout=<ms>  electron-builder 单次超时（默认 240000）`);
  process.exit(0);
}

const modes = ['dir', 'portable', 'nsis', 'all'];
const mode = modes.find((m) => args.includes(`--${m}`)) ?? 'dir';
const noBuild = args.includes('--no-build');
const tryCross = args.includes('--try-cross');
const fallbackOption = args.includes('--no-fallback') ? false
  : args.includes('--fallback') || (process.platform !== 'win32' && mode === 'dir');
const timeoutArg = args.find((a) => a.startsWith('--timeout='));
const timeout = timeoutArg ? Number(timeoutArg.slice('--timeout='.length)) : 240000;
if (!Number.isFinite(timeout) || timeout < 1000) {
  fail(`无效超时：${timeoutArg}`);
  process.exit(1);
}

const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const version = pkg.version;
const releaseDir = path.join(ROOT, 'release');
fs.mkdirSync(releaseDir, { recursive: true });
const cacheElectron = path.join(ROOT, '.cache', 'electron');
const cacheBuilder = path.join(ROOT, '.cache', 'electron-builder');

// Only an explicit, fixed allowlist may enter the fallback bundle.
// Never copy whole directories such as tests/ (tests/.tmp contains runtime data,
// jars, dlls, zips and JSON fixtures) and never read credential/token/log files.
const ALLOWED_ROOT_FILES = new Set([
  '.env.example', '.gitignore', 'LICENSE', 'README.md',
  'electron-builder.yml', 'index.html', 'package-lock.json', 'package.json',
  'tsconfig.json', 'tsconfig.node.json', 'tsconfig.web.json', 'vite.config.ts',
]);
const ALLOWED_TREES = [
  { dir: 'src', allow: (rel) => /\.(?:ts|tsx|css)$/.test(rel) },
  { dir: 'scripts', allow: (rel) => /\.mjs$/.test(rel) },
  { dir: 'dist-electron', allow: (rel) => /\.(?:js|js\.map)$/.test(rel) },
  { dir: 'dist-renderer', allow: (rel) => /\.(?:js|js\.map|css|html|svg|png|woff2)$/.test(rel) },
  { dir: 'tests', allow: (rel) => /\.test\.tsx?$/.test(rel) },
];
// Skip every dot-prefixed segment (hidden dirs/files such as .git, .cache, .env)
// in addition to build/cache directories. .env.example is handled separately below.
const SKIP_SEGMENT = /^(?:\..*|node_modules|release|dist|coverage|cache|tmp|logs?)$/i;
const SENSITIVE_NAME = /(?:secret|credential|token|password|api[-_]?key|\.env|\.log$|\.tmp$|\.bak$)/i;

function sha256(file) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(file));
  return hash.digest('hex');
}

function isSafeRegularFile(abs) {
  try {
    const st = fs.lstatSync(abs);
    return st.isFile() && !st.isSymbolicLink();
  } catch {
    return false;
  }
}

function hasPeHeader(file) {
  const fd = fs.openSync(file, 'r');
  try {
    const buf = Buffer.alloc(2);
    return fs.readSync(fd, buf, 0, 2, 0) === 2 && buf.toString('ascii') === 'MZ';
  } finally {
    fs.closeSync(fd);
  }
}

// yauzl's openReadStream validates uncompressed size by default, NOT CRC-32.
// Node 22.2+ provides zlib.crc32(data, value) for incremental streaming CRC updates.
async function verifyZip(zipPath, { requireExe = false } = {}) {
  if (typeof zlib.crc32 !== 'function') {
    throw new Error('当前 Node 版本不支持 zlib.crc32（需要 Node >= 22.2.0），无法执行 CRC 校验。');
  }
  return new Promise((resolve, reject) => {
    yauzl.open(zipPath, { lazyEntries: true, validateEntrySizes: true }, (err, zip) => {
      if (err) return reject(err);
      let entries = 0;
      let hasExe = false;
      zip.readEntry();
      zip.on('entry', (entry) => {
        entries += 1;
        if (/(?:^|\/)StarTrail\.exe$/i.test(entry.fileName)) hasExe = true;
        zip.openReadStream(entry, (streamErr, stream) => {
          if (streamErr) return reject(streamErr);
          let crc = 0;
          let bytes = 0;
          stream.on('data', (chunk) => {
            bytes += chunk.length;
            crc = zlib.crc32(chunk, crc);
          });
          stream.on('error', reject);
          stream.on('end', () => {
            if (bytes !== entry.uncompressedSize) {
              return reject(new Error(`ZIP 条目大小不匹配：${entry.fileName}（预期 ${entry.uncompressedSize}，实际 ${bytes}）`));
            }
            const actualCrc = crc >>> 0;
            const expectedCrc = entry.crc32 >>> 0;
            if (actualCrc !== expectedCrc) {
              return reject(new Error(`ZIP 条目 CRC 校验失败：${entry.fileName}（预期 ${expectedCrc.toString(16)}，实际 ${actualCrc.toString(16)}）`));
            }
            zip.readEntry();
          });
        });
      });
      zip.on('error', reject);
      zip.on('end', () => {
        if (entries === 0) return reject(new Error(`ZIP 为空：${path.basename(zipPath)}`));
        if (requireExe && !hasExe) return reject(new Error(`ZIP 缺少 StarTrail.exe：${path.basename(zipPath)}`));
        resolve({ entries, hasExe });
      });
    });
  });
}

function buildProject() {
  const tsc = localNodeBin('typescript', 'bin/tsc');
  const vite = localNodeBin('vite', 'bin/vite.js');
  runSync('类型检查（node）', process.execPath, [tsc, '-p', 'tsconfig.node.json', '--noEmit']);
  runSync('类型检查（renderer）', process.execPath, [tsc, '-p', 'tsconfig.web.json', '--noEmit']);
  runSync('构建渲染层 → dist-renderer', process.execPath, [vite, 'build']);
  runSync('构建主进程 → dist-electron', process.execPath, [tsc, '-p', 'tsconfig.node.json']);
}

function builderArgs() {
  const base = ['--x64', '-c.win.signAndEditExecutable=false', '--publish', 'never'];
  switch (mode) {
    case 'dir':
      return ['--win', '--dir', ...base];
    case 'portable':
      return ['--win', 'portable', ...base];
    case 'nsis':
      return ['--win', 'nsis', ...base];
    case 'all':
      return ['--win', 'dir', '--win', 'portable', '--win', 'nsis', ...base];
    default:
      throw new Error(`未知模式：${mode}`);
  }
}

function writeFailureLog(output, extra = '') {
  const log = path.join(releaseDir, `pack-win-${mode}-failure.log`);
  const text = sanitizeLogText([
    `StarTrail ${version} | mode=${mode} | platform=${process.platform}`,
    `command: electron-builder ${builderArgs().join(' ')}`,
    `cache: ${cacheBuilder}`,
    'note: single attempt, no automatic retry',
    extra,
    '--- output (sanitized) ---',
    output,
    '',
  ].join('\n'));
  fs.writeFileSync(log, text, 'utf8');
  console.error(`[StarTrail] 失败日志已保存（已脱敏）：${log}`);
}

// .env.example is the only env file allowed in the fallback bundle, and only
// with empty or explicit YOUR_* placeholder values (never real credentials).
function assertPlaceholderEnvExample(abs) {
  for (const line of fs.readFileSync(abs, 'utf8').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = trimmed.indexOf('=');
    if (eq < 0) continue;
    const value = trimmed.slice(eq + 1).trim();
    if (value !== '' && !/^YOUR_[A-Z0-9_]+$/.test(value)) {
      throw new Error('.env.example 仅允许占位符值，检测到疑似真实凭据，已中止打包。');
    }
  }
}

function collectAllowlistedFiles() {
  const files = [];
  for (const rel of ALLOWED_ROOT_FILES) {
    const abs = path.join(ROOT, rel);
    if (!isSafeRegularFile(abs)) continue;
    if (rel !== '.env.example' && SENSITIVE_NAME.test(rel)) continue;
    if (rel === '.env.example') assertPlaceholderEnvExample(abs);
    files.push(rel);
  }
  for (const tree of ALLOWED_TREES) {
    const base = path.join(ROOT, tree.dir);
    if (!fs.existsSync(base)) continue;
    try {
      if (fs.lstatSync(base).isSymbolicLink() || !fs.lstatSync(base).isDirectory()) continue;
    } catch {
      continue;
    }
    const walk = (dir) => {
      const entries = fs.readdirSync(dir, { withFileTypes: true })
        .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
      for (const entry of entries) {
        const abs = path.join(dir, entry.name);
        let st;
        try { st = fs.lstatSync(abs); } catch { continue; }
        if (st.isSymbolicLink()) continue;
        const rel = path.relative(ROOT, abs).split(path.sep).join('/');
        if (rel.split('/').some((seg) => SKIP_SEGMENT.test(seg))) continue;
        if (st.isDirectory()) {
          walk(abs);
        } else if (st.isFile()) {
          if (SENSITIVE_NAME.test(entry.name)) continue;
          if (!tree.allow(rel)) continue;
          files.push(rel);
        }
      }
    };
    walk(base);
  }
  return [...new Set(files)].sort();
}

async function fallbackBundle() {
  const out = path.join(releaseDir, `StarTrail-${version}-win-x64-source-bundle-fallback.zip`);
  const prefix = `StarTrail-${version}-source-bundle`;
  const note = [
    'StarTrail 源码构建包（FALLBACK，非 Windows 可执行文件）',
    '',
    '当前环境无法下载 electron-builder 所需的 Windows 构建工具链（Electron win32 zip / NSIS / winCodeSign）。',
    '本 ZIP 仅包含严格 allowlist 内已通过 typecheck/build 的源码、脚本与渲染产物，不含 electron.exe，不能直接在 Windows 运行。',
    '打包过程不读取 .env、凭据、token、日志、缓存、符号链接或 tests/.tmp 运行数据。',
    '',
    '在 Windows 上复现完整构建：',
    '  npm ci',
    '  npm test',
    '  npm run test:ui',
    '  npm run build',
    '  npm run pack:win:dir     # --win --dir --x64 -c.win.signAndEditExecutable=false + 完整 ZIP',
    '  npm run pack:win         # dir + portable + nsis（未签名）',
    '',
  ].join('\n');
  const notePath = path.join(releaseDir, '.fallback-build-note.txt');
  fs.writeFileSync(notePath, note, 'utf8');
  try {
    const files = collectAllowlistedFiles();
    const summary = [
      note,
      `allowlist 条目数：${files.length}`,
      '仅包含：根目录固定配置/.env.example；src/*.ts,*.tsx,*.css；scripts/*.mjs；',
      'dist-electron/*.js,*.js.map；dist-renderer 构建产物；tests/*.test.ts,*.test.tsx。',
      '',
    ].join('\n');
    fs.writeFileSync(notePath, summary, 'utf8');

    // Assemble a staging directory so the fallback ZIP is deterministic too.
    const stage = path.join(ROOT, '.cache', 'fallback-stage');
    fs.rmSync(stage, { recursive: true, force: true });
    fs.mkdirSync(stage, { recursive: true });
    for (const rel of files) {
      const abs = path.join(ROOT, rel);
      if (!isSafeRegularFile(abs)) continue;
      const dest = path.join(stage, rel);
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(abs, dest);
    }
    fs.copyFileSync(notePath, path.join(stage, 'BUILD-NOTE.txt'));

    const result = await createDeterministicZip(stage, out, { prefix });
    fs.rmSync(stage, { recursive: true, force: true });
    const verified = await verifyZip(out);
    console.warn(`[StarTrail] ⚠ 已生成回退源码构建包（非 Windows 可执行文件）：${path.basename(out)}`);
    console.log(`[StarTrail] allowlist 文件 ${files.length} 项；ZIP 条目 ${verified.entries}，大小 ${result.size} bytes，SHA256 ${sha256(out)}（CRC 校验通过）`);
  } finally {
    fs.rmSync(notePath, { force: true });
  }
}

async function reportCurrentOutputs(outputs) {
  for (const item of outputs) {
    if (!isSafeRegularFile(item.file)) {
      throw new Error(`本次预期产物缺失：${path.basename(item.file)}`);
    }
    const size = fs.statSync(item.file).size;
    if (size <= 0) throw new Error(`本次产物为空：${path.basename(item.file)}`);
    let detail = '';
    if (item.zip) {
      const verified = await verifyZip(item.file, { requireExe: item.requireExe });
      detail = ` | ZIP ${verified.entries} 条目，CRC 校验通过`;
    } else if (item.exe) {
      if (!hasPeHeader(item.file)) throw new Error(`产物不是有效的 Windows PE 可执行文件：${path.basename(item.file)}`);
      detail = ' | PE 头校验通过';
    }
    console.log(`[StarTrail] 本次产物：${path.basename(item.file)} | ${size} bytes | SHA256 ${sha256(item.file)}${detail}`);
  }
  const expected = new Set(outputs.map((o) => path.basename(o.file)));
  const stale = fs.readdirSync(releaseDir)
    .filter((f) => !expected.has(f) && /\.(exe|zip)$/i.test(f) && isSafeRegularFile(path.join(releaseDir, f)))
    .sort();
  if (stale.length) {
    console.log(`[StarTrail] release/ 中另有历史文件（非本次生成，不计入当前成功）：${stale.join(', ')}`);
  }
}

function expectedOutputs() {
  const outputs = [];
  if (mode === 'dir' || mode === 'all') {
    outputs.push({
      file: path.join(releaseDir, `StarTrail-${version}-win-x64-unpacked.zip`),
      zip: true, requireExe: true,
    });
  }
  if (mode === 'portable' || mode === 'all') {
    outputs.push({ file: path.join(releaseDir, `StarTrail-Portable-${version}.exe`), exe: true });
  }
  if (mode === 'nsis' || mode === 'all') {
    outputs.push({ file: path.join(releaseDir, `StarTrail-Setup-${version}.exe`), exe: true });
  }
  return outputs;
}

async function main() {
  if (noBuild) {
    const mainJs = path.join(ROOT, 'dist-electron', 'main', 'index.js');
    const html = path.join(ROOT, 'dist-renderer', 'index.html');
    if (!isSafeRegularFile(mainJs) || !isSafeRegularFile(html)) {
      fail('使用 --no-build 但 dist-electron / dist-renderer 不存在。');
      process.exit(1);
    }
  } else {
    try {
      buildProject();
    } catch (err) {
      fail(err.message, '先运行 npm ci；构建失败不会执行 electron-builder。');
      process.exit(1);
    }
  }

  const crossUnsupported = process.platform !== 'win32' && (mode === 'portable' || mode === 'nsis' || mode === 'all');
  if (crossUnsupported && !tryCross) {
    console.warn(`[StarTrail] 当前主机为 ${process.platform}，不尝试交叉构建未签名 Windows ${mode} 安装包（避免重复失败下载）。`);
    if (fallbackOption) {
      await fallbackBundle();
      console.warn('[StarTrail] 注意：仅生成源码回退包，未生成 portable exe / NSIS exe，请勿视为 Windows 可执行产物成功。');
    } else {
      fail('请在 Windows 主机运行 npm run pack:win，或使用 npm run pack:win:dir -- --fallback。');
      process.exitCode = 1;
    }
    return;
  }

  const ebCli = localNodeBin('electron-builder', 'out/cli/cli.js');
  const cliArgs = builderArgs();
  console.log(`[StarTrail] electron-builder ${cliArgs.join(' ')}（单次尝试，不自动重试）`);
  const res = spawnSync(process.execPath, [ebCli, ...cliArgs], {
    cwd: ROOT,
    env: {
      ...process.env,
      ELECTRON_CACHE: cacheElectron,
      ELECTRON_BUILDER_CACHE: cacheBuilder,
      XDG_CACHE_HOME: path.join(ROOT, '.cache'),
      CSC_IDENTITY_AUTO_DISCOVERY: 'false',
    },
    encoding: 'utf8',
    timeout,
    maxBuffer: 32 * 1024 * 1024,
  });

  const output = sanitizeLogText(`${res.stdout || ''}${res.stderr || ''}`);
  if (output.trim()) {
    const lines = output.trimEnd().split('\n');
    console.log(lines.slice(-60).join('\n'));
  }
  const errText = `${res.error?.message || ''}\n${output}`;
  if (res.error || res.status !== 0) {
    const reason = res.error?.code === 'ETIMEDOUT'
      ? `electron-builder 超过 ${timeout}ms 超时`
      : `electron-builder 退出码 ${res.status ?? 'unknown'}${res.signal ? `，信号 ${res.signal}` : ''}`;
    writeFailureLog(errText, `reason: ${reason}`);
    if (fallbackOption && isNetworkError(errText)) {
      console.warn(`[StarTrail] ⚠ 检测到网络/下载失败（${reason}），改用本地回退包；未重复下载。`);
      await fallbackBundle();
      console.warn('[StarTrail] 注意：仅生成源码回退包，未生成 Windows 可执行产物，请勿视为打包成功。');
      process.exitCode = 0;
      return;
    }
    fail(`${reason}`, '在 Windows 主机运行 npm run pack:win，或使用 npm run pack:win:dir -- --fallback 生成回退包。');
    process.exitCode = 1;
    return;
  }

  const unpacked = path.join(releaseDir, 'win-unpacked');
  if (mode === 'dir' || (mode === 'all' && fs.existsSync(unpacked))) {
    const zipOut = path.join(releaseDir, `StarTrail-${version}-win-x64-unpacked.zip`);
    await createDeterministicZip(unpacked, zipOut);
  }
  try {
    await reportCurrentOutputs(expectedOutputs());
  } catch (err) {
    fail(`产物校验失败：${err.message}`, '请检查 release/ 中的本次产出；历史文件不能替代当前构建。');
    process.exitCode = 1;
  }
}

await main();
