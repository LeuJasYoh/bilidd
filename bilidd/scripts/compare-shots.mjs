#!/usr/bin/env node
// G5a 像素对照：自写 PNG 解码（lib/png.mjs）+ 差异统计。
//
// 用法：
//   node scripts/compare-shots.mjs <新.png> <旧1.png> [旧2.png ...] [--tolerance N]
//        [--max-diff-pixels N] [--json] [--diff-out <差异图.png>]
//
// 语义（对齐 Argus 的金标准流程，代码自写）：
// - 同一构建跑两次也可能有字体栅格/亚像素/光标噪声，所以**接受多次旧运行**：
//   只要与任一旧图的差异在容差内即通过（报告最佳匹配）。
// - 差异像素 = 任一通道差 > tolerance 的像素数；默认 tolerance=0、允许差异像素=0。
// - 同时报告最大通道差 / 差异包围盒 / 差异行数，便于判断是内容变了还是噪声。
// - 尺寸不一致直接失败（不同窗口尺寸的截图不能比）。
import { readFileSync, writeFileSync } from "node:fs";
import { basename, resolve } from "node:path";
import { decodePng, encodePng } from "./lib/png.mjs";

function usage(message) {
  if (message) console.error("compare-shots: " + message);
  console.error(
    "用法: node scripts/compare-shots.mjs <新.png> <旧1.png> [旧2.png ...] " +
      "[--tolerance N] [--max-diff-pixels N] [--json] [--diff-out <file.png>]",
  );
  process.exit(2);
}

const argv = process.argv.slice(2);
const positional = [];
let tolerance = 0;
let maxDiffPixels = 0;
let asJson = false;
let diffOut = null;
for (let index = 0; index < argv.length; index += 1) {
  const arg = argv[index];
  if (arg === "--tolerance") tolerance = Number(argv[++index]);
  else if (arg === "--max-diff-pixels") maxDiffPixels = Number(argv[++index]);
  else if (arg === "--json") asJson = true;
  else if (arg === "--diff-out") diffOut = argv[++index];
  else if (arg === "--help" || arg === "-h") usage();
  else if (arg.startsWith("--")) usage("未知参数 " + arg);
  else positional.push(arg);
}
if (positional.length < 2) usage("需要 1 个新图和至少 1 个旧图");
if (!Number.isFinite(tolerance) || tolerance < 0 || tolerance > 255) usage("--tolerance 需 0..255");
if (!Number.isFinite(maxDiffPixels) || maxDiffPixels < 0) usage("--max-diff-pixels 需 >=0");

const [newPath, ...oldPaths] = positional;

/** 逐像素比较两张解码图。 */
function compare(newImage, oldImage) {
  if (newImage.width !== oldImage.width || newImage.height !== oldImage.height) {
    return {
      dimensionsMatch: false,
      newSize: [newImage.width, newImage.height],
      oldSize: [oldImage.width, oldImage.height],
      diffPixels: null,
      maxChannelDiff: null,
      bbox: null,
      diffRows: null,
      pass: false,
    };
  }
  const total = newImage.width * newImage.height;
  let diffPixels = 0;
  let maxChannelDiff = 0;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -1;
  let maxY = -1;
  const diffRows = new Set();
  const a = newImage.data;
  const b = oldImage.data;
  for (let index = 0; index < total; index += 1) {
    const offset = index * 4;
    const dr = Math.abs(a[offset] - b[offset]);
    const dg = Math.abs(a[offset + 1] - b[offset + 1]);
    const db = Math.abs(a[offset + 2] - b[offset + 2]);
    const da = Math.abs(a[offset + 3] - b[offset + 3]);
    const delta = Math.max(dr, dg, db, da);
    if (delta > maxChannelDiff) maxChannelDiff = delta;
    if (delta > tolerance) {
      diffPixels += 1;
      const x = index % newImage.width;
      const y = Math.floor(index / newImage.width);
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
      diffRows.add(y);
    }
  }
  return {
    dimensionsMatch: true,
    diffPixels,
    diffRatio: total === 0 ? 0 : diffPixels / total,
    maxChannelDiff,
    bbox: diffPixels === 0 ? null : { x: minX, y: minY, width: maxX - minX + 1, height: maxY - minY + 1 },
    diffRows: diffRows.size,
    pass: diffPixels <= maxDiffPixels,
  };
}

/** 生成差异图（红色标记差异像素，其余压暗；便于人工确认）。 */
function writeDiffImage(newImage, oldImage, target) {
  const a = newImage.data;
  const b = oldImage.data;
  const out = Buffer.alloc(a.length);
  for (let index = 0; index < newImage.width * newImage.height; index += 1) {
    const offset = index * 4;
    const delta = Math.max(
      Math.abs(a[offset] - b[offset]),
      Math.abs(a[offset + 1] - b[offset + 1]),
      Math.abs(a[offset + 2] - b[offset + 2]),
    );
    if (delta > tolerance) {
      out[offset] = 255;
      out[offset + 1] = 32;
      out[offset + 2] = 32;
      out[offset + 3] = 255;
    } else {
      const gray = Math.round((a[offset] + a[offset + 1] + a[offset + 2]) / 3);
      const dim = Math.round(gray * 0.35 + 128 * 0.65);
      out[offset] = dim;
      out[offset + 1] = dim;
      out[offset + 2] = dim;
      out[offset + 3] = 255;
    }
  }
  writeFileSync(target, encodePng(newImage.width, newImage.height, out));
}

const newImage = decodePng(readFileSync(newPath));
const comparisons = oldPaths.map((oldPath) => {
  const oldImage = decodePng(readFileSync(oldPath));
  return { path: oldPath, ...compare(newImage, oldImage), _oldImage: oldImage };
});
const best = comparisons.reduce(
  (winner, item) => {
    if (item.dimensionsMatch === false) return winner;
    if (!winner) return item;
    if (item.diffPixels < winner.diffPixels) return item;
    return winner;
  },
  null,
);
const overallPass = best !== null && best.diffPixels <= maxDiffPixels;

if (diffOut && best) {
  const oldImage = comparisons.find((item) => item === best)._oldImage;
  if (best.dimensionsMatch) writeDiffImage(newImage, oldImage, resolve(diffOut));
}

const report = {
  new: resolve(newPath),
  olds: oldPaths.map((path) => resolve(path)),
  newSize: [newImage.width, newImage.height],
  tolerance,
  maxDiffPixels,
  pass: overallPass,
  best: best
    ? {
        old: resolve(best.path),
        diffPixels: best.diffPixels,
        diffRatio: best.diffRatio,
        maxChannelDiff: best.maxChannelDiff,
        bbox: best.bbox,
        diffRows: best.diffRows,
      }
    : null,
  comparisons: comparisons.map(({ _oldImage, ...rest }) => ({ ...rest, path: resolve(rest.path) })),
};

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
} else {
  console.log("compare-shots: " + basename(newPath) + " vs " + oldPaths.length + " 张旧图");
  console.log(
    "  新图尺寸 " +
      report.newSize.join("x") +
      "，tolerance=" +
      tolerance +
      "，maxDiffPixels=" +
      maxDiffPixels,
  );
  for (const item of report.comparisons) {
    if (!item.dimensionsMatch) {
      console.log("  ✗ " + basename(item.path) + "：尺寸不一致 " + item.oldSize.join("x"));
      continue;
    }
    const mark = item.pass ? "✓" : "✗";
    console.log(
      "  " +
        mark +
        " " +
        basename(item.path) +
        "：diffPixels=" +
        item.diffPixels +
        "（" +
        (item.diffRatio * 100).toFixed(4) +
        "%） maxChannelDiff=" +
        item.maxChannelDiff +
        " bbox=" +
        JSON.stringify(item.bbox) +
        " diffRows=" +
        item.diffRows,
    );
  }
  console.log(overallPass ? "compare-shots: PASS" : "compare-shots: FAIL");
}

if (!overallPass) process.exit(1);
