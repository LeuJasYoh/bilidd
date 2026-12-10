//! 下载命令：download_start / download_many_start。
//!
//! 命令语义（设计 §3）：命令 await 完解析后**立即入队返回**（task_id/batch_id），
//! 真正下载在 tokio 任务里跑，进度经 EventBridge 推 progress/batch 事件；库变更推 tasks。
//!
//! 选流覆盖（G3c）：opts.qn/codec/audio 任一非默认 → 本次解析走 Backend::resolve_with
//! （只覆盖本次，不改启动配置）；批量经 BatchOptions::with_preference 逐项生效。
//! 手选档位/编码在服务端不可用时 driver 会回落，与本次解析结果不一致时回传 warning；
//! 批量选项（并发/命名/分层/跳过已完成）与输出目录完整生效。

use std::path::PathBuf;
use std::sync::Arc;

use contract::{ResolvedMedia, StreamPreference};
use driver::{
    render_final_stem, validate_name_template, BatchCallback, BatchOptions, NameContext,
    ProgressCallback, ProgressEvent,
};
use ui_logic::quality_name;

use crate::backend::Backend;
use crate::dto::{
    BatchStarted, DownloadManyStartRequest, DownloadOptions, DownloadStartRequest, DownloadStarted,
};
use crate::error::{CmdResult, CommandError};
use crate::events::EventBridge;
use crate::mapping;
use crate::state::{AppState, Runtime, TaskMeta};

/// 单任务下载：解析 → 入队 → 返回 task_id。
pub async fn download_start(
    state: &AppState,
    request: DownloadStartRequest,
) -> CmdResult<DownloadStarted> {
    let input = request.input.trim();
    if input.is_empty() {
        return Err(CommandError::fatal("请输入视频链接或 BV/av/ep/ss 号"));
    }
    let core = state.core()?;
    // 手选（qn/codec/audio/audio_only/allow_preview 任一非默认）→ 本次解析覆盖选流偏好；
    // 未手选时优先复用刚解析且未过期的预览缓存，避免「预览→下载」重复请求 API。
    let media = match preference_override(&request.opts) {
        Some(pref) => core.resolve_with(input, pref).await?,
        None => match state.runtime.take_fresh_preview(input) {
            Some(cached) => cached,
            None => core.resolve(input).await?,
        },
    };
    if media.is_preview && !media.preview_allowed {
        return Err(CommandError::fatal(
            "当前登录态仅可获取试看片段（需大会员或充电权限），已阻止下载以免误当完整版；如确需下载试看请勾选「仍下载试看片段」",
        ));
    }
    let task_id = core.task_id_for(&media.identity);
    let warning = preference_warning(&request.opts, &media);
    let out_dir = output_dir(&request.opts);
    let final_stem = render_stem(&request.opts, &media, &task_id)?;
    let meta = TaskMeta {
        cover_url: media.cover_url.clone(),
        ..TaskMeta::default()
    };
    spawn_single_download(
        core,
        state.runtime.clone(),
        state.bridge(),
        media.clone(),
        out_dir,
        final_stem,
        task_id.clone(),
        meta,
    );
    Ok(DownloadStarted {
        task_id,
        qn: media.identity.qn,
        quality: quality_name(media.identity.qn),
        title: media.title.clone(),
        warning,
    })
}

/// 批量下载：resolve_list（或回传列表）→ 入队 → 返回 batch_id。
pub async fn download_many_start(
    state: &AppState,
    request: DownloadManyStartRequest,
) -> CmdResult<BatchStarted> {
    let core = state.core()?;
    let url = request
        .list_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    let list = match (url, request.list) {
        (Some(url), None) => core.resolve_list(url).await?,
        (None, Some(payload)) => mapping::media_list_from_payload(&payload),
        (Some(_), Some(_)) => {
            return Err(CommandError::fatal(
                "list_url 与 list 只能给一个（已解析列表请只传 list）",
            ))
        }
        (None, None) => {
            return Err(CommandError::fatal(
                "缺少列表输入：请传 list_url 或 resolve_list 返回的 list",
            ))
        }
    };
    let options = batch_options(&request.opts)?;
    let out_dir = output_dir(&request.opts);
    let batch_id = state.runtime.next_batch_id();
    let items: Vec<ui_logic::BatchItem> = list
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| mapping::batch_item_from_list_item(index, item))
        .collect();
    let total = items.len();
    let list_name = list.title.clone();
    let session = crate::state::BatchSession::new(batch_id.clone(), list_name.clone(), items);
    state.runtime.create_batch(session);

    let bridge = state.bridge();
    let callback_bridge = bridge.clone();
    let callback_batch_id = batch_id.clone();
    let callback: BatchCallback = Arc::new(move |event| {
        callback_bridge.batch(&callback_batch_id, event);
    });
    let runtime = state.runtime.clone();
    let task_batch_id = batch_id.clone();
    tokio::spawn(async move {
        let result = core
            .download_many(&list, out_dir, options, Some(callback))
            .await;
        match result {
            Ok(report) => {
                bridge.batch_report(&task_batch_id, &report);
                runtime.with_batch(&task_batch_id, |slot| {
                    if let Some(session) = slot {
                        session.finished = true;
                    }
                });
                bridge.tasks_changed("batch-finished", None, Some(&task_batch_id), None);
            }
            Err(error) => {
                runtime.with_batch(&task_batch_id, |slot| {
                    if let Some(session) = slot {
                        session.finished = true;
                        session.error = Some(error.message.clone());
                    }
                });
                bridge.tasks_changed(
                    "batch-failed",
                    None,
                    Some(&task_batch_id),
                    Some(&error.message),
                );
            }
        }
    });
    Ok(BatchStarted {
        batch_id,
        list_name,
        total,
    })
}

/// 单任务下载的公共入队逻辑（download_start / tasks_retry 共用）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_single_download(
    core: Arc<dyn Backend>,
    runtime: Arc<Runtime>,
    bridge: EventBridge,
    media: ResolvedMedia,
    out_dir: Option<PathBuf>,
    final_stem: Option<String>,
    task_id: String,
    meta: TaskMeta,
) {
    runtime.merge_task_meta(&task_id, meta);
    bridge.tasks_changed("queued", Some(&task_id), None, None);
    let callback_bridge = bridge.clone();
    let callback: ProgressCallback =
        Arc::new(move |event: &ProgressEvent| callback_bridge.progress(event, None));
    tokio::spawn(async move {
        let result = match final_stem {
            Some(stem) => {
                core.download_with_stem(&media, out_dir, &stem, Some(callback))
                    .await
            }
            None => core.download(&media, out_dir, Some(callback)).await,
        };
        match result {
            Ok(path) => {
                runtime.merge_task_meta(
                    &task_id,
                    TaskMeta {
                        container: mapping::container_from_path(&path),
                        // 「打开文件」按钮来源：交付路径只在本次进程内缓存（重启丢失）。
                        path: Some(path.display().to_string()),
                        ..TaskMeta::default()
                    },
                );
                bridge.tasks_changed("finished", Some(&task_id), None, None);
            }
            Err(error) => {
                runtime.merge_task_meta(
                    &task_id,
                    TaskMeta {
                        error: Some(error.message.clone()),
                        ..TaskMeta::default()
                    },
                );
                bridge.tasks_changed("failed", Some(&task_id), None, Some(&error.message));
            }
        }
    });
}

/// opts.out_dir → 绝对/相对输出目录（空白忽略）。
fn output_dir(opts: &DownloadOptions) -> Option<PathBuf> {
    opts.out_dir
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// 命名模板 → 渲染后的交付主干（None = 用 driver 默认命名）。
fn render_stem(
    opts: &DownloadOptions,
    media: &ResolvedMedia,
    task_id: &str,
) -> CmdResult<Option<String>> {
    let template = match opts
        .name_template
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty())
    {
        Some(template) => template,
        None => return Ok(None),
    };
    validate_name_template(template)
        .map_err(|error| CommandError::fatal(format!("命名模板非法：{}", error.message)))?;
    let context = NameContext {
        title: media.title.clone(),
        owner: media.owner.clone(),
        qn: media.identity.qn,
        pubdate: media.pubdate,
        bvid: media.identity.bvid.clone(),
        task_id: task_id.to_owned(),
    };
    Ok(Some(render_final_stem(template, &context)))
}

/// 批量选项组装 + 命名模板预校验。
fn batch_options(opts: &DownloadOptions) -> CmdResult<BatchOptions> {
    let mut options = BatchOptions::new();
    if let Some(concurrency) = opts.concurrency {
        options = options.with_concurrency(concurrency);
    }
    if let Some(skip_completed) = opts.skip_completed {
        options = options.with_skip_completed(skip_completed);
    }
    if let Some(list_subdir) = opts.list_subdir {
        options = options.with_list_subdir(list_subdir);
    }
    if let Some(owner_subdir) = opts.owner_subdir {
        options = options.with_owner_subdir(owner_subdir);
    }
    if let Some(template) = opts
        .name_template
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty())
    {
        options = options.with_name_template(template.to_owned());
    }
    // 手选画质/编码/音质：批量逐项解析走 resolve_with（不改启动配置）。
    if let Some(pref) = preference_override(opts) {
        options = options.with_preference(pref);
    }
    options
        .validate()
        .map_err(|error| CommandError::fatal(format!("命名模板非法：{}", error.message)))?;
    Ok(options)
}

/// opts 手选 → 本次选流偏好（qn/codec/audio 任一非默认才返回 Some）。
///
/// 复用 config.rs 的编码/音频映射（与设置页同义）：codec → codec_order，
/// audio → prefer_hires/prefer_dolby；"auto"/空白视为未手选。
fn preference_override(opts: &DownloadOptions) -> Option<StreamPreference> {
    let mut pref = StreamPreference::default();
    let mut selected = false;
    if let Some(qn) = opts.qn {
        pref.qn = Some(qn);
        selected = true;
    }
    if let Some(codec) = non_auto(opts.codec.as_deref()) {
        pref.codec_order = crate::config::codec_order(&codec);
        selected = true;
    }
    if let Some(audio) = non_auto(opts.audio.as_deref()) {
        crate::config::apply_audio(&audio, &mut pref);
        selected = true;
    }
    if opts.audio_only == Some(true) {
        pref.audio_only = true;
        selected = true;
    }
    if opts.allow_preview == Some(true) {
        pref.allow_preview = true;
        selected = true;
    }
    selected.then_some(pref)
}

/// 偏好字符串归一化：trim + 小写；"auto"/空白 → None（视为未手选）。
fn non_auto(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|raw| !raw.is_empty() && !raw.eq_ignore_ascii_case("auto"))
        .map(str::to_ascii_lowercase)
}

/// 手选偏好与实际解析结果不一致时的提示（档位/编码不可用会回落）。
fn preference_warning(opts: &DownloadOptions, media: &ResolvedMedia) -> Option<String> {
    let mut notes = Vec::new();
    if let Some(qn) = opts.qn {
        if qn != media.identity.qn {
            notes.push(format!(
                "请求 qn={qn}，本次实际解析 qn={}（该档位不可用，已回落可用档）",
                media.identity.qn
            ));
        }
    }
    if let Some(codec) = opts.codec.as_deref() {
        if let Some(expected) = codec_id(codec) {
            if expected != media.identity.codecid {
                notes.push(format!(
                    "请求编码 {codec}（codecid={expected}），本次实际 {}（codecid={}）",
                    mapping::codec_name(media.identity.codecid),
                    media.identity.codecid
                ));
            }
        }
    }
    if let Some(audio) = opts.audio.as_deref() {
        if let Some(reason) = audio_mismatch(audio, media.identity.audio_id) {
            notes.push(reason);
        }
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join("；"))
    }
}

/// 编码名 → codecid（auto/未知返回 None，不提示）。
fn codec_id(codec: &str) -> Option<u32> {
    match codec.trim().to_ascii_lowercase().as_str() {
        "avc" => Some(7),
        "hevc" => Some(12),
        "av1" => Some(13),
        _ => None,
    }
}

/// 音频偏好与实际选中的音质 id 不一致时的提示。
fn audio_mismatch(audio: &str, audio_id: u32) -> Option<String> {
    let expected: &[u32] = match audio.trim().to_ascii_lowercase().as_str() {
        "hires" => &[30251],
        "dolby" => &[30250],
        "highest" => &[30280, 30232, 30216],
        _ => return None,
    };
    if expected.contains(&audio_id) {
        return None;
    }
    Some(format!(
        "请求音频偏好 {audio}，本次实际选中 {audio_id}（{}）",
        mapping::audio_name(audio_id)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EVENT_BATCH;
    use crate::testing::{
        sample_batch_events, sample_batch_report, sample_media, sample_media_list,
        RecordingHarness, ScriptedBackend,
    };
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    fn harness() -> (RecordingHarness, Arc<ScriptedBackend>) {
        let backend = Arc::new(ScriptedBackend::default());
        let harness = RecordingHarness::new(backend.clone());
        (harness, backend)
    }

    #[tokio::test]
    async fn download_start_spawns_and_emits_progress_and_tasks() {
        let (harness, backend) = harness();
        *backend.media.lock().unwrap() = Some(sample_media());
        *backend.download_path.lock().unwrap() = Some(PathBuf::from("D:/out/示例.MP4"));
        *backend.download_events.lock().unwrap() = crate::testing::sample_progress_events();
        let started = download_start(
            &harness.state,
            DownloadStartRequest {
                input: "BV1xx411c7mD".into(),
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap();
        assert_eq!(started.qn, 80);
        assert_eq!(started.quality, "1080P");
        assert!(started.warning.is_none());
        // queued 事件立即可见。
        assert_eq!(harness.last_tasks_reason().as_deref(), Some("queued"));
        // 等后台任务收尾。
        harness.wait_for("finished", Duration::from_secs(5)).await;
        assert!(harness
            .sink
            .payloads("progress")
            .iter()
            .any(|payload| payload["task_id"] == started.task_id));
        let meta = harness.state.runtime.task_meta(&started.task_id).unwrap();
        assert_eq!(meta.container.as_deref(), Some("mp4"));
        // 交付路径回填（前端「打开文件」按钮来源）。
        assert_eq!(meta.path.as_deref(), Some("D:/out/示例.MP4"));
    }

    #[tokio::test]
    async fn empty_input_and_bad_template_are_rejected() {
        let (harness, backend) = harness();
        *backend.media.lock().unwrap() = Some(sample_media());
        assert!(download_start(
            &harness.state,
            DownloadStartRequest {
                input: "  ".into(),
                opts: DownloadOptions::default(),
            }
        )
        .await
        .is_err());
        let error = download_start(
            &harness.state,
            DownloadStartRequest {
                input: "BV1".into(),
                opts: DownloadOptions {
                    name_template: Some("{bogus}".into()),
                    ..DownloadOptions::default()
                },
            },
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("命名模板"));
    }

    #[tokio::test]
    async fn download_start_hand_selection_uses_resolve_with() {
        let (harness, backend) = harness();
        *backend.media.lock().unwrap() = Some(sample_media());
        *backend.download_path.lock().unwrap() = Some(PathBuf::from("D:/out/a.mp4"));
        let started = download_start(
            &harness.state,
            DownloadStartRequest {
                input: "BV1".into(),
                opts: DownloadOptions {
                    qn: Some(80),
                    codec: Some("avc".into()),
                    audio: Some("highest".into()),
                    ..DownloadOptions::default()
                },
            },
        )
        .await
        .unwrap();
        // 有手选 → 走 resolve_with，不走原 resolve。
        let calls = backend.calls.lock().unwrap().clone();
        assert!(
            calls.iter().any(|call| call == "resolve_with:BV1"),
            "实际调用: {calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call.starts_with("resolve:")),
            "有手选不应走原 resolve: {calls:?}"
        );
        // 手选映射为 contract::StreamPreference 传入内核（qn/codec/audio 全映射）。
        let recorded = backend.resolve_with_calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        let (input, pref) = &recorded[0];
        assert_eq!(input, "BV1");
        assert_eq!(pref.qn, Some(80));
        assert_eq!(pref.codec_order, vec![7]);
        assert!(!pref.prefer_hires);
        assert!(!pref.prefer_dolby);
        // 回传覆盖后的身份；手选档可用时不产生 warning。
        assert_eq!(started.qn, 80);
        assert_eq!(started.quality, "1080P");
        assert!(started.warning.is_none());
        harness.wait_for("finished", Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn download_start_without_hand_selection_uses_plain_resolve() {
        let (harness, backend) = harness();
        *backend.media.lock().unwrap() = Some(sample_media());
        *backend.download_path.lock().unwrap() = Some(PathBuf::from("D:/out/a.mp4"));
        let started = download_start(
            &harness.state,
            DownloadStartRequest {
                input: "BV1".into(),
                // codec/audio 显式 auto（含空白）也视为未手选。
                opts: DownloadOptions {
                    codec: Some("auto".into()),
                    audio: Some(" Auto ".into()),
                    ..DownloadOptions::default()
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(started.qn, 80);
        let calls = backend.calls.lock().unwrap().clone();
        assert!(
            calls.iter().any(|call| call == "resolve:BV1"),
            "实际调用: {calls:?}"
        );
        assert!(backend.resolve_with_calls.lock().unwrap().is_empty());
        harness.wait_for("finished", Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn preference_mismatch_returns_warning() {
        let (harness, backend) = harness();
        *backend.media.lock().unwrap() = Some(sample_media());
        *backend.download_path.lock().unwrap() = Some(PathBuf::from("D:/out/a.mp4"));
        let started = download_start(
            &harness.state,
            DownloadStartRequest {
                input: "BV1".into(),
                opts: DownloadOptions {
                    qn: Some(120),
                    codec: Some("hevc".into()),
                    audio: Some("dolby".into()),
                    ..DownloadOptions::default()
                },
            },
        )
        .await
        .unwrap();
        // 手选同样走 resolve_with；夹具最高 1080P，120/hevc/dolby 均不可用 → 回落 + warning。
        let recorded = backend.resolve_with_calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        let pref = &recorded[0].1;
        assert_eq!(pref.qn, Some(120));
        assert_eq!(pref.codec_order, vec![12]);
        assert!(pref.prefer_dolby);
        assert!(!pref.prefer_hires);
        assert_eq!(started.qn, 80, "不可用档位应回落");
        let warning = started.warning.unwrap();
        assert!(warning.contains("qn=120"), "实际: {warning}");
        assert!(warning.contains("hevc"));
        assert!(warning.contains("dolby"));
    }

    #[tokio::test]
    async fn name_template_renders_final_stem() {
        let media = sample_media();
        let stem = render_stem(
            &DownloadOptions {
                name_template: Some("{title}-{owner}".into()),
                ..DownloadOptions::default()
            },
            &media,
            "t1",
        )
        .unwrap()
        .unwrap();
        assert!(stem.contains("示例视频"));
        assert!(stem.contains("UP主"));
        // 非法模板报错。
        assert!(render_stem(
            &DownloadOptions {
                name_template: Some("{bogus}".into()),
                ..DownloadOptions::default()
            },
            &media,
            "t1"
        )
        .is_err());
        // 空模板 = driver 默认命名。
        assert!(render_stem(&DownloadOptions::default(), &media, "t1")
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn batch_options_map_and_validate() {
        let options = batch_options(&DownloadOptions {
            concurrency: Some(3),
            skip_completed: Some(false),
            list_subdir: Some(false),
            owner_subdir: Some(true),
            name_template: Some("{title}".into()),
            qn: Some(116),
            codec: Some("av1".into()),
            audio: Some("dolby".into()),
            ..DownloadOptions::default()
        })
        .unwrap();
        assert_eq!(options.concurrency, 3);
        assert!(!options.skip_completed);
        assert!(!options.list_subdir);
        assert!(options.owner_subdir);
        assert_eq!(options.name_template, "{title}");
        // 批量手选 → with_preference（逐项解析经 resolve_with 生效）。
        let pref = options.pref.expect("手选应写入 with_preference");
        assert_eq!(pref.qn, Some(116));
        assert_eq!(pref.codec_order, vec![13]);
        assert!(!pref.prefer_hires);
        assert!(pref.prefer_dolby);
        // 无手选不写偏好（沿用启动配置）。
        assert!(batch_options(&DownloadOptions::default())
            .unwrap()
            .pref
            .is_none());
        assert!(batch_options(&DownloadOptions {
            name_template: Some("{bogus}".into()),
            ..DownloadOptions::default()
        })
        .is_err());
    }

    #[tokio::test]
    async fn download_many_start_forwards_hand_selection_preference() {
        let (harness, backend) = harness();
        *backend.list.lock().unwrap() = Some(sample_media_list());
        *backend.batch_report.lock().unwrap() = Some(sample_batch_report());
        let started = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: Some("https://example.invalid/fav".into()),
                list: None,
                opts: DownloadOptions {
                    qn: Some(116),
                    codec: Some("hevc".into()),
                    ..DownloadOptions::default()
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(started.total, 3);
        harness
            .wait_for("batch-finished", Duration::from_secs(5))
            .await;
        // 批量命令把偏好装进 BatchOptions.pref，内核 download_many 逐项生效。
        let seen = backend.batch_options_seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let pref = seen[0].pref.as_ref().expect("批量手选应写 with_preference");
        assert_eq!(pref.qn, Some(116));
        assert_eq!(pref.codec_order, vec![12]);
    }

    #[tokio::test]
    async fn download_many_start_uses_resolved_list_and_emits_events() {
        let (harness, backend) = harness();
        *backend.list.lock().unwrap() = Some(sample_media_list());
        *backend.batch_events.lock().unwrap() = sample_batch_events();
        *backend.batch_report.lock().unwrap() = Some(sample_batch_report());
        let started = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: Some("https://example.invalid/fav".into()),
                list: None,
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap();
        assert_eq!(started.total, 3);
        assert_eq!(started.list_name.as_deref(), Some("夹具收藏夹"));
        harness
            .wait_for("batch-finished", Duration::from_secs(5))
            .await;
        let batches = harness.sink.payloads(EVENT_BATCH);
        assert!(batches
            .iter()
            .any(|payload| payload["kind"] == "item-finished"));
        assert!(batches.iter().any(|payload| payload["kind"] == "summary"));
        // 会话收尾。
        let session = harness.state.runtime.batch(&started.batch_id).unwrap();
        assert!(session.finished);
        assert_eq!(session.items.len(), 3);
        // 列表标题进任务上下文（TaskRow.list_name 来源）。
        let task_meta = harness
            .state
            .runtime
            .task_meta("fixture-task-0")
            .expect("任务上下文");
        assert_eq!(task_meta.list_name.as_deref(), Some("夹具收藏夹"));
    }

    #[tokio::test]
    async fn download_many_start_accepts_payload_and_validates_inputs() {
        let (harness, backend) = harness();
        *backend.list.lock().unwrap() = Some(sample_media_list());
        *backend.batch_report.lock().unwrap() = Some(sample_batch_report());
        let view = crate::mapping::list_view_from_media("x", &sample_media_list());
        let payload = crate::dto::ListPayload {
            title: view.title.clone(),
            total: view.total,
            items: view.items.clone(),
            warnings: view.warnings.clone(),
        };
        let started = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: None,
                list: Some(payload),
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap();
        assert_eq!(started.total, 3);

        // 两种输入都给 / 都不给都报错。
        let both = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: Some("x".into()),
                list: Some(crate::dto::ListPayload::default()),
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap_err();
        assert!(both.message.contains("只能给一个"));
        let neither = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: None,
                list: None,
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap_err();
        assert!(neither.message.contains("缺少列表输入"));
        // 后端解析错误原样透传。
        *backend.list.lock().unwrap() = None;
        *backend.list_error.lock().unwrap() = Some(contract::Error::fatal(-404, "列表不存在"));
        let failed = download_many_start(
            &harness.state,
            DownloadManyStartRequest {
                list_url: Some("https://example.invalid/fav".into()),
                list: None,
                opts: DownloadOptions::default(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(failed.code, -404);
    }

    #[test]
    fn json_payload_shape_for_download_commands() {
        let request: DownloadStartRequest =
            serde_json::from_value(json!({"input": "BV1", "opts": {"qn": 80}})).unwrap();
        assert_eq!(request.opts.qn, Some(80));
        let many: DownloadManyStartRequest = serde_json::from_value(json!({
            "list_url": "https://example.invalid/fav",
            "opts": {"concurrency": 2}
        }))
        .unwrap();
        assert!(many.list.is_none());
        assert_eq!(many.opts.concurrency, Some(2));
    }
}
