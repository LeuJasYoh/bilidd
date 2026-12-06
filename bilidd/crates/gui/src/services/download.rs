//! 下载命令：download_start / download_many_start。
//!
//! 命令语义（设计 §3）：命令 await 完解析后**立即入队返回**（task_id/batch_id），
//! 真正下载在 tokio 任务里跑，进度经 EventBridge 推 progress/batch 事件；库变更推 tasks。
//!
//! 已知限制（driver 门面）：单次下载的 qn/codec/audio 不能覆盖选流偏好（偏好来自
//! 启动时的 DriverConfig），G3 记录 opts 并在与本次解析结果不一致时回传 warning；
//! 批量选项（并发/命名/分层/跳过已完成）与输出目录完整生效。

use std::path::PathBuf;
use std::sync::Arc;

use contract::ResolvedMedia;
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
    let media = core.resolve(input).await?;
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
        pubdate: None,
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
    options
        .validate()
        .map_err(|error| CommandError::fatal(format!("命名模板非法：{}", error.message)))?;
    Ok(options)
}

/// 单次下载的选流偏好提示（driver 门面暂不支持单次覆盖）。
fn preference_warning(opts: &DownloadOptions, media: &ResolvedMedia) -> Option<String> {
    let mut notes = Vec::new();
    if let Some(qn) = opts.qn {
        if qn != media.identity.qn {
            notes.push(format!(
                "请求 qn={qn}，本次实际解析 qn={}（单次选流覆盖暂未开放，偏好由启动配置决定）",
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
        assert_eq!(
            harness
                .state
                .runtime
                .task_meta(&started.task_id)
                .unwrap()
                .container
                .as_deref(),
            Some("mp4")
        );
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
            ..DownloadOptions::default()
        })
        .unwrap();
        assert_eq!(options.concurrency, 3);
        assert!(!options.skip_completed);
        assert!(!options.list_subdir);
        assert!(options.owner_subdir);
        assert_eq!(options.name_template, "{title}");
        assert!(batch_options(&DownloadOptions {
            name_template: Some("{bogus}".into()),
            ..DownloadOptions::default()
        })
        .is_err());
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
