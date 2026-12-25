// Deterministic full-directory ZIP writer using yazl (already in package-lock.json).
// Sorted entries + fixed mtime/mode make repeated builds byte-for-byte reproducible.
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../..');
const require = createRequire(path.join(ROOT, 'package.json'));
const yazl = require('yazl');

const FIXED_MTIME = new Date(process.env.SOURCE_DATE_EPOCH
  ? Number(process.env.SOURCE_DATE_EPOCH) * 1000
  : Date.UTC(2020, 0, 1, 0, 0, 0));

function collect(dir, base = dir, out = []) {
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  for (const entry of entries) {
    const abs = path.join(dir, entry.name);
    const rel = path.relative(base, abs).split(path.sep).join('/');
    const st = fs.lstatSync(abs);
    if (st.isSymbolicLink()) continue; // never package symlinks
    if (st.isDirectory()) {
      out.push({ type: 'dir', abs, rel });
      collect(abs, base, out);
    } else if (st.isFile()) {
      out.push({ type: 'file', abs, rel, mode: st.mode });
    }
  }
  return out;
}

export async function createDeterministicZip(sourceDir, outZip, { prefix = '' } = {}) {
  if (!fs.existsSync(sourceDir)) throw new Error(`待打包目录不存在：${sourceDir}`);
  fs.mkdirSync(path.dirname(outZip), { recursive: true });

  const zip = new yazl.ZipFile();
  const entries = collect(sourceDir);
  for (const e of entries) {
    const name = prefix ? `${prefix}/${e.rel}` : e.rel;
    if (e.type === 'dir') {
      zip.addEmptyDirectory(name, { mtime: FIXED_MTIME, mode: 0o755 });
    } else {
      zip.addFile(e.abs, name, {
        mtime: FIXED_MTIME,
        mode: (e.mode & 0o111) ? 0o755 : 0o644,
        compress: true,
        compressionLevel: 6,
      });
    }
  }

  await new Promise((resolve, reject) => {
    const out = fs.createWriteStream(outZip);
    out.on('error', reject);
    out.on('close', resolve);
    zip.outputStream.on('error', reject);
    zip.outputStream.pipe(out);
    zip.end();
  });

  return { entries: entries.length, size: fs.statSync(outZip).size };
}
