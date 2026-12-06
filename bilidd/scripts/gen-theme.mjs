#!/usr/bin/env node
// bilidd 设计令牌管线（D5/R4）。
//
// 单一源：crates/gui/resources/theme.json + motion.json
// 产物：  crates/gui/frontend/src/styles/tokens.css（CSS 变量）
//        crates/gui/frontend/src/styles/tokens.ts （类型/常量）
//
// 用法：
//   node scripts/gen-theme.mjs          生成/覆盖产物
//   node scripts/gen-theme.mjs --check  只校验产物与源一致（漂移则非零退出，供 CI）
//
// 约定（D5）：Rust 不解析主题；前端只用 CSS 变量，TS 仅做类型/常量读取。
// 颜色浅深两套键集合必须一致（脚本校验），CSS 用 light-dark(浅, 深) 表达。

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const rootDir = resolve(scriptDir, "..");

const THEME_PATH = join(rootDir, "crates/gui/resources/theme.json");
const MOTION_PATH = join(rootDir, "crates/gui/resources/motion.json");
const CSS_PATH = join(rootDir, "crates/gui/frontend/src/styles/tokens.css");
const TS_PATH = join(rootDir, "crates/gui/frontend/src/styles/tokens.ts");

const GENERATED_HEADER = "本文件由 bilidd/scripts/gen-theme.mjs 生成，请勿手改。";

const REQUIRED_COLOR_KEYS = [
  "accent",
  "on-accent",
  "brand",
  "ink",
  "ink-2",
  "ink-3",
  "window-bg",
  "layer",
  "layer-strong",
  "hover",
  "hover-strong",
  "press",
  "stroke",
  "stroke-strong",
  "control",
  "control-hover",
  "flyout",
  "scrim",
  "danger",
  "on-danger",
  "scroll-thumb",
  "status-queued",
  "status-active",
  "status-paused",
  "status-merging",
  "status-completed",
  "status-failed",
  "progress-track",
  "focus-ring",
];

function fail(message) {
  console.error("gen-theme: " + message);
  process.exit(1);
}

function readJson(path) {
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch (error) {
    fail("无法读取/解析 " + relative(rootDir, path) + "：" + error.message);
  }
}

function readTextIfExists(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return null;
  }
}

function camelToKebab(key) {
  return key.replace(/[A-Z]/g, (char) => "-" + char.toLowerCase());
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function validate(theme, motion) {
  for (const key of ["fontSize", "lineHeight", "layout", "fonts", "colors"]) {
    if (!(key in theme)) fail("theme.json 缺少字段：" + key);
  }
  if (typeof theme.fontSize !== "number" || !(theme.fontSize > 0)) fail("fontSize 必须是正数");
  if (typeof theme.lineHeight !== "number" || !(theme.lineHeight > 0)) fail("lineHeight 必须是正数");

  if (!isPlainObject(theme.layout)) fail("layout 必须是对象");
  for (const [key, value] of Object.entries(theme.layout)) {
    if (typeof value !== "number" || !(value >= 0)) fail("layout." + key + " 必须是非负数");
  }

  if (!isPlainObject(theme.fonts)) fail("fonts 必须是对象");
  for (const key of ["sans", "mono"]) {
    if (typeof theme.fonts[key] !== "string" || theme.fonts[key].trim() === "") {
      fail("fonts." + key + " 必须是非空字符串");
    }
  }

  const { colors } = theme;
  if (!isPlainObject(colors) || !isPlainObject(colors.light) || !isPlainObject(colors.dark)) {
    fail("colors 必须是 { light, dark } 两个对象");
  }
  const lightKeys = Object.keys(colors.light);
  const darkKeys = Object.keys(colors.dark);
  if (lightKeys.length !== darkKeys.length || lightKeys.some((key, index) => key !== darkKeys[index])) {
    fail("浅色/深色颜色键集合或顺序不一致：light=" + lightKeys.join(",") + " dark=" + darkKeys.join(","));
  }
  for (const key of REQUIRED_COLOR_KEYS) {
    if (!(key in colors.light)) fail("colors 缺少必需令牌：" + key);
  }
  for (const [scheme, palette] of Object.entries(colors)) {
    for (const [key, value] of Object.entries(palette)) {
      if (typeof value !== "string" || value.trim() === "") {
        fail("colors." + scheme + "." + key + " 必须是非空 CSS 颜色字符串");
      }
    }
  }

  if (!isPlainObject(motion)) fail("motion.json 必须是对象");
  if (typeof motion["t-med"] !== "number" || typeof motion["t-slow"] !== "number") {
    fail("motion.json 需要数值 t-med / t-slow（ms）");
  }
  if (typeof motion["ease-out"] !== "string" || motion["ease-out"].trim() === "") {
    fail("motion.json 需要非空字符串 ease-out");
  }
}

function buildCss(theme, motion) {
  const lines = [];
  lines.push("/* " + GENERATED_HEADER);
  lines.push(" * 源：crates/gui/resources/theme.json + motion.json（D5 令牌单一源）。 */");
  lines.push("");
  lines.push(":root {");
  lines.push("  /* 默认跟随系统；data-theme=light|dark 显式覆盖。 */");
  lines.push("  color-scheme: light dark;");
  lines.push("");
  lines.push("  /* 排版 */");
  lines.push("  --font-size: " + theme.fontSize + "px;");
  lines.push("  --line-height: " + theme.lineHeight + ";");
  lines.push("  --font-sans: " + theme.fonts.sans + ";");
  lines.push("  --font-mono: " + theme.fonts.mono + ";");
  lines.push("");
  lines.push("  /* 布局（px） */");
  for (const [key, value] of Object.entries(theme.layout)) {
    lines.push("  --layout-" + camelToKebab(key) + ": " + value + "px;");
  }
  lines.push("");
  lines.push("  /* 颜色：light-dark(浅, 深)；浅深键集合由生成脚本校验一致。 */");
  for (const key of Object.keys(theme.colors.light)) {
    lines.push("  --" + key + ": light-dark(" + theme.colors.light[key] + ", " + theme.colors.dark[key] + ");");
  }
  lines.push("");
  lines.push("  /* 动效（R3：独立块，不塞进颜色表） */");
  for (const [key, value] of Object.entries(motion)) {
    if (key.startsWith("$")) continue;
    lines.push("  --motion-" + key + ": " + (typeof value === "number" ? value + "ms" : value) + ";");
  }
  lines.push("}");
  lines.push("");
  lines.push('[data-theme="light"] {');
  lines.push("  color-scheme: light;");
  lines.push("}");
  lines.push("");
  lines.push('[data-theme="dark"] {');
  lines.push("  color-scheme: dark;");
  lines.push("}");
  lines.push("");
  lines.push("/* 动画三态：默认 system（尊重 prefers-reduced-motion）；data-motion=on/off 由应用显式覆盖。 */");
  lines.push('[data-motion="off"] {');
  lines.push("  --motion-t-med: 0ms;");
  lines.push("  --motion-t-slow: 0ms;");
  lines.push("}");
  lines.push("");
  lines.push("@media (prefers-reduced-motion: reduce) {");
  lines.push('  :root:not([data-motion="on"]) {');
  lines.push("    --motion-t-med: 0ms;");
  lines.push("    --motion-t-slow: 0ms;");
  lines.push("  }");
  lines.push("}");
  return lines.join("\n") + "\n";
}

function buildTs(theme, motion) {
  const colors = {};
  for (const key of Object.keys(theme.colors.light)) {
    colors[key] = { light: theme.colors.light[key], dark: theme.colors.dark[key] };
  }
  const payload = {
    fontSize: theme.fontSize,
    lineHeight: theme.lineHeight,
    layout: theme.layout,
    fonts: theme.fonts,
    colors,
    motion: {
      tMed: motion["t-med"],
      tSlow: motion["t-slow"],
      easeOut: motion["ease-out"],
    },
  };

  const colorKeys = Object.keys(colors);
  const lines = [];
  lines.push("/* " + GENERATED_HEADER);
  lines.push(" * 源：crates/gui/resources/theme.json + motion.json。");
  lines.push(" * 注意：样式一律用 tokens.css 的 CSS 变量；这里只为类型/常量读取（如 canvas、测试断言）。 */");
  lines.push("");
  lines.push("export const tokens = " + JSON.stringify(payload, null, 2) + " as const;");
  lines.push("");
  lines.push("export type ThemeTokens = typeof tokens;");
  lines.push("export type ThemeMode = \"system\" | \"light\" | \"dark\";");
  lines.push("export type MotionMode = \"system\" | \"on\" | \"off\";");
  lines.push("export type ColorToken = keyof ThemeTokens[\"colors\"];");
  lines.push("");
  lines.push("/** 颜色令牌键（浅深两套一致，已由生成脚本校验）。 */");
  lines.push("export const colorTokenNames = [");
  for (const key of colorKeys) lines.push('  "' + key + '",');
  lines.push("] as const satisfies readonly ColorToken[];");
  return lines.join("\n") + "\n";
}

function outputStatus(label, path, expected) {
  const actual = readTextIfExists(path);
  if (actual === null) return label + "（缺失）";
  if (actual !== expected) return label + "（内容漂移）";
  return null;
}

const checkOnly = process.argv.includes("--check");
const unknownArgs = process.argv.slice(2).filter((arg) => arg !== "--check");
if (unknownArgs.length > 0) {
  fail("未知参数：" + unknownArgs.join(" ") + "（可用：--check）");
}

const theme = readJson(THEME_PATH);
const motion = readJson(MOTION_PATH);
validate(theme, motion);

const css = buildCss(theme, motion);
const ts = buildTs(theme, motion);

if (checkOnly) {
  const problems = [
    outputStatus("tokens.css", CSS_PATH, css),
    outputStatus("tokens.ts", TS_PATH, ts),
  ].filter(Boolean);
  if (problems.length > 0) {
    console.error("gen-theme --check: 生成物与源不一致（请运行 " + "node scripts/gen-theme.mjs" + " 重新生成）：");
    for (const problem of problems) console.error("  - " + problem);
    process.exit(1);
  }
  console.log("gen-theme --check: OK（tokens.css / tokens.ts 与 theme.json+motion.json 一致）");
} else {
  mkdirSync(dirname(CSS_PATH), { recursive: true });
  writeFileSync(CSS_PATH, css, "utf8");
  writeFileSync(TS_PATH, ts, "utf8");
  console.log("gen-theme: 已生成 " + relative(rootDir, CSS_PATH) + " 与 " + relative(rootDir, TS_PATH));
}
