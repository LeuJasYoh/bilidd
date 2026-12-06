//! 集成测试：本机 ffmpeg（离线生成微小媒体，不发任何网络请求）。
//!
//! 本机无 ffmpeg 时优雅跳过（eprintln + return），不算失败。
//! 看门狗与 rename 锁测试不依赖 ffmpeg（用系统 sleep/pwsh 与纯文件 IO）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mux::merge::{
    deliver_rename, merge_video_audio, remux_audio, ConflictResolution, MergeJob, MergeOptions,
    RemuxJob,
};
use mux::runner::{run_ffmpeg, WatchdogConfig};

/// 找本机 ffmpeg（PATH）；没有则跳过相关测试。
fn ffmpeg() -> Option<PathBuf> {
    mux::locate::which_ffmpeg()
}

/// 测试用临时目录（唯一名，Drop 清理）。
struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = format!(
            "bilidd_mux_it_{}_{}_{}",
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

/// 直接驱动 ffmpeg 生成素材（不经被测 runner，隔离变量）。
fn generate(exe: &Path, dir: &Path, args: &[&str]) {
    let out = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "素材生成失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 生成 2s 微小视频（mpeg4 恒可用，不依赖 libx264）。
fn gen_video(exe: &Path, dir: &Path, name: &str) {
    generate(
        exe,
        dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=2:size=320x240:rate=10",
            "-c:v",
            "mpeg4",
            "-q:v",
            "5",
            name,
        ],
    );
}

/// 生成 2s AAC 音频（标准 m4a）。
fn gen_audio(exe: &Path, dir: &Path, name: &str) {
    generate(
        exe,
        dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:a",
            "aac",
            name,
        ],
    );
}

/// 扫描 MP4 顶层 box：(类型, 偏移)。
fn top_level_boxes(data: &[u8]) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as u64;
        let typ = String::from_utf8_lossy(&data[pos + 4..pos + 8]).into_owned();
        out.push((typ, pos));
        if size == 0 {
            break; // 延伸到文件尾
        }
        if size == 1 {
            if pos + 16 > data.len() {
                break;
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&data[pos + 8..pos + 16]);
            let large = u64::from_be_bytes(b);
            if large < 16 {
                break;
            }
            pos += large as usize;
        } else {
            if size < 8 {
                break;
            }
            pos += size as usize;
        }
    }
    out
}

#[test]
fn merge_video_audio_to_mp4() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg");
        return;
    };
    let dir = TempDir::new("merge_mp4");
    gen_video(&exe, dir.path(), "video_t1.mp4");
    gen_audio(&exe, dir.path(), "audio_t1.m4a");

    let job = MergeJob {
        exe: &exe,
        dir: dir.path(),
        task_id: "t1",
        video_ext: "mp4",
        audio_ext: "m4a",
        out_ext: "mp4",
        final_stem: "测试标题：冒号",
    };
    let opts = MergeOptions {
        duration: Some(2.0),
        ..Default::default()
    };
    let mut percents: Vec<u32> = Vec::new();
    let delivered = merge_video_audio(&job, &opts, &mut |p| percents.push(p)).unwrap();

    assert_eq!(delivered.file_name().unwrap(), "测试标题：冒号.mp4");
    let data = std::fs::read(&delivered).unwrap();
    assert!(data.len() > 1000, "输出过小");
    assert_eq!(&data[4..8], b"ftyp", "应是 MP4 容器");
    // 进度回调：有值、封顶 99、末尾接近完成（2s 素材必然跑满）。
    assert!(!percents.is_empty(), "应收到进度");
    assert!(percents.iter().all(|p| *p <= 99));
    assert!(
        *percents.iter().max().unwrap() >= 90,
        "percents={percents:?}"
    );
    // 输入临时文件已清理。
    assert!(!dir.path().join("video_t1.mp4").exists());
    assert!(!dir.path().join("audio_t1.m4a").exists());
    assert!(!dir.path().join("output_t1.mp4").exists());
}

#[test]
fn merge_video_audio_to_mkv() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg");
        return;
    };
    let dir = TempDir::new("merge_mkv");
    gen_video(&exe, dir.path(), "video_t1.mp4");
    gen_audio(&exe, dir.path(), "audio_t1.m4a");
    let job = MergeJob {
        exe: &exe,
        dir: dir.path(),
        task_id: "t1",
        video_ext: "mp4",
        audio_ext: "m4a",
        out_ext: "mkv",
        final_stem: "测试MKV",
    };
    let delivered = merge_video_audio(&job, &MergeOptions::default(), &mut |_| {}).unwrap();
    let data = std::fs::read(&delivered).unwrap();
    // EBML 魔数。
    assert_eq!(&data[0..4], &[0x1A, 0x45, 0xDF, 0xA3], "应是 Matroska 容器");
}

#[test]
fn merge_adts_aac_needs_bitstream_filter() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg");
        return;
    };
    let dir = TempDir::new("merge_adts");
    gen_video(&exe, dir.path(), "video_t1.mp4");
    // ADTS AAC（m3u8 来源形态）。
    generate(
        &exe,
        dir.path(),
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:a",
            "aac",
            "-f",
            "adts",
            "audio_t1.aac",
        ],
    );
    let job = MergeJob {
        exe: &exe,
        dir: dir.path(),
        task_id: "t1",
        video_ext: "mp4",
        audio_ext: "aac",
        out_ext: "mp4",
        final_stem: "ADTS合并",
    };
    let opts = MergeOptions {
        aac_adts: true,
        ..Default::default()
    };
    let delivered = merge_video_audio(&job, &opts, &mut |_| {}).unwrap();
    assert!(delivered.is_file());
    // 解码 sanity：输出可被完整解码。
    let out = Command::new(&exe)
        .args(["-i", delivered.to_str().unwrap(), "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "输出应可解码");
}

#[test]
fn remux_fragmented_m4a_to_faststart() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg");
        return;
    };
    let dir = TempDir::new("remux");
    // fMP4（B站 DASH 音频形态）：空 moov + sidx + moof/mdat 序列。
    generate(
        &exe,
        dir.path(),
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "aac",
            "-movflags",
            "+frag_keyframe+empty_moov+default_base_moof",
            "audio_t2.m4a",
        ],
    );
    let input = std::fs::read(dir.path().join("audio_t2.m4a")).unwrap();
    let in_boxes = top_level_boxes(&input);
    assert!(
        in_boxes.iter().any(|(t, _)| t == "moof"),
        "素材应是 fragmented MP4: {in_boxes:?}"
    );

    let job = RemuxJob {
        exe: &exe,
        dir: dir.path(),
        task_id: "t2",
        audio_ext: "m4a",
        final_stem: "歌曲",
    };
    let opts = MergeOptions {
        duration: Some(1.0),
        ..Default::default()
    };
    let delivered = remux_audio(&job, &opts, &mut |_| {}).unwrap();
    assert_eq!(delivered.file_name().unwrap(), "歌曲.m4a");
    let output = std::fs::read(&delivered).unwrap();
    let boxes = top_level_boxes(&output);
    let moov = boxes.iter().find(|(t, _)| t == "moov").map(|(_, p)| *p);
    let mdat = boxes.iter().find(|(t, _)| t == "mdat").map(|(_, p)| *p);
    assert!(
        moov.is_some() && mdat.is_some(),
        "应有 moov/mdat: {boxes:?}"
    );
    assert!(
        moov.unwrap() < mdat.unwrap(),
        "faststart: moov 应在 mdat 前"
    );
    assert!(
        !boxes.iter().any(|(t, _)| t == "moof" || t == "sidx"),
        "remux 后不应再是分片结构: {boxes:?}"
    );
    // 原始输入已清理。
    assert!(!dir.path().join("audio_t2.m4a").exists());
}

#[test]
fn watchdog_kills_silent_process() {
    // 不依赖 ffmpeg：用一个只睡觉、零输出的进程验证看门狗。
    let (exe, args): (PathBuf, Vec<String>) = if cfg!(windows) {
        (
            PathBuf::from("pwsh"),
            vec![
                "-NoProfile".into(),
                "-Command".into(),
                "Start-Sleep -Seconds 30".into(),
            ],
        )
    } else {
        (PathBuf::from("/bin/sleep"), vec!["30".into()])
    };
    let watchdog = WatchdogConfig {
        no_output_timeout: Duration::from_secs(1),
        interval: Duration::from_millis(200),
    };
    let start = Instant::now();
    let outcome = run_ffmpeg(&exe, &args, None, None, watchdog, &mut |_| {});
    assert!(outcome.watchdog_killed, "应被看门狗终止: {outcome:?}");
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "看门狗应及时触发"
    );
    let err = outcome.into_result().unwrap_err();
    assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
}

#[test]
fn dual_pipe_drains_large_stderr_without_deadlock() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg");
        return;
    };
    // -loglevel debug 产生海量 stderr，同时 -progress 持续写 stdout：
    // 单管道读法必然死锁，双管道排干应在数秒内完成。
    let args: Vec<String> = [
        "-y",
        "-nostdin",
        "-loglevel",
        "debug",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=duration=3:size=1280x720:rate=30",
        "-c:v",
        "mpeg4",
        "-progress",
        "pipe:1",
        "-nostats",
        "-f",
        "null",
        "-",
    ]
    .map(String::from)
    .to_vec();
    let start = Instant::now();
    let outcome = run_ffmpeg(
        &exe,
        &args,
        None,
        Some(3.0),
        WatchdogConfig::default(),
        &mut |_| {},
    );
    assert!(start.elapsed() < Duration::from_secs(120), "不应死锁");
    assert_eq!(
        outcome.exit_code,
        Some(0),
        "stderr_tail: {}",
        outcome.stderr_tail
    );
    assert!(!outcome.stderr_tail.is_empty());
    assert!(!outcome.stdout_tail.is_empty());
}

#[test]
fn rename_lock_serializes_concurrent_deliveries() {
    // 4 个并发任务向同一目录交付同名文件：全局锁 + (n) 递增保证互不覆盖。
    let dir = TempDir::new("rename_lock");
    let mut handles = Vec::new();
    for i in 0..4u32 {
        let d = dir.path().to_path_buf();
        handles.push(std::thread::spawn(move || {
            let temp = format!("output_{i}.mp4");
            std::fs::write(d.join(&temp), format!("content-{i}")).unwrap();
            deliver_rename(&d, &temp, "共享.mp4", ConflictResolution::AutoRename).unwrap()
        }));
    }
    let paths: Vec<PathBuf> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    // 4 个互不相同的路径，内容各自完整。
    let mut unique = paths.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 4, "并发交付不得互相覆盖: {paths:?}");
    let mut contents: Vec<String> = paths
        .iter()
        .map(|p| String::from_utf8(std::fs::read(p).unwrap()).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        vec!["content-0", "content-1", "content-2", "content-3"]
    );
}
