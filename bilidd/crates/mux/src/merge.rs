//! 合并/remux 编排 + 崩溃恢复 + 全局 rename 锁（IO 边缘，决策纯函数化）。
//!
//! 设计参考 stanzhai mux/lib.rs（GPL，只借设计）：
//! - 临时名约定：video_{task_id}.{ext} / audio_{task_id}.{ext} /
//!   output_{task_id}.{ext}；remux 临时名故意用 remux_ 前缀而非 output_——
//!   "只剩 output_ = 已合并"的崩溃恢复语义必须唯一，不能依赖容器种类数。
//! - 崩溃恢复：ffmpeg 已退出但改名前崩溃 → 目录里只剩 output_ 临时文件
//!   （输入已被清理）→ 跳过 ffmpeg 直接交付。输入输出都在 → 重跑合并
//!   （-y 覆盖半成品）。输入缺失且无 output_ → ReResolve 重新下载。
//! - 全局 rename 锁：多任务同目录收尾时，"查重名 → 定目标 → rename"
//!   必须串行，否则并发任务互相覆盖。锁是进程级 static（跨目录也串行，
//!   收尾极短，代价可忽略）。
//! - 交付优先：rename 成功后清理输入临时文件是尽力而为，失败不影响交付。
//!
//! 文件名净化（非法字符过滤）是 engine/store 的职责（D11），本模块收到的
//! final_stem 视为已净化；冲突 (n) 递增在这里做。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use contract::{Error, Result};

use crate::argv::{self, MergeArgsOptions};
use crate::runner::{self, WatchdogConfig};

/// 临时视频文件名。
pub fn temp_video_name(task_id: &str, ext: &str) -> String {
    format!("video_{task_id}.{ext}")
}

/// 临时音频文件名。
pub fn temp_audio_name(task_id: &str, ext: &str) -> String {
    format!("audio_{task_id}.{ext}")
}

/// 合并输出临时文件名（崩溃恢复的识别标志）。
pub fn temp_output_name(task_id: &str, ext: &str) -> String {
    format!("output_{task_id}.{ext}")
}

/// remux 输出临时文件名：故意不用 output_ 前缀（见模块注释）。
pub fn temp_remux_name(task_id: &str, ext: &str) -> String {
    format!("remux_{task_id}.{ext}")
}

/// 合并计划（纯决策，输入 = 三个临时文件的存在性）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergePlan {
    /// 输入齐全 → 跑 ffmpeg（output_ 残留也重跑，-y 覆盖半成品）。
    RunFfmpeg,
    /// 只剩 output_ → 已合并未改名（崩溃恢复），直接交付。
    AlreadyMerged,
    /// 输入缺失且无 output_ → 无法合并，需重新下载。
    MissingInputs,
}

/// 崩溃恢复决策表（纯函数）。
pub fn plan_merge(video_exists: bool, audio_exists: bool, output_exists: bool) -> MergePlan {
    if video_exists && audio_exists {
        MergePlan::RunFfmpeg
    } else if output_exists && !video_exists && !audio_exists {
        MergePlan::AlreadyMerged
    } else {
        MergePlan::MissingInputs
    }
}

/// remux 崩溃恢复决策：输入在 → 重跑；只剩 remux_ 输出 → 直接交付。
pub fn plan_remux(input_exists: bool, remuxed_exists: bool) -> MergePlan {
    if input_exists {
        MergePlan::RunFfmpeg
    } else if remuxed_exists {
        MergePlan::AlreadyMerged
    } else {
        MergePlan::MissingInputs
    }
}

/// 重名冲突策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictResolution {
    /// 保留两者：新文件自动改名 name (n).ext（默认）。
    #[default]
    AutoRename,
    /// 覆盖已存在目标。
    Overwrite,
}

/// 合并选项。
#[derive(Debug, Clone)]
pub struct MergeOptions {
    /// 任务元数据时长（秒），进度百分比兜底；ffmpeg 自报后接管。
    pub duration: Option<f64>,
    /// 音频为 ADTS AAC（m3u8 来源）时置 true。
    pub aac_adts: bool,
    /// 交付重名策略。
    pub conflict: ConflictResolution,
    /// 看门狗参数（测试注入小阈值）。
    pub watchdog: WatchdogConfig,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            duration: None,
            aac_adts: false,
            conflict: ConflictResolution::AutoRename,
            watchdog: WatchdogConfig::default(),
        }
    }
}

/// 合并任务定位（exe + 目录 + 临时名要素 + 交付名）。
pub struct MergeJob<'a> {
    pub exe: &'a Path,
    pub dir: &'a Path,
    pub task_id: &'a str,
    /// 视频临时文件扩展名。
    pub video_ext: &'a str,
    /// 音频临时文件扩展名。
    pub audio_ext: &'a str,
    /// 输出容器扩展名（由 container 模块决策）。
    pub out_ext: &'a str,
    /// 交付文件名主干（已净化，不含扩展名）。
    pub final_stem: &'a str,
}

/// 独立音频 remux 任务定位。
pub struct RemuxJob<'a> {
    pub exe: &'a Path,
    pub dir: &'a Path,
    pub task_id: &'a str,
    /// 音频扩展名（输入输出同扩展名：m4a/flac/ec3）。
    pub audio_ext: &'a str,
    pub final_stem: &'a str,
}

/// 全局 rename 锁：跨任务串行收尾（查重名 → 定目标 → rename 原子段）。
static RENAME_LOCK: Mutex<()> = Mutex::new(());

/// 锁恢复：收尾锁只保护 rename 序列，无共享数据不变量，中毒后继续用。
fn rename_guard() -> MutexGuard<'static, ()> {
    RENAME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 合并 video+audio → out_ext 容器并交付，返回交付文件路径。
///
/// 进度回调收 0-99 百分比（去重后）；崩溃恢复路径不触发回调。
pub fn merge_video_audio(
    job: &MergeJob<'_>,
    opts: &MergeOptions,
    on_progress: &mut dyn FnMut(u32),
) -> Result<PathBuf> {
    let vname = temp_video_name(job.task_id, job.video_ext);
    let aname = temp_audio_name(job.task_id, job.audio_ext);
    let oname = temp_output_name(job.task_id, job.out_ext);
    // runner 会把 ffmpeg 的 cwd 设为 dir；若 argv 里的路径仍是相对的 dir/xxx，
    // 相对 cwd 解析会变成 dir/dir/xxx（端到端实测踩到：CLI 传相对输出目录）。
    // 统一规范化为绝对路径，cwd 与 argv 两个视角下都唯一。
    let dir_abs = std::fs::canonicalize(job.dir).unwrap_or_else(|_| job.dir.to_path_buf());
    let plan = plan_merge(
        job.dir.join(&vname).is_file(),
        job.dir.join(&aname).is_file(),
        job.dir.join(&oname).is_file(),
    );
    match plan {
        MergePlan::MissingInputs => {
            return Err(Error::re_resolve(
                0,
                "合并输入缺失（视频/音频临时文件不存在），需重新下载。",
            ));
        }
        MergePlan::AlreadyMerged => {
            // 崩溃恢复：只剩 output_ = 已合并未改名，直接交付。
        }
        MergePlan::RunFfmpeg => {
            let args = argv::merge_args(
                &dir_abs.join(&vname),
                &dir_abs.join(&aname),
                &dir_abs.join(&oname),
                &MergeArgsOptions {
                    aac_adts: opts.aac_adts,
                },
            );
            let outcome = runner::run_ffmpeg(
                job.exe,
                &args,
                Some(&dir_abs),
                opts.duration,
                opts.watchdog,
                on_progress,
            );
            outcome.into_result()?;
        }
    }
    let final_name = format!("{}.{}", job.final_stem, job.out_ext);
    let delivered = deliver_rename(job.dir, &oname, &final_name, opts.conflict)?;
    // 交付已成功：清理输入是尽力而为，失败不影响交付结果。
    safe_remove(job.dir, &[vname, aname]);
    Ok(delivered)
}

/// 独立音频 remux（fMP4 → 标准容器）并交付，返回交付文件路径。
pub fn remux_audio(
    job: &RemuxJob<'_>,
    opts: &MergeOptions,
    on_progress: &mut dyn FnMut(u32),
) -> Result<PathBuf> {
    remux_audio_to(job, job.audio_ext, opts, on_progress)
}

/// 独立音频 remux 到指定目标容器扩展名（如 audio_*.m4a → *.flac / *.m4a）。
pub fn remux_audio_to(
    job: &RemuxJob<'_>,
    out_ext: &str,
    opts: &MergeOptions,
    on_progress: &mut dyn FnMut(u32),
) -> Result<PathBuf> {
    let iname = temp_audio_name(job.task_id, job.audio_ext);
    let rname = temp_remux_name(job.task_id, out_ext);
    remux_single(
        job.exe,
        job.dir,
        &iname,
        &rname,
        out_ext,
        job.final_stem,
        "音频临时文件缺失，需重新下载。",
        opts,
        on_progress,
    )
}

/// 独立视频 remux（无音轨投稿 fMP4 → mp4/mkv）并交付。
#[allow(clippy::too_many_arguments)]
pub fn remux_video(
    exe: &Path,
    dir: &Path,
    task_id: &str,
    video_ext: &str,
    out_ext: &str,
    final_stem: &str,
    opts: &MergeOptions,
    on_progress: &mut dyn FnMut(u32),
) -> Result<PathBuf> {
    let iname = temp_video_name(task_id, video_ext);
    let rname = temp_remux_name(task_id, out_ext);
    remux_single(
        exe,
        dir,
        &iname,
        &rname,
        out_ext,
        final_stem,
        "视频临时文件缺失，需重新下载。",
        opts,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn remux_single(
    exe: &Path,
    dir: &Path,
    iname: &str,
    rname: &str,
    out_ext: &str,
    final_stem: &str,
    missing_msg: &str,
    opts: &MergeOptions,
    on_progress: &mut dyn FnMut(u32),
) -> Result<PathBuf> {
    let dir_abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let plan = plan_remux(dir.join(iname).is_file(), dir.join(rname).is_file());
    match plan {
        MergePlan::MissingInputs => {
            return Err(Error::re_resolve(0, missing_msg));
        }
        MergePlan::AlreadyMerged => {
            // 崩溃恢复：remux 已完成未改名。
        }
        MergePlan::RunFfmpeg => {
            let args = argv::remux_args(&dir_abs.join(iname), &dir_abs.join(rname));
            let outcome = runner::run_ffmpeg(
                exe,
                &args,
                Some(&dir_abs),
                opts.duration,
                opts.watchdog,
                on_progress,
            );
            outcome.into_result()?;
        }
    }
    let final_name = format!("{final_stem}.{out_ext}");
    let delivered = deliver_rename(dir, rname, &final_name, opts.conflict)?;
    safe_remove(dir, &[iname.to_owned()]);
    Ok(delivered)
}

/// 全局锁下交付改名：临时名 → 最终名，冲突按策略解决。
///
/// engine 的纯视频交付（无需合并）也走这里，共享同一把锁。
pub fn deliver_rename(
    dir: &Path,
    temp_name: &str,
    final_name: &str,
    conflict: ConflictResolution,
) -> Result<PathBuf> {
    let src = dir.join(temp_name);
    if !src.is_file() {
        return Err(Error::fatal(
            0,
            format!("交付失败：临时文件不存在 {}", src.display()),
        ));
    }
    let _guard = rename_guard();
    let desired = dir.join(final_name);
    let target = if !desired.exists() {
        desired
    } else {
        match conflict {
            ConflictResolution::Overwrite => {
                std::fs::remove_file(&desired).map_err(|e| {
                    Error::fatal(0, format!("无法覆盖已存在文件 {}: {e}", desired.display()))
                })?;
                desired
            }
            ConflictResolution::AutoRename => {
                let stem = Path::new(final_name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(final_name);
                let ext = Path::new(final_name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| format!(".{e}"))
                    .unwrap_or_default();
                let mut n = 1u32;
                loop {
                    let candidate = dir.join(format!("{stem} ({n}){ext}"));
                    if !candidate.exists() {
                        break candidate;
                    }
                    n += 1;
                }
            }
        }
    };
    std::fs::rename(&src, &target).map_err(|e| {
        Error::fatal(
            0,
            format!("重命名失败 {} → {}: {e}", src.display(), target.display()),
        )
    })?;
    Ok(target)
}

/// 尽力清理：文件不存在视为成功；其他错误忽略（交付优先）。
fn safe_remove(dir: &Path, names: &[String]) {
    for name in names {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_names_follow_convention() {
        assert_eq!(temp_video_name("t1", "mp4"), "video_t1.mp4");
        assert_eq!(temp_audio_name("t1", "m4a"), "audio_t1.m4a");
        assert_eq!(temp_output_name("t1", "mkv"), "output_t1.mkv");
        assert_eq!(temp_remux_name("t1", "m4a"), "remux_t1.m4a");
        // remux 前缀必须不同于 output_（崩溃恢复语义唯一性）。
        assert!(!temp_remux_name("t1", "m4a").starts_with("output_"));
    }

    #[test]
    fn merge_plan_decision_table() {
        use MergePlan::*;
        // 输入齐全 → 重跑（无论 output 是否残留）。
        assert_eq!(plan_merge(true, true, false), RunFfmpeg);
        assert_eq!(plan_merge(true, true, true), RunFfmpeg);
        // 只剩 output → 崩溃恢复直接交付。
        assert_eq!(plan_merge(false, false, true), AlreadyMerged);
        // 其余组合都是输入缺失。
        assert_eq!(plan_merge(false, false, false), MissingInputs);
        assert_eq!(plan_merge(true, false, false), MissingInputs);
        assert_eq!(plan_merge(false, true, false), MissingInputs);
        assert_eq!(plan_merge(true, false, true), MissingInputs);
        assert_eq!(plan_merge(false, true, true), MissingInputs);
    }

    #[test]
    fn remux_plan_decision_table() {
        use MergePlan::*;
        assert_eq!(plan_remux(true, false), RunFfmpeg);
        assert_eq!(plan_remux(true, true), RunFfmpeg);
        assert_eq!(plan_remux(false, true), AlreadyMerged);
        assert_eq!(plan_remux(false, false), MissingInputs);
    }

    /// 测试用临时目录（唯一名，Drop 清理）。
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "bilidd_mux_{}_{}_{}",
                tag,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let dir = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn deliver_rename_auto_increment_conflict() {
        let dir = TempDir::new("rename");
        std::fs::write(dir.path().join("output_t.mp4"), b"first").unwrap();
        let p1 = deliver_rename(
            dir.path(),
            "output_t.mp4",
            "标题.mp4",
            ConflictResolution::AutoRename,
        )
        .unwrap();
        assert_eq!(p1.file_name().unwrap(), "标题.mp4");
        // 第二次交付同名 → (1) 递增。
        std::fs::write(dir.path().join("output_t.mp4"), b"second").unwrap();
        let p2 = deliver_rename(
            dir.path(),
            "output_t.mp4",
            "标题.mp4",
            ConflictResolution::AutoRename,
        )
        .unwrap();
        assert_eq!(p2.file_name().unwrap(), "标题 (1).mp4");
        // 第三次 → (2)。
        std::fs::write(dir.path().join("output_t.mp4"), b"third").unwrap();
        let p3 = deliver_rename(
            dir.path(),
            "output_t.mp4",
            "标题.mp4",
            ConflictResolution::AutoRename,
        )
        .unwrap();
        assert_eq!(p3.file_name().unwrap(), "标题 (2).mp4");
        assert_eq!(std::fs::read(&p1).unwrap(), b"first");
        assert_eq!(std::fs::read(&p2).unwrap(), b"second");
    }

    #[test]
    fn deliver_rename_overwrite_conflict() {
        let dir = TempDir::new("overwrite");
        std::fs::write(dir.path().join("标题.mp4"), b"old").unwrap();
        std::fs::write(dir.path().join("output_t.mp4"), b"new").unwrap();
        let p = deliver_rename(
            dir.path(),
            "output_t.mp4",
            "标题.mp4",
            ConflictResolution::Overwrite,
        )
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
    }

    #[test]
    fn deliver_rename_missing_temp_is_fatal() {
        let dir = TempDir::new("missing");
        let e = deliver_rename(
            dir.path(),
            "output_t.mp4",
            "标题.mp4",
            ConflictResolution::AutoRename,
        )
        .unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
        assert!(e.message.contains("临时文件不存在"));
    }

    #[test]
    fn merge_missing_inputs_is_re_resolve() {
        let dir = TempDir::new("merge_missing");
        let job = MergeJob {
            exe: Path::new("Z:/missing/ffmpeg.exe"),
            dir: dir.path(),
            task_id: "t1",
            video_ext: "mp4",
            audio_ext: "m4a",
            out_ext: "mp4",
            final_stem: "标题",
        };
        let e = merge_video_audio(&job, &MergeOptions::default(), &mut |_| {}).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::ReResolve);
    }

    #[test]
    fn crash_recovery_delivers_without_ffmpeg() {
        // 只剩 output_ 临时文件：exe 指向不存在路径也必须成功（证明没 spawn）。
        let dir = TempDir::new("recover");
        std::fs::write(dir.path().join("output_t1.mp4"), b"merged").unwrap();
        let job = MergeJob {
            exe: Path::new("Z:/missing/ffmpeg.exe"),
            dir: dir.path(),
            task_id: "t1",
            video_ext: "mp4",
            audio_ext: "m4a",
            out_ext: "mp4",
            final_stem: "标题",
        };
        let mut called = false;
        let p = merge_video_audio(&job, &MergeOptions::default(), &mut |_| {
            called = true;
        })
        .unwrap();
        assert!(!called, "崩溃恢复路径不应触发进度回调");
        assert_eq!(p.file_name().unwrap(), "标题.mp4");
        assert_eq!(std::fs::read(&p).unwrap(), b"merged");
        assert!(!dir.path().join("output_t1.mp4").exists());
    }

    #[test]
    fn remux_crash_recovery_delivers_without_ffmpeg() {
        let dir = TempDir::new("remux_recover");
        std::fs::write(dir.path().join("remux_t1.m4a"), b"remuxed").unwrap();
        let job = RemuxJob {
            exe: Path::new("Z:/missing/ffmpeg.exe"),
            dir: dir.path(),
            task_id: "t1",
            audio_ext: "m4a",
            final_stem: "歌曲",
        };
        let p = remux_audio(&job, &MergeOptions::default(), &mut |_| {}).unwrap();
        assert_eq!(p.file_name().unwrap(), "歌曲.m4a");
        assert_eq!(std::fs::read(&p).unwrap(), b"remuxed");
    }
}
