//! SSH / SFTP 远程连接：连接配置、本机密钥库和后台文件通道。
//!
//! UI 只与本模块的 [`RemoteSession`] 和 [`RemoteEvent`] 通信；所有 SSH 握手、
//! 认证和 SFTP 请求都在独立 Tokio 线程中完成，避免阻塞 GPUI。

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_channel::{Receiver, Sender};
use russh::{
    client::{self, Handle},
    keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, ssh_key::Algorithm},
};
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use serde::{Deserialize, Serialize};

use crate::{
    monitor::{self, MonitorError, RawMetrics},
    remote_policy::{KEEPALIVE_INACTIVITY, KEEPALIVE_INTERVAL, KEEPALIVE_MAX_MISSES, RemotePolicy},
};

/// 远程文本文件的大小上限，与本地编辑器一致。
pub const MAX_REMOTE_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// SSH 连接和认证的超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// 单个 SFTP 操作的超时。
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);

/// 已保存的 SSH 服务器连接。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConnection {
    /// 本地稳定 id。
    pub id: String,
    /// 列表显示名称。
    pub name: String,
    /// 服务器地址。
    pub host: String,
    /// SSH 端口。
    pub port: u16,
    /// 登录用户。
    pub username: String,
    /// 认证方式。
    pub auth: RemoteAuth,
    /// 初始远端目录；空或 "." 表示用户 Home。
    #[serde(default = "default_remote_dir")]
    pub remote_dir: String,
}

fn default_remote_dir() -> String {
    ".".to_string()
}

/// 连接使用的认证方式。密码和私钥口令不写进设置文件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteAuth {
    /// 连接时输入密码。
    Password,
    /// 使用密钥库中的私钥。
    Key { key_id: String },
}

impl RemoteAuth {
    /// 引用的密钥 id。
    pub fn key_id(&self) -> Option<&str> {
        match self {
            Self::Key { key_id } => Some(key_id),
            Self::Password => None,
        }
    }
}

impl RemoteConnection {
    /// 生成新的连接 id。
    pub fn new_id() -> String {
        next_id("connection")
    }

    /// 校验并去掉字段两端的空白。
    pub fn normalize(&mut self) {
        self.id = self.id.trim().to_string();
        self.name = self.name.trim().to_string();
        self.host = self.host.trim().to_string();
        self.username = self.username.trim().to_string();
        self.remote_dir = self.remote_dir.trim().to_string();
        if self.port == 0 {
            self.port = 22;
        }
        if self.remote_dir.is_empty() {
            self.remote_dir = default_remote_dir();
        }
        if self.name.is_empty() {
            self.name = if self.username.is_empty() {
                self.host.clone()
            } else {
                format!("{}@{}", self.username, self.host)
            };
        }
    }

    /// 提交前校验；错误直接显示在表单里。
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("连接名称不能为空".to_string());
        }
        if self.host.trim().is_empty() {
            return Err("服务器地址不能为空".to_string());
        }
        if self.username.trim().is_empty() {
            return Err("用户名不能为空".to_string());
        }
        if self.port == 0 {
            return Err("端口必须在 1–65535 之间".to_string());
        }
        if self.auth.key_id().is_some_and(|id| id.trim().is_empty()) {
            return Err("未选择私钥".to_string());
        }
        Ok(())
    }

    /// 终端标题使用的简短名称。
    pub fn label(&self) -> String {
        format!("{}@{}", self.username, self.host)
    }
}

/// 保存在本机密钥库中的 SSH 私钥元数据；私钥正文不写入设置文件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteKey {
    /// 本地稳定 id。
    pub id: String,
    /// 列表显示名称。
    pub name: String,
    /// 私钥文件路径。
    pub path: String,
    /// 算法名称，例如 ssh-ed25519。
    #[serde(default)]
    pub algorithm: String,
    /// SHA256 指纹；加密私钥的指纹来自明文信封，解密后才完成一致性验证。
    #[serde(default)]
    pub fingerprint: String,
    /// 私钥是否需要口令。
    #[serde(default)]
    pub encrypted: bool,
    /// 加密算法，例如 aes256-ctr。
    #[serde(default)]
    pub cipher: Option<String>,
    /// bcrypt KDF 轮数。
    #[serde(default)]
    pub kdf_rounds: Option<u32>,
    /// 是否由 PolarisCode 写入自己的密钥库；旧设置中的记录默认 false。
    #[serde(default)]
    pub managed: bool,
    /// 创建时间，Unix 秒。
    #[serde(default)]
    pub created_at: u64,
}

impl RemoteKey {
    /// 新的密钥记录 id；文件名也只使用这个 id。
    pub fn new_id() -> String {
        next_id("key")
    }

    /// 私钥文件路径。
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }

    /// 校验用户输入的密钥名称。
    pub fn validate_name(name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("密钥名称不能为空".to_string());
        }
        if name.chars().count() > 64 {
            return Err("密钥名称不能超过 64 个字符".to_string());
        }
        if name.chars().any(char::is_control) {
            return Err("密钥名称不能包含控制字符".to_string());
        }
        Ok(name.to_string())
    }

    /// 检查是否已有相同算法与指纹的密钥。
    pub fn find_duplicate<'a>(keys: &'a [Self], candidate: &Self) -> Option<&'a Self> {
        if candidate.fingerprint.is_empty() {
            return None;
        }
        keys.iter().find(|key| {
            key.algorithm == candidate.algorithm
                && !key.fingerprint.is_empty()
                && key.fingerprint == candidate.fingerprint
        })
    }

    /// 解析用户粘贴的 SSH 私钥（OpenSSH、PKCS#1/PKCS#8 或 PuTTY PPK），
    /// 规范化后写入应用密钥库。
    ///
    /// `directory` 由调用方提供，生产环境使用 [`crate::settings::ensure_keys_dir`]，
    /// 测试可传入临时目录。文件名只使用内部 id，绝不使用用户输入。
    pub fn store_from_text(directory: &Path, name: &str, text: &str) -> Result<Self, String> {
        let name = Self::validate_name(name)?;
        let (normalized, inspection) = prepare_private_key(text)?;

        create_private_directory(directory)?;
        let (id, path) = write_new_private_key(directory, normalized.as_bytes())?;
        if let Err(message) = verify_stored_key(&path) {
            let _ = std::fs::remove_file(&path);
            return Err(message);
        }

        Ok(Self {
            id,
            name,
            path: path.to_string_lossy().to_string(),
            algorithm: inspection.algorithm,
            fingerprint: inspection.fingerprint,
            encrypted: inspection.encrypted,
            cipher: inspection.cipher,
            kdf_rounds: inspection.kdf_rounds,
            managed: true,
            created_at: now_seconds(),
        })
    }
}

/// 连接前读取密钥文件得到的实际属性，不包含私钥正文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInspection {
    pub encrypted: bool,
    pub algorithm: String,
    pub fingerprint: String,
    pub cipher: Option<String>,
    pub kdf_rounds: Option<u32>,
}

impl KeyInspection {
    fn encrypted_unknown() -> Self {
        Self {
            encrypted: true,
            algorithm: String::new(),
            fingerprint: String::new(),
            cipher: None,
            kdf_rounds: None,
        }
    }
}

impl RemoteKey {
    /// 读取磁盘上的密钥并判断它实际是否需要口令。
    ///
    /// 旧版设置的 `encrypted` 元数据可能不可靠；连接前必须以此结果为准。
    pub fn inspect_file(path: &Path) -> Result<KeyInspection, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("无法读取私钥 {}：{error}", path.display()))?;
        inspect_key_text(&text)
    }
}

fn prepare_private_key(text: &str) -> Result<(String, KeyInspection), String> {
    let normalized = normalize_private_key_text(text)?;
    let inspection = inspect_key_text(&normalized)?;
    Ok((normalized, inspection))
}

fn inspect_key_text(text: &str) -> Result<KeyInspection, String> {
    let normalized = normalize_private_key_text(text)?;
    if let Ok(key) = PrivateKey::from_openssh(normalized.as_bytes()) {
        reject_unsupported_algorithm(&key)?;
        return Ok(inspection_from_key(&key));
    }
    match russh::keys::decode_secret_key(&normalized, None) {
        Ok(key) => {
            reject_unsupported_algorithm(&key)?;
            Ok(inspection_from_key(&key))
        }
        Err(russh::keys::Error::KeyIsEncrypted) => Ok(KeyInspection::encrypted_unknown()),
        Err(error) => {
            if key_text_is_encrypted(&normalized) {
                Ok(KeyInspection::encrypted_unknown())
            } else {
                Err(map_key_load_error(error).message())
            }
        }
    }
}

fn inspection_from_key(key: &PrivateKey) -> KeyInspection {
    let encrypted = key.is_encrypted();
    KeyInspection {
        encrypted,
        algorithm: key.algorithm().as_str().to_string(),
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        cipher: encrypted.then(|| key.cipher().to_string()),
        kdf_rounds: match key.kdf() {
            russh::keys::ssh_key::Kdf::Bcrypt { rounds, .. } => Some(*rounds),
            _ => None,
        },
    }
}

fn reject_unsupported_algorithm(key: &PrivateKey) -> Result<(), String> {
    match key.algorithm() {
        Algorithm::Dsa => Err("暂不支持 DSA 私钥".to_string()),
        Algorithm::SkEcdsaSha2NistP256 | Algorithm::SkEd25519 => {
            Err("暂不支持 FIDO / 安全密钥私钥".to_string())
        }
        Algorithm::Other(name) => Err(format!("不支持的密钥算法：{}", name.as_str())),
        _ => Ok(()),
    }
}

/// 找到第一个支持的私钥头，保留原文格式（OpenSSH/PEM/PKCS#8/PPK）并规范化换行。
fn normalize_private_key_text(text: &str) -> Result<String, String> {
    const MARKERS: [&str; 6] = [
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN ENCRYPTED PRIVATE KEY-----",
        "PuTTY-User-Key-File-",
    ];
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.len() > 32 * 1024 {
        return Err("私钥内容不能超过 32 KiB".to_string());
    }
    let Some(start) = MARKERS.iter().filter_map(|marker| text.find(marker)).min() else {
        return Err(classify_unsupported_key(text));
    };
    let normalized = text[start..]
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
        + "\n";
    if normalized.len() > 32 * 1024 {
        return Err("私钥内容不能超过 32 KiB".to_string());
    }
    Ok(normalized)
}

/// 区分证书、公钥和不支持的私钥格式。
fn classify_unsupported_key(text: &str) -> String {
    if text.contains("-----BEGIN DSA PRIVATE KEY-----") {
        "暂不支持 DSA 私钥".to_string()
    } else if text.contains("---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----") {
        "不支持 SSH2 私钥格式；需转换为 OpenSSH、PEM/PKCS#8 或 PuTTY PPK".to_string()
    } else if text.contains("-----BEGIN OPENSSH CERTIFICATE-----")
        || text.contains("-----BEGIN CERTIFICATE-----")
    {
        "这是 SSH 证书，不是私钥".to_string()
    } else if text.contains("-----BEGIN PUBLIC KEY-----")
        || text.trim_start().starts_with("ssh-")
        || text.trim_start().starts_with("ecdsa-")
    {
        "这是公钥，不是私钥".to_string()
    } else {
        "未找到支持的 SSH 私钥格式（OpenSSH、PKCS#1/PKCS#8 或 PuTTY PPK）".to_string()
    }
}

fn key_text_is_encrypted(text: &str) -> bool {
    if text.trim_start().starts_with("PuTTY-User-Key-File-") {
        let encryption = text
            .lines()
            .find_map(|line| line.strip_prefix("Encryption:"))
            .map(str::trim)
            .unwrap_or("none");
        return !encryption.eq_ignore_ascii_case("none");
    }
    if let Ok(key) = PrivateKey::from_openssh(text.as_bytes()) {
        return key.is_encrypted();
    }
    text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || text.contains("Proc-Type: 4,ENCRYPTED")
        || text.contains("DEK-Info:")
}

fn create_private_directory(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("无法创建密钥库 {}：{error}", directory.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("无法限制密钥库权限 {}：{error}", directory.display()))?;
    }
    Ok(())
}

/// 用 create_new 写入新文件，防止覆盖和符号链接；Unix 从创建起限制为 0600。
fn write_new_private_key(directory: &Path, bytes: &[u8]) -> Result<(String, PathBuf), String> {
    use std::io::Write as _;

    for _ in 0..3 {
        let id = RemoteKey::new_id();
        let path = directory.join(format!("{id}.key"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("无法创建私钥文件 {}：{error}", path.display()));
            }
        };
        if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("无法写入私钥文件 {}：{error}", path.display()));
        }
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(error) =
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            {
                let _ = std::fs::remove_file(&path);
                return Err(format!("无法限制私钥文件权限 {}：{error}", path.display()));
            }
        }
        return Ok((id, path));
    }
    Err("无法分配不重复的密钥文件名".to_string())
}

fn verify_stored_key(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("无法回读密钥文件 {}：{error}", path.display()))?;
    inspect_key_text(&text).map(|_| ())
}

/// 一次连接/操作需要的凭据；只在内存中停留。
#[derive(Clone, Default)]
pub struct RemoteCredentials {
    /// 密码或私钥口令。
    pub secret: Option<String>,
}

impl std::fmt::Debug for RemoteCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RemoteCredentials")
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// 从磁盘加载连接用私钥；先无口令解析，只有加密私钥才使用内存中的口令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyLoadError {
    NeedPassphrase,
    BadPassphrase,
    UnsupportedFormat,
    Invalid,
}

impl KeyLoadError {
    fn message(self) -> String {
        match self {
            Self::NeedPassphrase => "私钥需要口令".to_string(),
            Self::BadPassphrase => "私钥口令错误".to_string(),
            Self::UnsupportedFormat => {
                "私钥格式无法识别；支持 OpenSSH、PKCS#1/PKCS#8 与 PuTTY PPK".to_string()
            }
            Self::Invalid => "私钥无效或不受支持".to_string(),
        }
    }
}

fn decode_key_for_connect(text: &str, secret: Option<&str>) -> Result<PrivateKey, KeyLoadError> {
    let secret = secret.filter(|value| !value.is_empty());
    if let Some(secret) = secret {
        return match russh::keys::decode_secret_key(text, Some(secret)) {
            Ok(key) => Ok(key),
            Err(russh::keys::Error::KeyIsEncrypted) => Err(KeyLoadError::NeedPassphrase),
            Err(error) => {
                if key_text_is_encrypted(text)
                    || matches!(
                        &error,
                        russh::keys::Error::SshKey(russh::keys::ssh_key::Error::Crypto)
                    )
                {
                    Err(KeyLoadError::BadPassphrase)
                } else {
                    Err(map_key_load_error(error))
                }
            }
        };
    }
    match russh::keys::decode_secret_key(text, None) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => Err(KeyLoadError::NeedPassphrase),
        Err(error) => {
            if key_text_is_encrypted(text) {
                Err(KeyLoadError::NeedPassphrase)
            } else {
                Err(map_key_load_error(error))
            }
        }
    }
}

fn map_key_load_error(error: russh::keys::Error) -> KeyLoadError {
    use russh::keys::ssh_key::Error as SshKeyError;
    match error {
        russh::keys::Error::KeyIsEncrypted => KeyLoadError::NeedPassphrase,
        russh::keys::Error::SshKey(SshKeyError::Crypto) => KeyLoadError::BadPassphrase,
        russh::keys::Error::SshKey(SshKeyError::Encoding(_))
        | russh::keys::Error::SshKey(SshKeyError::AlgorithmUnknown)
        | russh::keys::Error::SshKey(SshKeyError::AlgorithmUnsupported { .. })
        | russh::keys::Error::Der(_)
        | russh::keys::Error::Pkcs8(_) => KeyLoadError::UnsupportedFormat,
        _ => KeyLoadError::Invalid,
    }
}

/// 远端文件或目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    /// 文件名。
    pub name: String,
    /// POSIX 绝对路径。
    pub path: String,
    /// 是否为目录。
    pub is_dir: bool,
    /// 是否为符号链接。
    pub is_symlink: bool,
    /// 字节大小。
    pub size: u64,
    /// 修改时间，Unix 秒。
    pub modified: Option<u32>,
}

impl RemoteEntry {
    /// 列表排序：目录优先，名称忽略大小写。
    pub fn sort(entries: &mut [Self]) {
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
}

/// 后台 SSH/SFTP 请求。
impl RemoteRequest {
    fn label(&self) -> &'static str {
        match self {
            Self::List { .. } => "list",
            Self::ReadFile { .. } => "read",
            Self::WriteFile { .. } => "write",
            Self::CreateDir { .. } => "mkdir",
            Self::Rename { .. } => "rename",
            Self::Remove { .. } => "remove",
            Self::Upload { .. } => "upload",
            Self::Download { .. } => "download",
            Self::Monitor { .. } => "monitor",
        }
    }
}

enum RemoteRequest {
    List {
        path: String,
    },
    ReadFile {
        path: String,
    },
    WriteFile {
        path: String,
        bytes: Vec<u8>,
    },
    CreateDir {
        path: String,
    },
    Rename {
        from: String,
        to: String,
    },
    Remove {
        path: String,
        is_dir: bool,
        is_symlink: bool,
    },
    Upload {
        local: PathBuf,
        remote: String,
    },
    Download {
        remote: String,
        local: PathBuf,
    },
    Monitor {
        seq: u64,
    },
}

/// 后台文件通道发给窗口的事件。
#[derive(Clone, Debug)]
pub enum RemoteEvent {
    /// 正在建立 SSH / SFTP。
    Connecting,
    /// 已连接并拿到初始目录。
    Connected {
        /// 实际打开的远端目录。
        path: String,
        /// 目录内容。
        entries: Vec<RemoteEntry>,
    },
    /// 一次目录读取完成。
    Listed {
        /// 被读取的目录。
        path: String,
        /// 目录内容。
        entries: Vec<RemoteEntry>,
    },
    /// 文件内容已读取。
    TextFile {
        /// 文件路径。
        path: String,
        /// UTF-8 文本。
        text: String,
    },
    /// 远端文件已写入。
    Saved {
        /// 文件路径。
        path: String,
    },
    /// 远端目录已创建。
    CreatedDir {
        /// 目录路径。
        path: String,
    },
    /// 远端路径已重命名。
    Renamed {
        /// 原路径。
        from: String,
        /// 新路径。
        to: String,
    },
    /// 远端路径已删除。
    Removed {
        /// 被删除的路径。
        path: String,
    },
    /// 本地文件已上传。
    Uploaded {
        /// 本地路径。
        local: PathBuf,
        /// 远端路径。
        remote: String,
    },
    /// 远端文件已下载。
    Downloaded {
        /// 远端路径。
        remote: String,
        /// 本地路径。
        local: PathBuf,
    },
    /// 一条操作失败；连接仍可继续使用。
    Error {
        /// 操作名称。
        context: String,
        /// 错误详情。
        message: String,
    },
    /// worker 已经真正开始执行监控采集，而不是还在请求队列中。
    MonitorStarted {
        /// 请求序号。
        seq: u64,
    },
    /// 一次服务器性能采集完成；错误不覆盖 SFTP 状态栏。
    Monitor {
        /// 请求序号，用于丢弃过期响应。
        seq: u64,
        /// 采集结果。
        result: Result<RawMetrics, MonitorError>,
    },
    /// 已建立的连接断开。
    Disconnected {
        /// 断开原因。
        message: String,
    },
    /// 正在按策略等待并重连。
    Reconnecting {
        /// 当前第几次重连。
        attempt: u32,
        /// 最大重连次数；None 表示无限。
        max: Option<u32>,
        /// 本次等待秒数。
        interval_secs: u64,
        /// 上一次断开原因。
        message: String,
    },
    /// 自动重连已停止。
    ReconnectFailed {
        /// 失败原因。
        message: String,
    },
}

/// 文件窗口持有的后台通道句柄。
///
/// 句柄可以廉价克隆。不要为它实现发送关闭请求的 `Drop`：渲染时会产生临时克隆，
/// 临时句柄析构会误杀仍在工作的后台线程。请求通道关闭后 worker 会自然退出。
#[derive(Clone)]
pub struct RemoteSession {
    requests: Sender<RemoteRequest>,
}

/// 只消费一次的事件接收器。
pub struct RemoteEvents {
    receiver: Receiver<RemoteEvent>,
}

impl RemoteEvents {
    /// 等待下一条事件。
    pub async fn recv(&self) -> Option<RemoteEvent> {
        self.receiver.recv().await.ok()
    }
}

impl RemoteSession {
    /// 启动后台连接；返回请求句柄和事件流。
    pub fn spawn(
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        credentials: RemoteCredentials,
        policy: RemotePolicy,
    ) -> Result<(Self, RemoteEvents), String> {
        let (request_tx, request_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("polariscode-remote".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::error!("远程：Tokio 运行时启动失败：{error}");
                        return;
                    }
                };
                runtime.block_on(run_worker(
                    connection,
                    key_path,
                    credentials,
                    policy,
                    request_rx,
                    event_tx,
                ));
            })
            .map_err(|error| format!("无法启动远程后台线程：{error}"))?;
        Ok((
            Self {
                requests: request_tx,
            },
            RemoteEvents { receiver: event_rx },
        ))
    }

    /// 后台通道是否仍可接收请求。
    pub fn is_alive(&self) -> bool {
        !self.requests.is_closed()
    }

    /// 读取目录。
    pub fn list(&self, path: String) {
        self.send(RemoteRequest::List { path });
    }

    /// 读取文本文件。
    pub fn read_file(&self, path: String) {
        self.send(RemoteRequest::ReadFile { path });
    }

    /// 写入文本文件。
    pub fn write_file(&self, path: String, text: String) {
        self.send(RemoteRequest::WriteFile {
            path,
            bytes: text.into_bytes(),
        });
    }

    /// 新建目录。
    pub fn create_dir(&self, path: String) {
        self.send(RemoteRequest::CreateDir { path });
    }

    /// 重命名远端路径。
    pub fn rename(&self, from: String, to: String) {
        self.send(RemoteRequest::Rename { from, to });
    }

    /// 删除远端路径；符号链接只删除链接本身。
    pub fn remove(&self, path: String, is_dir: bool, is_symlink: bool) {
        self.send(RemoteRequest::Remove {
            path,
            is_dir,
            is_symlink,
        });
    }

    /// 上传本地文件。
    pub fn upload(&self, local: PathBuf, remote: String) {
        self.send(RemoteRequest::Upload { local, remote });
    }

    /// 下载远端文件。
    pub fn download(&self, remote: String, local: PathBuf) {
        self.send(RemoteRequest::Download { remote, local });
    }

    /// 请求一次服务器性能采样。
    pub fn monitor(&self, seq: u64) {
        self.send(RemoteRequest::Monitor { seq });
    }

    fn send(&self, request: RemoteRequest) {
        log::debug!("远程：发送请求 {}", request.label());
        if let Err(error) = self.requests.send_blocking(request) {
            log::warn!("远程：请求通道已关闭：{error}");
        }
    }
}

/// 在后台测试连接；成功时返回实际打开的远端目录。
pub fn probe_async(
    connection: RemoteConnection,
    key_path: Option<PathBuf>,
    credentials: RemoteCredentials,
    policy: RemotePolicy,
) -> Result<Receiver<Result<String, String>>, String> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("polariscode-remote-probe".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = sender.send_blocking(Err(format!("无法启动连接测试：{error}")));
                    return;
                }
            };
            let result = runtime.block_on(probe(connection, key_path, credentials, policy));
            let _ = sender.send_blocking(result);
        })
        .map_err(|error| format!("无法启动连接测试线程：{error}"))?;
    Ok(receiver)
}

/// 测试连接；成功时返回服务器 Home 路径。
pub async fn probe(
    connection: RemoteConnection,
    key_path: Option<PathBuf>,
    credentials: RemoteCredentials,
    policy: RemotePolicy,
) -> Result<String, String> {
    let (path, _handle, _sftp) =
        connect(&connection, key_path.as_deref(), &credentials, policy, None).await?;
    Ok(path)
}

struct Handler {
    host: String,
    port: u16,
    known_hosts: Option<PathBuf>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let Some(path) = &self.known_hosts else {
            log::warn!("远程：找不到 known_hosts，仅本次信任 {}", self.host);
            return Ok(true);
        };
        match russh::keys::check_known_hosts_path(&self.host, self.port, &key, path) {
            Ok(true) => Ok(true),
            Ok(false) => {
                if let Err(error) = russh::keys::known_hosts::learn_known_hosts_path(
                    &self.host, self.port, &key, path,
                ) {
                    log::warn!("远程：无法记录主机密钥：{error}");
                } else {
                    log::info!("远程：已记录主机密钥 {}:{}", self.host, self.port);
                }
                Ok(true)
            }
            Err(error) => {
                log::error!(
                    "远程：主机密钥校验失败 {}:{}：{error}",
                    self.host,
                    self.port
                );
                Ok(false)
            }
        }
    }
}

fn russh_config(policy: RemotePolicy) -> client::Config {
    client::Config {
        inactivity_timeout: policy.keepalive.then_some(KEEPALIVE_INACTIVITY),
        keepalive_interval: policy.keepalive.then_some(KEEPALIVE_INTERVAL),
        keepalive_max: KEEPALIVE_MAX_MISSES,
        ..Default::default()
    }
}

async fn connect(
    connection: &RemoteConnection,
    key_path: Option<&Path>,
    credentials: &RemoteCredentials,
    policy: RemotePolicy,
    start_dir: Option<&str>,
) -> Result<(String, Handle<Handler>, SftpSession), String> {
    let known_hosts = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|home| home.join(".ssh").join("known_hosts"));
    let handler = Handler {
        host: connection.host.clone(),
        port: connection.port,
        known_hosts,
    };
    let config = Arc::new(russh_config(policy));
    let mut handle = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect(config, (connection.host.as_str(), connection.port), handler),
    )
    .await
    .map_err(|_| "SSH 连接超时".to_string())?
    .map_err(|error| format!("SSH 连接失败：{error}"))?;

    let username = connection.username.as_str();
    let none = handle
        .authenticate_none(username)
        .await
        .map_err(|error| format!("SSH 认证失败：{error}"))?;
    if !none.success() {
        match &connection.auth {
            RemoteAuth::Password => {
                let password = credentials
                    .secret
                    .as_deref()
                    .filter(|secret| !secret.is_empty())
                    .ok_or_else(|| "需要 SSH 密码".to_string())?;
                let result = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    handle.authenticate_password(username, password),
                )
                .await
                .map_err(|_| "密码认证超时".to_string())?
                .map_err(|error| format!("密码认证失败：{error}"))?;
                if !result.success() {
                    return Err("SSH 密码认证被拒绝".to_string());
                }
            }
            RemoteAuth::Key { .. } => {
                let path = key_path.ok_or_else(|| "找不到连接引用的私钥".to_string())?;
                let text = std::fs::read_to_string(path)
                    .map_err(|error| format!("无法读取私钥 {}：{error}", path.display()))?;
                let key = decode_key_for_connect(&text, credentials.secret.as_deref())
                    .map_err(KeyLoadError::message)?;
                // RSA 必须使用 SHA-256/rsa-sha2；传 None 会退回被现代服务器拒绝的 ssh-rsa。
                let hash = key.algorithm().is_rsa().then_some(HashAlg::Sha256);
                let result = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    handle.authenticate_publickey(
                        username,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                    ),
                )
                .await
                .map_err(|_| "私钥认证超时".to_string())?
                .map_err(|error| format!("私钥认证失败：{error}"))?;
                if !result.success() {
                    return Err(
                        "SSH 私钥认证被拒绝，服务器可能未授权该密钥或连接使用了错误的私钥。"
                            .to_string(),
                    );
                }
            }
        }
    }

    let channel = tokio::time::timeout(CONNECT_TIMEOUT, handle.channel_open_session())
        .await
        .map_err(|_| "SFTP 连接超时".to_string())?
        .map_err(|error| format!("无法建立 SFTP 连接：{error}"))?;
    tokio::time::timeout(CONNECT_TIMEOUT, channel.request_subsystem(true, "sftp"))
        .await
        .map_err(|_| "SFTP 连接超时".to_string())?
        .map_err(|error| format!("服务器拒绝 SFTP 连接：{error}"))?;
    let sftp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        SftpSession::new_with_config(
            channel.into_stream(),
            SftpConfig {
                request_timeout_secs: OPERATION_TIMEOUT.as_secs(),
                max_concurrent_writes: 16,
                ..Default::default()
            },
        ),
    )
    .await
    .map_err(|_| "SFTP 连接超时".to_string())?
    .map_err(|error| format!("SFTP 连接失败：{error}"))?;
    let home = sftp
        .canonicalize(".")
        .await
        .map_err(|error| format!("无法解析远端主目录：{error}"))?;
    let requested = start_dir
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| connection.remote_dir.trim());
    let path = if requested.is_empty() || requested == "." {
        home
    } else {
        requested.to_string()
    };
    Ok((path, handle, sftp))
}

/// 连接持续这么久后才把连续重连计数清零，避免 accept-then-drop 快速刷掉重试预算。
const RECONNECT_STABLE: Duration = Duration::from_secs(10);

async fn run_worker(
    connection: RemoteConnection,
    key_path: Option<PathBuf>,
    credentials: RemoteCredentials,
    policy: RemotePolicy,
    requests: Receiver<RemoteRequest>,
    events: Sender<RemoteEvent>,
) {
    let _ = events.send(RemoteEvent::Connecting).await;
    let monitor_prefix = monitor::marker_prefix();
    let mut current_dir: Option<String> = None;
    let mut had_connection = false;
    let mut attempts = 0u32;

    loop {
        let start_dir = current_dir.clone();
        let (path, handle, sftp) = match connect(
            &connection,
            key_path.as_deref(),
            &credentials,
            policy,
            start_dir.as_deref(),
        )
        .await
        {
            Ok(value) => value,
            Err(message) => {
                if !had_connection {
                    let _ = events
                        .send(RemoteEvent::Error {
                            context: "连接".to_string(),
                            message,
                        })
                        .await;
                    return;
                }
                if !connect_error_is_retryable(&message) {
                    let _ = events.send(RemoteEvent::ReconnectFailed { message }).await;
                    return;
                }
                if !wait_before_retry(&policy, &mut attempts, &requests, &events, &message).await {
                    return;
                }
                continue;
            }
        };
        had_connection = true;
        current_dir = Some(path.clone());
        let entries = match list_entries(&sftp, &path).await {
            Ok(entries) => entries,
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: "读取初始目录".to_string(),
                        message,
                    })
                    .await;
                return;
            }
        };
        let _ = events.send(RemoteEvent::Connected { path, entries }).await;
        let connected_at = Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        ticker.tick().await;

        loop {
            tokio::select! {
                request = requests.recv() => {
                    let Ok(request) = request else {
                        return;
                    };
                    log::debug!("远程：收到请求 {}", request.label());
                    handle_request(
                        request,
                        &sftp,
                        &handle,
                        &events,
                        &monitor_prefix,
                        &mut current_dir,
                    )
                    .await;
                    if events.is_closed() {
                        return;
                    }
                    if handle.is_closed() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if handle.is_closed() {
                        break;
                    }
                }
            }
        }

        let stable = connected_at.elapsed() >= RECONNECT_STABLE;
        if stable {
            attempts = 0;
        }
        let message = "SSH 连接已断开".to_string();
        let _ = events
            .send(RemoteEvent::Disconnected {
                message: message.clone(),
            })
            .await;
        if !policy.reconnect_enabled() {
            return;
        }
        if !wait_before_retry(&policy, &mut attempts, &requests, &events, &message).await {
            return;
        }
    }
}

async fn handle_request(
    request: RemoteRequest,
    sftp: &SftpSession,
    handle: &Handle<Handler>,
    events: &Sender<RemoteEvent>,
    monitor_prefix: &str,
    current_dir: &mut Option<String>,
) {
    match request {
        RemoteRequest::List { path } => match list_entries(sftp, &path).await {
            Ok(entries) => {
                *current_dir = Some(path.clone());
                let _ = events.send(RemoteEvent::Listed { path, entries }).await;
            }
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: format!("读取目录 {path}"),
                        message,
                    })
                    .await;
            }
        },
        RemoteRequest::ReadFile { path } => match read_text(sftp, &path).await {
            Ok(text) => {
                log::debug!("远程：已读取 {} 字节 {}", text.len(), path);
                let _ = events.send(RemoteEvent::TextFile { path, text }).await;
            }
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: format!("打开 {path}"),
                        message,
                    })
                    .await;
            }
        },
        RemoteRequest::WriteFile { path, bytes } => {
            match timeout_op(sftp.write(&path, &bytes)).await {
                Ok(()) => {
                    let _ = events.send(RemoteEvent::Saved { path }).await;
                }
                Err(message) => {
                    let _ = events
                        .send(RemoteEvent::Error {
                            context: format!("保存 {path}"),
                            message,
                        })
                        .await;
                }
            }
        }
        RemoteRequest::CreateDir { path } => match timeout_op(sftp.create_dir(&path)).await {
            Ok(()) => {
                let _ = events.send(RemoteEvent::CreatedDir { path }).await;
            }
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: format!("新建目录 {path}"),
                        message,
                    })
                    .await;
            }
        },
        RemoteRequest::Rename { from, to } => match timeout_op(sftp.rename(&from, &to)).await {
            Ok(()) => {
                let _ = events.send(RemoteEvent::Renamed { from, to }).await;
            }
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: format!("重命名 {from}"),
                        message,
                    })
                    .await;
            }
        },
        RemoteRequest::Remove {
            path,
            is_dir,
            is_symlink,
        } => match remove_remote(sftp, &path, is_dir, is_symlink).await {
            Ok(()) => {
                let _ = events.send(RemoteEvent::Removed { path }).await;
            }
            Err(message) => {
                let _ = events
                    .send(RemoteEvent::Error {
                        context: format!("删除 {path}"),
                        message,
                    })
                    .await;
            }
        },
        RemoteRequest::Upload { local, remote } => {
            let result = async {
                let bytes = tokio::fs::read(&local)
                    .await
                    .map_err(|error| error.to_string())?;
                timeout_op(sftp.write(&remote, &bytes)).await
            }
            .await;
            match result {
                Ok(()) => {
                    let _ = events.send(RemoteEvent::Uploaded { local, remote }).await;
                }
                Err(message) => {
                    let _ = events
                        .send(RemoteEvent::Error {
                            context: format!("上传 {} → {remote}", local.display()),
                            message,
                        })
                        .await;
                }
            }
        }
        RemoteRequest::Download { remote, local } => {
            let result = async {
                let bytes = timeout_op(sftp.read(&remote)).await?;
                tokio::fs::write(&local, bytes)
                    .await
                    .map_err(|error| error.to_string())
            }
            .await;
            match result {
                Ok(()) => {
                    let _ = events.send(RemoteEvent::Downloaded { remote, local }).await;
                }
                Err(message) => {
                    let _ = events
                        .send(RemoteEvent::Error {
                            context: format!("下载 {remote}"),
                            message,
                        })
                        .await;
                }
            }
        }
        RemoteRequest::Monitor { seq } => {
            let _ = events.send(RemoteEvent::MonitorStarted { seq }).await;
            let result = collect_monitor(handle, monitor_prefix).await;
            let _ = events.send(RemoteEvent::Monitor { seq, result }).await;
        }
    }
}

/// 认证、密钥和主机身份错误不重试，避免反复提交错误凭据或忽略主机密钥变化。
fn connect_error_is_retryable(message: &str) -> bool {
    const FATAL: [&str; 13] = [
        "认证被拒绝",
        "认证失败",
        "需要 SSH 密码",
        "私钥需要口令",
        "私钥口令错误",
        "私钥无效",
        "找不到连接引用的私钥",
        "无法读取私钥",
        "主机密钥",
        "Key changed",
        "UnknownKey",
        "Unknown server key",
        "host key",
    ];
    !FATAL.iter().any(|needle| message.contains(needle))
}

async fn wait_before_retry(
    policy: &RemotePolicy,
    attempts: &mut u32,
    requests: &Receiver<RemoteRequest>,
    events: &Sender<RemoteEvent>,
    message: &str,
) -> bool {
    let next = attempts.saturating_add(1);
    let max = policy.max_attempts();
    if max.is_some_and(|max| next > max) {
        let _ = events
            .send(RemoteEvent::ReconnectFailed {
                message: format!("{message}；已达到重连次数上限"),
            })
            .await;
        return false;
    }
    *attempts = next;
    let interval_secs = policy.reconnect_interval().as_secs();
    let _ = events
        .send(RemoteEvent::Reconnecting {
            attempt: *attempts,
            max,
            interval_secs,
            message: message.to_string(),
        })
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(interval_secs);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return true,
            request = requests.recv() => {
                if request.is_err() {
                    return false;
                }
            }
        }
    }
}

async fn collect_monitor(
    handle: &Handle<Handler>,
    prefix: &str,
) -> Result<RawMetrics, MonitorError> {
    let command = monitor::monitor_command(prefix);
    let output = exec_capture(handle, &command, monitor::MONITOR_TIMEOUT).await?;
    match monitor::parse_metrics(&output, prefix) {
        Err(MonitorError::NoOutput) => Err(MonitorError::Unsupported(
            "服务器不支持性能监控（需要 Linux 的 /proc）。".to_string(),
        )),
        result => result,
    }
}

async fn exec_capture(
    handle: &Handle<Handler>,
    command: &str,
    deadline: Duration,
) -> Result<String, MonitorError> {
    let started = std::time::Instant::now();
    let mut channel = match tokio::time::timeout(deadline, handle.channel_open_session()).await {
        Err(_) => return Err(MonitorError::Timeout),
        Ok(Err(error)) => return Err(map_monitor_error(error)),
        Ok(Ok(channel)) => channel,
    };
    match tokio::time::timeout(deadline, channel.exec(true, command)).await {
        Err(_) => {
            let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
            return Err(MonitorError::Timeout);
        }
        Ok(Err(error)) => {
            let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
            return Err(map_monitor_error(error));
        }
        Ok(Ok(())) => {}
    }
    let remaining = deadline.saturating_sub(started.elapsed());
    let result = tokio::time::timeout(remaining, async {
        let mut stdout = Vec::new();
        let mut exit_status = None;
        let mut overflow = false;
        let mut failure = false;
        loop {
            let Some(message) = channel.wait().await else {
                break;
            };
            match message {
                russh::ChannelMsg::Data { data } => {
                    if stdout.len().saturating_add(data.len()) > monitor::MAX_MONITOR_OUTPUT {
                        overflow = true;
                        break;
                    }
                    stdout.extend_from_slice(&data);
                }
                russh::ChannelMsg::ExtendedData { ext, .. } if ext == 1 => {}
                russh::ChannelMsg::ExitStatus { exit_status: code } => {
                    exit_status = Some(code);
                }
                russh::ChannelMsg::ExitSignal { .. } => {
                    exit_status = Some(255);
                }
                russh::ChannelMsg::Failure => {
                    failure = true;
                    break;
                }
                russh::ChannelMsg::Eof | russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        (stdout, exit_status, overflow, failure)
    })
    .await;
    let (stdout, exit_status, overflow, failure) = match result {
        Err(_) => {
            let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
            return Err(MonitorError::Timeout);
        }
        Ok(value) => value,
    };
    // 正常结束也完成 CHANNEL_CLOSE，避免只发 EOF 的服务器一直占用会话通道。
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    if failure {
        return Err(MonitorError::Unsupported(
            "服务器拒绝执行监控命令".to_string(),
        ));
    }
    if overflow {
        return Err(MonitorError::Command("性能数据过大".to_string()));
    }
    if let Some(code) = exit_status
        && code != 0
    {
        let output = String::from_utf8_lossy(&stdout);
        if !output.contains(monitor::MARKER_PREFIX) {
            return Err(MonitorError::Unsupported(
                "服务器不支持性能监控（需要 Linux 的 /proc）。".to_string(),
            ));
        }
        return Err(match code {
            126 | 127 => MonitorError::Unsupported("远端缺少必要的采集命令。".to_string()),
            _ => MonitorError::Command(format!("远端采集命令执行失败（退出码 {code}）")),
        });
    }
    if stdout.is_empty() {
        return Err(MonitorError::NoOutput);
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

fn map_monitor_error(error: russh::Error) -> MonitorError {
    match error {
        russh::Error::ChannelOpenFailure(
            russh::ChannelOpenFailure::AdministrativelyProhibited
            | russh::ChannelOpenFailure::ResourceShortage,
        ) => MonitorError::Unsupported("服务器限制了并发连接，无法采集性能数据。".to_string()),
        russh::Error::Disconnect
        | russh::Error::HUP
        | russh::Error::ConnectionTimeout
        | russh::Error::KeepaliveTimeout
        | russh::Error::InactivityTimeout
        | russh::Error::SendError
        | russh::Error::IO(_) => MonitorError::Disconnected("SSH 连接已断开".to_string()),
        russh::Error::RequestDenied => {
            MonitorError::Unsupported("服务器拒绝执行监控命令".to_string())
        }
        other => MonitorError::Command(format!("无法执行监控命令：{other}")),
    }
}

async fn list_entries(sftp: &SftpSession, path: &str) -> Result<Vec<RemoteEntry>, String> {
    let mut entries = Vec::new();
    let dir = timeout_op(sftp.read_dir(path)).await?;
    for entry in dir {
        let metadata = entry.metadata();
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let path = entry.path();
        let is_symlink = metadata.is_symlink();
        let is_dir = metadata.is_dir()
            || (is_symlink
                && timeout_op(sftp.metadata(&path))
                    .await
                    .map(|target| target.is_dir())
                    .unwrap_or(false));
        entries.push(RemoteEntry {
            name,
            path,
            is_dir,
            is_symlink,
            size: metadata.size.unwrap_or(0),
            modified: metadata.mtime,
        });
    }
    RemoteEntry::sort(&mut entries);
    Ok(entries)
}

async fn read_text(sftp: &SftpSession, path: &str) -> Result<String, String> {
    log::debug!("远程：读取开始 {path}");
    let metadata = timeout_op(sftp.metadata(path)).await?;
    log::debug!("远程：读取 metadata 完成 {path}");
    if metadata.size.unwrap_or(0) > MAX_REMOTE_FILE_BYTES {
        return Err("文件超过 8 MB".to_string());
    }
    let bytes = timeout_op(sftp.read(path)).await?;
    log::debug!("远程：读取 bytes 完成 {} {path}", bytes.len());
    if bytes.len() as u64 > MAX_REMOTE_FILE_BYTES {
        return Err("文件超过 8 MB".to_string());
    }
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err("不支持二进制文件".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "仅支持 UTF-8 文本".to_string())?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

async fn remove_remote(
    sftp: &SftpSession,
    path: &str,
    is_dir: bool,
    is_symlink: bool,
) -> Result<(), String> {
    if matches!(path, "/" | "." | "..") {
        return Err("不能删除这个目录".to_string());
    }
    // 符号链接只删除链接本身，绝不沿链接递归删除目标目录。
    if is_symlink || !is_dir {
        return timeout_op(sftp.remove_file(path)).await;
    }
    let entries = list_entries(sftp, path).await?;
    for entry in entries {
        Box::pin(remove_remote(
            sftp,
            &entry.path,
            entry.is_dir,
            entry.is_symlink,
        ))
        .await?;
    }
    timeout_op(sftp.remove_dir(path)).await
}

async fn timeout_op<T>(
    future: impl std::future::Future<Output = Result<T, russh_sftp::client::error::Error>>,
) -> Result<T, String> {
    tokio::time::timeout(OPERATION_TIMEOUT, future)
        .await
        .map_err(|_| "远端操作超时".to_string())?
        .map_err(|error| error.to_string())
}

/// 校验 SFTP 中新建或改名使用的单段名称。
pub fn valid_remote_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

/// 拼接 POSIX 远端路径。
pub fn join_path(base: &str, name: &str) -> String {
    let name = name.trim_matches('/');
    if base == "/" {
        format!("/{name}")
    } else if base.is_empty() || base == "." {
        name.to_string()
    } else {
        format!("{}/{name}", base.trim_end_matches('/'))
    }
}

/// 取 POSIX 父目录。
pub fn parent_path(path: &str) -> String {
    let path = path.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(ix) => path[..ix].to_string(),
        None => ".".to_string(),
    }
}

/// 把远端路径拆成面包屑：(显示名, 路径)。
pub fn breadcrumbs(path: &str) -> Vec<(String, String)> {
    let mut crumbs = vec![("/".to_string(), "/".to_string())];
    let mut current = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        current.push('/');
        current.push_str(part);
        crumbs.push((part.to_string(), current.clone()));
    }
    crumbs
}

/// 监控标记使用的短 nonce；必须只包含安全字符。
pub fn monitor_nonce() -> String {
    next_id("mon")
}

fn next_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{prefix}-{nanos:x}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use russh::keys::{
        HashAlg, PrivateKey,
        ssh_key::{Algorithm, LineEnding},
    };

    use crate::remote_policy::RemotePolicy;

    use super::{
        KeyLoadError, RemoteCredentials, RemoteKey, decode_key_for_connect, join_path, parent_path,
        valid_remote_name,
    };

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "polariscode-key-{}-{name}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn test_key() -> PrivateKey {
        PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("random key")
    }

    fn openssh(key: &PrivateKey) -> String {
        key.to_openssh(LineEnding::LF).expect("openssh").to_string()
    }

    #[test]
    fn stored_unencrypted_key_is_normalized_and_managed() {
        let dir = temp_dir("plain");
        let key = test_key();
        let pem = openssh(&key);
        let stored =
            RemoteKey::store_from_text(&dir, "deploy", &pem).expect("store unencrypted key");
        assert!(stored.managed);
        assert!(!stored.encrypted);
        assert_eq!(stored.algorithm, "ssh-ed25519");
        assert_eq!(
            stored.fingerprint,
            key.fingerprint(HashAlg::Sha256).to_string()
        );
        assert_eq!(stored.path(), dir.join(format!("{}.key", stored.id)));
        assert!(stored.path().is_file());
        assert!(!dir.join(format!("{}.key.pub", stored.id)).exists());
        let file_text = std::fs::read_to_string(stored.path()).expect("stored key");
        let parsed = PrivateKey::from_openssh(file_text.as_bytes()).expect("stored key parses");
        assert!(!parsed.is_encrypted());
        let metadata = serde_json::to_string(&stored).expect("key metadata");
        assert!(!metadata.contains("BEGIN OPENSSH"));
        assert!(!metadata.contains("PRIVATE KEY"));
        let inspected = RemoteKey::inspect_file(&stored.path()).expect("inspect plain");
        assert!(!inspected.encrypted);
        assert_eq!(inspected.fingerprint, stored.fingerprint);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(stored.path())
                    .expect("file")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypted_openssh_key_is_detected_without_the_word_encrypted() {
        let dir = temp_dir("encrypted");
        let key = test_key();
        let encrypted = key
            .encrypt(&mut rand::rng(), "test-pass")
            .expect("encrypt key");
        let pem = openssh(&encrypted);
        assert!(!pem.contains("ENCRYPTED"));
        let stored = RemoteKey::store_from_text(&dir, "encrypted", &pem).expect("store encrypted");
        assert!(stored.encrypted);
        assert_eq!(stored.algorithm, "ssh-ed25519");
        assert_eq!(
            stored.fingerprint,
            key.fingerprint(HashAlg::Sha256).to_string()
        );
        assert!(
            stored
                .cipher
                .as_deref()
                .is_some_and(|cipher| cipher != "none")
        );
        assert!(stored.kdf_rounds.is_some());
        let file_text = std::fs::read_to_string(stored.path()).expect("stored key");
        assert!(matches!(
            russh::keys::decode_secret_key(&file_text, None),
            Err(russh::keys::Error::KeyIsEncrypted)
        ));
        let inspected = RemoteKey::inspect_file(&stored.path()).expect("inspect encrypted");
        assert!(inspected.encrypted);
        assert_eq!(inspected.fingerprint, stored.fingerprint);
        assert_eq!(inspected.cipher, stored.cipher);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pkcs8_and_encrypted_pkcs8_keys_are_stored() {
        let dir = temp_dir("pkcs8");
        let key = test_key();
        let mut pem = Vec::new();
        russh::keys::encode_pkcs8_pem(&key, &mut pem).expect("encode pkcs8");
        let plain = String::from_utf8(pem).expect("utf8 pkcs8");
        let stored = RemoteKey::store_from_text(&dir, "pkcs8", &plain).expect("store pkcs8");
        assert!(!stored.encrypted);
        assert_eq!(stored.algorithm, "ssh-ed25519");
        assert_eq!(
            stored.fingerprint,
            key.fingerprint(HashAlg::Sha256).to_string()
        );

        let mut encrypted = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&key, b"test-pass", 16, &mut encrypted)
            .expect("encode encrypted pkcs8");
        let encrypted = String::from_utf8(encrypted).expect("utf8 encrypted pkcs8");
        assert!(
            russh::keys::decode_secret_key(&encrypted, Some("test-pass")).is_ok(),
            "加密 PKCS#8 应能被连接层解锁"
        );
        let stored = RemoteKey::store_from_text(&dir, "pkcs8-encrypted", &encrypted)
            .expect("store encrypted");
        assert!(stored.encrypted);
        assert!(stored.fingerprint.is_empty());
        let inspected = RemoteKey::inspect_file(&stored.path()).expect("inspect encrypted pkcs8");
        assert!(inspected.encrypted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasted_text_is_normalized_before_storage() {
        let dir = temp_dir("normalize");
        let pem = openssh(&test_key());
        let pasted = format!(
            "\u{feff}pasted preamble\r\n{}\r\n\r\n",
            pem.replace('\n', "\r\n")
        );
        let stored = RemoteKey::store_from_text(&dir, "normalized", &pasted).expect("store");
        let file_text = std::fs::read_to_string(stored.path()).expect("key file");
        assert!(!file_text.contains("preamble"));
        assert!(!file_text.contains('\r'));
        assert!(file_text.ends_with('\n'));
        assert!(PrivateKey::from_openssh(file_text.as_bytes()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_or_unsupported_key_material_is_refused() {
        let dir = temp_dir("invalid");
        assert!(RemoteKey::store_from_text(&dir, "", "x").is_err());
        assert!(RemoteKey::store_from_text(&dir, "key", "").is_err());
        assert!(RemoteKey::store_from_text(&dir, "key", "hello").is_err());
        assert!(
            RemoteKey::store_from_text(
                &dir,
                "key",
                "-----BEGIN DSA PRIVATE KEY-----\nAAAA\n-----END DSA PRIVATE KEY-----\n"
            )
            .is_err()
        );
        assert!(
            RemoteKey::store_from_text(&dir, "key", &test_key().public_key().to_openssh().unwrap())
                .is_err()
        );
        assert!(!dir.exists() || std::fs::read_dir(&dir).expect("dir").next().is_none());
    }

    #[test]
    fn user_name_never_changes_the_stored_path() {
        let dir = temp_dir("path");
        let stored = RemoteKey::store_from_text(&dir, "../CON", &openssh(&test_key()))
            .expect("store path-safe");
        assert_eq!(stored.path().parent(), Some(dir.as_path()));
        assert!(
            stored
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".key")
        );
        assert!(!stored.path().to_string_lossy().contains(".."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_keys_are_found_by_fingerprint() {
        let dir = temp_dir("duplicate");
        let key = test_key();
        let stored = RemoteKey::store_from_text(&dir, "one", &openssh(&key)).expect("store first");
        let mut candidate = stored.clone();
        candidate.id = RemoteKey::new_id();
        assert!(RemoteKey::find_duplicate(&[stored.clone()], &candidate).is_some());
        candidate.fingerprint.clear();
        assert!(RemoteKey::find_duplicate(&[stored], &candidate).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_loader_distinguishes_missing_and_wrong_passphrase() {
        let key = test_key();
        let plain = openssh(&key);
        assert!(decode_key_for_connect(&plain, Some("ignored")).is_ok());
        let encrypted = key.encrypt(&mut rand::rng(), "test-pass").expect("encrypt");
        let encrypted_pem = openssh(&encrypted);
        assert_eq!(
            decode_key_for_connect(&encrypted_pem, None),
            Err(KeyLoadError::NeedPassphrase)
        );
        assert!(decode_key_for_connect(&encrypted_pem, Some("test-pass")).is_ok());
        assert_eq!(
            decode_key_for_connect(&encrypted_pem, Some("wrong")),
            Err(KeyLoadError::BadPassphrase)
        );
        assert_eq!(
            decode_key_for_connect("not a key", None),
            Err(KeyLoadError::Invalid)
        );
    }

    #[test]
    fn credentials_debug_never_prints_the_secret() {
        let credentials = RemoteCredentials {
            secret: Some("very-secret-value".to_string()),
        };
        let debug = format!("{credentials:?}");
        assert!(!debug.contains("very-secret-value"));
        assert!(debug.contains("redacted"));
    }

    #[test]
    fn remote_paths_join_and_climb_like_posix() {
        assert_eq!(join_path("/", "home"), "/home");
        assert_eq!(join_path("/home", "me"), "/home/me");
        assert_eq!(join_path(".", "notes.txt"), "notes.txt");
        assert_eq!(parent_path("/home/me"), "/home");
        assert_eq!(parent_path("/home"), "/");
        assert_eq!(parent_path("notes.txt"), ".");
        assert!(valid_remote_name("notes"));
        assert!(!valid_remote_name(".."));
        assert!(!valid_remote_name("a/b"));
        assert!(!valid_remote_name(""));
    }

    #[test]
    fn keepalive_policy_controls_russh_config() {
        let on = super::russh_config(RemotePolicy {
            keepalive: true,
            reconnect_attempts: 0,
            reconnect_interval_secs: 5,
        });
        assert!(on.keepalive_interval.is_some());
        assert!(on.inactivity_timeout.is_some());
        assert_eq!(on.keepalive_max, 3);
        let off = super::russh_config(RemotePolicy {
            keepalive: false,
            reconnect_attempts: 0,
            reconnect_interval_secs: 5,
        });
        assert!(off.keepalive_interval.is_none());
        assert!(off.inactivity_timeout.is_none());
    }

    #[test]
    fn authentication_errors_are_not_auto_retried() {
        assert!(!super::connect_error_is_retryable("SSH 密码认证被拒绝"));
        assert!(!super::connect_error_is_retryable("私钥口令错误"));
        assert!(!super::connect_error_is_retryable(
            "SSH 连接失败：UnknownKey"
        ));
        assert!(super::connect_error_is_retryable("SSH 连接超时"));
        assert!(super::connect_error_is_retryable("SFTP 连接超时"));
    }

    // 保留 Path 导入以提醒测试中的路径断言都在临时目录内。
    #[allow(dead_code)]
    fn _path_marker(_path: &Path) {}
}
