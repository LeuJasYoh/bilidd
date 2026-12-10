# bilidd v0.2.0

功能完善与健壮性升级版。自研 B站下载器：Rust 内核 + Tauri 2 / Vue 3 GUI。个人学习用，非商业、非官方。

## 主要更新

### 数据一致性与持久化修复

- **跨画质续传防损坏 & 重试保偏好**：`ReResolve` 与任务重试（CLI/GUI）均按任务身份还原原分 P `cid` 及画质/编码/音质偏好；若换画质重下或会员过期降档导致流规格变化，自动清空失配角色的 `chunk_offsets` 与临时文件，彻底避免不同编码流拼接损坏。
- **已完成路径与封面落库**：交付路径 `output_path`、封面图与命名主干持久化至 SQLite，重启软件后「打开文件」与封面均正常保留。
- **清理任务同步回收磁盘空间**：删除进行中/暂停/失败任务记录时，自动清理残余临时文件（`video_/audio_/output_/remux_`），绝不误删已完成成品。
- **单视频 `{date}` 命名补齐**：透传投稿 `pubdate` 与番剧 `pub_time`。

### B站高频场景补全

- **多 P 投稿 & 整季番剧（`ss`/`md`）批量展开**：支持整季番剧与多 P 视频展开为批量清单；GUI 多 P 预览卡支持一键展开全部分 P 逐条勾选；补全前端列表链接识别（含 UP 主空间、稍后再看、裸 `fav`/`ml`/`ss`/`md`）。
- **试看片段（`is_preview`）识别与拦截**：解析 `is_preview` 及番剧试看时长特征，默认拦截以免误当完整版；CLI 提供 `--allow-preview`，GUI 提供「仍下试看」显式开关。
- **仅音频下载 & 无音轨视频兼容**：支持仅下载音频轨（CLI `--audio-only` / GUI「仅音频」开关，Hi-Res 直出 `.flac`，常规输出 `.m4a`）；无音轨投稿支持纯视频直出封装。
- **动态可用画质 & 预览缓存复用**：前端按当前视频实际 `dash` 流动态禁用不可用画质/编码/音质选项；未改偏好直接下载时复用未过期预览结果，减少重复请求。

### 任务控制与桌面打磨

- **逐任务独立控制**：`DownloadControl` 升级为父子层级句柄，GUI 任务页单任务暂停/恢复/取消互不干扰。
- **限速免重启热生效**：设置页调整 `limit_rate` 即时作用到运行中令牌桶。
- **单实例唤醒 & 关闭保护**：Windows 重复启动自动唤醒并前置已有窗口；有活跃任务时关闭窗口弹出暂停确认。
- **零告警门禁**：清理全工作区 Clippy 历史告警，CI 启用 `cargo clippy --workspace --all-targets -- -D warnings`。

## 安装

- Windows x64 NSIS 安装包（简体中文，per-user 免管理员权限）；内置静态 LGPL FFmpeg。
- 升级覆盖安装默认保留安装目录 `data\` 下的登录凭证与任务库。

## 校验与验收

- 安装包：`bilidd_0.2.0_x64-setup.exe`（44.90 MiB）
- sha256：`b82f44d50e8e9cdd5cd682876cfb77bd508dbb0d064afac42dec3979d9308b35`
- 离线单测：`cargo test --workspace` **1098 通过 / 0 失败**；`cargo fmt --all --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 0 告警；前端 `vue-tsc + vite build` 0 错误。

## 声明

- 非哔哩哔哩官方产品，与哔哩哔哩无关联；小电视图标商标权归哔哩哔哩所有（仅作非官方标识）。
- 下载内容版权归原作者；仅供个人学习备份自有/已授权内容，遵守 B站服务条款与著作权法。
- 随包 ffmpeg 按 LGPL 分发：许可证全文与源码获取声明见仓库 `bilidd/crates/gui/windows/notices/`。
