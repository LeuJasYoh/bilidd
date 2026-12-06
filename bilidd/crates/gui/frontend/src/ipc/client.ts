// IPC 传输层：isTauri → 真 Tauri invoke/listen；浏览器预览 → 夹具 mock 后端（demo 降级）。
// stores 只面向本模块的统一接口，不感知传输差异；mock 处理器由 demo/backend.ts 注册。
// 错误统一归一为 CommandError {kind, code, message}（后端 error.rs 契约）。
import type { CommandError } from "./types";

/** 是否运行在 Tauri WebView（真 IPC 可用）。 */
export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** 在途 invoke 计数（设计 §7 settle 语义预留：无在途 invoke 才算稳定）。 */
let pending = 0;
export function pendingInvokes(): number {
  return pending;
}

type MockHandler = (args: Record<string, unknown>) => Promise<unknown> | unknown;
type MockListener = (payload: unknown) => void;

let mockHandlers: Record<string, MockHandler> | null = null;
const mockBus = new Map<string, Set<MockListener>>();

// 后端就绪门：真 IPC 恒就绪；浏览器降级等 mock 安装（?login=1 模态可能早于安装）。
let readyResolve: () => void = () => {};
const readyPromise = new Promise<void>((resolve) => { readyResolve = resolve; });
if (isTauri) readyResolve();
export function whenBackendReady(): Promise<void> {
  return readyPromise;
}

/** 浏览器降级：注册夹具 mock 后端（命令处理器）。仅 demo/backend.ts 调用。 */
export function registerMockBackend(handlers: Record<string, MockHandler>): void {
  mockHandlers = handlers;
  readyResolve();
}

/** 浏览器降级：mock 事件发射（progress/batch/tasks/login 走与真后端同名事件）。 */
export function mockEmit(event: string, payload: unknown): void {
  const set = mockBus.get(event);
  if (set) for (const cb of [...set]) cb(payload);
}

/** 归一化命令错误：Tauri 把 Err(CommandError) 序列化成对象原样 reject。 */
export function asCommandError(error: unknown): CommandError {
  if (error && typeof error === "object" && "message" in error) {
    const e = error as Partial<CommandError>;
    return {
      kind: typeof e.kind === "string" ? e.kind : "fatal",
      code: typeof e.code === "number" ? e.code : 0,
      message: String(e.message),
    };
  }
  return { kind: "fatal", code: 0, message: String(error) };
}

/** 统一 invoke：命令名/参数一律 snake_case（后端命令宏 rename_all = "snake_case"）。 */
export async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  pending++;
  try {
    if (isTauri) {
      const { invoke: tauriInvoke } = await import("@tauri-apps/api/core");
      return await tauriInvoke<T>(command, args);
    }
    const handler = mockHandlers?.[command];
    if (!handler) {
      throw { kind: "fatal", code: 0, message: `浏览器演示后端未实现命令 ${command}` } satisfies CommandError;
    }
    return (await handler(args ?? {})) as T;
  } finally {
    pending--;
  }
}

/** 统一 listen：返回解绑函数。真 Tauri 事件 payload 在 event.payload。 */
export async function listen<T>(event: string, callback: (payload: T) => void): Promise<() => void> {
  if (isTauri) {
    const { listen: tauriListen } = await import("@tauri-apps/api/event");
    const un = await tauriListen<T>(event, (e) => callback(e.payload));
    return () => void un();
  }
  let set = mockBus.get(event);
  if (!set) {
    set = new Set();
    mockBus.set(event, set);
  }
  const wrapped: MockListener = (payload) => callback(payload as T);
  set.add(wrapped);
  return () => void set.delete(wrapped);
}
