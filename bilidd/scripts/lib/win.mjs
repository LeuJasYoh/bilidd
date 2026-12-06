// G5a Windows 辅助：前台监视（不抢焦点纪律）+ 指针移出窗口（压像素噪声）。
import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

/**
 * 启动前台监视器（powershell 每 50ms 输出前台 PID）。
 * @param {(pid: number) => void} onForeground 前台 PID 变化时回调
 * @returns {{stop: () => void, getViolations: () => Array<{atMs:number,pid:number}>}}
 */
export function startForegroundMonitor(onForeground) {
  const violations = [];
  let buffer = "";
  const child = spawn(
    "powershell.exe",
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", join(here, "foreground-monitor.ps1")],
    { windowsHide: true, stdio: ["ignore", "pipe", "ignore"] },
  );
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    buffer += chunk;
    const lines = buffer.split(/\r?\n/);
    buffer = lines.pop() ?? "";
    for (const line of lines) {
      const pid = Number.parseInt(line.trim(), 10);
      if (!Number.isFinite(pid) || pid <= 0) continue;
      try {
        onForeground(pid);
      } catch {
        // 回调异常不影响监视。
      }
    }
  });
  child.on("error", () => {
    // 没有 powershell/桌面会话时静默降级：监视不是正确性依赖。
  });
  return {
    stop() {
      child.kill();
    },
    getViolations() {
      return violations;
    },
    /** 记录一次违规（由调用方判断 pid 是否属于测试进程）。 */
    record(pid) {
      violations.push({ atMs: Date.now(), pid });
    },
  };
}

/** 把系统指针移到屏幕左上角（避免悬停态进入截图；失败忽略）。 */
export async function parkPointer() {
  const script =
    "Add-Type -Namespace BiliddPtr -Name Native -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x, int y);'; " +
    "[void][BiliddPtr.Native]::SetCursorPos(2, 2)";
  await new Promise((resolve) => {
    const child = spawn("powershell.exe", ["-NoProfile", "-Command", script], {
      windowsHide: true,
      stdio: "ignore",
    });
    child.on("error", () => resolve());
    child.on("exit", () => resolve());
  });
}
