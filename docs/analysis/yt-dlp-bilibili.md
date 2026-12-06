# yt-dlp Bilibili 提取器精读报告（含 M0 交叉验证）

> 任务：task-9 ｜ 分析员：scout-ytdlp-bili ｜ 日期：2026-12-05
> 对象：`yt-dlp/yt_dlp/extractor/bilibili.py`（2670 行，28 个类），版本 **2026.11.23**（stable，git head `696c0673e9e06bf50514a11e6796644771ce330e`，yt_dlp/version.py:3-13）
> 纪律执行：纯静态只读（read/grep/glob），未运行 yt-dlp、未向 B 站发任何请求、未改 yt-dlp 任何文件；唯一写入 = 本报告。
> **引用约定**：`bilibili.py:N` = `yt_dlp/extractor/bilibili.py:N`（相对 yt-dlp 根目录）；其他文件给全相对路径。我方文档用工作区相对路径（docs/…、docs/analysis/…）。
> 交叉验证基准：docs/M0-协议验证报告.md（下称 M0）、docs/画质与内容类型参数.md（下称画质文档）、docs/M0-协议文档调研.md（下称文档调研）、docs/analysis/综合对比报告.md。

---

## ① 概览

### 1.1 版本与许可证

- **Unlicense（公有领域）**：LICENSE:1-24 原文 "This is free and unencumbered software released into the public domain"，任何人可复制/修改/商用/再分发，无署名义务。**对 bilidd 意味着可自由借鉴代码与算法，无许可证传染**（与 stanzhai 的 GPL 系、bilidowndown 的许可证约束形成鲜明对比）。
- 快照版本 2026.11.23（yt_dlp/version.py:3），CHANNEL=stable（:11），ORIGIN=yt-dlp/yt-dlp（:13）。本报告全部结论以该快照为准。

### 1.2 类地图（28 类 = 6 基类 + 22 具体提取器）

| # | 类 | 行号 | 管什么 | URL 形态 | 核心 API 入口 |
| --- | --- | --- | --- | --- | --- |
| 0a | BilibiliBaseIE | :49 | 主站公共基类：WBI/取流/字幕/章节/评论/互动视频 | — | nav、wbi/playurl、wbi/v2 |
| 0b | BilibiliCheeseBaseIE | :1195 | 课程公共：单集解析+季信息 | — | pugv/player/web/playurl、pugv/view/web/season |
| 0c | BilibiliSpaceBaseIE | :1325 | 空间公共：InAdvancePagedList 分页骨架 | — | — |
| 0d | BilibiliSpaceListBaseIE | :1477 | 列表公共：bvid→url_result、UP 名抓取 | — | space 页 HTML title |
| 0e | BilibiliAudioBaseIE | :1943 | 音频公共：music-service-c 网关 | — | www.bilibili.com/audio/music-service-c/web/* |
| 0f | BiliIntlBaseIE | :2113 | 国际版公共：intl/gateway+错误码+字幕+登录 | — | api.bilibili.tv/intl/gateway/* |
| 1 | BiliBiliIE | :371 | **投稿视频**（av/BV、多 P、festival、互动视频、充电专属） | bilibili.com/video/…、festival/…?bvid= | 页 SSR __INITIAL_STATE__/__playinfo__；x/player/pagelist；x/player/wbi/playurl；x/stein/edgeinfo_v2；wbi/view/detail（重定向） |
| 2 | BiliBiliBangumiIE | :902 | **番剧单集 ep** | bangumi/play/ep{id} | 页 playurlSSRData；**pgc/player/web/v2/playurl**；pgc/view/web/season |
| 3 | BiliBiliBangumiMediaIE | :1086 | **番剧影评号 md**→整季播放列表 | bangumi/media/md{id} | 页 SSR mediaInfo.season_id；pgc/web/season/section |
| 4 | BiliBiliBangumiSeasonIE | :1142 | **番剧整季 ss**→播放列表 | bangumi/play/ss{id} | 页 ld+json；pgc/web/season/section |
| 5 | BilibiliCheeseIE | :1243 | **课程单集 ep** | cheese/play/ep{id} | pugv/view/web/season?ep_id；pugv/player/web/playurl |
| 6 | BilibiliCheeseSeasonIE | :1270 | **课程整季 ss** | cheese/play/ss{id} | pugv/view/web/season?season_id |
| 7 | BilibiliSpaceVideoIE | :1337 | **空间投稿列表**（含隐藏合集识别） | space.bilibili.com/{mid}/video | **x/space/wbi/arc/search**（WBI+dm_img） |
| 8 | BilibiliSpaceAudioIE | :1441 | **空间音频列表** | space.bilibili.com/{mid}/upload/audio | audio/music-service/web/song/upper |
| 9 | BilibiliCollectionListIE | :1493 | **合集 collection** | space…/channel/collectiondetail?sid=、space…/lists/{sid} | x/polymer/web-space/seasons_archives_list |
| 10 | BilibiliSeriesListIE | :1556 | **系列 series**（与合集同 URL，type=series 区分，:1519-1521） | space…/channel/seriesdetail?sid=、lists/{sid}?type=series | x/series/series + x/series/archives |
| 11 | BilibiliFavoritesListIE | :1616 | **收藏夹** | space…/favlist?fid=、medialist/detail/ml{id} | x/v3/fav/resource/list + **x/v3/fav/resource/ids** |
| 12 | BilibiliWatchlaterIE | :1666 | **稍后再看** | bilibili.com/watchlater | x/v2/history/toview/web |
| 13 | BilibiliPlaylistIE | :1688 | **通用播放列表**（medialist/list，含稍后再看/系列/收藏夹的播放态） | bilibili.com/medialist/play/…、/list/… | 页 SSR → x/v2/medialist/resource/list（oid 游标） |
| 14 | BilibiliCategoryIE | :1819 | **分区**（仅鬼畜 kichiku 5 个子分区，:1850-1858） | bilibili.com/v/kichiku/{sub} | x/web-interface/newlist?rid= |
| 15 | BiliBiliSearchIE | :1887 | **搜索**（bilisearchN: 前缀） | bilisearch… | x/web-interface/search/type（需 buvid3） |
| 16 | BilibiliAudioIE | :1952 | **音频单曲 au** | bilibili.com/audio/au{id} | music-service-c/web/url + song/info |
| 17 | BilibiliAudioAlbumIE | :2022 | **音频歌单 am** | bilibili.com/audio/am{id} | music-service-c/web/song/of-menu + menu/info |
| 18 | BiliBiliPlayerIE | :2061 | **嵌入式播放器**（player.bilibili.com?aid=） | player.bilibili.com/player.html | 无 API：转 bilibili.tv/video/av{aid} 委托 BiliBiliIE（:2070-2072，遗留行为，实际效果**待确认**） |
| 19 | BiliBiliDynamicIE | :2075 | **动态/opus**（含转发 orig） | t.bilibili.com/{id}、bilibili.com/opus/{id} | x/polymer/web-dynamic/v1/detail → jump_url |
| 20 | BiliIntlIE | :2259 | **国际版单集/UGC**（bilibili.tv / biliintl.com） | …/play/{ss}/{ep}、…/video/{aid} | intl/gateway/web/playurl、/web/v2/subtitle、/web/v2/ogv/play/episode、reply/web/* |
| 21 | BiliIntlSeriesIE | :2530 | **国际版整季** | …/play/{ss}、…/media/{md} | intl/gateway/web/v2/ogv/play/episodes + season_info |
| 22 | BiliLiveIE | :2585 | **直播**（含 blanc 房间） | live.bilibili.com/{room} | api.live.bilibili.com/room/v1/Room/get_info + xlive/web-room/v2/index/getRoomPlayInfo |

### 1.3 总体架构特征（先给结论）

1. **SSR 优先、API 兜底**：投稿与番剧都先刮页面内嵌 JSON（`__INITIAL_STATE__`/`__playinfo__`/`playurlSSRData`），API 只在缺失/未登录时补位（:829-834、:998-1005）。与 fucknamename 的"页面绕过"路线同源，但多了 API 兜底，前端改版容忍度更高。
2. **签名保守**：全文件只有 3 个端点做 WBI 签名（wbi/playurl :230、space/wbi/arc/search :1398、wbi/view/detail :748）；**wbi/v2 反而裸调**（:264-266、:280-281、:354-355）。
3. **认证面极窄**：主站无登录实现、无 buvid4/bili_ticket/buvid_fp/ExClimbWuzhi、无 cookie 刷新、无 DRM 守卫、无 CDN 镜像/PCDN 处理、无 gaia 验证。设备凭证只在搜索处本地合成一个 buvid3（:1920-1921）。
4. **风控处理 = expected error + 人话提示**：-352/-401/HTTP 412 → "please wait and try later"（:239-241、:1405-1414），无自动重试/退避/解封流程，恢复责任交给用户与 yt-dlp 通用重试层。
5. **选流不硬编码**：提取器只标注 quality/dynamic_range/acodec 等字段，画质/编码偏好全部委托 yt-dlp 通用 FormatSorter（默认 AV1>HEVC>AVC、FLAC>AAC、DV>HDR10>SDR，yt_dlp/utils/_utils.py:5321-5337）。

---

## ② 十大主题

### 主题 1：内容类型覆盖

见 §1.2 类地图。要点补充：

- **投稿**（BiliBiliIE）覆盖最全：av/BV 双前缀（:372）、festival 活动页（:526-541、:761-765）、多 P  anthology（pagelist，:770-786）、互动视频（is_stein_gate → 递归边遍历，:822-827、:323-368）、充电专属（is_upower_exclusive + 试看警告，:837-845）、av/BV→番剧重定向（wbi/view/detail 的 redirect_url，:745-751）。
- **番剧**三入口齐全：ep（单集）/md（影评号→季）/ss（整季）。注意 ss 列表只取 `result.main_section.episodes`（:318-321），**不含花絮/预告等 section**（局限）；而 ep 的集号查找会遍历 episodes+section（:1047-1050）。
- **课程** ep/ss 双入口；季列表只取 `episode_can_view` 的集（:1310），单集有 ep_status=-1（未上线，:1201）与 playable=false（需购买，:1203-1204）两道守卫。
- **合集 vs 系列**：URL 同为 `space…/lists/{sid}`，靠 `type=series` 查询参数与 suitable() 互斥区分（:1494-1521）——与我们画质文档 §5 的链接分类思路一致但更细。
- **空间隐藏合集**：arc/search 结果里 `meta.attribute==156` 的条目不展开为视频，转投 CollectionList（:1429-1433）——一个我们三份参考报告都没记录的协议细节。
- **分区覆盖极窄**：Category 只硬编码鬼畜 5 个子分区 rid（mad=26/manual_vocaloid=126/guide=22/theatre=216/course=127，:1850-1858），其他分区直接报错。bilidd 若做分区/排行榜，yt-dlp 此处无参考价值（bilidowndown 的 popular/ranking/v2 反而更全）。
- **动态**：detail 接口取 `modules.module_dynamic` 下 major.archive/major.pgc/additional.reserve/additional.common 的 jump_url（:2104-2107），支持转发 orig（:2105），自引用防环（:2108）。
- **国际版**是独立协议面：api.bilibili.tv/intl/gateway（:2114），无 WBI、无 buvid，流结构是 `video_resource/audio_resource`（:2193-2219）而非主站 dash；错误码 10004004/10004005/10023006→需登录、10004001→区域限制（:2121-2124）；OP/ED skip 时间→章节（:2503-2517）。**bilidd 范围不含国际版，仅作边界记录。**
- **直播**：独立 qn 表（80 流畅/150 高清/250 超清/400 蓝光/10000 原画/20000 4K/30000 杜比，:2607-2615），与 VOD qn 表完全不同；逐 qn 循环请求 getRoomPlayInfo（:2645-2657，7 次请求）；URL=host+base_url+extra 三段拼接（:2631）。

### 主题 2：API 清单（实际调用）

全部 GET（唯一 POST 是国际版密码登录 :2243-2251）。主站**零 POST、零登录接口、零风控验证接口、零设备凭证接口**。

**A. api.bilibili.com（主 API，24 个端点）**

| 端点 | 用途 | 关键参数 | 签名 | 行号 |
| --- | --- | --- | --- | --- |
| /x/web-interface/nav | WBI 密钥原料 | 无 | 否 | :139 |
| /x/player/wbi/playurl | 投稿取流 | bvid,cid,**fnval=4048**,dm_img_*,try_look | **WBI** | :229 |
| /x/player/wbi/v2 | 字幕/章节/互动 graph_version | aid 或 bvid,+cid | **否（裸调）** | :264,:280,:354 |
| /x/player/pagelist | 多 P 列表 | bvid,jsonp | 否 | :772 |
| /x/web-interface/wbi/view/detail | 重定向 URL（→番剧） | platform=web,bvid/aid | **WBI** | :746 |
| /x/v2/reply | 评论 | pn,oid,type=1,sort=2 | 否 | :292 |
| /x/stein/edgeinfo_v2 | 互动视频分支 | graph_version,edge_id,bvid | 否 | :326 |
| /pgc/player/web/**v2**/playurl | 番剧取流 | ep_id,**fnval=12240** | 否 | :1003 |
| /pgc/view/web/season | 番剧集/季元数据 | ep_id | 否 | :1044 |
| /pgc/web/season/section | 季→集列表 | season_id | 否 | :314 |
| /pugv/player/web/playurl | 课程取流 | avid,cid,ep_id,**fnval=16,fourk=1** | 否 | :1207 |
| /pugv/view/web/season | 课程季信息 | ep_id/season_id | 否 | :1239 |
| /x/space/wbi/arc/search | 空间投稿 | mid,pn,ps=30,order,web_location=333.1387,dm_img_* | **WBI** | :1397 |
| /x/polymer/web-space/seasons_archives_list | 合集 | mid,season_id,page_num,page_size=30 | 否 | :1529 |
| /x/series/series | 系列元数据 | series_id | 否 | :1584 |
| /x/series/archives | 系列条目 | mid,series_id,pn,ps=30 | 否 | :1595 |
| /x/v3/fav/resource/list | 收藏夹元数据 | media_id,pn=1,ps=20 | 否 | :1644 |
| /x/v3/fav/resource/ids | **收藏夹全量 bvid（一次，无分页）** | media_id | 否 | :1650 |
| /x/v2/history/toview/web | 稍后再看 | jsonp | 否 | :1681 |
| /x/v2/medialist/resource/list | 播放列表（oid 游标+has_more） | type,biz_id,tid,ps=20,oid | 否 | :1767 |
| /x/web-interface/newlist | 分区最新 | rid,type=1,ps=20,pn | 否 | :1868 |
| /x/web-interface/search/type | 搜索 | keyword,page,search_type=video,highlight=1 | 否（需 buvid3 cookie） | :1924 |
| /x/polymer/web-dynamic/v1/detail | 动态详情 | id | 否 | :2102 |
| /audio/music-service/web/song/upper | 空间音频 | uid,pn,ps=30,order=1 | 否 | :1456 |

**B. 其他域名**

| 域名/端点 | 用途 | 行号 |
| --- | --- | --- |
| www.bilibili.com/audio/music-service-c/web/{url,song/info,song/of-menu,menu/info} | 音频取流（cdns[0]）/元数据/歌单 | :1948,:1981,:1993,:2037,:2050 |
| comment.bilibili.com/{cid}.xml | 弹幕（XML，当字幕轨） | :259 |
| subtitle_url（player v2 下发，通常 i0.hdslb.com/bfs/subtitle） | CC 字幕 JSON→SRT | :274 |
| 页面 HTML：www.bilibili.com/video/…（__INITIAL_STATE__/__playinfo__/_riskdata_）、bangumi/play/ep（playurlSSRData）、bangumi/media/md、bangumi/play/ss（ld+json）、space.bilibili.com/{mid}（title）、list 页 | SSR 元数据/内嵌流信息 | :726,:735,:830,:989,:1000,:1128,:1184,:1483,:1782 |
| api.live.bilibili.com/room/v1/Room/get_info、/xlive/web-room/v2/index/getRoomPlayInfo | 直播 | :2640,:2646 |
| api.bilibili.tv/intl/gateway/web/playurl、/web/v2/subtitle、/web/v2/ogv/play/{episodes,season_info,episode} | 国际版 | :2185,:2144,:2425,:2578,:2504 |
| api.bilibili.tv/reply/web/{root,detail} | 国际版评论 | :2469,:2441 |
| passport.bilibili.tv/x/intl/passport-login/web/{key,login/password} | 国际版密码登录（POST） | :2238,:2244 |

**C. 与我方 13/40+ 接口面对照**（bilidowndown 13 个只读 GET、stanzhai 40+ 含 POST，见 docs/analysis/综合对比报告.md:24,51；bilidowndown 清单见 docs/analysis/bilidowndown.md §2.1）

- **规模**：yt-dlp 主站 24 API + 音频 4 + 直播 2 + 页面 6 类 ≈ **36 个接口面**，介于 bilidowndown(13) 与 stanzhai(40+) 之间；但**内容覆盖最广、认证面最窄**（零登录/零风控 POST/零设备凭证接口）。
- **与 M0 实测端点重合**：nav ✓、wbi/playurl ✓（M0 A4/A4a/A4b/B2）；**yt-dlp 不调 /x/web-interface/view 或 wbi/view**（元数据走页 SSR，仅 wbi/view/detail 用于重定向）——与 bilidowndown 的 wbi/view 路线（M0 A5）不同源。
- **yt-dlp 不用、我方已实测/文档收录**：finger/spi（M0 A2）、GenWebTicket（M0 A10）、passport 扫码/刷新四步（M0 B1/B3）、gaia-vgate register/validate、旧版 /x/player/playurl（M0 A3）、x/web-interface/zone（stanzhai 地区判定）。
- **yt-dlp 独有、我方文档/参考项目未覆盖或较少**：x/stein/edgeinfo_v2（互动视频）、x/v3/fav/resource/ids（全量收藏）、x/v2/medialist/resource/list（游标列表）、x/web-interface/newlist、search/type、web-dynamic/v1/detail、pgc/web/season/section、pgc/player/web/**v2**/playurl、live 双端点、intl 全套。
- **三方一致的核心端点**：nav（密钥）、playurl 系（投稿 wbi/番剧 pgc/课程 pugv）、music-service-c/web/url（音频）、seasons_archives_list（合集）、fav/resource/list（收藏夹）——这些是"B站下载器通用协议面"的再次印证。

### 主题 3：WBI 签名实现（重点交叉验证）★

**密钥获取 `_get_wbi_key`（bilibili.py:134-157）**

- 唯一来源 `GET https://api.bilibili.com/x/web-interface/nav`（:138-139），**不用 GenWebTicket、不用页面 SSR key**。
- **fail-open**：完全不检查 nav 的 code，直接 traverse_obj 取 `data.wbi_img.{img_url,sub_url}`（:141-143）——匿名 nav 返回 -101 时 wbi_img 照常存在，照常工作。**与 M0 A1/A9、D3 fail-open 完全一致。**
- 文件名截取：`x.rpartition('/')[2].partition('.')[0]`（:143）= 去目录去扩展名，与文档调研 §4.1 步骤 1 一致。
- **缓存 30s**：`_WBI_KEY_CACHE_TIMEOUT = 30`，注释原文 **"exact expire timeout is unclear, use 30s for one session"**（:52）；缓存字典是**类属性**（:53），进程内所有 bilibili 提取器共享（≈我方 D3 会话级单飞）。**yt-dlp 作者也不知道密钥真实 TTL，30s 是保守值而非"每日更替"假设——支持 M0 §3.2"密钥长期稳定、每日更替未证实"。**
- mixin_key_enc_tab（:146-151）：64 项重排表，与文档调研 §4.1 抄录表、stanzhai/bilidowndown 表**逐项一致**；`''.join(lookup[i] for i in tab)[:32]`（:154）取前 32 位。注释标明源自 vendor js 的 getMixinKey()（:145）。

**签名函数 `_sign_wbi`（bilibili.py:159-167）**

```python
params['wts'] = round(time.time())                      # :160 整数 unix 秒
params = {k: ''.join(filter(lambda char: char not in "!'()*", str(v)))
          for k, v in sorted(params.items())}           # :161-164 过滤 value 的 !'()* + 按 key 升序
query = urllib.parse.urlencode(params)                  # :165 ★ 默认 quote_plus 语义
params['w_rid'] = hashlib.md5(f'{query}{self._get_wbi_key(video_id)}'.encode()).hexdigest()  # :166
return params                                           # :167 w_rid 附在参数里返回
```

- **过滤 !'()*：是**（:162，只过滤 value 不过滤 key）。
- **参数排序：是**（:163，Python 字符串字典序，ASCII key 下与 JS sort 等价）。
- **MD5：是**（:166，hexdigest = 32 位小写**补零** hex；与 stanzhai 的"不补零 hex"语义不同，与我方一致）。
- **编码：用 `+` 不是 `%20`**。`urllib.parse.urlencode` 未传 quote_via，默认 `quote_plus` → 空格编码为 `+`。发送路径同样：`_download_json(query=…)` → `update_url_query` → `urllib.parse.urlencode({…}, True)`（yt_dlp/utils/_utils.py:2620-2623、2628-2629），仍是 quote_plus。**签名串与实际请求串编码一致（都是 + 语义）**，与 stanzhai 相同（docs/analysis/stanzhai-bilidown.md:161），与我方 M0 的 %20 决策（docs/M0-协议验证报告.md:17）不同。
- 精确差异分析：过滤 !'()* 之后，quote_plus 与 encodeURIComponent 的编码差异**只剩空格**（Python 3.7+ 两者都不编码 `~`；`!'()*` 已被过滤；其余非保留字节都是大写 %XX）。而 playurl 实际参数（bvid/cid/fnval/qn/dm_img_* 的 base64 去尾串/紧凑 JSON）**不含空格** → 两种语义在下载主链路产生**字节相同**的签名串。这与 M0:17 自己的记录（"服务端容忍度差异对无空格参数无影响"）吻合。
- **对我方 %20 决策的裁定：不推翻，但推翻"%20 是唯一正确语义"的强断言。** M0 实测 %20 被接受（V1-V5 + A4b）；yt-dlp 用 + 语义且是全球部署量最大的下载器（代码级证据，服务端行为属推断）。结论：**两种在野语义都被服务端接受**，protocol crate 保留 %20 默认（金向量钉死），模块文档把"+ 亦被接受（yt-dlp/stanzhai 语义）"从"冲突"改记为"并存且均有效"。含空格参数（如搜索 keyword 若未来走 wbi 端点）需注意选择一种并钉死向量。
- **签名端点清单**（全文件仅 3 处调用 _sign_wbi）：wbi/playurl（:230）、space/wbi/arc/search（:1398）、wbi/view/detail（:748）。**wbi/v2 三处调用全部裸调**（:264-266、:280-281、:354-355）——yt-dlp 自己就不给 wbi/v2 签名，是 M0 §3.1"WBI 当前不强制"的又一代码级佐证（至少对 v2 端点）。

### 主题 4：buvid3 / buvid4 / bili_ticket

- **全 yt_dlp 包 grep `buvid|bili_ticket|GenWebTicket|finger/spi`：仅 2 行命中**（bilibili.py:1920-1921）：

```python
if not self._get_cookies('https://api.bilibili.com').get('buvid3'):
    self._set_cookie('.bilibili.com', 'buvid3', f'{uuid.uuid4()}infoc')
```

- 即：**只在搜索前**，若无 buvid3 cookie 则**本地合成** `uuid4()+"infoc"` 种入 .bilibili.com。**不调 finger/spi、不生成 buvid4、不生成 bili_ticket/buvid_fp/b_nut/_uuid/b_lsid、不调 ExClimbWuzhi。**
- 结论：yt-dlp 证明**下载主链路（投稿/番剧/课程/列表/音频）完全不需要设备凭证链**；唯一需要 buvid3 的搜索接口还可以零请求本地合成。**支持 M0 §3.5 / D4 最小指纹面**；我方 M0 A2 的 finger/spi 实测领取是更"良民"的替代（服务端签发 vs 自造），两者可并存：默认 spi 领取，失败时降级 uuid 合成。
- 注意合成形态：小写带连字符 uuid + infoc 后缀，与 stanzhai 的 _uuid 生成（大写特定字符集）不同；服务端是否校验形态**待确认**（静态无法证实，yt-dlp 搜索功能可用是间接证据）。

### 主题 5：登录 / cookie

- **主站（bilibili.com）：无任何登录实现。** 无 _perform_login、无扫码、无密码、无 cookie 刷新。登录态判定 = cookie jar 里有无 SESSDATA（`is_logged_in`，:56-57）。凭证完全依赖 yt-dlp 通用 `--cookies` / `--cookies-from-browser` 导入。
- 消费的 cookie 仅 3 个：SESSDATA（登录判定 :57、try_look 移除 :221）、DedeUserID（稍后再看列表 id，:1679）、buvid3（搜索，:1920）。**bili_jct/DedeUserID__ckMd5/sid/default_sites 一概不消费**（主站零 POST，无 CSRF 需求）——与综合对比报告"凭证面取决于接口面"的洞察一致。
- **国际版例外**：BiliIntlBaseIE._perform_login（:2233-2256）实现用户名+密码登录：GET passport.bilibili.tv/…/web/key 取 RSA 公钥+hash → **PKCS1_v1_5**（注意：不是主站刷新用的 OAEP）加密 `hash+password` → base64 → POST …/web/login/password（keep_me=true）。依赖 pycryptodomex（:2234-2235）。
- **对照我方 D6 刷新四步**：yt-dlp 与三个参考项目一样**完全没有实现** refresh_token 消费/cookie/info/correspond/refresh/confirm。→ **"四个项目 + yt-dlp 共五方都未解决登录态主动刷新"**，M0 B3 实测通过的 D6 四步仍是 bilidd 的独有深水区与差异化能力；yt-dlp 无法为 B1 六键/B3a 失效时序提供代码级交叉验证（无代码），我方实测结论保持唯一证据地位。

### 主题 6：playurl 与选流

**投稿（_download_playinfo，:213-245）**

- 端点 `/x/player/wbi/playurl`（:229），**fnval=4048**（:217）= 16+64+128+256+512+1024+2048，与 bilidowndown/stanzhai/我方画质文档 §4 完全一致。
- **恒带 dm_img 四件套**（:218 → _dm_params :184-211，详见主题 9）；WBI 签名（:230）。
- **try_look 策略**：调用方传 try_look=1（匿名或无内嵌 playinfo 时，:833；互动视频恒带，:359）；**已登录则移除 try_look**（:221-222）——与文档调研 §3.2"try_look=1 未登录拉高画质"语义一致。
- **不传 qn**（DASH 一次全返）；qn 只在 legacy durl 补流循环出现（:849-853：对 accept_quality 里尚无流的 qn 逐个再请求）。**支持画质文档"DASH 模式下 qn 无效"**。
- 错误处理：code 取反判 0（:231-233）；**-401/-352 → expected=True + "please wait and try later"**（:239-241），fatal=False 时仅警告（:244-245）。无自动重试。
- **SSR 优先**：登录态且页面有 `window.__playinfo__` → 直接用内嵌 data，**不调 playurl API**（:829-834）；未登录或内嵌缺失才走 API（fatal=False，失败保留内嵌）。

**格式提取（extract_formats，:70-132）**

- 音频：`dash.audio[]` + `dash.dolby.audio[]` 合并（:76），**`dash.flac.audio`（单对象）追加到音频列表末尾**（:77-79）。
- 视频：`dash.video[]`，quality=id（qn），**dynamic_range 映射 {126:'DV', 125:'HDR10'}**（:98）——与我方 qn 表 125=HDR/126=杜比视界一致。
- format_id：优先从 URL 正则 `-(\d+)\.m4s\?` 提取流 id（:51、:102-104，即 30280/30080 等），失败回退 qn。**不硬编码任何 30251/30250/30280 常量**（grep 零命中）。
- legacy durl：多段 → protocol=http_dash_segments（:111-131）；FLV 多段因时间戳问题走 multi_video 工作around（:872-890），默认丢弃 FLV 保 MP4，可用 `--extractor-args "bilibili:prefer_multi_flv"` 反转（:855-870）。
- 缺失画质警告：support_formats 声明 vs 实际流差集 → "you have to become a premium member"（:59-68）——**与画质文档"support_formats 是声明表，以实际流为准"同一洞察**。

**画质/编码偏好（提取器不设偏好，委托通用排序）**

- FormatSorter 默认字段序：quality > res > fps > hdr:12 > vcodec > … > br（yt_dlp/utils/_utils.py:5321-5323）。
- vcodec 默认序：**av01 > vp9.2 > vp9 > h265/hevc > h264/avc**（_utils.py:5333）→ **AV1 优先**（省带宽），与 bilidowndown 的 HEVC>AVC>AV1 及我方草案默认相反。
- acodec 默认序：**flac > wav > opus > vorbis > aac > …**（_utils.py:5335）→ FLAC 天然第一优先（无需硬编码 30251）。
- hdr 默认序：**dv > hdr12 > hdr10+ > hdr10 > hlg > sdr**（_utils.py:5337）→ 杜比视界优先于 HDR10。
- 用户可用 `-S` 覆盖（如 `-S vcodec:h264`）。**启示：bilidd 的编码偏好应做成可配置排序表而非硬编码回退链**，yt-dlp 的"字段+有序正则表"是成熟范式。

**番剧/课程/直播 fnval 对照**

| 通道 | 端点 | fnval | 其他参数 | 行号 |
| --- | --- | --- | --- | --- |
| 投稿 | /x/player/wbi/playurl | **4048** | dm_img_*,try_look（匿名） | :217-229 |
| 番剧 | /pgc/player/web/**v2**/playurl | **12240** | ep_id；Referer=ep 页（:996）；无 fourk/qn | :1003-1005 |
| 课程 | /pugv/player/web/playurl | **16** | avid,cid,ep_id,**fourk=1** | :1208 |
| 直播 | xlive/web-room/v2/index/getRoomPlayInfo | —（逐 qn 请求） | codec=0,1;format=0,2;protocol=0,1;platform=web | :2646-2655 |

→ **番剧用 12240（=4048+8192）而非 stanzhai 的 143312（=131072+12240）**，且端点是 **v2**。这是画质文档 §4"131072 位语义待确认"的新证据：**131072 位不是必需的**（yt-dlp 不带它也能取番剧流，测试用例含 1080P 级内容；能否拿 4K/HDR 静态无法证实，标待确认）。我方实测 143312 在旧版 pgc 端点工作正常（画质文档 §5），两条路线并存不矛盾。

### 主题 7：番剧 / 课程（pgc/pugv 深读）

- **信封归一化（:1007-1020）**：play_info 至少三种结构——① `result.video_info`+外层 code；② `raw.data.video_info`+外层 code；③ `data.result.video_info`+内层 code。代码逐层剥 raw/data/result 归一。**比我方已知的"result 信封"多出 raw/data 嵌套变体**（playurlSSRData 内嵌形态尤其如此），bilidd 的 pgc 解析层应照此做防御性剥壳。
- **区域限制**双通道：页面文案"您所在的地区无法观看本片"（:991-992）+ API `plugins[name=AreaLimitPanel].config.is_block`（:1022-1023）→ GeoRestrictedError。**补充我方区域处理：除文案外还有结构化 plugin 字段可判。**
- **VIP/试看**：code=**-10403** → premium（:1024）；页面文案"正在观看预览，大会员免费看全片"（:993）/"成为大会员抢先看"/"开通大会员观看"（:1032）；**试看判定 `play_check.play_detail ∈ {PLAY_PREVIEW, preview}` 或 `play_video_type`**（:1035-1038）→ 仅警告仍下载预览（:1039-1041）。充电专属另有 accept_description 含"试看"判定（:842）。
- **DRM：全文件无 is_drm 检查**（grep drm/widevine/clearkey/license 零业务命中）。与 stanzhai 的 DRM 守卫（playurl.rs:440-451）和我方设计（画质文档 §6.4）**不同**：yt-dlp 不设防。**bilidd 保留 DRM 守卫（合规决策），不因 yt-dlp 缺失而放松**；同时记录"yt-dlp 无守卫"这一事实供 lead 知悉差异。
- **md→season**：刮 md 页 `__INITIAL_STATE__.mediaInfo.season_id`（:1130-1132），**不走 stanzhai 的 /pgc/review/user API**——两条路线并存，页面路线少一次 API 但依赖前端结构。
- **ep 元数据**：/pgc/view/web/season?ep_id（:1043-1045）→ result；集号/标题从 episodes+section 遍历匹配（:1047-1050）；季号从 seasons 数组定位（:1053-1057）；series 信息取 series.series_title/series_id（:1065-1066）。与我方画质文档 §5 解析链一致。
- **课程守卫**：ep_status=-1 未上线（:1201-1202）；playable=false → "需购买"（:1203-1204）；季列表只取 episode_can_view（:1310）。信封是 **data**（:1209、:1240），与番剧 result 不同——再次印证"按通道分信封"。
- 番剧取流 Referer=ep 页 URL（:996），投稿 CDN 下载 Referer=视频页 URL（:819）——**支持 M0 A6a/文档调研 §3.6 的 Referer 防盗链**。

### 主题 8：Hi-Res（flac 30251）/ 杜比（30250）

- **结构与我方实测完全一致**：`dash.flac.audio` 是**单对象**（:77-79，traverse_obj 取 dict 后 append），`dash.dolby.audio` 是**数组**（:76，与常规 audio 合并遍历）。
- **不校验 id**：无 30251/30250 常量，信任节点内容；flac 的优先权由通用 acodec 排序（flac 第一，_utils.py:5335）+ 高 bandwidth 自然保证。
- **空节点安全**：traverse_obj 对 null/空数组自然跳过 → "dolby 节点存在但 audio[] 为空"（我方实测常见，画质文档 §2）不会产出空流也不会崩。**支持我方"不能见节点就选"的要求，且给出了更简实现：无需显式判空，遍历语义自带。**
- 杜比视界视频：id=126 → dynamic_range='DV'（:98），通用 hdr 排序 dv 第一；提取器不做 dvh1/dvcC 特殊处理（remux 交给 yt-dlp 通用 ffmpeg 层；我方 stanzhai 借鉴的 `-strict unofficial` 保 DV box 仍需要，yt-dlp 此处无额外信息）。
- **补充**：我方"强制 id=30251"比 yt-dlp 更严格；yt-dlp 路线（信任节点+排序）更简，但要求排序表正确。bilidd 可二选一，建议保留 id 校验（防服务端节点语义变化）+ 排序兜底。

### 主题 9：风控处理

| 信号 | yt-dlp 处理 | 行号 |
| --- | --- | --- |
| 页面 `window._riskdata_.v_voucher` | → "You have exceeded the rate limit. Try again later"（expected） | :737-738 |
| playurl code -401/-352 | → expected error "please wait and try later"，**无自动重试** | :231-245 |
| space search HTTP 412 | → "Request is blocked by server (412)"（expected） | :1404-1408 |
| space search code -401 | → "blocked by server (401)" | :1410-1412 |
| space search code -352 | → "rejected by server (352)" | :1413-1414 |
| 页面 trueCode -403 | → raise_login_required（当权限问题，不当风控） | :754-755 |
| 收藏夹/播放列表 code -403 | → "private, login as owner" | :1646-1647,:1789-1790 |
| 页面 trueCode -404 | → "deleted or geo-restricted, try VPN/proxy" | :756-759 |
| **API 响应 data.v_voucher / x-bili-gaia-vvoucher 头** | **不检查**（grep 零命中） | — |
| gaia register/validate、ExClimbWuzhi、GeeTest | **无** | — |

- **比我方 D7 四信号弱**：yt-dlp 只看页面 _riskdata_ 与业务码，不看 API 侧 code=0+v_voucher 伪装成功形态（M0 §1 已为此新增 voucher_from_data 检测）。**我方 D7 保持四信号，yt-dlp 不构成反例。**
- **dm_img 四件套（_dm_params，:184-211）——防御性恒带**：
  - dm_img_list='[]'、dm_img_inter.ds=[]（行为事件留空，注释明言"should allow playing the video without any mousemove/click"，:196-198）；
  - dm_img_str/dm_cover_img_str = 随机 printable 字符（16-64 / 32-128 个）base64 **去尾 2 字符**（:201-204）；
  - dm_img_inter = 紧凑 JSON（separators=(',',':')，:205-210），wh/of 由加权随机屏幕分辨率（1920×1080 权重 18 等 7 档，:171-181）+ 随机滚动偏移线性变换生成（:185-193）；
  - 注释给出指纹 JS 来源（s1.hdslb.com/bfs/seed/jinkela/short/user-fingerprint/bili-user-fingerprint.min.js，:195）。
  - **playurl 恒带**（:218），**space search 恒带 + web_location=333.1387 + order_avoided=true**（:1384-1392）。
  - 对照 M0：匿名 playurl 无 dm_img 也 code=0（M0 #20 部分回答）→ **dm_img 非硬校验，但 yt-dlp 选择恒带防收紧**。与我方 D4"移出主链路、标记备用件"相比，yt-dlp 的实践是"低成本恒带"。**建议 bilidd 把 dm_img 空壳四件套升级为 playurl 默认携带**（随机有熵，恰好避开 stanzhai"全体同一台 RTX4060"的无熵坑——yt-dlp 每次随机分辨率/随机串，是更好的指纹熵范式）。
- 空间搜索是 yt-dlp 唯一承认的强风控面（412/-401/-352 三码特判），与 M0 §3.1"空间搜索等已知强风控接口不在本轮范围"一致。

### 主题 10：其余内容类型的协议细节（搜索/列表/音频/动态/直播）

- **搜索**（:1919-1940）：旧端点 search/type 不签名，但**必须 buvid3 cookie**（本地合成兜底）；参数 keyword/page/search_type=video/highlight=1/__refresh__=true 等；结果取 data.result[].arcurl。
- **收藏夹**（:1640-1663）：resource/list 只取元数据（pn=1&ps=20），**条目用 resource/ids 一次拿全量 bvid**——无分页、无翻页风控暴露，值得 bilidd 直接借鉴。
- **播放列表**（:1764-1773）：medialist/resource/list 用 **oid=上一页末条 id 游标** + has_more 翻页（非 pn 页码），ps=20；type/biz_id 从页面 SSR 取（:1795-1805）。
- **稍后再看**（:1678-1685）：toview/web，-101→需登录；列表 id 用 DedeUserID cookie。
- **音频 au**（:1978-2019）：music-service-c/web/url?sid → **只取 cdns[0]**（无 backup 轮询）；song/info 取元数据；lyric URL 当 lrc 字幕。am 歌单：song/of-menu（ps=100 一次百首）+ menu/info。
- **动态**（:2099-2110）：detail?id → jump_url 委托对应提取器；无视频则 expected error。
- **直播**（:2638-2670）：live_status=0→"not live"；逐 qn 请求（7 次）；codec 0,1（AVC/HEVC）format 0,2（FLV/HLS）protocol 0,1；URL 三段拼接 host+base_url+extra（extra 是鉴权 query）——**与 VOD 的 baseUrl 完整 URL 形态不同，bilidd 若做直播需单独建模**。
- **评论**（:288-310）：x/v2/reply 逐页 pn，sort=2（热度），递归楼中楼；type=1 视频。国际版评论 type=1 UGC/3 番剧（:2476）。
- **弹幕**：comment.bilibili.com/{cid}.xml 当字幕轨（:257-260）——**仍是 XML 老接口**，未用 stanzhai 的 protobuf seg.so 新接口；bilidd 做弹幕应走 seg.so（stanzhai 路线），yt-dlp 此处是保守旧路线。

---

## ③ 交叉验证专节（逐条对照 M0 结论）

裁定口径：**支持**=代码证据与 M0 结论同向；**矛盾**=代码证据与 M0 结论冲突；**补充**=提供新细节/新路线；**无信息**=代码未涉及，M0 结论保持唯一证据地位。

| # | M0 结论（出处） | yt-dlp 代码证据 | 裁定 |
| --- | --- | --- | --- |
| 1 | WBI 当前不强制（匿名+登录，不签/签错均 code=0；M0 §3.1、A4a、B2） | wbi/v2 三处**裸调**（:264,:280,:354）；登录态优先用页内 __playinfo__ 完全绕过 playurl API（:829-834）；但 playurl/space/detail 仍签名（:230,:1398,:748） | **支持**（v2 裸调是"不强制"的又一佐证）+ **补充**（yt-dlp 对 playurl 仍防御性签名，与我方 D2"默认签防收紧"同策） |
| 2 | 密钥长期稳定，"每日更替"未证实（M0 §3.2） | 30s 缓存 + 注释"exact expire timeout is unclear"（:52）；nav fail-open 不查 code（:138-143）；无每日轮换假设 | **支持**（作者亦不知 TTL，保守短缓存≠每日更替；fail-open 与 D3 一致） |
| 3 | CDN URL 120min（deadline=签发+7200s；M0 §3.3、A8） | 全文件无 deadline/URL 年龄/过期重取逻辑；extract_formats 原样透传 URL | **无信息**（D1 的 90min 阈值仍以 M0 实测为据） |
| 4 | 镜像改写可用（换 host 保留 path+query→206；M0 §3.4、A7） | 无镜像改写；**连 backupUrl 都不提取**（只取 baseUrl/base_url/url，:81,:91,:103；grep backup_url 零命中） | **无信息**+**补充**（yt-dlp 单 URL 路线，比 stanzhai 更简；D9 镜像子系统无 yt-dlp 背书，依据仍是 M0+stanzhai） |
| 5 | 登录态被调度到 PCDN/mcdn（M0 B2） | grep mcdn/pcdn 零命中，无黑名单 | **无信息**（D9 PCDN 过滤仍必须实现，依据是我方实测） |
| 6 | fnval 4048（投稿）/143312（番剧）（画质文档 §4；M0 #10/#11 待确认） | 投稿 **4048**（:217）✓；番剧 **v2 端点 + 12240**（:1003-1004），课程 16+fourk=1（:1208） | **支持**（4048/16）+ **补充**（12240=4048+8192 在 v2 端点可用 → **131072 位非必需**；143312 与 12240 是不同端点版本的两条路线，不矛盾；12240 能否拿 4K/HDR 静态无法证实，**待确认**） |
| 7 | qn 表 + DASH 下 qn 无效（画质文档 §1） | 无 VOD qn 硬编码表，画质名从 support_formats.new_description/display_desc 取（:71-74）；125→HDR10、126→DV（:98）与表一致；DASH 不传 qn，仅 legacy durl 逐 qn 补流（:849-853）；直播 qn 表独立（:2607-2615） | **支持**+**补充**（"声明表≠实际流"的差集警告 :59-68 与我方洞察相同；直播 qn 表是新知识） |
| 8 | Hi-Res 结构：dash.flac.audio 单对象 / dash.dolby.audio[] 数组（画质文档 §2，实测） | :76-79 完全一致；空节点 traverse 自然跳过；无 id 常量 | **支持**（结构逐字吻合）+**补充**（可不硬编码 30251，靠 acodec 排序 flac 第一，_utils.py:5335） |
| 9 | 登录 Set-Cookie 6 键（M0 B1） | 无登录实现；只消费 SESSDATA/DedeUserID/buvid3 三键（:57,:1679,:1920） | **无信息**+**补充**（只读下载实际只需 SESSDATA；六键中其余键服务于写操作/特定功能，印证"凭证面取决于接口面"） |
| 10 | WBI 编码 %20 决策（M0:17，V1-V5 钉死） | 签名与发送均 urlencode 默认 quote_plus → **空格 +**（:165；_utils.py:2620-2623）；过滤 !'()*（:162）、排序（:163）、MD5 补零 hex（:166）、wts 整秒（:160）、mixin 表一致（:146-151） | **部分推翻强断言，不推翻决策**：%20 与 + 两种在野语义均被接受（M0 实测 %20 ✓；yt-dlp 海量部署用 +，代码级证据）；过滤 !'()* 后两者唯一差异是空格，playurl 无空格参数 → 字节相同。**保留 %20 默认，文档改记"并存均有效"** |
| 11 | 最小头集/最小指纹面（M0 §3.5、D4） | 无 buvid_fp/ticket/ExClimbWuzhi/buvid4；但 playurl **恒带 dm_img 四件套**（:218,:184-211），space 带 web_location（:1389）；API 头 Referer+Origin（:730-733），CDN 头 Referer（:819） | **支持**（主链路无需设备凭证链）+**补充**（"非必需≠不带"：dm_img 空壳低成本恒带是防收紧实践；建议 D4 把 dm_img 升级为 playurl 默认携带，随机有熵） |
| 12 | D7 熔断四信号（HTTP/根 code/data.v_voucher/gaia 头；M0 §5） | 只查页面 _riskdata_（:737）与业务码；**API 侧 v_voucher/gaia 头不查** | **补充**（yt-dlp 弱于我方 D7；我方四信号保持，M0 的 voucher_from_data 检测是差异化优势） |
| 13 | DRM 守卫（画质文档 §6.4，stanzhai 同款） | **无 is_drm 检查**（grep 零命中） | **差异**（非矛盾：yt-dlp 不设防；bilidd 合规决策保留守卫） |
| 14 | try_look=1 匿名拉高画质（文档调研 §3.2，待实测） | 匿名/无内嵌时 try_look=1（:833,:359），登录移除（:221-222） | **补充**（与文档语义一致的在野实践；M0 匿名烟测可加 try_look=1 对照） |
| 15 | D6 刷新四步（M0 B3 实测通过） | 无任何刷新代码 | **无信息**（五方均未实现，D6 仍是 bilidd 独有能力；B3a 失效时序待延时复测的结论不受影响） |

**交叉验证总结**：M0 的 15 项关键结论中，**0 项被推翻**（第 10 项仅推翻"%20 唯一正确"的强断言，决策本身保留），6 项获代码级支持，7 项获补充细节，4 项 yt-dlp 无信息（CDN 时效/镜像/PCDN/登录刷新——恰是我方实测的独有价值区）。**yt-dlp 与 M0 在"WBI 不强制但防御性签名、密钥短缓存 fail-open、fnval 4048、flac/dolby 结构、DASH 不传 qn、最小凭证面"上高度同向**；分歧点（编码 + vs %20、AV1 优先 vs HEVC 优先、无 DRM 守卫、无 backupUrl）均属实现选择而非事实冲突。

---

## ④ 对 bilidd 最值得借鉴的 5 点

1. **SSR 优先 + API 兜底的双通道取流**（:829-834、:998-1005）。登录态优先用页面 `__playinfo__`/`playurlSSRData`（零 playurl API 暴露、内嵌流天然全量），失败再走签名 API。bilidd 主链路保持 API（可服务器化、不依赖前端结构），但可把 SSR 作为**风控降级通道**（API 被 -352/412 时的备用取流路径）——这是 fucknamename 路线与 API 路线的工程化合流，yt-dlp 已验证其可行性。
2. **WBI 治理三件套的精确实现范本**（:52-53、:134-167）：进程级共享缓存 + 30s 保守 TTL + nav fail-open（不查 code 直取 wbi_img）+ 签名四步（wts 整秒/过滤 !'()* /key 排序/MD5 补零 hex）。与我方 D3 完全同构，可直接钉死实现细节；编码保留 %20 默认并把"+ 亦被接受"写入模块文档（主题 3 的精确差异分析：过滤后唯一差异是空格，playurl 参数无空格）。
3. **flac/dolby 独立节点提取 + 排序表委托**（:76-79；_utils.py:5321-5337）。结构与我方实测逐字吻合；借鉴"信任节点 + traverse 自然跳空 + 不硬编码 id"的简洁实现，同时把**编码/音质偏好做成可配置有序表**（yt-dlp 默认 AV1>HEVC>AVC、flac>aac、dv>hdr10>sdr）——比我方草案的硬编码回退链更灵活，且 AV1 优先可作为"省带宽"用户选项。保留 id=30251 校验作防御（比 yt-dlp 严格，防节点语义变化）。
4. **两个高效列表协议模式**：收藏夹 `x/v3/fav/resource/ids` **一次全量**（:1649-1651，免翻页风控）+ medialist `oid 游标 + has_more`（:1764-1773，免页码漂移）。bilidd 的收藏夹/播放列表功能（M2+）直接照此实现；另收 `meta.attribute==156` 隐藏合集识别（:1429-1433）与 pgc 三变体信封剥壳（:1007-1020）两个防御性细节。
5. **dm_img 空壳行为指纹（随机有熵版）**（:171-211）：加权随机屏幕分辨率 + 随机 printable base64 去尾 + 紧凑 JSON + ds/dm_img_list 留空。M0 证明非必需、yt-dlp 证明恒带无害且防收紧——**建议 D4 把 dm_img 四件套从"强风控备用件"升级为"playurl 默认携带"**，成本极低；其"每次随机"恰好规避 stanzhai 全体用户同一台 RTX4060 的无熵聚类风险，是比 stanzhai 更好的指纹熵范式。

**附带提醒（不列入借鉴）**：yt-dlp 无 DRM 守卫、无 API 侧 v_voucher 检查、无 backupUrl/PCDN 处理、无登录刷新——这四项我方设计（D6/D7/D9/DRM 守卫）均更完整，**保持我方设计，不因 yt-dlp 缺失而放松**。

---

## 附：待确认清单（静态无法证实）

1. fnval=12240 在 pgc v2 端点能否取 4K/HDR（yt-dlp 测试用例未断言高画质；我方 143312 旧端点已实测可取）。
2. BiliBiliPlayerIE 转 bilibili.tv/video/av{aid} 委托 BiliBiliIE 的实际效果（:2070-2072；BiliBiliIE._VALID_URL 不匹配 .tv 域，静态疑为遗留 quirk）。
3. buvid3 本地合成形态（小写 uuid+infoc）是否被服务端校验形态（搜索可用是间接证据）。
4. + 编码语义的服务端接受度属代码级推断（yt-dlp 部署量背书），未在我方 probe 实测对照；如需钉死可在 M1 加一组"+ 语义签名"对照实验（成本 1 次请求）。
5. 直播 getRoomPlayInfo 的 extra 鉴权串时效/PCDN 行为（VOD 结论不可外推）。

*本报告全部结论来自 yt-dlp 2026.11.23 快照的静态精读（bilibili.py 全 2670 行逐行读过）+ 我方 M0/画质/文档调研/综合对比四份文档交叉；未运行 yt-dlp、未发任何 B 站请求。*
