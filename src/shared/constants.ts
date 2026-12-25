import type { LoaderType } from './types';

export const PLACEHOLDER_CF_KEY = 'YOUR_CURSEFORGE_API_KEY';
export const PLACEHOLDER_MS_CLIENT_ID = 'YOUR_MICROSOFT_CLIENT_ID';

export const MOJANG_MANIFEST_URL =
  'https://piston-meta.mojang.com/mc/game/version_manifest_v2.json';
export const LAUNCHER_NAME = 'StarTrail';
export const LAUNCHER_VERSION = '0.1.0';

export const FABRIC_META = 'https://meta.fabricmc.net/v2';
export const NEFORGE_MAVEN = 'https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml';
export const FORGE_MAVEN = 'https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml';
export const MODRINTH_API = 'https://api.modrinth.com/v2';
export const CURSEFORGE_API = 'https://api.curseforge.com/v1';
export const CURSEFORGE_GAME_ID = 432;

export const CF_CLASSES = {
  mods: 6,
  resourcePacks: 12,
  modpacks: 4471,
  shaders: 6552,
} as const;

export const CF_LOADER_TYPES: Record<LoaderType | 'any', number> = {
  any: 0,
  forge: 1,
  fabric: 3,
  neoforge: 5,
  vanilla: 0,
};

export const CF_RELATION_LABELS: Record<number, string> = {
  1: '内嵌',
  2: '可选依赖',
  3: '必需依赖',
  4: '不兼容',
  5: '包含',
  6: '工具',
};

export const CF_RELEASE_LABELS: Record<number, string> = {
  1: '正式版',
  2: '测试版',
  3: 'Alpha',
};

export const ACCENT_COLORS = [
  '#5ec8c8',
  '#e5a34e',
  '#8fa6ff',
  '#d87c9a',
  '#7bc47f',
  '#c39bff',
];
