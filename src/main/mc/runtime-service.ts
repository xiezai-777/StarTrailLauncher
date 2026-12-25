import { requiredJavaMajor } from '../../shared/java';
import type { JavaInfo } from '../../shared/types';
import type { DataRoots } from '../paths';
import { detectJava, inspectJava } from './java';
import { discoverManagedRuntimes, findAcceptableManagedRuntime } from './runtime';

/** Evaluated per call so host capability is never cached across test fixtures. */
export function isWindowsX64Host(
  platform: NodeJS.Platform = process.platform,
  architecture: string = process.arch,
): boolean {
  return platform === 'win32' && architecture === 'x64';
}

/**
 * Combine system-detected Java runtimes with valid managed Windows x64 runtimes.
 * An explicit manual path always comes first; nothing here touches the network.
 */
export async function listJavaCandidates(roots: DataRoots, manualPath?: string): Promise<JavaInfo[]> {
  const detected = await detectJava(manualPath);
  const managed = isWindowsX64Host() ? await discoverManagedRuntimes(roots) : [];
  const seen = new Set<string>();
  const ordered: JavaInfo[] = [];
  const add = (info: JavaInfo) => {
    const key = info.path.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    ordered.push(info);
  };
  for (const info of detected) if (info.source === 'manual' && info.valid) add(info);
  for (const info of managed) if (info.valid && info.architecture === 'x64') add(info);
  for (const info of detected) add(info);
  return ordered;
}

/** Reuse an already installed managed runtime of the exact required major. */
export async function findExactManagedRuntime(roots: DataRoots, requiredMajor: number): Promise<JavaInfo | null> {
  if (!isWindowsX64Host()) return null;
  return findAcceptableManagedRuntime(roots, requiredMajor, { allowNewerMajor: false });
}

export interface JavaSelection {
  java: JavaInfo | null;
  requiredMajor: number;
  reason?: string;
}

/**
 * Pick Java for launching or version/installer detection:
 * manual path wins (and is never silently overridden), then the exact managed
 * runtime, then the lowest compatible detected Java for the version's requirement.
 */
export async function selectJavaForVersion(
  roots: DataRoots,
  versionId: string,
  manualPath?: string,
): Promise<JavaSelection> {
  const requiredMajor = requiredJavaMajor(versionId);
  const manual = manualPath?.trim() ? await inspectJava(manualPath.trim(), 'manual') : null;
  if (manualPath?.trim()) {
    if (!manual || !manual.valid) {
      return {
        java: null,
        requiredMajor,
        reason: '手工指定的 Java 路径无效或不可执行，请在「设置」或实例窗口重新选择。',
      };
    }
    if (manual.major < requiredMajor) {
      return {
        java: null,
        requiredMajor,
        reason: `Minecraft ${versionId} 需要 Java ${requiredMajor}+，手工指定的 Java ${manual.major} 不满足要求。请更换手工路径，或清除后显式安装 Java ${requiredMajor} 运行时。`,
      };
    }
    return { java: manual, requiredMajor };
  }

  const exactManaged = await findExactManagedRuntime(roots, requiredMajor);
  if (exactManaged) return { java: exactManaged, requiredMajor };

  // Never blindly substitute a newer major (notably Java 21 for legacy Java 8
  // versions): detect/select the exact major required by this Minecraft version.
  const exact = (await listJavaCandidates(roots))
    .find((info) => info.valid && info.major === requiredMajor);
  if (exact) return { java: exact, requiredMajor };

  const installHint = isWindowsX64Host()
    ? `可在「设置」或实例窗口显式安装 Java ${requiredMajor} 托管运行时（Temurin，Windows x64），或在下拉框中手动选择已安装的 Java。`
    : `当前仅支持 Windows x64 自动安装；请手动安装 Java ${requiredMajor} 后在「设置」或实例窗口指定路径。`;
  return {
    java: null,
    requiredMajor,
    reason: `未找到满足 Minecraft ${versionId} 所需 Java ${requiredMajor} 的可用运行时（不以更高主版本替代）。${installHint}`,
  };
}
