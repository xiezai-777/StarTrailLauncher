import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import { minecraftVersionFromId, requiredJavaMajor } from '../../shared/java';
import type { JavaInfo } from '../../shared/types';

export { minecraftVersionFromId, requiredJavaMajor };

const execFileAsync = promisify(execFile);

export function parseJavaVersion(output: string): { version: string; major: number } | null {
  const text = output.replace(/\r/g, '');
  const quoted = text.match(/version\s+"([^"]+)"/i);
  const unquoted = text.match(/^(?:openjdk|java)\s+(\d+(?:\.\d+)*(?:[-+_][\w.]+)?)/im)
    ?? text.match(/version\s+(\d+(?:\.\d+)*(?:[-+_][\w.]+)?)/i);
  const version = quoted?.[1] ?? unquoted?.[1];
  if (!version) return null;
  const major = version.startsWith('1.')
    ? Number(version.split('.')[1])
    : parseInt(version.split(/[.+-]/)[0], 10);
  if (!Number.isFinite(major) || major <= 0) return null;
  return { version, major };
}

/** Detect JVM bitness from `java -version` output (falls back to host architecture). */
export function parseJavaArchitecture(output: string): string {
  const text = output.replace(/\r/g, '');
  if (/\b64-?Bit\b/i.test(text)) return 'x64';
  if (/\b32-?Bit\b/i.test(text)) return 'x86';
  if (/aarch64|arm64/i.test(text)) return 'arm64';
  if (process.arch === 'ia32') return 'x86';
  if (process.arch === 'arm64') return 'arm64';
  return 'x64';
}

export async function inspectJava(binPath: string, source: JavaInfo['source']): Promise<JavaInfo | null> {
  try {
    if (!binPath) return null;
    let resolved = path.resolve(binPath);
    if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) {
      resolved = candidateJavaExe(resolved);
    }
    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) return null;
    const { stdout, stderr } = await execFileAsync(resolved, ['-version'], {
      timeout: 8000,
      windowsHide: true,
    });
    const output = `${stdout}\n${stderr}`;
    const parsed = parseJavaVersion(output);
    if (!parsed) return null;
    return {
      path: resolved,
      version: parsed.version,
      major: parsed.major,
      architecture: parseJavaArchitecture(output),
      source,
      valid: parsed.major >= 8,
    };
  } catch {
    return null;
  }
}

export function candidateJavaExe(dir: string): string {
  const isWin = process.platform === 'win32';
  const sep = isWin ? '\\' : '/';
  const exe = isWin ? 'java.exe' : 'java';
  const normalized = dir.replace(/[\\/]+$/, '');
  return normalized.toLowerCase().endsWith(`${sep}bin`)
    ? `${normalized}${sep}${exe}`
    : `${normalized}${sep}bin${sep}${exe}`;
}

async function queryWindowsRegistry(): Promise<string[]> {
  if (process.platform !== 'win32') return [];
  const keys = [
    'HKLM\\SOFTWARE\\JavaSoft\\JDK',
    'HKLM\\SOFTWARE\\JavaSoft\\Java Runtime Environment',
    'HKLM\\SOFTWARE\\JavaSoft\\Java Development Kit',
    'HKCU\\SOFTWARE\\JavaSoft\\JDK',
    'HKCU\\SOFTWARE\\JavaSoft\\Java Runtime Environment',
    'HKLM\\SOFTWARE\\WOW6432Node\\JavaSoft\\JDK',
  ];
  const found: string[] = [];
  for (const key of keys) {
    try {
      // /s recurses into per-version subkeys where modern JDKs store JavaHome.
      const { stdout } = await execFileAsync('reg.exe', ['query', key, '/v', 'JavaHome', '/s'], {
        timeout: 5000,
        windowsHide: true,
      });
      for (const line of stdout.split(/\r?\n/)) {
        const m = line.match(/JavaHome\s+REG_SZ\s+(.+)$/i);
        if (m?.[1]) found.push(candidateJavaExe(m[1].trim()));
      }
    } catch {
      // Registry key missing.
    }
  }
  return found;
}

/** Resolve a bare executable name against PATH (where/which). */
export async function findOnPath(command: string): Promise<string | null> {
  try {
    const { stdout } = await execFileAsync(
      process.platform === 'win32' ? 'where' : 'which',
      [command],
      { timeout: 5000, windowsHide: true },
    );
    const first = stdout.split(/\r?\n/).map((s) => s.trim()).find(Boolean);
    return first ?? null;
  } catch {
    return null;
  }
}

export async function detectJava(manualPath?: string): Promise<JavaInfo[]> {
  const candidates: Array<{ path: string; source: JavaInfo['source'] }> = [];
  if (manualPath?.trim()) candidates.push({ path: manualPath.trim(), source: 'manual' });
  const javaHome = process.env.JAVA_HOME?.replace(/^["']|["']$/g, '').trim();
  if (javaHome) candidates.push({ path: candidateJavaExe(javaHome), source: 'env' });
  const onPath = await findOnPath(process.platform === 'win32' ? 'java.exe' : 'java');
  if (onPath) candidates.push({ path: onPath, source: 'env' });

  for (const p of await queryWindowsRegistry()) candidates.push({ path: p, source: 'registry' });

  if (process.platform === 'win32') {
    const roots = [
      process.env.ProgramFiles ?? 'C:\\Program Files',
      process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)',
      process.env.LOCALAPPDATA ?? '',
    ].filter(Boolean);
    const vendorBases = process.env.LOCALAPPDATA
      ? [path.join(process.env.LOCALAPPDATA, 'Programs')]
      : [];
    const vendors = [
      'Eclipse Adoptium', 'Eclipse Temurin', 'Microsoft', 'Java', 'BellSoft',
      'AZUL', 'Azul Systems', 'Amazon Corretto', 'GraalVM', 'Liberica',
      'OpenJDK', 'Oracle', 'Red Hat', 'Semeru',
    ];
    for (const root of roots) {
      for (const vendor of vendors) {
        const base = path.join(root, vendor);
        try {
          for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
            if (entry.isDirectory()) candidates.push({ path: candidateJavaExe(path.join(base, entry.name)), source: 'common' });
          }
        } catch {
          // directory absent
        }
      }
    }
    for (const base of vendorBases) {
      try {
        for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
          if (entry.isDirectory() && /java|jdk|jre|adoptium|zulu|corretto|temurin/i.test(entry.name)) {
            candidates.push({ path: candidateJavaExe(path.join(base, entry.name)), source: 'common' });
          }
        }
      } catch {
        // directory absent
      }
    }
  } else {
    try {
      for (const entry of fs.readdirSync('/usr/lib/jvm', { withFileTypes: true })) {
        if (entry.isDirectory()) candidates.push({ path: candidateJavaExe(path.join('/usr/lib/jvm', entry.name)), source: 'common' });
      }
    } catch {
      // directory absent
    }
  }

  const seen = new Set<string>();
  const results: JavaInfo[] = [];
  for (const c of candidates) {
    const resolved = path.resolve(c.path);
    const key = resolved.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    const info = await inspectJava(resolved, c.source);
    if (info) results.push(info);
  }
  results.sort((a, b) => b.major - a.major || a.source.localeCompare(b.source));
  return results;
}

