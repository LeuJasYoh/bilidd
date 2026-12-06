// 零依赖 PNG 解码/编码（G5a 像素对照用）：Node 内置 zlib.inflateSync + 五种 filter 还原。
//
// 只支持 8bit、非隔行的 PNG（WebDriver saveScreenshot 的 WebView2 截图就是 8bit RGBA/RGB）。
// 颜色类型：0 灰度 / 2 RGB / 3 调色板 / 4 灰度+alpha / 6 RGBA（tRNS 调色板透明度也支持）。
// 目的：不引第三方图像库，CI 零安装。
import { deflateSync, inflateSync } from "node:zlib";

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

/** 解析 PNG 头/数据块。 */
function readChunks(buffer) {
  if (buffer.length < 8 || !buffer.subarray(0, 8).equals(PNG_SIGNATURE)) {
    throw new Error("不是 PNG 文件（签名不匹配）");
  }
  const chunks = [];
  let offset = 8;
  while (offset + 8 <= buffer.length) {
    const length = buffer.readUInt32BE(offset);
    const type = buffer.toString("ascii", offset + 4, offset + 8);
    const data = buffer.subarray(offset + 8, offset + 8 + length);
    chunks.push({ type, data });
    offset += 12 + length;
    if (type === "IEND") break;
  }
  return chunks;
}

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

/**
 * 解码 PNG → { width, height, data: RGBA Buffer }。
 * 不支持：16bit / 隔行（遇到直接抛错，避免静默比较错误像素）。
 */
export function decodePng(buffer) {
  const chunks = readChunks(buffer);
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = -1;
  let interlace = 0;
  let palette = null;
  let transparency = null;
  const idat = [];
  for (const chunk of chunks) {
    if (chunk.type === "IHDR") {
      width = chunk.data.readUInt32BE(0);
      height = chunk.data.readUInt32BE(4);
      bitDepth = chunk.data[8];
      colorType = chunk.data[9];
      interlace = chunk.data[12];
    } else if (chunk.type === "PLTE") {
      palette = chunk.data;
    } else if (chunk.type === "tRNS") {
      transparency = chunk.data;
    } else if (chunk.type === "IDAT") {
      idat.push(chunk.data);
    }
  }
  if (width <= 0 || height <= 0) throw new Error("PNG 缺 IHDR");
  if (bitDepth !== 8) throw new Error("只支持 8bit PNG（实际 " + bitDepth + "bit）");
  if (interlace !== 0) throw new Error("不支持隔行 PNG");
  const channels = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[colorType];
  if (!channels) throw new Error("不支持的 PNG 颜色类型 " + colorType);

  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  if (raw.length < (stride + 1) * height) throw new Error("PNG 数据长度不足");
  const rgba = Buffer.alloc(width * height * 4);
  let previous = Buffer.alloc(stride);
  let cursor = 0;

  for (let y = 0; y < height; y += 1) {
    const filter = raw[cursor];
    cursor += 1;
    const line = raw.subarray(cursor, cursor + stride);
    cursor += stride;
    const current = Buffer.alloc(stride);
    for (let x = 0; x < stride; x += 1) {
      const left = x >= channels ? current[x - channels] : 0;
      const up = previous[x];
      const upLeft = x >= channels ? previous[x - channels] : 0;
      let value = line[x];
      if (filter === 1) value = (value + left) & 0xff;
      else if (filter === 2) value = (value + up) & 0xff;
      else if (filter === 3) value = (value + ((left + up) >> 1)) & 0xff;
      else if (filter === 4) value = (value + paeth(left, up, upLeft)) & 0xff;
      else if (filter !== 0) throw new Error("未知 PNG filter " + filter);
      current[x] = value;
    }
    const rowStart = y * width * 4;
    for (let x = 0; x < width; x += 1) {
      const out = rowStart + x * 4;
      if (colorType === 6) {
        rgba[out] = current[x * 4];
        rgba[out + 1] = current[x * 4 + 1];
        rgba[out + 2] = current[x * 4 + 2];
        rgba[out + 3] = current[x * 4 + 3];
      } else if (colorType === 2) {
        rgba[out] = current[x * 3];
        rgba[out + 1] = current[x * 3 + 1];
        rgba[out + 2] = current[x * 3 + 2];
        rgba[out + 3] = 255;
      } else if (colorType === 0) {
        const gray = current[x];
        rgba[out] = gray;
        rgba[out + 1] = gray;
        rgba[out + 2] = gray;
        rgba[out + 3] = 255;
      } else if (colorType === 4) {
        const gray = current[x * 2];
        rgba[out] = gray;
        rgba[out + 1] = gray;
        rgba[out + 2] = gray;
        rgba[out + 3] = current[x * 2 + 1];
      } else {
        // 调色板
        const index = current[x];
        if (!palette || index * 3 + 2 >= palette.length) throw new Error("PNG 调色板越界");
        rgba[out] = palette[index * 3];
        rgba[out + 1] = palette[index * 3 + 1];
        rgba[out + 2] = palette[index * 3 + 2];
        rgba[out + 3] = transparency && index < transparency.length ? transparency[index] : 255;
      }
    }
    previous = current;
  }
  return { width, height, data: rgba };
}

function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, "ascii");
  const crcInput = Buffer.concat([Buffer.from(type, "ascii"), data]);
  // CRC32（PNG 规范）
  let crc = 0xffffffff;
  for (const byte of crcInput) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
  }
  crc = (crc ^ 0xffffffff) >>> 0;
  const tail = Buffer.alloc(4);
  tail.writeUInt32BE(crc, 0);
  return Buffer.concat([head, data, tail]);
}

/** 编码 RGBA Buffer → PNG（对比差异图输出用；filter 0，简单可靠）。 */
export function encodePng(width, height, rgba) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y += 1) {
    raw[y * (stride + 1)] = 0;
    rgba.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  return Buffer.concat([
    PNG_SIGNATURE,
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}
