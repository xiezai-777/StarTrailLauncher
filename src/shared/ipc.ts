import { z } from 'zod';

const nonEmpty = z.string().min(1).max(512);
const safeId = z.string().regex(/^[A-Za-z0-9._-]{1,128}$/, 'ID 含非法字符');
const mcVersion = z.string().regex(/^[A-Za-z0-9._+-]{1,96}$/, '版本号含非法字符');
const loader = z.enum(['vanilla', 'fabric', 'forge', 'neoforge']);

/** Fields shared by create and update; defaults live only on InstanceCreateSchema. */
const instanceFields = {
  name: z.string().trim().min(1).max(64),
  versionId: mcVersion,
  loader,
  loaderVersion: z.string().max(96).optional(),
  gameDirMode: z.enum(['isolated', 'shared']),
  memoryMb: z.number().int().min(512).max(65536),
  javaPath: z.string().max(1024).optional(),
  windowWidth: z.number().int().min(320).max(7680),
  windowHeight: z.number().int().min(240).max(4320),
  fullscreen: z.boolean(),
  jvmArgs: z.string().max(2000),
  notes: z.string().max(2000).optional(),
  accent: z.string().regex(/^#[0-9a-fA-F]{6}$/).optional(),
  modpack: z
    .object({
      source: z.enum(['curseforge', 'modrinth']).optional(),
      name: z.string().min(1).max(256),
      version: z.string().max(128),
      projectId: z.number().int().positive().optional(),
      fileId: z.number().int().positive().optional(),
      requiredFiles: z
        .array(
          z.object({
            projectID: z.number().int().positive(),
            fileID: z.number().int().positive(),
            required: z.boolean().optional(),
          }),
        )
        .max(4000),
      mrpack: z.object({
        gameVersion: mcVersion,
        loaderVersion: z.string().max(96).optional(),
        requiredFiles: z.number().int().nonnegative(),
        optionalInstalled: z.array(z.string().min(1).max(2048)).max(4000),
        skippedFiles: z.number().int().nonnegative(),
        appliedOverrides: z.number().int().nonnegative(),
      }).optional(),
    })
    .optional(),
};

export const MrpackImportSchema = z.object({
  /** One-shot token returned by modrinth:pickMrpack; never a renderer-supplied filesystem path. */
  token: z.string().regex(/^[a-f0-9]{32}$/, '整合包选择凭据无效'),
  name: z.string().trim().min(1).max(64).optional(),
  /** Optional files are excluded by default; only explicitly listed paths are installed. */
  selectedOptionalPaths: z.array(z.string().min(1).max(2048)).max(4000).default([]),
});

export const InstanceCreateSchema = z.object({
  ...instanceFields,
  loader: loader.default('vanilla'),
  gameDirMode: instanceFields.gameDirMode.default('isolated'),
  memoryMb: instanceFields.memoryMb.default(2048),
  windowWidth: instanceFields.windowWidth.default(1280),
  windowHeight: instanceFields.windowHeight.default(720),
  fullscreen: instanceFields.fullscreen.default(false),
  jvmArgs: instanceFields.jvmArgs.default(''),
});

/**
 * Partial patch schema without any Zod defaults: omitted keys stay absent in
 * both Zod 3 and Zod 4, so a partial update never resets unrelated fields.
 */
export const InstanceUpdateSchema = z.object({
  ...z.object(instanceFields).partial().shape,
  id: safeId,
});

export const InstanceCloneSchema = z.object({
  id: safeId,
  name: z.string().trim().min(1).max(64),
  copyGameFiles: z.boolean().default(true),
});

export const InstallVersionSchema = z.object({
  versionId: mcVersion,
  loader: loader.default('vanilla'),
  loaderVersion: z.string().max(96).optional(),
  deriveId: mcVersion.optional(),
});

export const SettingsPatchSchema = z.object({
  theme: z.enum(['dark', 'light']).optional(),
  downloadConcurrency: z.number().int().min(1).max(8).optional(),
  maxRetries: z.number().int().min(0).max(5).optional(),
  javaPath: z.string().max(1024).optional(),
  memoryMb: z.number().int().min(512).max(65536).optional(),
  closeOnLaunch: z.boolean().optional(),
  closeAfterGameExit: z.boolean().optional(),
  microsoftClientId: z.string().max(256).optional(),
  demoMode: z.boolean().optional(),
});

export const SearchQuerySchema = z.object({
  source: z.enum(['curseforge', 'modrinth']),
  text: z.string().max(200).default(''),
  classId: z.number().int().positive().optional(),
  gameVersion: z.string().max(64).optional(),
  loader: loader.optional(),
  sort: z.enum(['popular', 'updated', 'name']).optional(),
  page: z.number().int().min(0).max(10000).default(0),
  pageSize: z.number().int().min(1).max(50).default(20),
});

export const DownloadFileSchema = z.object({
  source: z.enum(['curseforge', 'modrinth']),
  fileId: z.number().int().positive().optional(),
  fileName: nonEmpty,
  url: z.string().url().max(2048).optional(),
  sha1: z.string().regex(/^[a-fA-F0-9]{40}$/).optional(),
  size: z.number().int().nonnegative().optional(),
  instanceId: safeId.optional(),
  targetDir: z.enum(['mods', 'resourcepacks', 'shaderpacks', 'modpacks', 'cache']).default('mods'),
});

export const CFKeySchema = z.object({
  apiKey: z.string().trim().min(8).max(256),
});

export const MSClientIdSchema = z.object({
  clientId: z.string().trim().min(8).max(256),
});

export const TaskIdSchema = z.object({ id: safeId });
export const VersionIdSchema = z.object({ versionId: mcVersion });
export const InstanceIdSchema = z.object({ id: safeId });

/** Explicit opt-in for provisioning a Windows x64 managed runtime via a task. */
export const JavaEnsureRuntimeSchema = z.object({
  major: z.number().int().min(8).max(30),
  /** When present, the resolved javaPath is applied only after a successful install/reuse. */
  applyTo: z.enum(['settings', 'instance']).optional(),
  instanceId: safeId.optional(),
});

export const IpcChannels = {
  appGetInfo: 'app:getInfo',
  appGetSettings: 'app:getSettings',
  appUpdateSettings: 'app:updateSettings',
  appOpenDataDir: 'app:openDataDir',
  appOpenInstanceDir: 'app:openInstanceDir',
  appGetDefaultDataDir: 'app:getDefaultDataDir',

  javaDetect: 'java:detect',
  javaManagedList: 'java:managedList',
  javaEnsureRuntime: 'java:ensureRuntime',
  javaRuntimeResult: 'java:runtimeResult',

  manifestGet: 'manifest:get',
  versionsGetInstalled: 'versions:getInstalled',
  versionsInstall: 'versions:install',
  versionsDelete: 'versions:delete',
  versionsGetLoaders: 'versions:getLoaders',

  instancesList: 'instances:list',
  instancesCreate: 'instances:create',
  instancesUpdate: 'instances:update',
  instancesClone: 'instances:clone',
  instancesGetDirSummary: 'instances:getDirSummary',
  instancesDelete: 'instances:delete',
  instancesLaunch: 'instances:launch',
  instancesStop: 'instances:stop',
  instancesGetStatus: 'instances:getStatus',

  logsGet: 'logs:get',
  logsClear: 'logs:clear',

  tasksList: 'tasks:list',
  tasksCancel: 'tasks:cancel',
  tasksRetry: 'tasks:retry',
  tasksClearFinished: 'tasks:clearFinished',

  authGetStatus: 'auth:getStatus',
  authStartDevice: 'auth:startDevice',
  authPollDevice: 'auth:pollDevice',
  authLogout: 'auth:logout',

  cfGetKeyStatus: 'cf:getKeyStatus',
  cfSetKey: 'cf:setKey',
  cfClearKey: 'cf:clearKey',
  cfGetCategories: 'cf:getCategories',
  cfGetGameVersions: 'cf:getGameVersions',
  cfSearch: 'cf:search',
  cfGetFiles: 'cf:getFiles',
  cfGetFile: 'cf:getFile',
  cfGetModsByIds: 'cf:getModsByIds',
  cfExportModpackZip: 'cf:exportModpackZip',

  modrinthSearch: 'modrinth:search',
  modrinthGetVersions: 'modrinth:getVersions',
  modrinthPickMrpack: 'modrinth:pickMrpack',
  modrinthImportMrpack: 'modrinth:importMrpack',

  downloadFile: 'download:file',
  modsList: 'mods:list',
  modsToggle: 'mods:toggle',
  modsDelete: 'mods:delete',
} as const;

export type IpcChannel = (typeof IpcChannels)[keyof typeof IpcChannels];

export const IpcEvents = {
  taskUpdate: 'event:taskUpdate',
  logAppend: 'event:logAppend',
  instanceExit: 'event:instanceExit',
  toast: 'event:toast',
} as const;

export interface ToastPayload {
  level: 'info' | 'success' | 'warn' | 'error';
  text: string;
}
