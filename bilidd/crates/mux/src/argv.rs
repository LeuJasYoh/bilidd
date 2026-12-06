//! ffmpeg argv 构造（纯函数，配参考向量测试）。
//!
//! 约定：返回的 argv 不含程序名（argv[0] 由 runner 用定位到的 exe 填充）。
//! 全局旗标顺序固定：-y -nostdin -loglevel repeat+info -progress pipe:1 -nostats。
//!
//! 设计要点（D10）：
//! - file: 前缀借鉴 yt-dlp ffmpeg.py 的 _ffmpeg_filename_argument（Unlicense，
//!   可复用）：文件名可能含冒号（Windows 盘符、B站标题），ffmpeg 会把它当协议
//!   分隔符；以 - 开头的文件名会被当选项（ffmpeg 的 -- 语义是坏的）。
//! - -strict unofficial：杜比视界的 dvcC/dvvC 是非标准 MP4 box，不开此旗标
//!   ffmpeg 会丢弃它们，remux 后不再被识别为 DV；对 MKV 无害，故合并路径恒带。
//! - -map 显式选流：一旦有 -map，ffmpeg 默认选流策略失效，必须逐流指明。
//! - -dn -ignore_unknown：丢弃数据流（B站流偶带 timed metadata）、容忍未知流类型。
//! - -movflags +faststart 收窄到 mp4/m4a/mov：moov 前置利于网络播放/严格播放器；
//!   其他容器（mkv/webm/flac/ec3）无此概念，不加。
//! - -nostdin：禁止 ffmpeg 读 stdin 交互键（本进程 stdin 已 null，双保险）。

use std::path::Path;

/// 需要 faststart 的输出扩展名（D10 收窄：仅 mp4 系）。
const FASTSTART_EXTS: [&str; 3] = ["mp4", "m4a", "mov"];

/// 输出扩展名是否属于 mp4 系（ASCII 大小写不敏感）。
pub fn is_faststart_ext(ext: &str) -> bool {
    FASTSTART_EXTS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// 媒体路径 → ffmpeg 文件名参数（借鉴 yt-dlp，Unlicense）。
///
/// - 一律加 file: 前缀，防盘符冒号被当协议、防 - 开头被当选项；
/// - 单独的 - 保留（流式 stdout 语义）；
/// - http(s) URL 原样透传（本协议层不会用到，防御性保留）。
pub fn filename_argument(path: &str) -> String {
    if path == "-" {
        return path.to_string();
    }
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    format!("file:{path}")
}

/// 全局旗标（所有 argv 共用的前缀）。
fn global_flags(argv: &mut Vec<String>) {
    argv.extend(
        [
            "-y",
            "-nostdin",
            "-loglevel",
            "repeat+info",
            "-progress",
            "pipe:1",
            "-nostats",
        ]
        .map(String::from),
    );
}

/// 合并可选参数。
#[derive(Debug, Clone, Default)]
pub struct MergeArgsOptions {
    /// 音频是 ADTS AAC（m3u8 来源）：mp4 容器需要 aac_adtstoasc 比特流过滤
    /// 把 ADTS 头转成 AudioSpecificConfig（借鉴 yt-dlp ffmpeg.py:834/893）。
    pub aac_adts: bool,
}

/// DASH video+audio 无损合并 argv。
///
/// 输入 0 = 视频，输入 1 = 音频；输出容器由调用方经 container 模块决策。
pub fn merge_args(
    video: &Path,
    audio: &Path,
    output: &Path,
    opts: &MergeArgsOptions,
) -> Vec<String> {
    let mut argv = Vec::with_capacity(32);
    global_flags(&mut argv);
    argv.extend(["-i".into(), filename_argument(&video.to_string_lossy())]);
    argv.extend(["-i".into(), filename_argument(&audio.to_string_lossy())]);
    // 显式选流：视频取输入 0 的第一路视频，音频取输入 1 的第一路音频。
    argv.extend(["-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into()]);
    argv.extend(["-c".into(), "copy".into()]);
    argv.extend(["-strict".into(), "unofficial".into()]);
    argv.extend(["-dn".into(), "-ignore_unknown".into()]);
    if opts.aac_adts {
        argv.extend(["-bsf:a".into(), "aac_adtstoasc".into()]);
    }
    push_faststart(&mut argv, output);
    argv.push(filename_argument(&output.to_string_lossy()));
    argv
}

/// 独立音频 remux argv（fMP4 → 标准容器）。
///
/// B站 DASH 音频是 fragmented MP4（ftyp + 空 moov + sidx + moof/mdat 序列），
/// foobar2000 等严格播放器即使扩展名是 .m4a 也拒认。-c copy 只重写容器；
/// +faststart 把 moov 前置（非 mov 容器会静默忽略，但按 D10 只在 mp4 系加）。
pub fn remux_args(input: &Path, output: &Path) -> Vec<String> {
    let mut argv = Vec::with_capacity(28);
    global_flags(&mut argv);
    argv.extend(["-i".into(), filename_argument(&input.to_string_lossy())]);
    argv.extend(["-map".into(), "0:a:0".into()]);
    argv.extend(["-c".into(), "copy".into()]);
    argv.extend(["-strict".into(), "unofficial".into()]);
    argv.extend(["-dn".into(), "-ignore_unknown".into()]);
    push_faststart(&mut argv, output);
    argv.push(filename_argument(&output.to_string_lossy()));
    argv
}

/// 仅 mp4/m4a/mov 输出追加 -movflags +faststart。
fn push_faststart(argv: &mut Vec<String>, output: &Path) {
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if is_faststart_ext(ext) {
        argv.extend(["-movflags".into(), "+faststart".into()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 参考向量：默认选项的合并 argv 必须逐字节等于此表（顺序敏感）。
    #[test]
    fn merge_argv_reference_vector() {
        let argv = merge_args(
            Path::new("video_1.mp4"),
            Path::new("audio_1.m4a"),
            Path::new("output_1.mp4"),
            &MergeArgsOptions::default(),
        );
        assert_eq!(
            argv,
            vec![
                "-y",
                "-nostdin",
                "-loglevel",
                "repeat+info",
                "-progress",
                "pipe:1",
                "-nostats",
                "-i",
                "file:video_1.mp4",
                "-i",
                "file:audio_1.m4a",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c",
                "copy",
                "-strict",
                "unofficial",
                "-dn",
                "-ignore_unknown",
                "-movflags",
                "+faststart",
                "file:output_1.mp4",
            ]
        );
    }

    #[test]
    fn remux_argv_reference_vector() {
        let argv = remux_args(Path::new("audio_1.m4a"), Path::new("remux_1.m4a"));
        assert_eq!(
            argv,
            vec![
                "-y",
                "-nostdin",
                "-loglevel",
                "repeat+info",
                "-progress",
                "pipe:1",
                "-nostats",
                "-i",
                "file:audio_1.m4a",
                "-map",
                "0:a:0",
                "-c",
                "copy",
                "-strict",
                "unofficial",
                "-dn",
                "-ignore_unknown",
                "-movflags",
                "+faststart",
                "file:remux_1.m4a",
            ]
        );
    }

    #[test]
    fn faststart_only_for_mp4_family() {
        for ext in ["mp4", "m4a", "mov", "MP4", "M4A"] {
            let out = format!("output_1.{ext}");
            let argv = merge_args(
                Path::new("v.mp4"),
                Path::new("a.m4a"),
                Path::new(&out),
                &MergeArgsOptions::default(),
            );
            assert!(
                argv.windows(2).any(|w| w == ["-movflags", "+faststart"]),
                "ext {ext} 应有 faststart"
            );
        }
        for ext in ["mkv", "webm", "flac", "ec3", "mp3", ""] {
            let out = format!("output_1.{ext}");
            let argv = merge_args(
                Path::new("v.mp4"),
                Path::new("a.m4a"),
                Path::new(&out),
                &MergeArgsOptions::default(),
            );
            assert!(
                !argv.iter().any(|a| a == "-movflags"),
                "ext {ext} 不应有 faststart"
            );
            let argv = remux_args(Path::new("a.m4a"), Path::new(&out));
            assert!(!argv.iter().any(|a| a == "-movflags"));
        }
    }

    #[test]
    fn aac_adts_flag_adds_bitstream_filter() {
        let opts = MergeArgsOptions { aac_adts: true };
        let argv = merge_args(
            Path::new("v.mp4"),
            Path::new("a.m4a"),
            Path::new("o.mp4"),
            &opts,
        );
        assert!(argv.windows(2).any(|w| w == ["-bsf:a", "aac_adtstoasc"]));
        // 默认不带
        let argv = merge_args(
            Path::new("v.mp4"),
            Path::new("a.m4a"),
            Path::new("o.mp4"),
            &MergeArgsOptions::default(),
        );
        assert!(!argv.iter().any(|a| a == "-bsf:a"));
    }

    #[test]
    fn filename_argument_protects_colon_and_dash() {
        // Windows 盘符冒号：file: 前缀后 ffmpeg 按 file 协议处理剩余部分。
        assert_eq!(
            filename_argument("D:\\下载\\标题：冒号.mp4"),
            "file:D:\\下载\\标题：冒号.mp4"
        );
        // 相对路径内嵌冒号（B站标题常含冒号）。
        assert_eq!(filename_argument("标题:冒号.mp4"), "file:标题:冒号.mp4");
        // - 开头防被当选项。
        assert_eq!(filename_argument("-weird.mp4"), "file:-weird.mp4");
        // 单独 - 保留流式语义。
        assert_eq!(filename_argument("-"), "-");
        // http(s) 透传。
        assert_eq!(
            filename_argument("https://cdn.example/v.mp4"),
            "https://cdn.example/v.mp4"
        );
    }

    #[test]
    fn progress_flags_are_global_prefix() {
        let argv = remux_args(Path::new("a.m4a"), Path::new("o.m4a"));
        // -progress/-nostats/-loglevel 必须在任何 -i 之前（全局选项）。
        let first_input = argv.iter().position(|a| a == "-i").unwrap();
        for flag in ["-progress", "-nostats", "-loglevel", "-y", "-nostdin"] {
            let pos = argv.iter().position(|a| a == flag).unwrap();
            assert!(pos < first_input, "{flag} 应在输入之前");
        }
        assert!(argv.windows(2).any(|w| w == ["-progress", "pipe:1"]));
        assert!(argv.windows(2).any(|w| w == ["-loglevel", "repeat+info"]));
    }
}
