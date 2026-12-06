//! 凭证加密存储：系统密钥库（默认）+ 本地加密文件（降级）+ 原子写。
//!
//! ## 两种后端（设计草案 D5）
//!
//! 1. [`KeyringVault`]（默认首选）：keyring crate 走系统密钥库
//!    （Windows 凭据管理器/DPAPI、macOS Keychain、Linux Secret Service）。
//!    整包凭证 JSON 作为 secret 存入系统库，由操作系统负责静态加密与访问控制。
//! 2. [`EncryptedFileVault`]（降级）：系统密钥库不可用时（无桌面会话、Linux 无
//!    secret-service、受限沙箱等）退化为本地加密文件：
//!    - `credentials.enc` = 魔数 `BLDD1` + 12 字节随机 nonce + ChaCha20-Poly1305
//!      密文（含 16 字节 tag）；
//!    - `vault.key` = 32 字节 OS 熵（unix 权限 0600；Windows 依赖用户目录 ACL）。
//!
//! ## 降级后端的安全边界（务必知晓）
//!
//! 密钥文件与密文同目录 → 能读该目录的攻击者也能读走密钥，因此它**只防“明文被
//! 顺手读到、随备份/云同步泄露、被无关程序 grep 到”**，不防同机恶意进程或有权限
//! 的用户。这是“无系统密钥库环境下可用性优先”的折中形态；生产环境应由 keyring
//! 后端承担。选择入口 [`CredentialStore::open_default`]：keyring 初始化成功则用
//! keyring，否则自动降级；实际选择可用 [`CredentialStore::backend`] 观测并提示用户。
//!
//! ## 原子写
//!
//! 两种后端都保证凭证本体“旧值或新值”二选一：文件后端走 store::write_atomic
//! （唯一临时名 → sync_all → rename），keyring 的 set_secret 由系统库保证原子替换。
//!
//! ## 损坏处理
//!
//! 魔数不符 → Fatal（不是 bilidd 凭证文件/已损坏）；AEAD tag 校验失败 → Fatal，
//! 提示密钥文件可能损坏或被替换，需要重新登录（绝不“解密失败就当空凭证”静默降级）。

use std::fs;
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, Key, KeyInit, Nonce};
use chacha20poly1305::ChaCha20Poly1305;
use contract::{Error, Result};
use rand::rngs::OsRng;
use rand::RngCore;

use crate::credentials::CredentialBundle;

/// keyring 服务名（系统密钥库里的命名空间）。
pub const KEYRING_SERVICE: &str = "bilidd";
/// keyring 账户名（同一服务下区分用途）。
pub const KEYRING_ACCOUNT: &str = "bilibili-credentials";
/// 加密文件后端的密文文件名。
pub const VAULT_FILE: &str = "credentials.enc";
/// 加密文件后端的密钥文件名。
pub const KEY_FILE: &str = "vault.key";
/// 密文魔数（快速识别格式，防止把别的文件当凭证解密）。
pub const VAULT_MAGIC: &[u8; 5] = b"BLDD1";
/// ChaCha20-Poly1305 nonce 长度（字节）。
pub const NONCE_LEN: usize = 12;
/// 本地密钥长度（字节）。
pub const KEY_LEN: usize = 32;

/// 后端类型（供 CLI 展示/测试选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// 系统密钥库。
    Keyring,
    /// 本地加密文件（降级）。
    EncryptedFile,
}

/// 纯函数：选择后端。`force_file` 为显式降级开关（测试/无桌面环境）。
pub fn select_backend(keyring_available: bool, force_file: bool) -> BackendKind {
    if force_file || !keyring_available {
        BackendKind::EncryptedFile
    } else {
        BackendKind::Keyring
    }
}

/// 凭证保管后端（字节级接口；加密由具体后端负责）。
///
/// 实现约定：save 必须原子替换；load 在“无凭证”时返回 Ok(None)，损坏时返回 Err。
pub trait Vault: Send + Sync {
    /// 后端类型。
    fn kind(&self) -> BackendKind;
    /// 读取明文载荷（无凭证 → Ok(None)）。
    fn load(&self) -> Result<Option<Vec<u8>>>;
    /// 加密并原子保存明文载荷。
    fn save(&self, plaintext: &[u8]) -> Result<()>;
    /// 删除凭证（不存在视为成功）。
    fn delete(&self) -> Result<()>;
}

/// 系统密钥库后端（keyring crate v4 的 v1 兼容 API）。
#[derive(Debug, Clone)]
pub struct KeyringVault {
    service: String,
    account: String,
}

impl KeyringVault {
    /// 指定服务名/账户名（测试或定制用）。
    pub fn new(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            account: account.into(),
        }
    }

    /// bilidd 默认条目（服务 `bilidd` / 账户 `bilibili-credentials`）。
    pub fn system() -> Self {
        Self::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
    }

    /// 打开系统条目；系统密钥库不可用 → Fatal（调用方应改用降级后端）。
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &self.account).map_err(|e| {
            Error::fatal(
                0,
                format!("系统密钥库不可用（{e}），请改用本地加密文件后端"),
            )
        })
    }
}

impl Vault for KeyringVault {
    fn kind(&self) -> BackendKind {
        BackendKind::Keyring
    }

    fn load(&self) -> Result<Option<Vec<u8>>> {
        match self.entry()?.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::fatal(0, format!("读取系统密钥库失败: {e}"))),
        }
    }

    fn save(&self, plaintext: &[u8]) -> Result<()> {
        self.entry()?
            .set_secret(plaintext)
            .map_err(|e| Error::fatal(0, format!("写入系统密钥库失败: {e}")))
    }

    fn delete(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::fatal(0, format!("删除系统密钥库条目失败: {e}"))),
        }
    }
}

/// 本地加密文件后端（降级；ChaCha20-Poly1305）。
#[derive(Debug, Clone)]
pub struct EncryptedFileVault {
    dir: PathBuf,
}

impl EncryptedFileVault {
    /// 以 dir 为凭证目录（不存在时 save 自动创建）。
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// 凭证目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 密文文件路径。
    pub fn vault_path(&self) -> PathBuf {
        self.dir.join(VAULT_FILE)
    }

    /// 密钥文件路径。
    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    /// 读取已有密钥（不存在 → Ok(None)；长度不对 → Fatal）。
    fn read_key(&self) -> Result<Option<[u8; KEY_LEN]>> {
        match fs::read(self.key_path()) {
            Ok(bytes) => {
                if bytes.len() != KEY_LEN {
                    return Err(Error::fatal(
                        0,
                        format!(
                            "本地密钥文件损坏（期望 {} 字节，实际 {}）",
                            KEY_LEN,
                            bytes.len()
                        ),
                    ));
                }
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                Ok(Some(key))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e, "读取本地密钥文件失败")),
        }
    }

    /// 读取密钥；不存在则生成（32 字节 OS 熵）并原子落盘。
    fn load_or_create_key(&self) -> Result<[u8; KEY_LEN]> {
        if let Some(key) = self.read_key()? {
            return Ok(key);
        }
        let mut key = [0u8; KEY_LEN];
        let mut rng = OsRng;
        rng.fill_bytes(&mut key);
        store::write_atomic(&self.key_path(), &key)?;
        restrict_permissions(&self.key_path())?;
        Ok(key)
    }
}

impl Vault for EncryptedFileVault {
    fn kind(&self) -> BackendKind {
        BackendKind::EncryptedFile
    }

    fn load(&self) -> Result<Option<Vec<u8>>> {
        let sealed = match fs::read(self.vault_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(e, "读取凭证文件失败")),
        };
        // 已有密文却缺密钥：说明密钥文件被删/被换，明确报错而不是重新生成密钥后
        // 报“解密失败”（后者会误导排查方向）。
        let key = self.read_key()?.ok_or_else(|| {
            Error::fatal(0, "凭证文件存在但本地密钥文件缺失，无法解密；请重新登录")
        })?;
        Ok(Some(decrypt_bytes(&key, &sealed)?))
    }

    fn save(&self, plaintext: &[u8]) -> Result<()> {
        let key = self.load_or_create_key()?;
        let sealed = encrypt_bytes(&key, plaintext)?;
        store::write_atomic(&self.vault_path(), &sealed)?;
        restrict_permissions(&self.vault_path())?;
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        for path in [self.vault_path(), self.key_path()] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(e, "删除凭证文件失败")),
            }
        }
        Ok(())
    }
}

/// IO 错误 → Fatal（凭证文件问题重试无意义）。
fn io_err(e: std::io::Error, context: &str) -> Error {
    Error::fatal(0, format!("{context}: {e}"))
}

/// unix 下把凭证文件权限收紧到 0600（Windows 依赖用户目录 ACL；无额外操作）。
fn restrict_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, permissions).map_err(|e| io_err(e, "设置凭证文件权限失败"))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// 构造 ChaCha20-Poly1305 实例。
fn cipher(key: &[u8; KEY_LEN]) -> ChaCha20Poly1305 {
    let key = Key::<ChaCha20Poly1305>::from(*key);
    ChaCha20Poly1305::new(&key)
}

/// 加密：魔数 + 随机 nonce + AEAD 密文（nonce 每次新生成，绝不复用）。
fn encrypt_bytes(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    let mut rng = OsRng;
    rng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::<ChaCha20Poly1305>::from(nonce_bytes);
    let ciphertext = cipher(key)
        .encrypt(&nonce, plaintext)
        .map_err(|_| Error::fatal(0, "凭证加密失败"))?;
    let mut sealed = Vec::with_capacity(VAULT_MAGIC.len() + NONCE_LEN + ciphertext.len());
    sealed.extend_from_slice(VAULT_MAGIC);
    sealed.extend_from_slice(&nonce_bytes);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
}

/// 解密：校验魔数/长度后做 AEAD 认证解密（tag 不符 → Fatal）。
fn decrypt_bytes(key: &[u8; KEY_LEN], sealed: &[u8]) -> Result<Vec<u8>> {
    let header = VAULT_MAGIC.len() + NONCE_LEN;
    if sealed.len() < header {
        return Err(Error::fatal(0, "凭证文件过短/损坏"));
    }
    if &sealed[..VAULT_MAGIC.len()] != VAULT_MAGIC {
        return Err(Error::fatal(
            0,
            "凭证文件魔数不符（不是 bilidd 凭证文件或已损坏）",
        ));
    }
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&sealed[VAULT_MAGIC.len()..header]);
    let nonce = Nonce::<ChaCha20Poly1305>::from(nonce_bytes);
    cipher(key).decrypt(&nonce, &sealed[header..]).map_err(|_| {
        Error::fatal(
            0,
            "凭证解密失败（本地密钥不匹配或密文损坏）；请删除凭证后重新登录",
        )
    })
}

/// 默认数据目录：Windows `%APPDATA%\bilidd`；XDG `$XDG_DATA_HOME/bilidd`；
/// 旧式 `$HOME/.local/share/bilidd`；都没有则当前目录 `.bilidd`（沙箱兜底）。
pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("APPDATA") {
        return PathBuf::from(dir).join("bilidd");
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("bilidd");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("bilidd");
    }
    PathBuf::from(".bilidd")
}

/// 凭证存储门面：负责序列化 + 选择后端 + 原子落盘。
pub struct CredentialStore {
    vault: Box<dyn Vault>,
}

impl CredentialStore {
    /// 指定后端（测试注入/显式选择）。
    pub fn new(vault: Box<dyn Vault>) -> Self {
        Self { vault }
    }

    /// 系统密钥库后端。
    pub fn keyring() -> Self {
        Self::new(Box::new(KeyringVault::system()))
    }

    /// 本地加密文件后端（显式降级）。
    pub fn file(dir: impl Into<PathBuf>) -> Self {
        Self::new(Box::new(EncryptedFileVault::new(dir)))
    }

    /// 自动选择：系统密钥库初始化成功 → keyring，否则降级本地加密文件
    /// （目录见 [`default_data_dir`]）。
    pub fn open_default() -> Result<Self> {
        let keyring_available = keyring::Entry::store_status().is_ok();
        match select_backend(keyring_available, false) {
            BackendKind::Keyring => Ok(Self::keyring()),
            BackendKind::EncryptedFile => Ok(Self::file(default_data_dir())),
        }
    }

    /// 实际后端类型（CLI 用于提示用户“当前凭证存于…/降级为…”）。
    pub fn backend(&self) -> BackendKind {
        self.vault.kind()
    }

    /// 保存凭证包（序列化 → 加密 → 原子写）。
    pub fn save(&self, bundle: &CredentialBundle) -> Result<()> {
        self.vault.save(&bundle.to_json_bytes()?)
    }

    /// 读取凭证包（无 → Ok(None)；损坏 → Err）。
    pub fn load(&self) -> Result<Option<CredentialBundle>> {
        match self.vault.load()? {
            None => Ok(None),
            Some(bytes) => Ok(Some(CredentialBundle::from_json_bytes(&bytes)?)),
        }
    }

    /// 删除凭证。
    pub fn delete(&self) -> Result<()> {
        self.vault.delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookie::CookieSet;
    use tempfile::TempDir;

    fn temp_store() -> (TempDir, CredentialStore, EncryptedFileVault) {
        let dir = TempDir::new().unwrap();
        let vault = EncryptedFileVault::new(dir.path());
        let store = CredentialStore::new(Box::new(vault.clone()));
        (dir, store, vault)
    }

    fn sample_bundle() -> CredentialBundle {
        let mut set = CookieSet::new();
        set.insert("SESSDATA", "abc%2Cdef");
        set.insert("bili_jct", "0123456789abcdef0123456789abcdef");
        CredentialBundle::new(
            set.to_net_entries(),
            Some("0123456789abcdef0123456789abcdef".to_owned()),
            1_796_480_981,
            Some("端粒酶劫".to_owned()),
            Some(123_456_789),
        )
        .unwrap()
    }

    #[test]
    fn select_backend_prefers_keyring_unless_forced_or_unavailable() {
        assert_eq!(select_backend(true, false), BackendKind::Keyring);
        assert_eq!(select_backend(false, false), BackendKind::EncryptedFile);
        assert_eq!(select_backend(true, true), BackendKind::EncryptedFile);
    }

    #[test]
    fn encrypted_file_roundtrip() {
        let (_dir, store, vault) = temp_store();
        let bundle = sample_bundle();
        store.save(&bundle).unwrap();
        let loaded = store.load().unwrap().unwrap();
        assert_eq!(loaded, bundle);
        assert_eq!(vault.kind(), BackendKind::EncryptedFile);
        assert!(vault.vault_path().exists());
        assert!(vault.key_path().exists());
    }

    #[test]
    fn load_missing_returns_none() {
        let (_dir, store, _vault) = temp_store();
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn vault_file_is_encrypted_not_plaintext() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        let sealed = fs::read(vault.vault_path()).unwrap();
        assert!(sealed.starts_with(VAULT_MAGIC));
        assert!(
            !sealed
                .windows(b"SESSDATA".len())
                .any(|window| window == b"SESSDATA"),
            "密文里不应出现明文 cookie 名"
        );
        assert_eq!(fs::read(vault.key_path()).unwrap().len(), KEY_LEN);
    }

    #[test]
    fn save_rotates_nonce() {
        let (_dir, store, vault) = temp_store();
        let bundle = sample_bundle();
        store.save(&bundle).unwrap();
        let first = fs::read(vault.vault_path()).unwrap();
        store.save(&bundle).unwrap();
        let second = fs::read(vault.vault_path()).unwrap();
        assert_ne!(first, second, "每次保存必须新 nonce");
        assert_eq!(store.load().unwrap().unwrap(), bundle);
    }

    #[test]
    fn save_is_atomic_without_temp_leftovers() {
        let (dir, store, _vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .map(|ext| ext == "tmp")
                    .unwrap_or(false)
            })
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn tampered_ciphertext_is_detected() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        let mut sealed = fs::read(vault.vault_path()).unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        fs::write(vault.vault_path(), &sealed).unwrap();
        let err = store.load().unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("解密失败"));
    }

    #[test]
    fn wrong_magic_is_detected() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        fs::write(vault.vault_path(), b"NOT-BILIDD-FILE-CONTENT").unwrap();
        let err = store.load().unwrap_err();
        assert!(err.message.contains("魔数"));
    }

    #[test]
    fn corrupted_key_length_is_detected() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        fs::write(vault.key_path(), b"short").unwrap();
        let err = store.load().unwrap_err();
        assert!(err.message.contains("密钥文件损坏"));
    }

    #[test]
    fn missing_key_with_existing_vault_is_explicit_error() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        fs::remove_file(vault.key_path()).unwrap();
        let err = store.load().unwrap_err();
        assert!(err.message.contains("密钥文件缺失"));
    }

    #[test]
    fn delete_removes_files_and_load_returns_none() {
        let (_dir, store, vault) = temp_store();
        store.save(&sample_bundle()).unwrap();
        store.delete().unwrap();
        assert!(!vault.vault_path().exists());
        assert!(!vault.key_path().exists());
        assert!(store.load().unwrap().is_none());
        store.delete().unwrap();
    }

    #[test]
    fn default_data_dir_is_non_empty() {
        let dir = default_data_dir();
        assert!(dir.ends_with("bilidd"), "实际目录: {dir:?}");
    }
}
