#!/usr/bin/env node
// G5a「改动 → 检查」映射（照 Argus verify.mjs 思路，规则自写）。
//
// 用法：
//   node scripts/verify.mjs                 # 对比 HEAD 的改动，打印要跑什么（不执行）
//   node scripts/verify.mjs --run           # 执行命令类检查（cargo/gen-theme/i18n/node --check）
//   node scripts/verify.mjs --run --with-ui # 额外执行受影响的 ui-run 步骤（需要 test exe）
//   node scripts/verify.mjs --all --run     # 全量
//   node scripts/verify.mjs --changed a,b   # 指定改动文件
//
// 硬规则：steps/ 下每份步骤文件必须被 verify.mjs 的某条规则覆盖，否则 CI 失败（防新增步骤被漏跑）。
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "..");
const stepsDir = join(repoRoot, "steps");
const testExe = join(repoRoot, "target/debug/gui.exe");

const argv = process.argv.slice(2);
const options = { run: false, withUi: false, all: false, changed: null, json: false, base: "HEAD" };
for (let index = 0; index < argv.length; index += 1) {
  const arg = argv[index];
  if (arg === "--run") options.run = true;
  else if (arg === "--with-ui") options.withUi = true;
  else if (arg === "--all") options.all = true;
  else if (arg === "--json") options.json = true;
  else if (arg === "--base") options.base = argv[++index];
  else if (arg === "--changed") options.changed = argv[++index].split(",").map((item) => item.trim()).filter(Boolean);
  else if (arg.startsWith("--changed=")) options.changed = arg.slice("--changed=".length).split(",").map((item) => item.trim()).filter(Boolean);
  else if (arg.startsWith("--base=")) options.base = arg.slice("--base=".length);
  else {
    console.error("verify: 未知参数 " + arg);
    process.exit(2);
  }
}

// ---------- 步骤文件清单（每份都必须被规则覆盖） ----------
const stepFiles = existsSync(stepsDir)
  ? readdirSync(stepsDir)
      .filter((name) => name.endsWith(".json") && name !== "known-failures.json")
      .sort()
  : [];
if (stepFiles.length === 0) {
  console.error("verify: steps/ 下没有步骤文件（G5a 至少 3 份）");
  process.exit(1);
}

// ---------- 规则：改哪些文件 → 跑哪些检查 + 哪些步骤 ----------
const ALL_STEPS = stepFiles;
const RULES = [
  {
    name: "ui-logic 纯逻辑",
    match: (file) => file.startsWith("crates/ui-logic/"),
    checks: [{ type: "cargo-test", package: "ui-logic", args: [] }],
    steps: ALL_STEPS,
  },
  {
    name: "gui 后端（命令/事件/隔离/测试桥）",
    match: (file) =>
      file.startsWith("crates/gui/src/") ||
      file === "crates/gui/Cargo.toml" ||
      file === "crates/gui/tauri.conf.json",
    checks: [{ type: "cargo-test", package: "gui", args: ["--features", "test-bridge"] }],
    steps: ALL_STEPS,
  },
  {
    name: "前端源码（Vue/TS/样式）",
    match: (file) => file.startsWith("crates/gui/frontend/src/"),
    checks: [
      { type: "gen-theme-check" },
      { type: "i18n-check" },
    ],
    steps: ALL_STEPS,
  },
  {
    name: "设计令牌源（theme.json/motion.json）",
    match: (file) => file === "crates/gui/resources/theme.json" || file === "crates/gui/resources/motion.json",
    checks: [{ type: "gen-theme-check" }],
    steps: ALL_STEPS,
  },
  {
    name: "前端本地化",
    match: (file) => file.startsWith("crates/gui/frontend/src/locales/"),
    checks: [{ type: "i18n-check" }],
    steps: ALL_STEPS,
  },
  {
    name: "前端构建/测试配置（wdio/vite/package）",
    match: (file) =>
      file === "crates/gui/frontend/package.json" ||
      file === "crates/gui/frontend/vite.config.ts" ||
      file === "crates/gui/frontend/wdio.conf.ts" ||
      file.startsWith("crates/gui/frontend/tests/"),
    checks: [{ type: "ui-run-smoke" }],
    steps: ALL_STEPS,
  },
  {
    name: "夹具数据（测试数据契约）",
    match: (file) => file.startsWith("fixtures/") || file.startsWith("crates/gui/fixtures/"),
    checks: [{ type: "cargo-test", package: "gui", args: ["--features", "test-bridge"] }],
    steps: ALL_STEPS,
  },
  {
    name: "步骤文件本身（变更即跑该文件）",
    match: (file) => file.startsWith("steps/") && file.endsWith(".json") && !file.endsWith("known-failures.json"),
    checks: [],
    steps: [],
    dynamicSteps: (changedFiles) =>
      changedFiles
        .filter((file) => file.startsWith("steps/") && file.endsWith(".json") && !file.endsWith("known-failures.json"))
        .map((file) => file.slice("steps/".length)),
  },
  {
    name: "验收脚本（ui-run/compare-shots/verify/PNG）",
    match: (file) => file.startsWith("scripts/"),
    checks: [{ type: "node-syntax" }],
    steps: [],
  },
  {
    name: "契约/驱动/存储等底层 crate",
    match: (file) => /^crates\/(contract|driver|store|engine|net|protocol|resolver|session|mux)\//.test(file),
    checks: [],
    steps: ALL_STEPS,
    dynamicChecks: (changedFiles) => {
      const packages = new Set();
      for (const file of changedFiles) {
        const match = /^crates\/([^/]+)\//.exec(file);
        if (match) packages.add(match[1]);
      }
      return [...packages].map((pkg) => ({ type: "cargo-test", package: pkg, args: [] }));
    },
  },
];

// ---------- 改动文件 ----------
function gitChanged() {
  const tracked = spawnSync("git", ["diff", "--name-only", options.base], {
    cwd: repoRoot,
    encoding: "utf8",
    windowsHide: true,
  });
  const untracked = spawnSync("git", ["ls-files", "--others", "--exclude-standard"], {
    cwd: repoRoot,
    encoding: "utf8",
    windowsHide: true,
  });
  const lines = [tracked.stdout || "", untracked.stdout || ""]
    .join("\n")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  return [...new Set(lines)].map((line) => line.replace(/\\/g, "/"));
}

const changedFiles = options.all
  ? ["<all>"]
  : options.changed
    ? options.changed.map((file) => file.replace(/\\/g, "/"))
    : gitChanged();

// ---------- 计算执行计划 ----------
const checks = [];
const steps = new Set();
const matchedRules = new Set();
if (options.all) {
  for (const rule of RULES) {
    matchedRules.add(rule.name);
    for (const check of rule.checks) checks.push({ ...check, rule: rule.name });
    for (const step of rule.steps) steps.add(step);
  }
} else {
  for (const file of changedFiles) {
    for (const rule of RULES) {
      if (!rule.match(file)) continue;
      matchedRules.add(rule.name);
      for (const check of rule.checks) checks.push({ ...check, rule: rule.name });
      for (const step of rule.steps) steps.add(step);
      if (rule.dynamicSteps) for (const step of rule.dynamicSteps(changedFiles)) steps.add(step);
      if (rule.dynamicChecks) for (const check of rule.dynamicChecks(changedFiles)) checks.push({ ...check, rule: rule.name });
    }
  }
}

// 去重（保留顺序）。
const seen = new Set();
const uniqueChecks = checks.filter((check) => {
  const key = JSON.stringify([check.type, check.package, check.args]);
  if (seen.has(key)) return false;
  seen.add(key);
  return true;
});

// 硬规则：所有步骤文件必须被至少一条规则覆盖（防新增步骤被漏跑）。
const coveredSteps = new Set();
for (const rule of RULES) for (const step of rule.steps) coveredSteps.add(step);
const uncovered = stepFiles.filter((file) => !coveredSteps.has(file));

const plan = {
  base: options.all ? "<all>" : options.base,
  changedFiles: options.all ? ["<all>"] : changedFiles,
  matchedRules: [...matchedRules],
  checks: uniqueChecks.map((check) => ({ ...check, describe: describeCheck(check) })),
  steps: [...steps].sort(),
  uncoveredSteps: uncovered,
  problems: uncovered.length > 0 ? ["步骤文件未被 verify.mjs 规则覆盖：" + uncovered.join(", ")] : [],
};

function describeCheck(check) {
  if (check.type === "cargo-test") return "cargo test -p " + check.package + (check.args.length ? " " + check.args.join(" ") : "");
  if (check.type === "gen-theme-check") return "node scripts/gen-theme.mjs --check";
  if (check.type === "i18n-check") return "node scripts/i18n-check.mjs";
  if (check.type === "node-syntax") return "node --check <改动的 scripts/*.mjs>";
  if (check.type === "ui-run-smoke") return "wdio（frontend: pnpm test:e2e）";
  return check.type;
}

if (options.json) {
  console.log(JSON.stringify(plan, null, 2));
} else {
  console.log("verify: 改动 " + changedFiles.length + " 个文件；命中规则：" + (plan.matchedRules.join(" / ") || "（无）"));
  if (plan.checks.length === 0 && plan.steps.length === 0) console.log("  没有需要跑的检查（改的是文档/无关文件）");
  for (const check of plan.checks) console.log("  检查: " + check.describe);
  for (const step of plan.steps) console.log("  步骤: " + step);
  if (plan.problems.length > 0) for (const problem of plan.problems) console.error("  ✗ " + problem);
}

if (plan.problems.length > 0) process.exit(1);
if (!options.run) process.exit(0);

// ---------- 执行 ----------
const failed = [];
function runCommand(label, command, args, cwd = repoRoot) {
  console.log("\n▶ " + label);
  const result = spawnSync(command, args, { cwd, stdio: "inherit", windowsHide: true, shell: process.platform === "win32" });
  if (result.status !== 0) failed.push(label + "（exit " + result.status + "）");
}

function changedScriptFiles() {
  const scripts = changedFiles.filter((file) => file.startsWith("scripts/") && file.endsWith(".mjs"));
  return scripts.length > 0
    ? scripts
    : readdirSync(join(repoRoot, "scripts")).filter((name) => name.endsWith(".mjs")).map((name) => "scripts/" + name);
}

for (const check of uniqueChecks) {
  if (check.type === "cargo-test") {
    runCommand(describeCheck(check), "cargo", ["test", "-p", check.package, ...check.args], repoRoot);
  } else if (check.type === "gen-theme-check") {
    runCommand(describeCheck(check), process.execPath, ["scripts/gen-theme.mjs", "--check"], repoRoot);
  } else if (check.type === "i18n-check") {
    runCommand(describeCheck(check), process.execPath, ["scripts/i18n-check.mjs"], repoRoot);
  } else if (check.type === "node-syntax") {
    for (const file of changedScriptFiles()) {
      runCommand("node --check " + file, process.execPath, ["--check", file], repoRoot);
    }
  } else if (check.type === "ui-run-smoke") {
    if (options.withUi) {
      runCommand("wdio e2e（frontend）", "pnpm", ["test:e2e"], join(repoRoot, "crates/gui/frontend"));
    } else {
      console.log("\n（跳过 wdio e2e：加 --with-ui 执行）");
    }
  }
}

if (options.withUi) {
  if (!existsSync(testExe)) {
    failed.push("ui 步骤：缺少 test 构建 " + testExe + "（cargo build -p gui --features test-bridge）");
  } else {
    const outDir = join(repoRoot, "target/ui-verify", "verify-" + new Date().toISOString().replace(/[:.]/g, "-"));
    for (const step of plan.steps) {
      runCommand("ui-run " + step, process.execPath, ["scripts/ui-run.mjs", join("steps", step), "--out", outDir, "--tag", step.replace(/\.json$/, "")], repoRoot);
    }
  }
} else if (plan.steps.length > 0) {
  console.log("\n（步骤检查未执行：加 --with-ui 且先 cargo build -p gui --features test-bridge）");
}

if (failed.length > 0) {
  console.error("\nverify: FAIL");
  for (const item of failed) console.error("  ✗ " + item);
  process.exit(1);
}
console.log("\nverify: PASS");
