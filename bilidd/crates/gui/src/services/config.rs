//! 配置命令：config_show / config_set / config_path。

use crate::dto::{ConfigPathView, ConfigRow, ConfigSetRequest};
use crate::error::CmdResult;
use crate::state::AppState;

/// 生效配置（8 行，来源 file/default）。
pub fn config_show(state: &AppState) -> CmdResult<Vec<ConfigRow>> {
    Ok(state.config.rows())
}

/// 写入一个配置键；value 为 null 表示删键回默认。
///
/// `limit_rate` 会立即热更新运行中内核的令牌桶速率（免重启生效）。
pub fn config_set(state: &AppState, request: ConfigSetRequest) -> CmdResult<ConfigRow> {
    let row = state.config.set(&request.key, &request.value)?;
    if row.key == "limit_rate" {
        if let Ok(core) = state.core() {
            core.set_rate_limit(row.value.as_f64().unwrap_or(0.0));
        }
    }
    Ok(row)
}

/// 数据根与配置文件路径。
pub fn config_path(state: &AppState) -> ConfigPathView {
    ConfigPathView {
        data_dir: state.data_root.display().to_string(),
        config_path: state.config.path().display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{test_state, ScriptedBackend};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn config_show_and_set_roundtrip() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        let rows = config_show(&state).unwrap();
        assert_eq!(rows.len(), 8);
        assert!(rows.iter().all(|row| row.source == "default"));

        let updated = config_set(
            &state,
            ConfigSetRequest {
                key: "qn".into(),
                value: json!(120),
            },
        )
        .unwrap();
        assert_eq!(updated.value, json!(120));
        assert_eq!(updated.source, "file");
        let rows = config_show(&state).unwrap();
        let qn = rows.iter().find(|row| row.key == "qn").unwrap();
        assert_eq!(qn.source, "file");
    }

    #[test]
    fn config_path_reports_data_root() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        let view = config_path(&state);
        assert_eq!(view.data_dir, state.data_root.display().to_string());
        assert!(view.config_path.ends_with("config.json"));
    }
}
