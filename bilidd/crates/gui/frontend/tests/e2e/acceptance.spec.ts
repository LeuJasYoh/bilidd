// G5a：最小 WebdriverIO 冒烟 spec —— 证明 wdio 能驱动 Tauri WebView2 并调用测试桥。
// 经 embedded WebDriver（应用内 W3C 服务）执行；除全局 browser 外不 require 任何被测代码。
//
// 兼容性：WebDriver 的 execute/sync 不会等待前端 Promise；这里统一用
// "execute 发异步任务 + waitUntil 读 window.__BILIDD_SMOKE__ 结果" 的模式。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

interface SmokeState {
  done: boolean;
  error?: string;
  value?: unknown;
}
declare global {
  interface Window {
    __BILIDD_SMOKE__?: SmokeState;
    __BILIDD_TEST__?: {
      info(): Promise<{ enabled: boolean; fixture: boolean; pump_paused: boolean }>;
      page(name: string): Promise<string>;
      motion(mode: "off" | "on" | "system"): Promise<string>;
      settle(options?: { timeout_ms?: number }): Promise<{ settled: boolean }>;
      inspect(label: string): Promise<{
        state: { page: string };
        layout: { tableRows: number };
        animations: Array<{ playState: string }>;
      }>;
    };
  }
}

// 截图目录：从 spec 位置推导（worker 进程里 globalThis 不一定继承 config 的 before 钩子）。
const specDir = path.dirname(fileURLToPath(import.meta.url));
const wdioShotsDir = path.resolve(specDir, "../../../../../target/ui-verify", "wdio-" + new Date().toISOString().replace(/[:.]/g, "-"));

/** 发一个前端异步任务并等它完成（execute/sync 不 await Promise）。 */
async function runInPage<T>(task: () => Promise<T>): Promise<T> {
  await browser.execute((fnSource: string) => {
    // @ts-expect-error 注入的字符串函数在页面上下文执行
    const run = new Function("return (" + fnSource + ")")() as () => Promise<unknown>;
    window.__BILIDD_SMOKE__ = { done: false };
    void run()
      .then((value) => {
        window.__BILIDD_SMOKE__ = { done: true, value };
      })
      .catch((error: unknown) => {
        window.__BILIDD_SMOKE__ = { done: true, error: String(error) };
      });
  }, task.toString());
  await browser.waitUntil(async () => await browser.execute(() => window.__BILIDD_SMOKE__?.done === true), {
    timeout: 30_000,
    timeoutMsg: "前端任务未在 30s 内完成",
  });
  const state = (await browser.execute(() => window.__BILIDD_SMOKE__)) as SmokeState;
  if (state.error) throw new Error(state.error);
  return state.value as T;
}

describe("bilidd GUI（G5a embedded WebDriver 冒烟）", () => {
  it("暴露测试桥并可读取状态", async () => {
    await browser.waitUntil(
      async () =>
        await browser.execute(
          () => document.documentElement.dataset.testBridge === "on" && !!window.__BILIDD_TEST__,
        ),
      { timeout: 30_000, timeoutMsg: "测试桥未安装（检查 --test 与 test-bridge 构建）" },
    );
    const info = await runInPage(() => window.__BILIDD_TEST__!.info());
    expect(info.enabled).toBe(true);
    expect(info.fixture).toBe(true);
    expect(info.pump_paused).toBe(true);
  });

  it("切页/关动画/settle/inspect/截图", async () => {
    await runInPage(() => window.__BILIDD_TEST__!.motion("off"));
    await runInPage(() => window.__BILIDD_TEST__!.page("tasks"));
    const settled = await runInPage(() => window.__BILIDD_TEST__!.settle({ timeout_ms: 5000 }));
    expect(settled.settled).toBe(true);
    const inspect = await runInPage(() => window.__BILIDD_TEST__!.inspect("wdio-smoke"));
    expect(inspect.state.page).toBe("tasks");
    expect(inspect.layout.tableRows).toBeGreaterThan(0);
    expect(inspect.animations.filter((a) => a.playState === "running")).toHaveLength(0);

    fs.mkdirSync(wdioShotsDir, { recursive: true });
    await browser.saveScreenshot(path.join(wdioShotsDir, "wdio-tasks.png"));
  });
});
