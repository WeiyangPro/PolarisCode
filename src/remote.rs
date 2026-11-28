//! SSH / SFTP 远程连接：连接配置、密钥元数据和后台文件通道。
//!
//! UI 只与本模块的 [`RemoteSession`] 和 [`RemoteEvent`] 通信；所有 SSH 握手、
//! 认证和 SFTP 请求都在独立 Tokio 线程中完成，避免阻塞 GPUI。

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_channel::{Receiver, Sender};
use rand::rng;
use russh::{
    client::{self, Handle},
    keys::{
        HashAlg, PrivateKey, PrivateKeyWithHashAlg,
        ssh_key::{Algorithm, LineEnding},
    },
};
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use serde::{Deserialize, Serialize};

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
            return Err("请输入连接名称".to_string());
        }
        if self.host.trim().is_empty() {
            return Err("请输入服务器地址".to_string());
        }
        if self.username.trim().is_empty() {
            return Err("请输入用户名".to_string());
        }
        if self.port == 0 {
            return Err("端口必须在 1–65535 之间".to_string());
        }
        if self.auth.key_id().is_some_and(|id| id.trim().is_empty()) {
            return Err("请选择一个私钥".to_string());
        }
        Ok(())
    }

    /// 终端标题使用的简短名称。
    pub fn label(&self) -> String {
        format!("{}@{}", self.username, self.host)
    }
}

/// 已导入或生成的 SSH 私钥；私钥正文不写入设置文件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteKey {
    /// 本地稳定 id。
    pub id: String,
    /// 列表显示名称。
    pub name: String,
    /// 私钥文件路径。
    pub path: String,
    /// 算法名称，例如 ed25519。
    #[serde(default)]
    pub algorithm: String,
    /// SHA256 指纹；加密密钥无法在没有口令时读取。
    #[serde(default)]
    pub fingerprint: String,
    /// 私钥是否需要口令。
    #[serde(default)]
    pub encrypted: bool,
    /// 导入时间，Unix 秒。
    #[serde(default)]
    pub created_at: u64,
}

impl RemoteKey {
    /// 生成新的密钥记录 id。
    pub fn new_id() -> String {
        next_id("key")
    }

    /// 私钥文件路径。
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }

    /// 生成一把 Ed25519 密钥，并写入用户选择的私钥路径及其 `.pub` 文件。
    pub fn generate(path: &Path, name: String) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("请输入密钥名称".to_string());
        }
        if path.as_os_str().is_empty() {
            return Err("请选择私钥保存位置".to_string());
        }
        let key = PrivateKey::random(&mut rng(), Algorithm::Ed25519).map_err(|e| e.to_string())?;
        let private = key
            .to_openssh(LineEnding::LF)
            .map_err(|e| format!("无法编码私钥：{e}"))?;
        let public = key
            .public_key()
            .to_openssh()
            .map_err(|e| format!("无法编码公钥：{e}"))?;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建 {}：{e}", parent.display()))?;
        }
        std::fs::write(path, private).map_err(|e| format!("无法写入 {}：{e}", path.display()))?;
        lock_down_private_key(path);
        let mut public_path = path.as_os_str().to_os_string();
        public_path.push(".pub");
        std::fs::write(&public_path, format!("{public}\n"))
            .map_err(|e| format!("无法写入 {}：{e}", public_path.to_string_lossy()))?;
        Ok(Self {
            id: next_id("key"),
            name: name.to_string(),
            path: path.to_string_lossy().to_string(),
            algorithm: key.public_key().algorithm().as_str().to_string(),
            fingerprint: key.public_key().fingerprint(HashAlg::Sha256).to_string(),
            encrypted: false,
            created_at: now_seconds(),
        })
    }

    /// 读取现有私钥的元数据；加密私钥保留路径并要求连接时输入口令。
    pub fn import(path: &Path, name: String) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("请输入密钥名称".to_string());
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
        if !text.contains("PRIVATE KEY") {
            return Err("选中的文件不是 SSH 私钥".to_string());
        }
        match russh::keys::decode_secret_key(&text, None) {
            Ok(key) => Ok(Self {
                id: next_id("key"),
                name: name.to_string(),
                path: path.to_string_lossy().to_string(),
                algorithm: key.public_key().algorithm().as_str().to_string(),
                fingerprint: key.public_key().fingerprint(HashAlg::Sha256).to_string(),
                encrypted: false,
                created_at: now_seconds(),
            }),
            Err(error) => {
                if text.contains("ENCRYPTED") {
                    Ok(Self {
                        id: next_id("key"),
                        name: name.to_string(),
                        path: path.to_string_lossy().to_string(),
                        algorithm: "encrypted".to_string(),
                        fingerprint: String::new(),
                        encrypted: true,
                        created_at: now_seconds(),
                    })
                } else {
                    Err(format!("无法识别私钥：{error}"))
                }
            }
        }
    }
}

/// 一次连接/操作需要的凭据；只在内存中停留。
#[derive(Clone, Debug, Default)]
pub struct RemoteCredentials {
    /// 密码或私钥口令。
    pub secret: Option<String>,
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
    ) -> Result<(Self, RemoteEvents), String> {
        let (request_tx, request_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("elycode-remote".to_string())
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
) -> Result<Receiver<Result<String, String>>, String> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("elycode-remote-probe".to_string())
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
            let result = runtime.block_on(probe(connection, key_path, credentials));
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
) -> Result<String, String> {
    let (path, _handle, _sftp) = connect(&connection, key_path.as_deref(), &credentials).await?;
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

async fn connect(
    connection: &RemoteConnection,
    key_path: Option<&Path>,
    credentials: &RemoteCredentials,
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
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(90)),
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..Default::default()
    });
    let mut handle = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect(config, (connection.host.as_str(), connection.port), handler),
    )
    .await
    .map_err(|_| "SSH 连接超时".to_string())?
    .map_err(|error| format!("SSH 握手失败：{error}"))?;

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
                let key = russh::keys::decode_secret_key(
                    &text,
                    credentials
                        .secret
                        .as_deref()
                        .filter(|secret| !secret.is_empty()),
                )
                .map_err(|error| {
                    if credentials.secret.as_deref().is_none_or(str::is_empty) {
                        format!("私钥可能受口令保护：{error}")
                    } else {
                        format!("私钥或口令无效：{error}")
                    }
                })?;
                let result = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    handle.authenticate_publickey(
                        username,
                        PrivateKeyWithHashAlg::new(Arc::new(key), None),
                    ),
                )
                .await
                .map_err(|_| "私钥认证超时".to_string())?
                .map_err(|error| format!("私钥认证失败：{error}"))?;
                if !result.success() {
                    return Err("SSH 私钥认证被拒绝".to_string());
                }
            }
        }
    }

    let channel = tokio::time::timeout(CONNECT_TIMEOUT, handle.channel_open_session())
        .await
        .map_err(|_| "打开 SFTP 通道超时".to_string())?
        .map_err(|error| format!("无法打开 SFTP 通道：{error}"))?;
    tokio::time::timeout(CONNECT_TIMEOUT, channel.request_subsystem(true, "sftp"))
        .await
        .map_err(|_| "请求 SFTP 子系统超时".to_string())?
        .map_err(|error| format!("服务器拒绝 SFTP 子系统：{error}"))?;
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
    .map_err(|_| "SFTP 握手超时".to_string())?
    .map_err(|error| format!("SFTP 握手失败：{error}"))?;
    let home = sftp
        .canonicalize(".")
        .await
        .map_err(|error| format!("无法解析远端 Home：{error}"))?;
    let requested = connection.remote_dir.trim();
    let path = if requested.is_empty() || requested == "." {
        home
    } else {
        requested.to_string()
    };
    Ok((path, handle, sftp))
}

async fn run_worker(
    connection: RemoteConnection,
    key_path: Option<PathBuf>,
    credentials: RemoteCredentials,
    requests: Receiver<RemoteRequest>,
    events: Sender<RemoteEvent>,
) {
    let _ = events.send(RemoteEvent::Connecting).await;
    let (path, _handle, sftp) = match connect(&connection, key_path.as_deref(), &credentials).await
    {
        Ok(value) => value,
        Err(message) => {
            let _ = events
                .send(RemoteEvent::Error {
                    context: "连接".to_string(),
                    message,
                })
                .await;
            return;
        }
    };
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

    while let Ok(request) = requests.recv().await {
        log::debug!("远程：收到请求 {}", request.label());
        match request {
            RemoteRequest::List { path } => match list_entries(&sftp, &path).await {
                Ok(entries) => {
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
            RemoteRequest::ReadFile { path } => match read_text(&sftp, &path).await {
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
            } => match remove_remote(&sftp, &path, is_dir, is_symlink).await {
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
        }
        if events.is_closed() {
            return;
        }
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
        return Err("这看起来是二进制文件".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "目前只支持 UTF-8 文本".to_string())?;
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
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains(' ')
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

#[cfg(unix)]
fn lock_down_private_key(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn lock_down_private_key(_path: &Path) {}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{join_path, parent_path, valid_remote_name};

    #[test]
    fn a_generated_key_writes_private_and_public_files() {
        let dir = std::env::temp_dir().join(format!("elycode-remote-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("deploy");
        let key = super::RemoteKey::generate(&path, "deploy".to_string()).expect("key");
        assert!(path.is_file());
        assert!(
            path.with_extension("pub").is_file()
                || Path::new(&format!("{}.pub", path.display())).is_file()
        );
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert!(!key.encrypted);
        assert!(key.fingerprint.starts_with("SHA256:"));
        let _ = std::fs::remove_dir_all(&dir);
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
}
