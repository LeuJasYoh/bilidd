// 测试桥（G5a，设计 §7/§3 R10）：仅在 test 构建 + --test 启动时暴露 window.__BILIDD_TEST__。
//
// 约定：
// - bridge 只**驱动状态 + 读取**：切页/主题/动画/偏好都调用前端真实 store（生产代码），
//   再同步后端测试锚点（test_page/test_theme/...）；业务动作仍走真实 Tauri command/状态机。
// - release 构建里 test_info 命令不存在，invoke 直接 reject → 本模块静默返回、不暴露任何全局。
// - settle 语义（Web 版）：document.fonts.ready + 连续 2×rAF + 无在途 invoke + 无 running 动画；
//   上限 5s，超时返回 unsettled（步骤记录但不直接判失败，交 compare-shots/CI 决定）。
import { invoke, isTauri, pendingInvokes } from "../ipc/client";
import { currentView, loginOpen, navigate, overlayKeys, type ViewId } from "../stores/ui";
import { effectiveDark, motionMode, setMotion, setTheme, themeMode } from "../stores/theme";
import type { MotionMode, ThemeMode } from "../styles/tokens";

/** 后端 test_info 返回值。 */
export interface TestInfo {
  enabled: boolean;
  fixture: boolean;
  test_bridge: boolean;
  data_root: string;
  pump_paused: boolean;
}

/** 表格列（inspect 读取 DOM，不做业务判断）。 */
export interface InspectColumn {
  key: string;
  label: string;
  width: number;
  ariaSort: string | null;
}

/** inspect 的快照：layout/columns/menu/state/animations（设计 §7 字段）。 */
export interface InspectResult {
  label: string;
  layout: {
    width: number;
    height: number;
    dpr: number;
    page: ViewId;
    scroll: { x: number; y: number };
    tableRows: number;
    batchVisible: boolean;
  };
  columns: InspectColumn[];
  menu: {
    overlays: string[];
    loginOpen: boolean;
  };
  state: Record<string, unknown> & {
    page: ViewId;
    theme: ThemeMode;
    motion: MotionMode;
    effectiveDark: boolean;
  };
  animations: Array<{
    playState: string;
    currentTime: number | null;
    duration: number;
    tag: string;
  }>;
}

/** settle 结果：settled=false 时 unsettled=true（步骤照常继续，结果里标 unsettled）。 */
export interface SettleResult {
  settled: boolean;
  unsettled: boolean;
  waited_ms: number;
  reason?: string;
  pending_invokes: number;
  running_animations: number;
}

/** 测试桥接口（window.__BILIDD_TEST__）。 */
export interface TestBridge {
  info(): Promise<TestInfo>;
  page(name: string): Promise<string>;
  theme(mode: ThemeMode): Promise<ThemeMode>;
  motion(mode: MotionMode): Promise<MotionMode>;
  data(partial?: Record<string, unknown>): Promise<unknown>;
  pref(key: string, value: unknown): Promise<unknown>;
  inspect(label: string): Promise<InspectResult>;
  settle(options?: { timeout_ms?: number }): Promise<SettleResult>;
  pump(paused: boolean): Promise<boolean>;
  /** 补发夹具批量事件（前端监听器就绪后才调用；无夹具时返回空）。 */
  announce(): Promise<{ fixture: boolean; batches: string[] }>;
  window(width: number, height: number): Promise<{ width: number; height: number }>;
}

declare global {
  interface Window {
    __BILIDD_TEST__?: TestBridge;
  }
}

/** 浏览器端数据覆写（inspect 回显；--fixture 的真实数据由后端夹具决定）。 */
let dataOverrides: Record<string, unknown> = {};

/** 连续两帧 rAF（绘制/布局落地）。 */
function nextFrame(): Promise<void> {
  return new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
  });
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** 当前 running 动画数（motion=off 时应为 0）。 */
function runningAnimations(): Animation[] {
  return document.getAnimations().filter((animation) => animation.playState === "running");
}

/** 读取任务表列宽/aria-sort（inspect 用；任务表常驻 DOM，v-show 隐藏也可读）。 */
function readColumns(): InspectColumn[] {
  const headers = document.querySelectorAll<HTMLTableCellElement>(".tasks-page thead th");
  return [...headers].map((th) => {
    const match = /col-([a-z-]+)/.exec(th.className);
    const button = th.querySelector("button");
    const label = (button?.textContent ?? th.textContent ?? "").trim();
    return {
      key: match ? match[1] : label,
      label,
      width: Math.round(th.getBoundingClientRect().width * 10) / 10,
      ariaSort: th.getAttribute("aria-sort"),
    };
  });
}

/** 应用窗口逻辑尺寸（ui-run 的 window 字段；WebView 截图尺寸随之变化）。 */
async function applyWindowSize(width: number, height: number): Promise<{ width: number; height: number }> {
  if (!isTauri) return { width, height };
  const [{ getCurrentWindow }, { LogicalSize }] = await Promise.all([
    import("@tauri-apps/api/window"),
    import("@tauri-apps/api/dpi"),
  ]);
  await getCurrentWindow().setSize(new LogicalSize(width, height));
  await nextFrame();
  await nextFrame();
  return { width: window.innerWidth, height: window.innerHeight };
}

/** 构造 bridge（只有 test_info.enabled 才调用）。 */
function createBridge(info: TestInfo): TestBridge {
  const bridge: TestBridge = {
    info: async () => info,

    page: async (name: string) => {
      const view = (["download", "tasks", "settings"] as const).includes(name as ViewId)
        ? (name as ViewId)
        : null;
      if (view) navigate(view);
      // 后端锚点（inspect/步骤断言用）；未知页面由后端原样回显，前端不动。
      const anchored = await invoke<string>("test_page", { page: name });
      await nextFrame();
      return view ?? anchored;
    },

    theme: async (mode: ThemeMode) => {
      setTheme(mode);
      await invoke<ThemeMode>("test_theme", { theme: mode });
      await nextFrame();
      return themeMode.value;
    },

    motion: async (mode: MotionMode) => {
      setMotion(mode);
      await invoke<MotionMode>("test_motion", { motion: mode });
      await nextFrame();
      return motionMode.value;
    },

    data: async (partial?: Record<string, unknown>) => {
      if (partial) dataOverrides = { ...dataOverrides, ...partial };
      const snapshot = await invoke<Record<string, unknown>>("test_data");
      return { snapshot, overrides: dataOverrides };
    },

    pref: async (key: string, value: unknown) => {
      const current = await invoke<Record<string, unknown>>("test_pref", { prefs: null });
      const next = { ...current, [key]: value };
      const saved = await invoke<Record<string, unknown>>("test_pref", { prefs: next });
      // 前端真实 store 同步（主题/动画三态是前端状态）。
      if (key === "theme" && (value === true || value === false)) {
        setTheme(value ? "light" : "dark");
      }
      if (key === "motion" && (value === true || value === false)) {
        setMotion(value ? "on" : "off");
      }
      await nextFrame();
      return saved;
    },

    inspect: async (label: string) => {
      // 后端锚点（页面/主题/事件日志）+ 真实数据快照。
      const [backend, data] = await Promise.all([
        invoke<Record<string, unknown>>("test_inspect", { label }),
        invoke<Record<string, unknown>>("test_data"),
      ]);
      const tableBody =
        currentView.value === "tasks" ? document.querySelectorAll(".tasks-page tbody tr") : [];
      const batchStrip = document.querySelector(".batch-strip");
      return {
        label,
        layout: {
          width: window.innerWidth,
          height: window.innerHeight,
          dpr: window.devicePixelRatio,
          page: currentView.value,
          scroll: { x: window.scrollX, y: window.scrollY },
          tableRows: tableBody.length,
          batchVisible: batchStrip !== null && (batchStrip as HTMLElement).offsetParent !== null,
        },
        columns: readColumns(),
        menu: { overlays: overlayKeys(), loginOpen: loginOpen.value },
        state: {
          ...backend,
          data,
          overrides: dataOverrides,
          page: currentView.value,
          theme: themeMode.value,
          motion: motionMode.value,
          effectiveDark: effectiveDark.value,
        },
        animations: document.getAnimations().map((animation) => {
          const timing = (animation.effect as KeyframeEffect | null)?.getComputedTiming();
          return {
            playState: animation.playState,
            currentTime:
              typeof animation.currentTime === "number" ? animation.currentTime : null,
            duration: typeof timing?.duration === "number" ? timing.duration : 0,
            tag: (animation.effect as KeyframeEffect | null)?.target?.tagName ?? "?",
          };
        }),
      };
    },

    settle: async (options?: { timeout_ms?: number }) => {
      const started = performance.now();
      const timeout = Math.max(100, Math.min(options?.timeout_ms ?? 5000, 30_000));
      // 1) 字体就绪（最多等 1s，字体加载失败不阻塞流程）。
      await Promise.race([document.fonts.ready.then(() => undefined), sleep(1000)]);
      // 2) 连续两帧布局落地。
      await nextFrame();
      // 3) 轮询：无在途 invoke + 无 running 动画，连续 2 次成立才认为稳定。
      let stable = 0;
      let pending = 0;
      let running = 0;
      let reason: string | undefined;
      while (performance.now() - started < timeout) {
        pending = pendingInvokes();
        running = runningAnimations().length;
        if (pending === 0 && running === 0) {
          stable += 1;
          if (stable >= 2) break;
        } else {
          stable = 0;
        }
        await nextFrame();
        await sleep(16);
      }
      const waited = Math.round(performance.now() - started);
      if (performance.now() - started >= timeout && !(pending === 0 && running === 0)) {
        reason = `超时：pending_invokes=${pending} running_animations=${running}`;
      }
      // 4) 后端事件静默（夹具泵暂停时立即返回；泵在跑时只等一个短 quiet window，
      //    不作为失败条件 —— 事件流本就持续更新）。
      if (!reason) {
        try {
          const backend = await invoke<{ settled: boolean }>("test_settle", { timeout_ms: 1200 });
          if (!backend.settled && !info.pump_paused) reason = "后端事件流未静默（夹具泵仍在推事件）";
        } catch {
          // 后端 settle 不是硬条件（例如事件日志关闭的构建）。
        }
      }
      const settled = reason === undefined;
      return {
        settled,
        unsettled: !settled,
        waited_ms: waited,
        pending_invokes: pending,
        running_animations: running,
        ...(reason ? { reason } : {}),
      };
    },

    pump: async (paused: boolean) => {
      const result = await invoke<{ pump_paused: boolean }>("test_pump", { paused });
      return result.pump_paused;
    },

    announce: async () => await invoke<{ fixture: boolean; batches: string[] }>("test_announce"),

    window: (width: number, height: number) => applyWindowSize(width, height),
  };
  return bridge;
}

/** 安装测试桥：release/非 --test 静默跳过（不暴露 window.__BILIDD_TEST__）。 */
export async function installTestBridge(): Promise<void> {
  if (typeof window === "undefined") return;
  let info: TestInfo;
  try {
    info = await invoke<TestInfo>("test_info");
  } catch {
    // release 构建没有 test_info 命令：正常情况，静默。
    return;
  }
  if (!info.enabled) return;
  const bridge = createBridge(info);
  window.__BILIDD_TEST__ = bridge;
  // DOM 标记便于 WDIO 等待 bridge 就绪（不用轮询全局变量）。
  document.documentElement.dataset.testBridge = "on";
  console.info("[test-bridge] 已暴露 window.__BILIDD_TEST__", info);
}
