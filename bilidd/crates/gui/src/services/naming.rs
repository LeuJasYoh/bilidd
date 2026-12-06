//! 命名预览命令：naming_preview。
//!
//! 与真实下载同一套实现（driver::naming）：先 validate_name_template 校验
//! （未知占位符/花括号不配对是错误，不静默渲染），再 render_final_stem 渲染并净化。
//! 纯函数、零 IO，前端下载页防抖调用即可实时预览；非法模板返回错误文案。

use driver::{render_final_stem, validate_name_template, NameContext};

use crate::dto::{NamingContextView, NamingPreviewRequest, NamingPreviewView};
use crate::error::{CmdResult, CommandError};

/// 渲染命名模板预览（返回最终落盘主干，不含扩展名）。
pub fn naming_preview(request: &NamingPreviewRequest) -> CmdResult<NamingPreviewView> {
    let template = request.template.trim();
    // 与 services::download 的入队前校验同源：非法模板一律 Fatal，不拖到下载途中。
    validate_name_template(template)
        .map_err(|error| CommandError::fatal(format!("命名模板非法：{}", error.message)))?;
    Ok(NamingPreviewView {
        stem: render_final_stem(template, &name_context(&request.ctx)),
    })
}

/// DTO 上下文 → driver NameContext（字段一一对应）。
fn name_context(view: &NamingContextView) -> NameContext {
    NameContext {
        title: view.title.clone(),
        owner: view.owner.clone(),
        qn: view.qn,
        pubdate: view.pubdate,
        bvid: view.bvid.clone(),
        task_id: view.task_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(template: &str) -> NamingPreviewRequest {
        NamingPreviewRequest {
            template: template.to_owned(),
            ctx: NamingContextView {
                title: "示例:视频".into(),
                owner: "UP主".into(),
                qn: 80,
                pubdate: Some(1_700_000_000),
                bvid: Some("BV1xx411c7mD".into()),
                task_id: "task-1".into(),
            },
        }
    }

    #[test]
    fn renders_all_placeholders_and_sanitizes() {
        let view =
            naming_preview(&request("{date}_{title}_{owner}_{qn}_{bvid}_{task_id}")).unwrap();
        assert_eq!(
            view.stem,
            "2023-11-14_示例_视频_UP主_80_BV1xx411c7mD_task-1"
        );
        // 非法路径分隔符被净化成下划线（不会造子目录）。
        assert_eq!(
            naming_preview(&request("{title}/x")).unwrap().stem,
            "示例_视频_x"
        );
    }

    #[test]
    fn empty_date_falls_back_to_task_id() {
        let mut req = request("{date}");
        req.ctx.pubdate = None;
        assert_eq!(naming_preview(&req).unwrap().stem, "task-1");
    }

    #[test]
    fn invalid_template_is_typed_fatal_error() {
        let unknown = naming_preview(&request("{bogus}")).unwrap_err();
        assert_eq!(unknown.kind, "fatal");
        assert!(
            unknown.message.contains("命名模板"),
            "消息: {}",
            unknown.message
        );
        assert!(unknown.message.contains("未知占位符"));

        let unclosed = naming_preview(&request("{title")).unwrap_err();
        assert!(unclosed.message.contains("不配对"));

        let empty = naming_preview(&request("   ")).unwrap_err();
        assert!(empty.message.contains("命名模板"));
    }
}
