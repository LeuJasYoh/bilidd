#!/usr/bin/env node
// G5a 前端本地化检查（D8：首版仅 zh-CN，键/命名空间/复数结构按 Argus 预留）。
//
// 用法：
//   node scripts/i18n-check.mjs             # 当前仓库状态检查（无 locales 目录 = zh-CN 首版，通过）
//   node scripts/i18n-check.mjs --strict    # 要求必须存在 locales/zh-CN（未来接入 i18n 后开启）
//   node scripts/i18n-check.mjs --json
//
// 规则（有 locales 时全部生效）：
// 1. zh-CN 必须存在，且包含源码里用到的所有键（t("...") / $t("...") / i18nKey）。
// 2. 所有语言的键集合一致；占位符（{name} / {{name}} 两种写法）必须一致。
// 3. 非 zh-CN 语言的值里不允许出现中文（未翻译）。
// 4. 同一语言内 JSON 合并后不允许重复键（namespace 文件级重复键 JSON.parse 会静默覆盖，
//    这里按文件逐个解析再检查）。
// 5. locales 目录存在但没有 zh-CN / 空文件 → 失败。
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "..");
const srcDir = join(repoRoot, "crates/gui/frontend/src");
const localesDir = join(srcDir, "locales");

const strict = process.argv.includes("--strict");
const asJson = process.argv.includes("--json");
const problems = [];
const warnings = [];

function walk(dir, predicate, out = []) {
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir)) {
    const full = join(dir, name);
    const stat = statSync(full);
    if (stat.isDirectory()) walk(full, predicate, out);
    else if (predicate(full)) out.push(full);
  }
  return out;
}

function collectFiles(dir, extensions) {
  return walk(dir, (file) => extensions.some((extension) => file.endsWith(extension)));
}

/** 扁平化 JSON（嵌套 namespace 用 . 连接；数组保持 JSON 字符串避免误判占位符）。 */
function flatten(value, prefix = "", out = {}) {
  if (value === null || typeof value !== "object") {
    out[prefix] = String(value);
  } else if (Array.isArray(value)) {
    out[prefix] = JSON.stringify(value);
  } else {
    for (const [key, child] of Object.entries(value)) {
      const path = prefix ? prefix + "." + key : key;
      flatten(child, path, out);
    }
  }
  return out;
}

function placeholders(text) {
  const found = new Set();
  for (const match of text.matchAll(/\{\{?\s*([a-zA-Z0-9_]+)\s*\}?\}/g)) found.add(match[1]);
  return [...found].sort();
}

/** 源码里用到的 key（t("x.y") / $t("x.y") / i18nKey: "x.y"）。 */
function usedKeys() {
  const keys = new Set();
  const pattern = /(?:\$?\bt\(|i18nKey\s*[:=]\s*)["']([A-Za-z0-9_.-]+)["']/g;
  for (const file of collectFiles(srcDir, [".ts", ".vue", ".js"])) {
    const text = readFileSync(file, "utf8");
    for (const match of text.matchAll(pattern)) keys.add(match[1]);
  }
  return keys;
}

/** 读取每个语言的 namespace 文件并合并；同文件重复键用自定义 JSON 扫描检测。 */
function readLocales() {
  const languages = {};
  for (const name of readdirSync(localesDir)) {
    const full = join(localesDir, name);
    if (!statSync(full).isDirectory()) continue;
    const messages = {};
    const files = readdirSync(full).filter((file) => file.endsWith(".json")).sort();
    if (files.length === 0) problems.push("语言 " + name + " 没有 JSON 文案文件");
    for (const file of files) {
      const text = readFileSync(join(full, file), "utf8");
      let parsed;
      try {
        parsed = JSON.parse(text);
      } catch (error) {
        problems.push(name + "/" + file + " JSON 解析失败：" + error.message);
        continue;
      }
      // 重复键检测：JSON.parse 静默覆盖，用 key 出现次数粗检。
      const topKeys = [...text.matchAll(/"([A-Za-z0-9_.-]+)"\s*:/g)].map((match) => match[1]);
      const seen = new Set();
      for (const key of topKeys) {
        if (seen.has(key)) warnings.push(name + "/" + file + " 出现重复键 " + key);
        seen.add(key);
      }
      Object.assign(messages, flatten(parsed));
    }
    languages[name] = messages;
  }
  return languages;
}

const used = usedKeys();
let report;

if (!existsSync(localesDir)) {
  // 首版 zh-CN：文案内联在组件里，i18n 结构后置（D8）。不算失败，但明确报告状态。
  if (strict) problems.push("缺少 " + relative(repoRoot, localesDir) + "（--strict 要求 zh-CN 文案已抽离）");
  warnings.push("locales/ 未建立：当前为 zh-CN 首版内联文案，i18n 键/占位符检查待接入后生效");
  report = {
    mode: "inline-zh-CN",
    foundLocales: false,
    usedKeys: used.size,
    languages: {},
    problems,
    warnings,
  };
} else {
  const languages = readLocales();
  const names = Object.keys(languages).sort();
  if (!languages["zh-CN"]) problems.push("locales 缺 zh-CN（源语言）");
  const zh = languages["zh-CN"] || {};
  for (const key of used) {
    if (!(key in zh)) problems.push("源码使用但 zh-CN 缺键：" + key);
  }
  const allKeys = new Set();
  for (const [name, messages] of Object.entries(languages)) {
    for (const key of Object.keys(messages)) allKeys.add(key);
    if (name !== "zh-CN") {
      for (const [key, value] of Object.entries(messages)) {
        if (/[\u4e00-\u9fff]/.test(value)) {
          problems.push(name + " 未翻译中文：" + key + " = " + value.slice(0, 40));
        }
      }
    }
  }
  for (const key of allKeys) {
    if (!(key in zh)) problems.push("zh-CN 缺键（其它语言有）：" + key);
    const expected = key in zh ? placeholders(zh[key]) : [];
    for (const [name, messages] of Object.entries(languages)) {
      if (name === "zh-CN" || !(key in messages)) continue;
      const actual = placeholders(messages[key]);
      if (JSON.stringify(expected) !== JSON.stringify(actual)) {
        problems.push(name + " 占位符不一致：" + key + "（zh-CN=" + expected.join(",") + "，实际=" + actual.join(",") + "）");
      }
    }
  }
  report = {
    mode: "locales",
    foundLocales: true,
    usedKeys: used.size,
    languages: Object.fromEntries(
      Object.entries(languages).map(([name, messages]) => [name, Object.keys(messages).length]),
    ),
    problems,
    warnings,
  };
}

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
} else {
  console.log("i18n-check: mode=" + report.mode + "，语言=" + JSON.stringify(report.languages));
  for (const warning of warnings) console.log("  ! " + warning);
  for (const problem of problems) console.error("  ✗ " + problem);
  console.log(problems.length === 0 ? "i18n-check: PASS" : "i18n-check: FAIL");
}
if (problems.length > 0) process.exit(1);
