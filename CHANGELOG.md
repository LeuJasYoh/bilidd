# 更新日志

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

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
