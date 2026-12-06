//! 页面/导航视图模型：四屏扁平导航（BiliDesk 取舍，首版）。

use serde::{Deserialize, Serialize};

/// 顶层视图（导航顺序即数组顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum View {
    /// 下载页（链接 → 解析预览 → 入队）。
    Download,
    /// 任务页（任务表/控制）。
    Tasks,
    /// 登录页（QR/Cookie）。
    Login,
    /// 设置页。
    Settings,
}

impl View {
    /// 全部视图（导航渲染顺序）。
    pub const ALL: [View; 4] = [View::Download, View::Tasks, View::Login, View::Settings];

    /// 稳定视图 id（前端 `data-view` / hash 用）。
    pub fn id(self) -> &'static str {
        match self {
            View::Download => "download",
            View::Tasks => "tasks",
            View::Login => "login",
            View::Settings => "settings",
        }
    }

    /// zh-CN 导航文案。
    pub fn label(self) -> &'static str {
        match self {
            View::Download => "下载",
            View::Tasks => "任务",
            View::Login => "登录",
            View::Settings => "设置",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_views_have_unique_ids_and_labels() {
        let mut ids: Vec<&str> = View::ALL.iter().map(|v| v.id()).collect();
        let mut labels: Vec<&str> = View::ALL.iter().map(|v| v.label()).collect();
        assert_eq!(ids.len(), 4);
        ids.sort();
        ids.dedup();
        labels.sort();
        labels.dedup();
        assert_eq!(ids.len(), 4, "视图 id 唯一");
        assert_eq!(labels.len(), 4, "视图文案唯一");
    }
}
