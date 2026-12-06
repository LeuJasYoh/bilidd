# e2e-tools — 本地 CONNECT 代理（bilidd CLI `--proxy` E2E 用）

`proxy.py` 是一个只依赖 **Python 标准库**、兼容 **Python 3.10+** 的极简 HTTP 代理：监听 `127.0.0.1`，支持 HTTPS **CONNECT 隧道**，并把每条连接的目标立即写入日志文件。用于给 bilidd CLI 的 `--proxy` 参数提供可复现的本地代理，并通过 `proxy.log` 断言「下载/请求流量确实经过代理」。

## 文件清单

| 文件 | 说明 |
| --- | --- |
| `proxy.py` | 代理本体（无第三方依赖） |
| `selftest.ps1` | 一键自测：随机端口启动 → 单次 + 并发 curl 验证 → 断言日志 → 必定停进程 |
| `proxy.log` | 自测产生的证据日志（追加写，可随时删除） |

## 1. 找到 Python（优先用 bundled python）

**首选**：工作区依赖里的 bundled Python（`load_workspace_dependencies` 返回值的 `python` 字段）。本机实测绝对路径：

```
C:\Users\23500\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe
```

实测版本：`Python 3.12.14`。确认命令：

```powershell
$py = "C:\Users\23500\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe"
& $py --version    # Python 3.12.14
```

**备选**（本机实测）：`py -3`（C:\Windows\py.exe）、`python`（D:\DevelopSoftware\Python\3.12.10\python.exe）。只要 ≥ 3.10 均可。
`selftest.ps1` 会自动按「显式 `-Python` → 环境变量 `BILIDD_E2E_PYTHON` → bundled python → `python`/`py`」的顺序查找。

## 2. 启动代理

```powershell
$py = "C:\Users\23500\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe"
& $py "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.py" --port 0 --log "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.log"
```

- 启动后 stdout 第一行固定为 `READY <实际端口>`（已 flush），例如 `READY 54321`，随后前台常驻；`Ctrl+C` 结束。
- `--port`：监听端口，`0`（默认）= 让系统分配，绑定地址固定为 `127.0.0.1`。
- `--log`：日志文件路径，每条连接**追加一行并立即 flush**（父目录不存在会自动创建）。省略 `--log` 时日志打到 stderr。
- 端口被占用时会打印 `ERROR cannot bind ...` 并以退出码 1 退出。
- 多线程处理，每个连接一个线程，支持下载时同时开多条连接。

### 在测试/自动化里拿端口（推荐 .NET 管道读 stdout）

注意：PowerShell 的 `Start-Process -RedirectStandardOutput <文件>` 在子进程运行期间**锁住输出文件**，无法边跑边读；请用 `.NET Process` 重定向管道，或直接把 `--log` 里的 `LISTEN 127.0.0.1:<port>` 行当作端口来源。

```powershell
$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $py
$psi.ArgumentList.Add("D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.py")
$psi.ArgumentList.Add("--port"), "0"
$psi.ArgumentList.Add("--log"), "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.log"
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.CreateNoWindow = $true
$proc = [System.Diagnostics.Process]::Start($psi)
$readyLine = $proc.StandardOutput.ReadLine()   # "READY 54321"
$port = [int]($readyLine -replace "READY ", "")
```

Rust/tokio 侧同理：`Command::new(python).args([...]).stdout(Stdio::piped())`，读 stdout 第一行解析端口；结束时 `child.kill()` + `wait()`。

## 3. 日志格式

每行格式：`<ISO-8601 本地时间带时区偏移> <事件>`。追加写、每条立即 flush、多线程安全（不会互相截断）。

| 事件 | 含义 |
| --- | --- |
| `LISTEN 127.0.0.1:<port>` | 代理启动监听 |
| `CONNECT host:port` | 收到 HTTPS CONNECT 隧道请求（**E2E 关键断言行**） |
| `GET http://host/path` | 普通 HTTP 绝对 URI 请求的转发 |
| `ERROR ...` | 单条连接失败（只影响该连接，不会让代理崩溃） |
| `STOP 127.0.0.1:<port>` | 正常退出（Ctrl+C） |

样例（本机真实自测输出）：

```
2026-12-06T10:50:48+08:00 LISTEN 127.0.0.1:6962
2026-12-06T10:50:48+08:00 CONNECT www.bilibili.com:443
2026-12-06T10:50:49+08:00 CONNECT www.bilibili.com:443
2026-12-06T10:50:49+08:00 CONNECT www.bilibili.com:443
```

断言方式：日志中出现 `CONNECT www.bilibili.com:443`（大小写敏感）即证明请求经过了代理。

## 4. 验证

终端 A 启动代理并记下 `READY` 端口（示例 54321）；终端 B：

```powershell
curl.exe -x "http://127.0.0.1:54321" -s -o NUL -w "%{http_code}" https://www.bilibili.com
# 期望输出：200
```

然后确认日志：

```powershell
Select-String -LiteralPath "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.log" -SimpleMatch "CONNECT www.bilibili.com:443"
# 期望有命中行，例如：... CONNECT www.bilibili.com:443
```

并发（下载会同时开多条连接，代理不能崩）：

```powershell
curl.exe -x "http://127.0.0.1:54321" -s -o NUL -w "%{http_code}" https://www.bilibili.com
curl.exe -x "http://127.0.0.1:54321" -s -o NUL -w "%{http_code}" https://www.bilibili.com
# 两次都应为 200；日志应出现 3 条 CONNECT（1 条单次 + 2 条并发）
```

### 一键自测

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\selftest.ps1"
```

可选参数：`-Python <python.exe 绝对路径>`、`-LogPath <日志路径>`、`-Port <端口>`、`-TargetUrl <URL>`。
自测会自己启动/停止代理（不会留后台进程），并在每次运行前清空 `proxy.log`，通过时输出类似：

```
PYTHON=C:\Users\23500\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe
PYTHON_VERSION=Python 3.12.14
READY_LINE=READY 6962
CURL_STATUS_SINGLE=200
CURL_STATUS_CONCURRENT=200,200
LOG_CONNECT_LINES=3
LOG_HAS_BILIBILI_CONNECT=True
SELFTEST PASS
PROXY_PROCESS_STOPPED=True
```

## 5. 测试结束后停掉代理（不要留后台进程）

- 前台运行时：`Ctrl+C`（会写 `STOP ...` 日志行后退出）。
- 子进程方式：`$proc.Kill()` 后 `$proc.WaitForExit()`；或 `Stop-Process -Id <pid> -Force`；Rust 侧 `child.kill(); child.wait();`。
- 清理确认（应分别为空 / 不存在）：

```powershell
Get-NetTCPConnection -LocalPort 54321 -ErrorAction SilentlyContinue   # 应无输出
Get-Process python -ErrorAction SilentlyContinue                      # 不应残留 proxy.py 进程
```

- 删除日志证据：`Remove-Item "D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.log" -Force`。

## 6. 用于 bilidd CLI `--proxy` E2E 的流程

1. 启动 `proxy.py --port 0 --log <log>`，从 stdout 读 `READY <port>`；
2. 跑 CLI：`bilidd --proxy http://127.0.0.1:<port> ...`（http 手动代理 URL，大小写不敏感）；
3. 等 CLI 结束（或到超时），读日志断言出现 `CONNECT <期望 host>:443`（证明流量确实经过代理，而不是直连）；
4. `kill` 代理进程并 `wait`，确认端口不再监听。

## 7. 能力边界

- 支持：HTTPS CONNECT 隧道（curl / reqwest / rustls 等标准客户端）、最简普通 HTTP 绝对 URI 转发、并发连接、单连接失败隔离。
- 不支持 / 不做：SOCKS 代理、代理认证、连接缓存、MITM。HTTPS 是端到端 TLS，代理只能看到目标 `host:port` 和连接次数，看不到 URL 路径与内容。
- 仅用于本机测试：只监听 `127.0.0.1`，无鉴权，请勿暴露到外部网络。
