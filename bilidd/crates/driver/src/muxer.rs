//! 合并接缝：driver 只描述"合并什么"，ffmpeg 怎么跑归 mux crate。
//!
//! 生产实现 FfmpegMuxer 定位 ffmpeg（永远优先安装目录捆绑，缺失回退系统 PATH）
//! 后调用 mux::merge_video_audio / remux_audio；测试注入假合并器，
//! 这样 driver 的编排测试完全不需要 ffmpeg、也不碰真实网络。

use std::path::PathBuf;

use contract::Result;
use mux::{
    locate, merge_video_audio, remux_audio_to, remux_video, ConflictResolution, FFmpegSelection,
    MergeJob, MergeOptions, RemuxJob, WatchdogConfig,
};

/// 一次合并任务描述（全部为已净化/已决策的最终值）。
#[derive(Debug, Clone, PartialEq)]
pub struct MuxSpec {
    /// 临时文件所在目录（engine 下载的落点，也是交付目录）。
    pub dir: PathBuf,
    /// 任务 id（临时文件名前缀 video_/audio_/output_）。
    pub task_id: String,
    /// 视频临时文件扩展名。
    pub video_ext: String,
    /// 音频临时文件扩展名。
    pub audio_ext: String,
    /// 输出容器扩展名（mp4/webm/mkv）。
    pub out_ext: String,
    /// 交付文件名主干（已净化，不含扩展名）。
    pub final_stem: String,
    /// 时长（秒），合并百分比兜底。
    pub duration: Option<f64>,
    /// 仅音频（走 remux_audio_to 而非合并）。
    pub audio_only: bool,
    /// 仅视频（无音轨投稿，走 remux_video 直出封装）。
    pub video_only: bool,
}

/// 合并策略（生产 = ffmpeg；测试 = 假实现）。
pub trait MuxStrategy: Send + Sync {
    /// 合并并交付，返回交付文件路径；进度回调收 0-99 百分比。
    fn merge(&self, spec: &MuxSpec, on_progress: &mut dyn FnMut(u32)) -> Result<PathBuf>;
}

/// 生产合并器：ffmpeg 定位 + mux crate 的 argv/进程驱动/交付改名。
pub struct FfmpegMuxer {
    selection: FFmpegSelection,
    conflict: ConflictResolution,
    watchdog: WatchdogConfig,
}

impl FfmpegMuxer {
    /// 组装合并器。
    pub fn new(selection: FFmpegSelection, conflict: ConflictResolution) -> Self {
        Self {
            selection,
            conflict,
            watchdog: WatchdogConfig::default(),
        }
    }

    /// 可执行文件解析（产品永远自带：安装目录捆绑 → 系统 PATH 回退）。
    fn resolve_exe(&self) -> Result<PathBuf> {
        locate(&self.selection)
    }
}

impl MuxStrategy for FfmpegMuxer {
    fn merge(&self, spec: &MuxSpec, on_progress: &mut dyn FnMut(u32)) -> Result<PathBuf> {
        let exe = self.resolve_exe()?;
        let options = MergeOptions {
            duration: spec.duration,
            aac_adts: false,
            conflict: self.conflict,
            watchdog: self.watchdog,
        };
        if spec.audio_only {
            return remux_audio_to(
                &RemuxJob {
                    exe: &exe,
                    dir: &spec.dir,
                    task_id: &spec.task_id,
                    audio_ext: &spec.audio_ext,
                    final_stem: &spec.final_stem,
                },
                &spec.out_ext,
                &options,
                on_progress,
            );
        }
        if spec.video_only {
            return remux_video(
                &exe,
                &spec.dir,
                &spec.task_id,
                &spec.video_ext,
                &spec.out_ext,
                &spec.final_stem,
                &options,
                on_progress,
            );
        }
        merge_video_audio(
            &MergeJob {
                exe: &exe,
                dir: &spec.dir,
                task_id: &spec.task_id,
                video_ext: &spec.video_ext,
                audio_ext: &spec.audio_ext,
                out_ext: &spec.out_ext,
                final_stem: &spec.final_stem,
            },
            &options,
            on_progress,
        )
    }
}
