# G5a 前台监视（Argus 纪律的 PowerShell 版）：每 50ms 输出当前前台窗口所属 PID。
# ui-run 读取 stdout；前台落到测试进程 => 该次运行作废（不打扰用户桌面）。
# 不用隐藏窗口/EnableWindow(false)：窗口已由 isolation.rs 放到最底层且 WS_EX_NOACTIVATE。
Add-Type -Namespace BiliddWin -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
'@
try {
  while ($true) {
    $hwnd = [BiliddWin.Native]::GetForegroundWindow()
    $pid = [uint32]0
    if ($hwnd -ne [IntPtr]::Zero) {
      [void][BiliddWin.Native]::GetWindowThreadProcessId($hwnd, [ref]$pid)
    }
    [Console]::Out.WriteLine($pid)
    [Console]::Out.Flush()
    Start-Sleep -Milliseconds 50
  }
} catch {
  # 管道关闭/进程被杀：正常退出。
}
