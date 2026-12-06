//! 状态 → 语义色角色与 zh-CN 文案：前端把角色映射到 `--status-*` 设计令牌。
//!
//! 只描述「语义」，不出现具体颜色值（令牌在 resources/theme.json，D5）。
//! 文案对齐 GUI demo `utils/status.ts`（排队中/下载中/已暂停/合并中/已完成/失败），
//! 内核枚举多出的「解析中」补一条。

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

/// 内核任务状态 → zh-CN 文案（对齐 demo `STATUS_META.label`）。
pub fn label(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Queued => "排队中",
        TaskStatus::Parsing => "解析中",
        TaskStatus::Downloading => "下载中",
        TaskStatus::Paused => "已暂停",
        TaskStatus::Merging => "合并中",
        TaskStatus::Completed => "已完成",
        TaskStatus::Failed => "失败",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUSES: [TaskStatus; 7] = [
        TaskStatus::Queued,
        TaskStatus::Parsing,
        TaskStatus::Downloading,
        TaskStatus::Paused,
        TaskStatus::Merging,
        TaskStatus::Completed,
        TaskStatus::Failed,
    ];

    #[test]
    fn every_task_status_has_a_unique_token() {
        let tokens: Vec<&str> = STATUSES.iter().map(|s| tone_for(*s).token()).collect();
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

    #[test]
    fn every_status_has_a_non_empty_and_unique_label() {
        let labels: Vec<&str> = STATUSES.iter().map(|s| label(*s)).collect();
        assert!(labels.iter().all(|text| !text.is_empty()));
        let mut unique = labels.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), STATUSES.len(), "状态文案不得重复");
        assert_eq!(label(TaskStatus::Completed), "已完成");
        assert_eq!(label(TaskStatus::Paused), "已暂停");
    }
}
