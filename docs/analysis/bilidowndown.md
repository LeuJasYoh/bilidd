# bilidown（iuroc/bilidown）代码分析报告

> B站下载项目前期技术调研 · 分析员：scout-go-gui · 日期：2026-12-05
> 分析对象：D:\Projects\BiliDDown\references\bilidowndown（代码内版本号 v2.1.1，server/main.go:24）
> 方法：纯静态只读分析（read/grep/glob 全量阅读 21 个 Go 文件与 22 个 TS 文件），未构建、未运行、未发出任何真实网络请求。
> 引用约定：文件相对路径:行号，相对项目根目录 bilidowndown/。无法仅凭代码验证的行为标注「待确认」。
> 文档情况：docs/ 目录仅含一张 UI 截图（docs/2024-11-05_090604.png），无接口文档；README.md 为主要文档，其中第 37 行明确「不支持也不建议 HTTP 代理」。

---

## 1. 项目概览

### 1.1 技术栈

| 层 | 技术 | 证据 |
| --- | --- | --- |
| 后端 | Go 1.23，标准库 net/http + ServeMux（无 Web 框架） | server/go.mod:3；server/router/router.go:13-36 |
| 存储 | SQLite（modernc.org/sqlite 纯 Go 驱动），单文件 data.db | server/go.mod:8；server/util/db.go:137-151 |
| 托盘 | getlantern/systray（需 CGO，交叉编译用 Docker 镜像） | server/go.mod:6；server/main.go:30-52；README.md:51-104 |
| 二维码 | skip2/go-qrcode 服务端生成 PNG | server/go.mod:7；server/router/login.go:21-26 |
| 合并 | 外部 ffmpeg 进程（PATH 或 ./bin/ffmpeg） | server/util/util.go:54-62 |
| 前端 | TypeScript + Vite 5 + VanJS（vanjs-core）+ vanjs-router 哈希路由 + Bootstrap 5 | client/package.json:20-27；client/src/index.ts:17-28 |
| 前端并发 | p-queue 8（批量解析限流） | client/package.json:22；client/src/work/view/parseModal.ts:108 |
| 播放器 | Plyr（本地文件在线播放） | client/package.json:23；client/src/task/playerModal.ts:35-41 |
| 构建 | vite build 输出到 ../server/static，Go 侧 FileServer 托管 | client/vite.config.ts:11-14；server/main.go:63-75 |

发行形态：单可执行文件 + static/ 前端产物 + data.db + bin/ffmpeg.exe（Windows 包内置，.goreleaser.yaml:62-65）。启动后托盘常驻，监听 8098 端口并自动打开默认浏览器（server/main.go:21-28, 47-49, 77-94）。注意 HTTP_HOST 为空字符串，实际绑定所有网卡（见 5.9 安全坑）。

### 1.2 架构与数据流

浏览器（VanJS SPA，hash 路由 work/task/login/setting/error）
→ fetch /api/*（统一 JSON 信封 success/message/data）
→ Go router（20 条路由，server/router/router.go:15-34）
→ bilibili.BiliClient（仅 SESSDATA 凭证）→ api.bilibili.com / passport.bilibili.com
→ 下载：task.Start() goroutine → CDN baseUrl 单连接全量 GET → {id}.video / {id}.audio
→ ffmpeg -c copy 合并 → 「标题 base64(任务ID).mp4」
→ 持久化：SQLite data.db（field / log / task 三表）；实时进度存内存 GlobalTaskList，前端 1s 轮询。

关键架构决策：**选流在前端完成**。前端批量解析 playurl 后，由用户逐条选择画质/编码/下载类型，把选定的 audio/video URL 随 createTask POST 给后端；后端只负责「下载给定 URL + 合并 + 写元数据」，下载时不重新请求 playurl。证据：client/src/work/view/parseModal.ts:132-181；server/router/task.go:17-72；server/task/task.go:103-211。

### 1.3 目录导读（★ 为核心文件）

~~~
server/
  main.go                  ★ 入口：托盘/HTTP 服务/建表/启动恢复/ffmpeg 检测
  bilibili/
    client.go              ★ HTTP 客户端构造、请求头、扫码登录两接口、SESSDATA 读写
    wbi.go                 ★ WBI 签名全套（混淆表/缓存/WbiSign）——未接入生产流程
    video.go               ★ view/season/playurl/热门/合集/收藏夹接口
    type.go                ★ 三种响应信封、二维码状态码、DASH/Media 类型
    wbi_test.go              dm_img/w_webid 风控参数硬编码样本（仅测试用）
    bilibili_test.go         各接口联调测试（含扫码轮询示例）
  router/
    router.go              ★ 路由表、设置字段读写（白名单）、短链重定向、quit
    login.go               ★ 二维码生成/状态轮询/登录检查/登出
    video.go               ★ 解析代理 handler、downloadVideo 本地文件服务
    task.go                ★ createTask、任务列表/删除、showFile
  task/task.go             ★ 下载引擎：双信号量、流下载、ffmpeg 合并、元数据
  util/
    db.go                  ★ SQLite 打开、field 读写、全局 SqliteLock
    field.go                 字段白名单（仅 download_folder 对外暴露）
    util.go                  MD5、ffmpeg 查找、HEAD 重定向、文件名过滤、qn 白名单
    semaphore.go             channel 信号量（Acquire/Release/Wait）
    response.go              统一 JSON 响应 Res{success,message,data}
    res_error/res_error.go   错误文案常量
  common/common.go           MediaFormat 类型、随机字符串（仅测试用）
client/src/
  mixin.ts                 ★ ResJSON 类型、15s 超时控制器、全局登录态、错误页跳转
  work/
    data.ts                ★ 解析类后端调用（getVideoInfo/getPlayInfo/createTask 等）
    mixin.ts               ★ URL 识别（BV/ep/ss/fav/b23/合集）与解析编排 start()
    type.ts                ★ qn 画质注释表、DASH/任务类型定义
    view/parseModal.ts     ★ 批量解析（p-queue 10）+ 选流 + 组装 createTask
    view/inputBox.ts         输入框与解析按钮（b23/合集预处理）
    view/videoInfoCard.ts    视频卡片（封面/头像 no-referrer 直连）
    view/videoItemList.ts    分集选择列表（纯 UI，无网络调用）
  login/index.ts           ★ 扫码页：120s 刷新二维码、1s 轮询状态
  login/data.ts              二维码后端调用
  task/index.ts            ★ 任务页：1s 进度轮询、本地播放/删除入口
  task/data.ts               任务后端调用（自动 abort 上一次未完成请求）
  task/playerModal.ts        Plyr 播放器模态框（src=/api/downloadVideo）
  setting/                   下载目录设置、退出登录、关闭软件
  header.ts / view.ts / index.ts / error/   导航、LoadingBox、入口、统一错误页
~~~

### 1.4 前后端接口清单（20 条，server/router/router.go:15-34）

| 路由（/api/ 前缀） | 方法 | 用途 |
| --- | --- | --- |
| getVideoInfo | GET | BV 视频信息（代理 wbi/view） |
| getSeasonInfo | GET | ep/ss 番剧影视剧信息 |
| getPlayInfo | GET | bvid+cid 取 playurl（DASH 流地址） |
| getQRInfo | GET | 申请登录二维码（服务端生成 PNG→base64） |
| getQRStatus | GET | key 轮询扫码状态，成功即存 SESSDATA |
| checkLogin | GET | myinfo 检查登录态 |
| logout | GET | 清空 SESSDATA |
| createTask | POST | 批量创建下载任务（body 为任务数组，含选定流 URL） |
| getActiveTask | GET | 内存活动任务列表（含三阶段进度） |
| getTaskList | GET | 分页历史任务（默认 pageSize=360） |
| deleteTask | GET | 删任务记录 + 删本地文件 |
| showFile | GET | 资源管理器定位文件 |
| downloadVideo | GET | path 参数本地文件服务（播放/另存为） |
| getFields / saveFields | GET/POST | 设置读写（白名单仅 download_folder） |
| getPopularVideos | GET | 随机热门视频 BV 列表（首页推荐） |
| getRedirectedLocation | GET | b23 短链 HEAD 取重定向目标 |
| getSeasonsArchivesListFirstBvid | GET | 合集 URL→首个 BV 号 |
| getFavList | GET | 收藏夹全量分页拉取 |
| quit | GET | 退出进程 |

---

## 2. 主题一：B站 API 设计

### 2.1 实际调用的接口清单

| # | 域名 | 路径 | 方法 | 关键参数 | 用途 | 代码位置 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | api.bilibili.com | /x/space/myinfo | GET | Cookie: SESSDATA | 登录有效性检查 | server/bilibili/client.go:47-62 |
| 2 | passport.bilibili.com | /x/passport-login/web/qrcode/generate | GET | 无 | 申请二维码（url+qrcode_key） | server/bilibili/client.go:64-85 |
| 3 | api.bilibili.com | /x/web-interface/nav | GET | Cookie: SESSDATA | 取 wbi_img（mixin key 原料） | server/bilibili/client.go:87-116 |
| 4 | passport.bilibili.com | /x/passport-login/web/qrcode/poll | GET | qrcode_key | 扫码状态轮询 + Set-Cookie | server/bilibili/client.go:118-149 |
| 5 | api.bilibili.com | /x/web-interface/wbi/view | GET | bvid | 视频信息（含 ugc_season 合集） | server/bilibili/video.go:13-36 |
| 6 | api.bilibili.com | /pgc/view/web/season | GET | ep_id, season_id | 番剧/影视剧信息 | server/bilibili/video.go:39-65 |
| 7 | api.bilibili.com | /x/player/playurl | GET | bvid, cid, fnval=4048, fnver=0, fourk=1 | DASH 流地址 | server/bilibili/video.go:68-97 |
| 8 | api.bilibili.com | /x/web-interface/popular | GET | 无 | 热门视频（三选一随机） | server/bilibili/video.go:103-108 |
| 9 | api.bilibili.com | /x/web-interface/popular/precious | GET | 无 | 入站必刷 | server/bilibili/video.go:105 |
| 10 | api.bilibili.com | /x/web-interface/ranking/v2 | GET | 无 | 排行榜 | server/bilibili/video.go:106 |
| 11 | api.bilibili.com | /x/polymer/web-space/seasons_archives_list | GET | mid, season_id, page_num=1, page_size=1 | 合集首个 BV（匿名调用） | server/bilibili/video.go:134-168 |
| 12 | api.bilibili.com | /x/v3/fav/resource/list | GET | media_id, pn, ps=40, order=mtime, type=0, tid=0, platform=web | 收藏夹分页 | server/bilibili/video.go:196-228 |
| 13 | CDN（playurl 返回的 baseUrl，域名不硬编码） | 动态 | GET | 无 Range，整文件 | 音/视频流下载 | server/task/task.go:309-354 |
| 14 | b23.tv 等用户输入短链 | 动态 | HEAD | 不跟随重定向 | 取 Location 还原真实 URL | server/util/util.go:65-84 |

要点：全部为只读 GET（短链为 HEAD），无任何 POST 写操作（不投币/不点赞/不改关注）；除 #2/#4（扫码匿名）与 #11（合集匿名，server/router/video.go:153 用空 BiliClient{}）外均携带 SESSDATA；#8-10 每次随机选一个（video.go:108 rand.Intn）。

### 2.2 接口版本差异

**(a) view 走 wbi 路径但未签名 —— 本项目最重要的发现**

~~~go
// server/bilibili/video.go:17-18
params := map[string]string{"bvid": bvid}
response, err := client.SimpleGET("https://api.bilibili.com/x/web-interface/wbi/view", params)
~~~

全仓 grep 证实：WbiSign 与 GetMixinKey 仅出现在 wbi.go 的定义处和 wbi_test.go:20,49,53 的测试调用中，生产代码零调用。即项目实现了完整 WBI 签名机制（见 2.3），但主流程对 wbi/view 只带 bvid 参数 + SESSDATA Cookie「裸调」，不附加 wts/w_rid。该调用当前能否被 B站服务端接受：待确认（本次分析不发真实请求）。若服务端强制校验签名会返回 -403，而项目对 -403 无任何特判（见 5.2），整条解析链将直接失败。

**(b) playurl 用旧版（非 wbi 版），fnval 全格式声明**

~~~go
// server/bilibili/video.go:72-79
params := map[string]string{
    "bvid":  bvid,
    "cid":   strconv.Itoa(cid),
    "fnval": "4048",
    "fnver": "0",
    "fourk": "1",
}
response, err := client.SimpleGET("https://api.bilibili.com/x/player/playurl", params)
~~~

- 路径为 /x/player/playurl，不是 /x/player/wbi/playurl，同样未签名。
- 不传 qn：用 fnval 声明全部格式能力，把「选哪个画质」完全交给前端（见 5.4）。
- fnval=4048 位分解（按 client/src/work/type.ts:4 引用的 bilibili-API-collect 约定）：16(DASH)+64(HDR)+128(4K)+256(杜比音频)+512(杜比视界)+1024(8K)+2048(AV1)=4048，即「除 MP4/durl 外全要」。fourk=1 为旧版 4K 开关，与 fnval 的 128 位冗余并存。
- 番剧分集也走此接口（用 season 返回的 bvid+cid），未使用 pgc/player/web/playurl（server/router/video.go:80-110）。

**(c) 响应信封三种变体显式建模**（server/bilibili/type.go:9-28）：BaseRes（msg 字段，旧约定）、BaseResV2（message+data，绝大多数接口）、BaseResV3（message+result，仅 pgc/view/web/season 使用，video.go:51-60）。grep 证实 BaseRes 定义后无任何调用点，属预留。

**(d) 合集两段式解析（规避 space 系接口风控的巧思）**

~~~go
// server/bilibili/video.go:135-141 —— 只取 1 条，拿到首个 BV
url := "https://api.bilibili.com/x/polymer/web-space/seasons_archives_list"
params := map[string]string{
    "mid": ..., "season_id": ...,
    "page_num": "1", "page_size": "1",
}
~~~

前端拿到首个 BV 后调 getVideoInfo，从 wbi/view 响应的 ugc_season.sections[].episodes[].pages[] 展开整个合集全部分集（client/src/work/mixin.ts:28-46）。对 space 系接口只发 1 次匿名请求，其余数据全部复用 view 响应，避免了对 seasons_archives_list 的翻页与风控暴露。

### 2.3 WBI 签名实现细节（完整实现，但未接入生产）

**mixin key 获取**（server/bilibili/client.go:87-116）：
1. 前置要求 SESSDATA 非空（client.go:88-90；nav 接口本身可匿名访问，这是代码层面的额外限制）。
2. GET /x/web-interface/nav → data.wbi_img.{img_url, sub_url}。
3. 正则从两个 URL 中各提取 32 位 key，拼接为 64 位原始 key：

~~~go
// server/bilibili/client.go:109-115
match := regexp.MustCompile(`/bfs/wbi/([a-z0-9]+)\.`)
imgKey := match.FindStringSubmatch(data.WbiImg.ImgURL)[1]
subKey := match.FindStringSubmatch(data.WbiImg.SubURL)[1]
if imgKey == "" || subKey == "" { ... }
return imgKey + subKey, nil
~~~

坑：FindStringSubmatch 无匹配时返回 nil，直接取 [1] 会 panic（client.go:110-111），第 112 行的空值检查实际不可达。

**混淆表 + 截断**（server/bilibili/wbi.go:12-17, 38-48）：

~~~go
var MIXIN_KEY_ENC_TAB = []int{
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35,
    27, 43, 5, 49, 33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13,
    37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4,
    22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
}   // 64 项固定混淆表，与社区公开表一致
for _, index := range MIXIN_KEY_ENC_TAB { result += string(wbiKey[index]) }
return result[:32], nil   // 取前 32 位为 mixinKey
~~~

**w_rid 计算**（server/bilibili/wbi.go:50-61）：

~~~go
wts := strconv.FormatInt(time.Now().Unix(), 10)
values.Set("wts", wts)
encodeStr := strings.ReplaceAll(values.Encode(), "+", "%20") + mixinKey
w_rid := util.MD5Hash(encodeStr)   // 标准 MD5 hex，util.go:86-92
values.Set("w_rid", w_rid)
~~~

- url.Values.Encode() 由 Go 标准库按 key 字典序排序后编码，等价于参考实现的「参数排序」步骤。
- 空格处理：Go 编码为 +，此处统一替换成 %20 再拼接 mixinKey 做 MD5。
- 与 JS 参考实现的差异（待确认）：参考实现用 encodeURIComponent 且需过滤 !'()* 四字符；Go 的 QueryEscape 本就把这些字符百分号编码，故编码串与 JS 版不同。该实现仅被测试使用（wbi_test.go:41-71），服务端是否接受未经验证。
- 无字符过滤步骤；wts 取当前秒级时间戳。

**key 缓存与刷新**（server/bilibili/wbi.go:20-36, 64-87）：SQLite field 表存 wbi_key 与 wbi_key_update_at（unix 秒）；距上次刷新超过 24 小时视为过期（wbi.go:75），重新走 nav 获取并回写；无记录或时间戳解析失败时静默返回空串触发刷新（wbi.go:70-73）。

### 2.4 风控参数：buvid3/buvid4、dm_img 等

**结论：生产代码不生成任何风控参数。** 全仓 grep buvid|dm_img|bili_jct|DedeUserID|csrf，生产代码零命中；唯一出现处是 server/bilibili/wbi_test.go:53-68 的一组硬编码真实浏览器样本（仅用于测试 WbiSign）：

- dm_img_str：WebGL 渲染器字符串的 base64（样本解码为 "WebGL 1.0 (OpenGL ES 2.0 Chromium)"，wbi_test.go:57）。
- dm_cover_img_str：ANGLE/D3D11 显卡信息 base64（wbi_test.go:54）。
- dm_img_list：50 个鼠标轨迹点 JSON 数组 {x,y,z,timestamp,k,type}（wbi_test.go:56）。
- dm_img_inter：页面元素交互 JSON {ds:[{t,c(base64 类名),p,s}],wh,of}（wbi_test.go:55）。
- w_webid：Gaia 风控签发的 JWT，payload 含 buvid、user_agent、buvid_fp、bili_ticket、created_at、ttl=86400、url、result:"normal"、iss:"gaiya"（wbi_test.go:66）。
- 另有 web_location=1550101、platform=web、order_avoided=true 等 web 行为参数（wbi_test.go:58-67）。

样本的目标接口是 UP 主空间视频搜索（mid/pn/ps/order=pubdate，wbi_test.go:59-65），对应 README.md:13「UP 主空间地址等待 3.x 版本支持」——说明作者研究过 dm_* 风控体系但尚未实现生产版生成逻辑（待确认其后续计划）。

生产请求的风控画像实际是「**登录态 + 国内直连 + 低并发**」：Cookie 仅 SESSDATA（client.go:40），无 buvid3/buvid4 设备指纹、无 dm_img 行为参数、无 w_webid；README.md:37 明确「直接使用国内网络访问能提升批量解析的成功率和稳定性」，代码用 ProxyURL(nil) 强制直连（见 3.1）。

### 2.5 设计亮点与坑

亮点：
- 接口面极小（13 个 B站接口 + CDN），全部只读，无写操作，账号风险低。
- 合集两段式解析（2.2d）把风控敏感的 space 接口暴露降到最低。
- WBI 实现完整且带 DB 级 24h 缓存，需要时可直接接线。
- 三种响应信封显式建模，不混用 msg/message、data/result。

坑：
- wbi/view 未签名、签名实现与主流程脱节（2.2a）；B站若收紧校验则全链路失败，且无 -403 特判与降级。
- getWbiKeyRemote 正则 nil 索引 panic 风险（client.go:110-111）。
- 无 buvid/dm_img，匿名接口（seasons_archives_list）风控抵抗力弱；批量解析并发 10 且服务端无限速（3.3）。
- GetVideoInfo/GetSeasonInfo/GetPlayInfo 均未关闭 resp.Body（video.go:18-35, 47-64, 79-96），高频解析下泄漏连接。
- BaseRes（msg 版）定义后未使用。

---

## 3. 主题二：模拟客户端行为发请求

### 3.1 HTTP 客户端构造

~~~go
// server/bilibili/client.go:24-34
_client := http.Client{
    Transport: &http.Transport{
        Proxy: http.ProxyURL(nil),
    },
}
request, err := http.NewRequest("GET", _url+"?"+values.Encode(), nil)
request.Header = client.MakeHeader()
return _client.Do(request)
~~~

- **每请求新建 Client/Transport**：无连接池复用；未设 Timeout（后端→B站请求可无限挂起）。前端 15s 超时（client/src/mixin.ts:11-20）只中止浏览器→后端一段；SimpleGET 不感知 r.Context()，前端 abort 后后端对 B站的请求仍继续执行。
- **显式禁用代理**：http.ProxyURL(nil) 返回恒为 nil 的代理函数，无视 HTTP_PROXY/HTTPS_PROXY 环境变量。这是 README.md:37「不支持也不建议 HTTP 代理」的代码落实。动机依据 README 表述：代理出口 IP 降低批量解析成功率与稳定性（风控相关）；代码中无更具体的风控注释。
- 例外：短链解析 GetRedirectedLocation 用 &http.Client{CheckRedirect: ...} 未自定义 Transport，走 DefaultTransport，**尊重环境变量代理**（server/util/util.go:66-70）；util_test.go:22-28 还专门设置 https_proxy 测试该路径。即「禁代理」仅针对 B站 API/CDN 请求。
- 无 CookieJar：Cookie 每次手工拼装（3.2）；扫码 poll 的 Set-Cookie 只做一次性提取（client.go:144），不持久化其他 cookie。

### 3.2 请求头策略

~~~go
// server/bilibili/client.go:38-44
func (client *BiliClient) MakeHeader() http.Header {
    header := http.Header{}
    header.Set("Cookie", "SESSDATA="+client.SESSDATA)
    header.Set("User-Agent", "Mozilla/5.0")
    header.Set("Referer", "https://www.bilibili.com")
    return header
}
~~~

- UA 仅为 "Mozilla/5.0" 前缀，**不是完整浏览器 UA**；无 Origin、无 Accept/Ac-Language、无 sec-ch-ua、无 buvid3/buvid4 cookie。
- 模拟程度很低：策略不是「看起来像浏览器」，而是「**看起来像已登录的轻量客户端**」——SESSDATA 证明身份、Referer 证明来源、UA 仅满足非空/Mozilla 前缀级校验（服务端实际校验强度：待确认）。
- CDN 下载复用同一套头（task.go:313 → SimpleGET），满足 bilivideo CDN 的 Referer/UA 防盗链。
- 浏览器侧补充：封面/头像 img 直连 hdslb，带 referrerPolicy: 'no-referrer' 规避图片防盗链（client/src/work/view/videoInfoCard.ts:46-51, 59-66）——图片请求由浏览器发出，自带真实浏览器 UA，后端不代理图片。
- 扫码申请/轮询用空 BiliClient{}（router/login.go:15, 73），Cookie 头为 "SESSDATA="（空值）仍会发送；QR 两个 handler 设置 Cache-Control: no-store 防缓存（login.go:14, 40）。

### 3.3 并发控制与限速/节流

分层并发：**前端解析并发 10，后端下载并发 3，合并并发 3**。

~~~ts
// client/src/work/view/parseModal.ts:108
const queue = new PQueue({ concurrency: 10 })
~~~

~~~go
// server/task/task.go:74-75
var GlobalDownloadSem = util.NewSemaphore(3)
var GlobalMergeSem = util.NewSemaphore(3)
~~~

- createTask 对每个任务 go _task.Start()（router/task.go:69）；Start 先 Acquire 下载信号量（task.go:119），merge 模式音频→视频**串行**下载（task.go:168-180），释放后再 Acquire 合并信号量（task.go:185）。同时最多 3 路 CDN 连接、3 个 ffmpeg 进程；下载与合并流水线并行。
- 信号量为 buffered channel 实现（util/semaphore.go:10-28），Acquire 阻塞、无上下文取消——排队任务无法中途取消（无取消 API；deleteTask 仅删记录与文件）。
- **服务端无任何限速/节流/退避**：grep Sleep/Ticker/Limiter 仅命中启动延时（main.go:48）与测试代码。唯一的「限流」是前端 p-queue 并发上限，请求间无 interval。
- 轮询节奏：扫码状态 1s（login/index.ts:104-108）、二维码图 120s 刷新（login/index.ts:97-101）、任务进度 1s（task/index.ts:209-211）；每次进度轮询先 abort 上一次未完成请求（task/data.ts:6-19），无 running 任务即停表（task/index.ts:200-203），离开路由清表（task/index.ts:212-217）。
- 前端超时：timeoutController 默认 15s（mixin.ts:11-20），用于 getVideoInfo/getSeasonInfo/createTask；getPlayInfo 用逐条 AbortController（work/data.ts:39-45），模态框关闭时全部 abort（parseModal.ts:90-97）。

### 3.4 重试与退避

全项目仅两处重试，均为**立即重试、无退避**：

~~~go
// server/task/task.go:312-317 —— 流下载：仅传输层错误重试
for i := 0; i < 5; i++ {
    resp, err = client.SimpleGET(_url, nil)
    if err == nil { break }
}
~~~

- 不检查 HTTP 状态码：CDN 返回 403/412 时 err==nil，错误响应体会被当作媒体内容写入 .video/.audio 文件（task.go:326-353），到合并阶段才失败或产出坏文件。无 Range 续传，每次从头下载。
- 收藏夹分页：非业务错误同页重试至多 5 次；业务错误（code!=0，错误串前缀 "body.Code not 0"）立即终止（video.go:177-192）——这是全项目唯一区分错误类型的重试。
- 解析类接口（view/playurl/season）**无重试**，错误直接抛给前端（video.go:27-29 等）；批量解析把失败条目计入 errorList 展示（parseModal.ts:123-127），不自动重解析。

### 3.5 代理与 CDN 节点处理

- 代理策略见 3.1：API/CDN 强制直连，短链 HEAD 例外。
- CDN：**只用 baseUrl，无节点选择/切换/测速**。Media 类型解析了 backupUrl（type.go:228）与前端类型（work/type.ts:207），但全仓 grep 无任何消费点——备用 CDN 节点完全未用；下载失败仅对同一 URL 重试 5 次。
- 无 PCDN 节点处理、无 URL 改写逻辑，playurl 返回什么就下什么。

### 3.6 设计亮点与坑

亮点：强制直连规避代理 IP 风控（策略明确、README 背书、代码落实）；解析/下载/合并三层并发各自匹配瓶颈（轻 IO / 重带宽 / 重 CPU）；进度轮询 abort 前次请求防堆积；二维码与任务轮询都有离开页面自动停表。

坑：UA/头集过于简陋，B站若加强 UA/buvid 校验即失效；每请求新建 Transport 无连接复用；后端请求无超时；重试不看状态码、无退避；backupUrl 备用节点未使用；下载无取消机制；前端 abort 不传导至后端→B站请求。

---

## 4. 主题三：登录态持久化

### 4.1 支持的登录方式

**仅扫码登录**（Web 二维码流程）。无密码/短信登录，无 Cookie 手工导入接口。二维码 PNG 由服务端 go-qrcode 生成，前端只展示 base64 图片（零二维码前端依赖）。

### 4.2 扫码登录完整流程

~~~
前端 login 页 onLoad（client/src/login/index.ts:49-108）
  → GET /api/getQRInfo
      → NewQRInfo(): GET passport.bilibili.com/x/passport-login/web/qrcode/generate
      ← {url, qrcode_key}                       （client.go:64-85；type.go:42-45）
      → qrcode.Encode(url, Medium, 256) → PNG → base64 dataURI
      ← {key, image}                             （router/login.go:21-36）
  → 展示二维码；setInterval 120s 刷新二维码       （login/index.ts:97-101）
  → setInterval 1s：GET /api/getQRStatus?key=...
      → GET passport.../qrcode/poll?qrcode_key=...（client.go:118-149）
      ← data.code：86101 未扫码 / 86090 已扫未确认 / 86038 已过期 / 0 已确认
                                                  （type.go:54-59）
      → code==0：从响应 Set-Cookie 提取 SESSDATA
        GetCookieValue(response.Cookies(), "SESSDATA")（client.go:144-148, 151-159）
      → SaveSessdata：INSERT OR REPLACE field('sessdata')
                                                  （client.go:162-167；login.go:83-90）
  → 前端收到 success：停轮询、GLOBAL_HAS_LOGIN=true、
    清 hash 整页刷新                             （login/index.ts:76-81）
~~~

- 状态码枚举：QR_NO_SCAN=86101、QR_NO_CLICK=86090、QR_EXPIRES=86038、QR_SUCCESS=0（type.go:54-59）。前端对 message 做文案替换：「未扫码」→空、「二维码已扫码未确认」→「已扫码，请点击确认」（login/index.ts:38）。
- 86038 过期时后端仅透传 message（login.go:79-81），前端不立即换码，等 120s 定时器刷新——用户可能面对过期码最长约 2 分钟。
- 成功后取得的凭证：**仅 SESSDATA**（来自 poll 响应 Set-Cookie）。不解析响应体中的跳转 URL、不保存 refresh_token、不取 bili_jct/buvid3/buvid4/DedeUserID。
- 扫码申请与轮询均以匿名 client 发起（login.go:15, 73）。

### 4.3 关键凭证字段与用途

| 字段 | 是否获取 | 是否存储 | 本项目用途 |
| --- | --- | --- | --- |
| SESSDATA | 是（poll Set-Cookie） | 是（field 表） | 唯一凭证：所有 API 的 Cookie 头（client.go:40）、登录检查、下载 |
| bili_jct | 否（grep 零命中） | — | CSRF token，本项目无写操作故不需要 |
| DedeUserID | 否 | — | 未用；myinfo 只看 code 不解析用户字段 |
| buvid3/buvid4 | 否 | — | 未模拟设备指纹 |
| refresh_token | 解析了字段（type.go:49）但丢弃 | 否 | 无刷新机制 |
| QRStatus.URL | json tag 误写为 "string"（type.go:48），永远解析不到 | — | 死字段（bug） |

~~~go
// server/bilibili/type.go:47-52
type QRStatus struct {
    URL          string `json:"string"`   // ← 应为 json:"url"，tag 笔误
    RefreshToken string `json:"refresh_token"`
    Code         int    `json:"code"`
    Message      string `json:"message"`
}
~~~

由于 SESSDATA 从 Set-Cookie 获取，该 tag bug 不影响登录主流程，但说明响应体 url 凭证路径未被使用。

### 4.4 凭证存储介质与格式

**SQLite 单文件 ./data.db**（相对进程工作目录，util/db.go:137-151），三张表（main.go:158-188）：

~~~sql
CREATE TABLE IF NOT EXISTS "field" (
    "name" TEXT PRIMARY KEY NOT NULL,
    "value" TEXT
);  -- KV：sessdata / download_folder / wbi_key / wbi_key_update_at
CREATE TABLE IF NOT EXISTS "log" (
    "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
    "content" TEXT NOT NULL,
    "create_at" text NOT NULL DEFAULT CURRENT_TIMESTAMP
);  -- 任务失败原因等错误日志（task.go:297-304）
CREATE TABLE IF NOT EXISTS "task" (
    "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
    "bvid" text NOT NULL, "cid" integer NOT NULL, "format" integer NOT NULL,
    "title" text NOT NULL, "owner" text NOT NULL, "cover" text NOT NULL,
    "status" text NOT NULL,        -- waiting / running / done / error
    "folder" text NOT NULL, "duration" integer NOT NULL,
    "download_type" text NOT NULL DEFAULT 'merge',  -- merge / audio / video
    "create_at" text NOT NULL DEFAULT CURRENT_TIMESTAMP
);
~~~

- SESSDATA **明文**存于 field 表 name='sessdata' 行（client.go:164），无加密、无过期时间戳。
- 读写均经全局互斥锁 SqliteLock（db.go:135）；每个 HTTP 请求 MustGetDB 新开连接、defer Close（如 router/login.go:41-42）。
- **字段白名单**：getFields/saveFields 仅允许 download_folder（field.go:5-15），sessdata/wbi_key 不经设置 API 暴露，防止凭证被前端接口读出（router.go:64-120）；saveFields 对 download_folder 自动建目录（router.go:101-111）。
- 迁移：addMissingColumns 以「尝试 ALTER、忽略已存在错误」方式补 download_type 列（main.go:204-218）。
- 启动恢复：上次运行遗留的 waiting/running 任务一律置 error（main.go:220-226）——**无跨进程断点续传**。
- task 表不存 audio/video URL（TaskInitOption 的 Audio/Video 仅在内存，task.go:27-40），重启后即使想续传也无地址可用。

### 4.5 有效性检测、过期处理与刷新

- 检测接口：GET /x/space/myinfo，仅看 code==0，不解析用户数据（client.go:47-62）。
- 检测时机：后端 checkLogin 每次从 DB 读 sessdata → 调 myinfo（router/login.go:39-59）；前端在各路由 onFirst 调 /api/checkLogin，结果缓存于 GLOBAL_HAS_LOGIN（mixin.ts:45-52），onLoad 只查缓存（work/index.ts:119-121 等）。即每次页面加载至多一次 myinfo 真实请求，路由切换不重复检测。
- 过期处理：myinfo code!=0 → success=false → 前端跳 login 页重新扫码（mixin.ts:50）。**被动发现、无主动刷新**：refresh_token 已丢弃，无 cookie 刷新接口调用，无过期时间预测。
- 任务中途过期：解析/下载接口 code!=0 直接 errors.New(message)（video.go:27-29），任务置 error 并写 log 表（task.go:290-307）；无「自动重登后重试」逻辑。
- 登出：SaveSessdata(db, "") 置空（login.go:93-102），前端 location.reload（setting/index.ts:49-52）。

### 4.6 设计亮点与坑

亮点：凭证面最小化（只存 SESSDATA，与只读接口定位匹配）；服务端生成二维码，前端零依赖；field 白名单把凭证与设置 API 隔离；启动时未完成任务统一置 error，状态机干净。

坑：SESSDATA 明文 + 绑定所有网卡 + API 无鉴权（见 5.9）；QRStatus.URL tag bug；refresh_token 丢弃导致无刷新能力，过期只能在操作失败时被动发现；86038 不立即换码；myinfo 只判 code，无法区分「未登录」与「被风控」。

---

## 5. 主题四：服务端响应处理

### 5.1 JSON 解析约定（code/message/data）

两段式解码：先解信封（data 为 json.RawMessage 延迟解析），判 code，再 Unmarshal 到业务结构：

~~~go
// server/bilibili/video.go:22-31（GetVideoInfo 为例）
body := BaseResV2{}
err = json.NewDecoder(response.Body).Decode(&body)
if body.Code != 0 { return nil, errors.New(body.Message) }
bvInfo := VideoInfo{}
err = json.Unmarshal(body.Data, &bvInfo)
~~~

三种信封见 2.2c。所有接口统一 code!=0 → error(message)，**message 原样透传**。后端→前端再套一层统一信封 Res{success,message,data}（util/response.go:9-23）；前端 !success 即 throw Error(message)（work/data.ts:15 等），最终经 alert / 统一错误页（mixin.ts:32-36）/ 批量解析 errorList 展示。

### 5.2 错误码处理

- **对 -403/-412/-352 等风控码无任何特判**：全仓 grep 无数字错误码分支（二维码 86xxx 除外），所有业务错误一律按 message 字符串处理，风控识别完全依赖 B站返回的文案。
- 二维码业务码是唯一枚举处理：86101/86090/86038/0（type.go:54-59；login.go:79-81）。
- 收藏夹区分业务错误（立即终止）与网络错误（重试 5 次）（video.go:181-185）。
- HTTP 状态码完全不检查（解析与下载都只看传输层 err）；4xx/5xx 的响应体会被尝试按 JSON 解码，失败时报 JSON 解码错误而非 HTTP 错误。

### 5.3 视频流结构、画质 qn 与编码映射

playurl 响应 → PlayInfo（server/bilibili/type.go:203-236）：

~~~go
type PlayInfo struct {
    AcceptDescription []string             `json:"accept_description"`
    AcceptQuality     []common.MediaFormat `json:"accept_quality"`
    SupportFormats    []struct{ Quality; Format; NewDescription; Codecs } `json:"support_formats"`
    Dash *Dash `json:"dash"`
}
type Dash struct {
    Duration int     `json:"duration"`
    Video    []Media `json:"video"`
    Audio    []Media `json:"audio"`
    Flac     *struct{ Audio Media } `json:"flac"`
}
type Media struct {
    ID        common.MediaFormat `json:"id"`
    BaseURL   string   `json:"baseUrl"`
    BackupURL []string `json:"backupUrl"`
    Bandwidth int      `json:"bandwidth"`
    MimeType  string   `json:"mimeType"`
    Codecs    string   `json:"codecs"`
    Width, Height int
    FrameRate string `json:"frameRate"`
    Codecid   int    `json:"codecid"`
}
~~~

（注：SupportFormats 内联字段为示意缩写，完整定义见 type.go:206-211。）

- **只建模 DASH，无 durl/FLV 字段**：fnval=4048 不含 MP4 位，响应中即使有 durl 也被丢弃。旧格式不支持。
- **Dash 无 dolby 字段**（type.go:215-223）：杜比音频流（dash.dolby）未建模、不可下载；Hi-Res 走 flac.audio；README 所称「杜比视界」指视频流 qn=126。
- qn 映射（前端显式表，client/src/work/type.ts:4-21 与 parseModal.ts:14-27）：6=240P、16=360P、32=480P、64=720P、74=720P60、80=1080P、112=1080P+、116=1080P60、120=4K、125=HDR、126=杜比视界、127=8K。后端合法性白名单一致（util.go:39）。
- codecid 映射（parseModal.ts:29-33）：7=AVC(avc1)、12=HEVC(hev1)、13=AV1(av01)。
- **accept_quality 由前端重算**：parseModal.ts:115 用 dash.video 实际返回的 id 去重降序覆盖接口值——以「真实存在的流」为准，避免选了声明画质却无流。

### 5.4 选流逻辑（前端主导）

用户在批量解析模态框中逐条选画质（formatIndex 下拉），全局选编码偏好（默认 HEVC）、Hi-Res 开关（默认开）、下载类型（merge/audio/video）（parseModal.ts:56-61, 219-283）。

~~~ts
// client/src/work/view/parseModal.ts:322-337
const codecOrder = [preferredCodec, 12, 7, 13].filter((v, i, self) => self.indexOf(v) === i)
for (const code of codecOrder) {
    for (const item of playInfo.dash.video) {
        if (item.id == format && item.codecid == code) {
            return { video: item.baseUrl, width: item.width, height: item.height }
        }
    }
}
throw new Error('未找到对应视频分辨率格式')
~~~

- 视频：qn 精确匹配，编码按「用户偏好 → HEVC → AVC → AV1」回退；同 qn+codecid 多条流时取第一条，**不按 bandwidth 择优**。
- 音频（parseModal.ts:314-320）：勾选 Hi-Res 且 flac 存在 → flac.audio.baseUrl；否则 audio 数组按 id 降序取第一（30280>30232>30216，即最高码率）。
- 选定的 baseUrl 随 createTask POST 到后端（parseModal.ts:137-173），后端校验 URL 合法性与 format 白名单后直接下载（router/task.go:40-55）。
- 后端 GetVideoURL/GetAudioURL（task.go:264-288）实现了同构逻辑（固定 12>7>13、flac 优先/最大 id），但**全仓无调用点，是死代码**——选流职责从后端迁到前端的历史遗留。
- 文件名：前端拼「分集名 [badge] [合集名] [画质] [时长]」风格标题（parseModal.ts:151-166）；后端过滤非法字符（util.go:49-51）后追加 base64(任务ID)（去 '='）保证唯一（task.go:49-60）。

### 5.5 下载实现细节

~~~go
// server/task/task.go:323-352（节选）
filename := strconv.FormatInt(task.ID, 10) + "." + mediaType  // {id}.video / {id}.audio
file, err := os.Create(filepath)
reader := io.TeeReader(resp.Body, file)
buf := make([]byte, 1024)
for {
    n, err := reader.Read(buf)
    ...
    progress.add(n)                          // total = resp.ContentLength
    task.VideoProgress = progress.percent()  // GlobalTaskMux 保护
}
~~~

- **单连接全量 GET：无 Range 分块、无多线程下载、无断点续传、无校验和**（全仓 grep Range/bytes= 零命中）。失败后 os.Create 截断重建、从头再下。
- 进度 = 已接收字节 / ContentLength（task.go:326, 365-367）；ContentLength 为 -1（chunked）时进度为负，无防御。
- 1KB 小缓冲，每次读都加全局锁更新进度（task.go:334-351）。
- 重试缺陷见 3.4：仅传输错误重试 5 次、不查状态码、无退避；resp.Body 从未 Close（task.go:309-354）。
- merge 模式先音频后视频串行（task.go:168-180）；audio-only/video-only 模式把 {id}.audio/.video 直接重命名为 .m4a/.mp4（task.go:122-165），**不 remux**——DASH 音频流为 fMP4 容器，改名 .m4a 通常可播（各播放器兼容性待确认）。
- 输出文件名：{过滤后标题} {base64(taskID) 去'='}.mp4|.m4a（task.go:49-60）；前端用同一规则重建文件名用于播放/删除（task/index.ts:49-50）。
- URL 时效风险：audio/video URL 在解析时取得、下载时不重新获取；任务在信号量后排队可能等待很久，B站 CDN 链接通常带时效（代码未解析 deadline 参数，具体时长待确认）——批量下载大合集时可能遇到链接过期，且重试同一 URL 无效。

### 5.6 ffmpeg 合并与元数据

~~~go
// server/task/task.go:225
cmd := exec.Command(ffmpegPath, append(inputs,
    "-c:v", "copy", "-c:a", "copy",
    "-progress", "pipe:1", "-strict", "-2", outputPath)...)
~~~

- **流复制合并**（不重编码），inputs 为 -i {id}.video -i {id}.audio。
- 进度：-progress pipe:1 把统计输出到 stdout，bufio.Scanner 逐行扫，正则 out_time_ms=(\d+)（task.go:238）；该值实际为**微秒**，除以 1e6 转秒后与 task.Duration 相除得合并进度（task.go:248-249）。
- ffmpeg 查找：先 PATH 再 ./bin/ffmpeg（util.go:54-62）；缺失时启动打印提示并挂起（main.go:55-59）。
- 坑：合并命令**无 -y**（输出已存在会进入交互确认，stdin 为空导致失败；文件名含唯一 ID 通常不触发）；**stderr 未捕获**（cmd.Wait 失败只有退出状态，无 ffmpeg 错误详情）；-strict -2 为实验性兼容参数。
- 合并后删除临时流文件（task.go:192-203），再**二次 ffmpeg 写元数据**：-metadata description={bvid} -metadata artist={owner} -codec copy -y 输出 .tmp.mp4 后替换原文件（task.go:462-501）；失败仅记日志不影响任务 done（task.go:139-141, 206-208）。
- 合并并发 3（GlobalMergeSem），与下载信号量分离，形成流水线。

### 5.7 本地文件服务与播放

- /api/downloadVideo?path=...：filepath.Clean 后直接 http.ServeFile（router/video.go:134-139）。**ServeFile 标准库原生支持 Range/条件请求**——这是全项目唯一具备「断点续传」能力的环节，服务于本地播放拖动，而非 B站下载。
- 前端 Plyr 播放器 src 指向该接口（task/index.ts:59-63；playerModal.ts:35-41, 101-109）；「下载」按钮用 a[download] 触发浏览器另存为（playerModal.ts:129-136）。
- showFile：Windows explorer /select,、macOS open -R、Linux xdg-open（router/task.go:103-133）。
- deleteTask：先删文件再删 DB 行，文件不存在视为成功（router/task.go:135-167）。

### 5.8 附加内容：弹幕/字幕/封面

- **弹幕：不下载**。仅解析 stat.danmaku 数量用于展示（type.go:110, 178）；无弹幕 XML/protobuf 接口调用。
- **字幕：未实现**（grep subtitle 零命中）。
- **封面：不落盘**。cover URL 存 task 表（main.go:180），前端 img 直连 hdslb 展示（no-referrer，videoInfoCard.ts:46-51）；后端无封面下载逻辑。
- 收藏夹附加字段：仅取 medias[].ugc.first_cid（type.go:250-252；work/mixin.ts:107）——**收藏夹中的多 P 视频只能下载 P1**。

### 5.9 设计亮点与坑

亮点：两段式信封解码 + RawMessage 延迟解析；accept_quality 以实际流为准；ffmpeg -progress pipe:1 实时合并进度；流复制 + 元数据二次写入；本地 ServeFile 天然支持 Range 播放。

坑（含安全）：
- 无 HTTP 状态码校验 + 重试不看状态 → 风控/403 响应体可能被写成视频文件（3.4/5.5）。
- 无 Range/续传/校验，大文件下载脆弱。
- **downloadVideo 接受任意 path**（Clean 不限制根目录）+ **HTTP_HOST="" 绑定 0.0.0.0**（main.go:22-23, 70）+ 全部 API 无鉴权 → 局域网内任意设备可读任意文件、删文件、退出进程（quit）。本地工具威胁模型薄弱。
- createTask 的 Cover/Title/Owner 空值校验**缺 return**（router/task.go:36-38），写完错误响应仍继续创建任务。
- UpdateStatus 吞掉 DB 错误 return nil（task.go:294-296）。
- GlobalTaskList 只增不清（task.go:72, 108），getActiveTask 返回启动以来全部任务（router/task.go:74-76）；进度轮询以 running==0 停表，waiting→running 切换间隙可能提前停表（时序依赖，待确认）。
- 合并无 -y、stderr 丢弃（5.6）。
- CheckBvidFormat 无 $ 锚点（util.go:17-19），前端路由校验有 $（work/index.ts:98），前后端不一致。

---

## 6. 最值得借鉴的 5 个设计点

1. **合集「首 BV + ugc_season」两段式解析**（video.go:134-168 + work/mixin.ts:28-46）：对 space 系接口只发 1 次 page_size=1 的匿名请求，完整合集数据复用 wbi/view 响应，把风控敏感接口暴露面压到最小。配套细节：b23 短链只 HEAD 取 Location 不跟随（util.go:65-84），ep/ss 短链纯前端正则改写、零网络请求（work/mixin.ts:176-177）。
2. **解析/选流在前端、下载/合并在后端的分层并发**：p-queue(10) 批量 playurl → 用户逐条选画质/编码 → POST 选定 URL 建任务；后端下载 sem(3) + 合并 sem(3) 流水线（parseModal.ts:108-181；task.go:74-75, 119-204）。轻量 API 并发与重带宽/CPU 并发分别控制，选流结果显式随任务参数传递，后端不重复解析、职责单一。
3. **最小凭证面 + 白名单存储**：只存 SESSDATA（SQLite field 表 KV），设置 API 白名单仅暴露 download_folder（field.go:5-15），凭证不可经前端接口读出；只读接口定位使其无需 bili_jct/buvid。二维码服务端 go-qrcode 生成→base64 下发（login.go:21-36），前端零二维码依赖。对轻量工具是低复杂度登录态方案（借鉴时应补上加密存储与仅绑定 localhost）。
4. **完整且带缓存的 WBI 签名 Go 参考实现**（wbi.go 全文）：nav→正则提 key→64 项混淆表→前 32 位→排序编码 + %20 替换 + MD5，key 落 DB 缓存 24h。虽然未接入生产（这是它的坑），作为算法参考结构完整、可直接复用；接线时注意 Go 与 JS 参考实现的编码差异（2.3）。
5. **ffmpeg 流复制合并 + -progress pipe:1 进度解析 + 元数据二次写入**（task.go:214-262, 462-501）：不重编码、秒级合并；out_time_ms（微秒）/duration 实时进度；description=BV 号、artist=UP 主写入容器元数据便于溯源。配合「启动即把未完成任务置 error」（main.go:220-226）与 base64(taskID) 唯一文件名（task.go:49-60），构成简单自洽的任务状态机。

另值得一提的低成本细节：ProxyURL(nil) 强制直连规避代理 IP 风控（client.go:26 + README.md:37）；封面 img no-referrer 防盗链（videoInfoCard.ts:50）；进度轮询 abort 前次请求（task/data.ts:6-19）。

---

## 附：待确认清单

1. wbi/view 在没有 w_rid/wts 时能否被服务端接受（2.2a）——本次分析不发真实请求，无法验证。
2. myinfo/playurl 当前对 "Mozilla/5.0" 极简 UA、无 buvid cookie 的校验强度（3.2）。
3. WbiSign 的 Go 编码与 JS 参考实现（encodeURIComponent + 过滤 !'()*）的差异是否被服务端接受（2.3）。
4. B站 CDN 链接时效时长、排队任务过期失败的实际表现（5.5，代码未解析 deadline）。
5. audio-only 模式原始 fMP4 音频流直接改名 .m4a 的播放器兼容性（5.5）。
6. 进度轮询在 waiting→running 间隙是否提前停表（5.9，时序依赖）。
7. dash.dolby 音频因未建模而完全不可下载（5.3，由类型定义推断，未实测响应）。
8. wbi_test.go 的 dm_*/w_webid 样本对应 README 所称 3.x「UP 主空间」功能，生产未实现（2.4）。
