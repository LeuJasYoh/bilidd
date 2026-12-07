# crates/gui —— bilidd Tauri 2 后端（G1 脚手架）

三层依赖方向：`frontend → IPC → gui → driver/ui-logic`。本 crate 同时是 Tauri 的 `src-tauri`：

```
crates/gui/
  tauri.conf.json      # app 元数据唯一源（productName/version/identifier/window/security）
  capabilities/        # Tauri 2 权限（default.json，自动启用）
  build.rs             # tauri_build::build()
  src/main.rs          # 可执行入口（薄壳）
  src/lib.rs           # Builder / 命令注册 / --data-dir 隔离骨架
  resources/           # theme.json + motion.json（设计令牌单一源，D5）
  icons/               # 应用图标（tauri icon 生成；app-icon.png 为源图）
  frontend/            # Vite 7 + Vue 3 + TS + Naive UI
```

## 常用命令

前端依赖在前端目录（pnpm）：

```bash
cd crates/gui/frontend
pnpm install
pnpm dev            # 仅 Vite dev server（浏览器预览，无 Tauri IPC）
pnpm build          # vue-tsc 类型检查 + vite build → frontend/dist
pnpm tauri dev      # 完整 Tauri 开发（编译 Rust + 起 Vite + 开窗口）
pnpm tauri info     # 环境/配置自检
```

> Tauri CLI 只在「含 tauri.conf.json 的目录」发现应用，因此 `pnpm tauri ...`
> 经 `scripts/tauri.mjs` 切到 `crates/gui` 再执行 CLI。

## 设计令牌管線（D5）

```bash
node scripts/gen-theme.mjs          # resources/{theme,motion}.json → frontend/src/styles/tokens.{css,ts}
node scripts/gen-theme.mjs --check  # CI：产物与源不一致则非零退出
```

前端只用 CSS 变量；`tokens.ts` 仅供类型/常量读取。浅/深两套颜色键集合由生成脚本校验一致。

## 测试隔离（D3/R10）

identifier 编译期固定（`com.bilidd.gui`），隔离靠启动参数覆盖数据根：

```
gui.exe --data-dir D:\tmp\bilidd-test
# 或环境变量
set BILIDD_DATA_DIR=D:\tmp\bilidd-test
```

优先级：`--data-dir` > `BILIDD_DATA_DIR` > 默认 exe 旁 `data/`（安装目录旁；exe 不可定位时回退 `%LOCALAPPDATA%\bilidd`）。

## G1 边界

- 已有：空窗口可跑、自绘标题栏（decorations:false，拖动区/caption 按钮占位）、`ping` 命令、数据根解析。
- 待 G3：driver 门面命令、事件桥接、test bridge/夹具泵、单实例锁禁用等。
- 待 G4：四屏界面、路由/状态、Naive UI themeOverrides 注入令牌、locales。
