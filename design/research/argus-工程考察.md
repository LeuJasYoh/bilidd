# Argus 工程做法考察（供 bilidd Tauri 2 GUI 参考）

> 考察对象：`D:\Projects\BiliDDown\Argus`（Rust + GPUI Kit 的 Windows 任务管理器，AGPL-3.0-or-later）。
> 纪律：全程只读（read/grep/目录列举），未修改 Argus 任何文件；本报告只写做法与适配结论，不拷贝其代码。bilidd 实现一律自己写；安装器模板从 Tauri 上游（MIT/Apache-2.0）派生，不抄 Argus 的 AGPL NSIS 脚本。
> 依据：Argus 自身文档与源码（下面每条给出文件/行号），以及 Tauri 2 官方测试/窗口文档（文末链接）。GUI设计.md 的初版假设在 §8 逐条修正。

## 0. 结论速览

| # | Argus 做法 | bilidd 采纳 | 优先级 |
|---|---|---|---|
| 1 | 纯逻辑抽成 `argus-view-logic`，界面 crate 只留绘制/系统集成；旧路径用 `pub use` 转发 | `crates/ui-logic` 只依赖 `contract`（+serde），GUI 后端与前端都不写业务语义；列目录/筛选/排序/格式/进度聚合/偏好/多选全在里面 | P0 |
| 2 | 设计令牌 `resources/theme.json`、`motion.json`、`app.json` 外置，Rust `include_str!` + 一次性解析 | `theme.json` 单一源 → 构建期生成 CSS 变量 + TS 类型（不运行时注入）；motion 单独成块；app 元数据以 `tauri.conf.json` 为唯一源 | P0 |
| 3 | 48px 标题栏/原生 caption 按钮/页面栏按**实测空间**分紧凑级/最小客户区 | 48px 自绘标题栏、搜索 30%≤480、页面栏 CSS 容器查询三档收紧、最小客户区按内容测（建议 640×480） | P1 |
| 4 | 指针在列表上或菜单/对话框打开时**冻结行序**，数值继续刷新；指针在菜单不算离开 | 任务列表同一套：行序冻结 + 值就地更新；新行插到前驱之后；偏好三态（跟随系统/开/关） | P1 |
| 5 | 独立窗口探针（隐藏启动、不抢焦点、只抓自己窗口）+ 步骤 JSON + 逐像素对照 + 数据夹具 | 改为 WebdriverIO（内嵌 WebDriver）+ 同一套步骤 JSON + 自写逐像素对照；截图走 WebView2 自身；不搬 WGC 探针（除非要抓原生边框） | P0 |
| 6 | 系统"减少动画"+ 偏好三态；关闭后直接切换；过渡从当前状态继续；图标只做一次性动效 | `prefers-reduced-motion` + 应用三态；CSS transition 天然从当前值继续；`<dialog>`/WAAPI；无循环动画 | P1 |
| 7 | Tauri 上游 NSIS 模板 + 自绘页/自绘复选框 + 静默/被动跳过 + 文案 LangString | 用 Tauri 默认向导加一个自定义页：是否自带 ffmpeg；标记文件记录选择；静默默认+开关；升级保留旧选择 | P3 |

---

## 1. ui-logic 独立 crate

### 1.1 Argus 怎么做

**定位与模块划分**：`crates/argus-view-logic/src/lib.rs:1-32` 的模块注释直接写明"不需要 GPUI 的界面逻辑"，模块包括：

| 模块 | 职责 | 文件 |
|---|---|---|
| `model/` | 进程行/分组/树、时间线、传感器布局、用户分组 | `model/{process_rows,process_tree,user_groups,timeline,sensor_layout,core_grid}.rs` |
| `columns` | 列目录（键/类别/格式/默认宽/是否汇总）与列偏好校验 | `columns.rs`（`ProcessColumn` 枚举、`Definition`、`Preferences::parse`） |
| `visibility` | 只影响显示的筛选规则 + 精确 exe 名单归一化 | `visibility.rs` |
| `selection` | Ctrl/Shift/Ctrl+A 多选语义（纯状态机） | `selection.rs` |
| `views` / `page` | 页面内视图枚举、页面枚举；名字只用于偏好键/文案键/测试输出 | `views.rs`、`page.rs` |
| `units` / `value_format` / `regional` | 字节/速率/时长/占比格式化，区域格式端口 | `units.rs`、`value_format.rs`、`regional.rs` |
| `prefs` | 偏好读写、异步写线程、只存改动、`MIGRATIONS` | `prefs.rs` |
| `collation` | 按界面语言排序键（注入 `CollationProvider`，无平台时回退） | `collation.rs` |
| 其它 | 历史分桶、磁盘健康表布局求解、监控投影、更新提示判定 | `history_series.rs`、`disk_health_sheet.rs`、`monitor_projection.rs`、`update_notice.rs` |

**解耦手段（可直接借的三条）**：

1. **硬约束不依赖框架/OS**：`src-gpui/AGENTS.md`「约束」第一条明确该 crate 不引入 `gpui`、`gpui_kit`、`windows`、`argus-app` 或 `smol`，并用 `aarch64-apple-darwin` 目标的跨平台 clippy 门控（`scripts/lib/verify.mjs:16-18` 的 `PORTABLE_PACKAGES`）。`Cargo.toml` 依赖只有 `argus-core`、`serde`、`serde_json`、`log`、`time`。
2. **平台能力经端口注入**：`CollationProvider`（`collation.rs`）、区域格式提供者（`regional.rs`）、`preference::PreferenceStore`（`prefs.rs` 的 trait，由 `src-gpui/src/frontend/prefs.rs:8-12` 的 `HostFileStore` 适配真实文件），测试用内存桩。
3. **旧路径只做转发，调用方零改动**：`src-gpui/src/frontend/model.rs:1-4`、`columns.rs:5-11`、`units.rs:1-3`、`prefs.rs:1-2` 都是 `pub use argus_view_logic::…`；`columns.rs` 只把对话框留在界面 crate。这是"先抽 crate、再改调用方"的低风险路径，bilidd 搭 GUI 时同样可用。
4. **枚举代替字符串**：页面/视图用枚举穷举匹配，名字（`as_str`）只用于偏好键、文案键、测试输出（`views.rs` 的 `named_choice!`、`page.rs` 的 `Page::named`）；保存的名字不是合法项时读作默认值（`views.rs` 测试）。

**离线测试**：crate 内有 24 个 `#[cfg(test)]` 模块、约 200 个 `#[test]`（`crates/argus-view-logic/src` 统计）；测试不启动窗口、不依赖 GPUI；测试不断言具体文案、不调用 `set_locale`（AGENTS.md「约定」：语言是进程级，CI 在英文 Windows 上跑）。`scripts/module-cycles.json` 对 `crates/argus-view-logic/src` 的环基线是空数组——模块依赖纪律是脚本强制的。

**偏好语义**（报告 §4 也要用）：`prefs.rs:1-10` 明确"只保存用户选择过的项，从未改动的项随新版本默认值走，不需要迁移"；确需改旧值时在 `MIGRATIONS` 末尾追加步骤、每配置只跑一次（`prefs.rs` 的 `MIGRATIONS`/`migrate`）。写入走后台线程、按序批量落盘、退出前 `flush`，写入结果经 mpsc 回界面用于"保存失败"提示（`prefs.rs` 的 `writer`/`outcomes`/`record`）。设置文件本身也用 `without_defaults` 递归剔除默认值（`crates/argus-app/src/settings/store.rs:180-200`）。

### 1.2 bilidd 该怎么适配

**crate 边界**：`crates/ui-logic` 只依赖 `contract`（`TaskIdentity`/`ProgressSnapshot`/`TaskStatus`，见 `contract/src/types.rs`）与 `serde`；**不依赖** `driver`（运行期回调/Driver 泛型）、`store`（`StoredTask`）、`tauri`。GUI 后端把 `StoredTask`/`ProgressEvent`/`BatchEvent` 映射成 ui-logic 的输入 DTO：

~~~rust
// crates/ui-logic/src/lib.rs
pub struct TaskInput<'a> {        // GUI 后端从 store/driver 映射，ui-logic 不认识它们
    pub task_id: &'a str, pub title: &'a str, pub owner: &'a str,
    pub status: TaskStatus, pub downloaded: u64, pub total: Option<u64>,
    pub speed_bps: Option<f64>, pub created_time: i64, pub completed_time: Option<i64>,
    pub qn: u32, pub codecid: u32, pub delivery_dir: Option<&'a str>,
}
~~~

建议模块与职责（对齐 Argus 的分法，而不是把布局塞进来）：

| 模块 | 内容 | 离线测试重点 |
|---|---|---|
| `columns` | 任务表列目录（key/标题/格式/默认宽/最小宽/对齐/可排序/是否汇总）、列偏好 parse/校验（非法 key/宽度丢弃） | 默认列、未知列、宽度范围、列序归一化 |
| `task_row` | `TaskInput` + 进度快照 → `TaskRow`（格式化后的单元格文本/原始排序值/状态语义色调） | 各状态行、空值、失败/暂停行、批量所属列表 |
| `format` | bytes/speed/duration/percent/unix 本地时间；未知→`—`；对齐 CLI `crates/cli/src/ui.rs:123-156` 的语义（KiB 1024 进制、1 位小数、`hh:mm:ss`），但向量测试要覆盖 0/边界/超大 | 参考向量表、四舍五入、负数/NaN/None |
| `filter` | 状态多选 + 关键词搜索（ASCII 大小写折叠，不依赖 locale） | 组合过滤、空查询、中文/空格 |
| `sort` | `SortKey` 比较器（文本按显示精度/名字兜底、数字按显示精度、缺失值排最后、升/降序下同名列名升序兜底——Argus 的 `compare_rows` 见 `model/process_rows.rs:69-99`）；以及"保持行序"所需的"上一序 → 新序"映射 | 稳定性、缺失值、降序兜底、冻结映射 |
| `progress` | 单任务 `ProgressEvent` → 阶段/百分比/文案键；`BatchEvent` → `BatchView`（total/各计数/当前项/总进度） | 事件乱序/seq 回退、未知总量、失败隔离、Summary 收尾 |
| `prefs` | 键名常量、diff-only 序列化、默认渲染、迁移计数 | 往返、旧版缺键、未知键保留 |
| `selection` | 任务多选状态机（Ctrl/Shift/Ctrl+A/隐藏后 retain） | 照 `selection.rs` 的用例矩阵自写 |
| `views`/`page` | 页面与视图枚举、名字字符串只用于持久化/测试 | 未知名字读默认 |
| `status_tone` | `TaskStatus` → 语义色名（下载中/已完成/失败/暂停/合并/排队），前端只查 token | 全部状态覆盖 |

**GUI设计.md §4 需要改一处**：列"紧凑级别按可用宽度收文字为图标"不属于 ui-logic——那是视图层响应式（Web 用 CSS 容器查询更省事），ui-logic 只提供"列目录（含最小/默认宽）"，由 CSS/前端决定何时收。日期/时间格式化 v1 可在 ui-logic 里用固定 zh-CN 规则；若以后多语言，再像 Argus 那样注入 `RegionalFormatProvider` 端口，别让 crate 依赖 OS。

**排序与刷新分工（把 §4 的准则落成机制）**：

- 后端（持有 driver）合并进度事件（建议 100–250ms 合并一次），用 ui-logic 产出 `Vec<TaskRow>` 和当前排序下的 `order: Vec<task_id>`；Tauri event 只推"变化的行 + 新 order"（别每 tick 推全表）。
- 前端只做"何时采用 order"：指针在任务表上 / 右键菜单或对话框打开 / 用户勾选"指针悬停时保持行序"（默认开）→ 冻结；否则采用新 order。行内数值始终就地更新（`[data-task-id]` 定位，不重建行）。
- 冻结期间新增任务：插到它在"新鲜排序"里的**前驱之后**（Argus 用 `place = 前驱 index + 1e-6` 的办法，见 `src-gpui/src/frontend/tables/rows.rs:123-150`），避免直接掉到底部。

---

## 2. 设计令牌外置

### 2.1 Argus 怎么做

**文件与结构**：

- `resources/theme.json`（150 行）：`fontSize`/`lineHeight`、`heat`（热度阈值，领域数据）、`layout`（`unit`/`toolbarHeight:48`/`searchWidth:480`/`detailsWidth`/图表网格等）、`fonts`（sans/display/mono/tooltip/fallback/japanese/korean/traditionalChinese 多套字体栈）、`light`/`dark` 两套语义色（accent/on-accent/ink/ink-2/ink-3/window-bg/layer/hover/press/stroke/control/flyout/scrim/danger/scroll-thumb/图表序列色/分组色…），以及**混在 light 里的过渡令牌** `ease-out`/`t-med`/`t-slow`。
- `resources/motion.json`：只有图表时钟参数（`chartSamples`/`chartLagIntervals`/`chartLagSlackMs`/`balancedTargetHz`/`fallbackRefreshHz`），**不是**界面动效令牌。
- `resources/app.json`：`productName`/`version`/`identifier`/`publisher`/`window{width:1000,height:680,minWidth:309,minHeight:312}`/`updater` 公钥等；`argus_app::config` 用 `include_str!` 读取（`crates/argus-app/src/config.rs:75`），启动参数与窗口尺寸读 `manifest()["window"]`（`src-gpui/src/lib.rs:107`、`src-gpui/src/frontend.rs:826-829`），测试脚本读同一文件取 identifier/窗口尺寸（`scripts/ui-shots.mjs` 开头 `JSON.parse(readFileSync("resources/app.json"))`），打包脚本也读（`scripts/bundle.mjs:112`）。

**消费方式**：

- Rust 用 `include_str!("../../../resources/theme.json")` + `OnceLock` 解析一次（`src-gpui/src/frontend/theme.rs:329-334`），再解析成 `Palette`（每种主题/强调色缓存一次，`theme.rs:104-205`），并把令牌映射进组件库语义 token（`theme.rs:206-297`）与 `dimension()/font()/motion_duration()`（`theme.rs:428+`、`604-612`）。
- 字体不硬编码：按顺序找系统里第一个存在的字体，缺字回退列表按语言选（`theme.rs:353-427`）；CJK 回退单独成组（日语/韩语/繁体）。
- 同一份 `theme.json` 还被别处消费：官网/README 演示读它（`website/README.md`、`scripts/readme-features.mjs:13`），安装器注释说调色板来自它（`packaging/windows/installer-ui.nsh:36-52`，但实际是**手工抄成 NSIS 常量**）。`app.json` 的 version 只由 `pnpm release` 改，脚本/CI 都读它。

**可借鉴的坑**：

1. 过渡令牌放在 `light` 颜色表里，`dark` 没有；`motion_duration()` 只能读 `design()["light"]["t-med"]`（`theme.rs:604-612`）——这是 Argus 的历史包袱，不要学。
2. 安装器调色板手抄一份，改主题不会自动同步——单源没做到最后一段。
3. `motion.json` 名不副实（只有图表采样参数），界面时长散落在 Rust 常量里（167/250ms 到处都是）。令牌文件应覆盖"会被设计改动的数"，否则名存实亡。

### 2.2 bilidd 该怎么适配

**一条 JSON、两类产物、三方消费**：

~~~
crates/gui/resources/theme.json            # 唯一源（手写）
crates/gui/frontend/src/styles/theme.generated.css   # 由脚本生成，提交到仓库
crates/gui/frontend/src/theme.generated.ts           # 可选：需要数值的 TS 逻辑用
scripts/gen-theme.mjs                      # 读 JSON → 生成上面两个 + --check 模式
~~~

- 构建期生成，而不是运行时读文件/注 CSS 变量：Vite 直接打进 CSS，首帧不闪；生成文件进 git，`node scripts/gen-theme.mjs --check` 在 `verify` 里跑，JSON 改了忘了生成就失败（Argus 对"README 演示/夹具由脚本生成"用同一招：`scripts/tests/fixtures.test.mjs` 核对生成物）。
- Rust 侧只在 **ui-logic 真的需要数值** 时才读 JSON（bilidd 首版基本不需要：布局/动效全在 CSS）；建议 Rust 不读 theme，避免"两套解析器漂移"。窗口默认/最小尺寸读 `tauri.conf.json`，脚本也读它——不要再造一个 `app.json` 复制窗口尺寸。
- 主题切换：`<html data-theme="light|dark">` + 生成 CSS 里 `:root`/`[data-theme=dark]`；"跟随系统"用 `prefers-color-scheme` 媒体查询 + 用户偏好存 `system|light|dark`；同时调 `getCurrentWindow().setTheme(...)` 让原生菜单/对话框跟随（若保留原生装饰）。

**建议的 theme.json 结构**（在 GUI设计.md §6 基础上补角色、拆 motion）：

~~~jsonc
{
  "meta": { "version": 1 },
  "fontSize": 13, "lineHeight": 1.4,
  "layout": {
    "titleBar": 48, "pageBar": 40, "statusBar": 32,
    "navWidth": 232, "navMin": 200, "navMax": 320, "navRail": 48,
    "contentMax": 1200, "radius": 8, "unit": 4,
    "searchShare": 0.3, "searchMax": 480
  },
  "fonts": {
    "sans": ["Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI"],
    "mono": ["Cascadia Mono", "Cascadia Code", "Consolas"]
  },
  "motion": {
    "duration": { "fast": 120, "normal": 167, "slow": 250, "slower": 400 },
    "easing": { "standard": "cubic-bezier(0.2,0,0,1)", "enter": "cubic-bezier(0,0,0,1)",
                "exit": "cubic-bezier(0.3,0,1,0.5)", "move": "cubic-bezier(0.2,0,0,1)" }
  },
  "light": { "accent": "#00aeec", "on-accent": "#ffffff", "ink": "#18191c", "ink-2": "#61666d",
             "ink-3": "#9499a0", "window-bg": "#f6f7f8", "layer": "#ffffff", "hover": "…",
             "stroke": "…", "control": "…", "flyout": "…", "scrim": "…", "danger": "#f56c6c",
             "success": "…", "warning": "…", "progress-track": "…", "focus-ring": "…",
             "status-queued": "…", "status-downloading": "…", "status-paused": "…",
             "status-merging": "…", "status-completed": "…", "status-failed": "…" },
  "dark": { /* 与 light 同一组键，脚本检查键集合一致 */ }
}
~~~

**角色补齐要点**：B 站蓝作 accent（浅 `#00AEEC` 系、深色提亮），品牌粉 `#FB7299` 只做次要强调；必须有任务状态色、进度轨道/填充、focus ring、`danger/success/warning`、`scroll-thumb`。浅深两套**键集合必须完全一致**（生成脚本断言），Argus 的 `t-med` 只在一侧就是教训。可选加一个对比度检查脚本（ink/window-bg、on-accent/accent 的 WCAG 比值），几十行。

**字体/数字**：系统字体栈 + 中文兜底；全局 `font-variant-numeric: tabular-nums`（Argus 在根元素统一开 `tnum`，`theme.rs:311-328`），否则进度/速度数字刷新时横向抖动。不打包字体（体积/许可）。

**与 GUI设计.md §6 的差异**：保留"外置 JSON + CSS 变量"方向，纠正三点——(a) motion 单独成块，别塞进颜色；(b) 不做运行时注入，走构建期生成 + `--check`；(c) 增加状态色/焦点环/进度色，并明确主题三态（system/light/dark）。

---

## 3. 界面骨架

### 3.1 Argus 的做法

- **标题栏 48px**（`resources/theme.json` 的 `layout.toolbarHeight:48`；`docs/design/window.md`「标题栏与窗口按钮」）。按作用范围分三段：标题栏只放标识、当前页搜索框、窗口按钮；页面栏放页面控件与"更多操作"；状态栏放暂停/刷新频率与版本徽章。理由是按钮全堆标题栏会切碎拖动区、窄窗还要换行（`docs/design/window.md`）。
- 搜索框占窗口宽 **30%**，下限为占位文字宽、上限 `searchWidth:480`（`layout.rs:45-47`、`1461-1475`）。
- **窗口按钮** 46×32，贴右上角；最小化/最大化/关闭注册为**原生按钮区域**（`WindowControlArea`），系统命中，最大化保留 Windows 11 snap layouts；"置顶"是客户区普通控件（`src-gpui/src/frontend/caption.rs:1-26`）。窄于 `46×4+96=280` 逻辑像素时隐藏置顶与图标、标题缩写（`caption.rs:24-26`；`caption.rs` 的 `MIN_TITLE_WIDTH:96`）。
- **拖动区域**：标题栏剩余部分 + 页面栏标签与控件之间的空白（≥16px）注册拖动区，双击最大化（`docs/design/window.md`）。
- **页面栏紧凑级别**（`src-gpui/src/frontend/layout.rs`）：常量 `FOLD=1`（带文字的选项收成下拉）、`ICONS=2`（顶部导航标签只显示图标）、`OWN_ROW=3`（页面控件移到下一行，最后才让标签换行）。判定不按窗口宽度，而按**页面栏实际可用空间**（`fit_toolbar`，`layout.rs:1477-1567`：比较控件实际右边界与可用宽度，逐帧学"这一级需要多少空间"；每个页面×字号×语言×导航位置记住学到的宽度，回来直接选级别；未测出的帧不呈现，避免控件先出现再跳走——`docs/architecture/frontend.md`「窄窗口的布局」）。工具条高度不足 280 时顶部导航保持单行、可水平滚动（`docs/design/window.md`）。
- **导航**：侧栏可拖宽（`NAV_MIN_WIDTH..NAV_MAX_WIDTH`），最窄收成 48px rail（`layout.rs:14-21`）；页面宽度不足 160（`MIN_PAGE_CONTENT_WIDTH`）时**临时**把导航移到顶部，窗口恢复后回到保存的位置与宽度；侧栏与至少 160px 页面无法并存时同理（`layout.rs:129-158`、`docs/design/window.md`）。
- **最小客户区 309×312**（`app.json`），默认 1000×680；Windows 计算最小跟踪尺寸时加边框；隐藏启动时按 DPI 校准并保留桌面焦点；窗口位置/最大化状态存偏好文件的独立 `window` 键（`crates/argus-app/src/preferences.rs:1-3` 的 `{"values":…,"window":placement}`），恢复时按可用区域夹取（`docs/design/window.md`「窗口尺寸与恢复」）。
- **状态栏**：暂停/刷新频率在状态栏右侧，更新提示用版本徽章；采样只重绘内容变化的区域（`docs/architecture/frontend.md`「采样后的重建范围」）。

### 3.2 bilidd 该怎么适配

**DOM 骨架**（标题栏自绘，因为 GUI 设计要 48px 品牌标题栏）：

~~~html
<body data-theme="dark" data-motion="on">
  <header class="titlebar" data-tauri-drag-region>
    <div class="brand">…</div>
    <input class="search" data-no-drag>          <!-- 30%，max 480px -->
    <div class="titlebar-actions" data-no-drag>…</div>
    <div class="caption-buttons" data-no-drag>   <!-- 46×32 -->
      <button data-caption="min">…</button><button data-caption="max">…</button><button data-caption="close">…</button>
    </div>
  </header>
  <div class="shell">
    <nav class="sidebar" data-nav="side">        <!-- 可拖宽；窄了自动移到顶部 -->
      <button data-page="login"><svg/><span>登录</span></button>…
    </nav>
    <main class="workspace">
      <div class="pagebar"><!-- 页面控件，容器查询收紧 --></div>
      <section class="page">…</section>
    </main>
  </div>
  <footer class="statusbar">…</footer>
</body>
~~~

**尺寸与响应式建议**（换成 Web 能直接实现的规则）：

| 项 | 建议值 | 依据/理由 |
|---|---|---|
| 标题栏高 | 48px | 保持 Argus 的节奏；caption 按钮 46×32 对齐系统 |
| 页面栏高 | 40px（紧凑级时 +32px 第二行） | 比 Argus 的 48px 标题栏低一档，内容区大 |
| 状态栏高 | 28–32px | 固定底部，只有内容区滚动 |
| 搜索框 | `width: clamp(<占位宽>, 30%, 480px)` | 直接抄 Argus 的比例与上限 |
| 侧栏 | 200–320px，rail 48px；拖宽保存 | Argus `NAV_MIN_WIDTH/MAX/RAIL` |
| 最小客户区 | **640×480**（首版建议，需实测确认） | 1366×768 半贴靠 ≈683px 宽，640 能进；下载页表单+预览卡需要高度 |
| 默认窗口 | 1000×700 或 1100×720 | 任务表 7–9 列 + 预览足够 |
| 紧凑级顺序 | ①带文字按钮→图标 ②页面控件换行 ③标签才换行 | 照 Argus 的 FOLD→ICONS→OWN_ROW，但用 CSS 实现 |

**用 CSS 容器查询代替 Argus 的"逐帧学习空间"**：给 `.pagebar` 设 `container-type: inline-size`，各页面写 `@container (max-width: …) { .label{display:none} }`、`flex-wrap` 兜底。Web 不需要"记住每页每语言需要的宽度"这套机制——布局引擎会算；这也避免了 Argus 因语言/字号变化重新学习的问题。侧栏/导航切换用 `@media (max-width: 820px)` + ResizeObserver 切换 `data-nav="top|side"`，并保存用户选择的侧栏宽。

**标题栏的技术取舍（重要）**：
- 自绘（`decorations:false`）能完全还原 48px 品牌条，但会**丢掉 Windows 11 的 snap layouts 悬浮菜单**：系统靠对非客户区做命中测试找到最大化按钮，HTML 按钮没有原生区域（Tauri 生态里 `tauri-plugin-frame`/`tauri-plugin-snap-layout` 就是补这个：对 `WM_NCHITTEST` 返回 `HTMAXBUTTON`）。Argus 的做法是把最小化/最大化/关闭注册成原生 `WindowControlArea`，系统直接管——Tauri 没有这个 API，得自己写 `WM_NCHITTEST`（或先用插件）。
- 建议：**首版就自绘**（产品观感是需求），把 "snap layouts + 原生窗口菜单（Alt+Space）+ 双击最大化 + 边缘缩放" 列成显式任务；拖动区用 `data-tauri-drag-region`，所有可点控件加 `data-no-drag`；`getCurrentWindow().minimize()/toggleMaximize()/close()`。窗口 `minWidth/minHeight` 放 `tauri.conf.json`，`window-state` 持久化（Tauri 官方插件）并夹取到显示器工作区。
- 测试要看的是：拖动区覆盖标题栏且避开控件、双击最大化、最小/最大/关闭可用、窗口能缩到最小尺寸不重叠（见 §5 的断言）。

---

## 4. 列表交互准则

### 4.1 Argus 怎么做（证据 + 语义）

- **排序期间行位置不动、数值继续刷新**：`src-gpui/src/frontend/tables/rows.rs:15-41` 定义 `HOLD_ORDER = "holdOrderOnHover"`（默认 `true`）：指针在表格上，或**任何菜单/对话框打开**时 `holds_order()` 为真。重建行时（`rows.rs:123-150`）按旧行 key 建 index map，新行沿用旧 index 排序，找不到的新行取"前一个已知行的 index + 1e-6"，于是新行留在所属分组里而不是掉到末尾；排序键/数值本身是刚重建的新值——**位置冻结、内容刷新**。
- **指针停在菜单不算离开**：`src-gpui/src/frontend/tables/view.rs:635-651` 的悬停处理里，若指针移出表格时菜单/对话框正打开，只收起提示、不结束 hold；真正的"离开"由覆盖整表且不拦截事件的 `leave_watch`（`view.rs:666-694`）在指针移出列表或窗口时触发；`pointer_left_table` 只在没有菜单/对话框时重排（`rows.rs:29-41`）。
- **排序比较器语义**（`crates/argus-view-logic/src/model/process_rows.rs:69-99`）：文本列按排序键（区域语言、忽略大小写/重音、数字按数值）比较；数字按**显示精度**比较；缺失读数无论升降序都排最后；同值时按名字升序兜底（即使主序是降序）。排序枚举随表定义（`src-gpui/AGENTS.md`「让列表多按一列排序」：加进列枚举 + 给出比较值，不写字符串比较）。
- **悬停提示**：指针停在同一行 250ms 后表格才重建一次让该行报告提示；提示本身在指针进入 500ms 后显示；快速划过不触发重建（`docs/architecture/frontend.md`「悬停提示」、`tips.rs:25`）。**菜单/子菜单关闭时直接消失，不做退出动画**（`docs/design/window.md`「浮层与投影」）。
- **偏好只存非默认**：见 §1；界面动效用 `Option<bool>` 保存——`None` 表示"跟随系统"，只有用户显式开/关才落盘（`charts.rs:1911-1927`、`pages.rs:577-602`）。默认值改动不写迁移（AGENTS.md「约定」）。
- **文案走 locales**：9 种语言、每语言 19 个命名空间 JSON（`locales/<tag>/*.json`），zh-CN 为源；`catalog::register` 用 `include_str!` 嵌入（`crates/argus-view-logic/src/catalog.rs:1-43`）；查找顺序当前语言→英文→源文案→键名；安装器文案在 `installer.json` 由 `scripts/lib/installer-locales.mjs` 生成 NSIS `LangString`。测试不断言具体文案、`pnpm i18n` 校验键/占位符/复数/术语。
- 其它落点：全界面等宽数字（`tnum`）避免刷新时横向跳动；菜单/下拉/提示用背景+边框区分层级、统一关投影（`docs/design/window.md`）；`docs/architecture/frontend.md` 给了停止排序时机、行重建后多选 `retain`、`NativeTable::echo` 防误判单击等细节。

### 4.2 bilidd 该怎么适配

- **行冻结状态机**（前端持有，纯展示层）：`frozen = pointerInTable || menuOpen || dialogOpen || preferenceHold`。指针进入表格置真；离开表格时若菜单/对话框打开则保持；菜单关闭后，若指针仍在表格上保持，若已在表格外则解冻；解冻时按最新 `order` 一次性重排（可加 100ms 的轻过渡，但别让行"飞"）。监听 `pointerleave` 不够：用 `document` 级 `pointermove` + `getBoundingClientRect` 判断是否离开列表区域（等价 `leave_watch`），并处理 `pointerout`（移出窗口）。
- **数据更新路径**：`tasks` 事件带 `{rows:[{task_id, cells, sort_keys}], order:[…]}`；冻结时只 patch 单元格文本/进度条宽度/状态点，不动 DOM 顺序；解冻时先按 order 重排再 patch。进度条用 CSS `transform: scaleX()` 或 `width`（行内不频繁重排），数字用 `tabular-nums`。
- **排序语义**：比较器只在 Rust 里实现（§1.2），前端不做二次排序；表头点击 → `invoke("set_sort", {key,desc})` → 后端用 ui-logic 重算 order 并推送；表头带 `aria-sort`。
- **偏好**：`holdOrderOnHover` 三态（system 不适用，就 on/off，默认 on）；主题/语言/侧栏宽/列宽/排序/搜索记忆都走 diff-only 的 `prefs`；"跟随系统"类用三态（`Option<bool>`/`"system"`），不写死默认。
- **提示与菜单**：行内 title/速度用轻量 tooltip（300–500ms 延迟），指针移动不重建行；右键菜单打开时禁止行悬停底色变化；菜单关闭无退出动画，仅轻量淡入 80–120ms（Argus 的经验：退出淡出在半透明表面上会闪，宁可直关）。
- **可访问性/键盘**：行是 `role="row"`，表头 `role="columnheader"` + `aria-sort`；多选 `aria-selected`；进度用 `role="progressbar"` + `aria-valuenow`，**不要**给每 200ms 的进度加 `aria-live`（会刷屏），只在状态变化（开始/完成/失败）时播报；Ctrl/Shift/全选逻辑在 ui-logic 测好，前端只应用结果；快捷键（F5 刷新、Delete 取消、Enter 打开）写进短表并显示在菜单里。
- **虚拟列表**：首版任务量预期 <几百，纯 DOM + `content-visibility:auto` 即可；超过 ~500 行再上 windowing（切行高度固定、`position:sticky` 表头）。不要提前照搬 Argus 的自绘表格优化。

---

## 5. 界面自动化验收（最值得照抄的一段）

### 5.1 Argus 的全景

**四件套**：

1. `tools/window-probe`（Rust 独立探针）：
   - `run <exe> --hidden --test --identifier dev.argus.taskmanager.test.<标签>`：Job Object 限制、`CREATE_SUSPENDED` 后恢复、**隐藏启动后** `SetWindowPos(HWND_BOTTOM, SWP_SHOWWINDOW|SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOSIZE)` 不激活地显示在最底层；置 `WS_EX_NOACTIVATE`、去掉 `WS_EX_APPWINDOW`、`EnableWindow(false)` 让系统指针碰不到它；每 50ms 查 `GetForegroundWindow`，前台落到测试进程即判定失败（`src/windows.rs:904-1190`，尤其 1126-1184）。
   - stdin/stdout **JSON 行协议**：`size`（逻辑像素）/`move`/`hide`/`show`/`close`/`minimize`/`begin-move`/`mark`/`watch`/`stall-ui` 等（`docs/development/gpui/probe.md`）。
   - 截图：D3D11 WARP 设备 + `Windows.Graphics.Capture` 的 `GraphicsCaptureItem::CreateForWindow(hwnd)`，只抓**指定窗口**、被挡住也能抓、不碰桌面；`PrintWindow(PW_RENDERFULLCONTENT)` 只在 WGC 被环境拒绝时兜底（`src/windows.rs:1571-1805`）。录制同理（`src/record.rs`），另有 `crop`/`sheet`/`compare` 子命令（`src/main.rs:31-77`）。
2. `scripts/ui-shots.mjs`（步骤执行器）：
   - 输入步骤数组或 `{about, window:[w,h], run:{live,env,settings,parity}, steps:[…]}`；每个文件必须有 `about`（脚本测试拒绝没有的）。
   - 步骤键：`note/control/probe/record/wait/settle/inspect/expect/expectNot/expectSame/capture/captureFlyout/captureWindow/crop/sheet`（`docs/development/gpui/verification.md#步骤的键`）。
   - 每步可发"测试控制"（切页面/主题/语言/视图/排序/选中/打开对话框/注入数据/合成指针键盘…，`docs/development/gpui/test-controls.md`），`inspect` 返回结构化状态（`layout`/`columns`/`menu`/`charts`），`expect` 用点分路径断言字段**而不是文案**；满足预期后 `capture`。
   - **空闲等待**：每步后发 `settle`，实例在"无待处理命令 + 无待绘制帧 + 连续 3 次 16ms 检查"后才回 `ui-settled`，脚本最多等 5s（启动 60s，开发构建首帧编着色器）；只有定时器/后台线程/DWM 过渡这种看不见的变化才写 `wait`（`verification.md#空闲判断`）。
   - 每个 run 把可执行文件**复制**到 `target/native-validation/<标签>/`，程序副本用完删除（`--keep-executable` 保留作对照基准）；结果 `results.json` 含 `inspections/captures/unsettled/results/failures/events/stderr/exitCode`；panic 时把诊断日志复制出来再删测试目录。
3. `scripts/ui-steps.mjs`：跑 `steps/` 下全部 82 个步骤文件，各自独立窗口；`known-failures.json` 登记已知失败（登记的文件通过反而报错，防止名单过期）；`run.parity` 用同一程序跑两遍（不同环境开关）逐像素对照（`ui-steps.mjs`、`docs/development/gpui/verification.md`）。
4. `scripts/compare-shots.mjs` + `scripts/lib/capture-pixels.mjs`：Node 自己用 `zlib.inflateSync` 解 PNG（RGB/RGBA、五种 filter），逐像素比较，输出差异像素数/最大通道差/包围盒/差异行；可给多次旧运行（同一构建两次也会有曲线/软件渲染噪声），`--tolerance` 放宽（CI 软件渲染用 2）。`scripts/lib/owned-test.mjs` 保证测试标识匹配 `dev.argus.taskmanager.test.<标签>`、只清自己的 `%APPDATA%/%LOCALAPPDATA%` 目录、先复制日志再删。

**配套纪律**（比工具更值钱）：

- `scripts/lib/verify.mjs` 把"改了哪些文件 → 跑哪些检查/哪些步骤文件"写成规则（例如改 `crates/argus-view-logic/src/columns.rs` → 跑 `list-columns`/`column-drag`/`header-menu`…；前端文件没命中规则就退回 `localization` 全页截图）；脚本测试拒绝**没被任何规则覆盖的步骤文件**（`verify.mjs:26-95,202-213`），新增步骤文件必须在 `verify.mjs` 登记。
- 数据夹具：`tools/window-probe/fixtures/desktop.json` 提供一整套假数据（进程/服务/硬件/更新），测试通过 `data` 控制替换任意回答；历史页的夹具由 `fixtures/history.mjs` 生成，`pnpm test` 核对提交物与生成结果一致；夹具按宿主回答类型严格解码，字段错/宿主不会给的字段直接拒绝（`ui-control-refused`），防止测试数据出现应用真实不会有的状态。
- 运行隔离：`--test` 实例不接收系统指针、不抢焦点、不写真实历史；所有会改机器的脚本开头 `requireDisposable()`，只在 CI/实验 VM 跑。
- 输出目录、结果字段、截图 1px 边框、DPI/逻辑像素、窗口尺寸等都有文档（`verification.md`/`probe.md`/`test-controls.md` 是"完整清单，不是示例"）。

### 5.2 bilidd（Tauri 2）该怎么适配

**先修一个方向性判断**：Argus 的探针是"外部进程 + Win32 + WGC + 自绘 UI"的产物；bilidd 的界面是 WebView2 里的 DOM，绝大多数验收不需要 WGC。建议分层：

| 路线 | 驱动 | 截图 | 适合 | 代价/风险 |
|---|---|---|---|---|
| **A. WebdriverIO + `@wdio/tauri-service`（embedded：`tauri-plugin-wdio-webdriver`，仅 test 构建启用）** | W3C WebDriver，跨平台，无需装 msedgedriver | `browser.saveScreenshot()` = WebView 内容（自绘标题栏时就是整个界面） | **主推**：步骤执行、DOM 断言、截图一条链 | 加 test-only 依赖；要确保 release 不启用 |
| B. `tauri-driver` + msedgedriver | W3C | 同上 | 不想加插件时 | Windows 上 msedgedriver 必须与 Edge/WebView2 版本同步，CI 易挂 |
| C. 自写 Rust/Win32 探针（Argus 式；WGC `CreateForWindow`） | stdin JSON + 应用内 test bridge | 原生窗口整帧（含系统边框/多窗口） | 将来要抓原生装饰/多窗口/录制帧 | 开发量最大；**WebView2 用 `PrintWindow` 往往空白，别学 Argus 的兜底** |
| D. CDP（`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=…` + Playwright/Puppeteer） | CDP | `Page.captureScreenshot` | 临时调试、无插件快速验证 | 只在 dev/test 开端口 |

**首版落地（A）**：
- 测试模式下用 `WebView2` 自身截图：custom titlebar 是 DOM，所以 `saveScreenshot` 能覆盖整个可见界面；不需要额外 Rust 代码。若以后要抓原生边框/系统对话框，再加 C（WGC 只按 HWND 抓自己窗口）。
- 步骤执行器照 Argus 的 schema 写 `scripts/ui-run.mjs`：`about/window/run{env,data,settings}/steps[]`；`control` → `browser.execute()` 调 test bridge 或直接 WDIO 操作；`inspect` → `browser.execute(() => window.__BILIDD_TEST__.inspect(label))`；`expect` 点分路径断言；`capture` → `browser.saveScreenshot(path)`；`settle` → 前端 bridge 的 `settle()`（见下）。
- **test bridge**（只在 `--test`/test 构建暴露）：`page(name)`、`theme(mode)`、`motion(on|off)`、`data(partial)`、`pref(key,value)`、`inspect(label) → {layout,columns,menu,state,animations}`、`settle() → Promise`。所有"业务动作"仍走真实 Tauri command 与真实状态机（切页/排序/取消都调用生产代码），bridge 只做状态驱动与读取——这点对齐 Argus 的测试控制设计（模拟数据走正常入口，不另开旁路）。
- **settle 的 Web 版**：等 `document.fonts.ready` + 连续两帧 `requestAnimationFrame` + 无在途 invoke/事件队列（前端维护 pending 计数）+ 无进行中的 CSS transition/动画（`document.getAnimations()` 里 `playState==="running"` 为空；测试默认 `data-motion=off`）。上限 5s，超时记 `unsettled` 而不是失败。
- **隔离**（Tauri 特有，必须处理）：
  1. Tauri 的 identifier 编译期固定，不能像 Argus 那样换 `--identifier`。做法：GUI 在 `tauri::Builder` 之前解析 `--data-dir <path>` / `BILIDD_DATA_DIR`，覆盖 app config/data 根；**WebView2 用户数据目录**用 `WebviewWindowBuilder::data_directory(tmp)`（Windows）指向测试目录，避免污染真实 localStorage/缓存、也避免和已安装实例抢文件。
  2. 测试模式禁用单实例锁，否则第二个测试实例会转交给第一个。
  3. 跑的是复制到输出目录的可执行文件（避免构建中被替换/被占用），结束后删目录；日志先复制到输出目录。
  4. 不用 `--hidden` 完全隐藏 WebView2（隐藏后 WebView2 可能暂停渲染导致截图空白）：测试窗口应"显示在最底层、不激活"，而不是不可见。
- **不抢焦点**：创建窗口 `visible:false` → 在 setup 里 `SetWindowPos(hwnd, HWND_BOTTOM, 0,0,0,0, SWP_SHOWWINDOW|SWP_NOACTIVATE)` + `WS_EX_NOACTIVATE`；Node 侧每 50ms 轮询前台 PID（一个几十行的 `win-helper.exe`：`GetForegroundWindow` + `GetWindowThreadProcessId` 即可，也可用 PowerShell 但启动慢）。前台落到测试进程 → 该次结果作废。**不要用 EnableWindow(false) 封窗口**（WebDriver 的输入依赖 WebView2 内部通道，封窗可能反而挡住输入，且没必要——不激活+NOACTIVATE 已足够）。
- **像素对照**：照 Argus 的"金标准"流程自己做（行为可借鉴，代码自己写）：
  1. 改动前用步骤文件跑一次 → 基准目录；
  2. 改动后再跑（不同标签）；
  3. `node scripts/compare-shots.mjs <新> <旧> [旧…] [--tolerance N] [--only …]`，自己实现 PNG 解码（Node 内置 `zlib.inflateSync` + filter 还原，~60 行，零依赖）与差异统计（差异像素/最大通道差/包围盒）。同一构建两次也可能差（字体栅格、亚像素、光标），所以接受多次旧运行、可选容差；测试默认关动画、指针移出、数据固定，把噪声压到最小。
- **CI 映射**：`scripts/verify.mjs` 照抄思路（自己写规则）：`crates/ui-logic/**` → `cargo test -p ui-logic`；`crates/gui/src/**` → `cargo test -p gui` + 相关步骤；`frontend/src/**` → `node scripts/gen-theme.mjs --check` + 相关步骤；`resources/theme.json|locales/**` → 生成检查/`i18n` 检查；**没被任何规则覆盖的步骤文件让 CI 失败**。
- **夹具**：`fixtures/tasks.json`（排队/下载中/暂停/合并/完成/失败、未知总量、批量组）、`fixtures/batch.json`；`--fixture` 时后端不登录、不发真实请求，用定时器按固定节奏推 `progress/batch/tasks` 事件，前端走真实事件路径；夹具字段用 ui-logic 的视图模型类型严格解码（字段错直接拒绝并让脚本失败），生成类夹具（如批量列表）放生成脚本 + 测试核对（Argus 的 `history.mjs` 模式）。
- **回放/录制**：首版不做帧录制；需要动画中间帧时用 CDP screencast 或 WAAPI 暂停在指定时刻（比 Argus 的 WGC 录制省很多）。

**不要照抄的部分**：`PrintWindow` 兜底（WebView2 常空白）、按窗口类名找窗口（Tauri 类名/标题随配置变，按 PID + 标题/`tauri://` 更稳）、`ui-smoke.mjs` 那种针对 Argus 图表/托盘/任务栏的深度检查（bilidd 没有对应物，写"页面全扫 + 主题/语言/最小尺寸"版即可）、Windows 专用前台/时钟钩子（首版不需要）。

### 5.3 最小落地清单（建议 G5 前完成）

1. `scripts/ui-run.mjs` + `steps/` 3 个文件：`tasks-page.json`（任务表各状态/排序/冻结/搜索）、`download-page.json`（链接→预览→质量选择）、`settings-login.json`（设置项/登录二维码占位）。
2. `scripts/compare-shots.mjs` + PNG 解码 + 结果 JSON（字段对齐 Argus：`inspections/captures/unsettled/failures/events`）。
3. test bridge + `--test --data-dir --fixture` + 单实例锁关闭 + WebView2 数据目录隔离 + 前台监视。
4. `scripts/gen-theme.mjs --check`、`scripts/i18n-check.mjs`（键/占位符/未翻译中文）、`scripts/verify.mjs`。
5. 一条 `about` 必填约束 + `known-failures.json` 机制（几行代码，防"失败被无视"）。
6. 可选：`axe-core` 一页一跑（语义/对比度），比 Argus 靠 UIAutomation 手工核对更好补。

---

## 6. 动效与可访问性

### 6.1 Argus 怎么做

- **系统"减少动画"+ 应用偏好三态**：`src-gpui/src/shell.rs:215-226` 用 `SystemParametersInfo(SPI_GETCLIENTAREAANIMATION)` 读系统设置；偏好用 `Option<bool>`：`motion.ui`/`motion.window`，`None`=跟随系统（`charts.rs:1911-1927`）。设置页三项动画独立（窗口过渡/界面动画/曲线动画），默认都跟随 Windows（`docs/guide/settings/animation.md`）。
- **关闭后直接切换**：所有动画处都先判 `cx.reduce_motion()`（全仓几十处：对话框框架、菜单、提示、列宽滑动、页面切换、滚动淡入等）；关闭时零时长、无过渡。
- **过渡从当前位置继续**：对话框首次测量完成前透明、测得后从 96% 放大 250ms/淡入 83ms；**关闭时从当时的尺寸和透明度开始**（不是从 100%），中途反向从当前值继续（`docs/architecture/frontend.md#对话框与输入`；`dialogs/presence.rs` 的 `ENTER_SCALE:250ms`/`EXIT_SCALE:167ms`）。页面切换 250ms 只滑入不淡入；菜单/子菜单关闭直接消失；下拉打开 167ms 裁剪展开、关闭 83ms 匀速收起。
- **不做循环动效**：图标只在悬停/换图标时做一次性整体变换，结束回到静止（`src-gpui/AGENTS.md`「约束」：旋转后栅格更模糊，不做循环）。
- **可访问性**：自定义绘制文字在 prepaint 调 `report_a11y_text`；占位/测宽文字隐藏；重复视觉文字用 `new_inaccessible`；用 PowerShell UIAutomation 遍历测试实例窗口核对辅助功能树（`src-gpui/AGENTS.md`「文字、图标与浮层」）；辅助技术读取时表格行改由组件绘制以保证名称完整（`docs/architecture/frontend.md#辅助技术`）。

### 6.2 bilidd 该怎么适配

- **CSS transition 天然"从当前位置"**：对 `width/opacity/transform` 做 transition，中途反向会自动从当前计算值插值，正好满足 Argus 的要求；不要用 keyframes 实现可反向的状态（会从 0% 重播）。对话框用原生 `<dialog>` + `@starting-style` + `transition-behavior: allow-discrete`，关闭时移除前等 `transitionend`（或 167ms 兜底）；用户快速开关时因为 transition 从当前值继续，不会跳。
- **三态偏好**：`data-motion="on|off"`（默认跟随系统）；CSS：

~~~css
@media (prefers-reduced-motion: reduce) {
  :root { --motion-fast: 0ms; --motion-normal: 0ms; --motion-slow: 0ms; }
}
html[data-motion="off"] { --motion-fast: 0ms; --motion-normal: 0ms; --motion-slow: 0ms; }
~~~

所有时长只引用变量（生成自 theme.json 的 `motion` 块），禁止组件里写死 `ms`。设置项：动画（跟随系统/开/关）；测试在 `data-motion="off"` 下截图，另开一步验证"关掉后 `getComputedStyle` 的 transition-duration 为 0s、对话框立即可见"。
- **无循环动画**：进度条只按真实进度更新（可短 transition），状态点不呼吸闪烁；加载用轻量骨架（静态或 1 次淡入）。Argus 的"一次性动效"原则直接沿用。
- **可访问性（Web 反而省事）**：真实 `<button>/<table>/<input>/<dialog>`，表头 `aria-sort`，行 `aria-selected`，进度 `role="progressbar"` + `aria-valuenow`，状态变化用 `aria-live="polite"` 的单独区域（合并播报，不随进度刷屏）；焦点用 `:focus-visible` + token 焦点环；快捷键可在设置页查看（Argus 有 `resources/hotkey-table.json` 驱动快捷键表，bilidd 可类似）；测试加 axe 自动检查（serious/critical 为零）+ 键盘走查（Tab 顺序、Esc 关对话框、方向键表格导航）。
- **测试配合**：步骤默认 `data-motion=off`；动画专项步骤检查开关状态与最终画面，不在动画中途截图（Argus 对"要在动画中途截图"的步骤才 ` "settle": false`）。

---

## 7. NSIS 安装器选项页（P3，先记录）

### 7.1 Argus 怎么做

- **模板**：`packaging/windows/installer-template.nsi` 是 Tauri NSIS 模板的 `{{占位符}}` 版（文件顶部 `!define PRODUCTNAME/…`，`packaging/windows/LICENSE-TAURI-*` 是派生说明）。Argus 把内置向导页替换成自绘页：`Page custom ArgusPageMain ArgusPageMainLeave`、进度页仍用 `MUI_PAGE_INSTFILES` 但改样式、`Page custom ArgusPageFinish …`，**不插入** welcome/license/installmode/directory 页（`installer-template.nsi:148-174`）；卸载同理（确认页/进度页/完成页，`180-194`）。
- **页面实现**：`installer-ui.nsh` 用 `nsDialogs::Create` 建页，所有控件带自绘主题（`ARGUS_TEXT/ARGUS_LABEL/ARGUS_BUTTON/ARGUS_CHECK` 等窗口样式常量、`ArgusPaint` 宏按角色刷底色、`ArgusScale` 按窗口 DPI 缩放、`SetWindowTheme(..., "DarkMode_Explorer")` 支持深色）；复选框不是原生带字控件，而是"16×18 的按钮 + 独立文字标签"，点标签也切换（`ArgusCheck` 宏，`installer-ui.nsh:222-243`；切换函数 `543-556`）。
- **选项页读取**：每个自定义页有 `…Leave` 函数，进页时初始化、离开时把选择写到全局变量，供 `Section` 或 `NSIS_HOOK_*` 使用。例子：安装页显示版本/升级/重装、安装位置、"开始菜单分组"页；完成页有一个"创建桌面快捷方式"复选框（默认勾选，`851-859`）；卸载确认页有"删除应用数据"复选框（默认不勾，`863-889`）；被动模式 `/P` 和静默 `/S` 直接 `Abort` 跳过自定义页（`644`/`819`/`864`）。
- **静默/被动**：`GetOptions $CMDLINE "/P"` 设 `$PassiveMode`（`installer-template.nsi:242-257`）；静默时安装区自动勾桌面快捷方式、自动关闭进度页（`414-428`）；降级检查在 silent/passive/update 下用 `$PLUGINSDIR` 里的自身 `--argus-compare-version` 完成（`291-317`）。
- **单文件安装**：资源都用 `include_str!` 编进 exe，安装区只复制一个 `argus.exe`，复制走 `$PLUGINSDIR` 里的自身 helper（`--argus-installer-copy`，处理文件夹 ACL/占用/重试；`installer-template.nsi:321-360`）；安装后钩子用 exe 的 `--argus-close-copies`/`--argus-service-refresh`/`--argus-refresh-icons` 等子命令完成系统收尾（`installer-hooks.nsh` 的 `NSIS_HOOK_POSTINSTALL/PREUNINSTALL`，`installer-template.nsi:421-423`）。
- **文案**：各语言 `locales/<tag>/installer.json`；`scripts/bundle.mjs:127` 在打包目录生成 `installer-locales.nsh`（`installer-locales.mjs` 把 JSON 转 `LangString`），脚本里通过 `ARGUS_TEXT` 宏引用（`packaging/AGENTS.md`）。
- **验收纪律**：安装器**绝不在开发机运行**（会覆盖已装的卸载项/快捷方式，`AGENTS.md`/`packaging/AGENTS.md`）；静默安装/卸载在一次性 VM 或 CI 跑（`scripts/upgrade-smoke.mjs`/`uninstall-smoke.mjs` 开头 `requireDisposable()`）；卸载钩子的分支用替换注册表项/路径的测试包在 scratchpad 验证。
- **代价**：安装器视觉完全重写很贵，而且调色板是手抄的 NSIS 常量（会漂移）；对 bilidd 不值得。

### 7.2 bilidd 的 ffmpeg 选项页（P3）适配

**目标**：安装时让用户选"是否自带 ffmpeg"，选自带就把打包的 `ffmpeg.exe` 释放到应用目录（现有 mux 定位顺序 bundled→PATH→自定义 命中 bundled）；不选就只检测 PATH 并给指引。

**做法（用 Tauri 上游模板，按 Tauri 的 MIT/Apache-2.0 许可，不抄 Argus 自绘 UI）**：

1. `tauri.conf.json > bundle > windows > nsis.template` 指向自己的模板（从 Tauri 仓库复制默认 NSIS 模板，MIT/Apache-2.0），保留默认向导页，只**加一页**：
   - 在目录页之后、进度页之前插入 `Page custom BiliddFfmpegPage BiliddFfmpegPageLeave`；
   - 页面用 `nsDialogs`：一个复选框"附带 ffmpeg（约 xx MB）"+ 说明文字（检测结果：`未检测到 ffmpeg，建议附带` / `已检测到 <path>，可不附带`）+ 许可证链接；复选框用原生 `NSD_CreateCheckbox`（不学 Argus 自绘，够用且可访问）。
   - `…Leave` 里把选择存到 `$BiliddBundleFfmpeg`；`Section` 里判断选择为 1 时再 `File` 拷贝 `ffmpeg.exe` + 许可证文件到 `$INSTDIR\ffmpeg\`。
2. **默认值检测**：进页前 `SearchPath $0 "ffmpeg.exe"` 或在 `PATH` 里找；没找到默认勾选，找到默认不勾（让用户知道现状）；页面显示探测到的路径。
3. **静默/被动/更新**：`/S`、`/P`、Tauri updater 的 `/UPDATE` 时 `Abort` 跳过页面，默认值取"升级前标记"；没有标记时静默默认**附带**（离线可用最稳），并提供命令行开关（如 `/NOFFMPEG`）。升级时读旧标记/文件存在性，保留用户上次选择，别在更新时静默删/加 ffmpeg。
4. **记录选择的单一事实**：安装区写 `$INSTDIR\ffmpeg.bundled`（或注册表 `HKCU\Software\bilidd\ffmpegBundled`），GUI 启动时按"文件存在 + 可执行（`ffmpeg -version` 返回 0）"判定 bundled 级，再走现有三级定位；设置页继续显示 bundled/PATH/自定义/缺失 并允许改。不要只信注册表（用户可能手工删目录）。
5. **卸载/回滚**：确认卸载器删掉 `$INSTDIR\ffmpeg` 与标记；`uninstall-smoke` 覆盖"带/不带选项安装→卸载"两种；升级 smoke 覆盖"上次勾选/上次不勾选"两种。
6. **许可证**：捆绑 ffmpeg 按构建（LGPL/GPL）附 `LICENSE/COPYING`、来源与（GPL 时）源码获取方式，写进第三方声明文件并由脚本在 CI 校验（Argus 用 `scripts/notices.mjs --check`，bilidd 可照做）；优先选 LGPL 构建。bundled 目录里放 `LICENSE.txt`，安装页给链接。
7. **不做的**：不重写整个安装器、不做自绘深色向导、不把 ffmpeg 打进主 exe（体积/更新粒度）。

---

## 8. 对 GUI设计.md 的修正与待 lead 决策

### 8.1 修正项（按原文小节）

| # | 原文 | 问题 | 建议 |
|---|---|---|---|
| R1 | §4 `ui-logic` 包含"紧凑级别按可用宽度收文字为图标" | 响应式是视图层的事，放进纯逻辑 crate 会逼着测布局 | 移到前端 CSS（容器查询）；ui-logic 只给列目录的默认/最小宽 |
| R2 | §4 "排序期间行位置不动" 只有一句 | 没说触发条件与实现位置 | 明确 hold 触发集合（指针在列表/菜单或对话框打开/偏好）、上一序映射、新行插前驱后、order 由后端算 |
| R3 | §6 令牌结构 | 没提 motion 放置、状态色、焦点环、进度色；容易学 Argus 把过渡塞进颜色表 | 独立 `motion` 块；补 `status-*`/`progress-track`/`focus-ring`；浅深键集合一致检查 |
| R4 | §6 "前端用 CSS custom properties 注入" | 运行时注入会闪、难测 | 构建期生成 CSS/TS + `--check`；主题切换用 `data-theme` |
| R5 | §8 验收用 Windows.Graphics.Capture + 步骤截图 | 对 Tauri/WebView2 过重，且 PrintWindow 兜底不适用 | 主推 WebdriverIO(embedded)+saveScreenshot+自写 compare-shots；WGC 仅将来抓原生 chrome；Tauri identifier 固定 → `--data-dir`/WebView2 `data_directory` 隔离 |
| R6 | §5 最小客户区未定 | 不能照抄 309×312（那是只有一张表+搜索的任务管理器） | 建议 640×480，实测定稿；1024×768 CI + 125/150% 下检查 |
| R7 | §5 标题栏/导航"参考 Argus 骨架" | 没提自绘标题栏会丢 snap layouts、拖动区规则 | 自绘 + 显式任务：`data-tauri-drag-region`、HTMAXBUTTON/snap 插件、双击最大化、边缘缩放；caption 46×32 |
| R8 | §1/§4 "重逻辑在 Rust、前端薄渲染" | 清晰，但需补充"前端拥有指针/冻结/响应式" | 业务语义（格式/排序/进度/状态）在 Rust；交互状态与 CSS 在前端 |
| R9 | §2 `crates/gui/resources/locales` | 文案应给前端（Web 侧需要运行时切换） | locales 放 `frontend/src/locales`（Vite glob），Rust 只放后端错误码；zh-CN 源 + 键检查脚本 |
| R10 | §3 IPC 契约 | 没有可测试性入口（夹具/测试控制） | 加 `--test/--fixture/--data-dir`、test bridge、夹具事件泵；contract 里给测试专用 `TestControl` 类型（仅 test feature） |

### 8.2 待 lead 决策

| # | 决策 | 我的建议 |
|---|---|---|
| D1 | ui-logic 依赖边界（只依赖 contract 是否可以） | 可以；`StoredTask`→DTO 映射放 GUI 后端；用脚本锁 `cargo metadata` 白名单 |
| D2 | order 在后端算还是前端算 | 后端用 ui-logic 算行与 order，前端只决定"何时采用"（指针/菜单状态在前端） |
| D3 | 验收栈 | WebdriverIO + `@wdio/tauri-service` embedded + 自写 steps/compare；首版不写 Win32 探针 |
| D4 | 标题栏自绘 vs 原生 | 自绘（产品观感），单独列 snap layouts/WM_NCHITTEST 任务；可先用插件，G5 前补测 |
| D5 | 令牌管线 | 构建期 JSON→CSS/TS + `--check`；Rust 不解析主题 |
| D6 | 窗口尺寸 | 默认 1000×700，最小 640×480；实测定稿 |
| D7 | ffmpeg 安装选项默认 | 交互式：PATH 未找到→默认勾选；静默：默认勾选（可 `/NOFFMPEG`）；升级保留上次选择 |
| D8 | 多语言范围 | 首版仅 zh-CN，但键/命名空间/复数结构按 Argus 预留；把 `i18n-check` 脚本先建起来 |

---

## 9. 证据索引（主要文件）

- 纯逻辑 crate：`crates/argus-view-logic/src/{lib,columns,selection,visibility,views,page,prefs,collation,units,value_format}.rs`、`Cargo.toml`；界面转发：`src-gpui/src/frontend/{model,columns,prefs,units}.rs`；跨平台门控：`scripts/lib/verify.mjs:16-18`；模块环基线：`scripts/module-cycles.json`。
- 设置/偏好：`crates/argus-app/src/settings/store.rs:180-200`（剔默认）、`settings.rs:1-10`；`crates/argus-app/src/preferences.rs:1-3,59`（值与窗口分键）。
- 令牌：`resources/theme.json`、`resources/motion.json`、`resources/app.json`；消费 `src-gpui/src/frontend/theme.rs:88-97,104-205,206-297,329-334,353-427,428,604-612`、`frontend/motion.rs:77-103`、`crates/argus-app/src/config.rs:75`、`src-gpui/src/lib.rs:107`、`src-gpui/src/frontend.rs:826-829`。
- 骨架：`docs/design/window.md`（标题栏/页面栏紧凑/最小尺寸/浮层）、`docs/architecture/frontend.md`（缩放排版/窄窗口/状态栏/提示）、`src-gpui/src/frontend/{caption,layout}.rs`（48/46×32/搜索 30%/紧凑级/侧栏）、`resources/app.json` 窗口值。
- 列表：`src-gpui/src/frontend/tables/rows.rs:15-41,123-150`、`tables/view.rs:635-694`、`crates/argus-view-logic/src/model/process_rows.rs:69-99`、`docs/architecture/frontend.md`（悬停提示/菜单/偏好键表）。
- 验收：`tools/window-probe/{AGENTS.md,src/windows.rs,src/main.rs}`、`scripts/{ui-shots,ui-steps,compare-shots,ui-smoke}.mjs`、`scripts/lib/{owned-test,window-probe,capture-pixels,verify}.mjs`、`tools/window-probe/{steps,fixtures,known-failures.json}`、`docs/development/gpui/{verification,probe,test-controls}.md`、`scripts/lib/verify.mjs:26-95,202-213`。
- 动效/可访问性：`src-gpui/src/shell.rs:215-226`、`src-gpui/src/frontend/charts.rs:1911-1927`、`pages.rs:577-602`、`docs/guide/settings/animation.md`、`docs/architecture/frontend.md#对话框与输入`、`docs/design/window.md`、`src-gpui/AGENTS.md`。
- 安装器：`packaging/windows/{installer-template,installer-ui,installer-hooks}.nsh/nsi`、`scripts/bundle.mjs:120-140`、`scripts/lib/installer-locales.mjs`、`locales/<tag>/installer.json`、`packaging/AGENTS.md`。
- Tauri 参考（外部）：WebDriver 测试 https://v2.tauri.app/develop/tests/webdriver/ ；WebdriverIO Tauri service https://webdriver.io/docs/desktop-testing/tauri/ ；自定义标题栏 https://v2.tauri.app/learn/window-customization/ ；snap layouts 问题与插件（`tauri-plugin-frame`/`tauri-plugin-snap-layout` 的 crate 文档）；WebView2 `CapturePreview`/`data_directory` 说明（Tauri/wry 讨论与 Windows 组件文档）。

> 备注：Argus 的 AGPL 只约束其代码；本报告的做法描述不构成代码移植。bilidd 侧实现（NSIS 模板、PNG 比较、探针）应自己写或取 MIT/Apache 上游（Tauri 模板），并在交付前补第三方声明。
