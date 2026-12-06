//! 登录命令：login_status / login_qr_start / login_qr_poll / login_cookie /
//! refresh / import_credentials。
//!
//! 扫码流程对象（QrLoginFlow）由后端 state 持有（flow_id → Arc<QrLoginFlow>），
//! 二维码 PNG data URL 由后端渲染（前端不引 qrcode，Web#7）。

use driver::{QrPollOutcome, RefreshOutcome, QR_POLL_INTERVAL_MS, QR_TTL_SECONDS};

use crate::dto::{
    ImportCredentialsRequest, ImportCredentialsView, LoginStatusView, QrPollState, QrPollView,
    QrStartView, RefreshView,
};
use crate::error::{CmdResult, CommandError};
use crate::mapping;
use crate::qr;
use crate::state::AppState;

/// 当前登录态（启动恢复；从不发送登录写请求）。
pub async fn login_status(state: &AppState) -> CmdResult<LoginStatusView> {
    let core = state.core()?;
    let status = core.login_status().await?;
    Ok(mapping::login_status_view(status.as_ref()))
}

/// 申请扫码二维码（后端渲染 PNG data URL，流程存 state）。
pub async fn login_qr_start(state: &AppState) -> CmdResult<QrStartView> {
    let core = state.core()?;
    let flow = core.login_qr().await?;
    let data_url = qr::qr_png_data_url(flow.qrcode_url())?;
    let flow_id = state.runtime.next_flow_id();
    state.runtime.store_qr_flow(flow_id.clone(), flow);
    Ok(QrStartView {
        flow_id,
        qr_png_data_url: data_url,
        expires_in_seconds: QR_TTL_SECONDS,
        poll_interval_ms: QR_POLL_INTERVAL_MS,
    })
}

/// 轮询一次扫码状态；成功时凭证已落盘并 fetch nav，同时发 login 事件。
pub async fn login_qr_poll(state: &AppState, flow_id: &str) -> CmdResult<QrPollView> {
    let core = state.core()?;
    let flow = state.runtime.qr_flow(flow_id)?;
    let outcome = core.login_poll(flow.as_ref()).await?;
    match outcome {
        QrPollOutcome::WaitingForScan => Ok(QrPollView {
            state: QrPollState::WaitingScan,
            status: LoginStatusView::default(),
        }),
        QrPollOutcome::WaitingForConfirmation => Ok(QrPollView {
            state: QrPollState::WaitingConfirmation,
            status: LoginStatusView::default(),
        }),
        QrPollOutcome::Expired => {
            state.runtime.remove_qr_flow(flow_id);
            Ok(QrPollView {
                state: QrPollState::Expired,
                status: LoginStatusView::default(),
            })
        }
        QrPollOutcome::Success { .. } => {
            state.runtime.remove_qr_flow(flow_id);
            let status = core
                .login_status()
                .await
                .map(|state| mapping::login_status_view(state.as_ref()))
                .unwrap_or_default();
            state.bridge().login("qr", &status);
            Ok(QrPollView {
                state: QrPollState::Success,
                status,
            })
        }
    }
}

/// Cookie 粘贴登录（nav 校验通过才落盘）。
pub async fn login_cookie(state: &AppState, raw: &str) -> CmdResult<LoginStatusView> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(CommandError::fatal("Cookie 内容不能为空"));
    }
    let core = state.core()?;
    let login = core.login_cookie(raw).await?;
    let status = mapping::login_status_view(Some(&login));
    state.bridge().login("cookie", &status);
    Ok(status)
}

/// 强制刷新 cookie 四步（M2）。
pub async fn refresh(state: &AppState) -> CmdResult<RefreshView> {
    let core = state.core()?;
    let outcome = core.refresh().await?;
    match outcome {
        RefreshOutcome::NotNeeded => Ok(RefreshView {
            state: "not-needed".to_owned(),
            message: None,
        }),
        RefreshOutcome::Refreshed { .. } => {
            let status = core
                .login_status()
                .await
                .map(|state| mapping::login_status_view(state.as_ref()))
                .unwrap_or_default();
            state.bridge().login("refresh", &status);
            Ok(RefreshView {
                state: "refreshed".to_owned(),
                message: None,
            })
        }
        RefreshOutcome::NeedRelogin { reason } => Ok(RefreshView {
            state: "need-relogin".to_owned(),
            message: Some(reason),
        }),
    }
}

/// 退出登录：清本机凭证（vault 删除 + 共享 jar 登录 cookie），发 login 事件。
///
/// 失败（如凭证文件被占用）返回错误，前端提示后仍可手动删数据目录；
/// 成功与否都返回未登录态视图，避免前端胶囊停留在过期登录态。
pub fn logout(state: &AppState) -> CmdResult<LoginStatusView> {
    let core = state.core()?;
    core.logout()?;
    let status = LoginStatusView::default();
    state.bridge().login("logout", &status);
    Ok(status)
}

/// 导入凭证包（cookies 键值 + 可选 refresh_token）。
pub async fn import_credentials(
    state: &AppState,
    request: ImportCredentialsRequest,
) -> CmdResult<ImportCredentialsView> {
    let core = state.core()?;
    let cookies: Vec<(String, String)> = request.cookies.into_iter().collect();
    let imported = cookies.len();
    let has_refresh_token = request
        .refresh_token
        .as_deref()
        .is_some_and(|token| !token.trim().is_empty());
    core.import_credentials(&cookies, request.refresh_token)?;
    let status = core
        .login_status()
        .await
        .map(|state| mapping::login_status_view(state.as_ref()))
        .unwrap_or_default();
    state.bridge().login("import", &status);
    Ok(ImportCredentialsView {
        imported,
        has_refresh_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{test_state, RecordingHarness, ScriptedBackend};
    use std::sync::Arc;

    #[tokio::test]
    async fn status_without_login_is_anonymous() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        let status = login_status(&state).await.unwrap();
        assert!(!status.logged_in);
        assert!(status.uname.is_empty());
    }

    #[tokio::test]
    async fn qr_start_error_from_backend_is_typed() {
        let backend = Arc::new(ScriptedBackend::default());
        let state = test_state(backend);
        let error = login_qr_start(&state).await.unwrap_err();
        assert_eq!(error.kind, "fatal");
        assert!(error.message.contains("夹具") || error.message.contains("脚本"));
    }

    #[tokio::test]
    async fn missing_flow_id_reports_clear_error() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        let error = login_qr_poll(&state, "nope").await.unwrap_err();
        assert!(error.message.contains("扫码流程"));
    }

    #[tokio::test]
    async fn empty_cookie_is_rejected() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        assert!(login_cookie(&state, "  ").await.is_err());
    }

    #[tokio::test]
    async fn refresh_need_relogin_is_a_view_not_error() {
        let backend = Arc::new(ScriptedBackend::default());
        *backend.refresh_outcome.lock().unwrap() = Some(RefreshOutcome::NeedRelogin {
            reason: "token 轮换".into(),
        });
        let state = test_state(backend);
        let view = refresh(&state).await.unwrap();
        assert_eq!(view.state, "need-relogin");
        assert_eq!(view.message.as_deref(), Some("token 轮换"));
    }

    #[test]
    fn logout_clears_backend_credentials_and_emits_login_event() {
        let backend = Arc::new(ScriptedBackend::default());
        let harness = RecordingHarness::new(backend.clone());
        let status = logout(&harness.state).unwrap();
        assert!(!status.logged_in);
        assert!(status.uname.is_empty());
        assert!(status.mid.is_none());
        assert!(
            backend
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|call| call == "logout"),
            "应调用内核 logout"
        );
        let event = harness.sink.last("login").expect("login 事件");
        assert_eq!(event["source"], "logout");
        assert_eq!(event["status"]["logged_in"], false);
        assert_eq!(event["status"]["uname"], "");
    }

    #[test]
    fn logout_without_core_reports_startup_error() {
        // 内核初始化失败（core=None）时命令返回启动错误，不 panic。
        let dir = tempfile::tempdir().unwrap();
        let config = std::sync::Arc::new(crate::config::ConfigService::open(dir.path()).unwrap());
        let sink = std::sync::Arc::new(crate::events::RecordingSink::default());
        let runtime = std::sync::Arc::new(crate::state::Runtime::new(
            crate::state::ModeFlags::default(),
        ));
        let state = AppState::new(
            dir.path().to_path_buf(),
            None,
            Some("内核初始化失败".into()),
            sink,
            config,
            runtime,
            crate::state::ModeFlags::default(),
        );
        let error = logout(&state).unwrap_err();
        assert!(error.message.contains("内核初始化失败"));
    }

    #[tokio::test]
    async fn import_credentials_reports_counts() {
        let backend = Arc::new(ScriptedBackend::default());
        let state = test_state(backend.clone());
        let view = import_credentials(
            &state,
            ImportCredentialsRequest {
                cookies: [("SESSDATA".to_owned(), "x".to_owned())]
                    .into_iter()
                    .collect(),
                refresh_token: Some("token".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(view.imported, 1);
        assert!(view.has_refresh_token);
        assert_eq!(backend.imported.lock().unwrap().len(), 1);
    }
}
