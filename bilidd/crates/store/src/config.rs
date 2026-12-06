//! config —— config.json 原子写 + 进程级共享句柄。
//!
//! 设计意图（借 stanzhai config/lib.rs 的设计，自研实现）：
//! - **原子写**：临时文件（唯一名）→ write_all → sync_all → rename 替换。
//!   崩溃只可能留下临时文件残片，config.json 本体永远是完整旧值或完整新值；
//!   rename 失败清理临时文件。Windows 的 std::fs::rename 带 REPLACE_EXISTING
//!   语义，可直接覆盖已存在目标。
//! - **进程级共享句柄**：同一路径的所有 ConfigStore 克隆共享同一份内存状态
//!   （注册表 path → Weak<Inner>）。根治"长生命周期快照整文件写回、覆盖会话
//!   期间其他改动"的丢设置 bug：save 永远序列化当前最新值。
//! - 读容错：文件缺失/损坏 → 空对象起步（损坏文件尽力备份为 .corrupt，
//!   保留用户数据证据），下次 save 自愈。
//! - 只存非敏感配置（D5）：凭证走系统密钥库（session crate 职责），这里
//!   不碰 SESSDATA。

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use contract::{Error, Result};
use serde_json::{Map, Value};

/// 进程级共享注册表：绝对路径 → 弱引用（句柄全 drop 后条目自动失效）。
static REGISTRY: LazyLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 临时文件唯一名计数器（同进程并发 save 不互踩）。
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct Inner {
    file: PathBuf,
    values: Mutex<Map<String, Value>>,
}

/// 配置存储句柄（Clone 共享同一状态；同路径跨 open 也共享）。
#[derive(Clone)]
pub struct ConfigStore {
    inner: Arc<Inner>,
}

impl ConfigStore {
    /// 打开（或创建）path 处的配置。同一路径进程内共享状态；
    /// 文件缺失/损坏按空对象起步（损坏文件尽力备份）。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let file = absolute(path.as_ref())?;
        let mut registry = REGISTRY.lock().unwrap();
        if let Some(inner) = registry.get(&file).and_then(Weak::upgrade) {
            return Ok(Self { inner });
        }
        let values = load_tolerant(&file);
        let inner = Arc::new(Inner {
            file: file.clone(),
            values: Mutex::new(values),
        });
        registry.insert(file, Arc::downgrade(&inner));
        Ok(Self { inner })
    }

    /// 配置文件路径。
    pub fn path(&self) -> &Path {
        &self.inner.file
    }

    /// 读一个顶层键（共享句柄：永远读到最新值）。
    pub fn get(&self, key: &str) -> Option<Value> {
        self.inner.values.lock().unwrap().get(key).cloned()
    }

    /// 写一个顶层键（不落盘；save 时原子写）。
    pub fn set(&self, key: &str, value: Value) {
        self.inner
            .values
            .lock()
            .unwrap()
            .insert(key.to_owned(), value);
    }

    /// 删除一个顶层键，返回旧值。
    pub fn remove(&self, key: &str) -> Option<Value> {
        self.inner.values.lock().unwrap().remove(key)
    }

    /// 当前全部配置的克隆（界面展示用）。
    pub fn snapshot(&self) -> Map<String, Value> {
        self.inner.values.lock().unwrap().clone()
    }

    /// 原子保存：锁内序列化**当前最新值**（不存在陈旧快照），锁外原子写。
    pub fn save(&self) -> Result<()> {
        let bytes = serialize(&self.inner.values.lock().unwrap());
        write_atomic(&self.inner.file, &bytes)
    }
}

/// 序列化为确定性字节：键排序（serde_json Map 默认 BTreeMap）+ 缩进美化
/// + 末尾换行。同一状态永远同一字节串（diff 友好、测试可钉）。
fn serialize(values: &Map<String, Value>) -> Vec<u8> {
    let mut bytes =
        serde_json::to_vec_pretty(&Value::Object(values.clone())).expect("JSON 值序列化不可能失败");
    bytes.push(b'\n');
    bytes
}

/// 读容错：缺失 → 空；损坏 → 备份原文件（尽力）后空。
fn load_tolerant(file: &Path) -> Map<String, Value> {
    let Ok(bytes) = fs::read(file) else {
        return Map::new();
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => map,
        _ => {
            // 损坏证据保留：备份失败不致命（下次 save 会覆盖原文件）。
            let _ = fs::rename(file, file.with_extension("json.corrupt"));
            Map::new()
        }
    }
}

/// 原子写（独立可测的 IO 边缘函数）：唯一临时名 → sync_all → rename。
pub fn write_atomic(file: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| io_err(e, "创建配置目录失败"))?;
        }
    }
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.json".into());
    let tmp = file.with_file_name(format!(
        "{name}.{}-{}.tmp",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        // 数据先落盘再改名：崩溃窗口里临时文件也是完整的。
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(e, "写入配置临时文件失败"));
    }
    match fs::rename(&tmp, file) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(io_err(e, "替换配置文件失败"))
        }
    }
}

/// 绝对化路径（注册表键一致性：相对/绝对拼写归一）。
fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|e| io_err(e, "配置路径绝对化失败"))
}

fn io_err(e: std::io::Error, context: &str) -> Error {
    Error::fatal(0, format!("{context}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    /// 原子写：字节精确、无临时残留、可覆盖已存在文件（Windows rename 语义）。
    #[test]
    fn atomic_write_exact_and_replaces() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        write_atomic(&file, b"{\"a\":1}\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"{\"a\":1}\n");
        write_atomic(&file, b"{\"a\":2,\"b\":3}\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"{\"a\":2,\"b\":3}\n");
        // 无 .tmp 残留。
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|x| x == "tmp").unwrap_or(false))
            .collect();
        assert!(leftovers.is_empty());
    }

    /// 原子写自动建父目录。
    #[test]
    fn atomic_write_creates_parents() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("nested").join("deep").join("config.json");
        write_atomic(&file, b"{}").unwrap();
        assert!(file.exists());
    }

    /// 共享句柄：同路径两次 open 状态互通；save 写最新值（丢设置 bug 回归）。
    #[test]
    fn same_path_shares_state() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        let a = ConfigStore::open(&file).unwrap();
        let b = ConfigStore::open(&file).unwrap();
        a.set("download_path", json!("D:/downloads"));
        assert_eq!(b.get("download_path"), Some(json!("D:/downloads")));
        b.set("concurrency", json!(4));
        a.save().unwrap();
        // 落盘的是两个句柄改动合并后的最新值。
        let on_disk: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(on_disk["download_path"], json!("D:/downloads"));
        assert_eq!(on_disk["concurrency"], json!(4));
        // 重开仍共享（注册表命中）。
        let c = ConfigStore::open(&file).unwrap();
        assert_eq!(c.get("concurrency"), Some(json!(4)));
    }

    /// 不同路径相互隔离。
    #[test]
    fn different_paths_isolated() {
        let dir = TempDir::new().unwrap();
        let a = ConfigStore::open(dir.path().join("a.json")).unwrap();
        let b = ConfigStore::open(dir.path().join("b.json")).unwrap();
        a.set("k", json!(1));
        assert_eq!(b.get("k"), None);
    }

    /// 读容错：损坏文件 → 空起步 + 备份证据；save 自愈。
    #[test]
    fn corrupt_file_backed_up_and_self_heals() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        fs::write(&file, b"{corrupt bytes").unwrap();
        let store = ConfigStore::open(&file).unwrap();
        assert!(store.snapshot().is_empty());
        assert!(
            dir.path().join("config.json.corrupt").exists(),
            "损坏证据应备份"
        );
        store.set("k", json!("v"));
        store.save().unwrap();
        let back = ConfigStore::open(&file).unwrap();
        assert_eq!(back.get("k"), Some(json!("v")));
    }

    /// 序列化确定性：键排序，同状态同字节。
    #[test]
    fn serialization_is_deterministic_sorted() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        let store = ConfigStore::open(&file).unwrap();
        store.set("z", json!(1));
        store.set("a", json!(2));
        store.save().unwrap();
        let bytes = fs::read(&file).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            text.find("\"a\"").unwrap() < text.find("\"z\"").unwrap(),
            "键必须排序"
        );
        assert!(text.ends_with('\n'));
        // 再存一次字节不变。
        store.save().unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }

    /// 并发 save：共享句柄多线程写，文件永远完整可解析（无半截 JSON）。
    #[test]
    fn concurrent_saves_never_tear() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        let store = ConfigStore::open(&file).unwrap();
        let mut threads = Vec::new();
        for t in 0..4 {
            let store = store.clone();
            threads.push(std::thread::spawn(move || {
                for i in 0..25 {
                    store.set("writer", json!(format!("{t}-{i}")));
                    store.save().unwrap();
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let bytes = fs::read(&file).unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).expect("并发写后文件必须完整");
        assert!(parsed["writer"].as_str().is_some());
        // 无临时残留。
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|x| x == "tmp").unwrap_or(false))
            .collect();
        assert!(leftovers.is_empty());
    }

    /// 句柄全 drop 后注册表条目失效：重开读盘上值（不残留旧内存态）。
    #[test]
    fn registry_entry_expires_after_drop() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        {
            let store = ConfigStore::open(&file).unwrap();
            store.set("k", json!("disk"));
            store.save().unwrap();
        }
        // 模拟另一段代码改盘上文件（句柄已全 drop）。
        fs::write(&file, b"{\"k\":\"changed\"}").unwrap();
        let store = ConfigStore::open(&file).unwrap();
        assert_eq!(store.get("k"), Some(json!("changed")));
    }
}
