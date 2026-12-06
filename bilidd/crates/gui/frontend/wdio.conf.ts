// G5a：WebdriverIO + @wdio/tauri-service（embedded provider）配置。
//
// embedded = WebDriver 服务跑在应用进程里（tauri-plugin-wdio-webdriver，仅 test-bridge
// 构建 + --test 时注册），不需要 tauri-driver / msedgedriver；release 构建不含该插件。
// 被测 exe 必须是 test-bridge 构建：cargo build -p gui --features test-bridge。
//
// 隔离：应用启动参数 --test 关闭单实例锁、WebView2 用户数据目录指到临时目录、
// 窗口显示在最底层且不抢焦点（见 crates/gui/src/isolation.rs）。
import path from "node:path";
import os from "node:os";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../../.."); // bilidd/
const exePath = path.join(repoRoot, "target/debug/gui.exe");
const runId = new Date().toISOString().replace(/[:.]/g, "-");
const dataDir = path.join(os.tmpdir(), `bilidd-wdio-${runId}`);
const shotsDir = path.join(repoRoot, "target/ui-verify", `wdio-${runId}`);

export const config: WebdriverIO.Config = {
  runner: "local",
  specs: ["./tests/e2e/**/*.spec.ts"],
  maxInstances: 1,
  logLevel: "warn",
  waitforTimeout: 10_000,
  connectionRetryTimeout: 120_000,
  connectionRetryCount: 1,
  reporters: ["spec"],
  framework: "mocha",
  mochaOpts: { ui: "bdd", timeout: 120_000 },

  services: [
    [
      "@wdio/tauri-service",
      {
        driverProvider: "embedded",
        appBinaryPath: exePath,
        // 测试隔离（G5a）：夹具离线、数据根临时目录、事件泵暂停保证数据确定。
        appArgs: [
          "--test",
          "--fixture",
          "--pump-paused",
          "--data-dir",
          dataDir,
          "--fixtures-dir",
          path.join(repoRoot, "fixtures"),
        ],
        // embedded provider 的 W3C 服务端口（应用启动后监听本机）。
        embeddedPort: 4446,
        startTimeout: 90_000,
        statusPollTimeout: 10_000,
        logLevel: "warn",
      },
    ],
  ],

  capabilities: [
    {
      browserName: "tauri",
      "tauri:options": { application: exePath },
    },
  ],

  // 截图/结果落在 target/ui-verify/<runId>（不污染源码树）。
  before: async () => {
    const fs = await import("node:fs");
    fs.mkdirSync(shotsDir, { recursive: true });
    fs.mkdirSync(dataDir, { recursive: true });
    (globalThis as Record<string, unknown>).__BILIDD_WDIO__ = { shotsDir, dataDir };
    // 指针移出窗口（像素/悬停噪声最小化）。
    const { execFileSync } = await import("node:child_process");
    try {
      execFileSync("powershell.exe", [
        "-NoProfile",
        "-Command",
        "Add-Type -Namespace W -Name P -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x, int y);'; [W.P]::SetCursorPos(2, 2) | Out-Null",
      ]);
    } catch {
      // 没有桌面会话时忽略。
    }
  },
};
