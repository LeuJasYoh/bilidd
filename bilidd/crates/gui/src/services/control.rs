//! 控制命令：pause / resume / cancel。
//!
//! scope 语义（重要，G4 交互按此实现）：
//! - driver 的 DownloadControl 是**单进程全局**的（暂停/恢复/取消全部在跑任务）；
//!   首版 driver 门面没有按任务/按批量的独立控制通道；
//! - 因此 scope=task/batch 只用于前端定位与后端一致性校验，内核实际作用范围仍是 all，
//!   返回值 applied 恒为 all，note 里解释差异；
//! - 任务页的「暂停/恢复」按钮因此会对全部在跑任务生效（单任务下载场景与预期一致）。

use crate::dto::{ControlRequest, ControlResult, ControlScope};
use crate::error::CmdResult;
use crate::state::AppState;

/// 控制动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    /// 暂停。
    Pause,
    /// 恢复。
    Resume,
    /// 取消。
    Cancel,
}

impl ControlAction {
    /// 动作名（返回给前端）。
    pub fn name(self) -> &'static str {
        match self {
            ControlAction::Pause => "pause",
            ControlAction::Resume => "resume",
            ControlAction::Cancel => "cancel",
        }
    }
}

/// 执行控制（scope 只做定位/校验，内核作用于全局）。
pub fn control(
    state: &AppState,
    action: ControlAction,
    request: ControlRequest,
) -> CmdResult<ControlResult> {
    let core = state.core()?;
    let mut note = None;
    match &request.scope {
        ControlScope::All => {}
        ControlScope::Task(task_id) => {
            note = Some(format!(
                "driver 的暂停/恢复/取消为进程级共享控制（作用于全部任务）；task_id={task_id} 仅用于前端定位"
            ));
        }
        ControlScope::Batch(batch_id) => {
            if !state.runtime.has_batch(batch_id) {
                note = Some(format!(
                    "批量 {batch_id} 不在本进程上下文中（可能已结束）；控制仍作用于全部在跑任务"
                ));
            } else {
                note = Some(
                    "driver 的暂停/恢复/取消为进程级共享控制（作用于全部任务）；batch_id 仅用于前端定位".to_owned(),
                );
            }
        }
    }
    match action {
        ControlAction::Pause => {
            core.pause();
        }
        ControlAction::Resume => {
            core.resume();
        }
        ControlAction::Cancel => {
            core.cancel();
        }
    }
    Ok(ControlResult {
        action: action.name().to_owned(),
        applied: "all".to_owned(),
        scope: request.scope,
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{test_state, ScriptedBackend};
    use std::sync::Arc;

    #[test]
    fn control_calls_backend_and_reports_global_scope() {
        let backend = Arc::new(ScriptedBackend::default());
        let state = test_state(backend.clone());
        let result = control(
            &state,
            ControlAction::Pause,
            ControlRequest {
                scope: ControlScope::All,
            },
        )
        .unwrap();
        assert_eq!(result.action, "pause");
        assert_eq!(result.applied, "all");
        assert!(result.note.is_none());
        assert_eq!(*backend.control.lock().unwrap(), vec!["pause"]);

        control(
            &state,
            ControlAction::Cancel,
            ControlRequest {
                scope: ControlScope::Task("t1".into()),
            },
        )
        .unwrap();
        assert_eq!(*backend.control.lock().unwrap(), vec!["pause", "cancel"]);
        let result = control(
            &state,
            ControlAction::Resume,
            ControlRequest {
                scope: ControlScope::Batch("missing".into()),
            },
        )
        .unwrap();
        assert!(result.note.unwrap().contains("不在本进程"));
    }
}
