import { afterAll, describe, expect, it } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import {
  assertRelativeSafe, initRoots, isSubpath, resolveWithin, sanitizeFileName, toDisplayPath, PathSafetyError,
} from '../src/main/paths';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'paths-security');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });
afterAll(() => {
  fs.rmSync(TMP, { recursive: true, force: true });
});

const unsafeRelative = [
  '',
  'x'.repeat(4097),
  '/etc/passwd',
  '\\Windows\\System32',
  '//server/share',
  '\\\\?\\C:\\evil',
  'C:\\evil',
  'C:foo',
  'd:bar',
  '..',
  '../evil',
  'a/../../b',
  'a\\..\\b',
  'a\0b',
  'a\nb',
  'a\rb',
  'a\x1fb',
  'a\x7fb',
  'a:b',
  'mod.jar:stream',
  'a|b',
  'a*b',
  'a?b',
  'a<b',
  'a>b',
  'a"b',
  '.. ',
  '.. .',
  '...',
  'foo.',
  'foo ',
  'a/.. /b',
  '  ',
  'a/ /b',
  'CON',
  'con.txt',
  'PRN.log',
  'AUX',
  'NUL',
  'COM1',
  'com9.dat',
  'LPT1',
  'lpt9',
  'COM¹.txt',
  'CON .jar',
  'CONIN$',
  'CONOUT$',
  'CLOCK$',
  'a/NUL/b',
];

describe('assertRelativeSafe 安全输入校验', () => {
  it('接受合法相对路径并统一分隔符', () => {
    expect(assertRelativeSafe('versions/1.21.4/1.21.4.json'))
      .toBe(path.join('versions', '1.21.4', '1.21.4.json'));
    expect(assertRelativeSafe('a\\b\\c.jar'))
      .toBe(path.join('a', 'b', 'c.jar'));
    expect(assertRelativeSafe('..cache/mod.jar'))
      .toBe(path.join('..cache', 'mod.jar'));
    expect(assertRelativeSafe('a..b/.hidden')).toBe(path.join('a..b', '.hidden'));
    expect(assertRelativeSafe('console.txt')).toBe('console.txt');
    expect(assertRelativeSafe('com10/con1.jar')).toBe(path.join('com10', 'con1.jar'));
  });

  it('拒绝绝对路径、穿越、控制字符、非法字符、尾随点与 Windows 保留设备名', () => {
    for (const input of unsafeRelative) {
      expect(() => assertRelativeSafe(input), `应拒绝: ${JSON.stringify(input)}`)
        .toThrow(PathSafetyError);
    }
  });
});

describe('resolveWithin / isSubpath / toDisplayPath 目录包含', () => {
  it('解析的绝对路径始终位于 root 内，正确区分兄弟目录', () => {
    const root = path.join(TMP, 'containment');
    const inside = resolveWithin(root, 'instances', 'i_one', 'game');
    expect(inside).toBe(path.join(root, 'instances', 'i_one', 'game'));
    expect(isSubpath(root, inside)).toBe(true);
    expect(isSubpath(resolveWithin(root, 'instances'), inside)).toBe(true);
    expect(isSubpath(root, root)).toBe(true);
    expect(isSubpath(root, `${root}-evil`)).toBe(false);
    expect(isSubpath(root, path.dirname(root))).toBe(false);
    expect(toDisplayPath(root, inside)).toBe(path.join('instances', 'i_one', 'game'));
    expect(toDisplayPath(root, `${root}-evil`)).toBe(path.basename(`${root}-evil`));
    // A child whose name starts with ".." must not be mistaken for parent traversal.
    const dotdotChild = resolveWithin(root, '..cache', 'item');
    expect(isSubpath(root, dotdotChild)).toBe(true);
    expect(toDisplayPath(root, dotdotChild)).toBe(path.join('..cache', 'item'));
  });

  it('拒绝多段穿越、Win32 尾随空格绕过与危险段', () => {
    const root = path.join(TMP, 'containment');
    const attacks = [
      ['instances', '../outside'],
      ['instances', '..\\..\\outside'],
      ['instances', 'i_one', '.. '],
      ['instances', '.. .', 'game'],
      ['instances', '/etc/passwd'],
      ['instances', 'C:\\Windows'],
      ['instances', 'CON.txt'],
      ['instances', 'a\nb'],
      ['instances', 'x.jar:ads'],
    ];
    for (const segs of attacks) {
      expect(() => resolveWithin(root, ...segs), `应拒绝: ${JSON.stringify(segs)}`)
        .toThrow(PathSafetyError);
    }
  });
});

describe('sanitizeFileName 清洁与幂等性', () => {
  it('保留既有契约并加固保留名、尾随点空格与控制字符', () => {
    expect(sanitizeFileName('../../evil:mod?.jar')).toBe('evil_mod_.jar');
    expect(sanitizeFileName('CON.jar')).toBe('_CON.jar');
    expect(sanitizeFileName('   ')).toBe('file');
    expect(sanitizeFileName('CON .jar')).toBe('_CON .jar');
    expect(sanitizeFileName('evil.jar.')).toBe('evil.jar_');
    expect(sanitizeFileName('trailing   ')).toBe('trailing');
    expect(sanitizeFileName('a\nb\x7fc')).toBe('a_b_c');
    expect(sanitizeFileName('CONIN$')).toBe('_CONIN$');
    expect(sanitizeFileName('COM².txt')).toBe('_COM².txt');
    expect(sanitizeFileName('..')).toBe('file');
    expect(sanitizeFileName('.hidden')).toBe('hidden');
    expect(sanitizeFileName('x'.repeat(300)).length).toBeLessThanOrEqual(160);
    expect(sanitizeFileName(`CON${'a'.repeat(200)}`).length).toBeLessThanOrEqual(160);
  });

  it('对任意恶意文件名，输出可作为安全单段路径且保持幂等', () => {
    const inputs = [
      ...unsafeRelative,
      '../CON.',
      'a/../b',
      '..\\..\\NUL.jar',
      'mod\u202e.jar',
      `${'a'.repeat(200)}...`,
      'COM1 .txt',
      'PRN.',
      ' AUX ',
    ];
    for (const input of inputs) {
      const clean = sanitizeFileName(input);
      expect(clean.length).toBeGreaterThan(0);
      expect(clean.length).toBeLessThanOrEqual(160);
      expect(assertRelativeSafe(clean)).toBe(clean);
      expect(sanitizeFileName(clean)).toBe(clean);
      // Validate the Win32 rules even when the test runs on POSIX, because a
      // ".\\"-prefixed result would not be a single safe segment on Windows.
      expect(path.win32.normalize(clean)).toBe(clean);
      expect(path.win32.basename(clean)).toBe(clean);
    }
  });

  it('修复 Win32 对设备名派生段（CON_/PRN_）加 ".\\" 前缀导致的非幂等回归', () => {
    // Node's win32.normalize("CON_") === ".\\CON_" (it checks the stem minus
    // the final char when no colon is present), so "CON_" and "PRN_" are unsafe.
    expect(sanitizeFileName('../CON.')).toBe('_CON_');
    expect(sanitizeFileName('PRN.')).toBe('_PRN_');
    expect(sanitizeFileName('..\\..\\NUL.jar')).toBe('_NUL.jar');
    expect(sanitizeFileName('mod.jar:stream')).toBe('mod.jar_stream');
    expect(sanitizeFileName('a\\b\\CON_')).toBe('_CON_');
    expect(sanitizeFileName('CON_.txt')).toBe('CON_.txt');
    expect(() => assertRelativeSafe('CON_')).toThrow(PathSafetyError);
    expect(() => assertRelativeSafe('PRN_')).toThrow(PathSafetyError);
  });
});

describe('独立游戏目录包含与符号链接防护', () => {
  it('initRoots 创建全部数据根，且不同实例的游戏目录彼此隔离', () => {
    const roots = initRoots(path.join(TMP, 'data'));
    for (const dir of Object.values(roots)) {
      expect(fs.statSync(dir).isDirectory()).toBe(true);
    }

    const alpha = resolveWithin(roots.instances, 'i_alpha', 'game');
    const beta = resolveWithin(roots.instances, 'i_beta', 'game');
    expect(alpha).not.toBe(beta);
    fs.mkdirSync(alpha, { recursive: true });
    fs.mkdirSync(beta, { recursive: true });
    fs.writeFileSync(path.join(alpha, 'marker.txt'), 'alpha');
    fs.writeFileSync(path.join(beta, 'marker.txt'), 'beta');
    expect(fs.readFileSync(path.join(alpha, 'marker.txt'), 'utf8')).toBe('alpha');
    expect(fs.readFileSync(path.join(beta, 'marker.txt'), 'utf8')).toBe('beta');

    const alphaRoot = resolveWithin(roots.instances, 'i_alpha');
    expect(isSubpath(alphaRoot, alpha)).toBe(true);
    expect(isSubpath(alphaRoot, beta)).toBe(false);

    const hostileIds = [
      '../i_alpha', '..\\i_alpha', 'i_alpha/../i_beta', '.. ', 'CON',
      'C:\\Windows', 'i_a\0b', 'i_alpha ', 'i_a..', 'i_a:stream',
    ];
    for (const id of hostileIds) {
      expect(() => resolveWithin(roots.instances, id, 'game'), `实例 ID 应拒绝: ${JSON.stringify(id)}`)
        .toThrow(PathSafetyError);
    }
  });

  it.skipIf(process.platform === 'win32')('拒绝指向其他实例或数据根之外的符号链接', () => {
    const roots = initRoots(path.join(TMP, 'symlink-data'));
    const outside = path.join(TMP, 'outside');
    fs.mkdirSync(outside, { recursive: true });
    const canary = path.join(outside, 'secret.txt');
    fs.writeFileSync(canary, 'do-not-touch');

    fs.mkdirSync(resolveWithin(roots.instances, 'i_evil'), { recursive: true });
    fs.symlinkSync(
      resolveWithin(roots.instances, 'i_alpha', 'game'),
      resolveWithin(roots.instances, 'i_evil', 'game'),
    );
    expect(() => resolveWithin(roots.instances, 'i_evil', 'game')).toThrow(PathSafetyError);
    expect(() => resolveWithin(roots.instances, 'i_evil', 'game', 'mods')).toThrow(PathSafetyError);

    fs.symlinkSync(outside, path.join(roots.instances, 'i_outside'));
    expect(() => resolveWithin(roots.instances, 'i_outside', 'game')).toThrow(PathSafetyError);

    fs.symlinkSync(canary, path.join(roots.downloads, 'link.jar'));
    expect(() => resolveWithin(roots.downloads, 'link.jar')).toThrow(PathSafetyError);

    expect(fs.readFileSync(canary, 'utf8')).toBe('do-not-touch');
  });
});
