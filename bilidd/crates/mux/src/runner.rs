//! ffmpeg 进程驱动：双管道同时排干 + 无输出看门狗（IO 边缘）。
//!
//! 设计参考 stanzhai ffmpeg/runner.rs 与 yt-dlp 的 communicate 模式
//! （GPL 只借设计；双管道排干是公共工程常识）：
//! - stdout（-progress 机器可读进度）与 stderr（诊断日志）必须同时读：
//!   任一管道写满 OS 缓冲都会让 ffmpeg 阻塞在 write 上形成死锁。
//!   stderr 放独立线程排干，调用线程读 stdout 并回调进度。
//! - 看门狗：no_output_timeout（生产 300s）内两管道都无新行 → 判定卡死，
//!   先置 fired 标志再 kill（退出码只会说"被终止"，标志区分真失败与超时）。
//! - 两管道 EOF 后刷新 last_output：ffmpeg 关管道后的收尾 flush 是正常
//!   工作不是卡死，不刷新会让看门狗误杀即将成功的任务。
//! - stderr 保留 500 行尾迹（-nostats 下 stderr 安静，多留诊断），
//!   stdout 保留 40 行（纯进度，少留）。
//! - Child 放进 Arc<Mutex<>>：看门狗线程拿锁 kill，主线程收尾拿锁 wait，
//!   跨平台且不需要 libc/taskkill 外部依赖。

use std::collections::VecDeque;
use std::io::BufRead;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::errors;
use crate::progress::ProgressParser;

/// 生产看门狗阈值：300s 无输出判卡死。
pub const NO_OUTPUT_TIMEOUT_SECS: u64 = 300;
/// 生产看门狗巡检间隔：5s。
pub const WATCHDOG_INTERVAL_SECS: u64 = 5;
/// stderr 尾迹行数上限（诊断用）。
const STDERR_KEEP_LINES: usize = 500;
/// stdout 尾迹行数上限。
const STDOUT_KEEP_LINES: usize = 40;

/// 看门狗参数（测试注入秒级以下阈值）。
#[derive(Debug, Clone, Copy)]
pub struct WatchdogConfig {
    /// 两管道连续无新行的最长时间。
    pub no_output_timeout: Duration,
    /// 巡检间隔。
    pub interval: Duration,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            no_output_timeout: Duration::from_secs(NO_OUTPUT_TIMEOUT_SECS),
            interval: Duration::from_secs(WATCHDOG_INTERVAL_SECS),
        }
    }
}

/// 一次 ffmpeg 运行的原始报告（分类成 contract::Error 见 into_result）。
#[derive(Debug)]
pub struct RunOutcome {
    /// 退出码；被信号终止（unix）为 None。
    pub exit_code: Option<i32>,
    /// stderr 尾迹（错误映射的输入）。
    pub stderr_tail: String,
    /// stdout 尾迹（诊断用）。
    pub stdout_tail: String,
    /// 是否被看门狗终止。
    pub watchdog_killed: bool,
    /// 启动失败原因（exe 不存在等）。
    pub spawn_error: Option<String>,
}

impl RunOutcome {
    /// 是否成功（退出码 0 且未被看门狗终止、无启动错误）。
    pub fn success(&self) -> bool {
        self.spawn_error.is_none() && !self.watchdog_killed && self.exit_code == Some(0)
    }

    /// 归一到契约错误三分类。
    pub fn into_result(self) -> contract::Result<()> {
        if let Some(detail) = &self.spawn_error {
            return Err(errors::spawn_error(detail));
        }
        if self.watchdog_killed {
            return Err(errors::watchdog_error());
        }
        if self.exit_code == Some(0) {
            return Ok(());
        }
        Err(errors::exit_error(self.exit_code, &self.stderr_tail))
    }
}

/// 驱动一次 ffmpeg 运行到终态。
///
/// - args 不含程序名（argv 构造见 crate::argv）；
/// - on_progress 收到去重后的百分比（0-99），在调用线程同步回调；
/// - 本函数阻塞直到进程退出/被看门狗终止。
pub fn run_ffmpeg(
    exe: &Path,
    args: &[String],
    cwd: Option<&Path>,
    preset_duration: Option<f64>,
    watchdog: WatchdogConfig,
    on_progress: &mut dyn FnMut(u32),
) -> RunOutcome {
    let mut command = Command::new(exe);
    command
        .args(args)
        // ffmpeg 会读 stdin 等交互键（[q] 退出）；本进程无控制台，
        // 置 null + argv 里的 -nostdin 双保险。
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW：GUI 场景下不闪控制台窗口。
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return RunOutcome {
                exit_code: None,
                stderr_tail: String::new(),
                stdout_tail: String::new(),
                watchdog_killed: false,
                spawn_error: Some(e.to_string()),
            };
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(child));

    // 共享状态：时长解析器（stderr 线程喂 Duration，主线程算百分比）、
    // 最后输出时刻（看门狗依据）、fired/stop 标志。
    let parser = Arc::new(Mutex::new(ProgressParser::new(preset_duration)));
    let last_output = Arc::new(Mutex::new(Instant::now()));
    let fired = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    // stderr 独立线程：排干 + 喂时长 + 留尾迹。
    let stderr_handle = {
        let last_output = Arc::clone(&last_output);
        let parser = Arc::clone(&parser);
        std::thread::spawn(move || {
            let mut tail: VecDeque<String> = VecDeque::new();
            if let Some(stderr) = stderr {
                for line in std::io::BufReader::new(stderr).split(b'\n') {
                    let Ok(bytes) = line else { break };
                    touch(&last_output);
                    let line = String::from_utf8_lossy(&bytes)
                        .trim_end_matches('\r')
                        .to_string();
                    lock(&parser).feed_stderr(&line);
                    push_tail(&mut tail, line, STDERR_KEEP_LINES);
                }
            }
            // 管道关闭不是静默，是输出结束。
            touch(&last_output);
            tail.into_iter().collect::<Vec<_>>().join("\n")
        })
    };

    // 看门狗线程：巡检最后输出时刻，超时先置标志再 kill。
    let watchdog_handle = {
        let last_output = Arc::clone(&last_output);
        let fired = Arc::clone(&fired);
        let stop = Arc::clone(&stop);
        let child = Arc::clone(&child);
        std::thread::spawn(move || loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(watchdog.interval);
            if stop.load(Ordering::Acquire) {
                return;
            }
            if lock(&last_output).elapsed() >= watchdog.no_output_timeout {
                fired.store(true, Ordering::Release);
                // 已退出的进程 kill 是无害 no-op。
                let _ = lock(&child).kill();
                return;
            }
        })
    };

    // 调用线程读 stdout 进度（与 stderr 线程并行，两管道同时排干）。
    let mut stdout_tail: VecDeque<String> = VecDeque::new();
    let mut last_percent: Option<u32> = None;
    if let Some(stdout) = stdout {
        for line in std::io::BufReader::new(stdout).split(b'\n') {
            let Ok(bytes) = line else { break };
            touch(&last_output);
            let line = String::from_utf8_lossy(&bytes)
                .trim_end_matches('\r')
                .to_string();
            push_tail(&mut stdout_tail, line.clone(), STDOUT_KEEP_LINES);
            if let Some(percent) = lock(&parser).percent_from_line(&line) {
                // 去重：同百分比不重复回调。
                if last_percent != Some(percent) {
                    last_percent = Some(percent);
                    on_progress(percent);
                }
            }
        }
    }
    // 两管道均已 EOF：刷新时刻，防止看门狗把收尾 flush 误判为卡死。
    touch(&last_output);

    let stderr_tail = stderr_handle.join().unwrap_or_default();
    stop.store(true, Ordering::Release);
    let _ = watchdog_handle.join();
    // 管道已 EOF，进程正常应在退出中；wait 收尸拿退出码。
    let exit_code = lock(&child).wait().ok().and_then(|status| status.code());

    RunOutcome {
        exit_code,
        stderr_tail,
        stdout_tail: stdout_tail.into_iter().collect::<Vec<_>>().join("\n"),
        watchdog_killed: fired.load(Ordering::Acquire),
        spawn_error: None,
    }
}

/// 锁恢复：看门狗/排干线程 panic 不应让整条管线死锁；
/// 这些锁只保护时刻/解析器等无跨线程不变量的状态，中毒后继续用是安全的。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 刷新最后输出时刻。
fn touch(last_output: &Mutex<Instant>) {
    *lock(last_output) = Instant::now();
}

/// 有界尾迹：满了丢最旧。
fn push_tail(tail: &mut VecDeque<String>, line: String, cap: usize) {
    if tail.len() == cap {
        tail.pop_front();
    }
    tail.push_back(line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    #[test]
    fn watchdog_defaults_are_300s_5s() {
        let w = WatchdogConfig::default();
        assert_eq!(w.no_output_timeout, Duration::from_secs(300));
        assert_eq!(w.interval, Duration::from_secs(5));
    }

    fn outcome(code: Option<i32>, stderr: &str, killed: bool, spawn: Option<&str>) -> RunOutcome {
        RunOutcome {
            exit_code: code,
            stderr_tail: stderr.to_string(),
            stdout_tail: String::new(),
            watchdog_killed: killed,
            spawn_error: spawn.map(String::from),
        }
    }

    #[test]
    fn outcome_classification() {
        assert!(outcome(Some(0), "", false, None).success());
        assert!(outcome(Some(0), "", false, None).into_result().is_ok());
        // 看门狗优先于退出码（被 kill 的退出码没有诊断意义）。
        let e = outcome(Some(1), "", true, None).into_result().unwrap_err();
        assert_eq!(e.kind, ErrorKind::RetryBlock);
        // 启动失败 → Fatal。
        let e = outcome(None, "", false, Some("not found"))
            .into_result()
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        // 映射命中 → 对应分类。
        let e = outcome(Some(1), "No space left on device", false, None)
            .into_result()
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        let e = outcome(
            Some(1),
            "Invalid data found when processing input",
            false,
            None,
        )
        .into_result()
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::ReResolve);
        // 未映射 → Fatal 带退出码。
        let e = outcome(Some(42), "mystery", false, None)
            .into_result()
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert_eq!(e.code, 42);
    }

    #[test]
    fn spawn_missing_exe_is_fatal_not_panic() {
        let missing = Path::new("Z:/definitely/missing/ffmpeg.exe");
        let out = run_ffmpeg(
            missing,
            &["-version".to_string()],
            None,
            None,
            WatchdogConfig::default(),
            &mut |_| {},
        );
        assert!(out.spawn_error.is_some());
        assert!(!out.success());
        assert_eq!(out.into_result().unwrap_err().kind, ErrorKind::Fatal);
    }
}
