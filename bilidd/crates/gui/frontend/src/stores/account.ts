// 账号 store（真 IPC）：login_status 启动恢复 + listen login 事件刷新胶囊；
// 扫码：login_qr_start 拿后端渲染的 PNG data URL（前端不引 qrcode，Web#7），
// 按 poll_interval_ms 轮询 login_qr_poll 三态（待扫/已扫待确认/过期），成功自动关窗。
// Cookie 兜底 login_cookie；凭证包导入 import_credentials；强制刷新 refresh；退出登录 logout
// （后端清 vault 凭证 + 共享 jar cookie，并发 login 事件；demo 走 mock 同名命令）。
import { reactive } from "vue";
import { asCommandError, invoke, isTauri, listen } from "../ipc/client";
import type {
  ImportCredentialsView,
  LoginEvent,
  LoginStatusView,
  QrPollView,
  QrStartView,
  RefreshView,
} from "../ipc/types";
import { pushToast } from "./toast";
import { loginOpen } from "./ui";

export const account = reactive({
  loggedIn: false,
  uname: "",
  mid: null as number | null,
  ready: false,
});

export type QrUiState =
  | "idle" | "loading" | "waiting-scan" | "waiting-confirmation" | "expired" | "success" | "error";

export const qr = reactive({
  state: "idle" as QrUiState,
  dataUrl: "",
  flowId: "",
  error: "",
  expiresInSeconds: 0,
});

let pollTimer: number | undefined;
let expireTimer: number | undefined;
let pollInterval = 2000;

function applyStatus(s: LoginStatusView): void {
  account.loggedIn = s.logged_in;
  account.uname = s.uname;
  account.mid = s.mid;
  account.ready = true;
}

export async function initAccount(): Promise<void> {
  await listen<LoginEvent>("login", (ev) => {
    const was = account.loggedIn;
    applyStatus(ev.status);
    if (ev.status.logged_in && !was) {
      pushToast("success", "登录成功", ev.status.uname ? `欢迎回来，${ev.status.uname}` : undefined);
    } else if (!ev.status.logged_in && was) {
      pushToast("info", "已退出登录");
    }
  });
  try {
    applyStatus(await invoke<LoginStatusView>("login_status"));
  } catch (error) {
    account.ready = true;
    pushToast("error", "读取登录态失败", asCommandError(error).message);
  }
}

function stopPolling(): void {
  window.clearTimeout(pollTimer);
  pollTimer = undefined;
}

/** 停止轮询/过期计时（模态关闭或切走扫码页时调用）。 */
export function stopQr(): void {
  stopPolling();
  window.clearTimeout(expireTimer);
  expireTimer = undefined;
}

/** 申请新二维码并开始轮询（过期刷新也走这里）。 */
export async function startQr(): Promise<void> {
  stopQr();
  qr.state = "loading";
  qr.error = "";
  qr.dataUrl = "";
  try {
    const start = await invoke<QrStartView>("login_qr_start");
    qr.flowId = start.flow_id;
    qr.dataUrl = start.qr_png_data_url;
    qr.expiresInSeconds = start.expires_in_seconds;
    pollInterval = Math.max(500, start.poll_interval_ms);
    qr.state = "waiting-scan";
    expireTimer = window.setTimeout(() => {
      if (qr.state === "waiting-scan" || qr.state === "waiting-confirmation") {
        qr.state = "expired";
        stopPolling();
      }
    }, start.expires_in_seconds * 1000);
    schedulePoll();
  } catch (error) {
    // 夹具模式（--fixture）不提供扫码：错误原样展示，不崩溃。
    qr.state = "error";
    qr.error = asCommandError(error).message;
  }
}

function schedulePoll(): void {
  pollTimer = window.setTimeout(() => void pollOnce(), pollInterval);
}

async function pollOnce(): Promise<void> {
  if (qr.state !== "waiting-scan" && qr.state !== "waiting-confirmation") return;
  try {
    const result = await invoke<QrPollView>("login_qr_poll", { flow_id: qr.flowId });
    if (result.state === "success") {
      qr.state = "success";
      stopQr();
      applyStatus(result.status);
      loginOpen.value = false;
      return;
    }
    if (result.state === "expired") {
      qr.state = "expired";
      stopPolling();
      return;
    }
    qr.state = result.state;
    schedulePoll();
  } catch (error) {
    qr.state = "error";
    qr.error = asCommandError(error).message;
    stopPolling();
  }
}

/** 演示按钮：模拟手机扫码（仅浏览器降级；真 QR 用真实手机扫）。 */
export async function simulateScan(): Promise<void> {
  if (isTauri) return;
  await invoke("demo_qr_scan");
}

/** Cookie 粘贴登录；返回错误文案（空串 = 成功）。 */
export async function cookieLogin(raw: string): Promise<string> {
  if (!/SESSDATA/i.test(raw)) {
    return "未找到 SESSDATA：请粘贴包含 SESSDATA 的 Cookie 字符串";
  }
  try {
    applyStatus(await invoke<LoginStatusView>("login_cookie", { raw }));
    loginOpen.value = false;
    return "";
  } catch (error) {
    return asCommandError(error).message;
  }
}

/** 凭证包导入（与 CLI bilidd import 的 JSON 同构）；返回错误文案（空串 = 成功）。 */
export async function importCredentials(text: string): Promise<string> {
  let parsed: { cookies?: Record<string, string>; refresh_token?: string };
  try {
    parsed = JSON.parse(text) as typeof parsed;
  } catch {
    return "JSON 解析失败：请粘贴 {\"cookies\":{…},\"refresh_token\":\"…\"} 格式";
  }
  if (!parsed.cookies || Object.keys(parsed.cookies).length === 0) {
    return "cookies 为空：至少需要 SESSDATA";
  }
  try {
    const result = await invoke<ImportCredentialsView>("import_credentials", {
      request: { cookies: parsed.cookies, refresh_token: parsed.refresh_token ?? null },
    });
    pushToast("success", `已导入 ${result.imported} 条凭证`, result.has_refresh_token ? "含 refresh_token" : undefined);
    loginOpen.value = false;
    return "";
  } catch (error) {
    return asCommandError(error).message;
  }
}

/** 强制刷新 cookie（四步）；need-relogin 提示重新登录。 */
export async function refreshCredentials(): Promise<void> {
  try {
    const result = await invoke<RefreshView>("refresh");
    if (result.state === "refreshed") pushToast("success", "凭证已刷新");
    else if (result.state === "need-relogin") pushToast("error", "需要重新登录", result.message ?? undefined);
    else pushToast("info", "凭证无需刷新");
  } catch (error) {
    pushToast("error", "刷新失败", asCommandError(error).message);
  }
}

/** 退出登录：后端删除本机凭证（vault + 共享 jar cookie），login 事件刷新胶囊。 */
export async function logout(): Promise<void> {
  try {
    applyStatus(await invoke<LoginStatusView>("logout"));
    pushToast("info", "已退出登录", "本机保存的登录凭证已清除");
  } catch (error) {
    pushToast("error", "退出登录失败", asCommandError(error).message);
  }
}
