//! 下载编排：CDN 探测 -> engine 分块下载（ReResolve 闭环）-> mux 合并 -> store 收尾。
//!
//! 一个下载任务的生命周期：
//! 1. 任务 id = store::hash_id(TaskIdentity)；库里没有则 add_task，已暂停/续传则
//!    用旧快照做 seed，已完成则 recreate_task 重下；
//! 2. 每个 FileSpec 先做 CDN 探测（可用 URL + 真实尺寸），临时文件名固定为
//!    video_<task>.m4s / audio_<task>.m4a（重取流后路径不变，offset 表才有效）；
//! 3. engine 下载；ReResolve 上抛时用 TaskIdentity 重新解析（校验身份一致），
//!    带最新快照 seed 重跑；暂停/取消原样透传；
//! 4. mux 合并交付（spawn_blocking，不占异步 worker），成功后 complete_task。
//!
//! 重解析/合并输入缺失同样计入 max_re_resolve 上限，耗尽后返回带说明的错误，
//! **不静默降级、不吞错误**。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use contract::{
    Error, FileRole, ProgressSink, ProgressSnapshot, ResolvedMedia, Result, TaskIdentity,
};
use engine::{is_cancelled, is_paused, DownloadRequest, FileTarget};
use store::StoredTask;

use crate::filename;
use crate::muxer::MuxSpec;
use crate::progress::{Emitter, Sink};
use crate::{Driver, ProgressCallback};

/// 视频临时文件扩展名（DASH fMP4 分轨）。
const VIDEO_EXT: &str = "m4s";
/// 音频临时文件扩展名。
const AUDIO_EXT: &str = "m4a";

/// 下载完整管线入口（由 Driver::download / Driver::download_with_stem 调用）。
///
/// final_stem：交付主干覆盖（None = 用媒体标题净化后兜底任务 id）。批量命名模板
/// 只覆盖主干，容器/扩展名/重名策略仍由 mux 决定。
pub(crate) async fn download<A: resolver::BiliApi>(
    driver: &Driver<A>,
    media: &ResolvedMedia,
    out_dir: Option<&Path>,
    final_stem: Option<&str>,
    on_event: Option<ProgressCallback>,
) -> Result<PathBuf> {
    if media.files.is_empty() {
        return Err(Error::fatal(0, "解析结果没有可下载文件"));
    }
    let identity: TaskIdentity = media.identity.clone();
    let task_id = store::hash_id(&identity);
    let dir = out_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| driver.config.output_dir.clone());
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::fatal(0, format!("创建输出目录失败 {}: {e}", dir.display())))?;

    let mut seed = prepare_task(driver, &task_id, media, &dir)?;
    let emitter = Arc::new(Emitter::new(task_id.clone(), on_event));
    let captured = Arc::new(Mutex::new(seed.clone()));
    let sink: Arc<dyn ProgressSink> = Arc::new(Sink {
        store: driver.store.clone(),
        captured: captured.clone(),
        emitter: emitter.clone(),
    });

    let mut current = media.clone();
    let mut attempt = 0u32;
    // 本轮是否已尝试过自动刷新（认证失败只刷新一次，避免死循环）。
    let mut refreshed = false;
    loop {
        // 1) CDN 探测 + 文件目标。
        let targets = match prepare_targets(driver, &current, &dir, &task_id).await {
            Ok(targets) => targets,
            Err(error) if can_retry(&error, attempt, driver) => {
                attempt += 1;
                emitter.re_resolve(attempt, &error.message);
                seed = latest_seed(&captured, seed);
                current = re_resolve_with_auth_retry(driver, &identity, &mut refreshed).await?;
                continue;
            }
            Err(error) => return Err(exhausted(error, attempt, driver)),
        };

        // 2) engine 下载（暂停/取消原样透传；ReResolve 走重新取流）。
        let mut request = DownloadRequest::new(task_id.clone(), targets);
        if let Some(snapshot) = &seed {
            request = request.with_seed_snapshot(snapshot);
        }
        match driver.engine.download(&request, Some(sink.clone())).await {
            Ok(report) => seed = Some(report.snapshot),
            Err(error) if is_paused(&error) => return Err(error),
            Err(error) if is_cancelled(&error) => {
                emitter.cancelled();
                return Err(error);
            }
            Err(error) if can_retry(&error, attempt, driver) => {
                attempt += 1;
                emitter.re_resolve(attempt, &error.message);
                seed = latest_seed(&captured, seed);
                current = re_resolve_with_auth_retry(driver, &identity, &mut refreshed).await?;
                continue;
            }
            Err(error) => {
                emitter.failed(&error.message);
                return Err(exhausted(error, attempt, driver));
            }
        }

        // 3) 合并 + 交付 + store 收尾。
        let spec = build_mux_spec(&current, &dir, &task_id, final_stem);
        match run_mux(driver, spec, emitter.clone()).await {
            Ok(path) => {
                driver.store.complete_task(&task_id, now_unix_i64())?;
                emitter.completed();
                return Ok(path);
            }
            Err(error) if can_retry(&error, attempt, driver) => {
                attempt += 1;
                emitter.re_resolve(attempt, &error.message);
                seed = latest_seed(&captured, seed);
                current = re_resolve_with_auth_retry(driver, &identity, &mut refreshed).await?;
                continue;
            }
            Err(error) => {
                emitter.failed(&error.message);
                return Err(exhausted(error, attempt, driver));
            }
        }
    }
}

/// 认证类错误（登录态失效）：应刷新凭证，而不是在重取流里死循环。
fn is_auth_error(error: &Error) -> bool {
    error.code == -101
        || error.code == 401
        || error.message.contains("未登录")
        || error.message.contains("登录态失效")
}

/// 重新取流；若因登录态失效失败且本轮尚未刷新过，自动刷新后重试一次。
async fn re_resolve_with_auth_retry<A: resolver::BiliApi>(
    driver: &Driver<A>,
    identity: &TaskIdentity,
    refreshed: &mut bool,
) -> Result<ResolvedMedia> {
    match driver.re_resolve(identity).await {
        Ok(media) => Ok(media),
        Err(error) if is_auth_error(&error) && !*refreshed => {
            *refreshed = true;
            driver.ensure_refreshed().await?;
            driver.re_resolve(identity).await
        }
        Err(error) => Err(error),
    }
}

/// 是否还能重新取流：错误是 ReResolve 且未超过配置上限。
fn can_retry<A: resolver::BiliApi>(error: &Error, attempt: u32, driver: &Driver<A>) -> bool {
    error.is_re_resolve() && attempt < driver.config.max_re_resolve
}

/// 重取次数耗尽：保留错误分类，消息补上"已重试 N 次仍失败"（不吞错误）。
fn exhausted<A: resolver::BiliApi>(error: Error, attempt: u32, driver: &Driver<A>) -> Error {
    if error.is_re_resolve() && attempt >= driver.config.max_re_resolve {
        return Error::new(
            error.kind,
            error.code,
            format!(
                "{}（已重新取流 {attempt} 次仍失败，放弃；可稍后重跑续传）",
                error.message
            ),
        );
    }
    error
}

/// 取最新捕获快照（engine 每轮都上报；无新快照沿用旧 seed）。
fn latest_seed(
    captured: &Arc<Mutex<Option<ProgressSnapshot>>>,
    fallback: Option<ProgressSnapshot>,
) -> Option<ProgressSnapshot> {
    captured
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .or(fallback)
}

/// 建任务 / 续传 / 重下三态。
///
/// dir 是本次下载的交付/临时目录：仅**建新任务**时持久化到 delivery_dir，
/// 批量分层（out_dir/列表标题/owner）的任务 retry 才能回到同一目录续传；
/// 续传分支沿用旧记录（旧行没有该字段时 None，由 CLI 用 -o 兜底）。
fn prepare_task<A: resolver::BiliApi>(
    driver: &Driver<A>,
    task_id: &str,
    media: &ResolvedMedia,
    dir: &Path,
) -> Result<Option<ProgressSnapshot>> {
    match driver.store.get_task(task_id)? {
        None => {
            let mut task = StoredTask::new(
                task_id,
                media.identity.clone(),
                media.title.clone(),
                now_unix_i64(),
            );
            task.owner = media.owner.clone();
            task.delivery_dir = Some(dir.to_path_buf());
            driver.store.add_task(&task)?;
            Ok(None)
        }
        Some(task) => {
            // 只有真正落库为"已完成"（completed_time 有值 = 已移入 completed 表）
            // 才重下。**下载完成但合并未完成的中间态**（engine 快照可能已报
            // Completed，但任务仍在下表）必须走续传，否则 recreate 找不到
            // completed 行直接 Fatal（端到端实测踩到）。
            if task.completed_time.is_some() {
                driver.store.recreate_task(task_id)?;
                return Ok(None);
            }
            // 进行中/暂停/失败/待合并：用旧快照做续传种子（engine 负责 clamp/文件消失清零）。
            Ok(Some(task.snapshot))
        }
    }
}

/// 每路流做 CDN 探测，落到固定临时文件名，尺寸注入 FileSpec。
async fn prepare_targets<A: resolver::BiliApi>(
    driver: &Driver<A>,
    media: &ResolvedMedia,
    dir: &Path,
    task_id: &str,
) -> Result<Vec<FileTarget>> {
    let now = crate::now_unix();
    let mut targets = Vec::with_capacity(media.files.len());
    for spec in &media.files {
        // URL 自带 deadline：已过期不必浪费探测请求，直接走重新取流。
        if let Some(deadline) = spec.deadline {
            if deadline != 0 && deadline <= now {
                return Err(Error::re_resolve(
                    0,
                    format!("媒体链接已过期（deadline={deadline}），需重新取流"),
                ));
            }
        }
        let mut candidates = Vec::with_capacity(spec.backup_urls.len() + 1);
        if !spec.url.trim().is_empty() {
            candidates.push(spec.url.clone());
        }
        candidates.extend(
            spec.backup_urls
                .iter()
                .filter(|url| !url.trim().is_empty())
                .cloned(),
        );
        let probed = driver.probe.choose(&candidates).await?;
        let mut resolved = spec.clone();
        resolved.url = probed.url;
        resolved.backup_urls = Vec::new();
        resolved.size = Some(probed.size);
        let path = match spec.role {
            FileRole::Video => dir.join(mux::merge::temp_video_name(task_id, VIDEO_EXT)),
            FileRole::Audio => dir.join(mux::merge::temp_audio_name(task_id, AUDIO_EXT)),
        };
        targets.push(FileTarget::new(resolved, path));
    }
    Ok(targets)
}

/// 组装合并任务描述（容器/文件名/仅音频决策都在纯函数层）。
///
/// final_stem 覆盖时只替换交付主干（再净化一次，空结果兜底任务 id）；扩展名与
/// 容器决策完全不看覆盖值，行为与单任务一致。
fn build_mux_spec(
    media: &ResolvedMedia,
    dir: &Path,
    task_id: &str,
    final_stem: Option<&str>,
) -> MuxSpec {
    MuxSpec {
        dir: dir.to_path_buf(),
        task_id: task_id.to_owned(),
        video_ext: VIDEO_EXT.to_owned(),
        audio_ext: AUDIO_EXT.to_owned(),
        out_ext: filename::choose_container(media),
        final_stem: match final_stem {
            Some(stem) => filename::sanitize_stem(stem, task_id),
            None => filename::final_stem(media, task_id),
        },
        duration: media.duration.map(|seconds| seconds as f64),
        audio_only: !media.files.iter().any(|spec| spec.role == FileRole::Video),
    }
}

/// 合并放阻塞线程：ffmpeg 进程驱动是同步阻塞的，不占 tokio worker。
async fn run_mux<A: resolver::BiliApi>(
    driver: &Driver<A>,
    spec: MuxSpec,
    emitter: Arc<Emitter>,
) -> Result<PathBuf> {
    let muxer = driver.muxer.clone();
    let join = tokio::task::spawn_blocking(move || {
        let mut on_progress = |percent: u32| emitter.merge(percent);
        muxer.merge(&spec, &mut on_progress)
    })
    .await
    .map_err(|error| Error::fatal(0, format!("合并线程异常结束: {error}")))?;
    join
}

/// unix 秒 -> i64（store 时间列）。
fn now_unix_i64() -> i64 {
    crate::now_unix() as i64
}
