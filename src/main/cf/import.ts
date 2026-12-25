import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Transform, Writable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import yauzl from 'yauzl';
import { z } from 'zod';
import type { LoaderType } from '../../shared/types';
import { resolveWithin } from '../paths';

const SAFE_VERSION = /^[A-Za-z0-9._+-]{1,96}$/;
const LOADER_ID = /^(?:fabric|forge|neoforge)-[A-Za-z0-9._+-]{1,96}$/i;

export const ModpackManifestSchema = z.object({
  manifestType: z.literal('minecraftModpack'),
  manifestVersion: z.literal(1),
  name: z.string().min(1).max(256),
  version: z.string().min(1).max(128),
  author: z.string().max(256).optional(),
  overrides: z.string().max(128).default('overrides'),
  minecraft: z.object({
    version: z.string().regex(SAFE_VERSION),
    modLoaders: z
      .array(z.object({ id: z.string().regex(LOADER_ID), primary: z.boolean().default(false) }))
      .min(1)
      .max(10),
  }),
  files: z
    .array(
      z.object({
        projectID: z.number().int().positive(),
        fileID: z.number().int().positive(),
        required: z.boolean().optional(),
      }),
    )
    .max(4000),
});

export type ModpackManifest = z.infer<typeof ModpackManifestSchema>;

export interface ParsedLoader {
  loader: LoaderType;
  version: string;
}

export function parseLoaderId(id: string): ParsedLoader {
  const lower = id.toLowerCase();
  if (!LOADER_ID.test(lower)) return { loader: 'vanilla', version: '' };
  if (lower.startsWith('fabric-')) return { loader: 'fabric', version: id.slice(7) };
  if (lower.startsWith('neoforge-')) return { loader: 'neoforge', version: id.slice(9) };
  return { loader: 'forge', version: id.slice(6) };
}

export class ZipSecurityError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ZipSecurityError';
  }
}

/** Validate a ZIP entry path and convert it to a safe relative path. */
export function safeZipRelativePath(rawName: string): string {
  if (!rawName || rawName.includes('\0') || /[\x00-\x1f\x7f]/.test(rawName) || rawName.length > 2048) {
    throw new ZipSecurityError('ZIP 条目名称无效');
  }
  const name = rawName.replace(/\\/g, '/');
  if (name.startsWith('/') || /^[A-Za-z]:/.test(name) || name.includes(':')) {
    throw new ZipSecurityError(`ZIP 包含绝对路径或盘符：${rawName}`);
  }
  const segments = name.split('/');
  for (const seg of segments) {
    if (seg === '.' || seg === '..') throw new ZipSecurityError(`ZIP 包含目录穿越：${rawName}`);
    if (/[<>"|?*]/.test(seg)) throw new ZipSecurityError(`ZIP 包含非法字符：${rawName}`);
  }
  return path.normalize(segments.join(path.sep));
}

/** Validate the manifest's overrides prefix as a safe, non-empty relative directory. */
export function safeOverridesPath(raw: string): string {
  const normalized = safeZipRelativePath(raw).split(path.sep).join('/').replace(/\/+$/, '');
  if (!normalized) throw new ZipSecurityError('overrides 目录无效');
  return normalized;
}

export function isUnixSymlink(entry: yauzl.Entry): boolean {
  const mode = (entry.externalFileAttributes >>> 16) & 0o170000;
  return mode === 0o120000;
}

/** Reject symlinks, Windows reparse points, FIFOs, devices and sockets. */
export function isUnsafeEntryType(entry: yauzl.Entry): boolean {
  if (entry.externalFileAttributes & 0x400) return true; // DOS FILE_ATTRIBUTE_REPARSE_POINT
  const unixType = (entry.externalFileAttributes >>> 16) & 0o170000;
  if (unixType === 0) return false; // no Unix mode recorded (e.g. Windows-created ZIP)
  return unixType !== 0o100000 && unixType !== 0o040000;
}

export interface ModpackImportResult {
  manifest: ModpackManifest;
  loader: ParsedLoader;
  extractedFiles: number;
  warnings: string[];
}

const MAX_ENTRIES = 20_000;
const MAX_TOTAL_BYTES = 2 * 1024 * 1024 * 1024;
const MAX_FILE_BYTES = 256 * 1024 * 1024;
const MAX_MANIFEST_BYTES = 4 * 1024 * 1024;
const MAX_COMPRESSION_RATIO = 200;
const RATIO_MIN_BYTES = 1024 * 1024;

function lstatOrNull(filePath: string): fs.Stats | null {
  try {
    return fs.lstatSync(filePath);
  } catch {
    return null;
  }
}

function checkCompressionRatio(entry: yauzl.Entry): void {
  if (
    entry.compressedSize > 0 &&
    entry.uncompressedSize > RATIO_MIN_BYTES &&
    entry.uncompressedSize > entry.compressedSize * MAX_COMPRESSION_RATIO
  ) {
    throw new ZipSecurityError(`ZIP 压缩比异常，疑似压缩炸弹：${entry.fileName}`);
  }
}

/** Pass 1: read and validate manifest.json before any file is extracted. */
function readManifest(zipPath: string): Promise<{ manifest: ModpackManifest; loader: ParsedLoader; overrides: string }> {
  return new Promise((resolve, reject) => {
    yauzl.open(zipPath, { lazyEntries: true, autoClose: true, validateEntrySizes: true }, (err, zipfile) => {
      if (err || !zipfile) return reject(err ?? new Error('无法打开 ZIP 文件'));
      let manifestRaw: string | null = null;
      let done = false;
      let active: { destroy?: () => void } | null = null;

      const fail = (e: Error) => {
        if (done) return;
        done = true;
        try { active?.destroy?.(); } catch { /* ignore */ }
        try { zipfile.close(); } catch { /* ignore */ }
        reject(e);
      };

      zipfile.on('error', fail);
      zipfile.on('end', () => {
        if (done) return;
        done = true;
        if (manifestRaw === null) return reject(new ZipSecurityError('整合包缺少 manifest.json'));
        try {
          const manifest = ModpackManifestSchema.parse(JSON.parse(manifestRaw));
          const primary = manifest.minecraft.modLoaders.find((m) => m.primary) ?? manifest.minecraft.modLoaders[0];
          const loader = parseLoaderId(primary.id);
          if (loader.loader === 'vanilla') {
            throw new Error(`无法识别整合包加载器：${primary.id}`);
          }
          resolve({ manifest, loader, overrides: safeOverridesPath(manifest.overrides) });
        } catch (e) {
          reject(e instanceof Error ? e : new Error(String(e)));
        }
      });

      zipfile.readEntry();
      zipfile.on('entry', (entry) => {
        if (done) return;
        try {
          if (entry.fileName.replace(/\\/g, '/').toLowerCase() !== 'manifest.json') {
            return zipfile.readEntry();
          }
          if (manifestRaw !== null) throw new ZipSecurityError('ZIP 包含重复的 manifest.json');
          if (entry.uncompressedSize > MAX_MANIFEST_BYTES) throw new ZipSecurityError('manifest.json 过大');
          checkCompressionRatio(entry);
          zipfile.openReadStream(entry, (sErr, stream) => {
            if (sErr || !stream) return fail(sErr ?? new Error('无法读取 manifest.json'));
            active = stream as unknown as { destroy?: () => void };
            const chunks: Buffer[] = [];
            let bytes = 0;
            const sink = new Writable({
              write(chunk: Buffer, _enc, cb) {
                bytes += chunk.length;
                if (bytes > MAX_MANIFEST_BYTES) return cb(new ZipSecurityError('manifest.json 过大'));
                chunks.push(Buffer.from(chunk));
                cb();
              },
            });
            void pipeline(stream, sink).then(
              () => {
                if (done) return;
                manifestRaw = Buffer.concat(chunks).toString('utf8');
                zipfile.readEntry();
              },
              (pErr) => fail(pErr instanceof Error ? pErr : new Error(String(pErr))),
            );
          });
        } catch (e) {
          fail(e instanceof Error ? e : new Error(String(e)));
        }
      });
    });
  });
}

/** Ensure no symlinked or non-directory component exists between root and targetDir. */
function assertSafeDirectoryChain(root: string, targetDir: string, createdDirs: string[]): void {
  const absRoot = path.resolve(root);
  const rootStat = lstatOrNull(absRoot);
  if (!rootStat || !rootStat.isDirectory() || rootStat.isSymbolicLink()) {
    throw new ZipSecurityError('目标目录无效或为符号链接');
  }
  const rel = path.relative(absRoot, path.resolve(targetDir));
  if (rel.startsWith('..') || path.isAbsolute(rel)) {
    throw new ZipSecurityError('解压目标超出允许目录');
  }
  let current = absRoot;
  for (const seg of rel ? rel.split(path.sep) : []) {
    current = path.join(current, seg);
    const stat = lstatOrNull(current);
    if (!stat) {
      fs.mkdirSync(current);
      createdDirs.push(current);
    } else if (!stat.isDirectory() || stat.isSymbolicLink()) {
      throw new ZipSecurityError(`目标目录包含符号链接或非目录：${rel}`);
    }
  }
}

/** Pass 2: safely extract only the validated overrides directory. */
function extractOverrides(zipPath: string, gameDir: string, overrides: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const prefix = `${overrides}/`;
    const strip = overrides.split('/').length;

    const rootStat = lstatOrNull(gameDir);
    if (!rootStat) {
      try {
        fs.mkdirSync(gameDir, { recursive: true });
      } catch (e) {
        return reject(e instanceof Error ? e : new Error(String(e)));
      }
      if (lstatOrNull(gameDir)?.isSymbolicLink()) {
        return reject(new ZipSecurityError('目标目录为符号链接'));
      }
    } else if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) {
      return reject(new ZipSecurityError('目标目录无效或为符号链接'));
    }

    yauzl.open(zipPath, { lazyEntries: true, autoClose: true, validateEntrySizes: true }, (err, zipfile) => {
      if (err || !zipfile) return reject(err ?? new Error('无法打开 ZIP 文件'));
      let done = false;
      let entryCount = 0;
      let extractedFiles = 0;
      let declaredBytes = 0;
      let streamedBytes = 0;
      const seen = new Set<string>();
      const activeStreams = new Set<{ destroy?: () => void }>();
      const temps: string[] = [];
      const writtenFiles: string[] = [];
      const createdDirs: string[] = [];

      const fail = (e: Error) => {
        if (done) return;
        done = true;
        for (const s of activeStreams) {
          try { s.destroy?.(); } catch { /* ignore */ }
        }
        try { zipfile.close(); } catch { /* ignore */ }
        for (const file of [...temps, ...writtenFiles].reverse()) {
          try { fs.unlinkSync(file); } catch { /* ignore */ }
        }
        for (const dir of createdDirs.reverse()) {
          try { fs.rmdirSync(dir); } catch { /* ignore */ }
        }
        reject(e);
      };

      zipfile.on('error', fail);
      zipfile.on('end', () => {
        if (done) return;
        done = true;
        resolve(extractedFiles);
      });

      zipfile.readEntry();
      zipfile.on('entry', (entry) => {
        if (done) return;
        void handleEntry(entry).catch(fail);
      });

      async function handleEntry(entry: yauzl.Entry): Promise<void> {
        if (++entryCount > MAX_ENTRIES) throw new ZipSecurityError('ZIP 条目过多');
        if (isUnsafeEntryType(entry)) {
          throw new ZipSecurityError(`ZIP 包含符号链接或特殊文件：${entry.fileName}`);
        }
        const normalizedName = entry.fileName.replace(/\\/g, '/');
        const rel = safeZipRelativePath(entry.fileName);
        if (!normalizedName.startsWith(prefix) || normalizedName.endsWith('/')) {
          return zipfile!.readEntry();
        }
        if (entry.uncompressedSize > MAX_FILE_BYTES) {
          throw new ZipSecurityError(`文件过大：${rel}`);
        }
        checkCompressionRatio(entry);
        declaredBytes += entry.uncompressedSize;
        if (declaredBytes > MAX_TOTAL_BYTES) throw new ZipSecurityError('解压总大小超出限制');

        const destRel = rel.split(path.sep).slice(strip).join(path.sep);
        if (!destRel) return zipfile!.readEntry();
        if (seen.has(destRel)) throw new ZipSecurityError(`ZIP 包含重复条目：${destRel}`);
        seen.add(destRel);
        const dest = resolveWithin(gameDir, destRel);
        assertSafeDirectoryChain(gameDir, path.dirname(dest), createdDirs);

        const existing = lstatOrNull(dest);
        if (existing?.isSymbolicLink()) {
          throw new ZipSecurityError(`目标文件为符号链接，拒绝覆盖：${destRel}`);
        }
        if (existing && existing.nlink > 1) {
          // Never truncate through a hardlink to a file outside gameDir.
          fs.unlinkSync(dest);
        } else if (existing && !existing.isFile()) {
          throw new ZipSecurityError(`目标不是普通文件：${destRel}`);
        }

        const tmp = `${dest}.${crypto.randomBytes(6).toString('hex')}.importpart`;
        temps.push(tmp);
        const out = fs.createWriteStream(tmp, { flags: 'wx', mode: 0o600 });
        let entryStreamed = 0;
        const limiter = new Transform({
          transform(chunk: Buffer, _enc, cb) {
            entryStreamed += chunk.length;
            streamedBytes += chunk.length;
            if (entryStreamed > MAX_FILE_BYTES || streamedBytes > MAX_TOTAL_BYTES) {
              return cb(new ZipSecurityError('解压数据超出大小限制'));
            }
            cb(null, chunk);
          },
        });
        const stream = await new Promise<NodeJS.ReadableStream>((res, rej) => {
          zipfile!.openReadStream(entry, (sErr, s) => (sErr || !s ? rej(sErr ?? new Error('无法读取 ZIP 条目')) : res(s)));
        });
        const handle = stream as unknown as { destroy?: () => void };
        if (done) {
          handle.destroy?.();
          return;
        }
        activeStreams.add(handle);
        try {
          await pipeline(stream, limiter, out);
        } finally {
          activeStreams.delete(handle);
        }
        if (done) return;
        if (entryStreamed !== entry.uncompressedSize) {
          throw new ZipSecurityError(`ZIP 条目大小校验失败：${destRel}`);
        }
        const after = lstatOrNull(dest);
        if (after?.isSymbolicLink()) throw new ZipSecurityError(`目标文件为符号链接，拒绝覆盖：${destRel}`);
        fs.renameSync(tmp, dest);
        writtenFiles.push(dest);
        extractedFiles++;
        zipfile!.readEntry();
      }
    });
  });
}

/** Read manifest.json and safely extract only the overrides directory into gameDir. */
export async function importModpackZip(
  zipPath: string,
  gameDir: string,
): Promise<ModpackImportResult> {
  const { manifest, loader, overrides } = await readManifest(zipPath);
  const extractedFiles = await extractOverrides(zipPath, gameDir, overrides);
  return { manifest, loader, extractedFiles, warnings: [] };
}
