# stanzhai/bilidown（Rust 重写版）代码分析报告

> 分析对象：`D:\Projects\BiliDDown\references\stanzhai-bilidown`（stanzhai/bilidown，Bili23-Downloader 的 Rust 社区重写版，v2.21.0，GPL-3.0）
> 分析方式：纯静态只读代码阅读。所有引用为「相对项目根目录路径:行号」。标注「待确认」的条目是代码中未找到实现/接线、或行为无法仅凭静态阅读断言的地方。
> 重要背景：本项目是 Python 版 Bili23-Downloader 的**逐行为对齐移植**（几乎每个模块头注释都标明对应的 Python 源文件），且承诺用户数据（config.json + 三个 SQLite 库）与 Python 版无缝互读（README.md:26、docs/adr/0001-rust-gpui-kit-rewrite.md:20-24）。因此代码中大量「Python 如何如何」的注释本身就是协议行为的一手描述。同时重写仍在进行中：**部分能力在内核 crate 已完整实现并测试，但 app 层尚未接线**（代理、限速、匿名凭证自动供给链等，详见各节「坑」与文末待确认清单）。

---

## ① 项目概览

### 1.1 技术栈

- 语言/构建：Rust，cargo workspace，16 个 crate（crates/Cargo.toml:3），213 个 .rs 文件（含测试）。
- 异步/网络：tokio + reqwest（rustls/ring TLS）（docs/adr/0001-rust-gpui-kit-rewrite.md:29-31；crates/network/src/lib.rs:146-149）。
- GUI：gpui-kit（Longbridge GPUI 快照，精确锁版 =0.7.3）（crates/Cargo.toml:11-14）。
- 存储：rusqlite（SQLite，WAL）（crates/database/src/store.rs:11-28）；配置为 JSON（crates/config/src/lib.rs）。
- 弹幕：prost + vendored protoc 编译 B站 dm.proto 子集（crates/danmaku/build.rs:1-11、crates/danmaku/proto/dm.proto）。
- 混流：外部 ffmpeg 进程（内置 bundle/系统 PATH/自定义三级回退）（crates/ffmpeg/src/locate.rs:66-100）。
- 其他：axum 用于 MCP loopback 服务与 GeeTest 回调（ADR:29-32；crates/app/src/ui/login/server.rs 实际是手写 tokio TcpListener）。

### 1.2 架构与数据流

分层（依赖方向大致自上而下）：

| crate | 职责 | 核心文件 |
| --- | --- | --- |
| urls | 链接分类、b23.tv 短链展开、关键词提取 | src/classify.rs、src/expand.rs |
| auth | WBI 签名、匿名设备凭证链、扫码/短信/Cookie 登录、凭证状态 | src/wbi.rs、src/session.rs、src/login.rs、src/exclimbwuzhi.rs、src/murmur3.rs |
| network | 共享 HTTP 客户端（cookie jar/代理/签名钩子）、CDN 候选与探测 | src/lib.rs、src/cdn.rs、src/probe.rs |
| parsers | 15 类链接解析、playurl 获取与选流、预览状态机 | src/media_parser.rs、src/list.rs、src/playurl.rs、src/preview.rs、src/worker.rs |
| downloader | 分块下载引擎（Range/断点续传/重试/令牌桶） | src/lib.rs、src/bucket.rs、src/offset.rs、src/status.rs |
| tasks | 任务生命周期、单写线程、调度器、重复检测 | src/manager.rs、src/scheduler.rs、src/status.rs、src/duplicate.rs |
| database | 三个 SQLite 库的 schema 与迁移、TaskInfo JSON 模型、hash_id | src/store.rs、src/info.rs、src/hash_id.rs |
| ffmpeg / mux | ffmpeg argv 构造/进程驱动；下载后混流状态机 | ffmpeg/src/command.rs、runner.rs；mux/src/lib.rs |
| danmaku / extras / naming | 弹幕 protobuf→xml/ass/json；字幕/封面/章节/NFO；命名规则引擎 | danmaku/src/lib.rs；extras/src/{player,subtitles,cover,nfo}.rs |
| config / services | config.json 读写与版本迁移；i18n/日志/更新/通知 | config/src/lib.rs、config/src/defaults.json |
| app | gpui GUI + 启动引导 + 下载管线编排 + 登录控制器 | src/bootstrap.rs、src/download_pipeline.rs、src/pipeline_extras.rs、src/ui/parse/dispatch.rs、src/ui/login/controller.rs |
| mcp | 本地 loopback MCP 服务器（供 AI 客户端解析/建任务） | src/server.rs、src/tools/* |

端到端数据流（crates/app/src/download_pipeline.rs:1-21）：

```
链接 → urls::classify → parsers（view/season/list API）→ Episode 树
→ tasks::manager.create（hash_id 查重 + 命名规则冻结 + 编号）→ task.db download_task 表
→ bootstrap::driver_loop 每 500ms 扫描准入（download_parallel 1-10）
→ run_task 四阶段：
   1 parse：playurl 取流 → 画质/编码优先级解析 → CDN 探测定 URL+大小 → FileSpec 列表
   2 download：DownloadEngine 分块下载（offset 表持久化到 task.db data JSON）
   3 additional：弹幕 → player v2（字幕+章节共用一次请求）→ 封面 → NFO
   4 merge：mux::Merger 调 ffmpeg 混流/转码 → 临时名→最终名 rename → completed_task 表
```

驱动循环：crates/app/src/bootstrap.rs:88-213（准入逻辑 :126-150，500ms 扫描 :212）；进程级 tokio runtime 仅 2 个 worker 线程（bootstrap.rs:28-34），网络/下载 future 全部 `RUNTIME.spawn` 桥接，避免 gpui 主线程 EnterGuard 乱序 abort（bootstrap.rs:40-62 注释）。

### 1.3 用户数据目录

- config.json（含 Cookie 凭证节）+ task.db / thumbnail.db / history.db + 日志（GLOSSARY.md:165-168）。
- 目录名 bilidown，旧 Python 版目录 "Bili23 Downloader" 一次性整体改名迁移（crates/config/src/lib.rs:22-51）。
- 仓库内的 .db 文件只是测试夹具：crates/database/tests/fixtures/{task,thumbnail,history}.db。

---

## ② 主题一：B站 API 设计

### 2.1 实际调用的接口清单

以下全部来自代码中的常量与请求构造（GET 除非注明）。域名集中在 api.bilibili.com、passport.bilibili.com、www.bilibili.com、mall.bilibili.com。

**账号/设备/风控类（auth、network crate）**

| 接口 | 方法 | 关键参数 | 用途 | 出处 |
| --- | --- | --- | --- | --- |
| api.bilibili.com/x/web-interface/nav | GET | 无 | 登录态校验（isLogin/uname）+ 获取 wbi_img 密钥 | crates/auth/src/wbi.rs:31；crates/auth/src/login.rs:321-328 |
| api.bilibili.com/x/frontend/finger/spi | GET | 无 | 取 buvid3/buvid4（data.b_3/b_4） | crates/auth/src/session.rs:21,220-229 |
| api.bilibili.com/bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket | POST（参数全在 query，无 body） | key_id=ec02、hexsign、context[ts]、csrf | 取 bili_ticket | crates/auth/src/session.rs:22-24,243-259 |
| api.bilibili.com/x/internal/gaia-gateway/ExClimbWuzhi | POST（JSON body） | payload=字符串化的浏览器指纹 JSON | 激活 buvid3（gaia 风控） | crates/auth/src/exclimbwuzhi.rs:53；crates/auth/src/session.rs:265-286 |
| api.bilibili.com/x/web-interface/zone | GET | 无 | 出口地区判定（country_code）选 CDN 列表 | crates/network/src/cdn.rs:30,360-376 |
| passport.bilibili.com/x/passport-login/web/qrcode/generate | GET | source=main-fe-header、go_url、web_location=333.1007 | 申请登录二维码（url+qrcode_key） | crates/auth/src/login.rs:14-15,92-107 |
| passport.bilibili.com/x/passport-login/web/qrcode/poll | GET | qrcode_key | 轮询扫码状态；成功时 Set-Cookie 下发凭证 | crates/auth/src/login.rs:17,112-128 |
| passport.bilibili.com/x/passport-login/captcha | GET | source=main-fe-header、t=0.1867987009754133（硬编码） | GeeTest 初始化（token/gt/challenge） | crates/auth/src/login.rs:20-21,68-88 |
| passport.bilibili.com/x/passport-login/web/sms/send | POST（query 参数） | cid、tel、token、challenge、validate、seccode | 发短信验证码，返回 captcha_key | crates/auth/src/login.rs:23,140-162 |
| passport.bilibili.com/x/passport-login/web/login/sms | POST（query 参数） | cid、tel、code、captcha_key、go_url | 短信登录，Set-Cookie 下发凭证 | crates/auth/src/login.rs:25,166-186 |
| passport.bilibili.com/login/exit/v2 | POST（query 参数） | biliCSRF=bili_jct | 注销 | crates/auth/src/login.rs:27,308-316 |

**内容解析类（parsers crate）**

| 接口 | 方法 | 关键参数 | 用途 | 出处 |
| --- | --- | --- | --- | --- |
| /x/web-interface/wbi/view | GET | bvid | 投稿视频元数据/分P列表（wbi 签名） | crates/parsers/src/media_parser.rs:36,128-170 |
| /x/player/wbi/playurl | GET | bvid、cid、qn、fnver=0、**fnval=4048**、fourk=1 | 投稿视频取流（DASH，wbi 签名） | crates/parsers/src/playurl.rs:26,298-305 |
| /pgc/player/web/playurl | GET | bvid、cid、qn、fnver=0、**fnval=143312**、fourk=1 | 番剧/影视取流（**不签名**，响应包在 result） | crates/parsers/src/playurl.rs:27,323-333 |
| /pugv/player/web/playurl | GET | avid、cid、qn、fnver=0、**fnval=16**、fourk=1、ep_id | 课程取流（不签名） | crates/parsers/src/playurl.rs:28,349-358 |
| /x/player/wbi/v2 | GET | cid、bvid/aid、dm_img_* 指纹参数 | 播放器信息：字幕列表、章节 view_points、互动视频 graph_version | crates/extras/src/player.rs:9-36；crates/parsers/src/media_parser.rs:281-309 |
| /x/stein/edgeinfo_v2 | GET | bvid、graph_version、edge_id | 互动视频故事图 BFS 遍历 | crates/parsers/src/media_parser.rs:37,362-378 |
| /pgc/view/web/season | GET | ep_id 或 season_id | 番剧季度/剧集列表（result 信封） | crates/parsers/src/media_parser.rs:40,415-438 |
| /pgc/review/user | GET | media_id | md 号 → season_id | crates/parsers/src/media_parser.rs:39,457-469 |
| /pugv/view/web/season/v2 | GET | ep_id 或 season_id | 课程季度列表 | crates/parsers/src/media_parser.rs:41,519-527 |
| mall.bilibili.com/mall-search-items/items/course/section/play/detail | **POST JSON body** | courseId/lessonId/itemId/sectionId | 商城小节播放地址（videoUrl），本地合成 durl-only mp4 结构 | crates/parsers/src/playurl.rs:29-30,368-416 |
| /x/space/wbi/arc/search | GET | mid、pn、ps=40、tid=0、order=pubdate、keyword、platform=web、web_location=333.1387、dm_img_* | UP 主空间投稿列表（wbi 签名） | crates/parsers/src/list.rs:35,330-357 |
| /x/web-interface/card | GET | mid | UP 主昵称（按 mid 缓存，翻页不重复请求） | crates/parsers/src/list.rs:36,256-264 |
| /x/v3/fav/resource/list | GET | media_id、pn、ps=40、keyword、order=mtime、type=0、tid=0、platform=web | 收藏夹（服务端关键词搜索） | crates/parsers/src/list.rs:37,399-409 |
| /x/series/series | GET | series_id | 合集元信息探测（非合集返回非 0，注释提到 147002） | crates/parsers/src/list.rs:38,762-778 |
| /x/series/archives | GET | mid、current_mid=0、series_id、only_normal=true、sort=desc、ps=30、pn | 合集（series）视频列表 | crates/parsers/src/list.rs:39,742-751 |
| /x/polymer/web-space/seasons_archives_list | GET | mid、season_id、sort_reverse=false、page_size=30、page_num | 订阅合集（season）列表 | crates/parsers/src/list.rs:40-41,719-726 |
| /x/v2/history/toview/web | GET | pn、ps=20、viewed=0、key=关键词、asc=false、need_split=true、web_location=333.881 | 稍后再看（需登录） | crates/parsers/src/list.rs:43,838-846 |
| /x/web-interface/history/search | GET | pn、keyword、business=archive、add_time_start/end=0、arc_max/min_duration=0、device_type=0、web_location=333.1391 | 历史记录搜索（需登录） | crates/parsers/src/list.rs:44,936-946 |
| /x/web-interface/popular/series/one | GET | number、web_location=333.934 | 每周必看单期 | crates/parsers/src/list.rs:45,1052-1055 |
| www.bilibili.com/audio/music-service-c/web/song/info | GET | sid | au 单曲信息 | crates/parsers/src/audio.rs:14,84-97 |
| www.bilibili.com/audio/music-service-c/web/song/of-menu | GET | sid、pn=1、ps=100 | am 歌单曲目 | crates/parsers/src/audio.rs:15-16,99-110 |
| www.bilibili.com/audio/music-service-c/web/menu/info | GET | sid | 歌单标题 | crates/parsers/src/audio.rs:17 |
| www.bilibili.com/audio/music-service-c/web/url | GET | sid、privilege=2、quality=2 | 音频取流（强制 format=m4a） | crates/parsers/src/playurl.rs:31,423-437 |

**附加内容类（danmaku、extras crate）**

| 接口 | 方法 | 关键参数 | 用途 | 出处 |
| --- | --- | --- | --- | --- |
| /x/v2/dm/wbi/web/seg.so | GET（**protobuf 二进制响应**） | type=1、oid=cid、segment_index=1..ceil(时长/360s) | 分段弹幕 | crates/danmaku/src/lib.rs:25,104-153 |
| /x/web-interface/view/detail/tag | GET | （bvid 等） | NFO 元数据标签 | crates/extras/src/nfo.rs:25 |
| 封面 URL + `@.{suffix}` 装饰 | GET | suffix=jpg/png/avif/webp | 原图质量封面（hdslb 图床 URL 来自解析结果） | crates/extras/src/cover.rs:39-54 |
| player v2 返回的 subtitle_url | GET | 协议相对 URL 补 https: | 字幕 JSON（body[].from/to/content） | crates/extras/src/subtitles.rs:113-124 |
| b23.tv / bili2233.cn 短链 | GET 跟随重定向 | — | 展开为真实链接；最终 URL 仍是短链本身判为过期 | crates/urls/src/expand.rs:39-52 |
| 活动页（festival） | GET HTML | — | 正则刮 window.__INITIAL_STATE__ 里的 bvid | crates/urls/src/expand.rs:59-85 |

字幕/封面的真实 CDN 域名（如 aisubtitle.hdslb.com、i0.hdslb.com）**不在代码中硬编码**，全部来自 API 响应字段；代码只做协议相对 URL 补全与后缀装饰（subtitles.rs:113-122、cover.rs:47）。

### 2.2 接口版本差异（playurl 新旧版 / wbi 版）

- 投稿视频走**新版 wbi playurl**（/x/player/wbi/playurl，fnval=4048），番剧走**旧版 pgc playurl**（fnval=143312），课程走 pugv（fnval=16）——三者参数与信封都不同：video/cheese 的媒体体在 `data`，bangumi 在 `result`（crates/parsers/src/playurl.rs:308,333,360）。fnval 是位掩码，4048/143312/16 分别对应不同的流格式能力集（代码未解释位含义，注释仅标 Python 来源；位语义属外部协议知识，此处不展开）。
- view 用 wbi 版（/x/web-interface/wbi/view），season 用旧版（/pgc/view/web/season）。
- **签名门禁按解析类型二分**（crates/parsers/src/worker.rs:13-18）：

```rust
pub const WBI_PARSER_TYPES: [&str; 5] = ["video", "list", "space", "popular", "watch_later"];
pub const NO_WBI_PARSER_TYPES: [&str; 6] =
    ["bangumi", "cheese", "lesson", "favlist", "history", "audio"];
```

模块头注释明确：「给不期望签名的端点签名会触发 B站风控」（worker.rs:3-6）。注意 popular/watch_later 的路径并不含 /wbi/，但仍被归入签名组（worker.rs:63-75 的测试把 popular/series、toview 也列为 wbi 端点）——这是从 Python 版继承的分类。
- 商城课程是独立体系：POST JSON 到 mall.bilibili.com，返回 videoUrl 后**本地合成**一个 durl-only 的 mp4 playurl 结构（quality 固定 80），复用统一下载管线（playurl.rs:388-416）。
- 音频（au/am）取流后强制 `format="m4a"`（playurl.rs:431-432）。

### 2.3 WBI 签名实现细节（crates/auth/src/wbi.rs）

完整链条：nav 取密钥 → 混淆表重排 → 参数清洗排序 → MD5。

1. **mixin key 原料获取**：GET nav，从 `data.wbi_img.img_url / sub_url` 取 URL 的文件名去扩展名（Path.stem 语义）作为 img_key/sub_key（wbi.rs:36-57）。例：`https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png` → `7cd084941338484aae1ad9425b84077c`（crates/auth/tests/vectors.rs:66-77）。
2. **混淆表**：64 元素索引置换表 MIXIN_KEY_ENC_TAB（wbi.rs:17-21），对 `img_key+sub_key` 拼接串按表取前 32 个索引得 32 字符 mixin key（wbi.rs:62-72）：

```rust
pub const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];
// mixin_key: for &i in TAB.iter().take(32) { key.push(orig.as_bytes()[i] as char) }
```

3. **w_rid 计算**（enc_wbi，wbi.rs:126-149）：
   - 每个参数值先剔除 `!'()*` 五个字符（wbi.rs:28,120-122）；
   - 追加 `wts`（unix 秒）后**按键名排序**；
   - 以 urllib.parse.urlencode 语义编码：空格→`+`，非保留字节→大写 `%XX`（wbi.rs:95-118）；
   - `w_rid = md5(query_string + mixin_key)` 的 32 位小写 hex；最终 query 把 w_rid 附在末尾（wbi.rs:85-90）。
   - 参考向量（测试钉死）：img=7cd0…、sub=4932…、params foo=bar'b(a)z!* & n=12、wts=1772841600 → `w_rid=ee8d391467694942682caea256bab88d`，query=`foo=barbaz&n=12&wts=1772841600&w_rid=…`（crates/auth/tests/vectors.rs:19-32）。
4. **密钥生命周期**：WbiKeyStore 进程内共享、**从不落盘**（wbi.rs:243-250 注释：Python 端 save=False，避免陈旧密钥下次启动签出 -403）。ensure() 为单飞（single-flight）懒加载：锁内二次检查 ready，30 秒节流（FETCH_THROTTLE_SECONDS=30.0，wbi.rs:290-326）。
5. **签名器挂载**：实现 network::RequestSigner trait，按 **host 门禁**只对 api.bilibili.com（含尾点变体）签名（wbi.rs:179-219）；密钥未就绪时返回空参数列表——**宁可发无签名请求让服务器报错，也不本地拒绝**（wbi.rs:235-239 注释）。
6. **app 侧等待策略**：解析前若类型属 wbi 组且密钥未就绪，wait_for_wbi_keys 以 500ms 轮询、每 10 tick 踢一次 ensure(nav)、65s 上限（crates/app/src/ui/parse/dispatch.rs:23-27,254-276；crates/app/src/ui/parse/screen.rs:436-452）。
7. **一个巧妙的实现细节**：每次解析都新建 ParseService（新 WbiKeyStore）（screen.rs:424-428）。no-wbi 家族不会触发 nav 取密钥，store 恒空 → sign() 恒返回空 → 天然实现「按家族不签名」，无需 per-path 黑名单。但注意：signer 的门禁**只看 host 不看 path**，wbi 家族解析中同 host 的其它请求（如 card）一旦密钥就绪也会被签名；wbi.rs:162-164 注释声称对 nav/pgc/passport「绕开」，与实现不完全一致（nav 本身在 api.bilibili.com 上，密钥就绪后也会被附加 wts/w_rid）。「待确认」：服务器对多签参数的容忍度。
8. **AuthState 里的 img_key/sub_key 字段**（session.rs:74-77）仅为 config.json 文件形状兼容而保留；app 代码从不读写它们（grep 无命中），WbiKeyStore 也不从 config 加载——密钥永远是会话级的。

### 2.4 buvid3/buvid4、dm_img 等风控参数生成

**匿名设备凭证链**（crates/auth/src/session.rs:183-260，Session::init）：
顺序 = get_buvid（未过期跳过）→ uuid/b_lsid/b_nut/buvid_fp → cookie 同步 → ExClimbWuzhi；get_bili_ticket 独立（未过期跳过）。

- **buvid3/buvid4**：GET finger/spi，取 `data.b_3 / data.b_4`；过期时间设为「下一天零点」（timestamp_next_day，UTC 日近似，注释承认与 Python 本地时区有几小时偏差）（session.rs:220-229,149-156）。
- **_uuid**：字符集 `"123456789ABCDEF" + "10"`（注意 "10" 是两字符字面量），按 [8,4,4,4,12] 段随机拼接，再加 `{now % 100000}` 补零 5 位 + `"infoc"` 后缀（session.rs:110-127）。
- **b_lsid**：8 位随机大写 hex + `_` + 时间戳大写 hex（session.rs:129-137）。
- **b_nut**：当前 unix 秒（session.rs:234）。
- **buvid_fp**：murmur3_x64_128(User-Agent, seed=31)，输出 `hex(h1)+hex(h2)`（低 64 位在前，**不补零**，与 Python `hex(m&(MOD-1))[2:]+hex(m>>64)[2:]` 对齐）（session.rs:31,235；crates/auth/src/murmur3.rs:91-96）。参考向量：默认 UA → `7fe1916b46b7235c95fda0c2387f3114`（crates/auth/tests/vectors.rs:80-84）。
- **bili_ticket**：POST GenWebTicket，query 参数 `key_id=ec02`、`hexsign=HMAC-SHA256(key="XgwSnGZ1p", msg="ts{ts}")` hex、`context[ts]=ts`、`csrf=bili_jct`；有效期 now+3 天（session.rs:30,139-147,243-259）。hexsign 参考向量见 vectors.rs:104-113。
- **ExClimbWuzhi（buvid3 激活）**：POST gaia-gateway，body 是**双层字符串化 JSON**：外层 `{"payload": "<内层 JSON 字符串>"}`，且必须用 Python json.dumps 默认分隔符（`, ` / `: `、保持插入序）逐字节复刻——为此专门实现了 dumps_python（crates/auth/src/exclimbwuzhi.rs:10-30,57-84）。内层是混淆字段名的浏览器指纹：`3064=1`、`5062=时间戳ms`、`03bf=URL编码的 www.bilibili.com`、`39c8="333.1007.fp.risk"`、`6e7c="1699x794"`（屏幕）、`df35=uuid`、`07a4="zh-CN"`、`3c43=设备信息对象`、`54ef=AB 测试 JSON 字符串`（exclimbwuzhi.rs:58-87）。设备信息**硬编码**了一台 "Windows + Chrome + NVIDIA RTX 4060 Laptop" 的完整指纹：Win32 平台、Asia/Shanghai 时区、WebGL 扩展/参数全表、PDF 查看器列表、canvas base64 片段、字体列表等（exclimbwuzhi.rs:89-128,130-158,160-200）。

**dm_img 系列（播放器/空间接口的反爬指纹）**：三处硬编码，值随端点不同：
- player v2（字幕/章节）：`dm_img_list=[]`、`dm_img_str="V2ViR0wgMS4wIChPcGVuR0wgRVMgMi4wIENocm9taXVtKQ"`（base64 的 "WebGL 1.0 (OpenGL ES 2.0 Chromium)"）、`dm_cover_img_str`=base64 的 ANGLE/RTX 4060 renderer 串、`dm_img_inter={"ds":[],"wh":[5231,6067,75],"of":[475,950,475]}`（crates/extras/src/player.rs:12-28）。
- 空间 arc/search：同前两个 base64 串，dm_img_inter 的 wh/of 换成 [3688,4546,12]/[119,238,119]（crates/parsers/src/list.rs:343-355）。
- 互动视频 player v2：wh/of 又是另一组 [5073,6031,29]/[206,412,206]（crates/parsers/src/media_parser.rs:286-298）。
这些数值模拟浏览器窗口尺寸/偏移的随机采样，但**每个端点固定一组**，全体用户相同。

**web_location 埋点**：按页面来源硬编码——登录 333.1007（login.rs:96）、空间/收藏夹/合集 333.1387（list.rs:342,408,725,750）、稍后再看 333.881（list.rs:845）、历史 333.1391（list.rs:945）、每周必看 333.934（list.rs:1054）、互动视频 1315873（media_parser.rs:285）。

**固定 cookie 对**：匿名集里恒带 `CURRENT_FNVAL=4048`、`CURRENT_QUALITY=0`（session.rs:364-365），与 playurl 请求的 fnval 呼应。

**设计亮点与坑**：
- 亮点：签名/指纹/凭证全部纯函数化 + 参考向量测试（vectors.rs），可离线验证与 Python 逐字节一致；dumps_python 这种「序列化语义也是协议一部分」的意识非常到位。
- 坑 1：**ExClimbWuzhi/dm_img 指纹全体用户同一台 "RTX 4060"**，设备维度无熵；若风控按指纹聚类，这是显著特征。
- 坑 2：uuid/b_lsid 的随机源是 `StdRng::seed_from_u64(rng_seed)`，而 app 生产路径传 `rng_seed: 0`（crates/app/src/ui/login/controller.rs:312；session.rs:419-424 注释声称生产会传真熵源，实际未见）——随机段是固定序列，只有时间戳段在变。「待确认」是否有其它调用点传真实种子（grep 仅见 0）。
- 坑 3：**Session::init() 匿名供给链在 app 中无调用点**（grep 全仓库仅 auth 内部与测试）。Rust 版启动只从 config.json 读取既有 buvid/ticket 并 seed cookie（bootstrap.rs:101-107、ui/mod.rs:160-174）；全新安装（无 Python 遗留数据）时 buvid3/bili_ticket 为空是否影响取流，「待确认」。

---

## ③ 主题二：模拟客户端行为发请求

### 3.1 HTTP 客户端构造（crates/network/src/lib.rs）

一个共享 reqwest Client + 共享 cookie jar，Clone 共享同一 jar（lib.rs:97-104）：

```rust
let mut builder = Client::builder()
    .user_agent(options.user_agent)          // config Advanced.user_agent
    .default_headers(default_headers())      // 仅 Referer: https://www.bilibili.com/
    .read_timeout(READ_WRITE_TIMEOUT)        // 5s（每次读）
    .connect_timeout(CONNECT_TIMEOUT)        // 15s（含 TLS 握手，弱网友好）
    .redirect(reqwest::redirect::Policy::limited(10));
// rustls ring provider 进程级安装（lib.rs:149）
// cookie_provider(Arc<Jar>)（lib.rs:167-168）
```
（lib.rs:22-27,145-169,340-344）

- **UA 默认值**：`Mozilla/5.0 (Windows NT 10.0; Win64; x64) … Chrome/147.0.0.0 Safari/537.36 Edg/147.0.0.0`（Edge 变体，可配置）（crates/config/src/lib.rs:30；crates/config/src/defaults.json:80）。
- **请求头策略**：默认头只有 Referer；**没有设置 Origin**（grep network crate 无 Origin 头）；Cookie 由 jar 自动携带。没有 Accept-Language 等其它浏览器头的伪装。
- **Cookie 拼装**：显式 set_cookie 以 `Domain=.bilibili.com; Path=/` 写入 jar（域 cookie，匹配全部子域），同时记入 persisted 列表（lib.rs:304-315,346-360）。匿名集 10 项 + 登录集 4 项（见主题三）。响应 Set-Cookie 只进 jar 不进 persisted 列表，登录成功靠 jar_cookie_header 收割（lib.rs:322-332；session.rs:306-338）。
- **POST 形态**：GenWebTicket/短信/登录/注销沿用 Python httpx 的「参数全在 query、body 为空」形态（post_params，session.rs:395-417）；sms_send/sms_login 走 post_json 但 body 是 Null（login.rs:154-156,180-182）。ExClimbWuzhi 是唯一带真实 JSON body 的 POST（session.rs:271-282）。
- **探测专用客户端**：HttpClient::probe 无签名器、空 jar（CDN 鉴权在 query 参数里，不能带 cookie 污染）、5s 硬超时、pool_max_idle_per_host(16)（lib.rs:185-216）。
- **代理**：三模式 None（显式 no_proxy，忽略环境代理）/System（reqwest 默认吃系统/环境代理）/Manual（http://user:pass@host:port）（lib.rs:30-46,157-165,362-373）。**坑：app 所有生产客户端构造点都传 ProxyConfig::none()**（bootstrap.rs:94、ui/mod.rs:168、ui/parse/dispatch.rs:210、ui/download_options/mod.rs:1160），设置界面有完整代理配置项（ui/settings/screen.rs:1392-1419）但未见消费代码——代理功能疑似未接线（待确认）。

### 3.2 并发控制与限速/节流

| 层级 | 机制 | 数值 | 出处 |
| --- | --- | --- | --- |
| 任务级并发 | driver_loop 准入 + running 集合 | download_parallel，clamp 1-10（默认配置 1，代码 fallback 3） | bootstrap.rs:126-150；defaults.json:169；scheduler.rs:43-50 |
| 文件内分块并发 | tokio Semaphore + JoinSet | download_thread，clamp 1-10（默认 4） | downloader/src/lib.rs:589-603；scheduler.rs:60-65 |
| CDN 探测并发 | FuturesUnordered 滑动窗口 | 4 个在飞，完成一个补一个 | network/src/probe.rs:28,191-243 |
| 列表自动翻页节流 | 页间 sleep | 默认 2s（auto_parse_interval） | parsers/src/auto_parse.rs:16-18,100-101；defaults.json:202 |
| 扫码轮询 | 1s timer + generation token | 1s | app/src/ui/login/screen.rs:247-256 |
| 短信重发 | 60s 倒计时 | 60→1 | app/src/ui/login/model.rs:47,117-133 |
| 全局限速 | 令牌桶（rate=0 不限速），100ms 睡眠切片可被 stop 打断 | 可配 speed_limit_rate | downloader/src/bucket.rs:81-117 |

**坑：限速未接线**——scheduler 两处构造引擎都传 `TokenBucketHandle::unlimited()`（scheduler.rs:92,141），`EngineControl::set_speed_limit`（downloader/lib.rs:135-137）全仓库无生产调用者；defaults.json:177-178 有 speed_limit_enabled/rate 配置、设置页有按钮（settings/screen.rs:836），但未见读取并下发到 bucket 的代码（待确认）。
**没有全局请求速率限制器**：API 请求侧的节流只有翻页间隔与 WBI nav 的 30s 节流；i18n 文案直接警告「分页过多、频率过快可能导致解析失败并封禁 IP」（crates/services/src/i18n_data.rs:127,1628）——把频率责任交给用户。

### 3.3 重试与退避策略（下载引擎，crates/downloader/src/lib.rs）

两级重试，语义与 Python 版逐条对齐：

- **块级**：每块最多 5 次失败重试（MAX_CHUNK_RETRIES=5），退避 `min(2^(attempt-1), 8)` 秒（1/2/4/8s）；**有进展的轮次免费**——服务器少给了字节但 offset 前进了，下一轮从新 offset 继续且不消耗重试次数（lib.rs:40-45,750-789）；另有 MAX_ROUNDS=20 的总轮次上限防「每轮都进展但永远下不完」（lib.rs:41-43,745）。
- **任务级**：auto_retry 配额 1-20（默认 5），延迟 `min(30 * 2^n, 300)` 秒（代码 `30u64 << (attempt-1).min(4)` 再 clamp 300）；**任何确认的进度变化（含归零重下）都重置配额**（lib.rs:385-411）；倒计时期间状态保持 FAILED 防止调度器提前捡走（downloader/src/status.rs:14-18），倒计时用 100ms 切片睡眠可被暂停/取消打断（lib.rs:355-372,530-540）。
- **HTTP 状态分类**（块级请求）：400/401/403/404/405/410/416 → Permanent（不重试）；408/429/5xx → Retryable；其它 4xx 默认 Permanent（lib.rs:822-838）。
- **206 守卫**：Range 请求若返回非 206（服务器忽略 Range 给了全文件），**整轮丢弃绝不写盘**——否则会把兄弟块正在写的数据覆盖掉；该块从最后可信 offset 重来（lib.rs:839-848,757-764）。
- **封面下载**：仅对传输层错误（连接/超时）重试，最多 3 次；HTTP 错误状态直接抛出（crates/extras/src/cover.rs:82-93,107-114）。
- **API 请求侧没有自动重试**：HttpClient 的 get/post 一次失败即返回 Err（network/lib.rs:229-298）；解析失败直接 toast。重试只存在于下载与封面路径。

### 3.4 代理与 CDN 节点处理（crates/network/src/cdn.rs、probe.rs）

这是本项目最有特色的部分之一：

1. **地区判定**：GET zone，country_code ∈ {86,852,853,886} → CN，否则 OV；港澳台按**实测 CDN 可达性**归 CN 而非行政区划（cdn.rs:25-27,360-376）。code≠0（如 -352 风控）→ None，由调用方决定回退（cdn.rs:637 测试）。
2. **镜像列表**：CN 8 个 upos-sz-mirror*（HUAWEI×3/TENCENT×3/ALIYUN×2），OV 2 个（aliov/cosov）；**Akamai 被刻意剔除**——改写链接到它无论出口在哪都 403，纯浪费探测位（cdn.rs:71-99；config 迁移也会剔除旧 Akamai 项，config/lib.rs:276-300）。
3. **PCDN/P2P 黑名单**：host 包含 mcdn/pcdn/szbdyd.com/mountaintoys.cn/nexusedgeio.com/ahdohpiechei.com 或等于 upos-sz-mirror14b（HEAD 404、GET 断连）的链接直接过滤；只匹配 host 不匹配 query，防误杀（cdn.rs:247-274）。全部被滤空时回退原始链接——「差链接好过没链接」（cdn.rs:334-341）。
4. **host 改写**：把每条 playurl 链接的 host 换成每个镜像（保留 path+query，即保留 upsig 等鉴权参数；支持 host:port），商城课程链接（/mallxcodeboss/ 或 gen=playurlv2_itemsvideo）跳过改写（cdn.rs:276-321）。
5. **两层偏好排序**：prefer_provider=true 时「镜像层在前、原始调度层在后」，反之亦然；两层**分别**去重排序，冷却中的 host 只沉到**本层**尾部，不会越过层间偏好（cdn.rs:323-355）。
6. **全局 host 健康**：进程级共享（批量下载多任务同时 resolve 不重复踩死节点）；连续 2 次探测失败 → 冷却 180s；**降级不剔除**（可能是本地网络故障，剔除会清空列表）；成功即清零；冷却到期自动复位（cdn.rs:117-205）。
7. **探测协议**：HEAD 优先；405 或拿不到可用 size 时回退 `Range: bytes=0-0` GET；size 提取规则：Content-Type 含 text/json → 0（伪装成 200 的错误页）；Content-Range 的 total 优先于 Content-Length；size 必须 > min_file_size（下载侧 1024，预览侧 10240）（probe.rs:56-86,107-163；playurl.rs:843-859）。
8. **滑动窗口扫描**：4 并发，按**列表位置**取第一个命中（列表序=用户镜像偏好）；同 host 一旦确认失败，其余候选跳过不发请求；**无总时间预算**（注释：时间截断会把「还有候选没试」误判为「节点全坏」），总耗时由结构约束（每 host 至多一次、每候选至多两请求）（probe.rs:1-17,191-243）。
9. **inconclusive 分类**：reqwest 连接池排队超时（错误串含 "pool"）算「不确定」而非节点失败，不进健康统计；全败后给 inconclusive 候选**恰好一次**补赛（probe.rs:88-101,165-173,267-274）。
10. 失败信息按 host 数报告：「12 个候选覆盖 4 个 CDN 节点，均已探测失败」（probe.rs:44-54）。

### 3.5 「像浏览器」的整体策略与局限

做了：可配置桌面 Edge UA、全站 Referer、完整匿名 cookie 集（buvid3/4、_uuid、b_lsid、b_nut、buvid_fp、bili_ticket、CURRENT_FNVAL）、ExClimbWuzhi 设备指纹激活、dm_img 播放器指纹、web_location 埋点、GeeTest 真人验证码走真实浏览器/webview。
没做：TLS 指纹伪装（rustls 而非浏览器 TLS 栈）、HTTP/2 帧序伪装、Origin/Accept-Language 等头补全、指纹随机化。属于「参数级伪装」而非「传输层伪装」路线。

---

## ④ 主题三：登录态持久化

### 4.1 支持的登录方式

扫码（QR）、短信（SMS + GeeTest）、Cookie 粘贴三种（crates/auth/src/login.rs:1-6；README.md:50），另有注销。

### 4.2 扫码登录完整流程

1. **申请**：GET qrcode/generate，参数 source=main-fe-header、go_url=https://www.bilibili.com/、web_location=333.1007 → `data.url`（二维码内容）+ `data.qrcode_key`（轮询凭据）（login.rs:92-107）。
2. **渲染**：本地 qrcode crate 编码 + 自绘 PNG（白底黑块、quiet zone 4、160×160 显示），不走 B站二维码图片接口（crates/app/src/ui/login/qrcode_png.rs:1-47）。
3. **轮询**：GET qrcode/poll?qrcode_key=…，**1 秒一次**，generation token 丢弃对话框关闭后的陈旧 tick（crates/app/src/ui/login/screen.rs:10-11,247-256）。状态码取 `data.code`（注意是 data 内层 code，不是外层信封 code）：

```rust
pub enum QRCodeScanStatus {
    WaitingForScan = 86101,        // 未扫码
    WaitingForConfirmation = 86090,// 已扫码待确认
    Success = 0,                   // 成功
    Expired = 86038,               // 二维码过期（其它未知码也归为 Expired）
}
```
（login.rs:29-47,112-128）
4. **成功取凭证**：poll 成功响应的 **Set-Cookie 已把凭证种进共享 jar**；capture_login_cookies 从 jar 的请求头视角（jar_cookie_header）收割 4 个登录 cookie 写入 AuthState 并置 is_login=true（login.rs:124-126；session.rs:306-338）。收割优先 live jar、回退 persisted 快照——注释记录了一个真实 bug：早期只读 persisted 列表导致「登录成功按钮永远显示未登录」（login.rs:384-388 测试注释）。
5. 成功后关对话框、刷新 uname（nav）并持久化（ui/mod.rs:404-449）。
6. **refresh_token**：poll 成功响应里有 refresh_token 字段，但**代码未消费**（仅出现在 wiremock 测试夹具 controller.rs:398,597）；无令牌刷新逻辑（待确认是否计划实现）。

### 4.3 短信登录流程

1. GET captcha（硬编码 t=0.1867987009754133）→ token + geetest.gt/challenge（login.rs:68-88）。
2. 起 **loopback HTTP 服务 127.0.0.1:2333**（端口被 captcha.html 里的 JS 硬编码），仅三条路由：OPTIONS 预检（CORS）、GET /geetest/captcha/init（下发 challenge/gt）、POST /geetest/captcha/callback（收 challenge/seccode/validate）（crates/app/src/ui/login/server.rs:1-25,50-90）。
3. 打开内嵌 webview/系统浏览器页面跑 GeeTest，解题结果 POST 回 loopback（ADR:31-32；controller.rs:118-128）。
4. POST sms/send（cid 国际区号、tel、token/challenge/validate/seccode）→ `data.captcha_key`；启动 60s 重发倒计时（login.rs:140-162；model.rs:117-133）。
5. POST sms/login（cid、tel、code、captcha_key、go_url）→ Set-Cookie 入 jar → capture_login_cookies（login.rs:166-186）。

### 4.4 Cookie 粘贴登录

parse_cookies 接受三种形态：`Cookie:` 头字符串、`k=v; …`（换行等价分号）、全字符串值的 JSON 对象（login.rs:198-228）。必须有 SESSDATA；只应用 4 个登录键 `LOGIN_COOKIE_KEYS = ["SESSDATA","bili_jct","DedeUserID","DedeUserID__ckMd5"]`（login.rs:230-263）。随后 GET nav 验证 `data.isLogin`：true → 收割持久化；false → **回滚**（清空刚种的 4 键、按旧状态重新 seed），顺带 store_from_nav 更新 wbi 密钥（login.rs:265-293）。

### 4.5 关键凭证字段与用途

| 字段 | 用途 | 证据 |
| --- | --- | --- |
| SESSDATA | 会话凭证（登录态核心）；Cookie 登录的必需项 | login.rs:253-254；session.rs:72-73 |
| bili_jct | CSRF token：注销的 biliCSRF 参数、GenWebTicket 的 csrf 参数 | login.rs:309；session.rs:248 |
| DedeUserID | 用户 uid | session.rs:60-65；login.rs:231-232 |
| DedeUserID__ckMd5 | uid 校验 md5（随登录集携带） | session.rs:66-71,374 |
| buvid3/buvid4 | 设备标识（finger/spi 下发，ExClimbWuzhi 激活） | session.rs:220-239 |
| buvid_fp | UA 的 murmur3 指纹 | session.rs:235 |
| _uuid / b_lsid / b_nut | 设备/会话追踪 cookie | session.rs:110-137,356-358 |
| bili_ticket(+expires) | web ticket，3 天有效 | session.rs:243-259 |
| CURRENT_FNVAL=4048 / CURRENT_QUALITY=0 | 固定播放偏好 cookie | session.rs:364-365 |
| uname | 界面显示（nav 刷新） | ui/mod.rs:415-449 |

cookie 下发分两组：visitor 10 项（所有 bilibili 客户端必带）+ login 4 项（is_login 时追加），统一 `Domain=.bilibili.com, Path=/`（session.rs:351-393）。

### 4.6 存储介质与格式

**凭证存 config.json 的 Cookie 节（JSON，不是 SQLite）**：
- AuthState serde 字段名与 Python config.json 1:1（含 DedeUserID/SESSDATA 大小写重命名）（session.rs:33-80；defaults.json:2-19）。
- 读：from_config_file 只取 Cookie 节；**is_login=true 但 SESSDATA 为空 → 归一化为未登录**（陈旧标志防御）（session.rs:87-95；ui/mod.rs:545-552）。
- 写：save_to_config_file 保留其它节不动，整文件 pretty JSON 写回（session.rs:97-107）；ConfigStore 侧保存是**临时文件 + rename 原子替换**（config/lib.rs:191-196,320-335），且生产 ConfigStore 是进程级共享句柄，根治「长生命周期快照整文件写回覆盖他人改动」（config/lib.rs:55-58）。
- 登录成功/注销/uname 刷新都会 persist（controller.rs:316-320；ui/mod.rs:438-443,460-468）。

**任务/历史/封面存三个 SQLite 库**（crates/database/src/store.rs）：

```sql
-- task.db（store.rs:75-94）
CREATE TABLE IF NOT EXISTS "download_task" (
    "id" INTEGER UNIQUE, "task_id" TEXT UNIQUE, "hash_id" TEXT,
    "cover_id" TEXT, "title" TEXT, "created_time" INTEGER, "data" TEXT,
    PRIMARY KEY("id" AUTOINCREMENT));
CREATE TABLE IF NOT EXISTS "completed_task" ( … "completed_time" INTEGER … );
-- thumbnail.db（store.rs:540-546）
CREATE TABLE IF NOT EXISTS "thumbnail" (
    "id" INTEGER UNIQUE, "cover_id" TEXT UNIQUE, "created_time" INTEGER, "cover" BLOB, …);
-- history.db（store.rs:622-630）
CREATE TABLE IF NOT EXISTS "history" (
    "id" INTEGER UNIQUE, "history_id" TEXT UNIQUE, "title" TEXT, "url" TEXT, "type" TEXT, "created_time" INTEGER, …);
```

- 连接参数：WAL（已 WAL 则跳过切换避免排它锁）、synchronous=NORMAL、busy_timeout 30s（store.rs:16-28）。
- `data` 列 = 完整 TaskInfo JSON：六节 Basic/File/Episode/Download/Options/Naming，字段序与 Python dataclass 一致，未知键 flatten 保留（旧版写的额外字段 round-trip 不丢）（database/src/info.rs:1-6,157-178）。**断点续传的 chunk_offsets 就藏在 Download.files[file_key].chunk_offsets**（info.rs:100-118；downloader/src/offset.rs:1-12）。
- 迁移：缺列 → 单事务 DROP+重建+回填；`PRAGMA user_version` < HASH_ID_VERSION → 全表重算 hash_id（失败不动版本号，下次启动重试）（store.rs:146-250）。
- hash_id（重复下载检测）：按内容类型位（VIDEO/BANGUMI/CHEESE/AUDIO/LESSON）选不同身份字段集（bvid/cid/aid/ep_id/sid/…），**Python json.dumps(sort_keys, ensure_ascii=True, 紧凑分隔符) 字节等价序列化后 MD5**——连非 ASCII 的 \uXXXX 转义（含代理对）都复刻（database/src/hash_id.rs:13-124）。
- thumbnail.db 超 150MB → DELETE 全表 + VACUUM（封面可再生；只 DELETE 不缩文件会每次启动重复触发清理）（store.rs:527-565）；写入用 INSERT OR REPLACE 自愈坏行（store.rs:584-593）。
- history.db 按 URL 去重、事务内裁剪到最新 100 条（store.rs:659-684）。
- **写路径**：task.db 所有写操作走**专用单写线程**（mpsc channel），进度快照 latest-wins 合并；结构性操作（增/删/移表）先 flush 待定快照，保证 UPDATE 不会先于 INSERT 落盘；临时文件删除另有独立线程（tasks/src/manager.rs:1-7,73-159）。读用短生命周期连接（WAL 允许并发读）（manager.rs:172-176）。
- 引擎 offset 持久化：OffsetTableStore.save 把 chunk_offsets **合并进 pending 的完整 TaskInfo 快照**再搭下一次 flush（不是单独写库）；update_async 合并时保护已有 offsets 不被采样器的空表覆盖（manager.rs:309-358,386-431）——注释明言否则「续传会从零重下」。

### 4.7 登录态有效性检测、过期与刷新

- 检测：Cookie 登录用 nav.isLogin（login.rs:275-292）；启动/登录成功后 fetch_uname（nav.data.uname）刷新显示，失败保留旧值（离线启动不踢登录）（ui/mod.rs:415-456）。
- 门禁：稍后再看/历史/商城课程解析前 require_login（只看 is_login 标志）（list.rs:835,933,1112-1117）。
- 注销：POST exit/v2（biliCSRF）；bili_jct 为空直接本地清除跳过 API；**服务端注销失败也强制本地清干净**（清 jar 4 键 + 重 seed visitor + 持久化），避免用户被困在登录态（login.rs:308-316；ui/mod.rs:499-527）。
- 过期/刷新：AuthState 有 buvid_expires（次日零点）与 bili_ticket_expires（3 天）字段，Session::init 按过期时间决定是否重取（session.rs:208-217）——**但如主题二所述 init 无 app 调用点**；SESSDATA 本身没有过期时间跟踪、没有定期 nav 心跳、没有 refresh_token 刷新。登录态失效只能靠业务接口报错暴露。「待确认」：是否有计划中的刷新 ticket。

---

## ⑤ 主题四：服务端响应处理

### 5.1 JSON 信封与错误码

约定 `{code, message, data}`（pgc 系为 `{code, message, result}`）。各层 check_response：

- auth：code≠0 → Err(message)；**缺 code 字段按 -1 处理**（session.rs:171-181；login.rs:330-340）。
- list/media：code≠0 → Api(message)，缺 code 按 -1（list.rs:111-124）。
- playurl：**412 与 87008 有专门文案**，其余用 message；缺 code 按 0（放行）（playurl.rs:233-249）：

```rust
let message = match code {
    412 => "Request blocked, client IP has been banned",
    87008 => "Paid content requires purchasing",
    _ => payload.get("message")…unwrap_or("未知错误"),
};
```

- 登录控制器：缺 code 按 0（controller.rs:266-278）。注意各处「缺 code」默认值不一致（-1 vs 0），属移植中对 Python 各模块行为的分别复刻。
- 风控码处理现状：**412（IP 封禁）仅转文案**；-352 出现在 zone 解析测试（非 0 → 地区判定失败回退）（cdn.rs:637,360-376）；-403 仅在 wbi 注释中作为「陈旧密钥后果」提及（wbi.rs:3-5）。**未发现针对 -403/-352 的专门重试、v_voucher 处理或 gaia 验证流程**（待确认）。87008=付费内容需购买；DRM 守卫：`is_drm` 非假 → 拒绝下载「不支持下载受 DRM 保护的媒体」（playurl.rs:440-451）。
- 业务失败不重试（API 侧），直接上抛 UI toast；下载侧重试见主题二。

### 5.2 视频流结构：DASH / FLV / durl 与画质编码映射

**媒体类型判定**：有 `dash` → Dash；否则看 `format` 前缀 mp4/flv/m4a（playurl.rs:203-219）。

**qn 映射表**（playurl.rs:86-153）：
- 视频：auto=200、8K=127、DOLBY_VISION=126、HDR=125、4K_SDR=122、4K=120、1080P60=116、1080P+=112、AI=100、1080P=80、720P=64、480P=32、360P=16。
- 音频：auto=30300、HI_RES=30251、DOLBY_ATMOS=30250、192K=30280、132K=30232、64K=30216；预览排序权重表把杜比 raw 30255 排第 0（30255 统一归并到 30250）（playurl.rs:119-130,618-628）。
- 编码：auto=20、AVC=7、HEVC=12、AV1=13；codecs 字符串前缀映射 avc1→7、hev1/hvc1/dvh1→12、av01→13（playurl.rs:132-153）。

**DASH 可用流构建**（build_available_streams，playurl.rs:540-657）：
- `dash.video[]` 按 (id=qn, codecid) 建 quality→[(codec,node)] 映射，保留插入序（codec_list[0] 回退用）。
- 投稿视频的画质列表优先用 `support_formats` **声明表**，且以 dash.video 实际出现的最高 qn 封顶（账号上限），声明缺失（番剧/课程从不声明）则回退实际流 keys 降序（playurl.rs:457-511,567-576）。
- 音频：`dash.flac.audio` 非空 → 强制 id=30251；`dash.dolby.audio[0]` → 30250；再收 `dash.audio[]` 常规 id（playurl.rs:606-639）。
- MP4/FLV：用 `accept_quality` 列表，每个 qn 合成一个 codecid=7 的节点，把整个 `durl` 数组塞进 url_entry_list（playurl.rs:578-601）。
- M4A（音频区）：合成 id=30280、codecs=mp4a.40.2、bandwidth=192000 节点，backup_url 取 `cdns`（playurl.rs:641-652）。

**选流逻辑**（优先级解析 + 回退 + 补流）：
- 请求 qn=auto(200) 时按用户优先级列表（默认 127→16 全序）取第一个可用；指定 qn 不可用 → 回退可用列表第一个（最高）；编码同理（auto=20 或不可用 → 优先级列表，默认 AVC→HEVC→AV1）（playurl.rs:685-721；defaults.json:159-198）。
- **下载请求 qn 策略**：任务画质为 auto 时实际请求 127，让账号真实上限浮出（download_pipeline.rs:328-337）；预览侧 video=127、bangumi=80、cheese=0（playurl.rs:69-71）。
- **补流（supplement）**：选中的 (qn,codec) 在首包里没有节点时，对该 qn 再发一次 playurl（fnval=4048），优先匹配请求编码否则取该 qn 第一条，并把新流合并进映射（只补缺失槽位）（preview.rs:284-301；playurl.rs:729-773）。
- 编码回退产生**进程级去重警告**（同一 (requested,actual) 对只警一次）（playurl.rs:792-815）。
- 文件大小：节点有 size 直接用；DASH 无 size → CDN 探测（min 10240）；MP4/FLV → 把 query_url 里的 qn 正则替换后**重查一次**，累加 durl[].size/length（playurl.rs:843-896）。
- 完整性判定：DASH 恒为完整视频；MP4/FLV 比较 timelength 是否等于首包（playurl.rs:898-915）。

**URL 提取与文件命名**：流节点 5 个 URL 键 baseUrl/base_url/backupUrl/backup_url/url 全收（playurl.rs:826-840）；扩展名 DASH→m4s、MP4→mp4、FLV→flv、音频 FLAC→flac / 杜比→ec3 / 其余 m4a（playurl.rs:921-936）；临时文件名 video_{task_id}.m4s / audio_{task_id}.m4a / video_{task_id}_{N}.flv（playurl.rs:938-952），file_key 为 video / audio / video_part_N（与 Python 任务快照键一致，downloader/lib.rs:53-54）。

### 5.3 下载实现细节（crates/downloader/src/lib.rs）

- **分块**：4MiB 定长块，chunk_count=ceil(size/4MiB)（min 1），末块容量截断（lib.rs:35,944-962）。
- **Range 请求**：`Range: bytes={chunk_start+written}-{chunk_start+chunk_size-1}`，单请求读超时 10s；用共享 HttpClient.inner()（带 cookie/UA/Referer）（lib.rs:49,805-819）。
- **写盘**：每块独立 open+seek 到 chunk_start+written 顺序写；流式 bytes_stream 逐段写，超出块容量的字节截断丢弃（lib.rs:850-879）。
- **确认落盘粒度**：每累计 1MiB（FLUSH_INTERVAL）flush 一次并 commit_offset——**崩溃每块最多丢 1MiB**；offset 只在成功 flush 后记录，「记录值永不超过真实盘上字节」（lib.rs:36-38,890-905,715-730）。
- **断点续传**：OffsetTable = {块索引字符串: 已确认字节}，JSON 存 task.db data；resume_from 把 offset≥容量的块判完成、其余重建 remaining 队列；读取时 clamp 到块容量防脏数据（lib.rs:249-279；offset.rs:14-39）。**文件消失检测**：目标文件不存在 → 重建/预分配并**清零该文件全部 offset**（否则会「下完」一个全是洞的文件）（lib.rs:560-581）。
- **预分配**：seek(size-1) 写一个零字节（Python 同款；非稀疏式 set_len）（lib.rs:964-976）。
- **暂停/取消**：generation 计数——pause/cancel/失败都会 bump，块任务携带出生 generation，过期即自我丢弃；stop 标志让兄弟块快速 unwind；cancel_requested 与内部 stop 分离，防止把块失败误读为用户取消（lib.rs:98-138,179-186,441-455,604-631,703-705）。
- **进度/速度**：引擎只记确认字节；速度是管线采样器 0.5s 窗口差分 + EMA(0.6/0.4) 平滑，纯显示层（download_pipeline.rs:458-492）。
- **校验**：未发现对下载内容的 md5/sha 完整性校验（hash_id 是内容身份而非完整性校验）；完整性依赖 206 守卫 + offset 语义 + ffmpeg 解码失败报错（mux ERROR_MAP 的 "Invalid data found" → 「文件已损坏」）。「待确认」是否有其它校验路径。

### 5.4 音视频分离流的下载与合并（ffmpeg）

**argv 构造**（crates/ffmpeg/src/command.rs，与 Python 逐字节一致）：
- DASH 混流：`ffmpeg -y -i video… -i audio… -c:v copy -c:a copy -strict unofficial … output_{task_id}.{mp4|mkv}`（command.rs:110-163）。`-strict unofficial` 每条混流路径都带：杜比视界的 dvcC/dvvC 是非标准 MP4 box，不加会被 ffmpeg 跳过导致 remux 后丢失 DV 识别（command.rs:48-54）。
- 封面嵌入：封面作为第 3 输入，`-map 0:v:0 -map 1:a:0 -map 2:v:0 -c:v:1 png -disposition:v:1 attached_pic -pix_fmt:v:1 rgba`（command.rs:58-66,139-151）。
- 字幕/弹幕软轨（仅 MKV）：每轨 `-map {input}:s:0` + `-metadata:s:s:{i} title/language` + **显式 `-disposition:s:{i} default|0`**（否则 ffmpeg 把第一条字幕轨设默认，弹幕轨排第一就会开机满屏弹幕）+ `-c:s copy`（command.rs:71-93）。
- 章节：ffmetadata 文件作为 `-f ffmetadata` 输入，`-map_chapters {index}`（**绝不 -map_metadata**，避免章节文件覆盖全局元数据）；MKV 原生章节、MP4 同时得到 Nero chpl + QuickTime 章节轨（command.rs:95-106）。
- FLV 多段合并：`-f concat -safe 0 -i lists.txt -c:v copy -c:a copy`，map 用 `0:a?` 容忍无音频段（command.rs:165-203）。
- m4a→mp3：`-c:a libmp3lame -q:a 2`（command.rs:205-213）。
- **独立音频 remux**：B站 DASH 音频是 fragmented MP4（ftyp+空 moov+sidx+[moof+mdat]×N），foobar2000 等严格播放器拒认；`-c copy -movflags +faststart` 重写容器，faststart 对 flac/ec3 静默忽略，一条命令服务三种扩展名（command.rs:215-232；mux/lib.rs:27-30）。

**进程驱动**（crates/ffmpeg/src/runner.rs）：
- 实际执行 `ffmpeg -progress pipe:1 -nostats …`：机器可读进度走 stdout、stderr 只留警告（runner.rs:116-128）。
- **双管道必须同时读**：任一管道写满 OS 缓冲都会把 ffmpeg 卡死在 write；stderr 独立线程排干（保留 500 行尾），调用线程读 stdout 进度（40 行尾）（runner.rs:16-19,181-192）。
- **看门狗**：300s 无任何输出 → kill（NoResponse），5s 检查间隔；时长百分比先用任务时长预设，ffmpeg 自报 Duration 后接管（runner.rs:21-23,102-109,162-179）。
- Windows CREATE_NO_WINDOW 防控制台闪烁；stdin 置 null（无控制台时交互按键通道只会惹祸）（runner.rs:136-151）。
- 进度解析：stdout 的 out_time 等字段对 Duration 求百分比（crates/ffmpeg/src/progress.rs）。

**混流状态机**（crates/mux/src/lib.rs）：
- 分派：merge_video_audio → DASH 混流；video_parts_count>0 → FLV concat；仅音频且 ext∈{m4a,flac,ec3} → remux（m4a+开关 → mp3 转码）；仅视频 → 直接 rename 交付（mux/lib.rs:339-363）。
- **崩溃恢复**：video/audio 临时文件都在 → 正常混流；只剩 output_ 临时文件 → 视为「ffmpeg 已成功但 rename 前崩溃」，直接进交付（mux/lib.rs:462-491）。
- 错误映射：stderr 子串首匹配 → 友好文案（No space left→磁盘不足、Permission denied→权限、Invalid data→文件损坏、No such file→文件被移动/删除、Device or resource busy→占用…），附 stderr 尾（mux/lib.rs:69-90,576-594）。
- 交付：temp→final rename，目标冲突按配置 AutoRename（`name (n).ext` 递增）或 Overwrite；**全局 RENAME_LOCK** 串行化同目录多任务收尾（mux/lib.rs:98-115,168-236）。
- 收尾：保留原始流（Both/Video/Audio 三态）、删相对文件清单、按开关删已嵌入的封面/字幕/章节文件、progress 置 100、completed_time 落库（mux/lib.rs:597-631,728-734）。
- ffmpeg 定位：bundled（安装目录 bundle/ffmpeg）→ system PATH → custom 三级回退（locate.rs:39-44,66-100）。
- 混流进度每 2% 持久化一次（download_pipeline.rs:559-580）。

### 5.5 弹幕/字幕/封面/章节等附加内容

管线顺序（crates/app/src/pipeline_extras.rs:119-218）：弹幕 → **一次 player v2 请求供字幕+章节共用** → 字幕 → 章节 → 封面 → NFO；重跑先清 subtitle_track_list 防重复嵌入（:129-131）。

- **弹幕**：GET seg.so（type=1、oid=cid、segment_index），每 360s 一段，顺序请求；prost 解码 DmSegMobileReply（dm.proto 子集，字段号逐字对齐），过滤 stime=0 或 text 空的条目；导出 xml/ass/json 三格式，json 复刻 MessageToDict 的 proto3 默认值省略语义（danmaku/src/lib.rs:24-153,60-99；proto/dm.proto:8-27）。ASS 渲染含完整布局引擎与样式选项（字体/描边/显示区域/透明度/滚动速度/密度/分辨率）（danmaku/src/ass.rs、style.rs；GLOSSARY.md:127-131）。
- **字幕**：player v2 `data.subtitle.subtitles[]`（lan/lan_doc/subtitle_url），按配置语言白名单过滤（ai- 前缀的 AI 字幕剥前缀查 ISO 639-2 表），协议相对 URL 补 https 后 GET JSON；导出 srt/lrc/txt/ass/json；MKV 嵌入轨语言码映射 zh→chi、ja→jpn 等 27 项，表外原样传给 ffmpeg（不用 und 兜底）（extras/src/subtitles.rs:15-63,78-160）。
- **章节**：player v2 `data.view_points[]`（from/to/content）→ ffmetadata（TIMEBASE=1/1000，START/END 秒×1000；to 缺失用下一段 from 或总时长兜底；=;#\换行转义），写 chapter_{task_id}.txt，混流时 -map_chapters 注入、成功后删除（pipeline_extras.rs:45-117；mux/lib.rs:92-96）。
- **封面**：URL 加 `@.{jpg|png|avif|webp}` 取原图；缓存键 = md5(URL) + `@orig.{suffix}`，存 thumbnail.db BLOB；仅传输错误重试 3 次；SQLite 句柄不跨 await（保 pipeline future Send）（extras/src/cover.rs:12-105）。**坑：管线实际把封面缓存库开在 `下载目录/cover.db`**（pipeline_extras.rs:205），与 GLOSSARY/Python 的「用户数据目录 thumbnail.db」不一致（待确认是否有意为之）。
- **NFO 元数据**：GET view/detail/tag 取标签；Kodi/Jellyfin/Emby 风格 movie/tvshow/episodedetails XML 模板（uniqueid type=bvid/season_id/ep_id、UP 主作为 actor、Bilibili 作为 studio），可选 JSON 替代与 tvshow poster（extras/src/nfo.rs:20-78）。

### 5.6 任务状态码（持久化在 Download.status）

```
0 QUEUED / 1 PARSING / 2 DOWNLOADING / 3 PAUSED / 4 COMPLETED
5 FFMPEG_QUEUED / 6 MERGING / 7 CONVERTING / 8 ADDITIONAL_PROCESSING
100 FAILED / 101 FFMPEG_FAILED
```
（crates/tasks/src/status.rs:7-19；引擎自身只用 0/2/3/4/100，downloader/src/status.rs:21-43）。DownloadType 位：VIDEO=1、AUDIO=2、DANMAKU=4、SUBTITLE=8、COVER=16、METADATA=32、CHAPTER=64（tasks/status.rs:22-30）。完成时 download_task → completed_task **单事务移动**（中途失败不丢任务）（database/store.rs:453-463）。

---

## ⑥ 最值得借鉴的设计点（5 个）

1. **WBI 密钥的会话级治理 + fail-open 签名**（crates/auth/src/wbi.rs）。密钥不落盘（防陈旧密钥 -403）、单飞懒加载 + 30s 节流、密钥未就绪宁可无签名发出也不本地失败；配合「每次解析新建 KeyStore」自然实现按解析家族的签名门禁。签名核心是纯函数 + 参考向量测试，协议实现可离线回归。做任何 B站客户端都值得照抄这套密钥生命周期。
2. **崩溃安全的分块续传语义**（crates/downloader/src/lib.rs + offset.rs）。「offset 只在 flush 成功后 commit」「记录值 clamp 到块容量」「文件消失即清零 offset」「非 206 整轮丢弃绝不写」「generation token 让过期块任务自我丢弃」——五条不变量把断点续传的正确性边界钉死，且 offset 表以 JSON 字符串键兼容 Python 版。比「记录已下载字节数」的粗放续传严谨一个量级。
3. **CDN 候选工程**（crates/network/src/cdn.rs + probe.rs）。两层偏好（镜像层/原始层）分别排序、冷却降级不剔除、进程级共享健康表、PCDN 黑名单只匹配 host、HEAD→bytes=0-0 回退、Content-Range total 优先、text/json 响应识别为错误页、池排队超时归类 inconclusive 并只补赛一次、按 host 数报告失败。这是把「下载链接选择」当成一个有状态子系统来做，而非简单轮询 backup_url。
4. **字节级向后兼容的持久化**（crates/database + config + auth）。config.json 键序/默认值由 Python 真实保存产物生成（defaults.json 即基准）；TaskInfo 字段序对齐 dataclass、未知键 flatten 保留；hash_id 复刻 ensure_ascii=True 的 \uXXXX 转义再 MD5；ExClimbWuzhi 复刻 json.dumps 分隔符；SQLite schema/WAL/user_version 重哈希迁移全对齐。结果是两个语言版本可以互读互写同一份用户数据——重写项目的迁移策略范本。
5. **单写线程 + latest-wins 合并的任务库写路径，与 ffmpeg 进程工程**（crates/tasks/src/manager.rs；crates/ffmpeg/src/runner.rs）。进度快照合并、结构操作先 flush、offset 合并保护（防采样器空表覆盖续传数据）；ffmpeg 双管道排干防死锁、-progress pipe:1 + -nostats、300s 无输出看门狗、stderr 子串→用户文案映射、output_ 残留视为已混流的崩溃恢复。两者都是「把不可靠外部世界（磁盘/子进程）的失败模式逐一设防」的好例子。

---

## ⑦ 待确认清单（静态阅读无法断言/疑似未接线）

| # | 事项 | 证据 |
| --- | --- | --- |
| 1 | 匿名凭证供给链 Session::init（buvid/ticket/ExClimbWuzhi）在 app 无调用点；全新安装的取流能力未知 | session.rs:208-217；grep 全仓库无生产调用；bootstrap.rs:101-107 只 seed 既有 cookie |
| 2 | 代理三模式已实现但 app 全部客户端传 ProxyConfig::none()，设置项疑似未消费 | network/lib.rs:157-165 vs bootstrap.rs:94、ui/mod.rs:168、dispatch.rs:210、download_options/mod.rs:1160 |
| 3 | 全局令牌桶限速已实现但 scheduler 恒传 unlimited()，set_speed_limit 无调用者 | scheduler.rs:92,141；downloader/lib.rs:135；defaults.json:177-178 |
| 4 | 下载管线/预览客户端 signer=None，wbi playurl 以无签名方式请求，服务器是否接受未知 | bootstrap.rs:96；download_options/mod.rs:1162；playurl.rs:26 |
| 5 | QR poll 的 refresh_token 未消费，无登录态刷新机制 | controller.rs:398,597 仅测试夹具 |
| 6 | 封面缓存库开在下载目录 cover.db，与 thumbnail.db（用户数据目录）的文档描述不一致 | pipeline_extras.rs:205 vs GLOSSARY.md:135-137、database/store.rs:521-529 |
| 7 | uuid/b_lsid 生产 rng_seed=0，随机段为确定性序列 | controller.rs:312；session.rs:419-424 |
| 8 | 无 -403/-352 专门处理、无 v_voucher/gaia 验证流程；412 仅转文案 | playurl.rs:240-247；grep 无 voucher |
| 9 | 下载内容无完整性校验（md5/sha）；依赖 206 守卫与 ffmpeg 报错 | downloader/lib.rs 全文；mux/lib.rs:76-79 |
| 10 | WbiSigner 门禁只看 host：密钥就绪后同 host 非 wbi 路径（card/nav 等）也会被附加签名参数，与注释宣称的 path 排除不一致；服务器容忍度未知 | wbi.rs:162-164 vs 208-241 |

---

## 附：关键文件速查

- WBI 签名：crates/auth/src/wbi.rs（混淆表 :17、enc_wbi :126、KeyStore :246）
- 设备凭证链：crates/auth/src/session.rs（init :208、buvid :220、ticket :243、cookie 集 :354-377）
- 指纹 payload：crates/auth/src/exclimbwuzhi.rs（:57-128）；murmur3：crates/auth/src/murmur3.rs
- 登录流：crates/auth/src/login.rs（QR :92-128、SMS :140-186、Cookie :236-293、注销 :308）
- HTTP 客户端：crates/network/src/lib.rs（构造 :145、probe :190、cookie :304-360）
- CDN：crates/network/src/cdn.rs（候选 :329、健康 :129）、probe.rs（扫描 :191、resolve :250）
- 取流与选流：crates/parsers/src/playurl.rs（端点 :26-31、映射 :86-153、选流 :685-721）、preview.rs（补流 :284）
- 下载引擎：crates/downloader/src/lib.rs（块任务 :732-907、重试 :385-411、206 守卫 :839）
- 任务库：crates/database/src/store.rs（schema :75-94/:540/:622）、crates/tasks/src/manager.rs（写线程 :73-142、offset 合并 :309-431）
- 混流：crates/ffmpeg/src/command.rs、runner.rs；crates/mux/src/lib.rs（分派 :339、错误映射 :70、rename :188）
- 管线编排：crates/app/src/download_pipeline.rs（四阶段 :354-588）、pipeline_extras.rs（:121-218）
- 配置：crates/config/src/lib.rs（迁移 :220-311、原子写 :320）、defaults.json
