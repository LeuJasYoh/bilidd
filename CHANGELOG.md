# 更新日志

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

## [0.2.0] - 2026-12-10

### 修复

- **跨画质续传防损坏与重试保偏好**：`Driver::re_resolve` 与 CLI/GUI 任务重试均按 `TaskIdentity` 还原原分 P `cid` 及画质/编码/音质偏好；若因换画质重下或会员过期降档导致流规格变化，自动清空失配角色的 `chunk_offsets` 与临时文件，避免不同编码流拼接损坏。
- **已完成路径与封面持久化**：`StoredTask` 向后兼容持久化 `output_path`、`cover`、`final_stem`、`pubdate`，GUI 重启后「打开文件」与封面图不再丢失。
- **清理未完成任务同步回收临时文件**：删除进行中/暂停/失败任务记录时，自动清理对应 `video_/audio_/output_/remux_` 残留临时文件（绝不误删已完成成品）。
- **单视频 `{date}` 模板补齐**：解析层透传投稿 `pubdate` 与番剧 `pub_time`，单视频预览与下载不再渲染为空。

### 新增

- **多 P 投稿 & 整季番剧（`ss`/`md`）批量展开**：支持将多 P 视频与整季番剧展开为批量清单，GUI 下载页支持一键展开全部分 P 逐条勾选下载，同时补全前端列表链接识别（含 UP 主空间、稍后再看、裸 `fav`/`ml`/`ss`/`md`）。
- **试看片段（`is_preview`）识别与保护**：解析 `is_preview` 标志及番剧试看时长特征；GUI 预览页醒目提示并默认阻止静默当成完整版下载，CLI 新增 `--allow-preview`、GUI 提供「仍下试看」显式开关。
- **仅音频下载 & 无音轨视频兼容**：打通 `audio_only` 模式（CLI `--audio-only` / GUI「仅音频」开关），支持 Hi-Res FLAC 直出 `.flac` 与常规音频 `.m4a` remux；无音轨投稿支持纯视频直出封装，不再直接报错。
- **动态可用画质与预览缓存复用**：前端按当前视频实际 `dash` 流动态禁用不可用画质/编码/音质选项；未改偏好直接下载时复用未过期的预览解析结果，减少重复 API 请求。
- **逐任务独立控制**：`DownloadControl` 升级为父子层级句柄，GUI 任务页单任务暂停/恢复/取消不再误伤其它并发任务。
- **限速热生效 & 桌面端打磨**：设置页修改 `limit_rate` 即时生效无需重启；Windows 单实例二次启动自动唤醒并前置已有主窗口；有活跃下载任务时关闭窗口弹出暂停确认。

### 工程

- 清理全工作区历史 Clippy 告警，CI 启用 `cargo clippy --workspace --all-targets -- -D warnings` 严格门禁（1098 项离线单测全绿）。

## [0.1.0] - 2026-12-07

首个版本。

### 新增

内核（M0–M3）：

- 解析：投稿（BV/av）、番剧（ep/ss/md）、b23 短链；会员感知选流（4K/HDR/1080P+、Hi-Res、杜比），DRM 内容拒绝。
- 下载：4MiB 分块 Range 下载，崩溃安全断点续传；块级/任务级退避；低速或 403 自动重新取流。
- 合并：ffmpeg -c copy 无损合并，杜比直通，mp4/mkv 按编码自动选择，重名自动 (n)。
- 任务库：SQLite WAL，进度快照，崩溃恢复。
- CDN 与风控：PCDN/mcdn 过滤、镜像改写候选、HEAD→Range 探测回退；API 令牌桶限速与熔断。

CLI：

- 登录：扫码、Cookie 粘贴、凭证包导入、强制刷新。
- 命令：get / list-resolve / tasks / config；多 URL 与输入文件批量；--json 结构化输出。
- 全局参数：--limit-rate 限速、--proxy 三模式代理；Ctrl+C 优雅暂停，重跑续传。

批量（M3）：

- 六类列表链接识别：收藏夹、合集、系列、UP 主空间、稍后再看、播放列表。
- 先预览再确认；默认并发 2（上限 3）；跳过已完成；命名模板；目录分层。

GUI v1：

- Tauri 2 + Vue 3 + Naive UI：解析预览、任务队列、登录、设置；浅色/深色主题；无边框窗口。

发行：

- ffmpeg 永远自带：LGPL 静态 win64 构建随安装包释放到安装目录 bundle\，无设置项、无状态显示。
- 图标：小电视非官方标识，全尺寸 PNG/ICO/ICNS（商标归哔哩哔哩所有）。
- 安装程序：NSIS per-user 安装包（简体中文）；用户数据存安装目录 data\；完成页「创建桌面快捷方式」「启动 bilidd」复选框；卸载默认保留 data\。
- 随包许可证：ffmpeg LGPL-2.1 全文与第三方致谢（bilidd/crates/gui/windows/notices/）。
