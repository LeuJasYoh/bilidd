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

/// 执行控制：scope=task 走单任务子句柄（不波及其它并发任务）；all/batch 走全局控制。
pub fn control(
    state: &AppState,
    action: ControlAction,
    request: ControlRequest,
) -> CmdResult<ControlResult> {
    let core = state.core()?;
    let (applied, note) = match &request.scope {
        ControlScope::All => {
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
            ("all", None)
        }
        ControlScope::Task(task_id) => {
            let changed = match action {
                ControlAction::Pause => core.pause_task(task_id),
                ControlAction::Resume => core.resume_task(task_id),
                ControlAction::Cancel => core.cancel_task(task_id),
            };
            let note = if changed {
                None
            } else {
                Some("该任务当前不在活跃下载态（已暂停任务请点「重试」续传）".to_owned())
            };
            ("task", note)
        }
        ControlScope::Batch(batch_id) => {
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
            let note = if !state.runtime.has_batch(batch_id) {
                Some("该批量已结束，控制作用于全部任务".to_owned())
            } else {
                Some("作用于全部任务".to_owned())
            };
            ("all", note)
        }
    };
    Ok(ControlResult {
        action: action.name().to_owned(),
        applied: applied.to_owned(),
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
        assert!(result.note.unwrap().contains("已结束"));
    }
}
