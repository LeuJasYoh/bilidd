//! 子命令实现：只调用 driver 门面（CLI 薄壳不直接摸 net/resolver/store）。
//!
//! - login：二维码在终端渲染，2 秒轮询直到成功（过期自动重生成）；
//! - cookie：粘贴登录（nav 校验通过才落盘）；
//! - get：解析 -> 摘要 -> 下载/合并（TTY 进度条 / 非 TTY 行式进度）-> 打印产物路径；
//!   - 支持多个链接 / `--input` 文件（串行执行，单项失败隔离）；
//!   - **列表链接自动批量**：classify_list 命中（收藏夹/合集/系列/UP空间/稍后再看/
//!     播放列表）-> resolve_list -> 预览 -> 确认（--yes/--json/非 TTY 免确认）
//!     -> download_many（并发/命名模板/目录分层/跳过已完成）-> 批量报告；
//!     短链 b23.tv 不展开，仍走单内容路径；
//!   - 下载中 Ctrl+C：第一次 -> DownloadControl::pause()，等 engine/批量编排上抛
//!     Paused 后打印续传提示（退出码 0，暂停不是失败）；第二次 -> exit(130)；
//! - list-resolve：只预览列表清单（不下载；human 表格 / --json MediaList 形状）；
//! - list：任务列表（进行中 + 已完成；`--json` 输出任务数组）；
//! - tasks：list / clean / retry（单进程语义；跨进程 pause/resume/cancel 后置）；
//! - config：show / set / path（默认配置落盘）。
//!
//! 全局选项（数据目录/代理/限速/vault/on-conflict）经 crate::config::Settings
//! 合并后落到 driver 配置，本模块不直接构造 net/engine 类型。

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use contract::{ResolvedMedia, StreamPreference, TaskStatus};
use driver::{
    BatchOptions, BatchReport, Driver, ListTarget, MediaList, QrPollOutcome, RefreshOutcome,
    StoredTask,
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::args::{AudioChoice, BatchArgs, CodecChoice, ConfigAction, TasksAction};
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
    /// --audio-only：仅下载音频轨。
    pub audio_only: bool,
    /// --allow-preview：允许下载试看片段。
    pub allow_preview: bool,
    /// 批量开关（列表链接生效；--yes/--concurrency/--name-template/--owner-subdir/
    /// --no-list-subdir/--redownload）。
    pub batch: BatchArgs,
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
///
/// 每个输入先经 [classify_input_route] 分流：列表目标走批量路径（resolve_list ->
/// 预览 -> 确认 -> download_many），其余走既有单内容路径（BV/av/ep/ss/md/b23 短链）。
/// 混合输入逐项处理、失败隔离；--json 单输入输出对象、多输入输出逐项数组。
pub async fn get(settings: &Settings, request: GetRequest) -> Result<(), CliError> {
    let inputs =
        collect_inputs(&request.urls, request.input.as_deref()).map_err(CliError::Usage)?;
    // 批量开关即使本次全是单内容链接也先校验（模板/并发写错应尽早以退出码 2 报错）。
    let batch_options = batch_options_from_flags(&request.batch).map_err(CliError::Usage)?;
    let mut pref = settings.preference(request.qn, request.codec, request.audio);
    pref.audio_only = request.audio_only;
    pref.allow_preview = request.allow_preview;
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
    let mut declined = false;
    // 整个 get 期间只有一个 SIGINT 监听器：多链接时也不丢信号（解析阶段的
    // Ctrl+C 会排队，下载/批量一开始就立刻暂停）。
    let mut signals = spawn_sigint_listener();

    for (index, input) in inputs.iter().enumerate() {
        if multi && !settings.json && !settings.quiet {
            println!("\n[{}/{}] {input}", index + 1, total);
        }
        match classify_input_route(input) {
            InputRoute::Single => {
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
            InputRoute::List(target) => {
                match run_batch(
                    &driver,
                    settings,
                    request.output.as_deref(),
                    input,
                    &target,
                    &batch_options,
                    request.batch.yes,
                    mode,
                    &mut signals,
                )
                .await
                {
                    Ok(run) => {
                        if run.declined {
                            // 用户拒绝确认：优雅退出（不算失败），不再处理后续输入。
                            declined = true;
                            break;
                        }
                        if run.failed > 0 {
                            failed += 1;
                        } else if run.paused == 0 {
                            succeeded += 1;
                        }
                        if run.paused > 0 {
                            paused = true;
                        }
                        results.push(run.value);
                        if paused {
                            break;
                        }
                    }
                    // 列表首页解析失败：按输入项失败隔离，继续处理后续输入。
                    Err(CliError::Runtime(error)) => {
                        failed += 1;
                        if !settings.json {
                            eprintln!("错误: {error}");
                        }
                        results.push(failure_value(input, &error, total));
                    }
                    // 参数/输入错误（确认读失败等）直接上抛，不伪装成下载失败。
                    Err(error) => return Err(error),
                }
            }
        }
    }

    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown().map_err(CliError::Runtime)?;
    emit_results(settings, &results, total);

    if paused || declined {
        // 优雅暂停/用户取消确认：进度已保存，重跑可续传；但若前面已有失败，仍如实返回 1。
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

/// 列表输入的一次批量执行结果。
struct BatchRun {
    /// --json 的批量报告对象（human 模式不打印，仅参与多输入数组）。
    value: Value,
    /// 失败条目数（>0 时该输入按失败计）。
    failed: usize,
    /// 暂停+取消条目数（>0 时停止后续输入）。
    paused: usize,
    /// 用户在确认提示里拒绝了下载。
    declined: bool,
}

/// 列表输入：解析 -> 预览 -> 确认 -> 批量下载 -> 报告（human 渲染 / JSON 值）。
///
/// 首页解析失败原样上抛（CLI 按输入项失败隔离）；命名模板合法性在调用前已校验。
#[allow(clippy::too_many_arguments)]
async fn run_batch(
    driver: &Driver,
    settings: &Settings,
    output_dir: Option<&Path>,
    input: &str,
    target: &ListTarget,
    options: &BatchOptions,
    yes: bool,
    mode: ProgressMode,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<BatchRun, CliError> {
    let json = settings.json;
    if !json {
        println!("列表类型: {}", target.kind_name());
    }
    ui::phase_message(mode, "正在解析列表…");
    let spinner = ui::spinner("正在解析列表…", mode);
    let list = driver.resolve_list(input).await;
    if let Some(spinner) = spinner {
        spinner.finish_and_clear();
    }
    let list = list?;

    if !json {
        ui::print_media_list(&list);
    }
    if list.items.is_empty() && !json {
        println!("列表为空：没有可处理的条目。");
    }

    let supported = list.supported().count();
    let unsupported = list.unsupported().count();
    // 确认：只有交互式终端 + 非 --yes + 非 --json 才提示（脚本/管道默认直接下）。
    let interactive = std::io::stdin().is_terminal();
    if !list.items.is_empty()
        && should_confirm(json, yes, interactive)
        && !prompt_batch_confirm(list.items.len(), supported, unsupported)?
    {
        if !json {
            println!("已取消：未开始下载。");
        }
        return Ok(BatchRun {
            value: Value::Null,
            failed: 0,
            paused: 0,
            declined: true,
        });
    }

    let reporter = ui::BatchProgress::new(list.items.len(), mode);
    let callback = if mode == ProgressMode::Quiet {
        None
    } else {
        Some(reporter.callback())
    };
    if !json && !settings.quiet {
        println!(
            "开始批量下载：并发 {}（上限 {}），命名模板 {}，{}",
            options.concurrency,
            driver::MAX_BATCH_CONCURRENCY,
            options.name_template,
            if options.skip_completed {
                "跳过已完成"
            } else {
                "重下已完成"
            }
        );
    }
    let report = download_many_with_pause(
        driver,
        &list,
        output_dir,
        options.clone(),
        callback,
        signals,
    )
    .await?;
    reporter.finish();
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }

    let value = output::batch_report_json(input, &list, &report);
    if !json {
        ui::print_batch_report(&report, list.title.as_deref());
    }
    Ok(BatchRun {
        value,
        failed: report.failed,
        paused: report.paused + report.cancelled,
        declined: false,
    })
}

/// 批量下载 + Ctrl+C 映射成共享 control 的 pause()：
/// 第一次暂停（在跑项收尾、未启动项不解析），第二次 exit(130) 强退。
async fn download_many_with_pause(
    driver: &Driver,
    list: &MediaList,
    out_dir: Option<&Path>,
    options: BatchOptions,
    callback: Option<driver::BatchCallback>,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<BatchReport, contract::Error> {
    let download = driver.download_many(list, out_dir, options, callback);
    tokio::pin!(download);
    let mut presses = 0u32;
    loop {
        tokio::select! {
            result = &mut download => return result,
            signal = signals.recv() => {
                match signal {
                    // 监听器异常结束：不再拦截，等批量自然结束。
                    None => break,
                    Some(()) => {
                        presses += 1;
                        if presses == 1 {
                            if driver.control().pause() {
                                eprintln!(
                                    "\n收到 Ctrl+C：正在暂停批量下载并保存进度…（再按一次 Ctrl+C 强制退出）"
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
    if let Some(value) = results_value(total, results.to_vec()) {
        output::print_json(&value);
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

/// 重试已持久化的任务：按原任务身份（保留分P cid 与画质/编码/音质偏好）解析，
/// 并沿用原自定义命名主干 `final_stem`。
async fn run_retry_task(
    driver: &Driver,
    settings: &Settings,
    output_dir: Option<&Path>,
    task: &StoredTask,
    mode: ProgressMode,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<ItemOutcome, contract::Error> {
    ui::phase_message(mode, "正在按原任务规格重新解析…");
    let spinner = ui::spinner("正在按原任务规格重新解析…", mode);
    let media = driver.resolve_for_identity(&task.identity).await;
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
    let result = download_with_pause_stem(
        driver,
        &media,
        output_dir,
        task.final_stem.as_deref(),
        callback,
        signals,
    )
    .await;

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
    download_with_pause_stem(driver, media, out_dir, None, callback, signals).await
}

async fn download_with_pause_stem(
    driver: &Driver,
    media: &ResolvedMedia,
    out_dir: Option<&Path>,
    final_stem: Option<&str>,
    callback: driver::ProgressCallback,
    signals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<PathBuf, contract::Error> {
    let download = async {
        match final_stem {
            Some(stem) => {
                driver
                    .download_with_stem(media, out_dir, stem, Some(callback))
                    .await
            }
            None => driver.download(media, out_dir, Some(callback)).await,
        }
    };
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

/// 预览列表清单（不下载）：只 resolve_list，不发任何播放地址/下载请求。
///
/// 不是列表目标（普通视频/番剧链接）时按参数错误收口（退出码 2）并提示改用 get。
pub async fn list_resolve(settings: &Settings, input: &str) -> Result<(), CliError> {
    // 先做纯分类：不是列表目标立刻报错，避免为一个普通视频链接白构建 driver。
    let target = driver::classify_list(input).map_err(|_| {
        CliError::Usage(format!(
            "不是列表链接：{input}（单个视频/番剧请用 bilidd get；b23 短链不在此展开）"
        ))
    })?;
    let driver = build_driver(settings, default_preference(), None)?;
    let mode = ProgressMode::detect(settings.quiet, settings.json);
    ui::phase_message(mode, "正在解析列表…");
    let spinner = ui::spinner("正在解析列表…", mode);
    let result = driver.resolve_list(input).await;
    if let Some(spinner) = spinner {
        spinner.finish_and_clear();
    }
    let list = result?;
    driver.shutdown().map_err(CliError::Runtime)?;

    if settings.json {
        output::print_json(&output::media_list_json(&list));
    } else {
        println!("列表类型: {}", target.kind_name());
        ui::print_media_list(&list);
    }
    Ok(())
}

/// 任务管理（单进程语义）：list / clean / retry。
///
/// 跨进程 pause/resume/cancel 明确后置（需要 SQLite 控制表 + 轮询，避免与下载写
/// 竞争）；当前暂停/恢复 = 批量下载中 Ctrl+C 暂停、重跑同命令续传。
pub async fn tasks(settings: &Settings, action: &TasksAction) -> Result<(), CliError> {
    match action {
        TasksAction::List { completed, limit } => list(settings, *completed, *limit).await,
        TasksAction::Clean {
            completed,
            failed,
            paused,
            all,
            yes,
        } => tasks_clean(settings, *completed, *failed, *paused, *all, *yes).await,
        TasksAction::Retry { task_id, output } => {
            tasks_retry(settings, task_id, output.as_deref()).await
        }
    }
}

/// tasks clean：先列后删（逐条经 driver 门面删除），human 模式确认；--all 必须 --yes。
async fn tasks_clean(
    settings: &Settings,
    completed: bool,
    failed: bool,
    paused: bool,
    all: bool,
    yes: bool,
) -> Result<(), CliError> {
    let selection =
        clean_selection(completed, failed, paused, all, yes).map_err(CliError::Usage)?;
    let driver = build_driver(settings, default_preference(), None)?;
    let ongoing = driver.list_tasks(false, None).map_err(CliError::Runtime)?;
    let completed_tasks = driver.list_tasks(true, None).map_err(CliError::Runtime)?;
    let plan = plan_clean(&ongoing, &completed_tasks, selection);

    if plan.deleted == 0 {
        driver.shutdown().map_err(CliError::Runtime)?;
        if settings.json {
            output::print_json(&output::tasks_clean_json(0, 0, 0, 0, 0));
        } else {
            println!("没有匹配的任务记录，无需清理。");
        }
        return Ok(());
    }
    if !settings.json && !yes && !prompt_clean_confirm(&plan)? {
        driver.shutdown().map_err(CliError::Runtime)?;
        println!("已取消清理。");
        return Ok(());
    }

    for (deleted, (task_id, completed_table)) in plan.targets.iter().enumerate() {
        driver
            .delete_task(task_id, *completed_table)
            .map_err(|error| {
                contract::Error::fatal(
                    error.code,
                    format!("删除任务 {task_id} 失败（已删除 {deleted} 条）: {error}"),
                )
            })?;
    }
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown().map_err(CliError::Runtime)?;

    if settings.json {
        output::print_json(&output::tasks_clean_json(
            plan.deleted,
            plan.completed,
            plan.failed,
            plan.paused,
            plan.other,
        ));
    } else {
        println!(
            "已清理 {} 条任务记录（已完成表 {} / 失败 {} / 暂停 {} / 其它 {}）",
            plan.deleted, plan.completed, plan.failed, plan.paused, plan.other
        );
    }
    Ok(())
}

/// tasks retry：按存储身份重建输入 -> 前台 resolve+download（已完成重下、暂停/失败续传）。
///
/// 目录选择：**任务记录里的 delivery_dir 优先**（批量分层时临时文件在 out_dir 子目录，
/// 用它才能命中已有 video_*.m4s 续传）；旧行没有该字段才回退 -o。
///
/// 进度/JSON/退出码沿用单视频 get：成功 {url,title,task_id,path,status}、失败
/// {error:{kind,code,message}}、暂停 {url,title,task_id,status,message}。
async fn tasks_retry(
    settings: &Settings,
    task_id: &str,
    output: Option<&Path>,
) -> Result<(), CliError> {
    let pref = settings.preference(None, None, None);
    let driver = build_driver(settings, pref, output)?;
    let ongoing = driver.list_tasks(false, None).map_err(CliError::Runtime)?;
    let completed = driver.list_tasks(true, None).map_err(CliError::Runtime)?;
    let task = find_task_in(&ongoing, &completed, task_id)
        .ok_or_else(|| {
            CliError::Usage(format!(
                "找不到任务 {task_id}（用 bilidd tasks list 查看任务 id）"
            ))
        })?
        .clone();
    let input = retry_input_for(&task.identity).ok_or_else(|| {
        CliError::Usage(format!(
            "任务 {task_id} 缺少 BV/av/ep 身份，无法重建解析输入（请直接用 get 给链接）"
        ))
    })?;
    // 记录目录优先：批量分层时临时文件在 out_dir 子目录，用 -o 根目录会找不到、
    // 被 D8「文件消失清零」重置进度后重下。
    let dir = retry_dir(task.delivery_dir.as_deref(), output);
    if !settings.json && !settings.quiet {
        let hint = if task.completed_time.is_some() {
            "已完成，将重新下载"
        } else {
            "按旧进度续传"
        };
        println!(
            "任务: {}（{} · {hint}）→ {input}",
            task.title,
            ui::status_label(task.status())
        );
        if let Some(dir) = dir {
            println!("续传目录: {}（按任务记录）", dir.display());
        }
    }

    let mode = ProgressMode::detect(settings.quiet, settings.json);
    let mut signals = spawn_sigint_listener();
    let outcome = run_retry_task(&driver, settings, dir, &task, mode, &mut signals).await;
    let mut failed = false;
    let mut json_value: Option<Value> = None;
    match outcome {
        Ok(ItemOutcome::Saved {
            title,
            task_id: new_task_id,
            path,
        }) => {
            json_value = Some(output::success_json(&input, &title, &new_task_id, &path));
        }
        Ok(ItemOutcome::Paused {
            title,
            task_id: paused_task_id,
        }) => {
            json_value = Some(output::paused_json(&input, &title, &paused_task_id));
            if !settings.json {
                println!("已暂停任务 {paused_task_id}：进度已保存，重跑同命令可续传。");
            }
        }
        Err(error) => {
            failed = true;
            if settings.json {
                json_value = Some(output::error_json(&error));
            } else {
                eprintln!("错误: {error}");
            }
        }
    }
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown().map_err(CliError::Runtime)?;
    if settings.json {
        if let Some(value) = &json_value {
            output::print_json(value);
        }
    }
    if failed {
        Err(CliError::Exit(1))
    } else {
        Ok(())
    }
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

// ---------- 纯函数：路由 / 批量选项 / 确认 / 清理计划 / 重试输入 ----------

/// 输入路由：列表目标走批量，其余走单内容（短链 b23 不展开 -> 单内容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputRoute {
    /// 列表链接/裸列表 ID（resolve_list + download_many）。
    List(ListTarget),
    /// 单内容（BV/av/ep/ss/md/b23 短链等，既有 resolve + download）。
    Single,
}

/// 零 IO 路由分类：classify_list 成功即列表；失败（含短链）按单内容处理。
pub fn classify_input_route(input: &str) -> InputRoute {
    match driver::classify_list(input) {
        Ok(target) => InputRoute::List(target),
        Err(_) => InputRoute::Single,
    }
}

/// 批量 flag -> driver::BatchOptions（纯函数；并发 0 / 非法模板在启动前报错）。
pub fn batch_options_from_flags(flags: &BatchArgs) -> Result<BatchOptions, String> {
    let concurrency = flags
        .concurrency
        .unwrap_or(driver::DEFAULT_BATCH_CONCURRENCY);
    if concurrency == 0 {
        return Err("--concurrency 至少 1（默认 2，上限 3）".to_owned());
    }
    let template = flags
        .name_template
        .clone()
        .unwrap_or_else(|| "{title}".to_owned());
    let options = BatchOptions::new()
        .with_concurrency(concurrency)
        .with_skip_completed(!flags.redownload)
        .with_name_template(template)
        .with_list_subdir(!flags.no_list_subdir)
        .with_owner_subdir(flags.owner_subdir);
    options
        .validate()
        .map_err(|error| format!("--name-template 非法: {}", error.message))?;
    Ok(options)
}

/// 是否需要交互确认：--json / --yes / 非交互终端都不确认（直接下载）。
pub fn should_confirm(json: bool, yes: bool, interactive: bool) -> bool {
    !json && !yes && interactive
}

/// 确认答案：只有 y/yes/是 算同意；空回车/其它一律 No（保守）。
pub fn parse_confirm_answer(answer: &str) -> bool {
    matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "是"
    )
}

/// 读一行确认（提示写 stdout、答案读 stdin；读失败按参数错误上抛）。
fn read_confirmation(prompt: &str) -> Result<bool, CliError> {
    print!("{prompt}");
    std::io::stdout()
        .flush()
        .map_err(|error| CliError::Usage(format!("写确认提示失败: {error}")))?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|error| CliError::Usage(format!("读取确认输入失败: {error}")))?;
    Ok(parse_confirm_answer(&line))
}

/// 批量下载确认提示（格式固定，便于脚本/人工识别）。
fn prompt_batch_confirm(
    items: usize,
    supported: usize,
    unsupported: usize,
) -> Result<bool, CliError> {
    read_confirmation(&format!(
        "共 {items} 条（支持 {supported}/不支持 {unsupported}），确认下载？[y/N] "
    ))
}

/// 清理确认提示。
fn prompt_clean_confirm(plan: &CleanPlan) -> Result<bool, CliError> {
    read_confirmation(&format!(
        "将删除 {} 条任务记录（已完成表 {} / 失败 {} / 暂停 {} / 其它 {}），确认？[y/N] ",
        plan.deleted, plan.completed, plan.failed, plan.paused, plan.other
    ))
}

/// tasks clean 的已校验范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanSelection {
    /// 清已完成表。
    pub completed: bool,
    /// 清进行中表里的失败记录。
    pub failed: bool,
    /// 清进行中表里的暂停记录。
    pub paused: bool,
    /// 两表全清（危险，必须 --yes）。
    pub all: bool,
}

/// 校验 tasks clean 选项（--all 必须 --yes；无范围 = 参数错误）。
pub fn clean_selection(
    completed: bool,
    failed: bool,
    paused: bool,
    all: bool,
    yes: bool,
) -> Result<CleanSelection, String> {
    if all && !yes {
        return Err("--all 会清空两个任务表（含未完成任务），需配合 --yes 确认".to_owned());
    }
    if all && (completed || failed || paused) {
        return Err("--all 不能与 --completed/--failed/--paused 同时使用".to_owned());
    }
    if !all && !completed && !failed && !paused {
        return Err(
            "请至少指定一个清理范围：--completed / --failed / --paused / --all（--yes 免确认）"
                .to_owned(),
        );
    }
    Ok(CleanSelection {
        completed,
        failed,
        paused,
        all,
    })
}

/// 清理计划：待删记录（task_id, 是否已完成表）+ 分类计数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanPlan {
    /// 待删记录（顺序：已完成表在前，进行中表在后）。
    pub targets: Vec<(String, bool)>,
    /// 待删总数。
    pub deleted: usize,
    /// 已完成表条目数。
    pub completed: usize,
    /// 进行中表失败条目数。
    pub failed: usize,
    /// 进行中表暂停条目数。
    pub paused: usize,
    /// 进行中表其它状态条目数（仅 --all 会出现）。
    pub other: usize,
}

/// 从两表挑出待删记录（纯函数，不碰 IO）。
pub fn plan_clean(
    ongoing: &[StoredTask],
    completed_tasks: &[StoredTask],
    selection: CleanSelection,
) -> CleanPlan {
    let mut plan = CleanPlan::default();
    if selection.all || selection.completed {
        for task in completed_tasks {
            plan.targets.push((task.task_id().to_owned(), true));
            plan.completed += 1;
        }
    }
    for task in ongoing {
        let status = task.status();
        let matched = selection.all
            || (selection.failed && status == TaskStatus::Failed)
            || (selection.paused && status == TaskStatus::Paused);
        if !matched {
            continue;
        }
        match status {
            TaskStatus::Failed => plan.failed += 1,
            TaskStatus::Paused => plan.paused += 1,
            _ => plan.other += 1,
        }
        plan.targets.push((task.task_id().to_owned(), false));
    }
    plan.deleted = plan.targets.len();
    plan
}

/// retry 的目录选择：任务记录目录优先（保证批量分层的临时文件可续传），
/// 旧行/无记录才回退到用户 -o。
pub fn retry_dir<'a>(recorded: Option<&'a Path>, flag: Option<&'a Path>) -> Option<&'a Path> {
    recorded.or(flag)
}

/// 从任务身份重建解析输入：bvid 优先，其次番剧 ep，最后 av。
pub fn retry_input_for(identity: &contract::TaskIdentity) -> Option<String> {
    if let Some(bvid) = identity
        .bvid
        .as_deref()
        .map(str::trim)
        .filter(|bvid| !bvid.is_empty())
    {
        return Some(bvid.to_owned());
    }
    if let Some(ep_id) = identity.ep_id {
        return Some(format!("ep{ep_id}"));
    }
    identity.aid.map(|aid| format!("av{aid}"))
}

/// 在两张表里按 task_id 精确找任务（进行中优先）。
pub fn find_task_in<'a>(
    ongoing: &'a [StoredTask],
    completed: &'a [StoredTask],
    task_id: &str,
) -> Option<&'a StoredTask> {
    ongoing
        .iter()
        .chain(completed.iter())
        .find(|task| task.task_id() == task_id)
}

/// --json 结果封装：单输入输出对象，多输入输出逐项数组（空结果 -> None 不打印）。
pub fn results_value(total: usize, results: Vec<Value>) -> Option<Value> {
    if total == 1 {
        results.into_iter().next()
    } else if results.is_empty() {
        None
    } else {
        Some(Value::Array(results))
    }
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

    // ---------- M3-3：路由 / 批量选项 / 确认 / 清理 / 重试 ----------

    fn task_identity() -> contract::TaskIdentity {
        contract::TaskIdentity {
            kind: contract::MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(170001),
            cid: 11,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    fn stored(task_id: &str, status: TaskStatus) -> StoredTask {
        let mut task = StoredTask::new(task_id, task_identity(), "标题", 1000);
        task.snapshot.status = status;
        task
    }

    #[test]
    fn classify_input_route_splits_list_and_single() {
        // 列表目标（收藏夹/合集/稍后再看）走批量。
        assert_eq!(
            classify_input_route("fav1103407912"),
            InputRoute::List(ListTarget::Fav {
                media_id: 1103407912
            })
        );
        assert!(matches!(
            classify_input_route("https://space.bilibili.com/2142762/lists/3662502?type=season"),
            InputRoute::List(ListTarget::Season {
                season_id: 3662502,
                ..
            })
        ));
        assert_eq!(
            classify_input_route("https://www.bilibili.com/watchlater"),
            InputRoute::List(ListTarget::ToView)
        );
        // 单内容（含 b23 短链：不展开，保持既有 get 行为）。
        for input in [
            "BV1xx411c7mD",
            "av170001",
            "ep1113720",
            "https://www.bilibili.com/video/BV1xx411c7mD",
            "https://b23.tv/abc123",
            "md24097891",
        ] {
            assert_eq!(
                classify_input_route(input),
                InputRoute::Single,
                "input {input}"
            );
        }
    }

    #[test]
    fn batch_options_from_flags_maps_every_switch() {
        let options = batch_options_from_flags(&BatchArgs {
            yes: true,
            concurrency: Some(3),
            name_template: Some("{title}-{owner}".into()),
            owner_subdir: true,
            no_list_subdir: true,
            redownload: true,
        })
        .expect("合法 flag 应可映射");
        assert_eq!(options.concurrency, 3);
        assert_eq!(options.name_template, "{title}-{owner}");
        assert!(options.owner_subdir);
        assert!(!options.list_subdir);
        assert!(!options.skip_completed);
        options.validate().unwrap();
    }

    #[test]
    fn batch_options_defaults_match_driver() {
        let options = batch_options_from_flags(&BatchArgs::default()).expect("默认合法");
        assert_eq!(options.concurrency, driver::DEFAULT_BATCH_CONCURRENCY);
        assert_eq!(options.name_template, "{title}");
        assert!(options.skip_completed);
        assert!(options.list_subdir);
        assert!(!options.owner_subdir);
    }

    #[test]
    fn batch_options_reject_zero_concurrency_and_bad_template() {
        let flags = BatchArgs {
            concurrency: Some(0),
            ..Default::default()
        };
        let err = batch_options_from_flags(&flags).unwrap_err();
        assert!(err.contains("至少 1"), "实际: {err}");
        let flags = BatchArgs {
            name_template: Some("{unknown}".into()),
            ..Default::default()
        };
        let err = batch_options_from_flags(&flags).unwrap_err();
        assert!(err.contains("未知占位符"), "实际: {err}");
    }

    #[test]
    fn confirm_only_in_interactive_human_mode() {
        assert!(should_confirm(false, false, true));
        assert!(!should_confirm(false, true, true), "--yes 免确认");
        assert!(!should_confirm(true, false, true), "--json 免确认");
        assert!(!should_confirm(false, false, false), "非 TTY 免确认");
    }

    #[test]
    fn confirm_answer_is_conservative() {
        for yes in ["y", "Y", "yes", " YES ", "是"] {
            assert!(parse_confirm_answer(yes), "answer {yes}");
        }
        for no in ["", " ", "n", "no", "随便", "1"] {
            assert!(!parse_confirm_answer(no), "answer {no}");
        }
    }

    #[test]
    fn clean_selection_requires_scope_and_yes_for_all() {
        let err = clean_selection(false, false, false, false, false).unwrap_err();
        assert!(err.contains("至少指定"), "实际: {err}");
        let err = clean_selection(false, false, false, true, false).unwrap_err();
        assert!(err.contains("--yes"), "实际: {err}");
        let err = clean_selection(true, false, false, true, true).unwrap_err();
        assert!(err.contains("不能与"), "实际: {err}");
        let selection = clean_selection(true, false, false, false, false).unwrap();
        assert!(selection.completed && !selection.all);
        let selection = clean_selection(false, false, false, true, true).unwrap();
        assert!(selection.all);
    }

    #[test]
    fn plan_clean_filters_by_status_and_table() {
        let ongoing = vec![
            stored("failed-1", TaskStatus::Failed),
            stored("paused-1", TaskStatus::Paused),
            stored("downloading-1", TaskStatus::Downloading),
        ];
        let completed = vec![
            stored("done-1", TaskStatus::Completed),
            stored("done-2", TaskStatus::Completed),
        ];
        // 只清已完成表。
        let plan = plan_clean(
            &ongoing,
            &completed,
            clean_selection(true, false, false, false, false).unwrap(),
        );
        assert_eq!(plan.deleted, 2);
        assert_eq!(plan.completed, 2);
        assert!(plan.targets.iter().all(|(_, is_completed)| *is_completed));
        // 只清失败。
        let plan = plan_clean(
            &ongoing,
            &completed,
            clean_selection(false, true, false, false, false).unwrap(),
        );
        assert_eq!(plan.targets, vec![("failed-1".to_owned(), false)]);
        assert_eq!(plan.failed, 1);
        // 失败 + 暂停。
        let plan = plan_clean(
            &ongoing,
            &completed,
            clean_selection(false, true, true, false, false).unwrap(),
        );
        assert_eq!(plan.deleted, 2);
        assert_eq!(plan.paused, 1);
        // --all 两表全清（其它状态计入 other）。
        let plan = plan_clean(
            &ongoing,
            &completed,
            clean_selection(false, false, false, true, true).unwrap(),
        );
        assert_eq!(plan.deleted, 5);
        assert_eq!(plan.completed, 2);
        assert_eq!(plan.failed, 1);
        assert_eq!(plan.paused, 1);
        assert_eq!(plan.other, 1);
    }

    #[test]
    fn retry_input_prefers_bvid_then_ep_then_av() {
        let mut identity = task_identity();
        assert_eq!(retry_input_for(&identity).as_deref(), Some("BV1xx411c7mD"));
        // 番剧（无 bvid）优先 ep。
        let bangumi = contract::TaskIdentity {
            kind: contract::MediaKind::Bangumi,
            bvid: None,
            aid: Some(170001),
            ep_id: Some(1113720),
            ..task_identity()
        };
        assert_eq!(retry_input_for(&bangumi).as_deref(), Some("ep1113720"));
        // 只有 av 时兜底。
        identity.bvid = Some("  ".into());
        assert_eq!(retry_input_for(&identity).as_deref(), Some("av170001"));
        // 什么都没有 -> None（CLI 明确报错）。
        identity.bvid = None;
        identity.aid = None;
        assert_eq!(retry_input_for(&identity), None);
    }

    /// retry 目录优先级：任务记录目录压过 -o（批量分层续传的关键）。
    #[test]
    fn retry_dir_prefers_recorded_over_flag() {
        let recorded = PathBuf::from("m34-out").join("音乐");
        let flag = PathBuf::from("m34-out");
        assert_eq!(
            retry_dir(Some(recorded.as_path()), Some(flag.as_path())),
            Some(recorded.as_path())
        );
        assert_eq!(
            retry_dir(Some(recorded.as_path()), None),
            Some(recorded.as_path())
        );
    }

    /// 旧行无记录时回退 -o；两者都没有 -> None（driver 用配置默认目录）。
    #[test]
    fn retry_dir_falls_back_to_flag_then_none() {
        let flag = PathBuf::from("m34-out");
        assert_eq!(retry_dir(None, Some(flag.as_path())), Some(flag.as_path()));
        assert_eq!(retry_dir(None, None), None);
    }

    #[test]
    fn find_task_prefers_ongoing_table() {
        let ongoing = vec![stored("t1", TaskStatus::Paused)];
        let completed = vec![
            stored("t1", TaskStatus::Completed),
            stored("t2", TaskStatus::Completed),
        ];
        assert_eq!(
            find_task_in(&ongoing, &completed, "t1").unwrap().status(),
            TaskStatus::Paused
        );
        assert_eq!(
            find_task_in(&ongoing, &completed, "t2").unwrap().status(),
            TaskStatus::Completed
        );
        assert!(find_task_in(&ongoing, &completed, "nope").is_none());
    }

    #[test]
    fn results_value_wraps_single_and_multi() {
        let one = results_value(
            1,
            vec![crate::output::success_json("u", "t", "id", Path::new("p"))],
        );
        assert!(one.expect("单输入应输出对象").is_object());
        let multi = results_value(2, vec![Value::Null, Value::Null]);
        assert_eq!(
            multi.expect("多输入应输出数组").as_array().unwrap().len(),
            2
        );
        assert!(results_value(2, Vec::new()).is_none());
        assert!(results_value(1, Vec::new()).is_none());
    }
}
