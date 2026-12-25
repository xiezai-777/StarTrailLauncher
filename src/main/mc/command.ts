import path from 'node:path';
import { LAUNCHER_NAME, LAUNCHER_VERSION } from '../../shared/constants';
import type { Instance } from '../../shared/types';
import { resolveWithin, type DataRoots } from '../paths';
import { installVersion } from './install';
import { libraryArtifactSpec, libraryDestPath, tokenizeArgs, type ResolvedVersion } from './version';

export { tokenizeArgs };

export interface LaunchAuth {
  username: string;
  uuid: string;
  accessToken: string;
  xuid?: string;
}

export interface CommandInput {
  javaPath: string;
  resolved: ResolvedVersion;
  roots: DataRoots;
  gameDir: string;
  instance: Pick<Instance, 'memoryMb' | 'windowWidth' | 'windowHeight' | 'fullscreen' | 'jvmArgs'>;
  auth: LaunchAuth;
  clientId?: string;
  platform?: NodeJS.Platform;
}

export interface BuiltCommand {
  args: string[];
  safePreview: string;
  warnings: string[];
}

const DEFAULT_JVM_FLAGS = [
  '-XX:+UnlockExperimentalVMOptions',
  '-XX:+UseG1GC',
  '-XX:G1NewSizePercent=20',
  '-XX:G1ReservePercent=20',
  '-XX:MaxGCPauseMillis=50',
  '-XX:G1HeapRegionSize=32M',
];

const BLOCKED_JVM_FLAGS = new Set([
  '-jar', '-cp', '-classpath', '--class-path', '-javaagent', '--module-path', '-Xmx', '-Xms',
]);

/** Tokenize user JVM arguments with quote support, blocking dangerous flags. */
export function parseUserJvmArgs(raw: string): { flags: string[]; blocked: string[] } {
  const tokens = tokenizeArgs(raw);
  const flags: string[] = [];
  const blocked: string[] = [];
  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    const key = tok.includes('=') ? tok.split('=')[0] : tok.split(':')[0];
    const attachedMemoryFlag = tok.startsWith('-Xmx') || tok.startsWith('-Xms');
    if (BLOCKED_JVM_FLAGS.has(key) || attachedMemoryFlag) {
      blocked.push(tok);
      if (tokens[i + 1] && !tokens[i + 1].startsWith('-')) i++;
      continue;
    }
    if (tok.startsWith('-')) flags.push(tok);
  }
  return { flags, blocked };
}

export function substitute(template: string, vars: Record<string, string>): string {
  let result = template;
  for (const [k, v] of Object.entries(vars)) {
    result = result.split(`\${${k}}`).join(v);
  }
  return result;
}

export function buildClasspath(roots: DataRoots, resolved: ResolvedVersion, sep: string): string {
  const entries: string[] = [];
  const jarId = resolved.jarId;
  entries.push(path.join(roots.versions, jarId, `${jarId}.jar`));
  const seen = new Set<string>([entries[0]]);
  for (const lib of resolved.libraries) {
    const artifact = libraryArtifactSpec(lib);
    if (!artifact) continue;
    const p = libraryDestPath(roots, artifact);
    if (seen.has(p)) continue;
    seen.add(p);
    entries.push(p);
  }
  return entries.join(sep);
}

export function buildLaunchCommand(input: CommandInput): BuiltCommand {
  const { javaPath, resolved, roots, gameDir, instance, auth, clientId } = input;
  const platform = input.platform ?? process.platform;
  const isWin = platform === 'win32';
  const sep = isWin ? ';' : ':';
  const pathSep = isWin ? '\\' : '/';

  const nativesDir = resolveWithin(roots.natives, resolved.id, 'lib');
  const classpath = buildClasspath(roots, resolved, sep);
  const logConfig = resolved.logging
    ? resolveWithin(roots.logConfigs, resolved.logging.file.id)
    : '';

  const vars: Record<string, string> = {
    natives_directory: nativesDir,
    launcher_name: LAUNCHER_NAME,
    launcher_version: LAUNCHER_VERSION,
    classpath,
    classpath_separator: sep,
    path_separator: pathSep,
    library_directory: roots.libraries,
    version_name: resolved.id,
    game_directory: gameDir,
    assets_root: roots.assets,
    assets_index_name: resolved.assetIndex.id,
    game_assets: path.join(roots.assets, 'virtual', 'legacy'),
    auth_player_name: auth.username,
    auth_uuid: auth.uuid.replace(/-/g, ''),
    auth_access_token: auth.accessToken,
    auth_xuid: auth.xuid ?? '',
    auth_user_properties: '{}',
    clientid: clientId ?? '',
    user_type: 'msa',
    resolution_width: String(instance.windowWidth),
    resolution_height: String(instance.windowHeight),
    auth_session: auth.accessToken,
    version_type: resolved.json.type ?? 'release',
  };

  const warnings: string[] = [];
  const userFlags = parseUserJvmArgs(instance.jvmArgs);
  if (userFlags.blocked.length) {
    warnings.push(`已忽略不安全的 JVM 参数：${userFlags.blocked.join(', ')}`);
  }

  const jvm: string[] = [javaPath];
  const mem = Math.max(512, Math.min(65536, Math.floor(instance.memoryMb)));
  jvm.push(`-Xmx${mem}M`, `-Xms${Math.min(512, mem)}M`);
  if (resolved.javaMajor && resolved.javaMajor >= 9) jvm.push(...DEFAULT_JVM_FLAGS);
  jvm.push(`-Djava.library.path=${nativesDir}`);
  if (logConfig && resolved.logging?.argument) {
    jvm.push(substitute(resolved.logging.argument, { ...vars, path: logConfig }));
  }
  for (let i = 0; i < resolved.jvmArguments.length; i++) {
    const arg = resolved.jvmArguments[i];
    // Mojang 1.20+ JVM arguments include "-cp ${classpath}"; skip it because we
    // append the definitive -cp (with user flags) below.
    if ((arg === '-cp' || arg === '-classpath' || arg === '--class-path')
      && resolved.jvmArguments[i + 1] === '${classpath}') {
      i++;
      continue;
    }
    jvm.push(substitute(arg, vars));
  }
  jvm.push(...userFlags.flags);
  jvm.push('-cp', classpath, resolved.mainClass);

  const gameArgs = resolved.gameArguments.map((arg) => substitute(arg, vars));
  if (instance.fullscreen && !gameArgs.includes('--fullscreen')) gameArgs.push('--fullscreen');

  const args = [...jvm, ...gameArgs];
  const safePreview = args
    .map((a) => a.split(auth.accessToken).join('<REDACTED>'))
    .join(' ');
  return { args, safePreview, warnings };
}

export function resolveGameDir(roots: DataRoots, instance: Instance): string {
  if (instance.gameDirMode === 'shared') return roots.data;
  return resolveWithin(roots.instances, instance.id, 'game');
}

export function resolveModsDir(roots: DataRoots, instance: Instance): string {
  return resolveWithin(resolveGameDir(roots, instance), 'mods');
}

export { installVersion };
