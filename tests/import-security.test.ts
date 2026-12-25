import { describe, expect, it } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';
import {
  importModpackZip, isUnsafeEntryType, ModpackManifestSchema, parseLoaderId,
  safeOverridesPath, safeZipRelativePath, ZipSecurityError,
} from '../src/main/cf/import';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'import-security');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

interface EntrySpec {
  name: string;
  content: string;
  symlink?: boolean;
}

async function makeZip(file: string, entries: EntrySpec[]): Promise<void> {
  const zip = new yazl.ZipFile();
  for (const e of entries) {
    const opts: yazl.Options = {};
    if (e.symlink) opts.mode = 0o120777;
    zip.addBuffer(Buffer.from(e.content), e.name, opts);
  }
  zip.end();
  await new Promise<void>((resolve, reject) => {
    const out = fs.createWriteStream(file);
    zip.outputStream.pipe(out);
    out.on('finish', resolve);
    out.on('error', reject);
  });
}

const manifest = {
  manifestType: 'minecraftModpack',
  manifestVersion: 1,
  name: '轨道测试整合包',
  version: '1.0.0',
  author: 'Tester',
  minecraft: {
    version: '1.20.1',
    modLoaders: [{ id: 'forge-47.2.0', primary: true }],
  },
  files: [
    { projectID: 238222, fileID: 5555555, required: true },
    { projectID: 309674, fileID: 6666666, required: false },
  ],
};

describe('整合包 ZIP 导入安全', () => {
  it('校验 manifest.json 与加载器 ID', () => {
    expect(ModpackManifestSchema.parse(manifest).name).toBe('轨道测试整合包');
    expect(parseLoaderId('fabric-0.16.9')).toEqual({ loader: 'fabric', version: '0.16.9' });
    expect(parseLoaderId('neoforge-21.1.77')).toEqual({ loader: 'neoforge', version: '21.1.77' });
    expect(parseLoaderId('forge-47.2.0')).toEqual({ loader: 'forge', version: '47.2.0' });
    expect(parseLoaderId('unknown-1')).toEqual({ loader: 'vanilla', version: '' });
    expect(() => ModpackManifestSchema.parse({ ...manifest, manifestType: 'other' })).toThrow();
    expect(() => ModpackManifestSchema.parse({ ...manifest, files: [{ projectID: -1, fileID: 1 }] })).toThrow();
  });

  it('拒绝 ZIP 路径穿越、绝对路径、盘符与非法字符', () => {
    expect(safeZipRelativePath('overrides/config/a.cfg')).toBe(path.join('overrides', 'config', 'a.cfg'));
    expect(() => safeZipRelativePath('../evil.txt')).toThrow(ZipSecurityError);
    expect(() => safeZipRelativePath('overrides/../../evil.txt')).toThrow(ZipSecurityError);
    expect(() => safeZipRelativePath('/etc/passwd')).toThrow(ZipSecurityError);
    expect(() => safeZipRelativePath('C:\\evil.txt')).toThrow(ZipSecurityError);
    expect(() => safeZipRelativePath('a?b.txt')).toThrow(ZipSecurityError);
  });

  it('合法整合包仅解压 overrides 并读出模组文件 ID', async () => {
    const zip = path.join(TMP, 'good.zip');
    const gameDir = path.join(TMP, 'game-good');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/options.txt', content: 'key:value' },
      { name: 'overrides/mods/extra.jar', content: 'jar-bytes' },
      { name: 'modlist.html', content: '<html>ignored</html>' },
    ]);
    const result = await importModpackZip(zip, gameDir);
    expect(result.manifest.name).toBe('轨道测试整合包');
    expect(result.loader).toEqual({ loader: 'forge', version: '47.2.0' });
    expect(result.extractedFiles).toBe(2);
    expect(fs.readFileSync(path.join(gameDir, 'config', 'options.txt'), 'utf8')).toBe('key:value');
    expect(fs.existsSync(path.join(gameDir, 'mods', 'extra.jar'))).toBe(true);
    expect(fs.existsSync(path.join(gameDir, 'modlist.html'))).toBe(false);
    expect(fs.existsSync(path.join(gameDir, 'manifest.json'))).toBe(false);
  });

  it('拒绝含 zip-slip 条目的恶意包且不写出越界文件', async () => {
    const zip = path.join(TMP, 'evil.zip');
    const gameDir = path.join(TMP, 'game-evil');
    // yazl refuses ".." entry names, so generate a valid ZIP then patch the filename bytes
    // in both local and central headers with an equal-length traversal path.
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/option.txt', content: 'pwned' },
    ]);
    const safeName = Buffer.from('overrides/config/option.txt');
    const evilName = Buffer.from('overrides/../../escaped.txt');
    expect(safeName.length).toBe(evilName.length);
    const raw = fs.readFileSync(zip);
    let patched = raw;
    let pos = 0;
    while ((pos = patched.indexOf(safeName, pos)) !== -1) {
      evilName.copy(patched, pos);
      pos += evilName.length;
    }
    fs.writeFileSync(zip, patched);
    await expect(importModpackZip(zip, gameDir)).rejects.toThrow(/invalid relative path|目录穿越/);
    expect(fs.existsSync(path.join(TMP, 'escaped.txt'))).toBe(false);
  });

  it('拒绝 Windows 反斜杠形式的路径穿越', async () => {
    const zip = path.join(TMP, 'backslash.zip');
    const gameDir = path.join(TMP, 'game-backslash');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/option.txt', content: 'pwned' },
    ]);
    const safeName = Buffer.from('overrides/config/option.txt');
    const evilName = Buffer.from('overrides\\..\\..\\escaped.txt');
    expect(safeName.length).toBe(evilName.length);
    const patched = fs.readFileSync(zip);
    let pos = 0;
    while ((pos = patched.indexOf(safeName, pos)) !== -1) {
      evilName.copy(patched, pos);
      pos += evilName.length;
    }
    fs.writeFileSync(zip, patched);
    await expect(importModpackZip(zip, gameDir)).rejects.toThrow(/invalid relative path|目录穿越/);
    expect(fs.existsSync(path.join(TMP, 'escaped.txt'))).toBe(false);
  });

  it('拒绝符号链接与非 manifest 的压缩包', async () => {
    const linkZip = path.join(TMP, 'symlink.zip');
    await makeZip(linkZip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/link', content: '/etc/passwd', symlink: true },
    ]);
    await expect(importModpackZip(linkZip, path.join(TMP, 'game-link'))).rejects.toThrow(/符号链接/);

    const noManifest = path.join(TMP, 'no-manifest.zip');
    await makeZip(noManifest, [{ name: 'readme.txt', content: 'hello' }]);
    await expect(importModpackZip(noManifest, path.join(TMP, 'game-none'))).rejects.toThrow(/manifest.json/);
  });

  it('拒绝压缩炸弹与 Windows reparse point', async () => {
    const bomb = path.join(TMP, 'bomb.zip');
    await makeZip(bomb, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/mods/filler.jar', content: 'A'.repeat(3 * 1024 * 1024) },
    ]);
    await expect(importModpackZip(bomb, path.join(TMP, 'game-bomb'))).rejects.toThrow(/压缩炸弹/);
    expect(fs.existsSync(path.join(TMP, 'game-bomb', 'mods', 'filler.jar'))).toBe(false);

    expect(isUnsafeEntryType({
      externalFileAttributes: 0x400,
    } as unknown as import('yauzl').Entry)).toBe(true);
    expect(isUnsafeEntryType({
      externalFileAttributes: (0o100644 << 16) >>> 0,
    } as unknown as import('yauzl').Entry)).toBe(false);
    expect(() => safeOverridesPath('../escape')).toThrow(ZipSecurityError);
  });

  it('拒绝 manifest 中恶意 overrides、加载器版本穿越与重复 manifest', async () => {
    const badOverrides = { ...manifest, overrides: '../outside' };
    const zip1 = path.join(TMP, 'bad-overrides.zip');
    await makeZip(zip1, [
      { name: 'manifest.json', content: JSON.stringify(badOverrides) },
      { name: 'overrides/a.txt', content: 'a' },
    ]);
    await expect(importModpackZip(zip1, path.join(TMP, 'game-bad-overrides'))).rejects.toThrow();

    const badLoader = {
      ...manifest,
      minecraft: { ...manifest.minecraft, modLoaders: [{ id: 'forge-../../evil', primary: true }] },
    };
    const zip2 = path.join(TMP, 'bad-loader.zip');
    await makeZip(zip2, [{ name: 'manifest.json', content: JSON.stringify(badLoader) }]);
    await expect(importModpackZip(zip2, path.join(TMP, 'game-bad-loader'))).rejects.toThrow();

    const zip3 = path.join(TMP, 'dup-manifest.zip');
    await makeZip(zip3, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'manifest.json', content: JSON.stringify(manifest) },
    ]);
    await expect(importModpackZip(zip3, path.join(TMP, 'game-dup-manifest'))).rejects.toThrow(/重复/);
  });

  it('拒绝重复覆盖条目及失败后回滚已解压文件', async () => {
    const dupZip = path.join(TMP, 'dup-entry.zip');
    await makeZip(dupZip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/dup.txt', content: 'first' },
      { name: 'overrides/config/dup.txt', content: 'second' },
    ]);
    await expect(importModpackZip(dupZip, path.join(TMP, 'game-dup-entry'))).rejects.toThrow(/重复条目/);

    const rollbackZip = path.join(TMP, 'rollback.zip');
    await makeZip(rollbackZip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/good.txt', content: 'good' },
      { name: 'overrides/config/link', content: '/etc/passwd', symlink: true },
    ]);
    const gameDir = path.join(TMP, 'game-rollback');
    await expect(importModpackZip(rollbackZip, gameDir)).rejects.toThrow(/符号链接/);
    expect(fs.existsSync(path.join(gameDir, 'config', 'good.txt'))).toBe(false);
  });

  it('拒绝写穿 gameDir 中已存在的符号链接与符号链接父目录', async () => {
    const zip = path.join(TMP, 'preexisting-link.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/pwned.txt', content: 'pwned' },
    ]);
    const outsideDir = path.join(TMP, 'outside-dir');
    fs.mkdirSync(outsideDir, { recursive: true });
    const gameDir = path.join(TMP, 'game-preexisting-link');
    fs.mkdirSync(gameDir, { recursive: true });
    fs.symlinkSync(outsideDir, path.join(gameDir, 'config'), 'dir');
    await expect(importModpackZip(zip, gameDir)).rejects.toThrow(/符号链接/);
    expect(fs.existsSync(path.join(outsideDir, 'pwned.txt'))).toBe(false);

    const outsideFile = path.join(TMP, 'outside-target.txt');
    fs.writeFileSync(outsideFile, 'untouched');
    const gameDir2 = path.join(TMP, 'game-preexisting-file-link');
    fs.mkdirSync(path.join(gameDir2, 'config'), { recursive: true });
    fs.symlinkSync(outsideFile, path.join(gameDir2, 'config', 'pwned.txt'));
    await expect(importModpackZip(zip, gameDir2)).rejects.toThrow(/符号链接/);
    expect(fs.readFileSync(outsideFile, 'utf8')).toBe('untouched');
  });

  it('不通过现有硬链接改写外部文件', async () => {
    const zip = path.join(TMP, 'hardlink.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/pwned.txt', content: 'new-content' },
    ]);
    const outside = path.join(TMP, 'hardlink-outside.txt');
    fs.writeFileSync(outside, 'original');
    const gameDir = path.join(TMP, 'game-hardlink');
    fs.mkdirSync(path.join(gameDir, 'config'), { recursive: true });
    fs.linkSync(outside, path.join(gameDir, 'config', 'pwned.txt'));
    await expect(importModpackZip(zip, gameDir)).resolves.toMatchObject({ extractedFiles: 1 });
    expect(fs.readFileSync(outside, 'utf8')).toBe('original');
    expect(fs.readFileSync(path.join(gameDir, 'config', 'pwned.txt'), 'utf8')).toBe('new-content');
  });

  it('manifest 出现在 overrides 之后也能按自定义 overrides 正确解压', async () => {
    const customManifest = { ...manifest, overrides: 'custom-overrides' };
    const zip = path.join(TMP, 'late-manifest.zip');
    await makeZip(zip, [
      { name: 'overrides/config/should-ignore.txt', content: 'ignored' },
      { name: 'custom-overrides/config/keep.txt', content: 'kept' },
      { name: 'manifest.json', content: JSON.stringify(customManifest) },
    ]);
    const gameDir = path.join(TMP, 'game-late-manifest');
    await expect(importModpackZip(zip, gameDir)).resolves.toMatchObject({ extractedFiles: 1 });
    expect(fs.readFileSync(path.join(gameDir, 'config', 'keep.txt'), 'utf8')).toBe('kept');
    expect(fs.existsSync(path.join(gameDir, 'config', 'should-ignore.txt'))).toBe(false);
  });
});
