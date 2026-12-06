// 最小 W3C WebDriver HTTP 客户端（G5a ui-run 用；零依赖，Node 24 内置 fetch）。
//
// embedded provider（tauri-plugin-wdio-webdriver）在应用内监听 http://127.0.0.1:<port>，
// 本客户端直接走 W3C 协议：/status、/session、execute/sync、screenshot。
// 只用同步 execute（execute/sync 不等待页面 Promise），异步任务用 ui-run 的
// "窗口变量 + 轮询 done" 模式（见 ui-run.mjs 的 runInPage）。
const ELEMENT_KEY = "element-6066-11e4-a52e-4f735466cecf";

/** W3C 命令错误（带 HTTP 状态码与远端 message）。 */
export class WebDriverError extends Error {
  constructor(message, statusCode, path) {
    super(message);
    this.name = "WebDriverError";
    this.statusCode = statusCode;
    this.path = path;
  }
}

/**
 * 创建客户端。调用方负责 newSession/deleteSession。
 * @param {{host?: string, port: number, timeoutMs?: number}} options
 */
export function createWebDriverClient({ host = "127.0.0.1", port, timeoutMs = 30_000 }) {
  const baseUrl = "http://" + host + ":" + port;
  let sessionId = null;

  async function request(method, route, body, timeout = timeoutMs) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeout);
    try {
      const response = await fetch(baseUrl + route, {
        method,
        headers: body === undefined ? undefined : { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: controller.signal,
      });
      const text = await response.text();
      let payload = null;
      if (text.trim() !== "") {
        try {
          payload = JSON.parse(text);
        } catch {
          throw new WebDriverError("响应不是 JSON：" + text.slice(0, 200), response.status, route);
        }
      }
      if (!response.ok) {
        const message =
          payload?.value?.message ?? payload?.message ?? response.statusText ?? "HTTP 错误";
        throw new WebDriverError(message, response.status, route);
      }
      return payload;
    } finally {
      clearTimeout(timer);
    }
  }

  return {
    get sessionId() {
      return sessionId;
    },
    baseUrl,

    /** GET /status → 服务就绪信息。 */
    async status() {
      return await request("GET", "/status");
    },

    /** 创建会话；返回 capabilities。 */
    async newSession(capabilities) {
      const payload = await request("POST", "/session", {
        capabilities: { alwaysMatch: capabilities, firstMatch: [{}] },
      });
      const value = payload?.value ?? payload;
      sessionId = value.sessionId ?? payload.sessionId;
      if (!sessionId) throw new WebDriverError("会话响应缺 sessionId", 200, "/session");
      return value.capabilities ?? {};
    },

    /** 执行同步脚本（返回值直接可 JSON 序列化）。 */
    async execute(script) {
      if (!sessionId) throw new WebDriverError("未创建会话", 0, "/execute/sync");
      const payload = await request("POST", "/session/" + sessionId + "/execute/sync", {
        script,
        args: [],
      });
      return payload?.value;
    },

    /** 截图 → base64 PNG。 */
    async screenshot() {
      if (!sessionId) throw new WebDriverError("未创建会话", 0, "/screenshot");
      const payload = await request("GET", "/session/" + sessionId + "/screenshot", undefined, 60_000);
      return payload?.value;
    },

    /** 按 CSS 选择器找元素，返回 W3C element id（找不到返回 null）。 */
    async findElement(selector) {
      const payload = await request("POST", "/session/" + sessionId + "/element", {
        using: "css selector",
        value: selector,
      });
      const element = payload?.value;
      if (!element) return null;
      return element[ELEMENT_KEY] ?? element.ELEMENT ?? null;
    },

    /** 元素点击。 */
    async clickElement(elementId) {
      await request("POST", "/session/" + sessionId + "/element/" + elementId + "/click", {});
    },

    /** 元素输入（W3C value）。 */
    async setElementValue(elementId, text) {
      await request("POST", "/session/" + sessionId + "/element/" + elementId + "/value", { text });
    },

    /** 删除会话（幂等；应用由调用方杀死）。 */
    async deleteSession() {
      if (!sessionId) return;
      const current = sessionId;
      sessionId = null;
      try {
        await request("DELETE", "/session/" + current, undefined, 5_000);
      } catch {
        // 应用已退出/会话已失效时忽略。
      }
    },
  };
}

/** 轮询直到 predicate 为真（sleep 由调用方控制间隔）。 */
export async function waitUntil(predicate, { timeoutMs = 30_000, intervalMs = 100, label = "" } = {}) {
  const started = Date.now();
  let lastError = null;
  while (Date.now() - started < timeoutMs) {
    try {
      const value = await predicate();
      if (value) return value;
      lastError = null;
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
  const suffix = lastError ? "；最后错误：" + String(lastError.message ?? lastError) : "";
  throw new Error((label || "waitUntil") + " 超时（" + timeoutMs + "ms）" + suffix);
}
