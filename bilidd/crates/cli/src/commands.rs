//! 子命令实现：只调用 driver 门面（CLI 薄壳不直接摸 net/resolver/store）。
//!
//! - login：二维码在终端渲染，2 秒轮询直到成功（过期自动重生成）；
//! - cookie：粘贴登录（nav 校验通过才落盘）；
//! - get：解析 -> 摘要 -> 下载/合并（TTY 进度条 / 非 TTY 行式进度）-> 打印产物路径；
//!   - 支持多个链接 / `--input` 文件（串行执行，单项失败隔离）；
//!   - 下载中 Ctrl+C：第一次 -> DownloadControl::pause()，等 engine 上抛 Paused 后
//!     打印任务 id 与续传提示（退出码 0，暂停不是失败）；第二次 -> exit(130)；
//! - list：任务列表（进行中 + 已完成；`--json` 输出任务数组）；
//! - config：show / set / path（默认配置落盘）。
//!
//! 全局选项（数据目录/代理/限速/vault/ffmpeg/on-conflict）经 crate::config::Settings
//! 合并后落到 driver 配置，本模块不直接构造 net/engine 类型。

use std::path::{Path, PathBuf};

use contract::{ResolvedMedia, StreamPreference};
use driver::{Driver, QrPollOutcome, RefreshOutcome};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::args::{AudioChoice, CodecChoice, ConfigAction};
use crate::config::{self, Settings};
use crate::error::CliError;
use crate::output;
use crate::ui::{self, ProgressMode};

/// 登录/列表等不涉及选流的命令用默认选流偏好。
fn default_preference() -> StreamPreference {
    StreamPreference::default()
}

/// 构造 driver（全部命令的唯一入口；错误归为运行错误）。
fn build_driver(
    settings: &Settings,
    pref: StreamPreference,
    output: Option<&Path>,
) -> Result<Driver, CliError> {
    Driver::new(settings.driver_config(pref, output)).map_err(CliError::Runtime)
}

/// 打印生效的网络设置（命令行或配置文件显式给出时才打印，保持输出简洁）。
fn print_network_settings(settings: &Settings) {
    if let Some(proxy) = &settings.effective.proxy.value {
        println!("代理: {}", proxy.describe());
    }
    if let Some(rate) = settings.effective.limit_rate.value {
        println!("限速: {}", config::format_rate(Some(rate)));
    }
}

/// 扫码登录。
pub async fn login(settings: &Settings) -> Result<(), CliError> {
    let driver = build_driver(settings, default_preference(), None)?;
    println!("bilidd 扫码登录");
    println!("数据目录: {}", driver.config().data_dir().display());
    println!("凭证后端: {:?}", driver.credential_backend());
    print_network_settings(settings);
    if let Ok(Some(state)) = driver.login_status().await {
        if state.is_login() {
            println!(
                "当前已登录：{}（mid {:?}）；继续扫码会覆盖现有凭证。",
                state.nav.uname, state.nav.mid
            );
        }
    }

    loop {
        let flow = driver.login_qr().await?;
        ui::print_qr(flow.qrcode_url())?;
        println!(
            "请用B站手机 App 扫描上方二维码（{} 秒内有效）",
            driver::QR_TTL_SECONDS
        );
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(driver::QR_TTL_SECONDS);
        let mut confirmed = false;
        loop {
            if std::time::Instant::now() >= deadline {
                println!("二维码已过期，重新生成…");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(
                driver::QR_POLL_INTERVAL_MS,
            ))
            .await;
            match driver.login_poll_now(&flow).await? {
                QrPollOutcome::WaitingForScan => {}
                QrPollOutcome::WaitingForConfirmation => {
                    if !confirmed {
                        println!("已扫码，请在手机上确认登录…");
                        confirmed = true;
                    }
                }
                QrPollOutcome::Expired => {
                    println!("二维码已过期，重新生成…");
                    break;
                }
                QrPollOutcome::Success { .. } => {
                    let uname = driver
                        .login_status()
                        .await
                        .ok()
                        .flatten()
                        .map(|state| state.nav.uname)
                        .unwrap_or_default();
                    if uname.is_empty() {
                        println!("登录成功，凭证已加密保存。");
                    } else {
                        println!("登录成功：{uname}，凭证已加密保存。");
                    }
                    driver.shutdown()?;
                    return Ok(());
                }
            }
        }
    }
}

/// 粘贴 Cookie 登录。
pub async fn cookie(settings: &Settings, raw: &str) -> Result<(), CliError> {
    let driver = build_driver(settings, default_preference(), None)?;
    let state = driver.login_cookie(raw).await?;
    println!("登录成功：{}（mid {:?}）", state.nav.uname, state.nav.mid);
    println!("凭证后端: {:?}", driver.credential_backend());
    driver.shutdown()?;
    Ok(())
}

/// 导入凭证包 JSON（探测工具/其它客户端迁移用）。
pub async fn import(settings: &Settings, path: &Path) -> Result<(), CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::Usage(format!("读取凭证文件失败 {}: {e}", path.display())))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| CliError::Usage(format!("凭证 JSON 解析失败: {e}")))?;
    let cookies_obj = value
        .get("cookies")
        .and_then(|c| c.as_object())
        .ok_or_else(|| CliError::Usage("凭证缺少 cookies 对象".to_owned()))?;
    let mut cookies: Vec<(String, String)> = Vec::new();
    for (name, val) in cookies_obj {
        if let Some(val) = val.as_str() {
            cookies.push((name.clone(), val.to_string()));
        }
    }
    let refresh_token = value
        .get("refresh_token")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string());
    let driver = build_driver(settings, default_preference(), None)?;
    let has_refresh_token = refresh_token
        .as_deref()
        .is_some_and(|token| !token.is_empty());
    driver.import_credentials(&cookies, refresh_token)?;
    println!(
        "已导入 {} 个 cookie（refresh_token: {}）",
        cookies.len(),
        if has_refresh_token { "有" } else { "无" }
    );
    driver.shutdown()?;
    Ok(())
}

/// 强制刷新 cookie 四步 + nav 心跳（维护/诊断用；下载认证失败时 driver 会自动刷新一次）。
pub async fn refresh(settings: &Settings) -> Result<(), CliError> {
    let driver = build_driver(settings, default_preference(), None)?;
    println!("数据目录: {}", driver.config().data_dir().display());
    print_network_settings(settings);
    match driver.refresh().await? {
        RefreshOutcome::Refreshed { .. } => {
            println!("刷新成功：新凭证已原子落盘（旧 token 已进回滚槽）")
        }
        RefreshOutcome::NotNeeded => println!("服务端判定无需刷新"),
        RefreshOutcome::NeedRelogin { reason } => {
            eprintln!("需要重新登录: {reason}");
            driver.shutdown()?;
            return Err(CliError::Runtime(contract::Error::re_resolve(0, reason)));
        }
    }
    let nav = driver.check_health().await?;
    println!(
        "心跳: isLogin={} uname={} mid={:?}",
        nav.is_login, nav.uname, nav.mid
    );
    driver.shutdown()?;
    Ok(())
}

// ---------- get（多链接 / Ctrl+C 优雅暂停 / JSON） ----------

/// get 的原始参数（clap -> commands）。
#[derive(Debug, Clone, Default)]
pub struct GetRequest {
    /// 位置参数里的链接（可多个）。
    pub urls: Vec<String>,
    /// --input 文件（每行一个链接）。
    pub input: Option<PathBuf>,
    /// -o 输出目录。
    pub output: Option<PathBuf>,
    /// --qn。
    pub qn: Option<u32>,
    /// --codec（None = 配置文件/默认）。
    pub codec: Option<CodecChoice>,
    /// --audio（None = 配置文件/默认）。
    pub audio: Option<AudioChoice>,
}

/// 单条链接的结局。
enum ItemOutcome {
    /// 下载并合并成功。
    Saved {
        title: String,
        task_id: String,
        path: PathBuf,
    },
    /// Ctrl+C 优雅暂停（进度已落库）。
    Paused { title: String, task_id: String },
}

/// 解析并下载（多个链接串行、失败隔离、结尾汇总）。
pub async fn get(settings: &Settings, request: GetRequest) -> Result<(), CliError> {
    let inputs =
        collect_inputs(&request.urls, request.input.as_deref()).map_err(CliError::Usage)?;
    let pref = settings.preference(request.qn, request.codec, request.audio);
    let driver = build_driver(settings, pref, request.output.as_deref())?;
    let mode = ProgressMode::detect(settings.quiet, settings.json);
    let total = inputs.len();
    let multi = total > 1;

    if !settings.json && !settings.quiet {
        print_network_settings(settings);
    }

    let mut results: Vec<Value> = Vec::new();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut paused = false;
    // 整个 get 期间只有一个 SIGINT 监听器：多链接时也不丢信号（解析阶段的
    // Ctrl+C 会排队，下载一开始就立刻暂停）。
    let mut signals = spawn_sigint_listener();

    for (index, input) in inputs.iter().enumerate() {
        if multi && !settings.json && !settings.quiet {
            println!("\n[{}/{}] {input}", index + 1, total);
        }
        match run_one(
            &driver,
            settings,
            request.output.as_deref(),
            input,
            mode,
            &mut signals,
        )
        .await
        {
            Ok(ItemOutcome::Saved {
                title,
                task_id,
                path,
            }) => {
                succeeded += 1;
                results.push(output::success_json(input, &title, &task_id, &path));
            }
            Ok(ItemOutcome::Paused { title, task_id }) => {
                paused = true;
                results.push(output::paused_json(input, &title, &task_id));
                if !settings.json {
                    // 暂停不是失败：明确任务 id 与续传方式。
                    println!("已暂停任务 {task_id}：进度已保存，重跑同命令可续传。");
                }
                break;
            }
            Err(error) => {
                failed += 1;
                if !settings.json {
                    eprintln!("错误: {error}");
                }
                results.push(failure_value(input, &error, total));
            }
        }
    }

    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown().map_err(CliError::Runtime)?;
    emit_results(settings, &results, total);

    if paused {
        // 优雅暂停：当前项进度已保存，重跑可续传；但若前面已有失败，仍如实返回 1。
        return if failed == 0 {
            Ok(())
        } else {
            Err(CliError::Exit(1))
        };
    }
    if failed > 0 {
        return Err(CliError::Exit(1));
    }
    if multi && !settings.json {
        // 人工模式给一行汇总（--quiet 也保留：这是最终结果行）。
        println!("\n完成：成功 {succeeded} / 失败 {failed}");
    }
    Ok(())
}

/// 单条失败结果的 JSON 形状：单链接契约是 {"error":{...}}（脚本按 kind/code 取），
/// 多链接则按项报告（带 url/status，便于定位是哪一项失败）。
fn failure_value(input: &str, error: &contract::Error, total: usize) -> Value {
    if total == 1 {
        output::error_json(error)
    } else {
        output::failure_json(input, error)
    }
}

/// 输出 get 结果（JSON 单条为对象、多条为数组；人工模式已逐个打印）。
fn emit_results(settings: &Settings, results: &[Value], total: usize) {
    if !settings.json {
        return;
    }
    if total == 1 {
        if let Some(value) = results.first() {
            output::print_json(value);
        }
    } else {
        output::print_json(&Value::Array(results.to_vec()));
    }
}

/// 下载一条链接（解析 -> 进度 -> 下载；Ctrl+C 优雅暂停）。
async fn run_one(
    driver: &Driver,
    settings: &Settings,
    output_dir: Option<&Path>,
    input: &str,
    mode: ProgressMode,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<ItemOutcome, contract::Error> {
    ui::phase_message(mode, "正在解析链接…");
    let spinner = ui::spinner("正在解析链接…", mode);
    let media = driver.resolve(input).await;
    if let Some(spinner) = spinner {
        spinner.finish_and_clear();
    }
    let media = media?;
    if !settings.json && !settings.quiet {
        ui::print_summary(&media);
    }

    let task_id = driver::task_id_for(&media.identity);
    let reporter = ui::ProgressReporter::new(&media.title, mode);
    let callback = reporter.callback();
    let result = download_with_pause(driver, &media, output_dir, callback, signals).await;

    match result {
        Ok(path) => {
            reporter.finish_success();
            for warning in driver.take_store_errors() {
                eprintln!("警告（任务库写入）: {warning}");
            }
            if !settings.json {
                println!("已保存: {}", path.display());
            }
            Ok(ItemOutcome::Saved {
                title: media.title,
                task_id,
                path,
            })
        }
        Err(error) if is_graceful_pause(&error) => {
            reporter.finish_failure();
            for warning in driver.take_store_errors() {
                eprintln!("警告（任务库写入）: {warning}");
            }
            Ok(ItemOutcome::Paused {
                title: media.title,
                task_id,
            })
        }
        Err(error) => {
            reporter.finish_failure();
            Err(error)
        }
    }
}

/// 暂停不是失败：engine 的 Paused（-1001）与其它错误区分开。
pub fn is_graceful_pause(error: &contract::Error) -> bool {
    driver::is_paused(error)
}

/// 下载期间把 Ctrl+C 映射成 `DownloadControl::pause()`：
/// - 第一次：请求暂停，等 engine 快速上抛 Paused（进度已由 sink 落库）；
/// - 第二次：直接 exit(130)，不再等待。
async fn download_with_pause(
    driver: &Driver,
    media: &ResolvedMedia,
    out_dir: Option<&Path>,
    callback: driver::ProgressCallback,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<PathBuf, contract::Error> {
    let download = driver.download(media, out_dir, Some(callback));
    tokio::pin!(download);
    let mut presses = 0u32;
    loop {
        tokio::select! {
            result = &mut download => return result,
            signal = signals.recv() => {
                match signal {
                    // 监听器异常结束：不再拦截，等下载自然结束。
                    None => break,
                    Some(()) => {
                        presses += 1;
                        if presses == 1 {
                            let moved = driver.control().pause();
                            if moved {
                                eprintln!(
                                    "\n收到 Ctrl+C：正在暂停并保存进度…（再按一次 Ctrl+C 强制退出）"
                                );
                            }
                        } else {
                            eprintln!("\n强制退出（进度可能未完全落盘）。");
                            std::process::exit(130);
                        }
                    }
                }
            }
        }
    }
    download.await
}

/// 监听 Ctrl+C 的后台任务（进程内复用；接收端 drop 后自动退出）。
fn spawn_sigint_listener() -> mpsc::UnboundedReceiver<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            if tokio::signal::ctrl_c().await.is_err() {
                break;
            }
            if tx.send(()).is_err() {
                break;
            }
        }
    });
    rx
}

/// 合并位置参数与 `--input` 文件（保持顺序；空行/# 注释跳过）。
pub fn collect_inputs(positional: &[String], input: Option<&Path>) -> Result<Vec<String>, String> {
    let mut inputs: Vec<String> = positional
        .iter()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .collect();
    if let Some(path) = input {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取链接文件失败 {}: {e}", path.display()))?;
        inputs.extend(parse_input_lines(&text));
    }
    if inputs.is_empty() {
        return Err("没有可下载的链接：请给出 URL 或用 --input 指定文件".to_owned());
    }
    Ok(inputs)
}

/// 解析 `--input` 文件内容（纯函数：每行一个链接，# 注释与空行跳过）。
pub fn parse_input_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// 任务列表。
pub async fn list(
    settings: &Settings,
    completed_only: bool,
    limit: Option<usize>,
) -> Result<(), CliError> {
    let driver = build_driver(settings, default_preference(), None)?;
    let limit = Some(limit.unwrap_or(50));
    let ongoing = if completed_only {
        Vec::new()
    } else {
        driver.list_tasks(false, limit).map_err(CliError::Runtime)?
    };
    let completed = driver.list_tasks(true, limit).map_err(CliError::Runtime)?;
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown().map_err(CliError::Runtime)?;

    if settings.json {
        let mut tasks = ongoing;
        tasks.extend(completed);
        output::print_json(&output::task_list_json(&tasks));
    } else {
        if !completed_only {
            ui::print_tasks("进行中任务", &ongoing);
        }
        ui::print_tasks("已完成任务", &completed);
    }
    Ok(())
}

/// 默认配置：show / set / path。
pub async fn config(settings: &Settings, action: &ConfigAction) -> Result<(), CliError> {
    match action {
        ConfigAction::Show => {
            println!("配置文件: {}", settings.config_path.display());
            println!("数据目录: {}", settings.data_dir.display());
            for row in settings.show_rows() {
                println!("{}", row.render());
            }
            Ok(())
        }
        ConfigAction::Path => {
            println!("{}", settings.config_path.display());
            Ok(())
        }
        ConfigAction::Set { assignment } => {
            let (key, display) = settings.set(assignment)?;
            println!(
                "已写入 {}: {key} = {display}",
                settings.config_path.display()
            );
            Ok(())
        }
    }
}

/// Stage 是否属于终态（供日志/诊断；当前 CLI 渲染不依赖）。
#[allow(dead_code)]
pub fn is_terminal_stage(stage: driver::Stage) -> bool {
    matches!(
        stage,
        driver::Stage::Completed
            | driver::Stage::Failed
            | driver::Stage::Cancelled
            | driver::Stage::Paused
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "bilidd_cli_cmd_{}_{}_{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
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
    fn parse_input_lines_skips_comments_and_blanks() {
        let text = "# 注释\n\nBV1xx411c7mD\n  av170001  \n# 另一个注释\nep1113720\n";
        assert_eq!(
            parse_input_lines(text),
            vec!["BV1xx411c7mD", "av170001", "ep1113720"]
        );
        assert!(parse_input_lines("").is_empty());
        assert!(parse_input_lines("# only comment\n\n").is_empty());
    }

    #[test]
    fn collect_inputs_combines_positional_and_file() {
        let dir = TempDir::new("inputs");
        let file = dir.path().join("urls.txt");
        std::fs::write(&file, "# 注释\nBV1xx411c7mD\n\nav170001\n").unwrap();
        let positional = vec!["ep1113720".to_owned()];
        let inputs = collect_inputs(&positional, Some(&file)).unwrap();
        // 位置参数在前，文件内容按行顺序追加。
        assert_eq!(inputs, vec!["ep1113720", "BV1xx411c7mD", "av170001"]);
    }

    #[test]
    fn collect_inputs_without_file_keeps_order() {
        let positional = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(collect_inputs(&positional, None).unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn collect_inputs_rejects_empty_inputs() {
        let err = collect_inputs(&[], None).unwrap_err();
        assert!(err.contains("没有可下载的链接"), "实际: {err}");
        let dir = TempDir::new("empty_input");
        let file = dir.path().join("urls.txt");
        std::fs::write(&file, "# 只有注释\n\n").unwrap();
        let err = collect_inputs(&[], Some(&file)).unwrap_err();
        assert!(err.contains("没有可下载的链接"), "实际: {err}");
    }

    #[test]
    fn collect_inputs_reports_missing_file() {
        let dir = TempDir::new("missing_input");
        let file = dir.path().join("nope.txt");
        let err = collect_inputs(&[], Some(&file)).unwrap_err();
        assert!(err.contains("读取链接文件失败"), "实际: {err}");
    }

    #[test]
    fn single_link_failure_json_is_error_object_only() {
        let error = contract::Error::fatal(-404, "视频不存在");
        let single = failure_value("BV1xx", &error, 1);
        let object = single.as_object().expect("必须是对象");
        assert_eq!(object.len(), 1, "单链接失败只应有 error 字段: {single}");
        assert_eq!(single["error"]["kind"], "fatal");
        assert_eq!(single["error"]["code"], -404);
        // 多链接按项报告，带 url/status。
        let multi = failure_value("BV1xx", &error, 2);
        assert_eq!(multi["url"], "BV1xx");
        assert_eq!(multi["status"], "failed");
        assert_eq!(multi["error"]["code"], -404);
    }

    #[test]
    fn paused_error_is_graceful_not_failure() {
        // engine 的暂停业务码 -1001（暂停不是失败）。
        let paused = contract::Error::fatal(-1001, "下载已暂停");
        assert!(is_graceful_pause(&paused));
        let failed = contract::Error::fatal(0, "下载失败");
        assert!(!is_graceful_pause(&failed));
        let re_resolve = contract::Error::re_resolve(403, "需重取流");
        assert!(!is_graceful_pause(&re_resolve));
    }
}
