//! M1 回归：ffmpeg 相对路径双前缀（CLI 传相对输出目录时合并 ENOENT）。
//!
//! 根因：runner 把 ffmpeg 的 **cwd 设为 job.dir**，而 argv 里的输入/输出路径又带
//! 相对 dir/ 前缀；cwd 与 argv 两个视角叠加后变成 dir/dir/xxx（端到端实测 ENOENT）。
//! 修复：merge/remux 在拼 argv 前把 job.dir canonicalize 成绝对路径。
//!
//! 本测试用**相对输出目录**驱动真实 ffmpeg（无 ffmpeg 时优雅跳过）：
//! 产物必须落在正确位置、不出现双前缀路径。测试目录在 workspace target/ 下
//! 的唯一子目录，避免并行冲突；不改进程 cwd（cargo test 的 cwd 保持 crate 根）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use mux::merge::{merge_video_audio, remux_audio, MergeJob, MergeOptions, RemuxJob};

/// 测试用临时目录（Drop 清理；位于 target/ 下，不影响 git 工作区）。
struct ScopedDir(PathBuf);

impl ScopedDir {
    fn new() -> Self {
        let exe = std::env::current_exe().expect("current_exe");
        let target_root = exe
            .ancestors()
            .find(|path| path.file_name().is_some_and(|name| name == "target"))
            .expect("测试二进制应位于 target/ 下")
            .to_path_buf();
        let unique = format!(
            "mux_relative_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        );
        let dir = target_root.join(unique);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 从 base 到 target 的相对路径（纯路径计算，不依赖当前 cwd 之外的假设）。
fn relative_from(base: &Path, target: &Path) -> PathBuf {
    let base_components: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();
    let common = base_components
        .iter()
        .zip(target_components.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut out = PathBuf::new();
    for _ in common..base_components.len() {
        out.push("..");
    }
    for component in &target_components[common..] {
        out.push(component.as_os_str());
    }
    out
}

fn ffmpeg() -> Option<PathBuf> {
    mux::locate::which_ffmpeg()
}

/// 直接驱动 ffmpeg 生成测试素材（不经被测 runner，隔离变量）。
fn generate(exe: &Path, dir: &Path, args: &[&str]) {
    let output = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("spawn ffmpeg");
    assert!(
        output.status.success(),
        "素材生成失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Windows 的 std 规范化可能带 \\?\ 前缀（verbatim）；测试里统一剥掉再做相对路径计算。
fn current_dir_plain() -> PathBuf {
    let cwd = std::env::current_dir().expect("cwd");
    let text = cwd.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => cwd,
    }
}

fn gen_video(exe: &Path, dir: &Path, name: &str) {
    generate(
        exe,
        dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=1:size=160x120:rate=10",
            "-c:v",
            "mpeg4",
            "-q:v",
            "10",
            name,
        ],
    );
}

fn gen_audio(exe: &Path, dir: &Path, name: &str) {
    generate(
        exe,
        dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "aac",
            name,
        ],
    );
}

/// 相对输出目录合并：产物必须落在 rel_dir 下，且不存在 dir/dir 双前缀残留。
#[test]
fn merge_with_relative_output_dir_lands_in_the_right_place() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg（相对路径回归需要真实 ffmpeg）");
        return;
    };
    let scoped = ScopedDir::new();
    let cwd = current_dir_plain();
    let dir_abs = scoped.path();
    gen_video(&exe, dir_abs, "video_t1.mp4");
    gen_audio(&exe, dir_abs, "audio_t1.m4a");

    // 被测输入：相对目录（cwd 是 crate 根，路径解析必须与绝对视角一致）。
    let rel_dir = relative_from(&cwd, dir_abs);
    assert!(rel_dir.is_relative(), "rel_dir 应为相对路径: {rel_dir:?}");

    let job = MergeJob {
        exe: &exe,
        dir: &rel_dir,
        task_id: "t1",
        video_ext: "mp4",
        audio_ext: "m4a",
        out_ext: "mp4",
        final_stem: "相对目录回归",
    };
    let delivered = merge_video_audio(&job, &MergeOptions::default(), &mut |_| {})
        .expect("相对输出目录合并不应因 dir/dir 双前缀而 ENOENT");

    // 产物：相对路径返回，但解析到唯一正确目录。
    assert_eq!(delivered, rel_dir.join("相对目录回归.mp4"));
    assert!(
        delivered.is_file(),
        "交付文件应存在: {}",
        delivered.display()
    );
    let delivered_abs = std::fs::canonicalize(&delivered).expect("交付文件应可规范化");
    let dir_canonical = std::fs::canonicalize(dir_abs).expect("测试目录应可规范化");
    assert_eq!(
        delivered_abs.parent(),
        Some(dir_canonical.as_path()),
        "产物目录必须就是 rel_dir 指向的目录，不能出现双前缀"
    );
    let data = std::fs::read(&delivered_abs).expect("读交付文件");
    assert!(data.len() > 1000, "产物过小: {} 字节", data.len());
    assert_eq!(&data[4..8], b"ftyp", "产物应是 mp4 容器");

    // 双前缀路径（dir/dir/...）绝不能存在：目录下不得凭空多出嵌套的相对目录树。
    let nested = dir_abs.join("target");
    assert!(
        !nested.exists(),
        "不得出现 dir/dir 双前缀残留: {}",
        nested.display()
    );
    // 输入临时文件已清理，目录里只剩交付文件。
    assert!(!dir_abs.join("video_t1.mp4").exists());
    assert!(!dir_abs.join("audio_t1.m4a").exists());
}

/// 相对输出目录 remux（音频交付）走同一 canonicalize 修复。
#[test]
fn remux_with_relative_output_dir_lands_in_the_right_place() {
    let Some(exe) = ffmpeg() else {
        eprintln!("skip: 本机无 ffmpeg（相对路径回归需要真实 ffmpeg）");
        return;
    };
    let scoped = ScopedDir::new();
    let cwd = current_dir_plain();
    let dir_abs = scoped.path();
    // fMP4（B站 DASH 音频形态）。
    generate(
        &exe,
        dir_abs,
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

    let rel_dir = relative_from(&cwd, dir_abs);
    let job = RemuxJob {
        exe: &exe,
        dir: &rel_dir,
        task_id: "t2",
        audio_ext: "m4a",
        final_stem: "相对目录音频",
    };
    let delivered = remux_audio(&job, &MergeOptions::default(), &mut |_| {})
        .expect("相对输出目录 remux 不应因 dir/dir 双前缀而 ENOENT");
    assert_eq!(delivered, rel_dir.join("相对目录音频.m4a"));
    assert!(
        delivered.is_file(),
        "交付文件应存在: {}",
        delivered.display()
    );
    let delivered_abs = std::fs::canonicalize(&delivered).expect("交付文件应可规范化");
    let dir_canonical = std::fs::canonicalize(dir_abs).expect("测试目录应可规范化");
    assert_eq!(delivered_abs.parent(), Some(dir_canonical.as_path()));
    let data = std::fs::read(&delivered_abs).expect("读交付文件");
    assert_eq!(&data[4..8], b"ftyp", "remux 产物应是标准容器");

    let nested = dir_abs.join("target");
    assert!(
        !nested.exists(),
        "不得出现 dir/dir 双前缀残留: {}",
        nested.display()
    );
    assert!(!dir_abs.join("audio_t2.m4a").exists());
}
