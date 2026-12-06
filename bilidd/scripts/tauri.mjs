#!/usr/bin/env node
// Tauri CLI 包装器：Tauri CLI 只在「含 tauri.conf.json 的目录」发现应用配置，
// 而前端（package.json / node_modules）在 crates/gui/frontend。本脚本把工作目录切到
// crates/gui 后再执行 CLI，保证 pnpm tauri dev/build/info 与 tauri.conf.json 一致。
//
// 用法（在 crates/gui/frontend 下）：
//   pnpm tauri dev
//   pnpm tauri build
//   pnpm tauri info

import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const guiDir = join(rootDir, "crates/gui");
const cliEntry = join(rootDir, "crates/gui/frontend/node_modules/@tauri-apps/cli/tauri.js");

if (!existsSync(cliEntry)) {
  console.error("找不到 @tauri-apps/cli：请先在 crates/gui/frontend 执行 pnpm install");
  process.exit(1);
}

const result = spawnSync(process.execPath, [cliEntry, ...process.argv.slice(2)], {
  cwd: guiDir,
  stdio: "inherit",
});

if (result.error) {
  console.error("执行 Tauri CLI 失败：", result.error.message);
  process.exit(1);
}
process.exit(result.status ?? 1);
