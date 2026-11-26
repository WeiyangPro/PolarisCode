//! 一个最小可用的 LSP 客户端：JSON-RPC over stdio、文档同步、诊断、补全、悬停和定义。
//!
//! 这一层只负责进程、消息 Framing 与文本位置换算；哪些请求要发、结果怎么呈现由
//! `app.rs` 决定。语言服务器默认使用 `rust-analyzer`，也可以由设置覆盖。

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
};

use serde_json::{Value, json};

/// 语言服务器发回的事件。
pub enum Event {
    /// 一条完整的 JSON-RPC 消息。
    Message(Value),
    /// 服务器写到 stderr 的一行，用于日志。
    Stderr(String),
    /// 服务器退出或管道断开。
    Exited(String),
}

struct DocState {
    language_id: String,
    version: i64,
    text: String,
}

/// 一个已启动的语言服务器。
pub struct Session {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    events: Receiver<Event>,
    next_id: u64,
    initialized: bool,
    docs: HashMap<PathBuf, DocState>,
}

impl Session {
    /// 启动语言服务器；`root` 同时作为工作目录和 `rootUri`。
    pub fn start(root: &Path, command: &str) -> std::io::Result<Self> {
        let mut process = Command::new(program(command));
        process
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // 不额外弹出控制台窗口。
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            process.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = process.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("语言服务器没有 stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("语言服务器没有 stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("语言服务器没有 stderr"))?;
        let (sender, events) = mpsc::channel();
        let reader_sender = sender.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_message(&mut reader) {
                    Ok(message) => {
                        if reader_sender.send(Event::Message(message)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = reader_sender.send(Event::Exited(error.to_string()));
                        return;
                    }
                }
            }
        });
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if sender.send(Event::Stderr(line)).is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            child,
            stdin: Arc::new(Mutex::new(stdin)),
            events,
            next_id: 1,
            initialized: false,
            docs: HashMap::new(),
        })
    }

    /// 发送 `initialize` 请求，返回请求 id。
    pub fn initialize(&mut self, root: &Path) -> std::io::Result<u64> {
        let root_uri = path_to_uri(root);
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "ElyCode", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["plaintext", "markdown"]
                        }
                    },
                    "hover": { "contentFormat": ["plaintext", "markdown"] },
                    "definition": {},
                    "publishDiagnostics": { "relatedInformation": false },
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true }
                },
                "workspace": { "workspaceFolders": true }
            }
        });
        self.request("initialize", params)
    }

    /// 收到 `initialize` 响应后调用：发送 `initialized`，并把已排队的文档打开。
    pub fn finish_initialize(&mut self) -> std::io::Result<()> {
        if self.initialized {
            return Ok(());
        }
        self.initialized = true;
        self.notify("initialized", json!({}))?;
        let docs: Vec<(PathBuf, String, String)> = self
            .docs
            .iter()
            .map(|(path, doc)| (path.clone(), doc.language_id.clone(), doc.text.clone()))
            .collect();
        for (path, language_id, text) in docs {
            self.send_did_open(&path, &language_id, &text)?;
        }
        Ok(())
    }

    /// 发送一个请求，返回请求 id。
    pub fn request(&mut self, method: &str, params: Value) -> std::io::Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))?;
        Ok(id)
    }

    /// 发送一个通知。
    pub fn notify(&mut self, method: &str, params: Value) -> std::io::Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))
    }

    /// 回应服务器发来的请求。
    pub fn respond(&mut self, id: Value, result: Value) -> std::io::Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        }))
    }

    /// 告诉服务器某文档已打开；初始化完成前只排队。
    pub fn did_open(
        &mut self,
        path: &Path,
        language_id: &str,
        text: &str,
    ) -> std::io::Result<()> {
        if self.docs.contains_key(path) {
            self.docs.insert(
                path.to_path_buf(),
                DocState {
                    language_id: language_id.to_string(),
                    version: 1,
                    text: text.to_string(),
                },
            );
            return self.did_change(path, text);
        }
        self.docs.insert(
            path.to_path_buf(),
            DocState {
                language_id: language_id.to_string(),
                version: 1,
                text: text.to_string(),
            },
        );
        if self.initialized {
            self.send_did_open(path, language_id, text)?;
        }
        Ok(())
    }

    /// 全文同步一次变更。
    pub fn did_change(&mut self, path: &Path, text: &str) -> std::io::Result<()> {
        let Some(doc) = self.docs.get_mut(path) else {
            return self.did_open(path, "plaintext", text);
        };
        doc.version += 1;
        doc.text = text.to_string();
        let version = doc.version;
        if self.initialized {
            let uri = path_to_uri(path);
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": text }]
                }),
            )?;
        }
        Ok(())
    }

    /// 告诉服务器某文档已关闭。
    pub fn did_close(&mut self, path: &Path) -> std::io::Result<()> {
        self.docs.remove(path);
        if self.initialized {
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": path_to_uri(path) } }),
            )?;
        }
        Ok(())
    }

    /// 告诉服务器某文档已保存。
    pub fn did_save(&mut self, path: &Path) -> std::io::Result<()> {
        if self.initialized {
            self.notify(
                "textDocument/didSave",
                json!({ "textDocument": { "uri": path_to_uri(path) } }),
            )?;
        }
        Ok(())
    }

    /// 取走一条事件；没有事件时返回 `None`。
    pub fn try_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    fn send_did_open(
        &mut self,
        path: &Path,
        language_id: &str,
        text: &str,
    ) -> std::io::Result<()> {
        let version = self.docs.get(path).map_or(1, |doc| doc.version);
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": path_to_uri(path),
                    "languageId": language_id,
                    "version": version,
                    "text": text
                }
            }),
        )
    }

    fn send(&self, message: &Value) -> std::io::Result<()> {
        let body = serde_json::to_vec(message)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| std::io::Error::other("语言服务器的 stdin 锁已损坏"))?;
        write!(stdin, "Content-Length: {}\r\n\r\n", body.len())?;
        stdin.write_all(&body)?;
        stdin.flush()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 找到要启动的程序：显式路径优先，其次用户级 Cargo 目录，最后交给 PATH。
fn program(command: &str) -> PathBuf {
    let command = command.trim();
    let given = PathBuf::from(command);
    if given.components().count() > 1 || given.is_file() {
        return given;
    }
    #[cfg(windows)]
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let candidate = PathBuf::from(home)
            .join(".cargo")
            .join("bin")
            .join(format!("{command}.exe"));
        if candidate.is_file() {
            return candidate;
        }
    }
    given
}

fn read_message(reader: &mut impl BufRead) -> std::io::Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Err(std::io::Error::other("语言服务器关闭了输出"));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|error| std::io::Error::other(format!("Content-Length 无效：{error}")))?,
            );
        }
    }
    let length = length.ok_or_else(|| std::io::Error::other("消息缺少 Content-Length"))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|error| std::io::Error::other(format!("JSON 无效：{error}")))
}

fn allowed(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':')
}

/// 把本地路径编码为 `file://` URI。
pub fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if allowed(byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' && at + 2 < bytes.len() {
            let hex = &text[at + 1..at + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 把 `file://` URI 还原成本地路径。
pub fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = decode(rest);
    #[cfg(windows)]
    let rest = {
        let bytes = rest.as_bytes();
        if bytes.first() == Some(&b'/')
            && bytes.get(2) == Some(&b':')
            && bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
        {
            &rest[1..]
        } else {
            &rest[..]
        }
    };
    Some(PathBuf::from(rest))
}

/// LSP 的从 0 开始的行、UTF-16 列位置。
pub fn position_of(text: &str, byte: usize) -> (u32, u32) {
    let byte = byte.min(text.len());
    let before = &text[..byte];
    let line = before.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let character = text[start..byte]
        .chars()
        .map(|ch| ch.len_utf16())
        .sum::<usize>() as u32;
    (line, character)
}

/// 把 LSP 的 0 基行、UTF-16 列换算成字节偏移；越界时夹到文本末尾。
pub fn offset_of(text: &str, line: u32, character: u32) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(at) => start += at + 1,
            None => return text.len(),
        }
    }
    let mut units = 0u32;
    for (at, ch) in text[start..].char_indices() {
        if units >= character {
            return start + at;
        }
        let next = units + ch.len_utf16() as u32;
        if next > character {
            return start + at;
        }
        units = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::{offset_of, path_from_uri, path_to_uri, position_of};
    use std::path::{Path, PathBuf};

    #[test]
    fn places_round_trip_through_utf16() {
        let text = "aé😀\n第二行\n";
        for byte in 0..=text.len() {
            if !text.is_char_boundary(byte) {
                continue;
            }
            let (line, character) = position_of(text, byte);
            assert_eq!(offset_of(text, line, character), byte, "byte {byte}");
        }
    }

    #[test]
    fn a_position_inside_a_surrogate_pair_snaps_to_the_character() {
        let text = "😀x";
        assert_eq!(offset_of(text, 0, 1), 0);
        assert_eq!(offset_of(text, 0, 2), 4);
    }

    #[test]
    fn a_windows_path_round_trips_through_its_uri() {
        let path = PathBuf::from("C:\\Projects\\我的 项目\\main.rs");
        let uri = path_to_uri(&path);
        assert!(uri.starts_with("file:///C:/Projects/"));
        assert!(uri.contains("%20"));
        let back = path_from_uri(&uri).expect("URI 可还原");
        assert_eq!(
            back.to_string_lossy().replace('\\', "/"),
            path.to_string_lossy().replace('\\', "/")
        );
    }

    #[test]
    fn a_relative_path_gets_a_third_slash() {
        let uri = path_to_uri(Path::new("src/main.rs"));
        assert_eq!(uri, "file:///src/main.rs");
        assert_eq!(path_from_uri(&uri).expect("URI 可还原"), PathBuf::from("/src/main.rs"));
    }
}
