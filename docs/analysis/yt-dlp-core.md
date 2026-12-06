# yt-dlp 通用下载引擎架构精读（供 bilidd 借鉴）

> 阅读对象：`D:\Projects\BiliDDown\references\yt-dlp\yt_dlp\`（yt-dlp **2026.11.23**，RELEASE_GIT_HEAD `696c0673e9e06bf50514a11e6796644771ce330e`，见 `yt_dlp/version.py:3-5`）
> 方法：纯静态只读（read/grep/glob），**未运行 yt-dlp、未联网、未改 yt-dlp**。行号以本仓库当前快照为准，升级后可能漂移。
> 精读文件：`downloader/http.py`、`downloader/fragment.py`、`downloader/dash.py`、`downloader/common.py`、`YoutubeDL.py`（格式选择相关段）、`cookies.py`、`postprocessor/ffmpeg.py`。
> 旁证文件：`downloader/__init__.py`、`downloader/hls.py`、`downloader/external.py`、`postprocessor/common.py`、`postprocessor/embedthumbnail.py`、`utils/_utils.py`、`utils/progress.py`、`networking/*`、`options.py`、`__init__.py`。
> 范围声明：未穷读全部 extractor（B站协议面由 task-9 负责）；live/rtmp/ws 等非常规下载器只按需扫过。

---

## 一、概览

### 1.1 分层与调用链

```
CLI / 库调用
 └─ YoutubeDL.process_video_result()          # 格式清洗 → 排序 → 选择（YoutubeDL.py:2833）
     └─ YoutubeDL.process_info()               # 下载调度 + 合并 + 后处理链（YoutubeDL.py:3332）
         ├─ get_suitable_downloader()          # 协议映射到下载器类（downloader/__init__.py:4-20）
         ├─ YoutubeDL.dl()                     # 组装 FileDownloader，挂进度钩子（YoutubeDL.py:3284-3319）
         │   └─ FileDownloader.download() → real_download()   （common.py:430-486）
         └─ YoutubeDL.post_process()            # PostProcessor 链（YoutubeDL.py:3844-3851）
```

下载器族（`downloader/__init__.py:40-58`）：

| 下载器 | 职责 | 位置 |
| --- | --- | --- |
| `HttpFD` | 单 URL Range 下载、分块、续传 | `downloader/http.py:23` |
| `FragmentFD` | 分片下载模板（.ytdl 断点、并发、重试、解密） | `downloader/fragment.py:26` |
| `DashSegmentsFD` | DASH 分片（fragments 列表/generator） | `downloader/dash.py:9` |
| `HlsFD` | HLS 分片（m3u8、byte-range、AES-128） | `downloader/hls.py:22` |
| `ExternalFD`/各外部下载器 | ffmpeg/aria2c/curl 等外部程序接管 | `downloader/external.py:36`；`downloader/__init__.py:84-123` |

### 1.2 一句话架构结论

yt-dlp 的下载引擎是 **"同步模板方法 + 文件名即状态 + 统一重试原语"**：

1. **没有任务库/数据库**：续传状态完全编码在文件名与文件大小里（`.part`、`-FragN`、`.ytdl`、`.temp.`）。
2. **没有全局错误中间层**：每个下载器自己 try/except，所有"可重试错误"统一收敛为 `RetryManager` + 可插拔 sleep 函数。
3. **格式选择是一套独立小 DSL**：tokenizer → 选择器 AST（`/` 取先、`+` 合并、`[]` 过滤）→ 字段排序比较器。
4. **后处理是可组合 PP 链**：源文件删除由 PP 返回值驱动；ffmpeg 只作为命令组装与子进程驱动层。
5. **不支持运行中暂停/恢复**：唯一中断是 Ctrl+C，重跑靠 `.part`/`.ytdl` 续传。

### 1.3 下载相关关键参数（`options.py:1012-1083`）

| 参数 | 默认 | 作用 |
| --- | --- | --- |
| `-N/--concurrent-fragments` | 1 | 同一格式内并行分片数 |
| `-r/--limit-rate` | 无 | 全局下载限速（字节/秒） |
| `--throttled-rate` | 无 | 低于该速度判定被限速，触发重新提取 |
| `-R/--retries` | 10 | 下载级重试（可 `inf`） |
| `--fragment-retries` | 10 | 每分片重试 |
| `--file-access-retries` | 3 | 文件读写错误重试 |
| `--retry-sleep` | 0 | `[http\|fragment\|file_access\|extractor:]` + `linear=...`/`exp=...` |
| `--buffer-size` | 1024 | 初始块大小（可自动调整） |
| `--http-chunk-size` | 关闭 | 分块重连请求（规避单连接限速） |
| `--skip-unavailable-fragments` | 开 | 缺分片时跳过而非中止 |
| `--keep-fragments` | 关 | 保留分片临时文件 |

---

## 二、六大主题

## 2.1 HTTP 下载引擎（`downloader/http.py`）

### 2.1.1 上下文与临时文件

- 用一个动态属性 dict 装本次下载状态：`filename/tmpfilename/stream/resume_len/open_mode/block_size/data_len/content_len/chunk_size`（`http.py:32-54`）。
- 工作文件 = `temp_name(filename)` = `filename + '.part'`（`common.py:217-222`）；`--no-part` 或输出到 stdout 时不建临时文件。
- 启动时若 `.part` 存在：`resume_len = os.path.getsize(tmpfilename)`（`http.py:59-64`）。
- 打开模式：有续传长度 → `'ab'`（追加），否则 `'wb'`（清空）（`http.py:86, 107, 146, 182`）。
- 目标文件**懒打开**：直到读到第一块数据才 `sanitize_open`（`http.py:261-271`），避免零字节文件干扰"是否已完成"判断。

### 2.1.2 Range 请求构造

- 先解析调用方显式给的 Range（`http.py:56-57`；`utils/_utils.py:4850-4857` 的 `parse_http_range`，同时用于解析 Content-Range）。
- `range_start`：有续传 → `resume_len + req_start`；否则 `req_start`；有 chunk_size → 0；都不满足 → None（`http.py:79-93`）。
- 分块模式 `range_end = range_start + chunk_size - 1`，并与显式 req_end 取 min（`http.py:95-101`）。
- 冲突检测：`range_start > range_end` → 清空续传、改 `wb`、抛 `RetryDownload`（`http.py:105-108`）。
- 越界钳制：`range_end >= content_len` → `content_len - 1`（`http.py:110-111`）。
- 发请求时加 `Range: bytes=<start>-<end>`（`http.py:113-116`）。
- **`Accept-Encoding: identity`**（`http.py:43`）：媒体下载禁用压缩，否则 Content-Length/Content-Range 与实际落盘字节不一致。

### 2.1.3 Content-Range 校验（续传正确性的核心）

- 只要发了 Range，就必须检查响应 `Content-Range` 的起点是否等于请求起点；分块模式还要求终点/总长匹配（`http.py:120-139`）。
- 不匹配或缺失 → 判定服务端不支持续传 → `report_unable_to_resume()` + 清空本地文件 + `wb` 整文件重下（`http.py:140-147`）。注释里点名了历史 issue #6057（服务端无视 Range 直接回整文件）。
- **416 特例**（`http.py:148-184`）：请求范围不可满足时，去掉 Range 重连拿 `Content-Length`；若本地大小与远端相差 **小于 100 字节**，判定"已完整下载"→ rename 成目标文件 + 发 finished 进度（`http.py:160-178`）。注释解释了 YouTube 偶尔多/少几字节的历史（issue #175）；否则清空重下（`http.py:179-184`）。
- 416 重连若仍失败且状态码 <500 → 直接抛（`http.py:156-158`）。

### 2.1.4 Content-Length 处理

- 首次连接记 `data_len = content_len = Content-Length`（`http.py:147`）。
- 响应带 `Content-Encoding` 时**丢弃 Content-Length**（会自动解压，长度不可信，`http.py:203-206`，对应 PR 6176）。
- 本地已有续传字节时，总量 = Content-Length + resume_len（`http.py:216-217`），再做 `min/max-filesize` 提前拒绝（`http.py:218-227`）。
- 结束时实际写入字节不等于声明总量 → 抛 `ContentTooShortError` 并进入重试（`http.py:339-341`）。

### 2.1.5 读写循环、限速、进度

- 循环：`read(block_size)`（`http.py:251`）→ 空块结束（`http.py:258-259`）→ 必要时打开文件 → `write`（`http.py:273-278`）。
- 读过程中的 `TransportError`（含 `IncompleteRead`，见 `networking/exceptions.py:76-87`）→ `retry()`：先 `close_stream()`（会 flush 已缓冲数据），再**按磁盘实际大小**重设 `resume_len` 抛 `RetryDownload`（`http.py:237-246, 194-198`）。
- 每块后限速 `slow_down()`（`http.py:280-281`），并按实测速率动态调整块大小（`http.py:287-289`，`--no-resize-buffer` 可关）。
- 进度钩子字段：`status/downloaded_bytes/total_bytes/tmpfilename/filename/eta/speed/elapsed/ctx_id`（`http.py:300-310`）。
- **节流检测**：speed 连续 3 秒低于 `--throttled-rate` → 关闭文件、抛 `ThrottledDownload`（`http.py:315-325`；异常定义 `utils/_utils.py:1129-1134`，它是 `ReExtractInfo` 子类）。
- **分块模式**（`--http-chunk-size`）：每块一个请求，块大小取 `chunk_size*0.95~1.0` 随机（`http.py:77-78`），下完未到总长 → `NextFragment`（`http.py:332-334`），外层重连下一块；官方用途是"绕过服务端限速"（`options.py:1079-1083`）。

### 2.1.6 错误分类与重试

外层重试循环：`for retry in RetryManager(retries): establish_connection(); download()`（`http.py:360-376`）。

| 错误 | 行为 | 行号 |
| --- | --- | --- |
| HTTP 4xx（非 416） | **直接抛，不重试**（403/404/429 都一样） | `http.py:185-188` |
| HTTP 5xx | `RetryDownload`（受 `-R` 限制） | `http.py:188` |
| HTTP 416 | 特殊"已完成/重下"判定 | `http.py:148-184` |
| 连接/传输错误、IncompleteRead | 重试，resume_len 取实际磁盘大小 | `http.py:191-192, 237-246` |
| 证书校验失败 | 立即抛（不重试） | `http.py:189-190` |
| 内容不足（ContentTooShort） | 重试 | `http.py:339-341` |
| 正常结束但没读到数据 | 报错返回 False | `http.py:327-330` |
| 分块完成（NextFragment） | 不计重试次数（`retry.attempt -= 1`） | `http.py:367-370` |
| 成功（SucceedDownload） | 返回 True | `http.py:371-372` |

> **矛盾点**：HttpFD 对 4xx 一律不重试，但 FragmentFD 把所有 `HTTPError`（含 403/404）按分片重试（见 2.2.5）——同一个 403 在两种下载器下语义完全不同，是 3.1 要避的坑。

### 2.1.7 完成收尾

关闭流（若未关）→ `try_rename(tmp, final)`（内部是 `os.replace`，见 `common.py:264-268`）→ 按 `--updatetime` 设置 mtime（`http.py:336-347`）→ 发 finished 进度（`http.py:349-358`）。

---

## 2.2 分片下载（`downloader/fragment.py` + `downloader/dash.py`）

### 2.2.1 FragmentFD 模板方法

生命周期：`_prepare_frag_download()` → `_start_frag_download()` → `download_and_append_fragments()` → `_finish_frag_download()`（`fragment.py:157-319, 431-526`）。子类只需提供 `fragments` 列表与 `real_download` 调度。

### 2.2.2 `.ytdl` 状态文件

- 定义在类 docstring（`fragment.py:41-60`）：JSON，`{"downloader": {"current_fragment": {"index": N}, "fragment_count": M, "extra_state": ...}}`；作者自己标注 "experimental, format may change"（`fragment.py:59`）。
- 只在非 live、非 stdout、未 `--no-ytdl-file` 时启用（`fragment.py:79-80`）；`--test` 模式禁用（`YoutubeDL.py:3300`）。
- 写：每追加一个分片后重写整个文件（`fragment.py:95-109, 151-152`）。
- 读：JSON 解析失败 → 标 `ytdl_corrupt`（`fragment.py:82-93`）。
- 完成时删除 `.ytdl`（`fragment.py:287-288`）。

### 2.2.3 断点恢复与一致性校验

恢复逻辑（`fragment.py:178-213`）：

1. `.part` 大小 > 0 → `open_mode='ab'`（`fragment.py:178-181`）；
2. 若 `.ytdl` 存在且允许续传 → 读 `fragment_index`；
3. **交叉校验**：`fragment_index > 0 但 `.part` 为 0` → 判 "Inconsistent state" → 索引与续传长度一起清零、重写 `.ytdl` 从头开始（`fragment.py:195-205`）；
4. 不允许续传时，`fragment_index = resume_len = 0` 并重写 `.ytdl`（`fragment.py:207-213`）；
5. 最后以 `ab`/`wb` 打开 `.part`，记 `complete_frags_downloaded_bytes = resume_len`（`fragment.py:215-223`）。

> 已知局限：`.ytdl` 只记录"当前分片索引"，隐含假设"已完成分片是连续前缀"，没有逐片校验和；若目标文件被外部截断而长度碰巧>0，可能错位（代码只能靠大小==0 这一极端情形发现）。

### 2.2.4 片段文件与追加

- 每个片段的临时文件：`'%s-Frag%d' % (tmpfilename, fragment_index)`（`fragment.py:112`）。
- 片段自身也支持续传：`frag_resume_len = filesize_or_none(temp_name(fragment_filename))`（`fragment.py:119-122`）。
- 追加：`dest_stream.write(frag_content)` → **flush**（每个分片一次提交点）→ 重写 `.ytdl` → 删除片段临时文件（`fragment.py:146-155`）。
- 目标文件以 `ab` 打开，因此恢复粒度 = 已 flush 的分片；崩溃最多丢当前正在下载的片段。

### 2.2.5 重试、跳过、致命判定

- 每片段独立 `RetryManager(fragment_retries)`：`HTTPError`/`IncompleteRead` 重试；`DownloadError` 有自身重试设置，仅 fatal 时抛出（`fragment.py:459-471`）。
- `is_fatal` 默认 False；`--no-skip-unavailable-fragments` 时全部致命（`fragment.py:436-437`）。
- "**第一个分片永不跳过**"：`fatal = is_fatal(fragment.get('index') or frag_index-1)`（`fragment.py:450-451`）；DASH 传 `is_fatal=lambda idx: idx==0`（`dash.py:68`）。
- 跳过时只报 warning（`fragment.py:472-481`）→ 默认允许产出"缺片"文件，追求"能看"优先于"完整"。

### 2.2.6 并发

- `-N/--concurrent-fragments` 默认 1（`options.py:1014-1016`）。
- 单格式内并发（`fragment.py:485-507`）：`ThreadPoolExecutor(max_workers)` + `pool.map`（**保序**）；每个线程 `ctx.copy()`（浅拷贝）下载自己的片段文件，主线程按返回顺序 `_read_fragment` → 解密 → `_append_fragment`。因此磁盘上的目标文件始终是连续前缀。
- 多格式/多 manifest 并行（`fragment.py:367-429`）：`download_and_append_fragments_multiple` 为每个 (ctx, fragments) 建一个线程池，worker 数按格式数均分（`math.ceil(max_workers / max_progress)`，`fragment.py:413`）；`interrupt_trigger` 共享列表用于 Ctrl+C 联动中止（`fragment.py:405-429, 439-441`）。
- 中断处理：KeyboardInterrupt 时先报"等待线程退出"，`shutdown(wait=False)` 再抛（`fragment.py:502-507`）；live 场景特殊处理（`fragment.py:516-519`）。

### 2.2.7 进度报告

- 使用 `ProgressCalculator`（`utils/progress.py:8-94`）：3 秒滑动窗口测速 + 指数平滑（speed 0.7、eta 0.9）；ETA 有 1 秒 grace period。
- 总大小估算 = `(已完成字节 + 当前分片 total) / (fragment_index+1) * total_frags`（`fragment.py:259-266`）——分片大小未知/不一致时是估算值。
- 每片段 finished → `fragment_index += 1`、`progress.thread_reset()`（`fragment.py:270-274`）。
- 多格式时支持多行进度（`fragment.py:376-385`；`_prepare_multiline_status(max_progress)`）。

### 2.2.8 DASH 适配（`dash.py`）

- `real_download` 遍历 `requested_formats`（如 v+a 两个 manifest），为每格式建 ctx（`dash.py:28-50`）。
- fragments 可以是 generator（protocol 含 `http_dash_segments_generator`）；`--load-info-json` 场景下是 str 则抛 `ReExtractInfo` 要求重取（`dash.py:18-19, 31-34`）。
- 断点续传的"跳过前缀"在 `_get_fragments`：`frag_index` 从 1 累加，`frag_index <= ctx['fragment_index']` 直接 continue（`dash.py:78-82`）。
- URL 拼接：优先 `fragment['url']`，否则 `fragment_base_url + path`；支持 `extra_param_to_segment_url`（`dash.py:83-88`）。
- 外部下载器可接管 `dash_frag_urls`（`dash.py:46-64`）。
- 最终 `download_and_append_fragments_multiple(..., is_fatal=lambda idx: idx == 0)`（`dash.py:68`）。

### 2.2.9 HLS 旁证（`hls.py`）

- 分片支持 `EXT-X-BYTERANGE`（`hls.py:246-254, 286-292`），通过 FragmentFD 的 `byte_range` 转成 Range 头（`fragment.py:445-448`）。
- AES-128 解密在 append 前完成：key 按 URI 缓存，IV 缺省用 media sequence 构造（`fragment.py:341-365`；`hls.py:265-282`）。
- 另有 discontinuity 计数、广告片段标记、webvtt 特殊拼接（`hls.py:293-299, 313-369`），不属于本次借鉴重点。

---

## 2.3 通用下载基类（`downloader/common.py`）

### 2.3.1 参数面（`common.py:47-77`）

`verbose/quiet/ratelimit/throttledratelimit/retries/file_access_retries/buffersize/noresizebuffer/continuedl/noprogress/nopart/min_filesize/max_filesize/progress_delta/http_chunk_size/progress_template/retry_sleep_functions`。全部通过一个 `params` dict 注入，子类不重写构造。

### 2.3.2 download() 主流程（`common.py:430-482`）

1. `--no-overwrites` 或"continuedl 且目标已存在" → 直接报 "already downloaded" 并发 finished 钩子（`common.py:434-455`）。
   - 关键前提：**目标文件只在成功 rename 后才存在**，所以"目标存在"= 已完成；`.part` 存在只代表未完成。
2. 睡 `sleep_interval`/`max_sleep_interval`/`available_at`（`common.py:457-478`）。
3. `real_download()` → 结束多行状态。

### 2.3.3 临时文件、原子改名、文件访问重试

- 临时名三件套：`temp_name()`→`.part`（`common.py:217-222`）、`undo_temp_name()`（`common.py:224-227`）、`ytdl_filename()`→`.ytdl`（`common.py:229-230`）。
- `try_rename()` = `os.replace()`（`common.py:264-268`），POSIX/Windows 均为原子替换。
- `try_utime()` 按 Last-Modified 设文件时间（`common.py:270-287`）。
- **文件访问重试** `wrap_file_access`（`common.py:232-250`）：仅 `EACCES/EINVAL` 重试（`file_access_retries` 默认 3），其他 `OSError` 只报一次。`sanitize_open/try_remove/try_rename` 都套了这个装饰器（`common.py:252-268`）。
- `sanitize_open` 会尝试加锁打开，失败回退普通 open，并做文件名清洗（`utils/_utils.py:589-625`）；**Windows 上锁被禁用**（`utils/_utils.py:611-615`，注释引用 issue #3124）。

### 2.3.4 重试机制 RetryManager（`utils/_utils.py:5217-5270`）

- 用法：`for retry in RetryManager(max, error_cb): try: ... except E as e: retry.error = e`；`retry.error` 非空且次数未用完则进入下一轮。
- `_should_retry()`：`attempt <= retries`（`utils/_utils.py:5232-5233`）。
- `report_retry()`（`utils/_utils.py:5254-5270`）：计数、打印 `(count/retries)`、调用 `sleep_func(n=count-1)` 并 sleep。
- **sleep 函数按错误类型可插拔**：`retry_sleep_functions` 字典，键 `http/fragment/file_access/extractor`（`common.py:417, 238`；`options.py:1037-1049`），表达式 `linear=START[:END[:STEP]]` / `exp=START[:END[:BASE]]`（`__init__.py:287-307`）。
- **默认没有 sleep（即无退避）**：`--retry-sleep` 默认空；只有用户显式配置才有退避。

### 2.3.5 限速与块大小自适应

- `slow_down(start, now, byte_counter)`（`common.py:201-215`）：按"自开始以来的平均速率"超过 `ratelimit` 就 sleep 补足；**不是令牌桶**，粒度粗、突发流量不受控，但实现 3 行。
- `best_block_size(elapsed, bytes)`（`common.py:181-192`）：下一块取本次实测速率的 0.5x~2x，上限 4MB；初始 buffer 1024B（`http.py:53`）。
- 进度模板：`_report_progress_status` 支持自定义 `progress_template` 与多行（`common.py:318-340`）。

### 2.3.6 进度报告

- 统一钩子 `_hook_progress(status, info_dict)`（`common.py:488-500`），多个 hook 顺序调用；所有下载器共用同一套 status 字段。
- `report_progress`（`common.py:342-404`）：把字节/速度/ETA 格式化为字符串；`progress_delta` 控制最小刷新间隔（`common.py:373-377`）；完成时用总量/耗时算平均速度（`common.py:351-368`）。
- 百分比优先级：`total_bytes` → `total_bytes_estimate` → 0（`common.py:379-382`）。

### 2.3.7 暂停/取消

- **没有暂停语义**：没有任务状态机、没有可恢复的暂停点；唯一中断是 Ctrl+C（`KeyboardInterrupt`）。
- FragmentFD 有 `interrupt_trigger` 仅用于多格式下载联动中止（`fragment.py:405-429, 439-441`），不是"暂停"。
- 取消后重新运行靠 `.part`/`.ytdl` 续传。
- 结论：这一点与 bilidd 的 generation token 暂停/取消**不同层级**，不能直接借。

---

## 2.4 格式选择（`YoutubeDL.py` + `utils/_utils.py: FormatSorter`）

### 2.4.1 总流程

1. `_get_formats(info_dict)` 取格式列表（`YoutubeDL.py:2918`）。
2. 过滤/清洗：DRM、live、缺 url、字符串字段、补充 resolution/dynamic_range/aspect_ratio/filesize_approx、按 URL 计算 headers（`YoutubeDL.py:2925-2989`）。
3. `sort_formats()` → `FormatSorter.calculate_preference` 排序（`YoutubeDL.py:2991-2994, 2828-2831`）。
4. `format_id` 去重与清洗（避免与 ext 冲突）（`YoutubeDL.py:2996-3023`）。
5. 决定格式串：用户 `-f` 或 `_default_format_spec()`（`YoutubeDL.py:3079-3082`）。
6. `build_format_selector()` 解析 → `_select_formats()` 执行（`YoutubeDL.py:3084`）。
7. 下载选中的格式（可能多个）→ `requested_downloads`（`YoutubeDL.py:3099-3146`）。

### 2.4.2 默认格式串（`YoutubeDL.py:2315-2337`）

| 条件 | 格式串 |
| --- | --- |
| ffmpeg 可合并（默认） | `bestvideo*+bestaudio/best` |
| `allow_multiple_audio_streams` / `compat_opts: format-spec` | `bestvideo+bestaudio/best` |
| 输出到 stdout / live 且未 from-start / **ffmpeg 不可用** | `best/bestvideo+bestaudio` |

- ffmpeg 缺失时会把默认降级为 `best`，并比较 `b/bv+ba` 与 `bv*+ba/b` 结果是否不同来警告"可能拿不到最佳画质"（`YoutubeDL.py:2324-2330`）。

### 2.4.3 语法解析（`YoutubeDL.py:2339-2682`）

- 用 Python `tokenize` 分词 + `_remove_unused_ops` 合并操作符外字符（如把 `mp4-baseline` 合成一个 token）（`YoutubeDL.py:2355-2392`）。
- AST 节点（namedtuple）：`SINGLE`、`GROUP ( )`、`PICKFIRST /`、`MERGE +`；`[...]` 是过滤条件挂在节点上（`YoutubeDL.py:2346-2350, 2394-2449`）。
- `/` 语义：按顺序尝试，返回第一个非空分支结果（`YoutubeDL.py:2552-2560`）。
- `+` 语义：对两边结果做 **笛卡尔积** 并逐个 `_merge`（`YoutubeDL.py:2562-2567`）——因此 `bv*+ba` 会合并每个可能的视频与音频组合。
- 过滤器 `[height<=720]` 支持数值/字符串比较（`YoutubeDL.py:2201-2266`）。

### 2.4.4 `b/bv/ba/bv*/ba*` 语义（`YoutubeDL.py:2587-2637`）

| 写法 | 语义 | 依据 |
| --- | --- | --- |
| `b` / `best` | vcodec≠none 且 acodec≠none（完整格式） | `YoutubeDL.py:2605-2606` |
| `bv` / `bestvideo` | vcodec≠none 且 acodec==none（纯视频） | `YoutubeDL.py:2603-2604` |
| `ba` / `bestaudio` | acodec≠none 且 vcodec==none（纯音频） | `YoutubeDL.py:2603-2604` |
| `bv*` / `ba*` | 对应 codec≠none 即可（**不要求另一路 none**，可含合并流） | `YoutubeDL.py:2601-2602` |
| `b*` / `w*` | 任意可播放流（video 或 audio 任一非 none） | `YoutubeDL.py:2607` |
| `.N` 后缀 | 取排序后第 N 个（如 `bv*.2`） | `YoutubeDL.py:2589-2594, 2633-2637` |
| 其他 token | 按 ext 匹配；否则按 `format_id` 精确匹配 | `YoutubeDL.py:2610-2619` |

- 回退：`best` 在 extractor 只有单类流（`incomplete_formats`）时接受纯流；视频扩展在没有合流格式时接受纯视频（`YoutubeDL.py:2625-2632`）。
- 选择方向：排序后 `matches[::-1]`，即取排序最高的（`YoutubeDL.py:2633-2637`）。

### 2.4.5 合并决策（`MERGE` → `_merge`，`YoutubeDL.py:2451-2523`）

- 拼接两边的 `requested_formats`（若已是合并结果则展开）（`YoutubeDL.py:2454-2456`）。
- 按 `allow_multiple_*_streams` 去重（默认只保留一路视频+一路音频）（`YoutubeDL.py:2458-2469`）。
- 只有一路 → 直接返回该格式（`YoutubeDL.py:2471-2472`）。
- **输出扩展名由 `get_compatible_ext(vcodecs, acodecs, vexts, aexts, preferences)` 决定**（`YoutubeDL.py:2480-2486`；`utils/_utils.py:3100-3138`）：
  - 多路音频/视频 → `mkv`；
  - codec 集合 ⊆ mp4 兼容集或 webm 兼容集 → 对应容器；
  - 都不兼容 → `mkv`。
- 聚合字段：`requested_formats`、`format_id` 用 `+` 连接、`tbr` 求和、宽高/帧率/编码取唯一视频流、音频参数取唯一音频流（`YoutubeDL.py:2490-2522`）。
- 特殊联动：`merge_output_format` 未指定且输出是 webm 且要嵌缩略图 → 改成 mkv 并警告（`YoutubeDL.py:3490-3497`）。

### 2.4.6 排序字段（`utils/_utils.py:5318-5617`）

默认排序字段顺序（`utils/_utils.py:5321-5323`）：

`hidden, aud_or_vid, hasvid, ie_pref, lang, quality, res, fps, hdr:12, vcodec, channels, acodec, size, br, asr, proto, ext, hasaud, source, id`

| 字段 | 含义 |
| --- | --- |
| `hidden` / `aud_or_vid` | 强制低/高优先级的占位字段 |
| `hasvid` / `hasaud` / `ie_pref` / `source` | 布尔/偏好 |
| `quality` | extractor 自定义画质分（数值） |
| `res` | `min(height, width)`（越高越好） |
| `fps` / `hdr` / `channels` / `asr` | 数值，越高越好 |
| `vcodec` | 有序列：`av01 > vp9.2 > vp9 > h265/hevc > h264/avc > vp8 > mp4v/h263 > theora > ...`（`utils/_utils.py:5332-5333`） |
| `acodec` | 有序列：`flac > wav/aiff > opus > vorbis/ogg > aac > mp4a > mp3 > ac4 > eac3 > ac3 > dts > ...`（`utils/_utils.py:5334-5335`） |
| `hdr` | `dv > hdr12 > hdr10+ > hdr10 > hlg > sdr`（`utils/_utils.py:5336-5337`） |
| `proto` | `https > http > m3u8 > dash > rtmp` 等（`utils/_utils.py:5338-5339`） |
| `size` | filesize/filesize_approx；`br` = tbr/vbr/abr 第一个非空；`ext` = 容器偏好 |
| `lang` / `source` / `id` | 语言偏好、来源偏好、format_id 兜底 |

- 优先级拼接：forced 字段 → priority 字段 → 用户 `--format-sort` → extractor `_format_sort_fields` → 默认字段（`utils/_utils.py:5490-5494`）。
- 每字段计算为元组：缺值 `(-10, 0)`、非数值字符串最高、支持 `reverse(+)`/`closest(~)`/`limit(:)`（`utils/_utils.py:5538-5565`）。
- `_fill_sorting_fields` 会补 protocol/ext、推导 vbr/abr/tbr，并把 HEVC-over-FLV 降权 -100（`utils/_utils.py:5589-5613`）。

### 2.4.7 选中后的下载与合并调度（`process_info`）

- 有 `requested_formats`：先把最终文件名/扩展名纠正为合并容器（`YoutubeDL.py:3500-3512`），再按格式**顺序下载**到 `X.f<format_id>.<ext>`（`YoutubeDL.py:3525-3529, 3554-3567`）。
- 下载完成后若 ffmpeg 可用：把 `FFmpegMergerPP` 追加进 `__postprocessors`，并把待合并文件列表放入 `__files_to_merge`（`YoutubeDL.py:3570-3574`），合并动作留到 PP 阶段做。
- 若用 FFmpegFD 直合（直播/某些协议）则合并发生在下载过程中（`YoutubeDL.py:3480-3485, 3523-3532`）。
- 无 `requested_formats` → 普通单文件 `dl()`（`YoutubeDL.py:3578-3587`）。
- 合并后统一走 `post_process(dl_filename, ...)`（`YoutubeDL.py:3589, 3662`）。

---

## 2.5 Cookie（`cookies.py`）

### 2.5.1 载入入口与优先级

`load_cookies(cookie_file, browser_specification, ydl)`（`cookies.py:93-113`）：

1. 浏览器规格 → `extract_cookies_from_browser`（`cookies.py:96-99`）；
2. 文件 → `YoutubeDLCookieJar` → `load()`（Netscape 格式）（`cookies.py:101-109`）；
3. `_merge_cookie_jars` 合并，后写覆盖前写（`cookies.py:1141-1148`）；
4. 任何异常统一包成 `CookieLoadError`（`cookies.py:112-113`）。

### 2.5.2 浏览器提取

- 分发：`firefox` / `safari` / 基于 Chromium 的浏览器列表（`cookies.py:116-124`）。
- **Firefox**（`cookies.py:127-200`）：
  - 平台目录（Windows/macOS/Linux，含 Flatpak/Snap）（`cookies.py:203-225`）；
  - 多 profile 时取 `cookies.sqlite` 中 mtime 最新的（`cookies.py:228-231, 1125-1126`）；
  - sqlite 被浏览器占用 → **先复制到临时目录再打开**（`cookies.py:1112-1117`）；
  - 读 `moz_cookies`；schema>=16（FF142+）expiry 是毫秒需 /1000（`cookies.py:166-192`）；
  - 支持 container 过滤（`cookies.py:149-181`）。
- **Chromium 系**（`cookies.py:294-370`）：
  - 各浏览器 `User Data` 路径表（`cookies.py:234-291`）；
  - 读 `meta.version` 判断 hash 前缀（`cookies.py:326-331`）；
  - 逐条 `_process_chrome_cookie`：空 value + encrypted_value → 解密（`cookies.py:372-393`）；`expires_utc==0` 视为会话 cookie；
  - 解密失败计数并报告（`cookies.py:352-359`）；权限错误提示 issue 7271（`cookies.py:361-366`）。
- **解密矩阵**（`cookies.py:396-427` 文档注释 + 各平台实现）：
  - Linux：v10 固定键 AES-CBC / v11 keyring 保护键；keyring 来自 GNOME/KDE 等（`cookies.py:438-492, 740-1011`）；
  - macOS：AES-CBC + keychain 密码（更多 KDF 迭代）（`cookies.py:494-527, 995-1011`）；
  - Windows：v10 AES-GCM，密钥由 DPAPI 包裹（`cookies.py:528-566, 1013-1107`）。
- Safari：自定义二进制格式解析（`cookies.py:568-737`，本次未细读）。

### 2.5.3 Cookie Jar 管理（`YoutubeDLCookieJar`，`cookies.py:1276-1420`）

- 继承 `http.cookiejar.MozillaCookieJar`，Netscape 文本格式（`cookies.py:1276-1290`）。
- `_HTTPONLY_PREFIX = '#HttpOnly_'`，读写都要处理该前缀（`cookies.py:1282, 1362-1364`）。
- `save()`：会话 cookie 的 `expires=None` 写成 0（`cookies.py:1345-1348`），然后写 header + 逐行（`cookies.py:1350-1352, 1312-1331`）。
- `load()`：逐行校验 7 列 tab 分隔；若像 JSON 则给出明确指引错误（`cookies.py:1362-1388`）；`expires=0` 还原为会话 cookie（discard=True）（`cookies.py:1399-1403`）。
- 按 URL 取 cookie：`get_cookie_header(url)` / `get_cookies_for_url(url)`（`cookies.py:1405-1416`）。
- `LenientSimpleCookie`：比标准库宽松的 Set-Cookie/头解析器（`cookies.py:1165-1275`）。

### 2.5.4 与请求层的集成（安全相关）

- `YoutubeDL._calc_headers`（`YoutubeDL.py:2684-2711`）：
  - 合并默认头与 info 头后，**主动删除用户传入的 Cookie 头**（防止跨域泄漏，安全公告 GHSA-v8mc-9377-rwjj）；
  - 按 `info_dict['url']` 从 jar 取作用域内 cookie，重新拼成 `info_dict['cookies']`。
- 提取器若返回 Cookie 头，`_load_cookies` 会按域名 scope，或延迟绑定到后续 URL 的域名（`YoutubeDL.py:1801-1856`）。
- 写回：`save_cookies()` 在 `close()` 时调用，把会话中更新的 jar 写回 cookiefile（`YoutubeDL.py:1054-1056, 1058-1064`）。
- cookiejar 是整个进程一个的 `cached_property`（`YoutubeDL.py:4218-4227`），所有请求共享。

---

## 2.6 ffmpeg 后处理（`postprocessor/ffmpeg.py` + 旁证）

### 2.6.1 探测与版本/特性

- `_determine_executables`：`--ffmpeg-location` 可以是目录或文件；不存在只告警"没有 ffmpeg 也继续"，返回空 paths（`ffmpeg.py:101-127`）。
- `_get_ffmpeg_version`：跑 `ffmpeg -bsfs`，解析版本；再从输出探测 `libavformat` runtime，得到特性位：`fdk`、`setts`、`needs_adtstoasc`（`ffmpeg.py:131-158`）。
- `available`/`executable`/`probe_available`/`probe_executable`（`ffmpeg.py:192-209`）；`check_version` 要求 >=1.0，低于只告警（`ffmpeg.py:222-229`）。
- `get_audio_codec` 优先 ffprobe，退化到 `ffmpeg -i` 解析 stderr（`ffmpeg.py:231-265`）；`get_metadata_object` 用 `ffprobe -print_format json`（`ffmpeg.py:267-287`）。

### 2.6.2 命令构造与执行（`ffmpeg.py:319-363`）

- 基础命令：`ffmpeg -y`，若可执行文件名是 ffmpeg 追加 `-loglevel repeat+info`（`ffmpeg.py:330-333`）。
- 参数顺序：所有输入（`-i`）在前、所有输出在后；每个输出都加 **`-movflags +faststart`**（`ffmpeg.py:335-349`）。
- 输入/输出文件名统一加 `file:` 前缀，避免 Windows 盘符冒号被当协议、或 `-` 开头被当选项（仅 http(s) 与 `-` 例外）（`ffmpeg.py:365-373`）。
- `_configuration_args` 允许用户配置给每个 PP 追加上下文相关参数（`ffmpeg.py:341`；`utils/_utils.py:3640`；`postprocessor/common.py:158-160`）。
- 执行：`Popen.run(cmd, text=True, stdout=PIPE, stderr=PIPE, stdin=PIPE)`（`ffmpeg.py:352-353`）→ 底层 `communicate()` 并发排干双管道（`utils/_utils.py:923-930`），不会死锁。
- **没有 timeout/看门狗、没有 `-progress` 解析、没有实时进度**（全仓库 grep 无 `out_time_ms`/`_ffmpeg_progress`）。
- 失败处理：返回码不在 `expected_retcodes` → `write_debug(stderr)` + 抛 `FFmpegPostProcessorError(stderr 最后一行)`（`ffmpeg.py:354-356`）。
- 成功：输出文件时间戳对齐输入最早 mtime（`ffmpeg.py:357-359`）。

### 2.6.3 流复制参数（`ffmpeg.py:212-220`）

```
-map 0 -dn -ignore_unknown [-c copy] [-c:s mov_text (mp4/mov/m4a)]
```

`-dn` 丢弃数据流、`-ignore_unknown` 忽略不认识的流；mp4 系字幕转 mov_text。

### 2.6.4 合并器 FFmpegMergerPP（`ffmpeg.py:820-845`）

- 输入是 `info['__files_to_merge']`（process_info 准备），输出 `X.temp.<ext>`。
- 逐个 `requested_formats`：有音频 → `-map i:a:0`；有视频 → `-map i:v:0`；m3u8 且音频是 AAC → 追加 `-bsf:a:<n> aac_adtstoasc`（`ffmpeg.py:829-837`）。
- `-c copy` 无损；成功后 `os.rename(temp, filename)`（`ffmpeg.py:838-840`）。
- `can_merge()` 恒 True（`ffmpeg.py:843-845`），不做 ffmpeg 版本/编解码能力检测。

### 2.6.5 Remux / 转封装（`ffmpeg.py:536-576`）

- `FFmpegVideoConvertorPP`：stream copy 为主，仅 avi 特殊 `-c:v libxvid -vtag XVID`（`ffmpeg.py:548-552`）。
- `FFmpegVideoRemuxerPP`：纯 `stream_copy_opts()`（`ffmpeg.py:571-576`）。
- 两者都返回旧文件待删除、更新 `info['filepath']/ext`（`ffmpeg.py:555-568`）。

### 2.6.6 元数据 FFmpegMetadataPP（`ffmpeg.py:660-797`）

- 章节：写 `;FFMETADATA1` 临时文件（`[CHAPTER] TIMEBASE=1/1000 START/END title`），ffmpeg 侧 `-map_metadata 1`（`ffmpeg.py:709-724`）。
- 常见元数据映射（`ffmpeg.py:744-761`）：title/date/description/synopsis/purl/comment/track/artist/composer/genre/album/album_artist/disc/show/season/episode 等。
- 支持 `meta_<key>` / `metaN_<key>` 注入任意标签（`ffmpeg.py:763-767`）；`-write_id3v1 1` 兼容 Windows 资源管理器（`ffmpeg.py:769-770`）。
- 每流 language：根据 `requested_formats` 推算流序号，三字母码不再转换（`ffmpeg.py:774-793`）。
- mkv/mka 可把 info.json 作为附件（`-attach` + mimetype/filename 元数据）（`ffmpeg.py:795-817`）。
- 音频 m4a：`-vn -acodec copy`（`ffmpeg.py:668-673`）。
- 输出 `X.temp.<ext>` → `os.replace`（`ffmpeg.py:700-707`）。

### 2.6.7 字幕嵌入 FFmpegEmbedSubtitlePP（`ffmpeg.py:579-657`）

- 支持容器：mp4/mov/m4a/webm/mkv/mka（`ffmpeg.py:580`）。
- webm 只接受 vtt；mp4 嵌 ass 给警告（`ffmpeg.py:620-630`）。
- 参数：`-map -0:s` 先丢弃已有字幕（幂等），再对每个字幕文件 `-map i:0`，并设 `language/handler_name/title`（`ffmpeg.py:637-649`）。
- 输出 `X.temp` → `os.replace`（`ffmpeg.py:651-654`）；源字幕文件是否删除由 `already_have_subtitle` 与 PP 返回值决定（`ffmpeg.py:656-657`）。
- 字幕格式转换在 `FFmpegSubtitlesConvertorPP`（`ffmpeg.py:939-1013`）。

### 2.6.8 封面嵌入（独立 PP：`postprocessor/embedthumbnail.py:29-232`）

- 按容器分派，不是统一 ffmpeg：
  - **mp3**：ffmpeg `-map 0:0 -map 1:0 -write_id3v1 1 -id3v2_version 3` + 封面标签（`embedthumbnail.py:89-95`）；
  - **mkv/mka**：ffmpeg `-attach` + `mimetype/filename` 元数据（`embedthumbnail.py:97-112`）；
  - **m4a/mp4/m4v/mov**：优先 mutagen 写 `covr` 原子 → 其次 AtomicParsley → 最后 ffmpeg `-disposition attached_pic`（注释承认后者部分播放器不认封面）（`embedthumbnail.py:114-194`）；
  - **ogg/opus/flac**：mutagen 写 METADATA_BLOCK_PICTURE（`embedthumbnail.py:196-218`）。
- webp 扩展名纠正（`embedthumbnail.py:73-84`；`ffmpeg.py:1075-1087`）。
- 不支持的容器直接抛 `EmbedThumbnailPPError`（`embedthumbnail.py:220-221`）。

### 2.6.9 Fixup 系列（`ffmpeg.py:848-937`）

| PP | 触发/动作 |
| --- | --- |
| `FFmpegFixupStretchedPP` | 非 1 像素比 → `-aspect`（`ffmpeg.py:858-865`） |
| `FFmpegFixupM4aPP` | `container=m4a_dash` → `-f mp4`（`ffmpeg.py:868-873`） |
| `FFmpegFixupM3u8PP` | mpegts 在 mp4/m4a 容器 → `-f mp4` + 可选 `aac_adtstoasc`（`ffmpeg.py:876-896`） |
| `FFmpegFixupTimestampPP` | setts bsf，旧 ffmpeg 退化重编码（`ffmpeg.py:899-919`） |
| `FFmpegFixupDurationPP` / `DuplicateMoovPP` | 流复制重封装（`ffmpeg.py:922-936`） |

触发条件集中在 `process_info` 的 `fixup()` 闭包里（`YoutubeDL.py:3604-3658`），按下载器/容器/是否已 ffmpeg 处理来决定是否插入这些 PP。

### 2.6.10 PP 链与错误语义

- PP 元类包装 `run()`：进入发 `started`、退出发 `finished` 进度（`postprocessor/common.py:16-33`）——**只有两态，无百分比**。
- `_restrict_to(video/audio/images)` 按媒体类型跳过 PP（`postprocessor/common.py:114-131`）。
- `run_pp`：PP 返回的待删文件在非 `--keep-video` 时删除（`YoutubeDL.py:3803-3824`）。
- `post_process`：`post_process` 类 PP → `MoveFilesAfterDownloadPP` → `after_move` 类 PP（`YoutubeDL.py:3844-3851`）。
- `PostProcessingError` → `report_error` 并中止该视频后续 PP（`YoutubeDL.py:3661-3665`；`run_pp` 内 `ignoreerrors` 时降级为警告，`YoutubeDL.py:3807-3814`）。

---

## 三、对 bilidd 的借鉴专节（对照 D8 / D9 / D10）

> 对照基准：`docs/设计草案.md:107-119`；bilidd 现状只有 protocol crate（如 `bilidd/crates/protocol/src/quality.rs` 的 qn/codecid 表），engine/mux/session 尚未实现，因此以下全部是"落地前的设计建议"。

### 3.0 总评

| 维度 | yt-dlp 强项 | yt-dlp 弱项 |
| --- | --- | --- |
| 单文件/单分片续传 | 文件名即状态、Content-Range 严格校验、416 容差、免费重试 | 无逐块 offset 表、无 fsync、错误分类不一致 |
| 格式选择 | 完整 DSL + 可配置排序字段，极适合"信号多、偏好多"的场景 | 排序字段面向其生态，B站需映射到 qn/codecid |
| Cookie | 浏览器提取 + 按 URL 作用域 + 防泄漏 + 写回 | 整套浏览器解密矩阵维护成本高 |
| 后处理 | PP 组合、容器/编码规则化、fixup 自愈 | 无 watchdog、无进度、错误信息损失大 |
| 多任务/暂停/CDN/限速 | **不涉及**（CLI 单次运行） | 无任务库、无暂停、无 CDN 候选/健康表 |

**结论：D8 可以挑 4~5 条机制吸收；D9 不能借实现、只能借"信号→重取"模式；D10 的工程质量是 bilidd 反超点，不要降级到 yt-dlp 水平。**

### 3.1 对照 D8（崩溃安全分块续传五不变量）

| D8 条目 | yt-dlp 对应实现 | 对 bilidd 的结论 |
| --- | --- | --- |
| ① offset 只在 flush 后 commit（每 1MiB） | 单文件不做 offset 持久化，续传长度每次从磁盘取（`http.py:59-64, 237-246`）；分片模式每追加一片 flush 并重写 `.ytdl`（`fragment.py:146-155`） | **吸收"以实际落盘大小为准"**；保留我们的 1MiB flush 粒度（比按分片/按 OS 缓冲更细，B站大文件收益明显） |
| ② 读取 offset 时 clamp 到块容量 | Range 越界钳制 `range_end`（`http.py:110-111`）；冲突 Range 直接清零重下（`http.py:105-108`） | **吸收"冲突即清零"语义**，避免脏数据 append |
| ③ 目标文件消失→清零 offset | 无独立 offset；`.part` 不存在即 resume=0；`.ytdl` 索引>0 但文件大小为 0 判不一致并从头（`fragment.py:195-205`） | **吸收"索引 × 文件大小交叉校验"**，建议加到我们的任务恢复状态机里（比单一"文件消失"覆盖更多坏状态） |
| ④ Range 非 206→整轮丢弃绝不写盘 | 更严格：Content-Range 不匹配 → 清本地 .part 从头重下（`http.py:120-147`）；416 用 ±100B 容差判"已完成"（`http.py:149-184`） | **吸收 416 容差**（B站 CDN 换节点后 Content-Length 可能漂移）；保留"不把 206 校验失败的数据写入" |
| ⑤ generation token | 无异步任务；等价物只有分片循环里的 `interrupt_trigger`（`fragment.py:439-441`）与 KeyboardInterrupt 处理（`fragment.py:502-507`） | **不适用**，保留我们自己的 token 设计 |
| 块级重试 1/2/4/8s 退避 | `RetryManager` + 可插拔 sleep 表达式；**默认 0 退避**（`common.py:410-418`；`__init__.py:286-307`） | **吸收"按错误类型配置退避表达式"**（http/fragment/file_access 分开），但默认值保留我们的 1/2/4/8s |
| 有进展的轮次免费 | `NextFragment` 时 `retry.attempt -= 1`（`http.py:367-370`）；分片模式每片新开 `RetryManager`（`fragment.py:459`） | **吸收**，与 D8 完全同构 |
| HTTP 状态分类（403/404/416 不重试，408/429/5xx 重试） | HttpFD 只对 5xx/传输错误重试，4xx 一律不重试（含 408/429）（`http.py:185-188`）；但 FragmentFD 层把所有 HTTPError 重试（`fragment.py:465`） | **保留我们的分类**；同时**避开** yt-dlp 的两层语义冲突（见坑 1） |
| 令牌桶限速 | `slow_down` 平均速率补睡，非令牌桶（`common.py:201-215`） | **不吸收**，我们的令牌桶更好 |
| 动态块大小 | 0.5x~2x、上限 4MB（`common.py:181-192`） | **吸收**：固定 4MiB 在慢节点/低带宽下切换开销偏大，可按实测速率自适应 |
| 进度/ETA | 估算总大小 + 3s 窗口平滑测速（`utils/progress.py:8-94`） | **吸收测速算法**（indicatif 的瞬时速率抖动大，建议同样做窗口平滑） |

**D8 避坑清单：**

1. **403 被当可重试**：URL 过期返回 403，HttpFD 层立即抛（`http.py:185-188`），但 FragmentFD 层会按 `fragment_retries=10` 逐片重试（`fragment.py:459-471`）——10 个分片 × 10 次 = 大量空转请求，B站风控下雪上加霜。bilidd 应在重试策略第一层判 401/403/过期 404 → 抛 `ReResolve`（重取 playurl，见 3.2），而不是重试。
2. **`.ytdl` 只记"当前分片索引"**，依赖"已完成 = 连续前缀"假设；并发下靠 `pool.map` 保序成立（`fragment.py:493-501`），一旦实现顺序错就会错位。我们的 per-block offset 表更稳，别用 yt-dlp 方案替换。
3. `.ytdl` 被作者标注 experimental（`fragment.py:59`），字段可能变；不要照抄字段名，只借"状态文件 + 一致性校验"的思路。
4. **HttpFD 不 fsync**，只依赖 OS 页缓存；重试路径靠 `close_stream()` flush 后取磁盘大小（`http.py:194-198, 237-246`），硬崩溃仍可能丢最后一块。我们的"flush 后 commit"更保守，是对的。
5. **默认无退避的重试 10 次**对 B站风控不友好；我们的退避是必要设计，保留。

### 3.2 对照 D9（CDN 候选工程）

**事实**：yt-dlp 下载层**没有** CDN 镜像改写、host 健康表、冷却、PCDN 黑名单（grep 下载引擎无相关实现；只有 `networking` 的 proxy/impersonate 与 extractor 自己给的多 URL）。D9 不能从 yt-dlp 借实现，但有两个机制值得吸收：

1. **`ThrottledDownload` → `ReExtractInfo` → 上层重取**（`http.py:315-325`；`utils/_utils.py:1121-1134`；`YoutubeDL.py:1726-1737` 的 while 重取循环）：
   - 速度持续低于 `--throttled-rate` 3 秒 → 不是"重试当前连接"，而是**让任务回到解析阶段重新拿 URL**；
   - 这与 D9 和 D1（任务存身份不存 URL）完全契合：engine 定义 `ReResolve` 错误，任务层重新走 resolver/playurl/CDN 探测，而不是在下载器里硬换 host。
2. **`--http-chunk-size` 分块重连 + 随机块大小**（`http.py:46-49, 77-78, 89-98, 332-334`；官方说明 `options.py:1079-1083`）：
   - 目的就是绕过服务端单连接限速；B站 PCDN/mcdn 单连接限速场景可评估使用；
   - 代价是请求数放大，必须配合 D7 限速/熔断（否则更快触发风控）。

**D9 建议**：

- 健康表事件信号直接复用 yt-dlp 的错误分类口径：`HTTPError.status`、`IncompleteRead`（`networking/exceptions.py:53-87`）、"持续低速"样本（`http.py:315-325`）。同一 host 连续失败 2 次 → 冷却/降级（我们的设计），**不要**用 yt-dlp 的"同 URL 重试 10 次"。
- 403/404 与"探测响应是 text/json 错误页"应直接触发换 host + 重取 playurl，并计入 host 健康；不要计入块级重试预算。
- 探测/HEAD 的 `Range: bytes=0-0` 回退逻辑 yt-dlp 没有（在 D9 已设计），保持自研。

### 3.3 对照 D10（ffmpeg 工程）

| D10 条目 | yt-dlp 对应 | 对 bilidd 的结论 |
| --- | --- | --- |
| `-c copy` 无损合并 | 完全一致（`ffmpeg.py:820-845`） | 吸收；额外吸收 **`-map i:a:0` / `-map i:v:0` 显式选流** 与 **m3u8-AAC 的 `aac_adtstoasc`**（`ffmpeg.py:829-837`） |
| `-strict unofficial` 保杜比 | yt-dlp 无此参数 | 保留我们的（B站杜比必须） |
| 双管道排干防死锁 | `Popen.run`→`communicate()` 并发读双管道（`utils/_utils.py:923-930`） | 证明"同时排干"是正确做法；我们的双管道设计可保留，实现上参考 communicate 的阻塞语义 |
| `-progress pipe:1` + `-nostats` 机器进度 | **没有**（全仓库无进度解析；*postprocessor/ffmpeg.py* 只 communicate 收全量输出，`ffmpeg.py:352-353`） | 保留我们的；注意后处理 PP 在 yt-dlp 里只有 started/finished 两态（`postprocessor/common.py:16-33`），业界容忍粗粒度，但 GUI 场景字节级进度是加分项 |
| 300s 无输出看门狗 | **没有**（`Popen.run` 有 timeout 参数但未传） | 保留我们的；这是 yt-dlp 的真实风险点（ffmpeg 卡死会挂住整个进程） |
| stderr 子串→人话 | 只取 stderr 最后一行（`ffmpeg.py:354-356`） | 保留我们的映射表；verbose 下可完整打印 stderr（`write_debug`） |
| `output_` 残留=已合并未改名 | 用 `X.temp.<ext>` + `os.replace`（merger `ffmpeg.py:826-840`；metadata `700-706`；subtitle `651-654`），但**无启动残留检测**（`existing_file` 只做覆盖/删除，`YoutubeDL.py:3321-3329`） | 结构同构；保留我们的"启动恢复"（更完整） |
| 全局 rename 锁 | 无；Windows `locked_file` 直接跳过锁（`utils/_utils.py:611-615`） | 多任务 GUI 必须自研，保留我们的 |
| 独立音频 `-movflags +faststart` | 对所有输出统一加 `-movflags +faststart`（`ffmpeg.py:337-338`；Changelog `Always add faststart`） | **建议收窄**为仅 mp4/m4a/mov 输出加，语义更准；对 mkv/webm 的实际行为见待确认 |

**另外值得吸收的 D10 细节：**

- `file:` 前缀规避 Windows 盘符冒号与 `-` 开头文件名（`ffmpeg.py:365-373`）——B站标题常含 `:`，必收。
- `-dn -ignore_unknown`（`ffmpeg.py:212-220`）避免未知流导致失败。
- `get_compatible_ext`（`utils/_utils.py:3100-3138`）把"合并容器选择"变成 codec 规则表，建议在 mux 模块实现 Rust 版（mp4/webm/mkv）。
- 合并/元数据输出前用 `try_utime` 继承输入最早 mtime（`ffmpeg.py:357-359`）。
- 若未来做章节/字幕：FFMETADATA 模板（`ffmpeg.py:710-724`）、`-map -0:s` 幂等嵌入（`ffmpeg.py:641`）、字幕语言映射（`ffmpeg.py:643-649`）可直接借鉴。
- 封面嵌入走独立路径：mp4 用 mutagen/AtomicParsley（`postprocessor/embedthumbnail.py:114-194`），ffmpeg 的 `attached_pic` 在部分播放器不显示（注释 `embedthumbnail.py:176-178`）。

**D10 避坑清单：**

1. **无超时**：`Popen.run` 支持 timeout 但从未传入；ffmpeg/ffprobe 卡住会无限等待。我们必须有看门狗。
2. **合并失败后的清理**：merge 失败时源分片 `X.f<id>.<ext>` 仍在、`__files_to_merge` 未删，重跑靠 `existing_file` 的覆盖逻辑兜底，没有显式恢复/清理规范。bilidd 要定义"失败后可重试/可清理"的文件状态机。
3. **错误只剩最后一行**：对用户无意义；我们必须做 stderr 子串映射（我们的设计已包含）。
4. **`can_merge()` 恒 True**：不探测 ffmpeg 是否支持目标编码；HDR/杜比场景建议按版本/编码做能力门。
5. 无条件 `-movflags +faststart`：对 mkv/webm 是否被接受/生效需要实测（见待确认 1）。

### 3.4 对 bilidd 的最小落地清单（按优先级）

**P0（M1 前）**

1. **错误分类表 + `ReResolve`**：engine 内定义三种失败语义——`RetryBlock`（传输错误/5xx/内容不足）、`ReResolve`（401/403/URL 过期/持续低速）、`Fatal`（404 确认不存在/DRM）。任务层收到 `ReResolve` 重新跑 resolver（playurl 120min 时效在任务层自然覆盖）。
2. **Range 校验**：分块请求带 `Accept-Encoding: identity`；206 + Content-Range 起点校验；416 用 Content-Length ±容差判定"已完成"（借 `http.py:149-184`）。
3. **mux 参数**：`-c copy`、`-map i:a:0/-map i:v:0`、`file:` 前缀、`-dn -ignore_unknown`、`-loglevel repeat+info`；`-movflags +faststart` 仅限 mp4/m4a/mov。
4. **保留 D10 的看门狗/双管道/`-progress pipe:1`/stderr 映射**，不要按 yt-dlp 降级。

**P1（M2 健壮性）**

5. 分块大小自适应（0.5x~2x 实测速率，上限 4MiB）；"块切换免费重试"用于 PCDN 限速绕行。
6. 速度持续低于阈值 3s → 判"节点疑似限速/被墙"，交 D9 换 host；不重试当前连接。
7. 进度测速做 3s 窗口平滑（`utils/progress.py:8-94` 的算法换成 Rust 很简单）。
8. 合并容器决策实现 `get_compatible_ext` 等价规则（vcodec/acodec → mp4/webm/mkv）。

**P2（M3/M4）**

9. cookie：登录态按"域名 + expires"存 jar，请求时按 URL 生成 Cookie 头（参考 `YoutubeDL.py:2684-2711` 的"禁止裸 Cookie 头跨域"）；刷新后写回（对应 yt-dlp `save_cookies` 语义）。
10. 若要支持 `--format` 风格选流：直接照搬 DSL+排序字段，底层映射 `quality→qn、codec→codecid、br→bandwidth`；但默认选择不要照抄"回退 best"——B站 DASH 音视频分离，回退到合流通常拿不到高画质，应明确报错并提示补流。

### 3.5 不建议照搬

- **文件名即状态**（`.part/.ytdl/.temp`）：bilidd 有 SQLite 任务库 + 任务身份，状态应以 DB 为准，文件名只做交叉校验；照抄会与 D1/D11 冲突，且 `.ytdl` 本身 experimental。
- **fragment 线程池 + ctx 浅拷贝**：Python GIL 下的产物；Rust 用 tokio 表达更清晰，不要模拟其"主线程按序 append"结构（我们用 offset 表）。
- **默认无退避的 retry=10**：对 B站风控不友好。
- **后处理同步阻塞 + 无超时**：GUI/批量不可接受。
- **浏览器 cookie 整套解密矩阵**：扫码 + refresh 已覆盖；最多参考 Windows DPAPI/CHACHA 的处理思路，不必移植。
- **"skip unavailable fragments"默认开**：B站番剧/电影场景缺片不可接受，我们应默认完整（缺片即失败重试/换源）。

---

## 四、待确认（静态无法定论）

1. `-movflags +faststart` 对所有输出（含 mkv/webm/ogg）是否被 ffmpeg 接受/生效。代码无条件加（`postprocessor/ffmpeg.py:337-338`），Changelog 也写 "Always add faststart"（`Changelog.md:5016`），但未运行验证非 mp4 容器行为。
2. `.ytdl` 的 `extra_state` 在 HLS webvtt 之外的用途（`fragment.py:88-89, 103-104`）；`hls.py` 里 webvtt 用它保存去重窗口与时间戳修正。
3. FragmentFD 并发下 `ctx.copy()` 浅拷贝的边界：代码层面每线程只写自己 copy、主线程只读 `fragment_filename_sanitized`（`fragment.py:488-501`），看起来安全，但未实测验证。
4. 416 的 ±100B 容差对 B站 CDN 是否适用（历史节点 Content-Length 可能与实际字节数不一致）。
5. HttpFD "4xx 不重试" 与 FragmentFD "全 HTTPError 重试" 的不一致是否有意为之（可能是依赖 extractor 层 budget 兜底）——需查 commit/issue，本次未做（无法联网）。
6. `utils/networking.py` 的 header 清洗、impersonate 机制未细读；只确认了 `accept-encoding` 与超时路径。
7. 未读 Safari cookie 二进制解析（`cookies.py:568-737`）细节；与本项目平台（Windows）无直接关系。

---

## 五、关键引用索引

| 主题 | 文件:行号 |
| --- | --- |
| HttpFD 续传/临时文件 | `downloader/http.py:32-64, 79-116, 217-230` |
| Content-Range 校验 / 416 | `downloader/http.py:120-147, 148-184` |
| 读写循环 / 限速 / 节流检测 | `downloader/http.py:248-325` |
| 分块模式 http_chunk_size | `downloader/http.py:46-49, 77-78, 95-101, 332-334` |
| 重试循环与错误分类 | `downloader/http.py:148-192, 237-246, 339-341, 360-376` |
| 临时名 / 原子改名 / 文件访问重试 | `downloader/common.py:217-287` |
| 限速 slow_down / 动态块大小 | `downloader/common.py:181-215` |
| 进度钩子与格式化 | `downloader/common.py:288-404, 488-500` |
| 重试原语 RetryManager | `utils/_utils.py:5217-5270`；sleep 表达式 `__init__.py:286-307` |
| `.ytdl` 格式与一致性校验 | `downloader/fragment.py:41-60, 79-109, 178-213` |
| 片段追加/flush/删除 | `downloader/fragment.py:111-155` |
| 分片并发 | `downloader/fragment.py:367-429, 485-507` |
| 分片重试/跳过/致命 | `downloader/fragment.py:431-481`；`dash.py:68` |
| DASH 适配 | `downloader/dash.py:17-95` |
| HLS byte-range/AES | `downloader/hls.py:246-299`；`fragment.py:341-365` |
| 默认格式串 | `YoutubeDL.py:2315-2337` |
| 格式 DSL 解析/求值 | `YoutubeDL.py:2339-2682` |
| bv/ba/bv* 语义 | `YoutubeDL.py:2587-2637` |
| 合并 _merge / ext 决策 | `YoutubeDL.py:2451-2523`；`utils/_utils.py:3100-3138` |
| 排序字段与比较器 | `utils/_utils.py:5318-5617` |
| 格式清洗与选中下载 | `YoutubeDL.py:2918-3146` |
| 合并调度与 PP 链 | `YoutubeDL.py:3487-3577, 3589-3665, 3803-3851` |
| Cookie 载入/浏览器提取 | `cookies.py:93-124, 127-200, 234-393, 1112-1148` |
| Cookie jar 读写 | `cookies.py:1276-1420` |
| Cookie 与请求集成 | `YoutubeDL.py:2684-2711, 1801-1856, 1054-1056, 4218-4227` |
| ffmpeg 探测/执行 | `postprocessor/ffmpeg.py:101-158, 212-229, 319-363` |
| Merger / 流复制 | `postprocessor/ffmpeg.py:212-220, 820-845` |
| Remux / 转码 | `postprocessor/ffmpeg.py:536-576` |
| 元数据 / 章节 / info.json | `postprocessor/ffmpeg.py:660-817` |
| 字幕嵌入/转换 | `postprocessor/ffmpeg.py:579-657, 939-1013` |
| 封面嵌入 | `postprocessor/embedthumbnail.py:29-232` |
| Fixup | `postprocessor/ffmpeg.py:848-937`；`YoutubeDL.py:3604-3658` |
| PP 链语义 | `postprocessor/common.py:16-33, 114-131`；`YoutubeDL.py:3803-3851` |
| 进度平滑测速 | `utils/progress.py:8-94` |
| 网络层超时/异常 | `networking/common.py:34, 242, 280-281`；`networking/exceptions.py:53-110` |

---

*报告完。仅静态阅读，未运行 yt-dlp；所有行为结论均可在上述 文件:行号 处复核。*
