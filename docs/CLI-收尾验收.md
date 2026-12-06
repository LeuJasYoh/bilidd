# CLI 收尾验收报告：--proxy / --limit-rate

> 日期：2026-12-06 · 执行：lead（真实账号「端粒酶劫」大会员，受控低频）
> 范围：CLI 全局参数 `--proxy` / `--limit-rate`、driver 接线、engine 令牌桶限速修复、本地 CONNECT 代理与真实限速 E2E。
> 结论：**两项参数均可用并经真实账号 E2E 验证；顺带抓出并修复 1 个真实限速 bug（令牌桶预约制），审阅后又修复短链绕过 --proxy、halt 未退款 2 个问题；全工作区 719 测试全绿，fmt 干净。**

## 1. 范围与动机

M2 验收时限速器（engine 令牌桶）与代理三模式（net `ProxyMode`）已在库内实现，但 CLI 没有入口，用户只能用默认值——`docs/M2-验收报告.md` 将其记为保留项。本次收尾把这两个旋钮真正暴露给用户；同时用真实下载验证限速是否准确，结果抓出旧令牌桶 async 外壳的一个真实 bug（见 2.3）。

## 2. 实现要点

### 2.1 参数语义

`--proxy <MODE>`（全局，可写在子命令前后）：

| 写法 | 含义 |
| --- | --- |
| `none` / `direct` / `off`（默认） | 直连，并忽略环境变量里的代理设置（保持旧行为） |
| `system` / `env` / `auto` | 跟随系统 / 环境变量代理 |
| 完整 URL | 手动代理：`http://`、`https://`、`socks4://`、`socks4a://`、`socks5://`、`socks5h://`；用户信息与端口可选 |

关键字大小写不敏感（`NONE`、`System` 均可）。非法值由 clap 拒绝，退出码 2，并给中文引导：

- `--proxy bogus` → `无法识别代理“bogus”：请写 none、system 或完整 URL（如 http://127.0.0.1:7890、socks5://127.0.0.1:1080）`
- `--proxy ftp://x:1` → `不支持的代理协议“ftp”：可用 http/https/socks4/socks4a/socks5/socks5h`
- `--proxy http://` → `代理 URL 缺少主机: http://`

`--limit-rate <RATE>`（全局）：字节/秒。

| 写法 | 含义 |
| --- | --- |
| 纯数字（`1048576`） | 字节/秒 |
| `K` / `KB` / `KiB`、`M` / `MB` / `MiB`、`G` / `GB` / `GiB` | 按 1024 进位；大小写不敏感 |
| 后缀 `/s`（如 `512K/s`） | 可加，语义不变 |
| 小数（如 `1.5MiB`） | 允许 |
| `0` / `off` / `none` / `unlimited` | 不限（默认） |

负数、NaN/Inf 与无法解析的字符串由 clap 拒绝（退出码 2）。显式数值最小 1 B/s（`1e-400` 这类下溢值报“限速过小”），CLI `--help` 已注明 K/M/G 按 1024 进位。限速**只作用于下载流量**，不限制 API 请求（API 侧另有 1 req/s + 突发 2 的令牌桶）。

### 2.2 驱动接线

- `driver::DriverConfig` 新增 `proxy: net::ProxyMode` 字段，默认 `None`（直连并忽略环境代理），与旧行为一致；新增 `with_proxy` / `with_rate_limit` builder，`Driver::new` 把 `proxy` 传入 `net::ClientOptions`，并重新导出 `ProxyMode`。
- `net` 的 reqwest 启用 `socks` 特性（否则 `Proxy::all("socks5://…")` 构建客户端时报 unknown proxy scheme）；`ProxyMode::Manual` 走 `Proxy::all(url)`，`System` 交给 reqwest 默认探测，`None` 显式 `no_proxy()`。
- `net` 的 reqwest 同时启用 `system-proxy` 特性：`--proxy system` 现在真正读 Windows 系统代理（注册表），环境变量优先；此前默认 features 关闭时只读环境变量。CLI 回显文字不变（“跟随系统”）。
- CLI 侧用 `GlobalOptions { data_dir, proxy, limit_rate }` 承载全局参数，统一映射为 `DriverConfig`；`--proxy` / `--limit-rate` 均 `global = true`，因此可写在子命令前后。
- 解析、CDN 探测、分块下载、登录/刷新复用同一个共享 `HttpClient`，代理配置一次装配全链路生效（3.2 的代理日志证实）。
- 短链展开（b23.tv）改走共享 `HttpClient::head_location`（与主客户端同 UA/jar/代理配置的 no-redirect 客户端），不再由 resolver 自建 reqwest 客户端——`--proxy` 对短链生效，默认直连时也不会被环境代理悄悄带走。
- 启动回显：显式指定时 `get` / `login` 打印“代理: …”“限速: …”，`refresh` 额外打印数据目录；未指定则保持输出简洁。示例：`代理: http://127.0.0.1:13926`、`限速: 512.0 KiB/s`、`限速: 不限`。

### 2.3 令牌桶 bug 修复（预约制）

E2E 首轮测限速时发现旧实现严重偏慢：4MiB 块在 512KiB/s 下被拖成约 33s，同样 11.26MB 的下载实测 88.89s。根因是旧 async 外壳每轮只补 1 秒令牌（封顶 1s 突发）再按剩余欠账重睡，等待时长随块大小几何式放大，而不是 `size/rate`。

改为**预约制（reservation）**：

- `consume(amount)` 在加锁时立即把 amount 记入欠账，余额可为负，按欠账一次性算出需要等待多久；
- 异步外壳保存上次时间戳，跨 `consume` 调用累计经过时间（空闲时间也补令牌），封顶 1s 突发；
- 等待切成 100ms 片并检查 halt 标志——暂停/取消秒级退出，不睡死在长等待里。
- `set_rate` 重置令牌与欠账；并发调用按先来后到各自承担欠账，总吞吐不超过 rate。

修复后同一 4MiB@512KiB/s 只需约 7s（`(4MiB - 1s 突发)/rate`）。bucket 测试增至 17 个：4MiB@512KiB/s 恰好约 7s、空闲补令牌、并发预约债务累加、halt 中断与退款、克隆共享桶、set_rate、非法速率当不限等。

审阅后追加修复：halt 打断限速等待时原实现未退还已预约的欠账，恢复后首块会多等一份已放弃的欠账（4MiB@512KiB/s 约多 7s）。现改为 halt 时 `refund`（余额最多回补到 1s 突发），并新增回归测试 `halt_then_resume_refunds_reservation`、`refund_restores_tokens_and_caps_burst`。

## 3. E2E 证据（真实账号，受控低频）

### 3.1 限速准确性

同一视频 `BV1Mr1ezGEva`（qn16 + AVC + highest 音频），成品 11,264,036 字节；各档输出均为完整 mp4（限速没有截断数据）。各档除 `--limit-rate` 外命令一致：`bilidd get BV1Mr1ezGEva -o <输出目录> --qn 16 --codec avc --audio highest`，分别追加 `--limit-rate 512K` / `1M` / `256K` / `0`。

| 设置 | 实测耗时 | 理论下载时长 | 说明 |
| --- | --- | --- | --- |
| 不限 | 7.62 s（另一次 7.67 s） | — | 基准 |
| `--limit-rate 512K` | 约 27 s（三次 26.83 s / 26.87 s / 28.17 s） | 11.26 MB / 512 KiB/s ≈ 21.5 s | 三次同量级，固定开销约 6 s |
| `--limit-rate 1M` | 16.87 s | ≈ 10.75 s | 加固定开销约 6.1 s |
| `--limit-rate 256K` | 48.71 s | ≈ 42.97 s | 加固定开销约 5.7 s |
| `--limit-rate 0` | 7.62 s | — | 输出“限速: 不限”，与不限档一致 |

结论：实际耗时 ≈ 固定开销（解析 + 探测 + 首次等待 + ffmpeg 合并，约 6 s）+ 字节数/限速；扣除固定开销后限速值准确（误差 <5%）。512K/1M/256K 三档的耗时比与速率比一致。其中 512K 档三次实测为 26.83 s / 26.87 s / 28.17 s，同量级，成品均为 11,264,036 字节、退出码 0。

### 3.2 代理

用本地 CONNECT 代理工具（仅测试用，`D:\Projects\BiliDDown\bilidd\scripts\e2e-tools\proxy.py`，不属于产品组件），监听 `127.0.0.1` 随机端口。

- **下载确实走代理**：最终二进制 `bilidd --proxy http://127.0.0.1:<代理端口> get BV1Mr1ezGEva …`（首测端口 13926，最终复跑 4476）成功，7.86 s 落盘；代理日志记录 **12 条 CONNECT**，目标含 `api.bilibili.com:443`、多个 CDN 镜像 host（`upos-sz-mirror*` 系列，本次日志出现 `08c`、`hwb`、`hw`、`cos` 变体）以及 `zz12.yirujs.com`（被 PCDN 过滤的原始调度链接，探测候选同样经代理）——解析请求、CDN 探测与真实下载流量都经过代理，而非只有 API 走代理。
- **关键字模式**：`--proxy none` 与 `--proxy system` 下执行 `refresh` 均成功（刷新四步 + 心跳 `isLogin=true uname=端粒酶劫 mid=670463432`），分别回显“代理: 直连”“代理: 跟随系统”。
- **三模式语义验证（最终二进制复测）**：把环境变量 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` 全部指向本地测试代理（`127.0.0.1:12282`）后：
  - `bilidd --proxy system refresh` → 退出码 0，刷新成功 + 心跳 `isLogin=true`，代理日志新增 **3 条 CONNECT**（流量确实走环境代理）；
  - 同样环境变量下 `bilidd --proxy none refresh` → 退出码 0，刷新成功 + 心跳 `isLogin=true`，代理日志新增 **0 条 CONNECT**（直连并忽略环境代理）。
  - 由上述两组对照可确认三模式语义与旧行为（默认 none = 直连、忽略环境代理）一致。
- **坏代理**：`--proxy http://127.0.0.1:9` 在 2.08 s 内失败，退出码 1，错误明确：“[RetryBlock] 传输错误 … tunnel error … tcp connect error … os error 10061”，不崩、不静默。
- **SOCKS 路径**：`--proxy socks5://127.0.0.1:9`（端口无服务）报 “error connecting to socks proxy / SOCKS error”，证明 socks 特性确实生效，且拒绝连接时同样不崩。
- **收尾**：代理进程已停止，端口已释放（不再监听）。

### 3.3 错误路径

- 非法代理值、非法限速值均由 clap 在启动阶段拒绝（退出码 2），输出中文引导（见 2.1），不会带着错配置发起网络请求。
- 限速边界（最终二进制）：`--limit-rate -1`、`0.5`、`1e-400` 均被拒绝、退出码 2、中文提示——负数提示“限速不能为负数（0 = 不限）”，过小/下溢提示“限速过小…：最小 1 B/s”；`--limit-rate 1.5` 正常接受并回显“限速: 1.5 B/s”（<1 KiB/s 保留小数）。
- 手动代理不可达时由请求/下载层给出明确错误（RetryBlock 传输错误，见 3.2），不崩溃、不静默失败。

## 4. 测试与覆盖

- `cargo test --workspace`：**719 passed / 0 failed**（28 个 test result 段落，含真实 ffmpeg 集成测试）；此前 M2 为 697，本次 +22。
- 本次相关：cli 19 个单测（args 解析/映射/边界）、driver 26 单测 + 11 集成、net 125、resolver 73 单测 + 14 集成、engine 151（其中 bucket 17）。
- `cargo fmt --all --check` 通过。
- 单测全部离线；真实网络只出现在上述受控低频 E2E。

## 5. 剩余

- 本次只做 `--proxy` 与 `--limit-rate`。`--vault`（凭证后端）、`--ffmpeg`（自定义 ffmpeg 路径）、`--on-conflict`（重名策略）等已在 driver 配置实现但尚未暴露的旋钮，明确留后续，不计入本次完成。
- 限速只限下载；API 限速/熔断仍由 net 的 1 req/s 令牌桶统一负责。
- resolver/session 中绕过 net 门禁直发的分层瑕疵仍由 P0“net 增 `get_with_meta`”解决（见 [后续路线建议](后续路线建议.md)），本报告不改变该结论。

*本报告数据来自 lead 亲自执行的 CLI 运行、代理日志与受控低频真实下载；测试总数为最终 `cargo test --workspace` 结果。*
