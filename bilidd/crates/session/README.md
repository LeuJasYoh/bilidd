# session —— bilidd 登录态与凭证（M1 登录 + M2 刷新/心跳）

扫码/Cookie 登录 + 凭证加密存储 + nav 校验 + dm_img 随机指纹；cookie 刷新四步
（M0 B3 实测流程）已在 M2 完整实现：单飞锁 + 原子轮换 + 失败降级重登 + nav 心跳。

## 模块地图

| 模块 | 职责 | 联网 |
| --- | --- | --- |
| `cookie` | Cookie 粘贴三形态解析 + 登录 Set-Cookie 收割（6 键） | 纯函数 |
| `qrcode` | 扫码 generate/poll 响应解析、`data.code` 状态映射 | 纯函数 |
| `nav` | nav 响应解析（isLogin/uname/-101/风控 voucher） | 纯函数 |
| `dmimg` | dm_img 四件套空壳（加权分辨率 + 随机 base64 去尾 + 紧凑 JSON） | 纯函数 |
| `credentials` | 凭证包（cookies + refresh_token + obtained_at）序列化/校验 | 纯函数 |
| `vault` | keyring（默认）/ 本地加密文件（降级）+ 原子写 | 本地 IO |
| `transport` | `SessionHttp` 注入点；`NetSessionHttp` 包 net::HttpClient | 生产实现联网 |
| `login` | 扫码 begin/poll、Cookie 粘贴 + nav 校验、落盘、启动恢复 | 经 transport |
| `refresh` | **M2 实现**：刷新四步状态机 + RSA-OAEP correspondPath + 表单/解析/错误映射纯函数 + `RefreshService`（单飞锁、原子轮换、`check_health`） | 经 transport |

## 快速用法（CLI 集成）

扫 码：`LoginService::begin_qr()` → 展示 `flow.qrcode_url()` → 每 2s
`poll_qr(&flow, now)`（成功自动加密落盘；`Expired` 重新 begin）。
粘贴：`LoginService::paste_cookie(input, now)`（三种形态；nav 通过才保存）。
启动：`LoginService::restore(now)`（读 vault → 装 jar → nav 校验）。
dm_img：`session::dm_params_random().query_pairs()` 直接拼进 playurl 参数。

## 凭证存储与安全边界

- **默认 keyring**：Windows 凭据管理器/DPAPI、macOS Keychain、Linux Secret Service。
  系统库不可用（无桌面会话/受限沙箱等）时 `CredentialStore::open_default()` 自动
  降级为本地加密文件，`backend()` 可观测实际选择。
- **降级文件**：`credentials.enc`（魔数 `BLDD1` + 12B 随机 nonce +
  ChaCha20-Poly1305 密文）与 `vault.key`（32B OS 熵，unix 0600）同目录。
  **边界：只防明文被顺手读到/随备份泄露，不防同机恶意进程**——这是无系统密钥库
  环境下可用性优先的折中，生产环境应使用 keyring。
- 两种后端都**原子写**（临时文件 + rename，复用 store::write_atomic）。
- 损坏语义：魔数不符/AEAD tag 失败/密钥缺失 → Fatal 并提示重登，绝不静默当空凭证。

## M2 cookie 刷新四步 + nav 心跳

- **入口**：`RefreshService::with_system_clock(http, store)`（或 `new` 注入时钟）。
  `refresh_once(&bundle, false)` 按 cookie/info 判定；`refresh_forced` 忽略
  refresh=false 强制走完四步；`refresh_stored()` 直接刷新 vault 里的凭证；
  `check_health()` 走 nav 心跳（isLogin/uname）并同步 `RefreshState`。
- **四步**：cookie/info(csrf) → correspondPath=lowercase_hex(RSA-OAEP-SHA256(
  `refresh_{ts_ms}`)) → correspond/1/{path} 提 div#1-name 的 refresh_csrf →
  cookie/refresh(csrf, refresh_csrf, source=main_web, refresh_token) →
  confirm/refresh(新 bili_jct, 旧 token)。correspond 404/解析失败改用本地时钟重算一次。
- **一致性**：单飞异步锁串行化；新凭证先原子落盘（临时文件+rename / keyring 原子
  替换，失败时旧文件原样）再 confirm；confirm 失败只降级 `Degraded` 不丢新凭证；
  旧凭证留在内存回滚槽（`last_backup` / `rollback_to_backup`，B3a 旧 SESSDATA 不立即失效）。
- **失败映射**：-101/-111 → 需重登；86095 → 可能被浏览器轮换 token → 提示重登；
  网络错误/风控/未知码 → 可重试（旧凭证保留）。`PendingRefresher` 仅为旧占位保留。
- 协议纯函数（`parse_cookie_info` / `cookie_refresh_form` / `parse_refresh_response` /
  `classify_refresh_failure` / `correspond_path_with_key` 等）全部离线可测。

## 测试与许可证

- `cargo test -p session`：144 个单元测试，全部离线（HTTP 用脚本桩，**不发真实
  B站请求**），覆盖三形态 Cookie、6 键收割、二维码状态表、dm_img 范围/分布/确定性、
  凭证序列化/加密/篡改检测/原子写、登录编排全路径，以及 M2 刷新四步（RSA-OAEP
  往返、表单、错误映射、404 重试、confirm 失败降级、单飞并发、nav 心跳）。
- stanzhai-bilidown（GPL-3.0）只借设计不抄代码；yt-dlp（Unlicense）dm_img 思路
  借鉴后自研实现。本 crate 为 bilidd 自研。
