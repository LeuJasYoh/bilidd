# modern-web-guidance 考察（bilidd Tauri 2 前端规范来源）

> 考察对象：`skills/modern-web-guidance/` —— `SKILL.md`（83 行工作流）+ `guides/` 17 类 **214 篇 / 约 3.0 万行** Markdown；检索工具 `modern-web-guidance@latest`，技能版本 `2026_11_26-0b45137d`。
> 方式：读 SKILL.md；**实际跑通** npx search/retrieve（见 §1）；静态读关键 guides 篇目。全程只读，未改参考项目任何文件，只写本报告。
> 性质：这是工作区自带的 Web 规范语料（非第三方开源项目），无许可证问题；但指南默认面向公网浏览器（Chrome/Safari/Firefox baseline + 强制 fallback），bilidd 只跑 **Tauri 2 = Windows WebView2（Chromium，本机 pv=158）**，需要按单运行时裁剪。

## 0. 结论（给 lead / G4 的 10 条）

1. **工作流是硬的**：前端动工前按组件跑 `npx search "<2-5 词英文动作 query>"` → `retrieve "<id>"`；id 就是本地 `guides/<分类>/<slug>.md` 的 slug（实测 `sortable-table` ↔ `guides/ui-behaviors/sortable-table.md`）。检索语料比模型权重新，指南里的旧模式是明确的 DON'T。
2. **主屏导航不要用 tabs**：`guides/ui-components/tabs.md` 开头明文 "DO NOT use this or the WAI-ARIA tabs pattern for page navigation"。四屏（登录/下载/任务/设置）用 `<nav aria-label="主导航">` + `<a aria-current="page">`（`navbar.md:193`），tabs 只留给"同页面板"（例如设置页内分区若真要切换）。
3. **对话框一律原生 `<dialog>` + `showModal()`**：不写 `role="dialog"`/aria-modal/焦点陷阱/手动 Esc（`dialog.md` 明令）；确认类用 `<form method="dialog">`、`autofocus` 放"取消"、`closedby` 按危险程度选值。这条直接替换掉手写遮罩 + focus trap 的常见做法。
4. **进度用原生 `<progress>`**：批量总进度一条 + 行内进度各一条；完成/失败用**单独一个** `role="status"`（polite）播报并 debounce，**绝不把 `aria-live` 放表格/列表上**（`progress.md`、`accessibility.md:494-526`）。
5. **任务表排序**：`<th><button>` + `aria-sort` 单列；排序 = **移动已有 `<tr>`（`moveBefore`）**，禁止 `innerHTML` 重建；排序期间数值刷新只改单元格文本、不重排——与 Argus 的"排序期间行位置不动、数值继续刷新"（GUI设计.md §4）完全一致，`sortable-table.md`/`dynamic-sort.md` 都写死了这条。
6. **表单**：链接输入框 Enter 解析必须做 **IME 安全判断**（`event.isComposing || event.keyCode === 229`，并 `preventDefault`），否则中文输入法回车选词会误触发解析（`ime-safe-enter-submit.md`）；校验用 `:user-invalid` 延迟到"交互结束/提交"，错误文案 `aria-describedby` 且只在无效时挂（`validate-input-after-interaction.md`、`select-menu-interaction.md`）。
7. **深色模式走 modern 流程**：`<meta name="color-scheme">` + `:root{color-scheme:light dark}` + `light-dark()` 令牌；三态（跟随/浅/深）放**设置页**而不是常驻顶栏（`dark-mode-toggle.md` 明确建议）。持久化在 Rust prefs，但**防 FOUC 必须在首帧前同步拿到值** → 用 Tauri 窗口 `initialization_script` 把 prefs 注入 `<meta>`，不要依赖异步 invoke。
8. **二维码不在语料里**（实测 search "qr code" 无相关命中，SKILL.md 允许"proceed without"）：建议后端出 PNG data URL（前端薄、少依赖、CSP 简单），`<img alt="B 站登录二维码">` + 文字操作指引 + **Cookie 粘贴等价路径**（WCAG 1.1.1）；二维码卡片用 `component-specific-light-dark-theme` 强制浅色（深色主题下也别用暗底，影响扫码成功率）。
9. **toast 用 `popover="manual"`** + 统一容器 `role="region" aria-label="通知"`；失败常驻、完成可定时消失、焦点进入暂停计时、模态开着不弹（`persistent-toast-notifications.md`）；`ariaNotify()` 可用则用，否则 polite live 区兜底。
10. **浏览器支持策略要写进 AGENTS.md**：只维护 WebView2/Chromium 一条路径，可免掉 Safari/Firefox fallback（`closedby`/`focusgroup`/`base-select`/`ariaNotify`/Sanitizer/Scroll-driven/View transitions 这些 Newly Available 直接上），但 **Windows 高对比度 `forced-colors` 必须支持**（桌面应用刚需，`color.md`）；实现前逐项 feature-detect。

## 1. 技能结构与 npx 工作流（实测记录）

### 1.1 结构

- `SKILL.md`：定义三步主流程 Search → Retrieve → Verify，以及 query 写法、npx/pnpx 纪律、浏览器支持/fallback 判定原则、`legacy-scan`（只用于"整体现代化存量代码"，本项目**不要**用）。
- `guides/`：accessibility 4、built-in-ai 5、css 18、forms 19、html 8、js 6、performance 29、privacy 1、pwa 2、security 17、ui-atoms 13、ui-behaviors 40、ui-components 23、user-experience 3、visual-design 22、wasm 1、webmcp 3（合计 214 篇，30037 行）。
- 每篇是"可执行指南"：Overview / 分场景 Rule / MANDATORY-DO-DON'T / 代码示例 / Fallback strategies（含 Baseline 与具体浏览器版本）。同一篇里 Rule 1/2/3 常按"是否打断用户"分派，选错 rule 就选错组件。

### 1.2 命令（Windows 实测可用）

node 在 `D:\DevelopSoftware\nodejs`（npx.cmd），或技能文档建议的 bundled node `C:\Users\23500\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\node\bin\node.exe`。SKILL.md 要求 Windows 用 **npx.cmd**，并 pin `--skill-version`：

```sh
npx.cmd -y modern-web-guidance@latest search "confirm dialog" --skill-version 2026_11_26-0b45137d
# → JSON 数组：[{"id":"dialog","description":"..."},{"id":"light-dismiss-a-dialog",...},...]
#   description 判断命中；弱/空结果先换具体 UI 名词重搜一次，再 list（不要拿无关篇硬凑）

npx.cmd -y modern-web-guidance@latest retrieve "dialog,light-dismiss-a-dialog"
# → 若输出 > 9.5KB，不打印内容而是落盘并提示：
#   Output (13.0 KB, 241 lines) saved to %TEMP%\mwg-guide-*.md
#   此时用读文件工具读该路径（不要 cat/head）
```

- 实测：`search` 返回约 10 条候选；`retrieve "dialog"` 退出码 0、落盘 13.0 KB / 241 行（对应本地 `guides/ui-components/dialog.md`）。
- 离线兜底：`npx --offline ...`；或**直接读本地 `guides/`**——id 与文件 slug 一一对应，语料完整（214 篇），不联网也能拿到同一份指南。
- 版本 pin 的意义：指南按 `2026_11_26` 语料校准（Baseline 标注到 2026-11），不 pin 时同一 PR 前后可能拿到不同建议；建议 G4 把版本写进脚本/README。

## 2. G4 前端执行规范（每条前端任务的前置动作）

1. **开工前**：按 §6 清单跑该屏的 query → retrieve 命中 id；再按需补 discipline 篇（`html`/`css`/`js`/`forms`/`accessibility`/`performance`）。多 id 逗号一次取。
2. **实现时**：照指南里的 MANDATORY/DO/DON'T 写，不要凭模型记忆写旧模式。本项目最容易踩的旧模式：`role="dialog"` + 手写 focus trap；`innerHTML` 重建表格/列表；`aria-live` 放任务表；自绘 select；自绘 checkbox；`outline: none` 无替代；用颜色单独表示状态。
3. **收尾自检**：对照 retrieve 出的清单核验；提交说明写一句 "遵循 Modern Web Guidance 的 <guide>"（SKILL.md Step 3 要求 attribution）。
4. **运行时 feature-detect**（本机 WebView2 pv=158，语料 2026-11 前"Newly Available"多半已可用，但代码里仍要判断）：`'showModal' in HTMLDialogElement.prototype`、`'closedBy' in HTMLDialogElement.prototype`、`Object.hasOwn(HTMLElement.prototype,'popover')`、`CSS.supports('anchor-name: --x')`、`'setHTML' in Element.prototype`、`'startViewTransition' in document`。
5. **不要写**公网浏览器兼容代码：Safari polyfill、Firefox `::-moz-progress-bar` 分支、双前缀兜底——WebView2 只需 Chromium 分支（`::-webkit-progress-value` 例外，需要保留）。这条要在 AGENTS.md 里声明。

## 3. 与 bilidd 相关的指南清单（按分类，路径均在 `skills/modern-web-guidance/guides/`）

| 分类 | 必用篇目（id=文件名去 .md） | 用途 |
|---|---|---|
| ui-components | dialog / tabs / navbar / progress / progress-ring / spinner / persistent-toast-notifications / dark-mode-toggle / checkbox / switch / menu / context-menu / toolbar | 对话框、导航、进度、toast、主题控件、表格多选、行操作菜单、图标工具条 |
| ui-behaviors | light-dismiss-a-dialog / declarative-dialog-popover-control / platform-controls-dismiss-dialog / prevent-page-scroll-under-modal-dialog / animate-to-from-top-layer / same-document-transitions / dynamic-sort / sortable-table / motion / custom-button-actions | 模态关闭策略、声明式开关、top-layer 动画、页面切换、重排、动效 |
| ui-atoms | responsive-table / single-line-overflow / icons / viewport-aware-dropdowns / state-aware-sticky-headers | 任务表窄宽/粘头、标题与路径截断、图标、靠边下拉 |
| forms | forms / ime-safe-enter-submit / validate-input-after-interaction / select-menu-interaction / branded-select-styling / required-field-feedback | 表单结构、IME、校验时机、画质选择器、必填反馈 |
| accessibility | accessibility / accessible-error-announcement / accessible-generated-content / respect-os-text-scale | 语义/焦点/live region、错误播报、CSS content 纪律、字号缩放 |
| visual-design | dark-mode / color / contrast-color / customize-scrollbar-color-and-thickness / adapt-scrollbar-to-contrast-preferences | 主题、对比度、forced-colors、滚动条 |
| css | css-layout / responsive-design / design-token-reactivity / size-aware-styling | 布局、容器查询、令牌密度 |
| performance | defer-rendering-heavy-content / schedule-tasks-by-priority / break-up-long-tasks / interactions-in-complex-layouts | 长任务表/列表、高频进度、渲染节流 |
| security | sanitize-untrusted-html / trusted-types / validate-origins / security | 标题注入与否、Tauri 外链/导航 |
| html / js | html / js | 语义、`<search>`、`replaceChildren`/`moveBefore`/`structuredClone` |
| user-experience | form-factor-adaptation / content-first-noise-reduction | 窗口宽窄适配、空态与降噪 |

## 4. 各屏组件 → 现代模式 → 指南映射（实现按此选型）

### 4.1 应用骨架 / 导航

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 主框架 | `<header>/<nav>/<main>/<footer>` 地标；每视图一个 `<h1>`；`<html lang="zh-CN">`；视图切换后 focus 到新页 h1（`tabindex="-1"`） | `html.md` §1、`accessibility.md` §1/§5、`same-document-transitions.md`（focus routing） |
| 主导航（登录/下载/任务/设置） | 一个 `<nav aria-label="主导航">` + `<ul><li><a aria-current="page">`；选中态样式挂 `[aria-current="page"]`；窄窗口可收成抽屉（`<dialog>` 或 `popover="manual"` + `aria-expanded`） | `navbar.md:193`、`navigation-drawer.md`；**`tabs.md` 明令禁止用于页面导航** |
| 状态栏 | `<footer>` + 全局**单例** `role="status"`（polite），事件去抖后播报"已暂停/下载完成 3 项" | `accessibility.md:494-526`、`document.querySelector` 单例约定 |
| 键盘/焦点 | `:focus-visible` + `outline: 3px` + `outline-offset`；交互目标 ≥24×24 CSS px；图标按钮必须有 `aria-label` | `accessibility.md:326-349`、`toolbar.md`、`icons.md` |
| 页面切换保留状态 | 切屏只切显隐/不销毁（对应 BiliDesk 176ms→11ms 证据与 bilidd 任务页常驻需求）；可选 View Transition | `same-document-transitions.md`、`scoped-component-transitions.md` |

### 4.2 登录页

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 二维码 | 后端出 PNG data URL → `<img alt="B 站登录二维码，请用手机客户端扫码">`；固定尺寸白底卡片；**深色主题下该区域强制浅色**；过期盖遮罩 + "刷新"按钮 | 语料空白（search "qr code" 无命中）；`component-specific-light-dark-theme.md`（ui-atoms）、`color.md`（非文本对比 ≥3:1） |
| 扫码轮询状态 | 文字状态（等待/已扫待确认/已过期）+ 单例 polite 播报；2s 轮询**只在状态变化时**更新 live 区 | `accessibility.md:494-526` |
| Cookie 粘贴 | `<form>` + `<label for>` + 单行 `<input type="password">` 或 `<textarea>`；`spellcheck="false" autocomplete="off" autocapitalize="none" autocorrect="off"`；错误 `:user-invalid` + `aria-describedby`（错误文案放输入框上方并紧邻） | `forms.md` §2/§3、`validate-input-after-interaction.md`、`accessible-error-announcement.md`；若自定义 Enter 提交 → `ime-safe-enter-submit.md` |
| 凭证导入 / 退出 | 次要按钮 `type="button"`；退出/覆盖凭证走确认 `<dialog>`（`autofocus` 在取消） | `forms.md`、`dialog.md` |

### 4.3 下载页

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 链接输入 + 解析 | `<form>` + `type="url"` + 可见 label/hint（hint 在输入框上方，避免自动完成浮层遮挡）；Enter 自定义提交必须 IME 安全：`if (e.isComposing \|\| e.keyCode === 229) return; form.requestSubmit()` | `ime-safe-enter-submit.md`、`forms.md`、`validate-input-after-interaction.md` |
| 解析中 | 不确定态 `<progress>` 或 spinner；状态文本别进 live 区播"加载中" | `progress.md`、`spinner.md`、`accessibility.md:511` |
| 预览卡 | `<article>` + `<h2>`；封面 `<img alt="">`；标题/文件名单行省略（完整文本留 DOM） | `single-line-overflow.md`、`card.md` |
| 画质/编码/音频选择 | 原生 `<select>`（≥6 选项按 forms 决策矩阵）；要品牌化用 `appearance: base-select` + `::picker(select)`/`::picker-icon`/`option::checkmark`，并显式设宽度；必填 select 用 `required` + `value=""` 占位 + `:user-invalid` | `forms.md` §1 决策矩阵、`branded-select-styling.md`、`select-menu-interaction.md` |
| 分P / 清单预览表 | `<table><caption>` + `th scope`；多选 checkbox（`indeterminate` 全选态）；"支持 x / 不支持 y"用 DOM 文本，不用 CSS `content` | `responsive-table.md`、`checkbox.md`、`accessible-generated-content.md` |
| 批量选项 | `<fieldset><legend>`；并发数 number `min/max` + `inputmode="numeric"`；跳过已完成/分层用原生 checkbox（需要开关样式用 `[switch]`） | `forms.md` §1、`switch.md` |
| 目录选择 | readonly 输入框展示路径 + "选择…"按钮（文件对话框属 Tauri 插件，语料空白）；路径截断 + 可选 hover/focus 展开 | `single-line-overflow.md`、`forms.md` |
| 开始下载 | 主按钮 `type="submit"` + 动作词（"开始下载"）；in-flight 禁用；成功后切任务页（可 View Transition，尊重 reduced-motion） | `forms.md`、`same-document-transitions.md` |

### 4.4 任务页（最重，指南覆盖最全）

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 工具栏/筛选 | 筛选区包 `<search>`；状态筛选用 radio/select；图标按钮 `aria-label`；过滤用 `hidden="until-found"` 保留页内查找 | `forms.md`、`html.md`（`<search>`）、`toolbar.md`、`tabs.md`（until-found 用法） |
| 数据表 | 语义 `<table><caption><thead><tbody><th scope>`；`.table-wrapper` `role="region"` `tabindex="0"` `aria-labelledby` caption；粘性表头；**用 `@container` 而非 `@media`** 做窄宽堆叠/降列 | `responsive-table.md`（整篇）、`accessibility.md`（表格语义） |
| 排序 | `<th scope="col"><button commandfor="tasks" command="--sort" aria-description="Sortable">` + 单列 `aria-sort`；数值列 `data-value` 排序、文本用 `Intl.Collator({numeric:true})`；排序 = `tbody.moveBefore(row, null)` | `sortable-table.md`（MANDATORY 齐全）、`dynamic-sort.md` |
| 行内进度 | `<progress max="100" value="…">` + 右边文本百分比；行高固定防抖动；大量行进度**只视觉呈现**（读屏靠聚合 status，实现后用读屏核验） | `progress.md` |
| 批量聚合进度 | 顶部一条 `<progress>` + "已完成 12/50 · 当前 xxx"；完成/失败经单例 `role="status"` 播报并 debounce；**不要** `aria-live` 放 `<table>` | `progress.md`（Accessibility 段）、`accessibility.md:494-526`、`dynamic-sort.md`（announce once） |
| 多选 / 批量操作 | 行首原生 checkbox（label 内含任务名，避免只有"选择"）；全选三态 `indeterminate`；批量按钮在工具条 | `checkbox.md`、`toolbar.md` |
| 行操作（重试/取消/打开文件/目录） | 行尾 icon 按钮或 `popover` 菜单；表格靠右/靠下时用 viewport-aware 定位 | `menu.md`/`context-menu.md`、`viewport-aware-dropdowns.md` |
| 清理/删除确认 | 原生 modal：`<dialog aria-labelledby>` + `<form method="dialog">` + 取消 `autofocus`；危险确认 `closedby="closerequest"`（或 `none` + `cancel` 处理脏表单）；`::backdrop` + `dialog:modal{overscroll-behavior:contain}` | `dialog.md`、`light-dismiss-a-dialog.md`、`platform-controls-dismiss-dialog.md`、`prevent-page-scroll-under-modal-dialog.md` |
| 空态 / 长列表 | 空态给下一步动作（"去下载页粘贴链接"）；长列表 `content-visibility:auto` + `contain-intrinsic-size`（**别用在首屏**） | `content-first-noise-reduction.md`、`defer-rendering-heavy-content.md` |
| 高频刷新 | 只 patch 变化单元格（文本/进度值），不重建 `<tbody>`；批量替换用 `replaceChildren()`；排序期间冻结行序只刷值 | `dynamic-sort.md`、`js.md` §4、`sortable-table.md`（DON'T re-render） |

### 4.5 设置页

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 设置表单 | `<fieldset><legend>` 分组；label 在控件前/上；代理三模式 = radio（2–5 个可见选项优于 select）；限速 number + `inputmode="decimal"`；语言 select；变更后需"保存"主按钮（`type="submit"`） | `forms.md` §1/§2、`validate-input-after-interaction.md` |
| 主题三态 | 跟随系统 / 浅 / 深：`<meta name="color-scheme">` 是单一真相；CSS 映射 `:root:has(> head > meta[name="color-scheme"][content="dark"]){color-scheme:dark}`；首帧防 FOUC 用 `<head>` 内联脚本或 Tauri `initialization_script`；切回"跟随"= 删除存储值 | `dark-mode.md`、`dark-mode-toggle.md`（数据模型/持久化/FOUC 全在这里） |
| 设计令牌 | `theme.json` 按"浅/深一对"存值 → 运行时注入 CSS 变量，颜色用 `light-dark(var(--x-light), var(--x-dark))`；密度用 `data-density` 属性兜底（container style query 不建议做核心功能） | `dark-mode.md`（令牌写法）、`design-token-reactivity.md`、`css-layout.md` |
| 动画开关 | 设置关闭 → 根节点 `data-motion="off"`（motion.json 映射）；同时始终尊重 `prefers-reduced-motion`；**不要**全局 `animation-duration:.01ms`；只削弱位移/缩放，保留颜色过渡 | `motion.md`（整篇）、`animate-to-from-top-layer.md` |
| ffmpeg 状态 | 徽章 = 图标 + 文字（不靠颜色单独表意）；路径单行截断；"选择…"按钮 + 缺失时给指引 | `color.md`（1.4.1）、`single-line-overflow.md` |
| Windows 高对比度 | `@media (forced-colors: active)` 下别依赖背景/阴影/渐变表示状态，用 `outline`/系统色（CanvasText/Highlight）；进度/复选框/滚动条都要过 | `color.md`（Forced Colors 段）、`checkbox.md`、`adapt-scrollbar-to-contrast-preferences.md` |
| 滚动区域 | `scrollbar-color` 随令牌浅深（**不要过渡/动画它**）；高对比度偏好单独增强 | `customize-scrollbar-color-and-thickness.md`、`adapt-scrollbar-to-contrast-preferences.md` |

### 4.6 全局 toast / 通知

| 组件 | 应采用的现代模式 | 指南 |
|---|---|---|
| 通知容器 | 固定位置 + `role="region" aria-label="通知"` 容器；每条 `<div popover="manual">`（Top Layer 不抢焦点）；显式关闭按钮（`popovertargetaction="hide"`） | `persistent-toast-notifications.md` |
| 播报 | 优先 `ariaNotify()`（Chromium 141+），否则预置 polite live 区；同一文本只播一次 | `persistent-toast-notifications.md`、`accessibility.md:494-526` |
| 行为 | 失败/需处理 → 常驻；完成 → 短时消失且焦点在 toast 内时暂停；模态打开期间不弹；不在 toast 里放新动作（只能放页面上已有的快捷入口） | `persistent-toast-notifications.md` |
| 动画 | `transition-behavior: allow-discrete`（单独声明）+ `overlay` 进出 Top Layer；reduced-motion 给无动画版本 | `animate-to-from-top-layer.md`、`motion.md` |

### 4.7 动效

| 场景 | 应采用的现代模式 | 指南 |
|---|---|---|
| 四屏切换 | `document.startViewTransition(() => updateDOM())`；共享元素用唯一 `view-transition-name`；transition 完成后 focus 新页 `<h1>`；不支持则直接切换 | `same-document-transitions.md`、`scoped-component-transitions.md` |
| 对话框进出 | `@starting-style` + `transition-behavior: allow-discrete` + `overlay`；`::backdrop` 单独动画；缩放只在 `prefers-reduced-motion: no-preference` | `animate-to-from-top-layer.md`、`motion.md` |
| 表格重排 | `view-transition-name: match-element` + `table.startViewTransition`；**数百行以上不做**（每行截图很贵）；快速连点以最后一次状态为准 | `dynamic-sort.md`、`sortable-table.md` |
| 全局 | 优先 `opacity`/`transform`（合成器）；`clip-path`/`mask` 做揭示；尊重 `prefers-reduced-motion`（两个方向：无动画用 `no-preference` 包裹；降参数用 `reduce` 覆盖） | `motion.md` |

### 4.8 性能 / 安全

| 关注点 | 做法 | 指南 |
|---|---|---|
| 高频 IPC 进度事件 | 事件进队列 → `requestAnimationFrame` 合并成一帧一次 DOM patch；只改文本/进度值；非紧急批量处理可用 `scheduler.postTask({priority:'background'})`；避免布局抖动（固定行高/不读 `offsetHeight`） | `schedule-tasks-by-priority.md`、`break-up-long-tasks.md`、`defer-rendering-heavy-content.md` |
| 任务标题/UP 名等外部文本 | 一律 `textContent`/DOM 构建，不用 `innerHTML`；若未来真的要渲染 HTML，用 `Element.setHTML()`（Chromium 146+/WebView2 需 feature-detect）或按需 `import('dompurify')`；Tauri 开 CSP、Trusted Types 可选 | `sanitize-untrusted-html.md`、`trusted-types.md`、`security.md` |
| 外链 / 站内跳转 | B 站链接用 Tauri opener 交系统浏览器；不在 WebView 内任意导航；如需校验来源用 `URL`/`URLPattern` | `validate-origins.md` |
| DOM 更新工具 | `replaceChildren()` 原子替换、`moveBefore()` 保状态、`structuredClone()`、`URLSearchParams` | `js.md` |

## 5. 必须写进 AGENTS.md 的浏览器支持策略（本次考察建议）

> **Browser Support:** 仅支持 Tauri 2 内嵌 WebView2（Chromium，本机 pv=158）。允许 Newly Available 特性（dialog closedby、focusgroup、popover、base-select、ariaNotify、Sanitizer、Scroll-driven、View Transitions）直接使用，但必须 feature-detect；不需要写 Safari/Firefox 兼容代码与 polyfill（progress 的 `::-webkit-progress-value` 除外）。必须支持：Windows 高对比度 forced-colors、200% 文本缩放、`prefers-reduced-motion`、窗口窄至 ~900px。CI/像素验收固定 WebView2 固定版本运行时（Tauri `webviewInstallMode: fixedRuntime`）保证可复现。

（SKILL.md 的 "Reactive Policy Discovery" 明确建议：目标运行时受限（Electron/Tauri）时把策略写进 AGENTS.md/CLAUDE.md，指南的 fallback 要求即可按此豁免。）

## 6. 实现前必查清单（G4 逐屏执行；query 均实测命中）

| 屏/组件 | 必查 query（search 用） | 应 retrieve 的 id | 备注 |
|---|---|---|---|
| 全局/导航 | `accessible navigation`、`accessibility audit` | accessibility, navbar, html | 导航用 aria-current，不 tabs |
| 登录-二维码/报错 | `qr code`（无命中→跳过）、`screen reader announcement error` | 无（QR）；accessible-error-announcement, accessible-generated-content | QR 用 img alt + 文字替代路径 |
| 下载-链接输入 | `enter submit ime` | ime-safe-enter-submit, forms, validate-input-after-interaction | 中文输入法必测 |
| 下载-选择器 | `custom select styling`、`validate form input` | branded-select-styling, select-menu-interaction | base-select 后显式设宽 |
| 下载-清单表 | `sortable data table` | responsive-table, sortable-table, checkbox | 只读清单可不排序 |
| 任务-表格/排序 | `sortable data table` | sortable-table, responsive-table, dynamic-sort | 不重建 tbody；排序期间不重排 |
| 任务-进度/播报 | `progress bar` | progress, accessibility | 单个 role=status，debounce |
| 任务-确认对话框 | `confirm dialog` | dialog, light-dismiss-a-dialog, platform-controls-dismiss-dialog, prevent-page-scroll-under-modal-dialog | closedby 分级 |
| 任务-长列表 | `defer rendering heavy content` | defer-rendering-heavy-content | 别用在首屏 |
| 设置-主题 | `dark mode toggle` | dark-mode, dark-mode-toggle, design-token-reactivity | FOUC 用初始化脚本 |
| 设置-开关/高对比度 | `switch control toggle`、`forced colors contrast` | switch, color | forced-colors 必测 |
| 全局-toast | `toast notification` | persistent-toast-notifications | popover=manual |
| 全局-动效 | `view transition navigation` | same-document-transitions, motion, animate-to-from-top-layer | reduced-motion 必测 |
| 安全-文本注入 | `sanitize html` | sanitize-untrusted-html, trusted-types | 优先 textContent |

命令模板（可直接抄）：

```sh
npx.cmd -y modern-web-guidance@latest search "sortable data table" --skill-version 2026_11_26-0b45137d
npx.cmd -y modern-web-guidance@latest retrieve "sortable-table,responsive-table,dynamic-sort"
# 若 retrieve 落盘到 %TEMP%\mwg-guide-*.md，用读文件工具读；离线时直接读
# skills/modern-web-guidance/guides/ui-behaviors/sortable-table.md
```

## 7. 语料空白与替代（别硬查）

| 需求 | 语料状态 | 处理 |
|---|---|---|
| 二维码生成/渲染 | **无**（search "qr code" 返回 menu/copy-button 等无关项） | 后端出 PNG data URL；前端只 `<img>` + 文案；二维码用 `<img alt>` 描述并给 Cookie 等价路径 |
| Tauri 原生窗口/自绘标题栏/托盘/拖放文件 | 无（Web 规范不覆盖 WebView 外壳） | 按 Tauri 2 文档 + Argus 工程考察的做法；拖放按 DataTransfer + `ui-behaviors/drag-and-drop.md` 的用户反馈部分 |
| 原生文件/目录选择对话框 | 无 | Tauri `@tauri-apps/plugin-dialog`；Web 侧只做触发按钮 + 路径展示 |
| IPC/事件节流 | 无专门篇 | 用 rAF 合并 + `schedule-tasks-by-priority`（低优先后台任务）；配合 ui-logic 已格式化字符串减少前端计算 |
| 应用菜单栏（若做 File/View） | `app-menus.md` 有（Web 内菜单栏） | 桌面应用优先 Tauri 原生菜单；Web 内做时查 app-menus + menu |

## 8. 对 `design/GUI设计.md` 的修正 / 补充建议（有证据）

1. **§5 "侧边栏或顶部标签"** → 用 `<nav>` + 链接 + `aria-current="page"`，**不要**用 WAI-ARIA tabs 做页面导航（`tabs.md` 明令）；tabs 仅用于同页面板。
2. **§6 主题令牌** → 令牌值建议直接存"浅/深一对"，前端用 `light-dark()` 消费；补 `<meta name="color-scheme">` 防 FOUC；主题偏好仍存 Rust prefs，但通过 Tauri `initialization_script` 首帧注入，避免异步 invoke 造成的闪白（`dark-mode-toggle.md`）。
3. **§3 二维码渲染** → 明确选"后端出 PNG data URL"，前端不引 qrcode 依赖；补 alt 文案 + 扫码失败/Cookie 粘贴路径（无障碍等价内容）。
4. **§3 事件订阅** → 补"progress 事件经 rAF 合并、只 patch 变化单元格；完成/失败用单例 role=status 播报并 debounce；表格不加 aria-live"（`progress.md`/`accessibility.md`）。
5. **§4 排序准则** → 写成明确实现：排序移动现有 `<tr>`（`moveBefore`），排序期间只更新单元格值不重排，切列重置为升序，`aria-sort` 只挂当前列（`sortable-table.md`/`dynamic-sort.md`）。
6. **§5 对话框** → 补关闭策略表：普通确认 `closedby="closerequest"`；可点外部关闭 `any`；有未保存内容 `none` + `cancel` 拦截并显示原因；危险确认"取消"加 `autofocus` 且按钮不位移（`dialog.md` 的 Closing 段）。
7. **§5 设置页主题/动画** → 主题做三态（跟随/浅/深）放设置页；动画开关与 `prefers-reduced-motion` 双通道；关动画时保留颜色过渡、不要全局 0.01ms（`motion.md`）。
8. **§8 界面自动化验收** → 固定 WebView2 运行时版本，避免 Chromium 版本漂移导致像素对照抖动（Tauri fixedRuntime）；同时把 feature-detect 结果纳入 smoke 检查。
9. **AGENTS.md** → 增加 §5 的 Browser Support 策略段（G4 子代理据此豁免 fallback、但仍必须过 forced-colors/reduced-motion/文本缩放）。

## 9. 证据索引（关键文件/行号）

- 工作流与命令：`skills/modern-web-guidance/SKILL.md`（Primary Workflow / npx 纪律 / Fallback 判定 / Reactive Policy Discovery）。
- 导航：`guides/ui-components/tabs.md`（页导航禁止段、aria-selected、hidden=until-found）；`guides/ui-components/navbar.md:193`（`aria-current="page"`）；`guides/ui-components/navigation-drawer.md`（`<dialog>`/popover 抽屉）。
- 对话框：`guides/ui-components/dialog.md`（Rule 1/2/3、closedby、returnValue、overscroll）；`guides/ui-behaviors/light-dismiss-a-dialog.md`；`platform-controls-dismiss-dialog.md`；`prevent-page-scroll-under-modal-dialog.md`。
- 表格：`guides/ui-behaviors/sortable-table.md`（MANDATORY 表头按钮/aria-sort/moveBefore/Collator/DON'T）；`guides/ui-behaviors/dynamic-sort.md`（moveBefore、match-element、announce once、大表跳过动画）；`guides/ui-atoms/responsive-table.md`（`@container`、sticky、堆叠）。
- 进度：`guides/ui-components/progress.md`（`<progress>`、appearance:none、不抢焦点、用 role=status 播报完成）。
- 表单：`guides/forms/forms.md`（结构/标签/决策矩阵/autocomplete）；`guides/forms/ime-safe-enter-submit.md`（isComposing + keyCode 229 + requestSubmit）；`guides/forms/validate-input-after-interaction.md`（:user-invalid/:user-valid/aria-describedby）；`guides/forms/select-menu-interaction.md`；`guides/forms/branded-select-styling.md`（appearance: base-select）。
- 主题：`guides/visual-design/dark-mode.md`（meta/color-scheme/light-dark/token 对）；`guides/ui-components/dark-mode-toggle.md`（三态数据模型、`:has(> head > meta)` 映射、FOUC 内联脚本、storage 同步）；`guides/ui-atoms/component-specific-light-dark-theme.md`（二维码卡片强制浅色）。
- 无障碍：`guides/accessibility/accessibility.md`（:326-349 焦点/目标尺寸；:494-526 live region 紧急度表/去抖/单例；:540-556 原生 dialog）；`accessible-error-announcement.md`；`accessible-generated-content.md`（不用 CSS content 传达信息）。
- 动效：`guides/ui-behaviors/motion.md`；`guides/ui-behaviors/animate-to-from-top-layer.md`（overlay/allow-discrete/@starting-style）；`guides/ui-behaviors/same-document-transitions.md`（startViewTransition + focus 路由）。
- 通知：`guides/ui-components/persistent-toast-notifications.md`（popover=manual、容器 region、焦点暂停、模态不弹）。
- 性能/安全：`guides/performance/defer-rendering-heavy-content.md`（content-visibility + contain-intrinsic-size、首屏禁用）；`guides/performance/schedule-tasks-by-priority.md`；`guides/security/sanitize-untrusted-html.md`（setHTML/Sanitizer/DOMPurify 条件加载）；`guides/security/validate-origins.md`；`guides/js/js.md`（replaceChildren/moveBefore/structuredClone）。
- 视觉/对比：`guides/visual-design/color.md`（4.5:1/3:1、非颜色表意、forced-colors、color-mix 生成深浅）；`guides/ui-atoms/single-line-overflow.md`（省略号+完整文本）。
- 实测记录：search 命中（dialog / sortable data table / progress bar / dark mode toggle / toast notification / view transition navigation / validate form input / enter submit ime / custom select styling / defer rendering heavy content / accessibility audit / switch control toggle / forced colors contrast / screen reader announcement error）；retrieve "dialog" 落盘 13.0 KB/241 行；guides 共 214 篇 30037 行、17 类。
