# bilidd —— 自研B站下载器（Rust 内核）

> 工作区 D:\Projects\BiliDDown\bilidd。B站视频/番剧下载工具，Rust 内核纯库 + CLI 薄壳。
> 当前状态：**M0 调研 / M1 垂直切片 / M2 健壮性均已完成并验收**，M3 批量能力暂停。

## 功能（当前可用）

- 登录：扫码（终端二维码）、Cookie 粘贴、凭证包导入（import）、强制刷新四步 + nav 心跳。
- 解析：投稿（BV/av）、番剧（ep/ss/md）、b23 短链；会员感知选流（4K/HDR/1080P+、Hi-Res FLAC、杜比节点空则跳过、DRM 守卫拒绝）。
- 下载：4MiB 分块 Range 下载，崩溃安全断点续传（1MiB 刷盘后才记进度），令牌桶限速，块级/任务级两级退避，低速/403 触发重新取流（ReResolve 闭环）。
- 限速与代理：`--limit-rate` 全局令牌桶限速（任务内所有下载块共享一个速率上限，仅限下载流量、不影响 API），`--proxy` 三模式（直连并忽略环境代理 / 跟随系统与环境 / http(s)/socks 手动 URL）。
- 合并：ffmpeg -c copy 无损合并，杜比 -strict unofficial，双管道排干 + 300s 看门狗，容器按编码自动选 mp4/mkv，重名自动 (n)。
- 任务库：SQLite WAL 单写线程 + 进度快照 latest-wins + hash_id 查重 + 崩溃恢复。
- CDN：PCDN/mcdn 过滤（全滤空回退原始链接）、CN 镜像改写候选层、HEAD→Range 探测回退、host 健康冷却。
- 风控：API 令牌桶 + 四信号熔断（HTTP 412 / -352/-412/-403 / data.v_voucher / gaia 头）。
- P1 补全：`<data-dir>/config.json` 默认配置（`config show/set/path`，损坏自动备份自愈）、`--vault`/`--ffmpeg`/`--on-conflict` 开关、`--json`/`--quiet` 与非 TTY 行式进度、Ctrl+C 优雅暂停（重跑续传）、`get` 多 URL 与 `--input` 文件批量。

## 构建与使用

```powershell
cd bilidd
cargo build --release

# 扫码登录（终端渲染二维码）
cargo run -p cli -- --data-dir .\data login
# 粘贴 Cookie 登录
cargo run -p cli -- --data-dir .\data cookie "SESSDATA=...; bili_jct=..."
# 凭证包导入 / 强制刷新 / 心跳
cargo run -p cli -- --data-dir .\data import creds.json
cargo run -p cli -- --data-dir .\data refresh
# 下载（默认最高可用画质；4K/Hi-Res 示例）
cargo run -p cli -- --data-dir .\data get BV1gM4y1i7zj -o .\dl --qn 120 --codec av1 --audio hires
# 番剧
cargo run -p cli -- --data-dir .\data get ep1113720 -o .\dl --qn 80 --codec hevc
# 代理 + 限速（全局参数，可写在子命令前后，可同时用）
cargo run -p cli -- --data-dir .\data --proxy http://127.0.0.1:7890 --limit-rate 2M get BV1gM4y1i7zj -o .\dl
# 任务列表
cargo run -p cli -- --data-dir .\data list
# 默认配置（写入 <data-dir>/config.json；优先级：命令行 > 文件 > 默认）
cargo run -p cli -- --data-dir .\data config set limit_rate=2M
cargo run -p cli -- --data-dir .\data config show
# JSON 输出（脚本化）
cargo run -p cli -- --data-dir .\data --json list
# 凭证存储后端 / 自定义 ffmpeg / 重名策略
cargo run -p cli -- --data-dir .\data --vault keyring --ffmpeg c:\ffmpeg\bin\ffmpeg.exe --on-conflict rename get BV1gM4y1i7zj -o .\dl
# 多链接一次调用（串行、失败隔离、汇总）
cargo run -p cli -- --data-dir .\data get BV1gM4y1i7zj ep1113720 -o .\dl
# 输入文件
cargo run -p cli -- --data-dir .\data get --input urls.txt -o .\dl
```

`--codec`：auto（AV1>HEVC>AVC）/avc/hevc/av1；`--audio`：auto/hires/dolby/highest；`--qn`：80/116/120 等。

`--proxy`：none/direct/off（默认，直连并忽略环境代理）、system/env/auto（跟随系统与环境变量）、或完整 URL（http/https/socks4/socks4a/socks5/socks5h，用户信息/端口可选）；非法值由 clap 拒绝（退出码 2）。`--limit-rate`：字节/秒，后缀 K/KB/KiB、M/MB/MiB、G/GB/GiB 按 1024 进位，可加 `/s`，允许小数（如 1.5MiB）；0/off/none/unlimited = 不限（其它显式数值最小 1 B/s）；仅限下载流量，不限制 API（API 另有 1 req/s 令牌桶）。两者均为全局参数，可写在子命令前后、可同时使用；显式指定时 get/login/refresh 会在启动阶段回显生效设置（如 `代理: http://127.0.0.1:7890`、`限速: 2.0 MiB/s`）。

`--vault`：file/keyring，凭证包存储后端；`--ffmpeg`：自定义 ffmpeg 路径（启动即校验存在）；`--on-conflict`：rename/overwrite，重名处理策略。`--json`：get/list 结构化输出——单链接成功 `{url,title,task_id,path,status}`、失败 `{error:{kind,code,message}}`，多链接为逐项数组；`--quiet`：静默模式。非 TTY 环境输出行式进度（stderr，每 5 秒或每 10% 一行）。退出码约定：0 成功/优雅暂停、1 运行错误、2 参数错误。Ctrl+C 语义：第一次触发优雅暂停（pause → 落库 → 打印任务 id 与“重跑同命令可续传”提示，退出 0），再按一次强制退出（130）。

## 架构：10 个 crate，内核纯库 + CLI 薄壳

```
protocol   纯函数协议核心：WBI 签名 / buvid_fp / bili_ticket / qn表 / 信封（零 IO）
contract   内核契约：错误三分类(RetryBlock/ReResolve/Fatal) / TaskIdentity / FileSpec /
           ProgressSnapshot(seq) / ProgressSink / RequestSigner
net        共享 HTTP 客户端(rustls+gzip) + cookie jar + WBI 签名钩子 + 重试分类
           + CDN 候选/探测/健康 + API 令牌桶 + 四信号熔断
store      SQLite(WAL) 单写线程 + 进度快照 latest-wins + config 原子写 + 查重 + 崩溃恢复
mux        ffmpeg 定位/argv/双管道/看门狗/合并/remux/错误映射/rename 锁
session    扫码/Cookie/导入登录 + 凭证加密存储(keyring 或 ChaCha20 文件) + 刷新四步 + 心跳
resolver   链接分类 + 三变体信封剥壳 + 投稿/番剧双通道取流 + 会员感知选流 → 任务身份
engine     分块下载（D8 五不变量）+ offset 表 + 令牌桶 + 动态块 + 低速检测 + 恢复硬化
driver     内核门面：login→resolve→download→merge→store 编排 + ReResolve 闭环 + 自动刷新
cli        clap 命令 + indicatif 进度（薄壳，只调 driver）
```

依赖方向：cli → driver → {session,resolver,engine,mux,store,net} → contract → protocol。

## 设计要点

- **D1 任务存身份不存 URL**：CDN URL 120 分钟过期，任务只存 bvid/cid/画质/编码，下载时才取新鲜 URL。
- **D8 五条崩溃安全不变量**：flush 后才 commit offset / 读取 clamp / 文件消失清零 / 非 206 整轮丢弃 / generation token。
- **错误三分类**：403/过期 → ReResolve（重新取流），5xx/传输 → RetryBlock，404/DRM → Fatal；绝不原地重试死链接。
- **登录态刷新**：四步（cookie/info → RSA-OAEP correspondPath → div#1-name → cookie/refresh → confirm），单飞锁 + 原子轮换 + 回滚槽。

## 测试与质量

- 全工作区 **797 个测试**（`cargo test --workspace` 33 个 test result 段落，含本机 ffmpeg 集成、本地 TCP mock、注入时钟），`cargo fmt --all --check` 通过。
- 单测全部离线；真实网络只出现在受控实测（见 design/M1/M2 与 CLI-收尾验收报告）。
- CI：`.github/workflows/ci.yml`（Windows runner：fmt+test 门禁、clippy 信息性、choco ffmpeg）；仓库尚无远端，推送后 CI 才生效。

## 许可证与来源声明

- 本项目为**自研实现**。协议知识来自公开的 bilibili-API-collect 文档镜像与真实协议实测。
- 设计参考 stanzhai/bilidown（GPL-3.0）：只借设计思想与公开测试向量事实数据，**不复制其源码**。
- yt-dlp 为 Unlicense 公有领域，dm_img 空壳思路、容器规则等借鉴点已在代码注释标注。
- 下载内容仅限个人合法权限范围内的非商业使用；不绕过 DRM/付费墙。