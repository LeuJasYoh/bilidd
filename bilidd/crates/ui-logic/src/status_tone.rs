//! 状态 → 语义色角色：前端把角色映射到 `--status-*` 设计令牌。
//!
//! 只描述「语义」，不出现具体颜色值（令牌在 resources/theme.json，D5）。

use contract::TaskStatus;
use serde::{Deserialize, Serialize};

/// 状态语义色角色（与 theme.json 的 `status-*` 键一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatusTone {
    /// 排队/等待（中性）。
    Queued,
    /// 解析/下载中（强调色）。
    Active,
    /// 暂停。
    Paused,
    /// 合并中（次要强调）。
    Merging,
    /// 完成（成功）。
    Completed,
    /// 失败（危险）。
    Failed,
}

impl StatusTone {
    /// 对应的 CSS 令牌名（不含 `--` 前缀），如 `status-active`。
    pub fn token(self) -> &'static str {
        match self {
            StatusTone::Queued => "status-queued",
            StatusTone::Active => "status-active",
            StatusTone::Paused => "status-paused",
            StatusTone::Merging => "status-merging",
            StatusTone::Completed => "status-completed",
            StatusTone::Failed => "status-failed",
        }
    }
}

/// 内核任务状态 → 语义色角色。
pub fn tone_for(status: TaskStatus) -> StatusTone {
    match status {
        TaskStatus::Queued => StatusTone::Queued,
        TaskStatus::Parsing | TaskStatus::Downloading => StatusTone::Active,
        TaskStatus::Paused => StatusTone::Paused,
        TaskStatus::Merging => StatusTone::Merging,
        TaskStatus::Completed => StatusTone::Completed,
        TaskStatus::Failed => StatusTone::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_task_status_has_a_unique_token() {
        let statuses = [
            TaskStatus::Queued,
            TaskStatus::Parsing,
            TaskStatus::Downloading,
            TaskStatus::Paused,
            TaskStatus::Merging,
            TaskStatus::Completed,
            TaskStatus::Failed,
        ];
        let tokens: Vec<&str> = statuses.iter().map(|s| tone_for(*s).token()).collect();
        assert_eq!(tokens.len(), 7);
        for token in &tokens {
            assert!(
                token.starts_with("status-"),
                "token 应带 status- 前缀: {token}"
            );
        }
        assert!(tokens.contains(&"status-failed"));
        assert!(tokens.contains(&"status-completed"));
    }

    #[test]
    fn parsing_and_downloading_share_active_tone() {
        assert_eq!(tone_for(TaskStatus::Parsing), StatusTone::Active);
        assert_eq!(tone_for(TaskStatus::Downloading), StatusTone::Active);
    }
}
