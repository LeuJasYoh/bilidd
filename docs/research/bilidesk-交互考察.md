# BiliDesk 产品形态与交互考察（bilidd GUI 参考）

> 考察对象：`D:\Projects\BiliDDown\references\BiliDesk`（WPF/.NET 10/LibVLC 的第三方 B 站 Windows 桌面客户端）。
> 方式：只读浏览 README/Views/ViewModels/Services/Helpers/Themes，未修改参考项目任何文件。
> 定位差异：**BiliDesk 是"浏览+播放"客户端，下载只是它的一个附带动作**；bilidd 是**下载器**。所以下文对播放/弹幕/动态/直播类页面只记取舍，重点在登录、下载、任务、列表、设置。

## 0. 许可证与边界

- BiliDesk 是 **GPL-3.0**（`BiliDesk/LICENSE` 为 GPLv3 全文；`BiliDesk/README.md` 末段「许可」明确写 GPL-3.0），不是 AGPL。
- 该仓库体量：`Views/Pages` 19 个页面、`Views/Windows` 20+ 个窗口，播放器一个控件由约 40 个 `PlayerWindow.*.cs` partial 组成（`PlayerWindow.xaml` 409KB）。**复杂度几乎全在播放器**，下载相关代码很短（`Helpers/VideoDownloader.cs` 416 行、`Views/Windows/DownloadWindow.xaml.cs` 454 行、`Services/DownloadProgressService.cs` 258 行）。
- 本报告只提取**产品规则与交互做法**，不搬运代码；GPL 传染不涉及"照着交互重新实现"。

## 1. 屏幕地图与导航

BiliDesk 的导航是"**4 个顶层 + 一堆二级页**"。

页面/窗口全量（`ViewModels/MainViewModel.cs:11-31` + `Views/Pages` + `Views/Windows`）：

| 页面/窗口 | 入口与呈现 |
| --- | --- |
| 首页 Home | 顶层 nav（推荐/热门/影视/直播/追番） |
| 动态 Follow | 顶层 nav |
| 我的 Mine | 顶层 nav（资料卡 + 快捷入口 + 收藏夹卡片） |
| 设置 Settings | 顶层 nav |
| 搜索 Search | 首页右上搜索卡（不在 nav） |
| 分区 Region | 左上角 logo 点开的浮层 |
| 收藏 Favorites / 历史 History / 稍后再看 WatchLater / 离线缓存 Cache / 我的订阅 Subscription | 「我的」页快捷入口/卡片进（不在 nav） |
| 消息 Messages（私信） | 首页顶栏（`HomePage.xaml.cs:478`） |
| UP 主空间 / 合集详情 / 番剧详情 / 我的空间 | 内嵌覆盖层（带返回头） |
| 播放器 PlayerWindow | 独立窗口（点任何视频） |
| 登录 LoginWindow / 下载 DownloadWindow / 确认 ConfirmDialog | 模态窗口 |
| 内置浏览器 BrowserWindow | 独立窗口（外链回退） |

- 顶层竖导航只有 **首页 / 动态 / 我的 / 设置** 四项（`ViewModels/MainViewModel.cs:167-170` 的 `NavPages`）。左侧 72px 轨道，图标上文字下（11px）；窄窗口（<1200）轨道收到 60px、只留图标（`MainWindow.xaml:102-131, 143-268`）。
- **收藏/历史从侧栏撤下、收进「我的」页**（2026-09-26 改版，`MainWindow.xaml:185-186`）。「我的」页是一张资料卡 + 4 个快捷入口（离线缓存/观看记录/我的订阅/稍后再看）+ 收藏夹卡片墙（`Views/Pages/MinePage.xaml:366-531`）。
- 搜索页不在导航栏上，唯一入口是首页右上角搜索卡（`MainViewModel.cs:158-166`）。分区是左上角 logo 点开的浮层（`MainWindow.xaml:397-443`）。
- **子页面不另开窗口**：UP 主主页/合集/番剧选集这类"从当前页点进去、要能退回来"的页面走 `EmbeddedHost` 覆盖层，自带"返回"头（`MainWindow.xaml:313-353`；`Services/NavigationDispatcher.cs:75-245`）。
- **页面常驻、只切 Visibility**：所有页面都是 `PageLayer` 的直接子元素，切走只 `Collapsed`，目标页先在旧页遮挡下完成布局再淡入（`MainWindow.xaml:284-311`）。注释给了实测数字：切回 830 张卡的首页，重建要 176ms、只切显隐 11ms。
- **浏览器式页面历史**：正常切页入历史栈，鼠标侧键/Esc 支持前进返回；子页面另有"来源页"字典，`GoBackFromChild` 走历史后退以保留前进栈（`MainViewModel.cs:51-146`）。
- 响应式只按**窗口宽度**分三档，带 20px 迟滞（1180/1200、1520/1540），单一真相源挂在根节点（`Helpers/Responsive.cs:16-81`）；窗口最小宽 840，理由是适配 1080×1920@125% 竖屏副屏（`MainWindow.xaml:12-17`）。
- 自绘标题栏，顶部只留 20px 可拖动区，窗口按钮做成浮层（`MainWindow.xaml:19-35, 375-394`）。

**对 bilidd**：我们的四个一级屏（登录/下载/任务/设置）天然比它扁，**不要复制它的"我的"中间层**。值得拿的是：顶层项少而稳定、"任务"这类运行态入口要常驻可点（BiliDesk 的下载状态只能在右上角浮条和离线缓存页看到，这是它产品形态的短板）；页面切换保留 DOM/状态、用 CSS 显隐而不是重建；窄窗口收文字留图标；页面历史/返回语义（GUI 里体现为"从预览返回输入""从任务详情返回列表"）。

## 2. 登录流

- 登录是**模态窗口**（400×600），由「我的」页的"去登录"打开，**不阻塞浏览**（`ViewModels/MainViewModel.cs:172-178`；`MinePage.xaml:151-158`）。
- 三种方式用分段控件切换：**扫码（默认）/ 密码 / 官方网页**（`Views/Windows/LoginWindow.xaml:95-100`）。
- 扫码是**本地绘制二维码**，不是嵌官方网页：passport 接口拿 url → 本地编码 → 矢量画到固定 240×240 白卡片上；卡片尺寸固定，换一张码不会跳（`LoginWindow.xaml:106-143`；`LoginWindow.xaml.cs:19-31, 270-296`）。
- 状态反馈：`QrStatusText` 说"打开手机客户端扫码"→"扫描成功，请在手机上点击「确认登录」"→过期时盖一层白色遮罩，给"点击刷新"按钮（`LoginWindow.xaml:121-138`；`LoginWindow.xaml.cs:310-346`）。轮询 2s 一次（`LoginWindow.xaml.cs:69-74`）。
- 密码方式不自己提交表单：打开官方登录页 + 自动填账号密码，用户过人机验证，**轮询 WebView2 档案里的 Cookie**，出现 `SESSDATA` 即成功（`LoginWindow.xaml:193-194`；`LoginWindow.xaml.cs:433-461, 628-646`）。
- 成功判定统一是拿到 `SESSDATA`；扫码这条还要把凭据同步进 WebView2 Profile（`LoginWindow.xaml.cs:656-720`）。登录态展示在「我的」页资料卡（头像/昵称/等级/硬币/经验），不占标题栏（`MinePage.xaml:183-290`）。

**对 bilidd**：二维码卡片定尺寸 + 三态遮罩（等待/已扫待确认/过期可刷新）+ 2s 轮询，直接对应 `login_qr_start/poll`，照抄这个交互模式即可。Cookie 粘贴是必要补充。**不要**做 WebView2 密码代填（Tauri 里是重活且有风险）。登录态应该做成顶栏常驻账号胶囊 + 登录页双态（未登录显示 QR，已登录显示账号/退出/刷新），而不是 BiliDesk 那种"藏在我的页里"。

## 3. 下载流（重点）

### 3.1 入口与默认值

- 三个入口：卡片右键"下载视频到本地"（`Views/Controls/VideoCard.xaml.cs:200-202, 652-661`）、动态卡右键（`DynamicCard.xaml.cs:428`）、播放器下载按钮（`PlayerWindow.Danmaku.cs:684-713`）。**卡片上没有可见下载按钮**，只有右键菜单。
- 默认清晰度：播放器传"当前实际 qn"，列表页传设置里的"默认画质"，所以用户"看着 1080P 点下载"时默认就是 1080P（`VideoCard.xaml.cs:658-660`；`PlayerWindow.Danmaku.cs:700-703`）。
- **没有批量下载**：全仓 grep"批量下载/全部下载"无命中（只有"终止全部下载"）；也没有下载队列页、并发设置、限速、代理、命名模板设置。连续点多个视频 = 多个并发任务各自跑。

### 3.2 下载选择窗（`Views/Windows/DownloadWindow.xaml/.cs`）

- 520 宽模态、`SizeToContent=Height`，版式强制"标题(自动) + 正文(可滚动) + 按钮(固定)"三行；正文加载后窗口会变高，必须**重新按 Owner 居中并夹进工作区**，否则底部按钮顶出屏幕（`DownloadWindow.xaml:51-61`；`xaml.cs:67-179`）。头部是 160×90 封面缩略图 + 标题 + "时长 · N 个可选清晰度"元信息。
- 三态：加载中（转圈+"正在读取可用清晰度…"）/ 失败（错误文案+"重试"）/ 内容；加载完成前"开始下载"禁用（`DownloadWindow.xaml.cs:429-453`）。
- 清晰度是**单选卡片**，54px 高一行：左边档位名，右边"`编码 · 约 1.2 GB`"；选中态用强调色实线 + 浅底（`DownloadWindow.xaml:15-48`；`xaml.cs:268-314`）。
- 只列**这次接口真实返回的档位**，不列"点了必然降级"的假项（`Models/DownloadModels.cs:8-13`）；8K/杜比视界/HDR 旁标"部分播放器可能不支持"（`DownloadWindow.xaml.cs:284-296`）。
- 默认档规则：**与当前/默认清晰度完全一致 → 不高于它的最高档 → 最高档**（降级比升级更符合预期，`DownloadModels.cs:136-162`）。
- 音轨只有一条信息行（"音轨: 自动选择可用最高音质"），下载总是取账号能拿到的最高音轨，不跟播放器的音质选择走（`DownloadModels.cs:48-53`）。没有 DASH 双流时显示兜底提示"只能下载已合并单流(最高 720P)"（`DownloadWindow.xaml.cs:242-256`）。
- 保存位置卡：完整路径 + "更改…" + "打开" + 预计文件名一行；勾选框"完成后打开所在文件夹"（`DownloadWindow.xaml:139-167`；`xaml.cs:324-377`）。"更改"直接改全局下载目录并 toast 提示。
- 点"开始下载"只组装 `VideoDownloadRequest` 并立刻关窗，真正下载由调用方后台跑（`DownloadWindow.xaml.cs:381-409`；`Helpers/DownloadActions.cs:16-63`）。

### 3.3 执行、进度与反馈（`Helpers/VideoDownloader.cs`、`Services/DownloadProgressService.cs`）

关键规则（都写进了代码注释，可直接转成 bilidd 的验收点）：

1. 先下 `.part`（名字带 GUID 后缀防并发撞名），**全部写完才改成正式文件名**，保证"看得见的文件一定是完整的"（`VideoDownloader.cs:22-25, 57-64, 162-164`）。
2. CDN 候选地址**逐个重试**（接口给的主/备地址分属不同 CDN，单条 403/超时不该让任务失败）；换线路前先删半截文件（`VideoDownloader.cs:296-341`）。
3. DASH 双流**串行**下载（先视频后音频），只报一个百分比，避免数字来回跳；音频进度接在视频字节数后面（`VideoDownloader.cs:101-122`）。
4. 总长优先用码率估算；估不出来时**不伪造百分比**，改显示累计 MB（`DownloadProgressService.cs:250-256`；`ActiveDownloadItem.cs:46-48`）。
5. 取消 = 用户决定，不是失败：删临时产物、提示"已取消下载"、绝不落到"下载失败"（`VideoDownloader.cs:190-197`）。
6. 合流失败自动兜底下 durl 单流，文件名如实改成"单流兜底"，不让"1080P.mp4"里装 360P（`VideoDownloader.cs:124-160, 257-294`）。
7. 成功顺序：先注销进度任务 → 写下载记录(downloads.json) → 应用内 toast"已保存 xxx" → **系统托盘通知"已保存到 <目录>"**（用户这时多半切走了）→ 可选在资源管理器选中文件；章节元数据是**增强项**，排在用户拿到文件之后（`VideoDownloader.cs:162-188, 206-255`）。
8. 进度中心只存数据不碰 UI：全局 **300ms 节流**；汇总文案规则 = 1 个任务显示"下载中 45%"，2-3 个显示"下载中 2 个 · 45% / 12%"，>3 个显示"下载中 N 个 · 总进度 x%"（`DownloadProgressService.cs:21-40, 121-141`）。
9. 任务阶段 vocabulary：Preparing/Downloading/Merging/Finalizing → "准备中…/下载中/正在合成音视频…/正在写入文件…"；已点中断时优先显示"正在中断…"（`ActiveDownloadItem.cs:82-93`）。
10. 右上角进度浮条：**只在"从无到有"时淡入一次，后续每次进度更新只换文字，绝不重播淡入**（修 issue #38"每 1% 闪一下"）；只有"终止"按钮可点，底板穿透（`Views/Controls/DownloadProgressBanner.xaml.cs:14-31, 72-109`）。多任务时点终止弹菜单选单个或"全部终止"，确认文案写明"已下载的部分会被删除"（`DownloadProgressBanner.xaml.cs:130-216`）。

### 3.4 下载完成后的管理（离线缓存页 `Views/Pages/CachePage.xaml`、`ViewModels/CacheViewModel.cs`）

- 页面 = "正在下载"区（封面/标题/清晰度/百分比/字节/阶段文案/"中断下载"）+ "已下载"文件列表（封面/标题/清晰度/时长/大小/时间，来自 `%LocalAppData%\BiliDesk\downloads.json` 的元数据索引，`Services/DownloadedVideoStore.cs`）；顶部总占用"N 个文件 · 共 XXX MB"，可"打开文件夹"。每次进页**重扫目录**，过滤 `.part`（`CacheViewModel.cs:239-315`）。
- 任务结束到重扫之间**延迟 600ms**，因为下载器是"先注销任务、再 File.Move/写记录"，抢在前面会扫到旧状态（`CacheViewModel.cs:184-213`）。
- 进度集合用"按 Job 引用对齐"而不是整体 Clear+Add，避免进度条每 300ms 闪一次（`CacheViewModel.cs:142-188`）。
- 已下载行可：应用内播放 / 在资源管理器定位 / 删除（删除前确认，删文件同时清元数据记录）。**没有**暂停/恢复/重试/失败原因/任务排队。

### 3.5 它缺什么（bilidd 必须补，也是差异化）

- 无批量：不能从收藏夹/稍后再看/清单多选"下载所选"，不能预览整张清单后确认。
- 无队列：点几次就并发几个，用户无法控制顺序/并发数/失败重排。
- 无暂停/恢复：只能"终止"，且终止会删半成品，只能从零重下（BiliDesk 注释明确"已下载的部分会被删除"）。
- 无失败列表/重试按钮/失败原因：失败只留一条 toast，进了缓存页也看不到是"没权限/链接过期/网络/合流失败"。
- 无命名模板/分层目录：固定"标题 (清晰度 编码).mp4"，重名加 " (1)"（`Helpers/FileNameUtil.cs:17-55`）。
- 无 ffmpeg 概念：它用纯 C# 的 `DashRemuxer` 合流；bilidd 走 ffmpeg，产品上必须把"ffmpeg 来源状态/缺失指引"做成设置页一等公民。

## 4. 列表交互（收藏 / 历史 / 稍后再看）

三个列表共用一个 `VideoListSelectionViewModel`（`ViewModels/VideoListSelectionViewModel.cs`），这套规则值得直接借：

- **编辑模式**：默认点卡片=播放；进入编辑后卡片左上角出选中圆标、点击变勾选，顶部标题换成"编辑收藏/选择要删除的记录"（`FavoritesPage.xaml:64, 306-415`；`HistoryPage.xaml:86`；`VideoCard.xaml.cs:287-300`）。
- **全选 = 当前可见项**：被全局屏蔽/被本页搜索筛掉的条目不算进全选基数，避免"全选删掉了看不见的东西"（`VideoListSelectionViewModel.cs:39-99`）。分页的收藏页文案改成"全选本页"（`FavoritesViewModel.cs:258-261`）。
- **批量操作有进度文案**："正在移出 40/120…"，期间禁用按钮防重复点击（`FavoritesViewModel.cs:175-190`；`HistoryViewModel.cs:254-264`）。
- 批量改选/批量灌数据时**压住逐条通知、整批结束只报一次**（`VideoListSelectionViewModel.cs:101-152`）。
- 顶栏"吸顶行"：左侧 tab/收藏夹 chips，右侧搜索胶囊；底部右下角浮层工具栏（刷新/编辑/返回上一级），滚动时吸顶（`FavoritesPage.xaml:139-268`；`HistoryPage.xaml:190-238`）。
- 收藏页：收藏夹 chips + "更多"弹窗；新建/删除收藏夹；**20 条/页页码分页**（不是无限滚动），"全选本页"（`FavoritesViewModel.cs:24-30, 40, 258-261`）；搜索走**服务端 keyword**，350ms 防抖，不清空旧列表（`FavoritesViewModel.cs:61-72, 668-701`）。
- 历史页：视频/直播间两个 tag（切类别重新拉接口，不是前端过滤）；搜索是**本地过滤**、250ms 防抖、命中卡片按帧恢复可见；零命中会"继续往下翻最多 10 页找"（`HistoryViewModel.cs:132-140, 411-523`）。
- 稍后再看：服务端一次给全，展示侧 **60 条/页**滚动加载、分帧生成容器（`WatchLaterViewModel.cs:16-29, 42-46`）。
- 卡片右键菜单**懒建**（第一次右键才建，省几百张卡的常驻菜单树）（`VideoCard.xaml.cs:106-118`）；页面可往菜单里追加自己的项（"移出收藏"）（`VideoCard.xaml.cs:80-191`）。
- 空状态都给可执行按钮（空收藏夹给"新建收藏夹"，零命中给"换关键词/清除搜索"），不是只有一个"重试"。

**对 bilidd**：任务表是主列表，应借的是"筛选排序条 + 批量操作 + 进度文案 + 确认"这套，可借 BiliDesk 的"全选=过滤后可见项"语义到任务批量操作（避免把被搜索/筛选隐藏的任务一起暂停/删除）。收藏/稍后再看如果 v1.5 做"列表页选条目下载"，可复用它 chips + 20/页分页 + 服务端搜索 + 多选入队。**不要**复制它三份列表页各自维护一套选择的旧账（它自己已经因为复制吃过亏，才收成基类）。

## 5. 设置页

- 5 个 tab：**通用 / 播放 / 快捷键 / 数据管理 / 关于**（`Models/SettingsSearchCatalog.cs:86`），顶部强调色胶囊分段控件（`Views/Pages/SettingsPage.xaml:147-159`）。
- **设置项搜索**：55 条静态行 + 15 条快捷键建了索引，字段 = Tab + 分组 + 行标题 + 同义词，命中后"切 Tab + 滚到那一行 + 高亮"；索引与 XAML 的契约由测试守着（改行名要同步，`SettingsSearchCatalog.cs:7-18, 77-95, 238-270`）。
- 行版式统一："标题 + 说明 + 右侧控件"；说明常写清后果/边界。例如"缓存位置"（`Views/Pages/Settings/SettingsTabs.xaml:1306-1347`）：完整路径换行显示（不省略，"用户要的就是到底存在哪"）+ "打开/更改/恢复默认"三按钮 + 提示"改位置只影响以后下载的视频，不搬走已下载的成品文件"。
- 与下载相关的设置**只有下载目录**；没有并发/限速/代理/命名模板/ffmpeg 设置（grep 实证）。这符合它"下载是附带功能"的定位，正好是 bilidd 要补的空白。
- 快捷键可改绑、冲突检测、一键恢复默认（`SettingsTabs.xaml:1712-1756`）；主题三态 + 自定义主题色 + 字体/字号/行距 + 亚克力材质（`Colors.Light.xaml`、`ThemeService.cs`）。

**对 bilidd**：设置页按"**分组卡片 + 行 + 说明 + 右控件**"做，组建议：常规（语言/主题/启动）/ 下载（目录、命名模板、目录分层、并发、on-conflict、限速、代理三模式、凭证后端）/ 工具（ffmpeg 来源状态）/ 关于与诊断。首版控制在 15-20 行；**行数超过 ~30 再加搜索**（BiliDesk 做到 55 行是功能膨胀，不是优点）。目录行的"打开/更改/恢复默认 + 只影响以后"三件套直接照做。

## 6. 可借鉴的 UX / 视觉细节

- 视觉语言：Windows 11 Fluent 浅/深两套色板；强调色是 **B 站粉 #FB7299**（`Themes/Accent.xaml:20-27`），强调色上的文字色按对比度动态算（`Colors.Light.xaml:46-52`）；语义色（热/新/未读红）**不跟主题色变**（`Colors.Light.xaml:110-119`）。
- 表面层级分得很细：页面底(AppBackground)/大面板(Panel)/卡片(Card)/磨砂浮层(Frosted)/浮层面板(Flyout，恒不透明防止透出文字)/悬浮控件(Floating，压在封面上所以必须不透明)（`Colors.Light.xaml:6-94`）。**压在封面/视频上的控件不能用半透明**，这是他们反复修过的坑。
- 动效：切页 170ms 淡入 + 上浮 8px（`MainWindow.xaml:301-311`）；进度条淡入 160-180ms；统一 ease-out。原则是"**状态更新不重播入场动画**"。
- 字号令牌 `Fs110…Fs220`、行高 `Lh190/200/210…`、圆角 8/12/14，全部走 DynamicResource（主题/字号可整体缩放）——对应 bilidd 的 theme.json 设计令牌。
- 文案风格：短句 + 括号补边界（"已保存到 <目录>"、"下载位置已改为 xx"、"已下载的部分会被删除"）；错误用 toast，同分钟最多弹两次，其余只进 errors.txt（`App.xaml.cs:388`）。
- 系统级反馈分层：应用内 toast（窗口可见时） vs 托盘系统通知（用户切走时）——下载完成必须两条都发（`VideoDownloader.cs:174-181`）。
- 并发/时序防护经验：写盘用临时文件 + 原子替换；列表刷新用代次(generation)丢弃过期响应；完成后延迟重扫目录；集合更新按引用对齐不整体重建。这些都是 GUI 桥接层要抄的"抗闪烁/抗竞态"做法。

## 7. 不该照搬

1. **播放器/弹幕/直播/评论/动态/追番/消息/搜索/首页推荐**：这是"B 站客户端"的主干，bilidd 首版一律不做。它们占了 BiliDesk 绝大部分代码与设置项，照搬 = 直接膨胀。
2. **"每视频一个模态选择窗 + 后台并发跑"**：单条下载很好，但批量 50 条时不可用（BiliDesk 根本没有批量）。bilidd 必须做成"入队"，选择/确认流程可以借，呈现方式不能借。
3. **右键菜单作为下载唯一入口**：对下载器是硬伤（可发现性差）。bilidd 的预览/清单行必须有可见主按钮"下载"。
4. **终止即删半成品**：bilidd driver 支持续传/暂停恢复，产品上要区分"暂停(保留断点)/取消(提示是否保留)"，不能学它一律删。
5. **55 行设置 + 主题色/字体导入/界面缩放/亚克力**：首版过度设计，等用户要再做。
6. **"我的"中间层 + 内嵌页 overlay + 多窗口播放器**：bilidd 四屏扁平导航即可；多窗口/tray/自动更新/内置浏览器后置。
7. **零虚拟化卡片墙**：BiliDesk 为此写了几千行分帧/懒建/内存回收；Tauri 前端列表该用虚拟滚动（任务几百行）而不是抄这套。
8. **自绘标题栏的 WPF 细节**（20px CaptionHeight、浮层窗口按钮）：Tauri 里要么用系统装饰，要么只做最小拖拽区，别复刻这些像素级补丁。

## 8. 给 bilidd GUI 首版的采纳建议（结论）

1. **屏幕**：4 屏扁平导航（下载 / 任务 / 登录 / 设置），任务页常驻并显示运行中数量；下载页 = URL 输入 + 解析预览；登录页独立双态；设置页分组卡片。不设"我的/首页"中间层。
2. **登录**：QR 定尺寸卡片 + 三态遮罩（等待/已扫待确认/过期刷新）+ 2s 轮询；Cookie 粘贴兜底；登录态顶栏胶囊；不做密码代填。
3. **下载流**：输入 → `resolve_preview` → 预览卡（标题/UP/时长/分P/可选画质音质/估算大小）→ 画质/音质/容器/输出目录/命名预览 → **入队**（不是关窗即忘）。列表链接 `resolve_list` → 清单预览表（支持/不支持计数、逐条勾选、总大小估算）→ 批量选项（并发/skip 已完成/分层/命名模板）→ 确认开始。沿用 BiliDesk 三条产品规则：**只列接口真实返回的档位**、**默认档=当前或设置默认（降级优先）**、**兜底要说清（单流/降级原因）**。
4. **任务页**：任务表（标题/UP/画质/状态阶段/百分比/字节/速度/目录/错误原因），批量组显示聚合进度；操作 = 暂停/恢复/取消/重试/打开文件/打开目录；沿用它的阶段文案（准备中/下载中/正在合成/正在收尾/正在中断）；全局汇总条用它的 1 个/2-3 个/>3 个文案规则；300ms 节流 + 进度更新不重播动画 + 破坏性操作二次确认。**补齐它没有的**：失败原因、重试、暂停恢复、队列顺序/并发控制。
5. **列表（收藏/稍后再看，v1.5）**：复用"全选=过滤后可见项"、"批量操作进度文案"、20/页分页、搜索防抖；入队按钮 + 已下载标记。
6. **设置**：15-20 行分组卡，目录行"打开/更改/恢复默认 + 只影响以后下载"；命名模板带实时文件名预览；并发/限速/代理/on-conflict/凭证后端/ffmpeg 来源状态；暂不做设置搜索（行数增长后再加）。
7. **视觉**：借 Fluent 的表面层级/语义色/令牌化/170ms 动效，强调色按 bilidd 设计用 B 站蓝 #00AEEC（粉作次强调）；压在封面上的控件不透明；窄窗口收文字。
8. **反馈分层**：应用内 toast（轻）+ 任务完成系统通知（用户不在窗口前）+ 失败原因进任务行/日志；不要只有一条转瞬即逝的 toast。

## 9. 证据索引（想复核时看这些文件）

| 主题 | 文件 |
| --- | --- |
| 导航/页面常驻/响应式/标题栏 | `BiliDesk/BiliDesk/MainWindow.xaml`、`ViewModels/MainViewModel.cs`、`Helpers/Responsive.cs` |
| 登录 | `Views/Windows/LoginWindow.xaml`、`LoginWindow.xaml.cs`、`Helpers/QrCode.cs`、`Services/PassportService.cs` |
| 下载选择窗 | `Views/Windows/DownloadWindow.xaml`、`.xaml.cs`、`Models/DownloadModels.cs` |
| 下载执行 | `Helpers/VideoDownloader.cs`、`Helpers/DashRemuxer.cs`、`Helpers/FileNameUtil.cs` |
| 进度/任务 | `Services/DownloadProgressService.cs`、`ViewModels/ActiveDownloadItem.cs`、`Views/Controls/DownloadProgressBanner.xaml.cs` |
| 下载完成管理 | `Views/Pages/CachePage.xaml`、`ViewModels/CacheViewModel.cs`、`Services/DownloadedVideoStore.cs` |
| 列表/多选/批量 | `ViewModels/VideoListSelectionViewModel.cs`、`FavoritesViewModel.cs`、`HistoryViewModel.cs`、`WatchLaterViewModel.cs`、`Views/Controls/VideoCard.xaml.cs` |
| 设置 | `Views/Pages/Settings/SettingsTabs.xaml`、`SettingsPage.xaml`、`Models/SettingsSearchCatalog.cs`、`ViewModels/SettingsViewModel.cs` |
| 主题/令牌 | `Themes/Colors.Light.xaml`、`Themes/Colors.Dark.xaml`、`Themes/Accent.xaml`、`Helpers/ThemeService.cs` |
