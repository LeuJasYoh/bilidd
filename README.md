# bilidd

自研 B 站下载器：Rust 内核 + Tauri 2 / Vue 3 图形界面。个人学习用，非商业。

## 功能

- 单视频：BV / av / b23 短链；会员感知选流（4K、HDR、1080P+、Hi-Res、杜比）
- 番剧：ep / ss / md
- 列表批量：收藏夹、合集、系列、UP 主空间、稍后再看、播放列表（六类），先预览再确认
- 断点续传：分块下载，中断或崩溃后重跑续传
- 登录：扫码 / Cookie
- 主题：浅色 / 深色
- 命名模板：文件名变量（标题、画质等），按 UP 主或列表分层目录
- 限速 / 代理：全局下载限速；直连、跟随系统、手动代理 URL
- 合并：ffmpeg 无损封装（-c copy），mp4 / mkv 按编码自动选择

## 安装（Windows）

- 安装包：NSIS，简体中文，per-user 安装；默认目录 `%LOCALAPPDATA%\Programs\bilidd`，免管理员权限，可改路径
- ffmpeg 永远自带：随安装包释放到安装目录 `bundle\`，无需另装，无设置项
- 用户数据（登录凭证、任务库）默认存安装目录 `data\`
- 安装完成页两个复选框：「创建桌面快捷方式」「启动 bilidd」（均默认勾选）
- 卸载默认保留 `data\`（卸载页「保留用户数据」默认勾选）；程序文件与 `bundle\` 删除

## 构建

前提：Rust stable、Node.js + pnpm、Windows x64。cargo workspace 在 `bilidd/`。

```powershell
cd bilidd

# ffmpeg：pinned 静态构建，下载并校验 sha256
node scripts/fetch-ffmpeg.mjs
# 开发调试：把 ffmpeg 挂到 target/debug/bundle/（junction）
node scripts/dev-bundle.mjs --src vendor\ffmpeg-static

# 前端
cd crates\gui\frontend
pnpm install
pnpm build

# 打包（NSIS 安装包输出在 bilidd/target/release/bundle/）
pnpm tauri build
```

单测：`cargo test`（离线可跑）。

## 免责声明

- bilidd 不是哔哩哔哩官方产品，与哔哩哔哩无关联。
- 小电视图标取自哔哩哔哩网站标识，图形与「哔哩哔哩」名称商标权归哔哩哔哩所有，仅作非官方标识使用（来源见 [bilidd/crates/gui/icons/SOURCE.md](bilidd/crates/gui/icons/SOURCE.md)）。
- 下载内容版权归原作者。本工具仅供个人学习，备份自有或已获授权的内容；使用时遵守哔哩哔哩服务条款与著作权法。
- 随包 ffmpeg 按 LGPL-2.1+ 分发，许可证全文与源码获取声明见 [bilidd/crates/gui/windows/notices/](bilidd/crates/gui/windows/notices/NOTICES.md)。
