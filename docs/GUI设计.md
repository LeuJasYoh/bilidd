# bilidd GUI 设计（P4，Tauri 2）—— 综合考察定稿

> 三份考察综合：[BiliDesk 交互](research/bilidesk-交互考察.md)（产品形态，GPL 只借交互）、[Argus 工程](research/argus-工程考察.md)（AGPL 只借做法不拷代码）、[modern-web-guidance](research/web-guidance-考察.md)（Web 规范，前端实现前必查）。
> 内核 driver 已稳定（M3，906 测试）。GUI 只做「事件订阅 + 命令调用」。**业务语义（格式/排序/进度/状态）在 Rust ui-logic；交互状态与 CSS 在前端**（R8）。
> 用户决定：CLI 顺手产物不多管；发行打包不急；**ffmpeg 永远自带**（2026-12-06 改判：防版本冲突，无安装选项/无设置项/无显示项）；现在着手 GUI。框架 **Tauri 2**。

## 0. Lead 决策（D1–D8，已拍板）
- **D1** ui-logic 只依赖 contract(+serde)，不依赖 driver/store/tauri；StoredTask→DTO 映射在 GUI 后端；cargo metadata 白名单脚本锁依赖。
- **D2** 行与 order 由后端 ui-logic 算；前端只决定「何时采用新序」（指针在表/菜单或对话框开→冻结，新行插前驱后）。
- **D3** 验收栈 = WebdriverIO + @wdio/tauri-service embedded（tauri-plugin-wdio-webdriver，仅 test 构建）+ browser.saveScreenshot + 自写 scripts/{ui-run,compare-shots}.mjs（Node zlib 解 PNG，零依赖）；首版不写 Win32/WGC 探针。
- **D4** 自绘标题栏（decorations:false，产品观感）；**显式任务**：data-tauri-drag-region 拖动区、caption 按钮 46×32、双击最大化、边缘缩放、Win11 snap layouts（WM_NCHITTEST→HTMAXBUTTON 或 tauri-plugin-snap-layout/frame 插件），G5 前补测；插件兜底不行则回退原生装饰。
- **D5** 设计令牌单一源 resources/theme.json + motion.json → **构建期生成 CSS 变量 + TS**（scripts/gen-theme.mjs，--check 防漂移）；Rust 不解析主题；主题切换 data-theme + color-scheme。
- **D6** 窗口默认 1000×700、最小 640×480（实测定稿）；CI 1024×768 + 125/150% 缩放检查。
- **D7** ffmpeg 永远自带（2026-12-06 用户改判，取代原安装选项方案）：安装目录 `bundle/ffmpeg.exe` 随包释放；mux 定位 bundled 优先、缺失回退系统 PATH 仅开发期便利；**无安装复选框、无设置项、无状态显示**；LGPL 许可+notices 随 P3。
- **D8** 首版仅 zh-CN，键/命名空间/复数结构按 Argus 预留；先建 scripts/i18n-check.mjs。

## 1. 架构与目录
三层（依赖方向 frontend →IPC→ gui → driver/ui-logic）：
```
bilidd/crates/ui-logic/        # 纯 Rust 视图逻辑（只依赖 contract+serde；离线单测）
bilidd/crates/gui/             # Tauri 2 后端 crate（src-tauri）：tauri.conf.json/build.rs/src/
bilidd/crates/gui/resources/   # theme.json/motion.json（令牌单一源）+ 后端错误码文案
bilidd/crates/gui/frontend/    # Vite+Vue3+TS+Naive UI 前端（Pinia+vue-router/keep-alive）
bilidd/crates/gui/frontend/src/locales/  # zh-CN 源文案（Vite glob，运行时切换）
bilidd/crates/gui/icons/       # 应用图标
bilidd/scripts/                # gen-theme/i18n-check/ui-run/compare-shots/verify（Node，自写）
```
- 工具：@tauri-apps/cli 2.13 + @tauri-apps/api（pnpm，npm registry 已验证可达）；WebView2 pv=158 已装；node v24+pnpm bundled；rustc 1.99 MSVC。
- app 元数据以 **tauri.conf.json 为唯一源**（不另复制 app.json，R3/Argus）。
- 前端 **Vue3+TS+Pinia+vue-router/keep-alive+Naive UI**（用户选定；主题用 themeOverrides 注入设计令牌定制，B站蓝/Fluent 表面/浅深）；不引 qrcode 库（后端出 PNG data URL）；重逻辑在 ui-logic，前端薄渲染 + 交互状态。组件用 Naive（NDataTable/NModal/NProgress/NSelect/NForm/NNotification 等），modern-web-guidance 原则仍遵守（IME 安全/aria/冻结行序/forced-colors）。

## 2. ui-logic crate（纯 Rust，只依赖 contract+serde）
模块（参考 argus-view-logic，适配下载器）：
- `task_row`：TaskRow DTO（task_id/标题/UP/状态/进度百分比/已下字节人话/总字节人话/速度人话/画质/容器/创建/完成/所属列表/失败原因）。从 contract 类型投影；StoredTask→DTO 映射在 GUI 后端（ui-logic 不依赖 store）。
- `format`：bytes→B/KiB/MiB/GiB(1 位小数)、speed→/s、duration→mm:ss/h:mm:ss、percent→0-100(1 位)；**unix 时间戳原样输出，本地日期时间交前端 Intl.DateTimeFormat**（保持 ui-logic 无 chrono/time 依赖，D1 白名单；命名 {date} 仍 UTC）。纯函数+参考向量测试（对齐 CLI ui.rs 语义）。**tabular-nums 等宽数字**。
- `columns`：任务表列目录（键/标题/默认宽/最小宽/对齐/可排序）；**响应式紧凑级别是前端 CSS 容器查询的事，ui-logic 只给默认/最小宽**（R1）。
- `filter`/`sort`：状态/关键词筛选；排序比较器全在 Rust（按显示精度/缺失值最后/同值名字升序兜底，Argus process_rows.rs:69-99）。
- `progress`：ProgressEvent/BatchEvent→「总进度+当前项」聚合视图（批量 total/finished/各计数+在跑项）。
- `order`：算行序 + 上一序映射（供前端冻结/新行插前驱后，D2/R2）。
- `prefs`：界面偏好 diff-only（只存与默认不同项，serde default）+ 迁移计数；主题三态 Option<bool>（system/light/dark，Argus charts.rs:1911）；动画三态。
- `selection`：多选态。
- `status_tone`：状态→语义色角色（status-*/progress/focus-ring，供令牌）。
- `views`：页面/导航视图模型。
- 离线单测覆盖全部纯逻辑；不依赖 tauri/driver/store。

## 3. IPC 契约（Tauri commands + events）
命令（invoke→driver 门面；错误序列化 {kind,code,message}）：
- 登录：login_status / login_qr_start→{flow_id,qr_png_data_url}（**后端出 PNG data URL**，前端不引 qrcode，Web#7）/ login_qr_poll(flow_id) / login_cookie(raw) / refresh / import_credentials。
- 解析：resolve_preview(input)→摘要（标题/UP/时长/分P/**真实返回档位**：qn名/编码/估算大小，无假项；8K/DV/HDR 提示部分播放器不支持）/ resolve_list(url)→MediaList 视图模型。
- 下载：download_start(input,opts)→{task_id}（**入队**，非关窗即忘）/ download_many_start(list,BatchOptions)→{batch_id}；opts=qn/codec/audio/out_dir/name_template/concurrency/skip_completed/list_subdir/owner_subdir。
- 控制：pause/resume/cancel(scope=task_id|batch_id|all)→driver.control()（单进程）。
- 任务：tasks_list(completed?,limit?)→Vec<TaskRow>+order / tasks_clean(selection)→CleanResult / tasks_retry(task_id)。
- 配置：config_show→Vec<{key,value,source}> / config_set / config_path。
- 杂项：open_path(path)（tauri opener）/ pick_dir()→Option<String>（目录对话框）。
事件（emit→listen，视图模型由 ui-logic 投影，前端只渲染）：progress / batch / login / tasks（库变更）。
**可测试性入口（R10）**：--test/--fixture/--data-dir；test bridge（仅 test 构建）：page/theme/motion/data/pref/inspect(label)/settle()；夹具事件泵（--fixture 不登录不发真实请求，定时器按固定节奏推 progress/batch/tasks，前端走真实事件路径）；contract 给 TestControl（仅 test feature）。业务动作仍走真实 command/状态机，bridge 只驱动状态+读取。

## 4. 屏幕与交互（首版 4 屏扁平，BiliDesk 取舍）
导航：**<nav aria-label="主导航"> + a[aria-current="page"]**（不用 tabs，Web#1）；侧栏 200–320 可拖宽 / 窄窗 rail 48 只留图标；页面常驻只切显隐（BiliDesk 实测显隐 11ms vs 重建 176ms）。
- **下载页**：链接输入（单/多/列表自动识别 classify_list；**Enter 解析 IME 安全** isComposing||keyCode===229，Web#5）→解析预览（标题/UP/时长/分P/真实档位单选卡/音轨自动最高/目录卡含完整路径+更改+打开+预计文件名）→**入队**。列表链接→清单预览表（支持/不支持计数+逐条勾选+总大小）→批量选项（并发/命名模板实时预览/分层/跳过已完成）→**原生 <dialog> 确认**。默认档规则：当前 qn→不高于它的最高→最高（BiliDesk）。
- **任务页**：任务表（ui-logic TaskRow+列/筛选/排序）；**排序 th>button+单列 aria-sort，moveBefore 现有 tr 禁 innerHTML 重建**（Web#3）；**冻结行序**：指针在表/菜单或对话框开→holdOrderOnHover，新行插前驱后（D2/R2）；总进度+行内 **原生 <progress>**；完成/失败 **单例 role=status polite+debounce**，表格不加 aria-live，progress 事件 rAF 合并 patch（Web#4）；阶段文案 准备中/下载中/正在合成音视频/正在写入文件（BiliDesk）；操作 暂停/恢复/取消/重试/打开文件/打开目录；1/2-3/>3 任务汇总文案；**300ms 节流、进度更新不重播动画、破坏性二次确认**（BiliDesk）；**补齐 BiliDesk 没有的**：失败原因/重试/暂停恢复/队列并发控制。批量任务显示聚合进度+展开逐项。
- **登录页**：定尺寸 QR 卡（240×240 固定白卡，**深色下强制浅色** Web#7）+三态遮罩（待扫/已扫待确认/过期→点击刷新）+2s 轮询；Cookie 粘贴兜底（等价路径）；账号胶囊常驻（uname/mid/大会员）；不做密码代填。登录不阻塞其它页。
- **设置页**：15–20 行分组卡（>30 行再加索引搜索）；输出目录（打开/更改/恢复默认+「只影响以后下载、不搬已下载文件」）/限速/代理三模式/命名模板实时预览/并发/on-conflict/凭证后端 file|keyring/主题三态/动画三态。**ffmpeg 无任何设置/显示项**（D7 永远自带）。config_show/set 落盘。
- 明确不做（首版）：播放/弹幕/直播/首页推荐/评论/内置浏览器/多窗口/tray/全局热键/剪贴板监控/自动更新/弹幕字幕封面NFO；不照搬 BiliDesk「右键作唯一下载入口」「终止即删半成品」「55 行设置」「零虚拟化卡片墙」。

## 5. 设计令牌（resources/theme.json + motion.json，构建期生成）
- 结构（参考 Argus，修正 R3）：fontSize 13/lineHeight 1.4/layout{unit 16,toolbarHeight 48,caption 46×32,searchWidth 480,sidebar 200–320,rail 48}/fonts{sans:Segoe UI Variable Text+Microsoft YaHei UI,mono:Cascadia}/浅深两套**键集合一致**（accent/on-accent/ink/ink-2/ink-3/window-bg/layer/layer-strong/hover/hover-strong/press/stroke/stroke-strong/control/control-hover/flyout/scrim/danger/on-danger/scroll-thumb/**status-*/progress-track/focus-ring**）。
- **motion 独立块**（不塞进颜色表，R3）：t-med 167ms/t-slow 250ms/ease-out cubic-bezier(0.1,0.9,0.2,1)；动画三态（system reduced-motion + 应用 on/off）。
- bilidd accent：B站蓝 #00AEEC（浅）/#4CC2FF（深），brand 粉 #FB7299 次要强调，danger 红。
- 管线（D5/R4）：scripts/gen-theme.mjs 读 theme.json/motion.json → 生成 frontend CSS 变量 + TS 类型；--check 防漂移；前端 data-theme 切换 + meta color-scheme + :root{color-scheme:light dark} + light-dark()；**Rust prefs 经 Tauri initialization_script 首帧注入防 FOUC**（Web#6）。
- 前端 CSS 变量消费；等宽数字 tabular-nums；Windows **forced-colors 必做**（Web#9）。

## 6. 界面骨架与动效/a11y
- 骨架：自绘标题栏 48px（图标+搜索 30%/≤480+caption 46×32 原生按钮区保 snap）+导航+页面栏（**紧凑级 FOLD→ICONS→OWN_ROW 按容器查询实测空间**，R1）+状态栏；默认 1000×700 最小 640×480。
- 动效（Argus/Web）：CSS transition 天然从当前值继续（**不用 keyframes 反向**）；<dialog>+@starting-style；切页/开对话框从当前位置过渡；**无循环动效**；设置可关动画→直接切换；same-document view transitions（查指南）。
- a11y：语义 HTML+aria-sort/progressbar；aria-live 只播状态变化（单例 polite）；焦点管理（dialog 原生 showModal 自带）；键盘导航；axe-core 一页一跑；提示 250ms 报告/500ms 显示；菜单关闭无退出动画。
- 列表准则：holdOrderOnHover 默认开；指针在菜单/对话框不算离开（leave_watch）；偏好只存 diff；文案走 locales；等宽数字。

## 7. 界面自动化验收（D3，Argus 做法适配 Tauri）
- 栈：WebdriverIO + @wdio/tauri-service embedded（tauri-plugin-wdio-webdriver 仅 test 构建，release 不启用）；browser.saveScreenshot=WebView 内容（自绘标题栏是 DOM 故覆盖整界面）。
- scripts/ui-run.mjs（步骤 JSON：about/window/run{env,data,settings}/steps[]；control→browser.execute 调 test bridge 或 WDIO 操作；inspect→window.__BILIDD_TEST__.inspect；expect 点分路径断言；capture→saveScreenshot；settle）。
- **settle（Web 版）**：document.fonts.ready + 连续 2×rAF + 无在途 invoke（前端 pending 计数）+ document.getAnimations() running 为空（测试默认 data-motion=off）；上限 5s 超时记 unsettled 非失败；**不用固定 sleep**。
- **隔离（Tauri 特有）**：identifier 编译期固定→GUI 在 Builder 前解析 --data-dir/BILIDD_DATA_DIR 覆盖 config/data 根；WebView2 用户数据目录 WebviewWindowBuilder::data_directory(tmp)；测试禁单实例锁；跑复制到输出目录的 exe，结束删目录、日志先复制。
- **不抢焦点/不打扰桌面**：窗口 visible:false→SetWindowPos(HWND_BOTTOM,SWP_SHOWWINDOW|SWP_NOACTIVATE)+WS_EX_NOACTIVATE；**不完全 hidden**（WebView2 隐藏可能暂停渲染致截图空白）；Node 每 50ms 轮询前台 PID（win-helper.exe GetForegroundWindow），前台落到测试进程→该次作废；**不用 EnableWindow(false)**（挡 WebDriver 输入）；**不用 PrintWindow**（WebView2 常空白）。
- 像素对照：scripts/compare-shots.mjs 自写 PNG 解码（Node zlib.inflateSync+filter 还原 ~60 行零依赖）+差异统计（差异像素/最大通道差/包围盒）；改动前基准→改动后对照；接受多次旧运行+可选容差；测试默认关动画/指针移出/数据固定压噪声。
- 夹具：fixtures/tasks.json（排队/下载中/暂停/合并/完成/失败/未知总量/批量组）+batch.json；ui-logic 视图模型类型严格解码（字段错拒绝并失败）。
- CI 映射 scripts/verify.mjs：ui-logic→cargo test -p ui-logic；gui/src→cargo test -p gui+步骤；frontend/src→gen-theme --check+步骤；theme/locales→生成/i18n 检查；**未被规则覆盖的步骤文件让 CI 失败**；known-failures.json 防失败被无视。
- 最小落地（G5 前）：ui-run+3 步骤文件（tasks-page/download-page/settings-login）、compare-shots+PNG 解码、test bridge+--test/--data-dir/--fixture+隔离+前台监视、gen-theme --check/i18n-check/verify、about 必填+known-failures、可选 axe-core。
- 像素验收固定 WebView2 runtime（Tauri fixedRuntime，Web#9）；首版不做帧录制（需要时 CDP screencast/WAAPI 暂停）。

## 8. ffmpeg 永远自带（D7，2026-12-06 定稿）
- 定位链简化为 **bundled（exe 同目录 bundle/）→ 系统 PATH（仅开发期回退）**；自定义路径/来源选择全产品面移除（mux locate / driver config / cli --ffmpeg / gui config 键 / 前端设置行与状态栏项）。
- 开发期：pinned 构建放 `bilidd/.dev-ffmpeg/`（gitignore，共享版整目录 ≈240MB 含 dll），`node scripts/dev-bundle.mjs` junction 到 `target/debug/bundle/`（清 target 重编后重跑）；install_root 空时自动取 current_exe parent。
- P3 打包：bundle/ 随 portable zip 与 NSIS 安装包释放（**取 Tauri 上游 MIT/Apache 模板自写，不抄 Argus AGPL NSIS**），**无 ffmpeg 复选框页**；包体控制改用静态 LGPL 构建或裁剪 dll（avfilter/avdevice 非 copy 合并必需）；卸载清理 bundle/。
- 许可证：捆绑 ffmpeg 按构建 LGPL/GPL 附许可与（GPL）源码声明；P3 处理。

## 9. 实施计划（lead 设计+集成，子代理不相交作用域并行）
- **G1 脚手架**（lead）：装 @tauri-apps/cli；建 ui-logic+gui crate（tauri.conf.json/build.rs/main.rs 骨架）+frontend（package.json/vite/index.html）；workspace members 注册；theme.json/motion.json 初版+gen-theme.mjs；tauri dev 空窗口跑通；--data-dir/测试隔离骨架。
- **G2 ui-logic**（子代理，作用域 crates/ui-logic）：§2 全模块+离线单测。依赖 contract。
- **G3 Tauri 后端**（子代理，作用域 crates/gui/src+resources）：§3 commands 转 driver+event 桥接+state+ui-logic 投影+test bridge/夹具泵/隔离；离线测试（driver 桩）。依赖 G2 类型（可按契约并行）。
- **G4 前端**（子代理，作用域 crates/gui/frontend）：§4 四屏+导航+令牌消费+事件渲染+命令调用+locales；**实现前必查 modern-web-guidance**（§7 映射：dialog/sortable-table/progress/dark-mode/ime-safe-enter/select/toast/forced-colors/view-transitions）。依赖 IPC 契约。
- **G5 集成+验收**（lead）：tauri dev/build 跑通、§7 自动化（步骤截图+像素对照+axe）、真实受控功能验收（登录→解析→下载→合并→控制，e2e-data 凭证）、写 GUI 验收报告。
- 路由：编码 deepseek-account/deepseek-flash（或 qwen4-max）；子代理不 commit，lead 审阅+测试后统一提交。G2/G3/G4 作用域不相交可并行（契约先定）。

## 10. 边界与后置
首版不做：托盘/热键/剪贴板/自动更新/弹幕字幕封面NFO/多语言（仅 zh-CN，结构预留）/移动端/帧录制。跨进程任务控制后置（GUI 单进程持 driver）。不引第三方B站 API 库；不绕 DRM；低频只读。
