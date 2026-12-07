# windows/ — bilidd NSIS 安装器资产

- `installer.nsi`：Tauri NSIS 自定义模板（`tauri.conf.json > bundle.windows.nsis.template` 引用）。
  改编自上游 tauri-cli v2.13.0 模板（MIT/Apache-2.0），保留 bundler 必需的全部 handlebars 占位符；
  差异点见文件头与正文的 "bilidd:" 注释。
- `notices/`：第三方许可声明（另一任务维护，本模板任务不改）。

## 产品决策（已定）

- 仅 NSIS 安装包，不做便携 zip。
- ffmpeg 永远自带：无设置项/显示项，随安装包释放到安装目录 `bundle/`。
- per-user 安装：默认 `%LOCALAPPDATA%\Programs\bilidd`，免 UAC，允许改路径。
- 用户数据（登录信息/任务库）默认存安装目录 `data/` 子目录。
- 安装末 finish 页两个复选框（均默认勾选）：创建桌面快捷方式 / 启动 bilidd。
- 卸载默认保留用户数据：卸载确认页「保留用户数据（登录信息/任务库）」默认勾选；
  取消勾选才删 `data/`（静默卸载用 `/DELETEAPPDATA` 表示删数据）。程序文件与 `bundle/` 必删，
  桌面/开始菜单快捷方式由卸载器删除。

## ffmpeg payload 约定（重要）

- 源：`bilidd/vendor/ffmpeg-static/ffmpeg.exe`（静态 LGPL 构建，`scripts/fetch-ffmpeg.mjs` 生成，已 gitignore）。
- 映射：`tauri.conf.json > bundle.resources`：
  `"../../vendor/ffmpeg-static/ffmpeg.exe": "bundle/ffmpeg.exe"`。
  resources 路径相对 tauri.conf.json 所在目录（`crates/gui/`），`../../vendor/` 即 `bilidd/vendor/`。
- **tauri-build 在 `cargo build` 时就会复制 resources**：文件不存在直接报 `ResourcePathNotFound` 编译失败。
  因此：
  1. 构建前先跑 `node scripts/fetch-ffmpeg.mjs` 生成 payload；
  2. 清理 `target/` 后、或重新 fetch ffmpeg（payload 更新）后，必须重新 `cargo build` / `pnpm tauri build`，
     否则安装目录里复制到的还是旧 payload（或直接构建失败）。
- release 全量构建由 lead 执行；本任务门禁只跑
  `cargo --config 'http.proxy=""' build -p gui --features custom-protocol`。

## 升级 Tauri CLI 时

模板与 CLI 版本的 bundler 数据/内嵌 include 文件强耦合。升级时：
1. 取对应 `tauri-cli-vX.Y.Z` tag 的上游 `crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi`；
2. 与本模板 diff，只合并上游变更，保留 "bilidd:" 差异点；
3. 用 makensis 编译渲染产物验证（bundler 自带的模板测试即此做法）。
