# 两个带 GUI 的 B 站下载器考察（bilidowndown / stanzhai-bilidown）

> 考察对象：`D:/Projects/BiliDDown/references/bilidowndown`（iuroc/bilidown，Apache-2.0 仓库、client 包 ISC）与 `D:/Projects/BiliDDown/references/stanzhai-bilidown`（GPL-3.0，Bili23-Downloader 的 Rust+gpui-kit 重写）。
> 方式：**全程只读**（read/grep/目录列举），未修改参考项目；只写本报告。两项目都只借产品与交互设计，不拷贝代码；stanzhai 为 GPL-3.0，连"看起来像代码"的片段也不搬。
> 定位差异：bilidowndown 是 **Go 后端 + 浏览器 web 前端 + 托盘**的"服务器型下载器"；stanzhai 是**原生桌面下载器**（15 类解析、批量、命名引擎、断点续传、托盘、通知、MCP，功能面接近商业软件）。bilidd 是 Tauri 2 + Vue 3 的下载器，前者与我们的 **Web 前端下载流**最接近，后者与我们的**产品完整度与任务管理**最接近。
> 限制：bilidowndown 仓库自带一张五屏截图（`docs/2024-11-05_090604.png`，1394×3576，含登录/解析/批量/任务/设置）；stanzhai 仓库无截图，视觉判断来自 README、ADR、theme/defaults 与 UI 代码结构。

## 0. 速览

| 维度 | bilidowndown | stanzhai-bilidown | 对 bilidd 的含义 |
| --- | --- | --- | --- |
| 技术/形态 | Go + SQLite + Bootstrap 5 + VanJS + vanjs-router + plyr；系统浏览器打开 `127.0.0.1:8098`；systray 托盘 | Rust + gpui-kit（GPUI 原生渲染）+ tray-icon/muda + tokio/reqwest | 两者都不是 Tauri，但**下载流与任务呈现**可直接映射到 Vue |
| 许可证 | 仓库 Apache-2.0，client 包 ISC | GPL-3.0（gpui-kit 本身 Apache-2.0，但整包 GPL） | 设计可借、代码不拷 |
| 视觉 | Bootstrap 5 默认观感：顶部文字 nav、单列 container、大量 `card shadow-sm`、绿/蓝语义色、**无深色主题** | gpui-kit 原生控件（shadcn 风，非 Fluent 像素克隆）+ Light/Dark/Auto + 可配强调色（默认青 teal `#009FAA`）+ 缩放 | 用组件库默认观感 + **B站蓝定制**，不做 Fluent 克隆；深色必须有 |
| 导航 | 顶部 4 个文字 tab：视频解析/任务列表/设置中心/扫码登录；**未登录时其它三页从 nav 隐藏**（登录门禁） | 60px 图标轨道 4 项（解析/下载/收藏/设置，图标上文字下 10px）+ **底部固定登录/账号入口** + 26px 登录状态页脚；设置页内再分 7 页 | 4 屏扁平 + 窄图标轨道 + 账号常驻底部；**不要登录门禁** |
| 下载流 | 链接 → 解析卡（封面/UP/字段/描述）→ 分集卡片多选 → **批量解析弹窗**（逐条画质下拉 + 全局限流/编码/Hi-Res）→ POST 批量入队 | 链接 → 解析树（三态复选、多P/合集/番剧）→ **下载选项对话框**（4 页签 + 底部彩色预览条 + 命名实时预览）→ 确认才入队并跳任务页 | 取 bilidd 单页预览 + 批量清单的折中：清单行内覆盖画质（bilidowndown 优点）+ 命名预览与确认门禁（stanzhai 优点） |
| 任务 | list-group 行：A/V 徽标 + 文件名 + 状态文案 + 5px 进度条；**1s 全量轮询**；无暂停/恢复/取消/重试/失败原因/排序/筛选；删除直接删文件不确认；重启未完成任务一律标 error | 两个胶囊页签（正在下载 n / 已完成 n）+ 工具条（全部开始/暂停/排序/日志/清空）+ 行内封面 + 进度 + 140px 状态列 + 随状态变化操作按钮（开始/暂停/重试/重新下载/打开目录/删除）+ 12 种状态文案 + 自动重试倒计时 | bilidd 任务页应"stanzhai 的行结构 + bilidowndown 缺的控制面"，并补批量组聚合 |
| 设置 | **只有下载目录一行** + 关闭软件/退出登录；字段白名单只有 `download_folder` | 7 页 × 50+ 行，分组卡片"标题+说明+右控件"，即时写盘无确定键 | 取 stanzhai 的分组卡版式，行数压到 15–20；目录行三件套 |
| 登录 | 独立页（非弹窗）：256px 二维码 + 1s 轮询 + 120s 刷新；无 Cookie 兜底、无账号信息、无短信 | 模态 760 宽：左 QR 160×160 + 三态文案/1s 轮询，右短信（CID/60s 倒计时/GeeTest webview）+ Cookie 子对话框；成功自动关窗并刷新 uname；匿名也能用 | QR 固定白卡 + 三态 + 1s 轮询 + Cookie 兜底；不做短信/GeeTest、不做门禁 |
| 托盘 | systray：打开主界面/项目主页/退出；每次打开浏览器；无单实例/通知/自启 | 托盘 Show/Exit + 左键恢复；单实例互斥+唤醒；完成通知可开（默认关）；窗口状态记忆 | 首版按 GUI设计.md 不做托盘；将来照 stanzhai 的最小菜单 |
| ffmpeg | 启动时找不到就打印提示并**卡住不启动** | 三来源（bundled/PATH/custom）+ 设置页显示 | 设置页显示来源状态；缺失不阻塞启动 |

---

## 1. bilidowndown（iuroc/bilidown）

### 1.0 许可证与定位

- 仓库根 `LICENSE` 为 **Apache License 2.0**；`client/package.json` 的 `license` 字段是 **ISC**。设计参考无传染问题，但本报告仍只记设计。
- 它是"下载服务器 + 浏览器 UI"：`server/main.go:33` 起 `systray.Run`，`main.go:45-49` 起 HTTP 服务后 1s 调系统浏览器打开；前端由 Go 二进制 `static/` 内嵌（vite 构建到 `server/static`，`client/vite.config.ts:11-14`）。**没有桌面窗口、没有标题栏、没有窗口状态**——它给 bilidd 的价值是"下载器 Web 前端的信息架构"，而不是桌面观感。

### 1.1 视觉风格

- **Bootstrap 5 默认外观**，几乎零定制：`client/index.ts:11-12` 引 `bootstrap.min.css` + 51 行 `index.scss`（只改了分集卡 hover/选中、删除图标 hover 变红、`word-break: break-all`）。全站结构是 `container py-4 vstack gap-4`（`index.ts:20`）。
- 配色 = Bootstrap 语义色直接当产品色：解析按钮/保存按钮 **success 绿**，开始下载 **primary 蓝**，全不选 **warning 黄**，错误 **danger 红**；分集卡选中也是绿色半透明底（`videoItemList.ts:81` `bg-success bg-opacity-10`，`scss/index.scss:11-38`）。绿色同时表示"成功/可解析/已选"，语义混用。
- 表面：几乎每块都是 `card border-2 shadow-sm`（`videoInfoCard.ts:22`），信息区用 `input-group-sm` + `form-control bg-white disabled` 伪装只读字段（`videoInfoCard.ts:184-196`）——大量边框与阴影堆叠，视觉噪点多。
- 没有深色主题（未用 Bootstrap 5.3 的 `data-bs-theme`，无切换）。截图 `docs/2024-11-05_090604.png` 五屏拼图印证：白底、蓝绿按钮、灰卡片。
- 排版：`fs-4/fw-bold` 标题、`fs-1` 登录大标题、`small text-secondary` 次要信息；分集卡用 `col-xxl-3 col-lg-4 col-md-6` 栅格卡片墙（窄窗单列）。**无等宽数字**，进度百分比刷新会抖。

**结论**：能用、信息齐，但没有产品辨识度，且"卡片墙 + 到处 shadow"不适合下载器高频任务界面。bilidd 不要继承这套"Bootstrap 默认 = 视觉"。

### 1.2 导航结构

- **顶部文字标签**（`header.ts:8-23`）：`Bilidown` 品牌 + `nav nav-underline` 四项：视频解析 `#/work`、任务列表 `#/task`、设置中心 `#/setting`、扫码登录 `#/login`；当前项由 hash 第一段算 `active`。
- **登录门禁**：未登录时前三个 nav item `hidden: () => !GLOBAL_HAS_LOGIN.val`，只显示"扫码登录"；`mixin.ts:39-56` 的 `checkLogin()` 在每个路由 `onFirst` 里请求 `/api/checkLogin`，失败 `goto('login')`。即**没登录连界面都没有**，登录是硬门槛。
- 路由：vanjs-router，`index.ts:17` `redirect('home','work')` 默认进"视频解析"；页面容器一次性挂载（`index.ts:19-26`），路由 Loader 会重建内容；错误的视频参数会 `goto('work')` 回退。
- **有趣的空态设计**：打开解析页且 URL 为空/无参数时，**随机取一条热门视频并自动解析**（`work/index.ts:93-96` `getPopularVideoBvIds()` 后随机挑一个），于是首屏永远有内容可看；代价是每次打开都打一次热门接口、内容不可预期，且 `history.replaceState` 不写路由（`work/index.ts:22` 注释明确这是有意的）。这是"避免空屏"的巧思，但 bilidd 有解析历史，**用最近解析列表做空态更稳**，不必随机拉热门（风控/可预期性）。

**结论**：顶部文字 tab 用在小窗口桌面 app 上会挤；登录门禁对下载器是硬伤（匿名可下是 B 站下载器的常态能力，stanzhai 就支持匿名 session）。bilidd 用侧/轨导航 + 登录非阻塞。

### 1.3 下载流 UX（详细）

**入口 → 解析（单视频/番剧/合集/收藏夹）**

1. 输入：Bootstrap `form-floating` 浮动标签输入框 + 右侧"解析视频"按钮；按 **Enter 触发**（`inputBox.ts:23-25`，监听 `keyup`，**没有 IME 判断**——中文输入法回车选词会误触发，正是 modern-web-guidance 要求的 `isComposing` 坑）。
2. 链接预处理（`inputBox.ts:45-55`）：先 `handleB23()` 展开 `b23.tv` 短链（含 ep/ss 特判），再 `handleSeasonsArchivesList()` 把"UP 主合集链接"转成首个 BV；然后 `checkURL()` 正则识别 `BV/av?/ep|ss/favlist fid/medialist ml`（`work/mixin.ts:146-166`）。**"链接归一化在解析前完成"**这一点值得照做（bilidd 的 `resolve_preview` 也该在 Rust 侧吸收 b23/合集）。
3. 解析结果卡（`videoInfoCard.ts`）：`card-header` 标题外链 B 站；正文左封面（悬停叠 UP 主头像）+ 右字段网格：发布者/制作信息、发布时间、分辨率、时长、集数（番剧换成状态/地区/标签）、描述（`max-height:300px` 滚动）。输入非法时 Bootstrap `is-invalid` + `invalid-feedback`。
4. 分集选择（`videoItemList.ts`）：多 part/多 section 时出 `nav-underline` section tabs + 卡片网格多选；顶部"全选/取消全选 (n/m)" + "解析选中项目"按钮（`videoItemList.ts:53-66`）。单 P 视频也要走"选中→解析选中项目"这一步。
5. **批量解析弹窗**（`parseModal.ts`）：标题按进度在"批量解析/批量下载"间切换；`PQueue({concurrency:10})` 并发取 playurl（`parseModal.ts:108`），上方"正在解析，剩余 N 项"+条纹动画进度条，失败项汇总成 disabled 列表（`以下 N 个视频解析失败`）。
6. 解析完成的清单（`parseModal.ts:196-250`）：每行 = 复选框 + 序号/标题（badge）+ **单行画质下拉**（`dropdown-toggle` 显示当前档位，展开是 `videoFormatMap` 全档位）；行点击=切换选中。
7. 底部工具条（`parseModal.ts:252-310`）："已选择 (n/m) 项" + **全局**下载类型 select（音视频合并/仅音频/仅视频）+ 编码 select（HEVC/AVC/AV1）+ Hi-Res 复选框 + 取消解析/全选/全不选/开始下载（`selectedCount<=0` 或提交中禁用）。
8. "开始下载"→ `createTask()` POST 一批 `TaskInitData`（含选定画质、音频 URL、编码、类型）→ 关弹窗；**不跳任务页**，任务在后台开跑。文件名在提交时用模板字符串拼（`parseModal.ts:150-171`）：`[合集][序号] 标题 [UP][画质][时长]` 之类，**没有命名模板/目录选择**（目录取设置页全局）。

**评价（对 bilidd）**

- 值得借：① 链接归一化（b23/合集/收藏夹）放在解析前；② **批量清单逐行覆盖画质**（bilidowndown 最实用的一个设计，stanzhai 是全局优先级+每任务对话框，重了）；③ 全局面板只放"类型/编码/音质偏好"三件套；④ 解析失败**显式清单**而不是只 toast；⑤ 解析进度"剩余 N 项"+进度条。
- 不该借：① 单 P 视频也要先"选中分集再解析"，多一步；② 只有解析完才看得到画质，**没有大小/码率预估**（bilidd 的 `resolve_preview` 给了真实档位+估算大小，应保留）；③ 命名硬编码（bilidd 应有模板+实时预览）；④ 无目录/分层选项；⑤ 提交后无"已入队 N 项"反馈/跳转（stanzhai 有 toast+跳任务页，值得对照）。

### 1.4 任务队列呈现

- 任务页（`task/index.ts`）= 单列 `list-group`，无表头。行内容（`task/index.ts:52-166`）：`A/V` 徽标（音频绿/视频蓝）+ 文件名（`标题 + base64(id) + .mp4/.m4a`）+ 状态文案 + 5px 条纹进度条 + 视频/音频/合并三阶段。
- 状态机只有 4 个值：`waiting/running/done/error`；阶段文案靠三个进度字段推断（`task/index.ts:86-96`）：`audioProgress==0→正在下载音频(x%)；videoProgress==0→正在下载视频；否则→正在合并音视频`；进度条颜色随阶段变 primary/success/info（`task/index.ts:100-116`）。**没有"准备中/正在收尾"等阶段，也没有失败原因**（错误只写 `log` 表，行上仅"下载失败"）。
- 生命周期：`onLoad` 拉 `getTaskList(0,360)`（最多 360 条、无分页 UI），随后 **`setInterval(refresh, 1000)`** 轮询 `getActiveTask`，全部 `running` 结束或离开页面就 `clearInterval`（`task/index.ts:184-218`）。轮询用 AbortController 取消上一次（`task/data.ts:4-21`）。
- 行操作：已完成行显示"打开文件位置"（explorer/open/xdg-open）与"删除视频"；**删除直接删文件+删记录，无二次确认**（`task/index.ts:141-157`；服务端 `router/task.go:135-157` 先 `os.Remove` 再删库）。点击行（仅 done）打开 Plyr 模态播放器（`task/playerModal.ts`，视频/音频双元素）。
- **没有的**：暂停/恢复/取消（只有完成或删除）、重试、失败原因、队列顺序/并发调整、排序、筛选、搜索、批量选择、批量暂停/删除、总进度汇总、限速显示。
- 服务端并发写死：`GlobalDownloadSem = NewSemaphore(3)`、`GlobalMergeSem = NewSemaphore(3)`（`server/task/task.go:74-75`），不可配。
- **重启不可恢复**：`main.go:220-226` `initHistoryTask` 把上次 `waiting/running` 全部改成 `error`——没有断点续传概念。bilidd driver 有暂停/续传，**这里必须反着做**。

**对 bilidd**：任务表结构已由 GUI设计.md 定（列 + 行内进度 + 批量组），本项主要验证"bilidowndown 缺什么"：失败原因、重试、暂停恢复、排序筛选、批量控制、并发/限速展示、聚合进度——这些正是 bilidd 的差异化，不能省。

### 1.5 设置页

- 只有"下载目录"一行（`setting/index.ts:18` 字段唯一；`setting/view.ts` 输入框 + 保存按钮），保存时后端 `MkdirAll` 建目录（`router/router.go` saveFields）；另有"关闭软件""退出登录"两个按钮（带 `confirm`）。
- 服务端字段白名单 `AllowSelect/AllowUpdate = ["download_folder"]`（`server/util/field.go:7-13`）——"设置中心"名不副实，是**设置页的反面教材**（叫中心但只有一项）。没有主题/语言/ffmpeg 路径/限速/并发/代理/通知/托盘任何设置。

### 1.6 登录

- 独立**页面**（不是模态）：左二维码（后端 `go-qrcode` 生成 PNG base64 data URL，`router/login.go:16-40`）+ 右侧"扫码登录 / 使用哔哩哔哩 APP 扫码登录"文案与状态（`login/index.ts:20-44`）；**1s 轮询**（`login/index.ts:104-108`）、**120s 刷新二维码**（`login/index.ts:97-101`）；状态文案是把后端 message 做字符串替换（`replace('未扫码','')` 等，`login/index.ts:38`）——脆，不该学。
- 登录成功 `location.href` 重载回解析页；无 Cookie 粘贴兜底、无 uname/头像/大会员、退出登录在设置页、无登录态顶栏展示。
- 登录**阻塞**全部功能（1.2），与 stanzhai 的"匿名可下载"相反。

### 1.7 托盘 / 进程 / 其他

- systray 菜单三项：打开主界面（`urlLocalUnix` 带时间戳参数强制新标签）、Github 项目主页、退出（`main.go:124-151`）；**每次"打开主界面"都是开浏览器**。
- ffmpeg 检测失败时打印提示并 `select{}` 挂起（`main.go:54-60`）——用户看不到 GUI 错误，只在控制台。bilidd 设置页必须给来源状态与指引。
- 无单实例、无完成通知、无自启、无窗口状态；SQLite（field/log/task 三表）通过 `router.go` 串行化。

### 1.8 该借 / 不该借

| 该借（落到 bilidd） | 不该借 |
| --- | --- |
| 链接归一化（b23/合集/收藏夹）在解析前完成 | Bootstrap 默认观感、绿色当选中/成功混用、无深色 |
| 批量清单**逐行覆盖画质**；全局只放类型/编码/音质 | 顶部文字 tab 当页面导航（Web 指南也禁 tab 做页面导航） |
| 解析失败显式清单 + "剩余 N 项"进度 | 登录门禁（未登录不显示其它页） |
| 任务行"三阶段"聚合文案（音频→视频→合并）+ 阶段色 | 1s 全量轮询、重启未完成全标 error、删除不确认 |
| 已完成任务可播放/打开位置、设置页目录行 | 设置中心只有一行；ffmpeg 缺失阻塞启动；托盘只开浏览器 |
| 空态给内容（但改用"最近解析"而非随机热门） | 无暂停/重试/失败原因/批量/排序/筛选 |

---

## 2. stanzhai-bilidown（Rust + gpui-kit）

### 2.0 许可证与边界

- README 明确 **GPLv3**（`LICENSE` GPL-3.0），且 fork 自 Python 版 Bili23-Downloader。**任何代码、资源、文案模板都不可拷**；本报告只提取产品/交互决策。
- ADR 0001（`docs/adr/0001-rust-gpui-kit-rewrite.md`）的核心取舍对 bilidd 很有价值：**"布局/信息架构/交互一致，视觉用组件库原生，不做像素级 Fluent 克隆，不追 Mica/亚克力"**。这直接回答了"bilidd 要不要做 Fluent"。
- 功能面极宽（15 类解析、批量/自动解析、命名规则引擎、优先级、CDN 探测、弹幕/字幕/封面/NFO/章节、MCP、自动更新、i18n 三语、托盘、通知、单实例、剪贴板监控）。**这正是"下载器做久了会膨胀成什么样"的样本**，bilidd 首版按 GUI设计.md 明确不做的大部分功能在这里都能看到代价（7 页设置、4 页签对话框、多窗口）。

### 2.1 视觉风格

- **gpui-kit 原生观感**（shadcn 风格组件），不是 Fluent 皮肤；浅/深/Auto 三态（`services/theme.rs:11-64`），启动即应用（`main.rs:147-155` apply_configured_theme），主题/语言改动**即时生效**（issue 36）。
- 强调色可配（`QFluentWidgets.ThemeColor`，默认 `#ff009faa` 青 Teal，`defaults.json:280`）；有"显示缩放 100/125/150/175/200/Auto"（需重启）与"Mica（仅 Win11）"开关（`settings/screen.rs:434-490`，Mica 仅 Windows 生效，非 Win 禁用）。**没有固定的"B站品牌色"**——强调色随用户配置，产品辨识度靠布局与图标。
- 布局常量：窗口最小 **950×600**、首次默认主屏 2/3 居中（`main.rs:100-108,184-187`；issue 37）、记住窗口状态；导航轨道 **60px**、条目 56px 宽、**图标 size_5 + 10px 文字**（`ui/mod.rs:600-655`）；底部登录状态栏 **26px**（`ui/mod.rs:749-760`）。
- 语义色直接取主题 token（`theme().sidebar_accent/muted_foreground/accent` 等），深色模式硬编码色在 issue 36 里被清成 token；任务行无重阴影，靠分隔线和留白。**对比 bilidowndown 的"到处 shadow 卡片"明显更克制**。
- 下载选项里的预览条用 8 个品牌色标签（video `#0078D4`、audio `#13A10E`、danmaku `#8764B8`、subtitle `#DA6A1E`、cover `#00B7C3`、chapter `#EF6950`、metadata `#C239B3`、empty `#8A8A8A`，`download_options/model.rs:36-47`）——**"本次会产出哪些文件"用颜色标签一秒说清**，这个交互很值得借（bilidd 预览卡可用状态色标签列出 视频/音频，首版可只留视频/音频）。

**结论**：视觉方向 = "原生组件库 + 品牌强调色 + 克制的表面/分隔"，不追 Mica/Fluent 细节。bilidd 的 theme.json 已把 B站蓝 `#00AEEC` / 粉 `#FB7299` 定为 accent/brand，比 stanzhai 的默认青更贴合"B站下载器"。

### 2.2 导航结构

- **60px 图标轨道 + 底部登录入口**（`ui/mod.rs:594-760`）：
  - 4 项：`Parser`(Search 图标) / `Downloads`(CloudDownload) / `Favorites`(Star) / `Settings`(Settings)；选中项 `bg(theme().sidebar_accent)`、未选中 `muted_foreground`；hover 换 accent 底色；文字 10px（`MainWindow` 文案）。
  - 底部 spacer 顶住登录入口：未登录显示"Log In"+LogIn 图标，已登录显示 **uname**（10px 截断）+ CircleUser；已登录点击弹"确定注销？会清除本地 cookie"确认（`ui/mod.rs:657-720`）。
  - 页面底部还有 26px 登录状态页脚（右下）：登录显示 uname / 未登录显示"点击头像登录以获得完整功能"（`ui/mod.rs:749-780`）。**登录入口与状态各一处，点哪都能进**。
- 页面切换 = `self.screen = s` 渲染对应 screen（`ui/mod.rs:731-736`），不重建页面状态；切到 Downloads 时主动 `refresh`。
- 设置页内部再分 **7 页**（Interface/Behavior/Download/Additional/File naming/Advanced/Updates，`settings/screen.rs:1499-1522`），由 gpui-kit `Settings` 组件渲染左页签/内容；每页是若干 `SettingGroup` 卡片 + `SettingItem` 行。
- 收藏页是 **stub**（`screens.rs:6-20` 只渲染标题）——说明连功能极全的 stanzhai 也把"浏览/收藏下载"放后；bilidd 首版不做收藏/浏览完全合理。
- 登录是 **window-managed 模态**（760 宽，`login/screen.rs:150`），不是页面；主界面始终可用。页面导航不用 tab，tab 只用于下载页两个页签/选项对话框页签。

**对 bilidd**：这套"窄轨 + 底部账号 + 非阻塞登录"比 bilidowndown 的顶部 tab + 登录门禁更适合下载器，也兼容 GUI设计.md 的"任务常驻、登录不阻塞其它页"。

### 2.3 解析与下载流 UX

- 解析页（`parse/screen.rs:96-180`）：
  - 第一行：URL 输入（flex-1）+ **6 个按钮平铺**：Parse / Batch Parse / Search… / Parsing History / Auto-parse Pagination / Download Selected Items。首屏按钮偏多（7 个含输入框），但每个都是真实高频/低频功能；bilidd 首版只保留"解析"和"清单/批量"，其余后置。
  - 第二行：页内搜索输入（220px）+ 搜索/上一处/下一处 + 匹配文案；第三行：`count_label`（`{类别} ({已选} selected, {总数} total)`，`parse/model.rs:216-230`）。
  - 树形分集（三态 checkbox；行标签 `序号 标题 [badge]`，`parse/model.rs:57-70`）；行悬停后缀按钮：**≡ 多 P 列表**（仅多P）、**⬇ 单 P 下载**（仅叶子）、**🖼 看封面**（仅叶子）——把"单个分集直接下载"做进行内，不强制先勾选再走批量（`parse/screen.rs:255-300`）。注意图标是 Unicode/emoji（≡/⬇/🖼），观感一般，bilidd 应用统一图标集，别照抄字形。
  - 分页：‹ 当前/总页 › … + "共 N 页 / M 项"（`parse/screen.rs:330-365`），换页重解析当前 URL。
- **下载选项对话框**（`download_options/mod.rs`，750px，与 Python 版同尺寸 `mod.rs:1234`）：
  - 4 个页签：Media Settings / Additional Files / Download Settings / Rule Builder（`mod.rs:340-360`）；底部 **preview bar** 彩色标签（`mod.rs:1041-1075`）。
  - Media 页：视频流/音频流开关 + 合并开关 + 保留原始文件级联（`model.rs:63-93`）；画质/音质/编码下拉 + 实时媒体信息（帧率/码率/大小，来源 `PreviewInfo`）+ "链接指向视频信息不可用，已改用替代视频"的 fallback 说明（`model.rs:120-160`）。
  - Additional 页：弹幕/字幕/封面/章节/元数据下载与嵌入开关，**跨卡片联动禁用**（`embed_gating`：下载开 + 格式 ass + 容器 mkv 才能嵌入，`settings/screen.rs:917-936`）。
  - Download 页：下载路径输入 + 容器 mp4/mkv + m4a→mp3 + "自动显示此对话框" + 元数据格式 + 命名规则选择 + **Filename preview 实时预览行**（`mod.rs:686-790`）。
  - Rule Builder：chip 编辑器（层级/片段左右移/新增目录层/变量插入）+ 下方规则文本（`mod.rs:791-1035`）。功能强但首版不必。
  - 对话框是**事务**：打开时从 Config 复制，改，只有点 footer 的 Download 才 commit（`model.rs:1-15` 注释）；**Cancel 不入队**（issue 44：修复"先入队才弹框"的 bug，`download_gate` 决定是否先弹框，默认开）。
- 入队后：`ParseScreen::on_download` 创建任务成功 → `shell.jump_to_downloading(cx)` **自动跳下载页**；toast "Queued N task(s)（跳过 M 个重复）"（CHANGELOG 2.21.0）。
- 批量/自动：Batch Parse（多行链接）、Auto-parse Pagination（列表型链接自动翻页，带进度 worker）、解析历史（最近 100）、页内搜索（列表型链接支持服务端搜索）、批量范围选择（1,3,5-10）、自动勾选矩阵、重复下载 ask/skip/continue 记忆、剪贴板监控（500ms 轮询、启动检查）。
- 关键产品规则（代码/CHANGELOG 都写死）：
  1. **只列真实可下载档位**；编码回退时"醒目提示实际下载编码"（CHANGELOG 2.20.0）。
  2. 重复下载先检测（hash_id 跨 active/completed 两表）→ ask/skip/continue + 不再询问（`downloads/dialogs.rs:63-160`）。
  3. 解析树里**已下载的条目置灰**（`parse/model.rs` downloaded 集合）。
  4. "下载所选"是否先弹选项对话框可配（默认弹）；关掉则直接入队。
  5. 单 P 行内下载、多 P 行内列表——**给"只要这一集"的用户一条捷径**。

**对 bilidd**：下载流骨架与 GUI设计.md 已一致；要补充采纳的是：入队后跳任务页+toast、重复下载提示（bilidd driver 有 hash_id）、已下载置灰、"选项对话框可关"的偏好（bilidd 首版可不设对话框，用预览卡内联选项，则不需要这个开关）。

### 2.4 任务队列（Downloads pivot）

- 顶部 **胶囊 TabBar**：`正在下载 (n)` / `已完成 (n)`（`downloads/screen.rs:307-336`）；工具条：`Start All`、`Pause All`、弹性占位、`Sort`、`Logs`、`Delete All`（已完成页改 `Clear All`）（`screen.rs:342-400`）。
- 行结构（`screen.rs:420-540`）：**72×60 圆角封面**（异步加载，失败缓存 None 不重试，占位是 muted 色块）→ 标题（truncate）→ 信息行（完成时间 / 下载器 info_label）→ 大小行（`已下 / 总`，已完成只显示总大小）→ `Progress` → **140px 状态列** → 四个按钮：主操作（`row_action`：完成=Open、排队/暂停=Start、失败=Retry、其余=Pause）+ 删除 + 重新下载（仅已完成页可用）+ **打开目录**（每个任务自己的目录，issue 47 从全局按钮改成行内）。
- 状态体系（`model.rs:193-280`）：`QUEUED/PARSING/DOWNLOADING/PAUSED/FFMPEG_QUEUED/MERGING/CONVERTING/ADDITIONAL_PROCESSING/COMPLETED/FAILED/FFMPEG_FAILED`；状态列文案 = `Queued...` / `Paused` / 速度（`format_speed`，0 时空白）/ `Merging... 55%` / `Completed` / **失败原因**（`ERROR_MESSAGES` 本地化，空则"Download failed"）；大小列在合并/转换/完成只显示总量。
- 排序：每页签 4/3 个 key（创建/完成/标题/大小/进度）+ 方向，持久化到 `Behavior.<tab>_list_sort_*`（`model.rs:17-60`、`screen_state.rs:63-100`）；按钮式循环排序（SortFlyout 简化版）。无搜索输入框（filter hook 有，UI 未接）。
- 批量：只有"全部开始/暂停/清空"，**没有逐行多选/勾选**。
- **刷新与防闪烁（最值得抄的两条）**：
  - 双通道：frame tick 每帧 fold 引擎快照（`ui/mod.rs:61-100` `DownloadsTick`）+ `refresh_if_active` 500ms 才查一次 DB（`downloads/screen.rs:66-100`）；合并阶段走 DB 通道。
  - 速度**单一写入源 + EMA 平滑**（issue 42：引擎快照每帧把速度清零导致 2Hz 闪烁，改为采样器独占并 `smooth*0.6+inst*0.4`）；暂停时**保留已完成字节/进度**（issue 43：暂停分支漏 fold 进度，改后写测试锁死）；进度条每次更新不重播动画；行集合按 task_id upsert，不整体重建（`model.rs:128-145`）。
- 删除/取消语义：`cancel_download` 对合并/转换中任务拒绝（`model.rs:310-323`）；失败/暂停可重新下载；已完成删除走 `delete` 记录；临时文件清理由 manager 负责。
- 自动重试：`Behavior.auto_retry_enabled`（默认开）+ `auto_retry_max_count`（默认 3，范围 1–20），仅网络类错误、指数退避（30s 起、最长 5min），列表显示**重试倒计时**（CHANGELOG 2.20.0；`settings/screen.rs:576-640`）。

**对 bilidd**：行结构、状态文案、按钮随状态、失败原因、自动重试/倒计时、双通道刷新、速度平滑、暂停保进度——这些都能直接映射到 Vue 任务表（事件驱动而非 frame tick）。bilidd 还要补它没有的**多选批量 + 搜索 + 批量组聚合**。

### 2.5 设置页

- 7 页 × 50+ 行（`settings/screen.rs:1499-1522`）；版式 = `SettingPage`（页签/图标）→ `SettingGroup`（卡片标题）→ `SettingItem`（标题 + 右侧控件，部分带说明）；**即时写盘、无确定键**（`settings/model.rs:1-15` 注释，write-through）。
- 各页内容（节选）：
  - Interface：主题 Light/Dark/System、Mica(Win11)、显示缩放（5 档+Auto，需重启）、语言 zh_CN/zh_TW/en_US/Auto。
  - Behavior：解析（解析列表列、剪贴板监控、自动勾选、解析历史）、窗口（静默启动/记住窗口/置顶）、下载处理（显示选项对话框/通知/自动重试/最大次数/重复下载策略/文件冲突/覆盖/预分配）。
  - Download：**下载路径 + Change…（原生目录选择器）**、线程数 1–10、并行下载数 1–10、限速 Configure…、媒体流开关级联、画质/音质/编码优先级 Configure…×3、容器 mp4/mkv、m4a→mp3。
  - Additional：弹幕/字幕/封面/章节/元数据（下载、嵌入、嵌入后删除，跨卡片 gating）。
  - File naming：12 种内容类型的命名约定 + "自定义命名规则…" 打开规则编辑器（列表增删/复制/重排/默认/预览/变量表）。
  - Advanced：CDN（区域/提供商/编辑 host 列表）、代理（三模式 + 自定义对话框）、UA、FFmpeg 来源（bundled/PATH/custom）、MCP 服务器、日志。
  - Updates：检查更新、包含预发布。
- 设置项**没有搜索**（BiliDesk 55 行时加了搜索；stanzhai 50+ 行反而没加）。

**对 bilidd**：抄"分组卡 + 行 + 说明 + 右控件 + 即时保存"的版式；抄下载页的行清单（路径改、线程/并行、限速、容器、媒体流开关、优先级入口）；**行数压到 15–20，别做 7 页/50 行/规则编辑器/优先级编辑器/CDN 列表/MCP/缩放/Mica/三语**。

### 2.6 登录

- 模态 760 宽（`login/screen.rs:150`），两栏：左列 220px 固定（标题"扫码登录" + **160×160 QR**（`QR_DISPLAY_SIZE=160`，白底黑模块、quiet zone 4，`qrcode_png.rs:1-20`）+ 状态行：扫码登录/手机确认/成功/过期）；右列 360px 短信登录（CID 下拉 + 手机号、验证码 + Get Code（60s 倒计时 `Resend({countdown})`）、Log In、Cookie 登录链接），Cookie 子对话框 560 宽，提示支持 JSON 与分号格式（`screen.rs:653-800`）。
- 轮询 1s（`screen.rs:256`），成功自动关窗 + 刷新 uname + 左下状态更新；过期文案"QR code has expired"（没有自动刷新）；登录对话框**点遮罩不关**（`overlay_closable(false)`），X/Esc 才关（关就停轮询与验证码服务器）。
- **匿名可用**：不登录也能解析/下载多数内容（GLOSSARY「Anonymous Session」），登录只为更高清晰度/收藏夹/历史等。

**对 bilidd**：QR 尺寸取 160–240 均可（GUI设计.md 定 240 白卡，比 stanzhai 的 160 更易扫，保留）；三态文案/轮询/自动关窗/账号状态一致采纳；Cookie 兜底必须有；**不做短信/GeeTest**（bilidd 无 webview 验证码基础设施，且不是首版目标）；**不做登录门禁**。

### 2.7 托盘 / 单实例 / 通知

- 托盘（`tray.rs:1-159`）：菜单 Show/Exit + 左键 click(release) 恢复主窗口；图标资源内嵌；事件经 channel 回主循环。
- 单实例（`single_instance.rs`）：命名 mutex + lock 文件 + socket 唤醒，二次启动**唤醒并聚焦已有窗口**；关闭行为可配（`when_close_window`，defaults.json:260）；静默启动可开（托盘驻留）。
- 完成通知：`Behavior.show_notification` 默认 **false**（defaults.json:257），开启后仅在"无其它活跃下载"时提示完成（`services/notify.rs:49-78`）。

**对 bilidd**：首版不做托盘/单实例（GUI设计.md §10）；若做，照这个最小集（Show/Exit + 单实例唤醒 + 完成通知可开），不要 bilidowndown 那种"每次开浏览器"。

### 2.8 该借 / 不该借

| 该借 | 不该借 |
| --- | --- |
| 图标轨 + 底部账号入口 + 登录非阻塞 | 7 页 50+ 行设置、Rule Builder、12 约定、优先级编辑器 |
| 下载页双页签计数 + 行内封面 + 140px 状态列 + 状态→按钮映射 + 失败原因 | 首屏 7 个平铺按钮、页签当页面导航（TabBar 只用于同页面板） |
| 下载选项事务化 + 确认才入队 + 入队跳任务页 + 重复下载 detect | 4 页签选项对话框（bilidd 单视频场景过重，用预览卡内联） |
| 命名实时预览行、真实档位/编码 fallback 提示、预览颜色标签 | 15 类解析/弹幕字幕封面 NFO/章节/MCP/CDN 探测/代理/区域/三语 |
| 速度 EMA + 暂停保进度 + 双通道刷新（Web 用事件+rAF 替代 frame tick） | 无多选批量/无搜索；删除中任务不可取消的硬限制 |
| 自动重试 + 倒计时、按任务打开目录、窗口状态记忆 | 短信登录/GeeTest、收藏页占位、Mica/亚克力 |

---

## 3. 综合：bilidd 的视觉方向与导航（结合 BiliDesk 考察）

### 3.1 视觉方向（可直接落地）

1. **基调 = "组件库原生控件 + B站蓝强调 + 桌面级密度"，不做 Fluent 像素克隆，不做 Bootstrap 默认皮。** 依据：stanzhai ADR 明确选了"原生视觉 + 布局/IA 对齐"；bilidowndown 证明"不定制框架默认外观"= 没有产品感。bilidd 已有 theme.json（B站蓝 `#00AEEC`/深色 `#4CC2FF`、粉 `#FB7299` 次强调），继续用它，别让 UI 库的默认蓝（Element `#409EFF`、Naive `#18a058`）露出来。
2. **表面层级克制**：窗口底/层/浮层（已有 window-bg/layer/layer-strong/flyout），任务行用分隔线 + hover 底色，不学 bilidowndown"每块 card + shadow-sm"；只在预览卡/对话框用一层轻阴影。BiliDesk 的"压在封面/视频上的控件必须不透明"沿用。
3. **任务行密度**：行高 48–56px；字号 13px / 行高 1.4；导航标签 10–11px（stanzhai 用 10px，BiliDesk 用 11px）；**全局等宽数字** `tabular-nums`（进度/速度/大小不抖）。
4. **封面缩略图**：任务行建议加 72×40–72×60 小封面（stanzhai 的有用性证据：用户扫列表先认封面）；未加载用主题 muted 占位；失败缓存不重试；列表虚拟化后再考虑是否默认展示（可设置项）。
5. **进度呈现**：行内 4–6px 进度条（bilidowndown 5px 视觉合适）+ 状态色 token（已有 status-*）；批量组头一条聚合进度 + `n/m`；进度更新**不重播入场动画**（BiliDesk 教训），速度做 EMA 平滑（stanzhai issue 42）。
6. **深色主题必须有**（BiliDesk/stanzhai 都有，bilidowndown 没有），且首帧防 FOUC（GUI设计.md 已有 initialization_script 方案）。
7. **令牌补充**：theme.json 目前缺 **radius / spacing 阶梯 / 行高与封面尺寸 / 阴影**；建议加 `radius: {sm:4, md:8, lg:12}`、`rowHeight: 52`、`cover: {w:72,h:40}`、`shadow: {flyout: ...}`；状态色已齐（queued/active/paused/merging/completed/failed），够用。
8. **图标**：不用 emoji/Unicode 字符当图标（stanzhai 解析行的 ≡/⬇/🖼 是反例）；用一套线性图标（lucide-vue-next 或 UI 库 icons）且图标按钮必须有 `aria-label`。

### 3.2 导航结构（三案对照与推荐）

| 方案 | bilidowndown | stanzhai | BiliDesk | bilidd 建议 |
| --- | --- | --- | --- | --- |
| 形态 | 顶部文字 tab（4 项） | 60px 图标轨（图标上/10px 文字）+ 底部账号 | 72px 图标轨（图标上/11px 文字）+ 顶部账号 | **图标轨 56–64px**（宽窗保持窄轨，不默认 200–320 侧栏） |
| 项数 | 4（含登录，且登录门禁） | 4 + 设置内 7 页 | 4 + 二级页 | 4：下载 / 任务 / 登录 / 设置 |
| 账号 | 登录页独占 | 轨道底部 + 状态页脚 | 顶部胶囊 | 轨道底部账号胶囊（未登录"登录"，已登录 uname + 菜单：刷新/退出） |
| 任务运行态 | 无徽标 | 页签计数 | 右上浮条 | 任务项显示运行数徽标（`下载中 2`），不用浮条 |
| 页面切换 | 路由重建 | 切 screen 枚举 | 显隐不重建 | `<KeepAlive>`/v-show 常驻，切页不重建 |
| 登录门禁 | **有** | 无（匿名可用） | 无 | **无** |

- 具体建议：**保留 GUI设计.md 的"任务页常驻 + 4 屏扁平"**；导航用"图标 + 10–11px 文字"的窄轨（stanzhai/BiliDesk 实证），任务项加运行数徽标；登录作为第 4 项 + 底部账号胶囊双入口（stanzhai 的做法），但**登录页仍是独立页**（GUI设计.md 的 QR 大卡 240 需要空间），不做 stanzhai 的模态 + 短信。
- 如果 lead 坚持 GUI设计.md 的"200–320 可拖宽侧栏"：默认宽度建议 200，图标+文字横排，窄窗 ≤820 收 56–64 rail；不要学 bilidowndown 把导航放顶部文字 tab（页面导航用 tab 被 modern-web-guidance 明确禁止）。
- 默认落地页 = **下载页**（两者一致），空态用"最近解析/粘贴提示 + 支持链接类型说明"，不要随机热门。
- 设置不再分页（15–20 行一组到底），除非将来超过约 30 行再加页内子导航；不学 stanzhai 7 页，也不学 bilidowndown 1 行。

### 3.3 下载流落地（借谁、放哪）

| 步骤 | 采纳做法（来源） | 落在 bilidd |
| --- | --- | --- |
| 链接输入 | Enter 解析但必须 IME 安全（Web 指南；bilidowndown 反面教材）；粘贴自动识别单/多/列表（GUI设计.md） | 下载页顶部输入条 |
| 链接归一化 | b23 展开、合集/收藏夹识别在解析前（bilidowndown） | Rust `resolve_preview`/`classify_list` 内部吸收，前端只显示"已识别为 收藏夹" |
| 解析预览 | 封面/标题/UP/时长/分P/真实档位（含编码、估算大小、8K/HDR/DV 提示）+ 只列真实档位（BiliDesk/stanzhai 同规则） | 预览卡 |
| 档位选择 | 单选卡片/下拉；默认档=当前→不高于它→最高（BiliDesk）；编码 fallback 醒目提示（stanzhai） | 预览卡内选项区 |
| 音质 | 自动最高音轨一行说明（BiliDesk）或可选音质（bilidd contract 有 audio 字段） | 预览卡内 |
| 目录/命名 | 目录卡（完整路径+更改+打开+预计文件名，BiliDesk/stanzhai）；命名模板实时预览（stanzhai Download 页 Filename preview） | 预览卡内 + 设置页 |
| 批量清单 | 树/表 + 多选 + 全选=筛选后可见项（BiliDesk）+ 支持/不支持计数 + **逐行画质覆盖**（bilidowndown）+ 总大小 | 批量清单页/弹层 |
| 批量选项 | 并发/命名/分层/跳过已完成（GUI设计.md）+ 只放全局项（bilidowndown） | 清单底部工具条 |
| 确认/入队 | 原生 `<dialog>` 确认（GUI设计.md）；**确认才入队**（stanzhai issue 44）；入队 toast + "查看任务"（stanzhai 跳页，bilidd 可 toast+跳任务页） | 确认对话框 |
| 重复 | 重复检测 + ask/skip/continue（stanzhai）+ 已下载置灰（stanzhai） | 清单/预览 |

要点：bilidd 不需要 stanzhai 的 4 页签选项对话框（单视频 4 屏流程会多一步）；用"预览卡内联选项"（GUI设计.md 已定）+ 批量清单"逐行覆盖（bilidowndown）+ 全局选项（两者）"的混合。

### 3.4 任务队列落地

- **结构**：任务页顶部"进行中(n) / 已完成(n)"分段（stanzhai 胶囊页签的可移植版；BiliDesk 也是两段）+ 状态筛选 chips（全部/下载中/暂停/合并/失败）；工具条：暂停全部/继续全部/删除选中/排序 + 搜索框（stanzhai 没有搜索是缺陷，bilidd 要用）。
- **行**：封面（可选 72×40）+ 标题 + UP + 画质/容器 + `已下/总` + 速度 + 状态列（140px 思路）+ 行内进度 + 操作（暂停/继续、取消、重试、打开文件、打开目录）+ **失败原因直接显示在状态列**（stanzhai 的做法；BiliDesk 缺失，bilidd 必补）。
- **批量组**：组行显示聚合进度 `n/m` + 当前项 + 暂停整批/展开逐项（GUI设计.md 已有）；child 行沿用单任务行。
- **控制面**：多选批量 + 全选=当前筛选可见项（BiliDesk 语义）+ 破坏性操作二次确认（BiliDesk/bilidowndown 反面教材）+ 取消≠失败、暂停保留断点（bilidd driver 能力；stanzhai issue 43 的教训）。
- **进度**：事件驱动 + rAF/300ms 合并 patch（GUI设计.md/Web 指南），速度 EMA 平滑（stanzhai issue 42），暂停保留进度（issue 43 的回归点）；批量聚合由 ui-logic 算（D2）。
- **状态词汇**：沿用 BiliDesk 的阶段文案 + stanzhai 的细分（准备中/排队/下载中/正在合并音视频/正在写入文件/暂停/失败/完成/重试倒计时），比 bilidowndown 的 4 态丰富且都是真实阶段。

### 3.5 设置与登录落地

- 设置：**单页分组卡**（15–20 行）：常规（主题三态/动画三态/语言 zh-CN）/ 下载（输出目录三件套+只影响以后、并发、限速、代理三模式、命名模板+实时预览、on-conflict）/ 工具（ffmpeg 来源状态+路径）/ 关于与诊断（版本、日志、数据目录）。行版式照 stanzhai（标题+说明+右控件，即时保存）；不加设置搜索。
- 登录：独立页 = **固定白卡 240×240**（深色下强制白，BiliDesk/bilidd 设计）+ 三态（待扫/已扫待确认/过期）+ **1s 轮询**（stanzhai/bilidowndown 都用 1s；请求去重）+ 过期"点击刷新"（BiliDesk）且页面可见时每 120s 自动换码（bilidowndown）；账号胶囊/页脚显示 uname；Cookie 粘贴兜底（stanzhai/BiliDesk）；退出需确认（stanzhai/BiliDesk）；**不阻塞其它页**（stanzhai 匿名可用）。

### 3.6 Vue UI 库选型：Naive UI vs Element Plus（含与 GUI设计.md 的冲突）

> **冲突必须先说明**：`docs/GUI设计.md` §1/§4 的定稿写的是"前端轻依赖（不引 UI 框架）/原生 CSS/DOM"，而本轮用户要求 **Vue 3 + Vue UI 库（Naive UI 或 Element Plus）**。当前脚手架（`crates/gui/frontend/package.json`）只有 Vue/Vite/TS，没有 UI 库。本报告按"用户已要求 UI 库"给建议，请 lead 明确是否修订 GUI设计.md。

- 证据：bilidowndown 用框架默认皮（Bootstrap）→ 无产品感；stanzhai 用组件库（gpui-kit）→ 一致、可主题化，但没做像素级克隆。结论：**用库，但只用来做"原语"，并强制用 theme.json 生成库主题**。
- **推荐 Naive UI**，理由：
  1. TS-first、按需 tree-shaking、组件自带 CSS-in-JS + CSS 变量（`--n-*`），与我们的 CSS 变量令牌可以桥接；`themeOverrides` 是纯对象，**可由 `scripts/gen-theme.mjs` 从 theme.json 生成 `theme.naive.ts`**（D5 单一源延续，不手抄）。
  2. 默认观感更"工具型/桌面"，没有 Element Plus 那种后台管理模板味；深色用 `darkTheme` + 我们的 `data-theme` 双轨可控。
  3. 需要的组件齐：`NConfigProvider/NMessageProvider/NDialogProvider/NModal/NSelect/NSwitch/NInput/NCheckbox/NRadioGroup/NPopover/NDropdown/NProgress/NSpin/NTooltip/NTabs(设置内面板)`。
- **Element Plus 的问题**：默认 14px/大圆角/蓝 `#409EFF` 的后台风；主题要同时覆盖 CSS 变量 + SCSS 编译期变量；体积与自动导入插件更重；做"下载器"需要覆盖的面更多。若团队已熟 EP 也可接受，但主题收敛成本更高。
- **无论选哪个，这些必须自建/原生实现，不用库组件**：
  - 自绘标题栏 48px（窗口拖拽区/caption 46×32，GUI设计.md D4）；
  - 侧/图标导航轨道（库的菜单样式偏 web 后台）；
  - **任务表（原生 `<table>`）**：D2 冻结行序 + `moveBefore` + `aria-sort` + 行内 `<progress>`，库表格的排序/虚拟滚动会与"冻结序"语义打架；表头/行用原生元素 + 令牌样式；
  - 下载预览卡、批量清单行、状态栏、二维码卡（`<img>` 即可）、下载完成 toast 的播报层（单例 `role="status"`）。
- 库只用于：按钮/输入/选择/开关/复选/模态（原生 `<dialog>` 优先）/消息/加载/提示/下拉菜单。这样既满足"用 UI 库"，又不把视觉与表格语义交给库。
- 迁移注意：Naive UI 的暗色主题与我们的 `light-dark()` 令牌会有两套色值入口，必须"生成一次、只改 theme.json"；`gen-theme.mjs --check` 扩展校验 Naive 主题生成物不漂移。

### 3.7 不该照搬（两项目合并清单）

1. bilidowndown：Bootstrap 默认观感/绿色当选中/无深色；顶部文字 tab 做页面导航；登录门禁；1s 全量轮询；任务无暂停/恢复/取消/重试/失败原因；重启未完成标 error；删除不确认且连带删文件；设置中心只有一行；ffmpeg 缺失阻塞启动；托盘只开浏览器；命名硬编码。
2. stanzhai：7 页/50+ 行设置、12 命名约定+Rule Builder+优先级编辑器（首版）；4 页签下载选项对话框（单视频过重）；15 类解析/弹幕/字幕/封面/NFO/章节/MCP/CDN 探测/代理/区域/三语/短信登录/GeeTest/更新器；首屏 7 个平铺按钮；用 TabBar 当页面导航；无多选批量/无搜索；emoji 当图标；GPL 代码一行不拷。
3. BiliDesk（前次考察）：右键才是唯一下载入口；终止即删半成品；55 行设置+主题色导入；"我的"中间层；零虚拟化卡片墙。

### 3.8 给 lead 的决策清单（按优先级）

1. **P0 导航**：4 屏 + 56–64px 图标轨（图标上 10–11px 文字）+ 任务徽标 + 底部账号入口；任务页常驻；登录非阻塞。
2. **P0 视觉**：组件库原生控件 + theme.json 令牌（B站蓝/粉/状态色/浅深/等宽数字/5px 进度）；不做 Fluent 克隆；补 radius/rowHeight/cover/shadow 令牌。
3. **P0 任务表**：原生 `<table>`；进行中/已完成分段 + 筛选 + 搜索 + 多选批量；行 = 封面(可选)+标题+UP+画质+已下/总+速度+状态(失败原因)+进度+操作；批量组聚合。
4. **P0 下载流**：单页 = 输入→预览卡（真实档位/大小/目录/命名预览/音轨）→入队；列表链接→清单（支持/不支持、勾选、逐行画质、总大小）→批量选项→确认；入队 toast + 跳任务。
5. **P1 细节**：确认才入队、重复下载提示、已下载置灰、取消≠失败、暂停保进度、失败原因、重试/自动重试倒计时、打开文件/目录、速度平滑、进度不闪。
6. **P1 设置**：15–20 行分组卡；目录三件套"只影响以后"；并发/限速/代理/命名预览/on-conflict/凭证后端/ffmpeg 来源。
7. **P1 登录**：独立页 240 白卡 + 三态 + 1s 轮询 + 过期刷新（可自动换码）+ Cookie 兜底 + 账号胶囊；不做短信。
8. **P2 UI 库**：若采纳，Naive UI + themeOverrides 由 gen-theme 生成；只用于原语，表格/标题栏/导航/预览卡自建；同时修订 GUI设计.md 的"不引 UI 框架"表述。
9. **P2 后置**：托盘（Show/Exit + 单实例唤醒 + 完成通知可开）、剪贴板监控、解析历史、自动更新、i18n 结构——照 stanzhai 的最小集，不做 MCP/CDN 探测/弹幕字幕封面 NFO/命名规则引擎。
10. **验收移植**：把 stanzhai 的两个真实 bug 当 bilidd 的回归用例——① 暂停后进度归零（issue 43）；② 进度/速度闪烁（issue 42）；再加"排序时行不跳"（D2/Web 指南）与"确认取消不入队"（issue 44）。

---

## 4. 证据索引

| 主题 | bilidowndown 证据 | stanzhai 证据 |
| --- | --- | --- |
| 许可证 | `LICENSE`（Apache-2.0）、`client/package.json`（ISC） | `LICENSE`（GPL-3.0）、README「开源许可」 |
| 视觉/主题 | `client/index.ts:11-12`、`client/src/scss/index.scss`、截图 `docs/2024-11-05_090604.png` | `docs/adr/0001-rust-gpui-kit-rewrite.md`、`crates/config/src/defaults.json:280-281`、`crates/services/src/theme.rs`、`crates/app/src/ui/mod.rs:600-660` |
| 导航 | `client/src/header.ts:8-23`、`client/src/index.ts:17-26`、`client/src/mixin.ts:39-56` | `crates/app/src/ui/mod.rs:594-780`、`crates/app/src/ui/settings/screen.rs:1499-1522` |
| 解析/下载流 | `client/src/work/index.ts:93-96`、`work/view/inputBox.ts:17-55`、`work/view/videoInfoCard.ts`、`work/view/videoItemList.ts:29-81`、`work/view/parseModal.ts:72-310`、`work/mixin.ts:146-166` | `crates/app/src/ui/parse/screen.rs:96-365`、`parse/model.rs:57-230`、`ui/download_options/mod.rs:340-375,1041-1075,1234`、`download_options/model.rs:1-160`、`issues/44` |
| 任务队列 | `client/src/task/index.ts:52-218`、`client/src/task/data.ts`、`server/task/task.go:63-75`、`server/main.go:220-226` | `crates/app/src/ui/downloads/screen.rs:307-540`、`downloads/model.rs:17-330`、`ui/mod.rs:61-100`、`issues/41,42,43,47` |
| 设置 | `client/src/setting/index.ts:18`、`setting/view.ts`、`server/util/field.go:7-13` | `crates/app/src/ui/settings/screen.rs:403-520,523-640,661-915,1499-1522`、`settings/model.rs:1-40` |
| 登录 | `client/src/login/index.ts:20-108`、`server/router/login.go:16-40` | `crates/app/src/ui/login/screen.rs:150-800`、`login/qrcode_png.rs:1-20`、`GLOSSARY.md`（Anonymous Session/QR） |
| 托盘/进程/通知 | `server/main.go:33,54-60,124-151` | `crates/app/src/tray.rs`、`crates/app/src/main.rs:100-108,184-187`、`crates/services/src/notify.rs:49-78`、`defaults.json:257-260` |
| 设置/交互设计取舍 | — | `.scratch/rust-rewrite/issues/36,37,38,41,42,43,44,47`、`CHANGELOG.md` 2.20/2.21 |
| bilidd 既有定稿 | `docs/GUI设计.md`、`docs/research/bilidesk-交互考察.md`、`docs/research/web-guidance-考察.md` | 同左 |

> 备注：stanzhai 的 issue 编号在本报告里统一写作 `issue NN`，全文只引用其问题描述与设计结论，不复制其 GPL 代码。
