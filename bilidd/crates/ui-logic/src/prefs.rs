//! 界面偏好：diff-only 落盘（只存与默认不同项，serde default 读旧文件）。
//!
//! 主题/动画三态：`None` = 跟随系统；主题 `Some(true)` = 浅色、`Some(false)` = 深色；
//! 动画 `Some(true)` = 开、`Some(false)` = 关（Argus charts.rs:1911 同款三态）。

use serde::{Deserialize, Serialize};

/// 界面偏好（所有字段 Option：None 表示「用默认」）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// 主题：None=跟随系统，Some(true)=浅色，Some(false)=深色。
    pub theme: Option<bool>,
    /// 动画：None=跟随系统，Some(true)=开，Some(false)=关。
    pub motion: Option<bool>,
    /// 侧栏宽度（None=默认 200px）。
    pub sidebar_width: Option<u16>,
    /// 指针在表/菜单上时冻结行序（None=默认开）。
    pub hold_order_on_hover: Option<bool>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: None,
            motion: None,
            sidebar_width: None,
            hold_order_on_hover: Some(true),
        }
    }
}

impl Prefs {
    /// 把值回落到默认（用于读取后补全）。
    pub fn hold_order_on_hover(&self) -> bool {
        self.hold_order_on_hover.unwrap_or(true)
    }
}

/// 只保留与默认不同的项（落盘用）。
pub fn diff(prefs: &Prefs) -> Prefs {
    let defaults = Prefs::default();
    Prefs {
        theme: if prefs.theme == defaults.theme {
            None
        } else {
            prefs.theme
        },
        motion: if prefs.motion == defaults.motion {
            None
        } else {
            prefs.motion
        },
        sidebar_width: if prefs.sidebar_width == defaults.sidebar_width {
            None
        } else {
            prefs.sidebar_width
        },
        hold_order_on_hover: if prefs.hold_order_on_hover == defaults.hold_order_on_hover {
            None
        } else {
            prefs.hold_order_on_hover
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_diff_is_empty() {
        let diff = diff(&Prefs::default());
        assert_eq!(
            diff,
            Prefs {
                theme: None,
                motion: None,
                sidebar_width: None,
                hold_order_on_hover: None
            }
        );
    }

    #[test]
    fn changed_fields_survive_diff() {
        let prefs = Prefs {
            theme: Some(false),
            motion: Some(false),
            sidebar_width: None,
            hold_order_on_hover: Some(true),
        };
        let diff = diff(&prefs);
        assert_eq!(diff.theme, Some(false));
        // motion 默认 None，改动后应保留。
        assert_eq!(diff.motion, Some(false));
        // hold_order_on_hover 与默认相同（Some(true)），diff 后回落到 None。
        assert_eq!(diff.hold_order_on_hover, None);
    }
}
