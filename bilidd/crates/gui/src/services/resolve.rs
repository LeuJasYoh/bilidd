//! 解析命令：resolve_preview / resolve_list。

use crate::dto::{ResolveListView, ResolvePreview};
use crate::error::{CmdResult, CommandError};
use crate::mapping;
use crate::state::AppState;

/// 解析预览：await 完整解析（真实档位/文件规格）→ 下载页预览视图。
pub async fn resolve_preview(state: &AppState, input: &str) -> CmdResult<ResolvePreview> {
    let input = input.trim();
    if input.is_empty() {
        return Err(CommandError::fatal("请输入视频链接或 BV/av/ep/ss 号"));
    }
    let core = state.core()?;
    let media = core.resolve(input).await?;
    state.runtime.remember_preview(input, &media);
    Ok(mapping::preview_from_resolved(input, &media))
}

/// 列表解析：链接 → 列表视图（含不支持条目与警告）。
pub async fn resolve_list(state: &AppState, input: &str) -> CmdResult<ResolveListView> {
    let input = input.trim();
    if input.is_empty() {
        return Err(CommandError::fatal("请输入收藏夹/合集/空间等列表链接"));
    }
    let core = state.core()?;
    let list = core.resolve_list(input).await?;
    Ok(mapping::list_view_from_media(input, &list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sample_media, sample_media_list, test_state, ScriptedBackend};
    use std::sync::Arc;

    #[tokio::test]
    async fn preview_projects_resolved_media() {
        let backend = Arc::new(ScriptedBackend::default());
        *backend.media.lock().unwrap() = Some(sample_media());
        let state = test_state(backend);
        let preview = resolve_preview(&state, "  BV1xx411c7mD  ").await.unwrap();
        assert_eq!(preview.input, "BV1xx411c7mD");
        assert_eq!(preview.title, "示例视频");
        assert_eq!(preview.qn, 80);
        assert_eq!(preview.files.len(), 2);
    }

    #[tokio::test]
    async fn empty_input_is_rejected_before_backend() {
        let backend = Arc::new(ScriptedBackend::default());
        let state = test_state(backend);
        assert!(resolve_preview(&state, "   ").await.is_err());
        assert!(resolve_list(&state, "").await.is_err());
    }

    #[tokio::test]
    async fn backend_error_maps_to_command_error() {
        let backend = Arc::new(ScriptedBackend::default());
        *backend.resolve_error.lock().unwrap() = Some(contract::Error::re_resolve(412, "风控"));
        let state = test_state(backend);
        let error = resolve_preview(&state, "BV1").await.unwrap_err();
        assert_eq!(error.kind, "re-resolve");
        assert_eq!(error.code, 412);
    }

    #[tokio::test]
    async fn list_view_counts_supported_and_unsupported() {
        let backend = Arc::new(ScriptedBackend::default());
        *backend.list.lock().unwrap() = Some(sample_media_list());
        let state = test_state(backend);
        let view = resolve_list(&state, "https://example.invalid/fav")
            .await
            .unwrap();
        assert_eq!(view.title.as_deref(), Some("夹具收藏夹"));
        assert_eq!(view.items.len(), 3);
        assert_eq!(view.supported, 2);
        assert_eq!(view.unsupported, 1);
        assert_eq!(view.items[0].index, 0);
    }
}
