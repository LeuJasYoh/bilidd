# fucknamename-bilidown 静态分析报告

> 分析对象：`D:\Projects\BiliDDown\references\fucknamename-bilidown`（iuroc/bilidown 的 fork）
> 分析方式：纯静态只读精读（全部 2 个 Go 文件共 575 行已全文读取）+ 只读 git 历史。未构建、未运行、未发任何真实网络请求。
> 引用格式：`文件相对路径:行号`（相对项目根目录）。

---

## ① 项目概览

### 1.1 身份与年代（git 证据）

- `go.mod:1` 模块名仍为 `github.com/iuroc/bilidown`；`README.md:8,16` 指向 iuroc 的仓库与 releases；git 远程 origin 为 `https://github.com/fucknamename/bilidown.git`。
- 全部 14 个提交的作者均为 iuroc / 欧阳鹏（同一人，`git shortlog -sne` 证实），时间 **2024-08-08 ~ 2024-08-09**，即一个两天内完成的极简项目；fork 者没有任何独立提交，本地历史与上游 iuroc/bilidown 截至 2024-08-09 的状态一致（是否存在上游后续更新：待确认，未联网比对）。
- MIT License（`LICENSE:1-3`，Copyright 2024 欧阳鹏）。

### 1.2 技术栈

| 项 | 内容 | 证据 |
|---|---|---|
| 语言 | Go 1.22.5 | go.mod:3 |
| HTTP | 标准库 `net/http`（零值 `http.Client{}`，无第三方 HTTP 库） | bilidown.go:127,324 |
| 登录 | chromedp v0.10.0 + cdproto（驱动**真实有头 Chrome**） | go.mod:6-7; bilidown.go:25-27 |
| 合并 | 外部 ffmpeg 可执行文件（`-c copy` 流复制） | bilidown.go:299-303 |
| 存储 | 单个 JSON cookie 文件（无数据库） | bilidown.go:63-72 |

### 1.3 目录导读

```
bilidown.go      核心库（413 行）：Login/SaveCookie/GetCookieValue/ParseVideo/Download/DownloadFile ★
cmd/main.go      CLI（162 行）：交互式登录选择 + 解析展示 + 选流下载循环 ★
cmd/READMD.md    CLI 文档（文件名拼写就是 READMD）：要求 ffmpeg.exe 放 cmd 目录或 PATH
README.md        模块简介，指向 iuroc 上游
go.mod / go.sum  依赖清单（直接依赖仅 chromedp 系）
.gitignore       排除 cmd/*.exe、cmd/download、cmd/temp、cmd/cookie
```

### 1.4 架构与核心思路

数据流：`cmd/main.go` 交互循环 → `bilidown.Login()`（真实浏览器登录，收割 SESSDATA）→ `bilidown.ParseVideo()`（GET 视频页 **HTML**，正则挖出内嵌 JSON）→ 用户选流 → `bilidown.Download()`（串行下载视频/音频 → ffmpeg 无损合并）。

**一句话定性：本项目不调用任何 api.bilibili.com 接口。** 它用「真实浏览器登录 + 视频页服务端渲染内嵌 JSON（`window.__playinfo__` / `window.__INITIAL_STATE__`）」整体绕过了 B站 API 协议层（WBI 签名、buvid、dm_img 风控参数全部不需要）。全库 grep 证实代码中仅出现 3 个 B站 URL（bilidown.go:32,114,317）。这是一个「协议绕过」样本，而非「协议对抗/工程化」样本。

---

## ② 四大主题分析

### 主题 1：B站 API 设计

#### 机制说明

实际网络触点只有 3 个：

| # | 方法 | URL | 发起方 | 关键参数/头 | 用途 |
|---|---|---|---|---|---|
| 1 | 浏览器导航 | `https://passport.bilibili.com/login` | 真实 Chrome（chromedp 打开，bilidown.go:32） | 程序不构造任何参数 | 人工完成登录 |
| 2 | GET | `https://www.bilibili.com/video/{BV1…}/`（bilidown.go:113-115） | Go net/http | 仅 `Cookie: SESSDATA=<值或空>`（bilidown.go:123-126） | 取回含内嵌 playinfo 的 HTML |
| 3 | GET | `dash.video[i].baseUrl` / `dash.audio[j].baseUrl`（CDN 直链，来自响应） | Go net/http | `Referer: https://www.bilibili.com`、`User-Agent: iuroc`（bilidown.go:317-318） | 下载音/视频流 |

**未实现的接口（明确列出）**：`api.bilibili.com/x/web-interface/view`、`/x/player/playurl`（旧版/wbi 版均无）、扫码登录 `qrcode/get`/`qrcode/poll`、弹幕/字幕/封面接口——全部不存在。playurl 新旧版差异、qn/fnval/fourk 请求参数也一概不涉及：**清晰度集合由服务端根据登录态决定并内嵌进页面，客户端只在返回的 `dash.video` 列表里被动挑选**（bilidown.go:281; cmd/main.go:69-71）。

替代机制的核心代码（bilidown.go:138-148）：

```go
match := regexp.MustCompile(`window.__playinfo__=(.*?)</script>`)
result := match.FindStringSubmatch(html)
...
err = json.Unmarshal([]byte(playInfoStr), &playInfo)
```

以及 bilidown.go:149：``regexp.MustCompile(`window.__INITIAL_STATE__=(.*?});`)`` 挖视频元数据。`__playinfo__` 的载荷结构（`data.support_formats` / `data.dash.audio/video`，bilidown.go:176-182）与 playurl 接口的 data 字段同构——相当于**一次页面 GET 免费拿到 playurl + view 两个接口的数据**（由字段同构推断；页面内嵌行为属 B站服务端渲染机制，未实测，标注：推断）。

#### WBI 签名 / 风控参数

- **WBI 签名：未实现，也不需要。** 不调用任何需 wbi 签名的接口，mixin key 获取、混淆表、w_rid 计算在代码中完全不存在（grep `wbi` 零命中）。
- **buvid3/buvid4：未实现。** 请求只携带 SESSDATA 一个 Cookie；游客模式下甚至发送空值 `SESSDATA=`（bilidown.go:123-126 无条件 AddCookie）。
- **dm_img 系列风控参数：未实现。** 无任何生成逻辑。
- 绕过原理：风控参数是 API 通道的要求；HTML 页面通道 + 真实浏览器登录把这些问题转移给了 Chrome 和服务端渲染。

#### 设计亮点与坑

- 亮点：以极小代码量（一个正则 + 一个结构体）获得完整 DASH 选流数据，零签名、零风控对抗，非常适合低频个人工具。
- 坑 1：**强依赖页面 HTML 结构**。两个正则都是非贪婪匹配，`__INITIAL_STATE__` 以第一个 `});` 截断（bilidown.go:149）——若视频简介等字符串字段里出现 `});` 会提前截断导致解析失败；B站前端改版即失效。
- 坑 2：输入校验只认 `BV1` 前缀（bilidown.go:103：`^(?:(?:https?://)?www.bilibili.com/video/)?(BV1[a-zA-Z0-9]+)`），不支持 av 号、b23.tv 短链；`MakeVideoURL` 不拼 `?p=`（bilidown.go:113-115），**多 P 视频永远只能解析/下载 P1**。
- 坑 3：无法主动指定清晰度上限（如未登录拿不到高清晰度），能拿到什么完全取决于服务端内嵌内容；游客具体可得清晰度代码未硬编码（CLI 文案仅称「低分辨率」，cmd/main.go:142；具体档位：待确认）。
- 坑 4：CDN 域名未硬编码、由响应 baseUrl 决定，代码对备用域名 `backupUrl` 只解析不使用（见主题 2）。

---

### 主题 2：模拟客户端行为发请求

#### 机制说明

**(a) 页面请求（ParseVideo，bilidown.go:118-137）**——极简构造：

```go
request, err := http.NewRequest("GET", videoURL, nil)
request.AddCookie(&http.Cookie{Name: "SESSDATA", Value: cookieValue})
client := http.Client{}
response, err := client.Do(request)
```

- 不设 User-Agent → 走 Go 标准库默认 `Go-http-client/1.1`（标准库行为）；不设 Referer/Origin；无 buvid。
- `http.Client{}` 零值：**无超时**、无自定义 Transport（代理仅可能来自标准库默认 Transport 读取系统环境变量，代码未显式配置代理）。
- 不检查 `response.StatusCode`，直接 `io.ReadAll` 后交给正则（bilidown.go:133-141）。

**(b) 媒体流请求（DownloadFile，bilidown.go:312-325）**——唯一的「伪装」只有两个头：

```go
request.Header.Set("Referer", "https://www.bilibili.com")
request.Header.Set("User-Agent", "iuroc")
```

UA 竟是作者自己的 ID「iuroc」而非浏览器串。这说明（推断，未实测服务端行为）：当时 B站 CDN 直链下载主要校验 Referer 防盗链，UA 任意非空即可通过。Cookie 不带（CDN 直链靠 URL 签名参数鉴权，参数在 baseUrl 里，代码不解析）。

**(c) 登录「模拟」= 不模拟，直接用真浏览器**（bilidown.go:24-33）：

```go
allocCtx, cancel := chromedp.NewExecAllocator(context.Background(),
    chromedp.Flag("headless", false),
)
...
chromedp.Navigate("https://passport.bilibili.com/login")
```

有头 Chrome 打开官方登录页，由用户真人操作；程序通过 CDP（chromedp 与本地 Chrome 的 DevTools 协议通道）轮询 cookie。浏览器指纹、TLS 指纹、JS 风控全部由真实 Chrome 承担——这是最彻底的「像浏览器」方案。

#### 并发 / 限速 / 重试 / 代理 / CDN

| 维度 | 实现情况 | 证据 |
|---|---|---|
| 并发控制 | **无**。视频、音频串行下载，单连接单 goroutine | bilidown.go:288→295 |
| 限速/节流 | **无** | 全文无相关逻辑 |
| 重试/退避 | **无**。失败仅由 CLI 提示用户手动重试 | cmd/main.go:40-43,96-99 |
| 代理 | 未显式配置（零值 Client，标准库默认 Transport 行为） | bilidown.go:127,324 |
| CDN 节点处理 | `backupUrl` 解析进结构体但**从未使用**，无 failover；只用 `baseUrl` | bilidown.go:243,256 vs 288,295 |
| 超时 | 两处 `http.Client{}` 均无 Timeout | bilidown.go:127,324 |

#### 设计亮点与坑

- 亮点：真实浏览器登录把「客户端模拟」难题整体外包给 Chrome，稳定且零对抗成本；下载头策略极简但（据代码事实）当时可用。
- 坑：页面请求裸 UA + 无 Referer，若 B站对 HTML 通道加风控（如 412 挑战页）则正则失配、只能报「响应体内容格式异常」；无超时无重试，网络抖动即失败；backupUrl 白白浪费，CDN 单点故障无兜底；UA「iuroc」这种写法不具备可推广性（服务端策略随时可能收紧，待确认现状）。

---

### 主题 3：登录态持久化

#### 支持的登录方式

仅一种：**真实浏览器登录**（bilidown.go:24-60）。扫码/密码/短信都在官方页面里由用户完成，程序不实现任何登录协议。

**扫码登录流程：未实现。** 没有申请二维码接口、没有轮询接口、没有 86038/86090/86101 等状态码语义。替代方案是**轮询浏览器 Cookie**（bilidown.go:38-58）：

```go
for {
    time.Sleep(time.Second)
    err = chromedp.Run(ctx, chromedp.ActionFunc(func(ctx context.Context) error {
        cookies, err := network.GetCookies().Do(ctx)
        for _, cookie := range cookies {
            if cookie.Name == "SESSDATA" { loginCookie = cookie; return nil }
        }
        return err
    }))
    ...
    if loginCookie != nil { break }
}
```

每 1 秒调 CDP `network.GetCookies`，一旦页面种下 SESSDATA 即视为登录成功并返回整个 Cookie 对象。**无超时上限**：用户不登录也不关浏览器就一直等；用户关闭浏览器则 chromedp 返回 `context canceled`，CLI 对该错误字符串静默重新询问（cmd/main.go:126-129），其他错误提示「请确保安装了 Chrome 浏览器」。

#### 关键凭证字段

| 字段 | 是否获取 | 用途/说明 |
|---|---|---|
| SESSDATA | ✅ 唯一获取的凭证（bilidown.go:44） | 登录态；决定页面内嵌 playinfo 的清晰度集合 |
| bili_jct | ❌ | 无 POST/CSRF 场景，不需要 |
| DedeUserID | ❌ | 未使用 |
| buvid3/buvid4 | ❌ | 不走 API 通道，不需要 |
| refresh_token | ❌ | 无刷新机制 |

#### 存储介质与格式

- 介质：CWD 下名为 `cookie` 的**单个 JSON 文件**（cmd/main.go:118；.gitignore:4 排除 cmd/cookie）。非 SQLite、非配置文件。
- 格式：`json.Marshal(network.Cookie)`——chromedp/cdproto 的 CDP Cookie 结构体整体序列化（bilidown.go:63-72），代码只消费其中 Name/Value/Expires 三个字段（bilidown.go:44,87-88）。写入权限 **0600**（bilidown.go:68），有基本的安全意识。
- 读取：`GetCookieValue`（bilidown.go:75-92）反序列化后做本地校验；文件不存在返回 err 触发登录询问，其他读取错误直接 `log.Fatalln` 杀进程（bilidown.go:80，坑）。

#### 有效性检测 / 过期处理 / 刷新

```go
if cookie.Name == "SESSDATA" && ExpiresToTime(cookie.Expires).After(time.Now()) {
    return cookie.Value, nil
} else {
    return "", errors.New("无可用 Cookie 或 Cookie 过期")
}
```
（bilidown.go:87-91）

- 检测是**纯本地过期时间比较**：CDP 的 Expires 为 float64 Unix 秒，`ExpiresToTime` 拆秒/纳秒转 `time.Time`（bilidown.go:95-99）。
- **无服务端有效性校验**（不调 nav 等接口验证 SESSDATA 是否仍被服务端承认），**无刷新机制**。本地未过期但服务端已失效时，只会表现为解析失败。
- 过期/无 cookie → CLI 回到二选一（cmd/main.go:117-138,141-158）：「1. 登录账号（支持全部分辨率）」「2. 游客访问（仅支持低分辨率）」（cmd/main.go:142）。选游客则 cookieValue 保持空串，后续请求带空值 SESSDATA。

#### 设计亮点与坑

- 亮点：登录态状态机简单完整（读文件→本地过期预检→登录/游客降级）；cookie 文件 0600；登录与使用解耦，库函数 `Login/SaveCookie/GetCookieValue` 可独立复用。
- 坑：只存单 cookie（丢失同页其他 cookie，本项目因不走 API 而无影响，但方案不可直接迁移到 API 型下载器）；本地 expires ≠ 服务端有效；轮询无超时；`log.Fatalln` 式错误处理过于粗暴。

---

### 主题 4：服务端响应处理

#### JSON 解析约定与错误码

- **不走 code/message/data API 约定**。`__playinfo__` 原始 JSON 虽含 code 等字段，但结构体只接收 `data`（bilidown.go:172-174：``type PlayInfo struct { Data PlayInfoData `json:"data"` }``），code/message 被直接丢弃。
- **错误码处理（-403/-412/-352 等）：未实现。** 风控页/异常页的表现是正则失配 → 统一报「响应体内容格式异常」（bilidown.go:140-141,151-152）。
- **两处 HTTP 请求均不检查 StatusCode**（bilidown.go:128-137,325-330）。严重后果：CDN 返回 403 时，错误页响应体会被当成媒体流写进 `temp/video`，直到 ffmpeg 合并阶段才暴露（坑）。
- 调试遗留：`__INITIAL_STATE__` 反序列化失败时把原始串写到 CWD 的 `xxx.json`（bilidown.go:158）——发布代码里残留的调试落盘（坑）。

#### DASH 结构 / qn 与编码映射 / 选流

结构体定义（bilidown.go:176-182,239-261）：

```go
type PlayInfoData struct {
    SupportFormats []FormatItem `json:"support_formats"`
    Dash struct {
        Audio []AudioItem `json:"audio"`
        Video []VideoItem `json:"video"`
    } `json:"dash"`
}
```

- `VideoItem`：`id`(即 qn)、`baseUrl`、`backupUrl`、`codecs`、`bandwidth`（bilidown.go:250-261）；`AudioItem` 同但**无 id**（bilidown.go:239-248）。
- **FLV/durl：未实现。** 结构体无 durl 字段；若页面内嵌的是 durl（FLV）形态，Dash 为空，CLI 选流列表为空（只能输 0 取消），库层 `Dash.Video[index]` 无边界检查（bilidown.go:281）。
- **qn 映射：无硬编码画质表**。用 `support_formats[].quality == video.id` 关联出 `new_description` 作为分辨率描述（bilidown.go:264-271）；codecs 字符串原样透传展示（具体取值如 avc1/hev1/av01 未在代码中出现，待确认）。CLI 展示「分辨率描述 + 比特率 Kbps + 编解码」（cmd/main.go:69-71）。
- **选流逻辑**：视频由用户手动输序号（cmd/main.go:76-90，0 取消）；音频自动取 **bandwidth 最大**者（bilidown.go:275-280）。无编码偏好、无「最高画质」自动策略——决策权交给用户。

#### 下载实现细节

`DownloadFile`（bilidown.go:312-352）：单 GET 全量流式下载，**1KB buffer** 循环 read→write，用 `\r` 打印基于 `ContentLength` 的进度（bilidown.go:330-342）：

```go
buffer := make([]byte, 1024)
for {
    n, err := response.Body.Read(buffer)
    if n > 0 { outFile.Write(buffer[:n]); downloaded += int64(n)
        percent := float64(downloaded) / float64(totalSize) * 100
        fmt.Printf("\r下载进度: %.2f%% (%d/%d bytes)", ...) }
    if err == io.EOF { break }
    ...
}
```

- **Range 分块：无；断点续传：无；多线程：无；校验（md5/sha）：无。** 失败即整文件重来（且 `os.Create` 直接截断旧文件，bilidown.go:319）。
- 坑：`ContentLength == -1`（chunked 响应）时进度百分比为负数（由代码算式推断）；1KB buffer  syscall 频繁，性能差。

#### 音视频合并（ffmpeg）

```go
cmd := exec.Command(ffmpegExecPath, "-i", tempVideoPath, "-i", tempAudioPath,
    "-vcodec", "copy", "-acodec", "copy", outputPath, "-y")
output, err := cmd.CombinedOutput()
```
（bilidown.go:303-304）

- **流复制（-c copy）无损合并**，不重编码，输出 mp4。
- ffmpeg 查找：CWD 存在 `./ffmpeg.exe` 或 `./ffmpeg` 则用本地，否则 PATH（bilidown.go:299-302）。注意拼出的路径是 `"./ffmpeg"`（**不带 .exe**），Windows 下能否命中依赖 Go `exec.LookPath` 的扩展名补全行为（未实测：待确认）；失败则报「合并音视频失败」并附 ffmpeg 输出（bilidown.go:306）。`cmd/READMD.md:7` 要求把 ffmpeg.exe 放进 cmd 目录或配 PATH。
- 临时文件：`temp/video`、`temp/audio`（无扩展名），下载前后各 `ClearDir` 一次（bilidown.go:282,308）；ClearDir 出错直接 `log.Fatalln`（bilidown.go:369-384）。
- 输出文件名：`{标题}-{UP主名}.mp4`（bilidown.go:283），`sanitizeFileName` 把 `\/:*?"<>|` 与控制字符替换为 `_`，再 TrimSpace + Trim(".")（bilidown.go:396-413）——Windows 文件名安全的实用细节。

#### 弹幕 / 字幕 / 封面等附加内容

- **弹幕下载：未实现**（无 XML/protobuf 弹幕接口）；仅从 `__INITIAL_STATE__` 拿到弹幕**条数** `stat.danmaku` 用于展示（bilidown.go:212; cmd/main.go:64）。
- **字幕：未实现。封面：未实现。**
- 元数据展示齐全：title/staff/stat/desc/pubdate/owner（bilidown.go:188-202），pubdate 格式化为日期（bilidown.go:204-206）。
- 小瑕疵：cmd/main.go:103 `log.Fatalln(absPath)` 误把路径当错误打印（应为 err）。

---

## ③ 最值得借鉴的设计点（3-5 个）

1. **「真实浏览器登录 + Cookie 收割」模式**（bilidown.go:24-60）：chromedp 有头打开官方登录页，每秒 CDP 轮询 `GetCookies` 直到 SESSDATA 出现。零登录协议实现、零风控对抗，扫码/密码/短信天然全支持，浏览器指纹问题整体外包给真 Chrome。对个人工具是成本最低、最稳的登录方案；代价是依赖本机装有 Chrome、无法无头/服务器化。
2. **HTML 内嵌 JSON 替代 API 调用**（bilidown.go:138-160）：`__playinfo__`/`__INITIAL_STATE__` 是服务端渲染的「免费数据源」，一次页面 GET 同时拿到 playurl 与 view 两份载荷，天然绕过 WBI/buvid/dm_img 全部签名风控。适合低频个人使用；不适合批量/高并发（页面比 API 重、正则对前端改版零容忍），且清晰度主动权在服务端。
3. **登录态预检 + 游客优雅降级的状态机**（bilidown.go:75-99; cmd/main.go:117-158）：本地 expires 预检 → 失效时明确二选一「登录=全部分辨率 / 游客=低分辨率」，cookie 以 0600 权限 JSON 落盘。简单但完整，用户体验诚实（不假装游客能拿高画质）。
4. **选流决策分离 + 动态画质描述**（bilidown.go:264-280; cmd/main.go:69-90）：视频把「分辨率/比特率/编码」摆给用户选，音频自动取最高 bandwidth；qn→描述靠 `support_formats` 运行时关联而非硬编码画质表，B站新增画质/编码时无需改代码。
5. **ffmpeg `-c copy` 无损合并 + 文件名 sanitize**（bilidown.go:283-284,303,396-413）：不重编码、速度快、画质无损；Windows 非法字符与控制字符统一替换、去首尾点/空白，是下载器容易漏掉的实用细节。

### 总体局限（供调研定位）

两天完成的玩具级项目：无 StatusCode/错误码检查、无重试/超时/并发/断点续传、backupUrl 弃用、多 P 不支持、调试落盘残留（xxx.json）。它的价值在于**证明了一条最小可行的「绕过协议」路线**（真浏览器登录 + SSR 内嵌 JSON + Referer 防盗链下载 + ffmpeg copy 合并），而非提供可工程化的下载器范本。若自研程序要走 API 通道（WBI/多画质/弹幕/多P），本项目几乎不能直接复用，但其登录收割与降级思路值得吸收。

---

*报告基于 2024-08-09 代码快照；所有「待确认」项均为静态分析无法证实的服务端行为或未实测细节，未做任何编造。*
