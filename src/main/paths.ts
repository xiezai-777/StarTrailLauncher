import fs from 'node:fs';
import path from 'node:path';

export class PathSafetyError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'PathSafetyError';
  }
}

const CONTROL_CHARS = /[\x00-\x1f\x7f]/;
const ILLEGAL_CHARS = /[<>"|?*:]/;
// Windows device names (including numeric COM/LPT ports and console aliases).
const WINDOWS_RESERVED = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]|conin\$|conout\$|clock\$)$/i;

function isReservedStem(segment: string): boolean {
  const stem = segment.split('.')[0].replace(/[. ]+$/g, '');
  return WINDOWS_RESERVED.test(stem);
}

function isInside(root: string, candidate: string): boolean {
  const rel = path.relative(root, candidate);
  return rel === '' || (rel !== '..' && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel));
}

function realpathOrNull(target: string): string | null {
  try {
    return fs.realpathSync(target);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code === 'ENOENT' || code === 'ENOTDIR') return null;
    throw new PathSafetyError('路径解析失败');
  }
}

/** Reject absolute paths, drive/UNC prefixes, traversal, control characters and unsafe Windows segments. */
export function assertRelativeSafe(rel: string): string {
  if (typeof rel !== 'string' || rel.length === 0 || rel.length > 4096) {
    throw new PathSafetyError('路径为空或过长');
  }
  if (rel.includes('\0')) throw new PathSafetyError('路径包含空字符');
  if (CONTROL_CHARS.test(rel)) throw new PathSafetyError('路径包含控制字符');
  const normalized = rel.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[A-Za-z]:/.test(normalized)) {
    throw new PathSafetyError('禁止绝对路径或盘符');
  }
  const segments = normalized.split('/');
  for (const seg of segments) {
    if (seg === '') continue;
    if (seg === '..') throw new PathSafetyError('路径包含上级目录跳转');
    // Win32 strips trailing dots and spaces from path components, which can turn
    // ".. " into ".." or silently collide with another file.
    if (/[. ]$/.test(seg) || seg.trim() === '') {
      throw new PathSafetyError('路径包含 Windows 保留的尾随点或空格');
    }
    if (ILLEGAL_CHARS.test(seg)) throw new PathSafetyError('路径包含非法字符');
    if (isReservedStem(seg)) throw new PathSafetyError('路径包含 Windows 保留设备名');
  }
  // Node's win32.normalize prefixes ".\" for reserved-derived stems (e.g. "CON_")
  // when no colon is present; reject those instead of returning a prefixed path.
  if (path.win32.normalize(segments.join('\\')).startsWith('.\\')) {
    throw new PathSafetyError('路径包含 Windows 保留设备名');
  }
  const result = path.normalize(segments.join(path.sep));
  if (result === '..' || result.startsWith(`..${path.sep}`) || path.isAbsolute(result)) {
    throw new PathSafetyError('目标路径超出允许目录');
  }
  return result;
}

/** Reject symlinks anywhere below root; the root prefix itself may live on a symlinked volume. */
function assertNoSymlinksBelow(root: string, target: string): void {
  const rel = path.relative(root, target);
  if (!rel || rel === '..' || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel)) return;
  let probe = root;
  for (const seg of rel.split(path.sep)) {
    probe = path.join(probe, seg);
    let stat: fs.Stats;
    try {
      stat = fs.lstatSync(probe);
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code;
      if (code === 'ENOENT' || code === 'ENOTDIR') return;
      throw new PathSafetyError('路径安全检查失败');
    }
    if (stat.isSymbolicLink()) throw new PathSafetyError('路径包含符号链接');
  }
}

export function resolveWithin(root: string, ...segments: string[]): string {
  const absRoot = path.resolve(root);
  let current = absRoot;
  for (const seg of segments) {
    current = path.resolve(current, assertRelativeSafe(seg));
  }
  if (!isInside(absRoot, current)) {
    throw new PathSafetyError('目标路径超出允许目录');
  }
  assertNoSymlinksBelow(absRoot, current);
  const realRoot = realpathOrNull(absRoot);
  if (realRoot) {
    const realTarget = realpathOrNull(current);
    if (realTarget && !isInside(realRoot, realTarget)) {
      throw new PathSafetyError('目标路径超出允许目录');
    }
  }
  return current;
}

export function ensureDir(dir: string): void {
  if (typeof dir !== 'string' || dir.length === 0 || CONTROL_CHARS.test(dir)) {
    throw new PathSafetyError('目录路径无效');
  }
  fs.mkdirSync(dir, { recursive: true });
}

export interface DataRoots {
  data: string;
  versions: string;
  assets: string;
  assetObjects: string;
  assetIndexes: string;
  logConfigs: string;
  libraries: string;
  natives: string;
  instances: string;
  cache: string;
  temp: string;
  downloads: string;
}

export function getRoots(dataDir: string): DataRoots {
  const data = path.resolve(dataDir);
  return {
    data,
    versions: resolveWithin(data, 'versions'),
    assets: resolveWithin(data, 'assets'),
    assetObjects: resolveWithin(data, 'assets', 'objects'),
    assetIndexes: resolveWithin(data, 'assets', 'indexes'),
    logConfigs: resolveWithin(data, 'assets', 'log_configs'),
    libraries: resolveWithin(data, 'libraries'),
    natives: resolveWithin(data, 'natives'),
    instances: resolveWithin(data, 'instances'),
    cache: resolveWithin(data, 'cache'),
    temp: resolveWithin(data, 'temp'),
    downloads: resolveWithin(data, 'downloads'),
  };
}

export function initRoots(dataDir: string): DataRoots {
  const roots = getRoots(dataDir);
  for (const dir of Object.values(roots)) ensureDir(dir);
  return roots;
}

/** Convert an absolute path to a display-safe relative path under root when possible. */
export function toDisplayPath(root: string, target: string): string {
  const absRoot = path.resolve(root);
  const absTarget = path.resolve(target);
  const rel = path.relative(absRoot, absTarget);
  return isInside(absRoot, absTarget) && rel !== '' ? rel : path.basename(target);
}

export function isSubpath(root: string, candidate: string): boolean {
  return isInside(path.resolve(root), path.resolve(candidate));
}

/** Ensure the result is one safe path segment on both POSIX and Win32 (including Node's reserved-name rewrites). */
function isSafeSingleSegment(name: string): boolean {
  if (!name || name.length > 160 || name === '.' || name === '..') return false;
  if (CONTROL_CHARS.test(name) || ILLEGAL_CHARS.test(name)) return false;
  if (name.includes('\\') || name.includes(':') || /^[. ]|[. ]$/.test(name)) return false;
  if (isReservedStem(name)) return false;
  // Win32 normalization prefixes ".\" for device-derived stems such as "CON_"
  // or "PRN_" (Node compares the name minus its last character when no colon
  // is present), which would break single-segment and idempotency guarantees.
  return path.win32.normalize(name) === name;
}

export function sanitizeFileName(name: string): string {
  if (typeof name !== 'string') return 'file';
  const base = path.win32.basename(name.replace(/\\/g, '/'));
  let result = base
    .replace(/[<>:"/\\|?*\x00-\x1f\x7f]/g, '_')
    .trim()
    .replace(/^\.+/, '')
    .replace(/[. ]+$/, '_')
    .slice(0, 160)
    .replace(/[. ]+$/, '_')
    .trim() || 'file';
  for (let attempt = 0; attempt < 4 && !isSafeSingleSegment(result); attempt++) {
    result = `_${result.slice(0, 159)}`;
  }
  return isSafeSingleSegment(result) ? result : 'file';
}
