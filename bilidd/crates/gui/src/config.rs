//! 配置服务：data-dir/config.json 的读写 + 默认值合并 + DriverConfig 组装。
//!
//! 键集合与 CLI 配置一致（非敏感项，D5）：proxy / limit_rate / qn / codec / audio /
//! output_dir / ffmpeg_path / vault / on_conflict。
//!
//! 语义：
//! - config_show 的每一行给「生效值 + 来源」（file 或 default）；
//! - config_set 校验后原子写（store::ConfigStore），value 为 null 表示删键回默认；
//! - driver 在启动时按快照构造，配置改动**下次启动生效**（G4 设置页据此提示）。

use std::path::{Path, PathBuf};

use contract::StreamPreference;
use driver::{ConfigStore, ConflictResolution, DriverConfig, ProxyMode, VaultBackend};
use serde_json::{json, Value};
use ui_logic::format;

use crate::dto::ConfigRow;
use crate::error::{CmdResult, CommandError};

/// 配置文件名（放在数据目录下，与任务库/凭证同级）。
pub const CONFIG_FILE_NAME: &str = "config.json";

/// 配置项（config_show 顺序即此表）。
pub const CONFIG_KEYS: [&str; 9] = [
    "proxy",
    "limit_rate",
    "qn",
    "codec",
    "audio",
    "output_dir",
    "ffmpeg_path",
    "vault",
    "on_conflict",
];

/// 配置服务（ConfigStore 句柄 Clone 共享状态；路径在数据根下）。
pub struct ConfigService {
    data_dir: PathBuf,
    path: PathBuf,
    store: ConfigStore,
    warnings: Vec<String>,
}

impl ConfigService {
    /// 打开（或创建）数据根下的 config.json；坏文件由 ConfigStore 备份自愈。
    pub fn open(data_dir: impl Into<PathBuf>) -> CmdResult<Self> {
        let data_dir = data_dir.into();
        let path = data_dir.join(CONFIG_FILE_NAME);
        let store = ConfigStore::open(&path).map_err(CommandError::from)?;
        let mut service = Self {
            data_dir,
            path,
            store,
            warnings: Vec::new(),
        };
        // 打开即校验一遍：未知键/非法值只告警不失败（与 CLI 一致）。
        for (key, value) in service.store.snapshot() {
            if !CONFIG_KEYS.contains(&key.as_str()) {
                service
                    .warnings
                    .push(format!("配置文件含未知键 {key}（已忽略）"));
                continue;
            }
            if let Err(reason) = validate_value(&key, &value) {
                service
                    .warnings
                    .push(format!("配置文件项 {key} 非法（{reason}），已忽略"));
            }
        }
        Ok(service)
    }

    /// 数据根。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// config.json 路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 打开时的配置告警（未知键/非法值；前端可 toast）。
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// 生效值（已校验；None = 未配置，用内置默认）。
    fn effective(&self, key: &str) -> Option<Value> {
        let raw = self.store.get(key)?;
        validate_value(key, &raw).ok()
    }

    /// config_show：9 行配置（生效值 + 来源）。
    pub fn rows(&self) -> Vec<ConfigRow> {
        CONFIG_KEYS
            .iter()
            .map(|key| {
                let configured = self.effective(key);
                let (value, source) = match configured {
                    Some(value) => (value, "file"),
                    None => (default_value(key, &self.data_dir), "default"),
                };
                ConfigRow {
                    key: (*key).to_owned(),
                    display: display_value(key, &value),
                    value,
                    source: source.to_owned(),
                }
            })
            .collect()
    }

    /// 写入一个配置键（value 为 null 表示删键回默认）；返回写入后的行。
    pub fn set(&self, key: &str, value: &Value) -> CmdResult<ConfigRow> {
        if !CONFIG_KEYS.contains(&key) {
            return Err(CommandError::fatal(format!(
                "未知配置键 {key}；可用键: {}",
                CONFIG_KEYS.join(" / ")
            )));
        }
        let (value, source) = if value.is_null() {
            self.store.remove(key);
            self.store.save().map_err(CommandError::from)?;
            (default_value(key, &self.data_dir), "default")
        } else {
            let normalized = validate_value(key, value).map_err(CommandError::fatal)?;
            self.store.set(key, normalized.clone());
            self.store.save().map_err(CommandError::from)?;
            (normalized, "file")
        };
        Ok(ConfigRow {
            key: key.to_owned(),
            display: display_value(key, &value),
            value,
            source: source.to_owned(),
        })
    }

    /// 组装 DriverConfig（启动时唯一入口；G4 改配置后重启生效）。
    pub fn driver_config(&self) -> DriverConfig {
        let mut config = DriverConfig::with_data_dir(&self.data_dir);
        if let Some(value) = self.effective("proxy") {
            if let Some(raw) = value.as_str() {
                config = config.with_proxy(parse_proxy_mode(raw));
            }
        }
        if let Some(rate) = self
            .effective("limit_rate")
            .and_then(|value| value.as_f64())
        {
            config = config.with_rate_limit(rate);
        }
        let mut pref = StreamPreference::default();
        if let Some(qn) = self
            .effective("qn")
            .and_then(|value| value.as_u64())
            .map(|qn| qn as u32)
        {
            pref.qn = Some(qn);
        }
        if let Some(codec) = self
            .effective("codec")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            pref.codec_order = codec_order(&codec);
        }
        if let Some(audio) = self
            .effective("audio")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            apply_audio(&audio, &mut pref);
        }
        config = config.with_preference(pref);
        if let Some(dir) = self
            .effective("output_dir")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            config = config.with_output_dir(dir);
        }
        if let Some(path) = self
            .effective("ffmpeg_path")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            config = config.with_ffmpeg_path(path);
        }
        if let Some(vault) = self
            .effective("vault")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            config = config.with_vault_backend(if vault == "keyring" {
                VaultBackend::Keyring
            } else {
                VaultBackend::File
            });
        }
        if let Some(conflict) = self
            .effective("on_conflict")
            .and_then(|value| value.as_str().map(str::to_owned))
        {
            config = config.with_conflict(if conflict == "overwrite" {
                ConflictResolution::Overwrite
            } else {
                ConflictResolution::AutoRename
            });
        }
        config
    }
}

/// 代理规范字符串 → driver ProxyMode。
fn parse_proxy_mode(raw: &str) -> ProxyMode {
    match raw {
        "system" => ProxyMode::System,
        "none" => ProxyMode::None,
        url => ProxyMode::Manual(url.to_owned()),
    }
}

/// 编码偏好 → codecid 优先序（与 CLI 同义；下载命令手选复用）。
pub(crate) fn codec_order(codec: &str) -> Vec<u32> {
    match codec {
        "avc" => vec![7],
        "hevc" => vec![12],
        "av1" => vec![13],
        _ => vec![13, 12, 7],
    }
}

/// 音频偏好 → StreamPreference（与 CLI 同义；下载命令手选复用）。
pub(crate) fn apply_audio(audio: &str, pref: &mut StreamPreference) {
    match audio {
        "hires" => {
            pref.prefer_hires = true;
            pref.prefer_dolby = false;
        }
        "dolby" => {
            pref.prefer_hires = false;
            pref.prefer_dolby = true;
        }
        "highest" => {
            pref.prefer_hires = false;
            pref.prefer_dolby = false;
        }
        _ => {
            pref.prefer_hires = true;
            pref.prefer_dolby = true;
        }
    }
}

/// 内置默认值（未配置时 config_show 展示）。
fn default_value(key: &str, data_dir: &Path) -> Value {
    match key {
        "proxy" => json!("none"),
        "limit_rate" => json!(0.0),
        "qn" => Value::Null,
        "codec" => json!("auto"),
        "audio" => json!("auto"),
        "output_dir" => json!(data_dir.join("downloads").display().to_string()),
        "ffmpeg_path" => Value::Null,
        "vault" => json!("file"),
        "on_conflict" => json!("rename"),
        _ => Value::Null,
    }
}

/// 值的人话展示（与 CLI config show 对齐）。
fn display_value(key: &str, value: &Value) -> String {
    match key {
        "proxy" => match value.as_str() {
            Some("none") | None => "none（直连）".to_owned(),
            Some("system") => "system（跟随系统）".to_owned(),
            Some(url) => url.to_owned(),
        },
        "limit_rate" => {
            let rate = value.as_f64().unwrap_or(0.0);
            if rate <= 0.0 {
                "0（不限）".to_owned()
            } else if rate >= 1024.0 {
                format!("{}/s", format::bytes(rate.round() as u64))
            } else {
                format!("{rate:.1} B/s")
            }
        }
        "qn" => match value.as_u64() {
            Some(qn) => qn.to_string(),
            None => "自动（最高可用）".to_owned(),
        },
        "codec" => match value.as_str() {
            Some("auto") | None => "auto（AV1 > HEVC > AVC）".to_owned(),
            Some(codec) => codec.to_owned(),
        },
        "audio" => match value.as_str() {
            Some("auto") | None => "auto（Hi-Res > 杜比 > 常规最高）".to_owned(),
            Some(audio) => audio.to_owned(),
        },
        "output_dir" => match value.as_str() {
            Some(path) => path.to_owned(),
            None => format::UNKNOWN.to_owned(),
        },
        "ffmpeg_path" => match value.as_str() {
            Some(path) => path.to_owned(),
            None => "自动探测（bundled → 系统 PATH）".to_owned(),
        },
        "vault" => match value.as_str() {
            Some("keyring") => "keyring（系统密钥库）".to_owned(),
            _ => "file（本地加密文件）".to_owned(),
        },
        "on_conflict" => match value.as_str() {
            Some("overwrite") => "overwrite（覆盖）".to_owned(),
            _ => "rename（保留两者，自动加 (n)）".to_owned(),
        },
        _ => value.to_string(),
    }
}

/// 校验并归一化配置值（返回落盘用的规范 JSON）。
fn validate_value(key: &str, value: &Value) -> Result<Value, String> {
    match key {
        "proxy" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "proxy 应为字符串".to_owned())?
                .trim();
            let lower = raw.to_ascii_lowercase();
            if matches!(lower.as_str(), "none" | "direct" | "off" | "no") {
                return Ok(json!("none"));
            }
            if matches!(lower.as_str(), "system" | "auto" | "env") {
                return Ok(json!("system"));
            }
            let Some((scheme, rest)) = raw.split_once("://") else {
                return Err(format!(
                    "无法识别代理 {raw}：请写 none、system 或完整 URL（如 http://127.0.0.1:7890）"
                ));
            };
            match scheme.to_ascii_lowercase().as_str() {
                "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h" => {}
                other => return Err(format!("不支持的代理协议 {other}")),
            }
            if rest.is_empty() {
                return Err("代理 URL 缺少主机".to_owned());
            }
            Ok(json!(raw))
        }
        "limit_rate" => {
            let rate = match value {
                Value::Number(number) => {
                    number.as_f64().ok_or_else(|| "不是有效数字".to_owned())?
                }
                Value::String(raw) => parse_rate(raw)?,
                _ => return Err("应为数字或字符串（如 500K / 2M）".to_owned()),
            };
            if !rate.is_finite() || rate < 0.0 {
                return Err("限速必须是非负有限数（0 = 不限）".to_owned());
            }
            if rate > 0.0 && rate < 1.0 {
                return Err("限速最小 1 B/s（0 = 不限）".to_owned());
            }
            Ok(json!(rate))
        }
        "qn" => {
            let qn = value
                .as_u64()
                .ok_or_else(|| "qn 应为正整数（如 80/116/120）".to_owned())?;
            if !(1..=100_000).contains(&qn) {
                return Err(format!("qn 超出范围（1..=100000）：{qn}"));
            }
            Ok(json!(qn))
        }
        "codec" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "codec 应为字符串".to_owned())?
                .to_ascii_lowercase();
            if !matches!(raw.as_str(), "auto" | "avc" | "hevc" | "av1") {
                return Err(format!("codec 取值非法 {raw}：可用 auto/avc/hevc/av1"));
            }
            Ok(json!(raw))
        }
        "audio" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "audio 应为字符串".to_owned())?
                .to_ascii_lowercase();
            if !matches!(raw.as_str(), "auto" | "hires" | "dolby" | "highest") {
                return Err(format!(
                    "audio 取值非法 {raw}：可用 auto/hires/dolby/highest"
                ));
            }
            Ok(json!(raw))
        }
        "output_dir" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "output_dir 应为字符串".to_owned())?
                .trim();
            if raw.is_empty() {
                return Err("输出目录不能为空".to_owned());
            }
            Ok(json!(raw))
        }
        "ffmpeg_path" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "ffmpeg_path 应为字符串".to_owned())?
                .trim();
            if raw.is_empty() {
                return Err("ffmpeg 路径不能为空".to_owned());
            }
            if !Path::new(raw).is_file() {
                return Err(format!("ffmpeg 路径不存在或不是文件: {raw}"));
            }
            Ok(json!(raw))
        }
        "vault" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "vault 应为字符串".to_owned())?
                .to_ascii_lowercase();
            if !matches!(raw.as_str(), "file" | "keyring") {
                return Err(format!("vault 取值非法 {raw}：可用 file/keyring"));
            }
            Ok(json!(raw))
        }
        "on_conflict" => {
            let raw = value
                .as_str()
                .ok_or_else(|| "on_conflict 应为字符串".to_owned())?
                .to_ascii_lowercase();
            if !matches!(raw.as_str(), "rename" | "overwrite") {
                return Err(format!("on_conflict 取值非法 {raw}：可用 rename/overwrite"));
            }
            Ok(json!(raw))
        }
        other => Err(format!("未知配置键 {other}")),
    }
}

/// 限速字符串解析（字节/秒；支持 K/M/G 与 KiB/MiB/GiB 后缀，/s 可省略）。
fn parse_rate(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("限速值不能为空（0 = 不限）".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "0" | "off" | "none" | "unlimited" | "no-limit"
    ) {
        return Ok(0.0);
    }
    let body = lower.strip_suffix("/s").unwrap_or(lower.as_str()).trim();
    let units: [(&str, f64); 13] = [
        ("gib", 1024.0 * 1024.0 * 1024.0),
        ("mib", 1024.0 * 1024.0),
        ("kib", 1024.0),
        ("gb", 1024.0 * 1024.0 * 1024.0),
        ("mb", 1024.0 * 1024.0),
        ("kb", 1024.0),
        ("gi", 1024.0 * 1024.0 * 1024.0),
        ("mi", 1024.0 * 1024.0),
        ("ki", 1024.0),
        ("g", 1024.0 * 1024.0 * 1024.0),
        ("m", 1024.0 * 1024.0),
        ("k", 1024.0),
        ("b", 1.0),
    ];
    let (number, multiplier) = match units
        .iter()
        .find_map(|(suffix, multiplier)| body.strip_suffix(suffix).map(|rest| (rest, *multiplier)))
    {
        Some(pair) => pair,
        None => (body, 1.0),
    };
    let value: f64 = number
        .trim()
        .parse()
        .map_err(|_| format!("无法解析限速值 {raw}：可写 500K、2M、1.5MiB（0=不限）"))?;
    if !value.is_finite() || value < 0.0 {
        return Err("限速值必须是非负有限数".to_owned());
    }
    Ok(value * multiplier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service() -> (tempfile::TempDir, ConfigService) {
        let dir = tempfile::tempdir().expect("临时目录");
        let service = ConfigService::open(dir.path()).expect("打开配置服务");
        (dir, service)
    }

    #[test]
    fn default_rows_cover_all_keys_with_default_source() {
        let (_dir, service) = service();
        let rows = service.rows();
        let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, CONFIG_KEYS.to_vec());
        for row in &rows {
            assert_eq!(row.source, "default", "{} 应为默认来源", row.key);
        }
        let qn = rows.iter().find(|row| row.key == "qn").unwrap();
        assert!(qn.value.is_null());
        assert!(qn.display.contains("自动"));
        let output = rows.iter().find(|row| row.key == "output_dir").unwrap();
        assert!(output.display.contains("downloads"));
        let rate = rows.iter().find(|row| row.key == "limit_rate").unwrap();
        assert_eq!(rate.display, "0（不限）");
    }

    #[test]
    fn set_persists_and_marks_file_source() {
        let (_dir, service) = service();
        let row = service.set("qn", &json!(80)).unwrap();
        assert_eq!(row.source, "file");
        assert_eq!(row.value, json!(80));
        let row = service.set("limit_rate", &json!("2M")).unwrap();
        assert_eq!(row.value, json!(2.0 * 1024.0 * 1024.0));
        assert!(row.display.contains("MiB/s"));
        // 重开配置文件仍在（原子写落盘）。
        let reopened = ConfigService::open(service.data_dir()).unwrap();
        let rows = reopened.rows();
        let qn = rows.iter().find(|row| row.key == "qn").unwrap();
        assert_eq!(qn.source, "file");
        assert_eq!(qn.value, json!(80));
    }

    #[test]
    fn set_null_resets_to_default() {
        let (_dir, service) = service();
        service.set("codec", &json!("hevc")).unwrap();
        let row = service.set("codec", &Value::Null).unwrap();
        assert_eq!(row.source, "default");
        assert_eq!(row.value, json!("auto"));
    }

    #[test]
    fn set_rejects_unknown_keys_and_bad_values() {
        let (_dir, service) = service();
        assert!(service.set("bogus", &json!(1)).is_err());
        assert!(service.set("qn", &json!(0)).is_err());
        assert!(service.set("qn", &json!("80")).is_err());
        assert!(service.set("codec", &json!("bogus")).is_err());
        assert!(service.set("audio", &json!("bogus")).is_err());
        assert!(service.set("limit_rate", &json!(-1.0)).is_err());
        assert!(service.set("limit_rate", &json!(0.5)).is_err());
        assert!(service.set("proxy", &json!("bogus")).is_err());
        assert!(service.set("proxy", &json!("system")).is_ok());
        assert!(service.set("vault", &json!("bogus")).is_err());
        assert!(service.set("on_conflict", &json!("bogus")).is_err());
        assert!(service.set("output_dir", &json!("")).is_err());
        // ffmpeg 路径必须真实存在。
        assert!(service
            .set("ffmpeg_path", &json!("D:/definitely/missing/ffmpeg.exe"))
            .is_err());
    }

    #[test]
    fn proxy_and_rate_normalization() {
        let (_dir, service) = service();
        assert_eq!(
            service.set("proxy", &json!("DIRECT")).unwrap().value,
            json!("none")
        );
        assert_eq!(
            service.set("proxy", &json!("env")).unwrap().value,
            json!("system")
        );
        assert_eq!(
            service
                .set("proxy", &json!("http://127.0.0.1:7890"))
                .unwrap()
                .value,
            json!("http://127.0.0.1:7890")
        );
        assert_eq!(
            service.set("limit_rate", &json!("500K")).unwrap().value,
            json!(500.0 * 1024.0)
        );
        assert_eq!(
            service.set("limit_rate", &json!(0)).unwrap().value,
            json!(0.0)
        );
    }

    #[test]
    fn driver_config_applies_configured_values() {
        let dir = tempfile::tempdir().unwrap();
        let service = ConfigService::open(dir.path()).unwrap();
        let ffmpeg = dir.path().join("ffmpeg.exe");
        std::fs::write(&ffmpeg, b"fake").unwrap();
        service.set("qn", &json!(120)).unwrap();
        service.set("codec", &json!("av1")).unwrap();
        service.set("audio", &json!("hires")).unwrap();
        service.set("limit_rate", &json!("1M")).unwrap();
        service.set("proxy", &json!("system")).unwrap();
        service.set("output_dir", &json!("D:/out")).unwrap();
        service
            .set("ffmpeg_path", &json!(ffmpeg.display().to_string()))
            .unwrap();
        service.set("vault", &json!("keyring")).unwrap();
        service.set("on_conflict", &json!("overwrite")).unwrap();

        let config = service.driver_config();
        assert_eq!(config.data_dir, dir.path());
        assert_eq!(config.task_db_path, dir.path().join("tasks.db"));
        assert_eq!(config.pref.qn, Some(120));
        assert_eq!(config.pref.codec_order, vec![13]);
        assert!(config.pref.prefer_hires);
        assert!(!config.pref.prefer_dolby);
        assert_eq!(config.engine.rate_bps, 1024.0 * 1024.0);
        assert_eq!(config.proxy, ProxyMode::System);
        assert_eq!(config.output_dir, PathBuf::from("D:/out"));
        assert_eq!(config.ffmpeg_path, Some(ffmpeg));
        assert_eq!(config.vault_backend, VaultBackend::Keyring);
        assert_eq!(config.conflict, ConflictResolution::Overwrite);
    }

    #[test]
    fn driver_config_defaults_match_driver() {
        let (dir, service) = service();
        let config = service.driver_config();
        let expected = DriverConfig::with_data_dir(dir.path());
        assert_eq!(config.output_dir, expected.output_dir);
        assert_eq!(config.pref.qn, None);
        assert_eq!(config.pref.codec_order, vec![13, 12, 7]);
        assert_eq!(config.proxy, ProxyMode::None);
        assert_eq!(config.engine.rate_bps, 0.0);
        assert_eq!(config.vault_backend, VaultBackend::File);
    }

    #[test]
    fn warnings_surface_bad_file_values() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            br#"{"qn":0,"unknown_key":true,"codec":"hevc"}"#,
        )
        .unwrap();
        let service = ConfigService::open(dir.path()).unwrap();
        assert_eq!(
            service.warnings().len(),
            2,
            "实际: {:?}",
            service.warnings()
        );
        assert!(service.warnings().iter().any(|w| w.contains("qn")));
        assert!(service.warnings().iter().any(|w| w.contains("unknown_key")));
        // 非法项回退默认，合法项生效。
        let rows = service.rows();
        assert_eq!(
            rows.iter().find(|r| r.key == "qn").unwrap().source,
            "default"
        );
        assert_eq!(
            rows.iter().find(|r| r.key == "codec").unwrap().source,
            "file"
        );
    }

    #[test]
    fn config_path_is_under_data_dir() {
        let (dir, service) = service();
        assert_eq!(service.path(), dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(service.data_dir(), dir.path());
    }

    #[test]
    fn display_value_is_human_readable() {
        assert_eq!(display_value("proxy", &json!("none")), "none（直连）");
        assert_eq!(
            display_value("proxy", &json!("system")),
            "system（跟随系统）"
        );
        assert_eq!(
            display_value("codec", &json!("auto")),
            "auto（AV1 > HEVC > AVC）"
        );
        assert_eq!(
            display_value("vault", &json!("keyring")),
            "keyring（系统密钥库）"
        );
        assert_eq!(
            display_value("on_conflict", &json!("rename")),
            "rename（保留两者，自动加 (n)）"
        );
        assert_eq!(display_value("limit_rate", &json!(2048.0)), "2.0 KiB/s");
        assert_eq!(display_value("limit_rate", &json!(1.5)), "1.5 B/s");
        assert_eq!(display_value("qn", &Value::Null), "自动（最高可用）");
        assert_eq!(
            display_value("ffmpeg_path", &Value::Null),
            "自动探测（bundled → 系统 PATH）"
        );
    }
}
