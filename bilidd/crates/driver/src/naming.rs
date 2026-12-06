//! 批量命名的纯函数核心（M3-2）：命名模板渲染、发布时间格式化、输出目录分层。
//!
//! ## 语义
//!
//! - **模板占位符白名单**：`{title}` / `{owner}` / `{qn}` / `{date}` / `{bvid}` / `{task_id}`。
//!   未知占位符是**配置错误**（启动即 Fatal，不静默渲染成空串）。不支持转义，
//!   花括号只用于占位符；孤立 `}` 按字面量处理。
//! - **date**：来自列表条目的 `ListItem.pubdate`（unix 秒），格式化为
//!   `YYYY-MM-DD`（UTC，纯算法，不引时间库）。无发布时间或值为 0 时渲染为
//!   **空字符串**——调用方若把 date 放在模板开头，结果可能以分隔符开头，这是模板
//!   作者的选择；若渲染结果整体为空/只有空白，交付主干兜底为任务 id（不会写出空名）。
//! - **净化**：渲染结果整段过 `sanitize_stem`（非法字符/保留名/截断），因此模板里
//!   写 `/` 也不会造出子目录——目录分层只由 `list_subdir`/`owner_subdir` 决定。
//! - **目录分层**：out_dir 可选加「净化后的列表标题」层（标题为 None/空白不加）与
//!   「净化后的 UP 主」层（owner 为空不加）；每段独立净化，不拼斜杠。
//!
//! 本模块全部纯函数、零 IO，离线单测覆盖。

use std::path::{Path, PathBuf};

use contract::{Error, Result};

use crate::filename::sanitize_stem;

/// 支持的命名模板占位符（顺序即文档/错误消息里的展示顺序）。
pub const NAME_PLACEHOLDERS: [&str; 6] = ["title", "owner", "qn", "date", "bvid", "task_id"];

/// 命名上下文：渲染一次批量条目交付主干需要的全部字段。
#[derive(Debug, Clone, Default)]
pub struct NameContext {
    /// 媒体标题（解析结果优先，列表标题兜底）。
    pub title: String,
    /// UP 主/出品方（解析结果优先，列表 owner 兜底；可空）。
    pub owner: String,
    /// 选定视频画质 qn（来自任务身份的稳定字段）。
    pub qn: u32,
    /// 列表条目的发布时间（unix 秒；None/0 时 `{date}` 渲染为空）。
    pub pubdate: Option<u64>,
    /// BV 号（任务身份优先，列表条目兜底；番剧可空）。
    pub bvid: Option<String>,
    /// 任务 id（store::hash_id 内容身份摘要；空渲染结果的兜底主干）。
    pub task_id: String,
}

/// 校验命名模板：非空、占位符全部在白名单内、花括号成对。
///
/// 返回 Fatal（配置错误）：调用方应在批量开始前调用，未知占位符不拖到下载途中。
pub fn validate_name_template(template: &str) -> Result<()> {
    if template.trim().is_empty() {
        return Err(Error::fatal(0, "命名模板不能为空（默认 {title}）"));
    }
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            return Err(Error::fatal(
                0,
                format!("命名模板花括号不配对（缺少 }}）：{template}"),
            ));
        };
        let name = &after[..end];
        if !NAME_PLACEHOLDERS.contains(&name) {
            return Err(Error::fatal(
                0,
                format!(
                    "命名模板含未知占位符 {{{name}}}（支持：{}）",
                    NAME_PLACEHOLDERS
                        .iter()
                        .map(|name| format!("{{{name}}}"))
                        .collect::<Vec<_>>()
                        .join(" / ")
                ),
            ));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

/// 渲染命名模板（不净化；未知占位符渲染成空串，正常调用前应先校验）。
pub fn render_name_template(template: &str, ctx: &NameContext) -> String {
    let mut out = String::with_capacity(template.len() + ctx.title.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                out.push_str(&placeholder_value(&after[..end], ctx));
                rest = &after[end + 1..];
            }
            // 未闭合：按字面量保留（校验会先报错；渲染侧保持宽容）。
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn placeholder_value(name: &str, ctx: &NameContext) -> String {
    match name {
        "title" => ctx.title.clone(),
        "owner" => ctx.owner.clone(),
        "qn" => ctx.qn.to_string(),
        "date" => format_pubdate_date(ctx.pubdate),
        "bvid" => ctx.bvid.clone().unwrap_or_default(),
        "task_id" => ctx.task_id.clone(),
        _ => String::new(),
    }
}

/// 渲染并净化为可落盘的文件主干（非法字符/保留名/截断；空结果兜底任务 id）。
///
/// 只产出**主干**：扩展名/容器决策与重名策略仍由 mux 走既有路径。
pub fn render_final_stem(template: &str, ctx: &NameContext) -> String {
    let rendered = render_name_template(template, ctx);
    sanitize_stem(&rendered, &ctx.task_id)
}

/// 发布时间（unix 秒）-> `YYYY-MM-DD`（UTC）。
///
/// 无发布时间或 0（很多接口缺省 0）-> 空字符串，见模块文档的 date 兜底语义。
pub fn format_pubdate_date(pubdate: Option<u64>) -> String {
    match pubdate {
        Some(secs) if secs > 0 => {
            let (year, month, day) = civil_from_days((secs / 86_400) as i64);
            format!("{year:04}-{month:02}-{day:02}")
        }
        _ => String::new(),
    }
}

/// unix 纪元天数 -> 公历年月日（Howard Hinnant civil_from_days 算法，纯整数运算）。
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// 计算批量条目的输出目录：out_dir +（可选）列表标题层 +（可选）UP 主层。
///
/// 每层单独过 `sanitize_stem`；空白标题/owner 不加层（不落成 `_` 之类垃圾目录）。
pub(crate) fn output_dir(
    base: &Path,
    list_title: Option<&str>,
    owner: &str,
    list_subdir: bool,
    owner_subdir: bool,
) -> PathBuf {
    let mut dir = base.to_path_buf();
    if list_subdir {
        if let Some(title) = list_title.map(str::trim).filter(|text| !text.is_empty()) {
            dir.push(sanitize_stem(title, "列表"));
        }
    }
    if owner_subdir {
        let owner = owner.trim();
        if !owner.is_empty() {
            dir.push(sanitize_stem(owner, "未知UP"));
        }
    }
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> NameContext {
        NameContext {
            title: "测试:标题".into(),
            owner: "UP主".into(),
            qn: 80,
            pubdate: Some(1_700_000_000),
            bvid: Some("BV1xx411c7mD".into()),
            task_id: "task123".into(),
        }
    }

    #[test]
    fn default_template_and_all_placeholders_validate() {
        validate_name_template("{title}").unwrap();
        validate_name_template("{title}_{owner}_{qn}_{date}_{bvid}_{task_id}").unwrap();
        // 字面量/孤立右括号按字面量处理。
        validate_name_template("前缀 {title} 后缀").unwrap();
        validate_name_template("a}b{title}").unwrap();
    }

    #[test]
    fn unknown_placeholder_and_unclosed_brace_are_fatal() {
        let err = validate_name_template("{title}_{nope}").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("未知占位符"), "消息: {}", err.message);
        let err = validate_name_template("{title").unwrap_err();
        assert!(err.message.contains("不配对"), "消息: {}", err.message);
        assert!(validate_name_template("  ").is_err());
    }

    #[test]
    fn render_replaces_every_placeholder() {
        let rendered =
            render_name_template("{date}_{title}_{owner}_{qn}_{bvid}_{task_id}", &context());
        assert_eq!(
            rendered,
            "2023-11-14_测试:标题_UP主_80_BV1xx411c7mD_task123"
        );
    }

    #[test]
    fn render_keeps_literal_text_and_lone_brace() {
        let ctx = context();
        assert_eq!(render_name_template("[{title}]", &ctx), "[测试:标题]");
        assert_eq!(render_name_template("a}b{title}", &ctx), "a}b测试:标题");
    }

    #[test]
    fn date_formats_and_falls_back_to_empty() {
        assert_eq!(format_pubdate_date(Some(1_700_000_000)), "2023-11-14");
        assert_eq!(format_pubdate_date(Some(86_400)), "1970-01-02");
        assert_eq!(format_pubdate_date(Some(0)), "");
        assert_eq!(format_pubdate_date(None), "");
        // 边界：闰日与年末。
        assert_eq!(format_pubdate_date(Some(951_782_400)), "2000-02-29");
        assert_eq!(format_pubdate_date(Some(1_704_067_199)), "2023-12-31");
    }

    #[test]
    fn render_final_stem_sanitizes_and_falls_back_to_task_id() {
        let ctx = context();
        let stem = render_final_stem("{title}:{owner}", &ctx);
        assert_eq!(stem, "测试_标题_UP主");
        // 非法路径分隔符不会造层。
        let stem = render_final_stem("{title}/x", &ctx);
        assert_eq!(stem, "测试_标题_x");
        // 只有 date 且无发布时间 -> 渲染为空 -> 兜底任务 id。
        let mut no_date = context();
        no_date.pubdate = None;
        assert_eq!(render_final_stem("{date}", &no_date), "task123");
        // 空模板/空字段都兜底到任务 id（不会输出空名）。
        let empty = NameContext {
            task_id: "tid".into(),
            ..Default::default()
        };
        assert_eq!(render_final_stem("{title}", &empty), "tid");
    }

    #[test]
    fn output_dir_layers_sanitize_and_skip_blank() {
        let base = Path::new("out");
        let dir = output_dir(base, Some("收藏夹:测试"), "UP:主", true, true);
        assert_eq!(dir, PathBuf::from("out").join("收藏夹_测试").join("UP_主"));
        // 标题 None / 空白 + owner 空：不加层。
        assert_eq!(output_dir(base, None, "", true, true), PathBuf::from("out"));
        assert_eq!(
            output_dir(base, Some("   "), "  ", true, true),
            PathBuf::from("out")
        );
        // 两层都可独立关闭。
        assert_eq!(
            output_dir(base, Some("列表"), "UP", false, true),
            PathBuf::from("out").join("UP")
        );
        assert_eq!(
            output_dir(base, Some("列表"), "UP", true, false),
            PathBuf::from("out").join("列表")
        );
    }
}
