// 生成原创「星轨」PNG 图标（纯 Node 实现，无外部图像依赖）。
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const SIZE = 512;
const buf = Buffer.alloc(SIZE * SIZE * 4);

function put(x, y, r, g, b, a) {
  if (x < 0 || x >= SIZE || y < 0 || y >= SIZE) return;
  const i = (y * SIZE + x) * 4;
  const na = a / 255;
  const oa = buf[i + 3] / 255;
  const outA = na + oa * (1 - na);
  if (outA <= 0) return;
  buf[i] = Math.round((r * na + buf[i] * oa * (1 - na)) / outA);
  buf[i + 1] = Math.round((g * na + buf[i + 1] * oa * (1 - na)) / outA);
  buf[i + 2] = Math.round((b * na + buf[i + 2] * oa * (1 - na)) / outA);
  buf[i + 3] = Math.round(outA * 255);
}

function blendPixel(x, y, dist, color, alpha) {
  if (dist < 0.75) {
    const cov = Math.min(1, 0.75 - dist);
    put(x, y, color[0], color[1], color[2], Math.round(alpha * cov));
  }
}

const cx = SIZE / 2;
const cy = SIZE / 2;
const teal = [94, 200, 200];
const amber = [229, 163, 78];

for (let y = 0; y < SIZE; y++) {
  for (let x = 0; x < SIZE; x++) {
    const dx = x - cx;
    const dy = y - cy;
    const t = (dx + dy + SIZE) / (2 * SIZE);
    const col = [
      Math.round(teal[0] + (amber[0] - teal[0]) * t),
      Math.round(teal[1] + (amber[1] - teal[1]) * t),
      Math.round(teal[2] + (amber[2] - teal[2]) * t),
    ];
    // Background rounded square with subtle radial glow.
    const rad = Math.hypot(dx, dy);
    const corner = Math.max(Math.abs(dx) - 210, Math.abs(dy) - 210);
    if (corner <= 0) {
      put(x, y, 15, 21, 33, 255);
      if (rad < 230) {
        put(x, y, col[0], col[1], col[2], Math.round(26 * (1 - rad / 230)));
      }
    } else if (corner < 22) {
      put(x, y, 15, 21, 33, Math.round(255 * (1 - corner / 22)));
    }

    // Outer ring
    blendPixel(x, y, Math.abs(rad - 186), col, 120);
    // Rotated orbital ellipse (-32 deg)
    const a = -32 * Math.PI / 180;
    const rx = dx * Math.cos(a) + dy * Math.sin(a);
    const ry = -dx * Math.sin(a) + dy * Math.cos(a);
    const er = Math.abs(Math.hypot(rx / 205, ry / 86) - 1) * 86;
    blendPixel(x, y, er, col, 235);
    // Inner planet
    if (rad < 44) put(x, y, col[0], col[1], col[2], 255);
    else blendPixel(x, y, rad - 44, col, 200);
    // Orbiting star dot
    const sx = cx + 162, sy = cy - 102;
    if (Math.hypot(x - sx, y - sy) < 22) put(x, y, amber[0], amber[1], amber[2], 255);
  }
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = zlib.crc32(body) >>> 0;
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc);
  return Buffer.concat([len, body, crcBuf]);
}

const raw = Buffer.alloc(SIZE * (SIZE * 4 + 1));
for (let y = 0; y < SIZE; y++) {
  raw[y * (SIZE * 4 + 1)] = 0;
  buf.copy(raw, y * (SIZE * 4 + 1) + 1, y * SIZE * 4, (y + 1) * SIZE * 4);
}
const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(SIZE, 0);
ihdr.writeUInt32BE(SIZE, 4);
ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
const png = Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  chunk('IHDR', ihdr),
  chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
  chunk('IEND', Buffer.alloc(0)),
]);
const out = path.join(process.cwd(), 'build', 'icon.png');
fs.mkdirSync(path.dirname(out), { recursive: true });
fs.writeFileSync(out, png);
console.log('已生成原创图标：', out, png.length, 'bytes');

// Also generate a 256x256 PNG-in-ICO for electron-builder Windows targets,
// avoiding runtime PNG→ICO conversion (which would download an extra toolset).
const ICO_SIZE = 256;
const small = Buffer.alloc(ICO_SIZE * ICO_SIZE * 4);
for (let y = 0; y < ICO_SIZE; y++) {
  for (let x = 0; x < ICO_SIZE; x++) {
    const sx = x * 2, sy = y * 2;
    let r = 0, g = 0, b = 0, a = 0;
    for (let dy = 0; dy < 2; dy++) {
      for (let dx = 0; dx < 2; dx++) {
        const i = ((sy + dy) * SIZE + (sx + dx)) * 4;
        r += buf[i]; g += buf[i + 1]; b += buf[i + 2]; a += buf[i + 3];
      }
    }
    const o = (y * ICO_SIZE + x) * 4;
    small[o] = Math.round(r / 4);
    small[o + 1] = Math.round(g / 4);
    small[o + 2] = Math.round(b / 4);
    small[o + 3] = Math.round(a / 4);
  }
}
const icoRaw = Buffer.alloc(ICO_SIZE * (ICO_SIZE * 4 + 1));
for (let y = 0; y < ICO_SIZE; y++) {
  icoRaw[y * (ICO_SIZE * 4 + 1)] = 0;
  small.copy(icoRaw, y * (ICO_SIZE * 4 + 1) + 1, y * ICO_SIZE * 4, (y + 1) * ICO_SIZE * 4);
}
const icoPng = Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  (() => {
    const h = Buffer.alloc(13);
    h.writeUInt32BE(ICO_SIZE, 0); h.writeUInt32BE(ICO_SIZE, 4);
    h[8] = 8; h[9] = 6; h[10] = 0; h[11] = 0; h[12] = 0;
    return chunk('IHDR', h);
  })(),
  chunk('IDAT', zlib.deflateSync(icoRaw, { level: 9 })),
  chunk('IEND', Buffer.alloc(0)),
]);
const icoHeader = Buffer.alloc(6 + 16);
icoHeader.writeUInt16LE(0, 0); // reserved
icoHeader.writeUInt16LE(1, 2); // type: icon
icoHeader.writeUInt16LE(1, 4); // one image
icoHeader[6] = 0; icoHeader[7] = 0; // 256x256 (0 means 256)
icoHeader[8] = 0; icoHeader[9] = 0; // palette, reserved
icoHeader.writeUInt16LE(1, 10); // color planes
icoHeader.writeUInt16LE(32, 12); // bits per pixel
icoHeader.writeUInt32LE(icoPng.length, 14);
icoHeader.writeUInt32LE(icoHeader.length, 18);
const ico = Buffer.concat([icoHeader, icoPng]);
const icoOut = path.join(process.cwd(), 'build', 'icon.ico');
fs.writeFileSync(icoOut, ico);
console.log('已生成 Windows 图标：', icoOut, ico.length, 'bytes');
