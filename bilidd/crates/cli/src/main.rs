//! # cli —— bilidd 命令行薄壳
//!
//! 只做四件事：解析参数（clap）、合并默认配置（config.json）、渲染进度
//! （indicatif/二维码/行式日志）、调用 driver 门面。
//! **不直接依赖 net/resolver/engine/store 的内部能力**——下载管线全在 driver 里。
//!
//! ## 命令
//!
//! - bilidd login                        扫码登录（终端二维码，轮询到确认）
//! - bilidd cookie <raw>                 粘贴 Cookie 登录
//! - bilidd get <url>... --input <file>  解析并下载（多链接串行、失败隔离；
//!   列表链接自动批量：预览 -> 确认 -> 限并发下载；--yes/--concurrency/
//!   --name-template/--owner-subdir/--no-list-subdir/--redownload）
//! - bilidd list-resolve <url>           只预览列表清单（不下载；--json 输出 MediaList）
//! - bilidd list                         任务列表（--completed / --limit N / --json）
//! - bilidd tasks list|clean|retry       任务管理（单进程语义：retry=前台重下、
//!   clean=删记录；跨进程 pause/resume/cancel 后置）
//! - bilidd config show|set|path         默认配置（<data-dir>/config.json）
//!
//! ## 全局选项（可写在子命令前后）
//!
//! - `--data-dir <dir>`        数据目录（任务库/凭证/默认输出/config.json）
//! - `--proxy <mode>`          代理：none / system / http(s)://... / socks5://...
//! - `--limit-rate <rate>`     下载限速：500K / 2M / 1.5MiB / 0（不限）
//! - `--vault <file|keyring>`  凭证后端
//! - `--on-conflict <rename|overwrite>`  交付重名策略
//! - `--json`                 机器可读输出（仅 get/list/list-resolve/tasks）
//! - `--quiet`                抑制进度条/spinner（保留最终结果行）
//!
//! 优先级：命令行显式 > 配置文件 > 内置默认（详见 crate::config）。
//!
//! ## 退出码约定
//!
//! - **0**：成功。含 Ctrl+C 优雅暂停（进度已保存，重跑同命令可续传；暂停不是失败）、
//!   批量全部完成/跳过/不支持、用户拒绝确认；
//! - **1**：运行错误（网络/解析/下载失败；多链接/批量任一失败即 1）；
//! - **2**：参数错误（clap 用法错误、配置值非法、`--input` 文件不可读、
//!   `--name-template` 非法、命令不支持 `--json` 等）。
//!
//! Ctrl+C 语义：下载期间第一次 Ctrl+C -> driver.control().pause() -> engine 快速上抛
//! Paused（进度已由 sink 落库）-> 打印任务 id 与续传提示 -> 退出码 0；优雅收尾期间
//! 第二次 Ctrl+C -> exit(130) 强退。

mod args;
mod commands;
mod config;
mod error;
mod output;
mod ui;

use clap::Parser;

use args::{Cli, Command, GlobalOptions};
use config::Settings;
use error::CliError;

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let json = cli.json;
    let code = match run(cli, json).await {
        Ok(()) => 0,
        Err(error) => {
            report(&error, json);
            error.exit_code()
        }
    };
    std::process::exit(code);
}

/// 分发子命令（薄壳：参数 -> 生效配置 -> driver 调用）。
async fn run(cli: Cli, json: bool) -> Result<(), CliError> {
    let Cli {
        data_dir,
        proxy,
        limit_rate,
        vault,
        on_conflict,
        json: _,
        quiet,
        command,
    } = cli;

    // --json 只有 get/list/list-resolve/tasks 有机器可读契约；其它命令明确拒绝
    // （退出码 2），不静默忽略。
    if json && !command.supports_json() {
        return Err(CliError::Usage(format!(
            "{} 子命令不支持 --json（仅 get/list/list-resolve/tasks 支持）",
            command.name()
        )));
    }

    let global = GlobalOptions {
        data_dir,
        proxy,
        limit_rate,
        vault,
        on_conflict,
        json,
        quiet,
    };
    let settings = Settings::resolve(&global)?;
    for warning in &settings.warnings {
        eprintln!("警告: {warning}");
    }

    match command {
        Command::Login => commands::login(&settings).await,
        Command::Cookie { raw } => commands::cookie(&settings, &raw).await,
        Command::Refresh => commands::refresh(&settings).await,
        Command::Import { path } => commands::import(&settings, &path).await,
        Command::Get {
            urls,
            input,
            output,
            qn,
            codec,
            audio,
            audio_only,
            allow_preview,
            batch,
        } => {
            commands::get(
                &settings,
                commands::GetRequest {
                    urls,
                    input,
                    output,
                    qn,
                    codec,
                    audio,
                    audio_only,
                    allow_preview,
                    batch,
                },
            )
            .await
        }
        Command::List { completed, limit } => commands::list(&settings, completed, limit).await,
        Command::ListResolve { url } => commands::list_resolve(&settings, &url).await,
        Command::Tasks { action } => commands::tasks(&settings, &action).await,
        Command::Config { action } => commands::config(&settings, &action).await,
    }
}

/// 统一错误输出：参数错误/运行错误默认写 stderr；--json 的运行错误写 stdout JSON 对象。
fn report(error: &CliError, json: bool) {
    match error {
        // 已自行输出（如 get 的 JSON 数组 / 多链接失败）时不再打印。
        CliError::Exit(_) => {}
        CliError::Usage(message) => eprintln!("参数错误: {message}"),
        CliError::Runtime(error) => {
            if json {
                output::print_json(&output::error_json(error));
            } else {
                eprintln!("错误: {error}");
            }
        }
    }
}
