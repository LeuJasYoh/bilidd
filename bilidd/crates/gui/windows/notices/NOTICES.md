# 第三方组件与许可声明

本目录文件随安装包分发。

## ffmpeg

- 随包文件：安装目录 `bundle\ffmpeg.exe`（win64 静态单文件）。
- 来源：[BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds) 的 **lgpl** 变体（win64 静态构建）。
- 许可：GNU Lesser General Public License 2.1 或（按 FFmpeg 构建配置）更新版本。全文见同目录 [ffmpeg-LGPL.txt](ffmpeg-LGPL.txt)。
- 源码获取（LGPL 要求，随包声明）：
  - 构建脚本：BtbN/FFmpeg-Builds（现已转移至 FFmpeg-Builds/FFmpeg-Builds），构建标签 autobuild-2026-12-03-12-48：<https://github.com/BtbN/FFmpeg-Builds>。
  - 所用源码：FFmpeg 上游 n8.1.4（release/8.1 分支）：<https://github.com/FFmpeg/FFmpeg>、<https://ffmpeg.org/download.html>。
  - 本打包的确切资产（ffmpeg-n8.1.4-win64-lgpl-8.1.zip）、URL 与 sha256：`bilidd/scripts/fetch-ffmpeg.mjs`。
  - 你可按 LGPL 条款获取源码、自行重编译并替换 `ffmpeg.exe`；本文件不附带任何担保。

## 运行时与前端（致谢）

| 组件 | 许可 | 用途 |
| --- | --- | --- |
| Tauri（tauri、tauri-build、@tauri-apps/*） | MIT OR Apache-2.0 | 桌面运行时 / 构建 |
| Vue | MIT | 前端框架 |
| Naive UI | MIT | 组件库 |
| Vite | MIT | 前端构建 |
| tokio | MIT | 异步运行时 |
| serde / serde_json | MIT OR Apache-2.0 | 序列化 |
| reqwest | MIT OR Apache-2.0 | HTTP 客户端 |
| rusqlite（内置 SQLite） | MIT（SQLite 公有领域） | 任务库 |
| qrcode | MIT OR Apache-2.0 | 二维码渲染 |
| keyring | MIT OR Apache-2.0 | 系统凭证库 |
| image | MIT OR Apache-2.0 | 图像处理 |

许可以各项目仓库 LICENSE 文件为准；完整依赖清单见 `bilidd/Cargo.lock` 与 `bilidd/crates/gui/frontend/pnpm-lock.yaml`。各组件版权归其作者。

## 字体与图标

- 字体：界面使用操作系统自带字体，不随包分发字体文件。
- 图标：哔哩哔哩 PC 网站 favicon（蓝色小电视）抓取存档后重绘全尺寸；图形与「哔哩哔哩」名称商标权归哔哩哔哩所有，本项目为非官方工具，仅作标识使用。详见 `bilidd/crates/gui/icons/SOURCE.md`。
