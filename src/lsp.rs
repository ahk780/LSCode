//! Language Server Protocol (LSP) client + zero-dependency structural symbol outline.
//!
//! Automatically connects to installed language servers (`rust-analyzer`, `typescript-language-server`,
//! `vtsls`, `basedpyright-langserver`, `pyright-langserver`, `gopls`, `clangd`, `zls`, `lua-language-server`,
//! `csharp-ls`, etc.) lazily on first file edit or query:
//! - Automatic post-edit compiler/type diagnostics appended right after `write_file` / `edit_file` / `multi_edit`
//! - `lsp` tool supporting `diagnostics`, `definition`, `references`, `hover`, `symbols`, `workspace_symbols`, `status`
//! - Built-in zero-dependency structural symbol extractor so `symbols` / `@symbol:` ALWAYS work even
//!   when no language server binary is installed on the machine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::proc::Quiet;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Diagnostic {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub severity: u32, // 1=error, 2=warning, 3=info, 4=hint
    pub message: String,
    pub source: String,
}

impl Diagnostic {
    pub fn severity_label(&self) -> &'static str {
        match self.severity {
            1 => "error",
            2 => "warning",
            3 => "info",
            _ => "hint",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CodeSymbol {
    pub name: String,
    pub kind: String,
    pub line: u32,
    pub detail: String,
}

#[derive(Debug, Clone, Copy)]
struct ServerSpec {
    id: &'static str,
    language_id: &'static str,
    extensions: &'static [&'static str],
    candidates: &'static [(&'static str, &'static [&'static str])],
}

const SPECS: &[ServerSpec] = &[
    ServerSpec {
        id: "rust",
        language_id: "rust",
        extensions: &["rs"],
        candidates: &[("rust-analyzer", &[])],
    },
    ServerSpec {
        id: "typescript",
        language_id: "typescript",
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        candidates: &[
            ("typescript-language-server", &["--stdio"]),
            ("vtsls", &["--stdio"]),
        ],
    },
    ServerSpec {
        id: "python",
        language_id: "python",
        extensions: &["py", "pyi"],
        candidates: &[
            ("basedpyright-langserver", &["--stdio"]),
            ("pyright-langserver", &["--stdio"]),
            ("pylsp", &[]),
        ],
    },
    ServerSpec {
        id: "go",
        language_id: "go",
        extensions: &["go"],
        candidates: &[("gopls", &["serve"])],
    },
    ServerSpec {
        id: "cpp",
        language_id: "cpp",
        extensions: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh"],
        candidates: &[("clangd", &[])],
    },
    ServerSpec {
        id: "zig",
        language_id: "zig",
        extensions: &["zig"],
        candidates: &[("zls", &[])],
    },
    ServerSpec {
        id: "lua",
        language_id: "lua",
        extensions: &["lua"],
        candidates: &[("lua-language-server", &[])],
    },
    ServerSpec {
        id: "csharp",
        language_id: "csharp",
        extensions: &["cs"],
        candidates: &[("csharp-ls", &[])],
    },
    ServerSpec {
        id: "css",
        language_id: "css",
        extensions: &["css", "scss", "less"],
        candidates: &[("vscode-css-language-server", &["--stdio"])],
    },
    ServerSpec {
        id: "html",
        language_id: "html",
        extensions: &["html", "htm"],
        candidates: &[("vscode-html-language-server", &["--stdio"])],
    },
];

fn spec_for_path(path: &Path) -> Option<&'static ServerSpec> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    SPECS.iter().find(|s| s.extensions.iter().any(|e| *e == ext))
}

fn language_id_for_path(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "zig" => "zig",
        "lua" => "lua",
        "cs" => "csharp",
        "css" => "css",
        "scss" => "scss",
        "html" | "htm" => "html",
        "json" => "json",
        _ => spec_for_path(path).map(|s| s.language_id).unwrap_or("plaintext"),
    }
}

pub(crate) fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let p = dir.join(format!("{bin}{ext}"));
            if p.is_file() {
                if !std::fs::metadata(&p).is_ok_and(|m| m.len() > 0) {
                    continue;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if !std::fs::metadata(&p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
                        continue;
                    }
                }
                return Some(p);
            }
        }
    }
    None
}

/// Converts a filesystem path to a valid RFC 8089 `file://` URI (handling Windows drive letters and UNC paths).
pub fn path_to_uri(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let raw = canon.to_string_lossy();
    // Handle Windows UNC extended-length prefix `\\?\UNC\server\share` -> `file://server/share`.
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        let slashed = unc.replace('\\', "/");
        return format!("file://{}", percent_encode_path(&slashed));
    }
    // Strip Windows extended-length prefix `\\?\` when canonicalized.
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let slashed = stripped.replace('\\', "/");
    let encoded = percent_encode_path(&slashed);
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Canonical diagnostic-map key so `file:///E:/a.ts`, `file:///e%3A/a.ts`, and `file:///e:/a.ts`
/// always map to the exact same entry across rust-analyzer, vtsls, tsserver, pyright, and clangd.
fn canonical_uri_key(uri: &str) -> String {
    let p = uri_to_path(uri);
    let s = p.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

/// Converts a `file://` URI back into a local path string.
pub fn uri_to_path(uri: &str) -> PathBuf {
    let rest = uri.strip_prefix("file://").unwrap_or(uri);
    let decoded = percent_decode_path(rest);
    #[cfg(windows)]
    {
        // `/C:/foo/bar` -> `C:/foo/bar`
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[2] == b':' {
            return PathBuf::from(&decoded[1..]);
        }
    }
    PathBuf::from(decoded)
}

fn percent_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn percent_decode_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;
type DiagMap = Arc<Mutex<HashMap<String, (Instant, Vec<Diagnostic>, Option<i32>)>>>;
fn publish(map: &DiagMap, key: String, version: Option<i32>, list: Vec<Diagnostic>) {
    let mut map = map.lock().unwrap();
    if let Some((_, _, Some(existing))) = map.get(&key)
        && version.is_none_or(|v| v < *existing)
    {
        return;
    }
    map.insert(key, (Instant::now(), list, version));
}
/// For each problem in `after`: is it one that was not there `before`?
///
/// A problem is the same one when it says the same thing, wherever it now stands: adding a line
/// above an old error moves it down, and it used to be counted as a new error for that alone.
/// Two problems with the same words are told apart by where they are: one on the same line first,
/// then the nearest.
fn fresh(before: &[Diagnostic], after: &[Diagnostic]) -> Vec<bool> {
    let key = |d: &Diagnostic| (d.severity, d.source.clone(), d.message.clone());
    let mut left: HashMap<(u32, String, String), Vec<u32>> = HashMap::new();
    for b in before {
        left.entry(key(b)).or_default().push(b.line);
    }
    let mut new = vec![true; after.len()];
    for (i, d) in after.iter().enumerate() {
        if let Some(lines) = left.get_mut(&key(d))
            && let Some(at) = lines.iter().position(|l| *l == d.line)
        {
            lines.swap_remove(at);
            new[i] = false;
        }
    }
    for (i, d) in after.iter().enumerate() {
        if !new[i] {
            continue;
        }
        if let Some(lines) = left.get_mut(&key(d))
            && let Some(at) = (0..lines.len()).min_by_key(|n| lines[*n].abs_diff(d.line))
        {
            lines.swap_remove(at);
            new[i] = false;
        }
    }
    new
}

#[derive(Clone, Copy)]
struct SyncedDoc {
    version: i32,
    stamp: Option<(std::time::SystemTime, u64)>,
    content_hash: [u8; 32],
    last_sent_at: Instant,
}

struct LspClient {
    server_id: String,
    program_name: String,
    out: mpsc::UnboundedSender<String>,
    pending: PendingMap,
    diagnostics: DiagMap,
    diag_notify: Arc<tokio::sync::Notify>,
    next_id: std::sync::atomic::AtomicU64,
    /// Whether the server requested `"text"` inside `textDocument/didSave` (default false — saves
    /// up to 4 MB of duplicate JSON IPC per edit!).
    save_include_text: AtomicBool,
    /// Tracks `(version, stamp, content_hash, last_sent_at)` per URI so unchanged read queries skip
    /// I/O while same-tick same-size edits are ALWAYS detected by content hash.
    versions: Mutex<HashMap<String, SyncedDoc>>,
    child: Mutex<Option<tokio::process::Child>>,
    /// Set when nothing more can come from the server: its output ended.
    gone: Arc<AtomicBool>,
}

/// One read from a language server.
enum Frame {
    Message(Value),
    /// Something that could not be read as a message. The next one may be fine.
    Unreadable,
    /// The server's output ended.
    End,
}

impl LspClient {
    fn alive(&self) -> bool {
        !self.out.is_closed() && !self.gone.load(std::sync::atomic::Ordering::Relaxed)
    }
    async fn start(server_id: &str, program: &Path, args: &[&str], root: &Path) -> Result<Arc<Self>, String> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .quiet()
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", program.display()))?;
        let mut stdin = child.stdin.take().ok_or_else(|| "LSP stdin unavailable".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "LSP stdout unavailable".to_string())?;

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let diagnostics: DiagMap = Arc::new(Mutex::new(HashMap::new()));
        let diag_notify = Arc::new(tokio::sync::Notify::new());

        // Writer task
        tokio::spawn(async move {
            while let Some(payload) = out_rx.recv().await {
                let header = format!("Content-Length: {}\r\n\r\n", payload.len());
                if stdin.write_all(header.as_bytes()).await.is_err()
                    || stdin.write_all(payload.as_bytes()).await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });

        // Reader task
        let pending_r = pending.clone();
        let diag_r = diagnostics.clone();
        let notify_r = diag_notify.clone();
        let out_reply = out_tx.clone();
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone_r = gone.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                // One message that cannot be read is passed over. It used to end the reading for
                // good while the server went on running: every question after it waited out its
                // full time and failed, for the rest of the session.
                let msg = match read_lsp_frame(&mut reader).await {
                    Frame::Message(msg) => msg,
                    Frame::Unreadable => continue,
                    Frame::End => break,
                };
                // Response to a client request OR server-to-client request (numeric or string JSON-RPC id).
                if let Some(id_val) = msg.get("id").filter(|v| !v.is_null()) {
                    if msg.get("method").is_none() {
                        if let Some(id) = id_val.as_u64() {
                            if let Some(tx) = pending_r.lock().unwrap().remove(&id) {
                                if let Some(err) = msg.get("error") {
                                    let m = err.get("message").and_then(Value::as_str).unwrap_or("LSP error").to_string();
                                    let _ = tx.send(Err(m));
                                } else {
                                    let _ = tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
                                }
                            }
                        }
                        continue;
                    }
                    // Server-to-client request: reply cleanly so servers (rust-analyzer, vtsls, pyright) never stall.
                    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = if method == "workspace/configuration" {
                        let n = msg.pointer("/params/items").and_then(Value::as_array).map(|a| a.len()).unwrap_or(1);
                        Value::Array(vec![Value::Null; n])
                    } else {
                        Value::Null
                    };
                    let resp = json!({ "jsonrpc": "2.0", "id": id_val, "result": result });
                    let _ = out_reply.send(resp.to_string());
                    continue;
                }

                // Server notification
                if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
                    if let Some(params) = msg.get("params") {
                        if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                            let file_path = uri_to_path(uri).display().to_string();
                            let list: Vec<Diagnostic> = params
                                .get("diagnostics")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|d| {
                                            let message = d.get("message").and_then(Value::as_str)?.trim().to_string();
                                            let line = d.pointer("/range/start/line").and_then(Value::as_u64).unwrap_or(0) as u32 + 1;
                                            let col = d.pointer("/range/start/character").and_then(Value::as_u64).unwrap_or(0) as u32 + 1;
                                            let severity = d.get("severity").and_then(Value::as_u64).unwrap_or(1) as u32;
                                            let source = d.get("source").and_then(Value::as_str).unwrap_or("").to_string();
                                            Some(Diagnostic { path: file_path.clone(), line, col, severity, message, source })
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            publish(&diag_r, canonical_uri_key(uri), params["version"].as_i64().and_then(|n| i32::try_from(n).ok()), list);
                            notify_r.notify_waiters();
                        }
                    }
                }
            }
            // EOF: the server is gone, so the next question starts a new one. Fail any waiting requests immediately.
            gone_r.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut map = pending_r.lock().unwrap();
            for (_, tx) in map.drain() {
                let _ = tx.send(Err("Language server closed.".to_string()));
            }
        });

        let client = Arc::new(Self {
            server_id: server_id.to_string(),
            program_name: program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| server_id.to_string()),
            out: out_tx,
            pending,
            diagnostics,
            diag_notify,
            next_id: std::sync::atomic::AtomicU64::new(1),
            save_include_text: AtomicBool::new(false),
            versions: Mutex::new(HashMap::new()),
            child: Mutex::new(Some(child)),
            gone,
        });

        let root_uri = path_to_uri(root);
        let init_params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": root.file_name().and_then(|n| n.to_str()).unwrap_or("workspace") }],
            "capabilities": {
                "textDocument": {
                    "publishDiagnostics": { "relatedInformation": false, "versionSupport": true },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true }
                },
                "workspace": {
                    "symbol": {}
                }
            }
        });
        let init_resp = client.request("initialize", init_params, Duration::from_secs(12)).await?;
        let include_text = init_resp
            .pointer("/capabilities/textDocumentSync/save/includeText")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        client.save_include_text.store(include_text, Ordering::Relaxed);
        client.notify("initialized", json!({}));
        Ok(client)
    }

    fn notify(&self, method: &str, params: Value) {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let _ = self.out.send(msg.to_string());
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if self.out.send(msg.to_string()).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("Language server is not running.".to_string());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("Language server dropped the request.".to_string()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("Language server timed out on {method}."))
            }
        }
    }

    fn sync_file(&self, path: &Path) -> Result<String, String> {
        self.sync_file_sent(path, false).map(|(uri, _)| uri)
    }

    /// Gives the server the file as it is on disk. When `force_hash` is true (e.g. post-edit
    /// diagnostics or verification), checks content SHA-256 even if `(mtime, len)` collided on the
    /// same filesystem tick (same-length edits like `==` -> `!=`), and emits `didSave` on new files.
    fn sync_file_sent(&self, path: &Path, force_hash: bool) -> Result<(String, bool), String> {
        const MAX_LSP_SYNC_BYTES: u64 = 4 * 1024 * 1024;
        let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        if meta.len() > MAX_LSP_SYNC_BYTES {
            return Err(format!("{} is larger than 4 MB; skipping LSP sync.", path.display()));
        }
        let stamp = meta.modified().ok().map(|m| (m, meta.len()));
        let uri = path_to_uri(path);
        if !force_hash {
            let versions = self.versions.lock().unwrap();
            if let Some(doc) = versions.get(&uri) {
                if stamp.is_some() && doc.stamp == stamp {
                    return Ok((uri, false));
                }
            }
        }
        // Read the way the file tools read: a file in another encoding is still a file the server can check.
        let raw_bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let content_hash: [u8; 32] = Sha256::digest(&raw_bytes).into();
        {
            let mut versions = self.versions.lock().unwrap();
            if let Some(doc) = versions.get_mut(&uri) {
                if doc.content_hash == content_hash {
                    doc.stamp = stamp;
                    return Ok((uri, false));
                }
            }
        }
        let text = crate::textenc::decode(&raw_bytes)
            .map(|(text, _)| text)
            .ok_or_else(|| format!("Could not read {} as text.", path.display()))?;
        let now = Instant::now();
        let include_text = self.save_include_text.load(Ordering::Relaxed);
        let save_params = |u: &str, t: &str| {
            if include_text {
                json!({ "textDocument": { "uri": u }, "text": t })
            } else {
                json!({ "textDocument": { "uri": u } })
            }
        };
        let mut versions = self.versions.lock().unwrap();
        if let Some(doc) = versions.get_mut(&uri) {
            doc.version += 1;
            doc.stamp = stamp;
            doc.content_hash = content_hash;
            doc.last_sent_at = now;
            let v = doc.version;
            drop(versions);
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": v },
                    "contentChanges": [{ "text": text }]
                }),
            );
            self.notify("textDocument/didSave", save_params(&uri, &text));
        } else {
            versions.insert(uri.clone(), SyncedDoc { version: 1, stamp, content_hash, last_sent_at: now });
            drop(versions);
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": language_id_for_path(path),
                        "version": 1,
                        "text": text
                    }
                }),
            );
            if force_hash {
                // Save-triggered servers (e.g. rust-analyzer checkOnSave) need didSave on newly created files too.
                self.notify("textDocument/didSave", save_params(&uri, &text));
            }
        }
        Ok((uri, true))
    }

    fn close_uri(&self, uri: &str) {
        let removed = self.versions.lock().unwrap().remove(uri).is_some();
        self.diagnostics.lock().unwrap().remove(&canonical_uri_key(uri));
        if removed {
            self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri } }));
        }
    }

    /// The server's findings for the file as it was last given to it, waiting up to `wait` for them.
    async fn wait_diagnostics(&self, uri: &str, since: Instant, sent: bool, wait: Duration) -> Option<Vec<Diagnostic>> {
        let expected = self.versions.lock().unwrap().get(uri).map(|d| d.version)?;
        let key = canonical_uri_key(uri);
        let deadline = Instant::now() + wait;
        loop {
            // Register waiter BEFORE checking map so a notification arriving right after unlock is never missed.
            let notified = self.diag_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let map = self.diagnostics.lock().unwrap();
                if let Some((at, list, version)) = map.get(&key) {
                    let current = match version {
                        Some(v) => *v == expected,
                        None => !sent || *at >= since,
                    };
                    if current {
                        return Some(list.clone());
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining.min(Duration::from_millis(250)), notified).await;
        }
        None
    }

    async fn shutdown(&self) {
        let _ = self.request("shutdown", Value::Null, Duration::from_secs(1)).await;
        self.notify("exit", Value::Null);
        let child = self.child.lock().unwrap().take();
        if let Some(mut c) = child {
            if let Some(pid) = c.id() {
                crate::background::kill_tree(pid);
            }
            let _ = c.kill().await;
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                if let Some(pid) = c.id() {
                    crate::background::kill_tree(pid);
                }
                let _ = c.start_kill();
            }
        }
    }
}

async fn read_lsp_frame<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Frame {
    let mut content_length: Option<usize> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bytes, not text: a header line that is not UTF-8 is noise to pass over, not the end.
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return Frame::End,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            // A blank line ends the headers. With no length given it was not a message at all
            // (a server that prints a line of its own to its output does this).
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(len) = content_length else { return Frame::Unreadable };
    // What is too large to be a message cannot be stepped over either: the stream is lost.
    if len > 64 * 1024 * 1024 {
        return Frame::End;
    }
    let mut body = vec![0u8; len];
    if reader.read_exact(&mut body).await.is_err() {
        return Frame::End;
    }
    match serde_json::from_slice(&body) {
        Ok(msg) => Frame::Message(msg),
        Err(_) => Frame::Unreadable,
    }
}

/// Manages lazily-started LSP servers for one workspace session.
async fn probe_server_binary(bin: &str, program: &Path) -> Result<(), String> {
    let flag = if bin == "gopls" { "version" } else { "--version" };
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .quiet()
        .kill_on_drop(true);
    let out = match tokio::time::timeout(Duration::from_secs(2), cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(format!("cannot execute: {e}")),
        Err(_) => return Err("timed out probing --version".to_string()),
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let low = combined.to_ascii_lowercase();
    if low.contains("not installed for the toolchain")
        || low.contains("unknown binary")
        || low.contains("is not recognized as an internal or external command")
    {
        let first = combined.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("binary cannot run");
        return Err(first.chars().take(120).collect());
    }
    if !out.status.success() {
        let first = combined.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        return Err(if first.is_empty() {
            format!("exited with {}", out.status)
        } else {
            first.chars().take(120).collect()
        });
    }
    Ok(())
}

#[derive(Default)]
pub struct LspManager {
    /// What each file had wrong with it before the current task first changed it. `None` is
    /// "not known": the server had not looked at the file and did not answer in time.
    baseline: Mutex<HashMap<String, Option<Vec<Diagnostic>>>>,
    clients: tokio::sync::Mutex<HashMap<String, Arc<LspClient>>>,
    unavailable: tokio::sync::Mutex<HashMap<String, String>>,
    probed_ok: tokio::sync::Mutex<HashSet<PathBuf>>,
    spawn_lock: tokio::sync::Mutex<()>,
}

impl LspManager {
    pub fn new() -> Self {
        Self::default()
    }

    async fn client_for_path(&self, root: &Path, file: &Path) -> Result<Arc<LspClient>, String> {
        let spec = spec_for_path(file).ok_or_else(|| "No language server profile for this file type.".to_string())?;
        {
            let mut clients = self.clients.lock().await;
            if let Some(c) = clients.get(spec.id) {
                if c.alive() {
                    return Ok(c.clone());
                }
                // Evict dead/crashed server so the next query cleanly respawns it once.
                clients.remove(spec.id);
            }
        }
        if let Some(why) = self.unavailable.lock().await.get(spec.id).cloned() {
            return Err(why);
        }
        // Serialize concurrent spawns so parallel tool calls never start duplicate servers for the same language.
        let _spawn_guard = self.spawn_lock.lock().await;
        {
            let mut clients = self.clients.lock().await;
            if let Some(c) = clients.get(spec.id) {
                if c.alive() {
                    return Ok(c.clone());
                }
                clients.remove(spec.id);
            }
        }
        if let Some(why) = self.unavailable.lock().await.get(spec.id).cloned() {
            return Err(why);
        }
        let candidates: Vec<(PathBuf, &str, &[&str])> = spec
            .candidates
            .iter()
            .filter_map(|(bin, args)| find_on_path(bin).map(|p| (p, *bin, *args)))
            .collect();
        if candidates.is_empty() {
            let names: Vec<&str> = spec.candidates.iter().map(|(b, _)| *b).collect();
            let why = format!("No {} language server found on PATH (tried {}).", spec.id, names.join(", "));
            self.unavailable.lock().await.insert(spec.id.to_string(), why.clone());
            return Err(why);
        }
        let mut last_err = String::new();
        for (program, _bin, args) in candidates {
            match LspClient::start(spec.id, &program, args, root).await {
                Ok(client) => {
                    self.clients.lock().await.insert(spec.id.to_string(), client.clone());
                    return Ok(client);
                }
                Err(why) => {
                    last_err = why;
                }
            }
        }
        self.unavailable.lock().await.insert(spec.id.to_string(), last_err.clone());
        Err(last_err)
    }

    /// Automatic post-edit diagnostics: syncs the edited file to its language server (if installed)
    /// and returns a compact formatted diagnostic block when errors or warnings appear.
    /// Notes what is wrong with each file now, before the task changes it for the first time, so
    /// that afterwards the task's own mistakes can be told from what was there already.
    ///
    /// Captures pre-edit diagnostics concurrently across all target files (once per file per task).
    pub async fn baseline(&self, root: &Path, paths: impl Iterator<Item = PathBuf>) {
        let mut todo: Vec<(String, PathBuf)> = Vec::new();
        {
            let map = self.baseline.lock().unwrap();
            let mut seen = HashSet::new();
            for file in paths {
                let key = canonical_uri_key(&path_to_uri(&file));
                if !map.contains_key(&key) && seen.insert(key.clone()) {
                    todo.push((key, file));
                }
            }
        }
        if todo.is_empty() {
            return;
        }
        let results = join_all(todo.into_iter().map(|(key, file)| async move {
            let before = self.problems_now(root, &file).await;
            (key, before)
        }))
        .await;
        let mut map = self.baseline.lock().unwrap();
        for (key, before) in results {
            map.entry(key).or_insert(before);
        }
    }

    async fn problems_now(&self, root: &Path, file: &Path) -> Option<Vec<Diagnostic>> {
        // A file that is about to be created had nothing wrong with it.
        if !file.exists() {
            return Some(Vec::new());
        }
        let client = self.client_for_path(root, file).await.ok()?;
        let since = Instant::now();
        let file_owned = file.to_path_buf();
        let client_c = client.clone();
        let (uri, sent) = tokio::task::spawn_blocking(move || client_c.sync_file_sent(&file_owned, false)).await.ok()?.ok()?;
        client.wait_diagnostics(&uri, since, sent, Duration::from_millis(1500)).await
    }

    pub fn reset_baseline(&self) {
        self.baseline.lock().unwrap().clear();
    }

    /// Notifies active language servers when files are deleted/moved so phantom diagnostics disappear.
    #[allow(dead_code)]
    pub async fn close_deleted(&self, paths: &[PathBuf]) {
        let clients: Vec<Arc<LspClient>> = self.clients.lock().await.values().cloned().collect();
        for p in paths {
            if !p.exists() {
                let uri = path_to_uri(p);
                for c in &clients {
                    c.close_uri(&uri);
                }
            }
        }
    }

    /// The errors in `files` that the current task brought in. Skips deleted files, re-syncs files
    /// changed externally (e.g. via formatters), and guards against stale diagnostics from versionless
    /// servers (`rust-analyzer`, `gopls`, `pyright`, `clangd`) using `last_sent_at`.
    pub async fn new_errors(&self, files: &[PathBuf]) -> Vec<String> {
        let clients: Vec<Arc<LspClient>> = self.clients.lock().await.values().cloned().collect();
        let mut errors = Vec::new();
        for p in files {
            let uri = path_to_uri(p);
            let key = canonical_uri_key(&uri);
            for c in &clients {
                let Some(doc) = c.versions.lock().unwrap().get(&uri).copied() else {
                    continue;
                };
                if doc.stamp.is_some() && !p.exists() {
                    c.close_uri(&uri);
                    continue;
                }
                let Some(before) = self.baseline.lock().unwrap().get(&key).cloned().flatten() else {
                    continue;
                };
                if doc.stamp.is_some() {
                    let p_owned = p.clone();
                    let c_clone = c.clone();
                    let _ = tokio::task::spawn_blocking(move || c_clone.sync_file_sent(&p_owned, true)).await;
                }
                let Some(doc) = c.versions.lock().unwrap().get(&uri).copied() else {
                    continue;
                };
                let map = c.diagnostics.lock().unwrap();
                let Some((at, list, found)) = map.get(&key) else {
                    continue;
                };
                // Findings for an older text version — or published BEFORE our latest content sync
                // on versionless servers — say nothing about the file as it stands now.
                match found {
                    Some(v) if *v != doc.version => continue,
                    None if *at < doc.last_sent_at => continue,
                    _ => {}
                }
                let new = fresh(&before, list);
                for (d, _) in list.iter().zip(&new).filter(|(d, new)| d.severity == 1 && **new).take(15) {
                    errors.push(format!("{}:{} {}", p.display(), d.line, d.message));
                }
            }
        }
        errors
    }

    pub async fn post_edit_diagnostics(&self, root: &Path, file: &Path) -> Option<String> {
        let Ok(client) = self.client_for_path(root, file).await else {
            return None;
        };
        let since = Instant::now();
        let file_owned = file.to_path_buf();
        let client_c = client.clone();
        let (uri, sent) = tokio::task::spawn_blocking(move || client_c.sync_file_sent(&file_owned, true)).await.ok()?.ok()?;
        let Some(diags) = client.wait_diagnostics(&uri, since, sent, Duration::from_millis(1400)).await else {
            return Some("\n\n[LSP status unknown. No diagnostics for this edit version. Use package checks.]".into());
        };
        let before = self.baseline.lock().unwrap().get(&canonical_uri_key(&uri)).cloned().flatten();
        let new = before.as_ref().map(|before| fresh(before, &diags));
        // The model is shown what it has to deal with: the new problems first, then the old ones.
        let mut serious: Vec<(&Diagnostic, Option<bool>)> = diags.iter().enumerate().filter(|(_, d)| d.severity <= 2).map(|(i, d)| (d, new.as_ref().map(|n| n[i]))).collect();
        if serious.is_empty() {
            return None;
        }
        serious.sort_by_key(|(d, new)| (*new == Some(false), d.severity, d.line));
        let rel = crate::tools::display_path(root, file);
        let brought = serious.iter().filter(|(_, new)| *new == Some(true)).count();
        let count = match new {
            Some(_) if brought == 0 => format!("{} issue{}, none of them new: all were there before this task's edits", serious.len(), if serious.len() == 1 { "" } else { "s" }),
            Some(_) => format!("{} issue{}, {brought} new", serious.len(), if serious.len() == 1 { "" } else { "s" }),
            None => format!("{} issue{}; which of them were there before this task's edits is not known", serious.len(), if serious.len() == 1 { "" } else { "s" }),
        };
        let mut out = format!("\n\n[LSP diagnostics for {rel} ({count})]\n");
        for (d, new) in serious.iter().take(15) {
            let src = if d.source.is_empty() { String::new() } else { format!(" · {}", d.source) };
            let label = match new {
                Some(true) => "new ",
                Some(false) => "pre-existing ",
                None => "",
            };
            out.push_str(&format!("- {}:{} [{label}{}{src}] {}\n", d.line, d.col, d.severity_label(), d.message));
        }
        if serious.len() > 15 {
            out.push_str(&format!("... (+{} more)\n", serious.len() - 15));
        }
        Some(out)
    }

    /// Collects all current diagnostics across active language servers (for `@diagnostics` and `lsp` tool).
    pub async fn all_diagnostics(&self, root: &Path) -> Vec<Diagnostic> {
        let clients: Vec<Arc<LspClient>> = self.clients.lock().await.values().cloned().collect();
        let mut out = Vec::new();
        for c in clients {
            let map = c.diagnostics.lock().unwrap();
            for (_, list, _) in map.values() {
                for d in list {
                    let mut item = d.clone();
                    item.path = crate::tools::display_path(root, Path::new(&d.path));
                    out.push(item);
                }
            }
        }
        out.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.path.cmp(&b.path)).then_with(|| a.line.cmp(&b.line)));
        out
    }

    /// Executes one `lsp` tool action cleanly, falling back to structural outline when no LSP is installed.
    pub async fn run_tool(&self, root: &Path, args: &Value) -> (bool, String) {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("status").trim().to_ascii_lowercase();
        let path_str = args.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let line_1 = args.get("line").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
        let col_1 = args.get("character").or_else(|| args.get("col")).and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
        let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();

        match action.as_str() {
            "status" => (true, self.status_report().await),
            "diagnostics" => {
                if let Some(ps) = path_str {
                    let file = crate::tools::resolve(root, ps);
                    if !crate::tools::inside(root, &file) {
                        return (false, format!("Refused to inspect \"{ps}\": outside workspace root."));
                    }
                    match self.client_for_path(root, &file).await {
                        Ok(c) => {
                            let since = Instant::now();
                            if let Ok((uri, sent)) = c.sync_file_sent(&file, false) {
                                let Some(diags) = c.wait_diagnostics(&uri, since, sent, Duration::from_secs(2)).await else {
                                    return (false, "Diagnostics unknown. Server timed out or omitted the current document version.".into());
                                };
                                if diags.is_empty() {
                                    return (true, format!("No LSP diagnostics for {} ({}).", crate::tools::display_path(root, &file), c.program_name));
                                }
                                let mut out = format!("LSP diagnostics for {} ({}):\n", crate::tools::display_path(root, &file), c.program_name);
                                for d in diags.iter().take(40) {
                                    let src = if d.source.is_empty() { String::new() } else { format!(" · {}", d.source) };
                                    out.push_str(&format!("- {}:{} [{}{src}] {}\n", d.line, d.col, d.severity_label(), d.message));
                                }
                                return (true, out);
                            }
                            (false, format!("Could not read {}.", file.display()))
                        }
                        Err(why) => (false, why),
                    }
                } else {
                    let all = self.all_diagnostics(root).await;
                    if all.is_empty() {
                        return (true, "No diagnostics reported by active language servers. Pass `path` to analyze a specific file.".to_string());
                    }
                    let mut out = format!("Workspace diagnostics ({}):\n", all.len());
                    for d in all.iter().take(50) {
                        out.push_str(&format!("- {}:{}:{} [{}] {}\n", d.path, d.line, d.col, d.severity_label(), d.message));
                    }
                    (true, out)
                }
            }
            "symbols" | "outline" => {
                let Some(ps) = path_str else {
                    return (false, "Pass `path` to inspect document symbols.".to_string());
                };
                let file = crate::tools::resolve(root, ps);
                if !crate::tools::inside(root, &file) {
                    return (false, format!("Refused to inspect \"{ps}\": outside workspace root."));
                }
                if let Ok(c) = self.client_for_path(root, &file).await {
                    if let Ok(uri) = c.sync_file(&file) {
                        if let Ok(val) = c.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": uri } }), Duration::from_secs(5)).await {
                            let syms = flatten_lsp_symbols(&val);
                            if !syms.is_empty() {
                                return (true, format_symbols(&crate::tools::display_path(root, &file), &syms, &c.program_name));
                            }
                        }
                    }
                }
                // Zero-dependency structural fallback offloaded to blocking pool so Tokio workers never stall.
                let file_owned = file.clone();
                let disp = crate::tools::display_path(root, &file);
                match tokio::task::spawn_blocking(move || extract_structural_symbols(&file_owned))
                    .await
                    .unwrap_or_else(|e| Err(format!("Outline failed: {e}")))
                {
                    Ok(syms) if !syms.is_empty() => (true, format_symbols(&disp, &syms, "built-in outline")),
                    Ok(_) => (true, format!("No symbols found in {disp}.")),
                    Err(e) => (false, e),
                }
            }
            "workspace_symbols" => {
                if query.is_empty() {
                    return (false, "Pass `query` (a symbol name or prefix) for workspace_symbols.".to_string());
                }
                let clients: Vec<Arc<LspClient>> = self.clients.lock().await.values().cloned().collect();
                let mut lines = Vec::new();
                for c in clients {
                    if let Ok(val) = c.request("workspace/symbol", json!({ "query": query }), Duration::from_secs(5)).await {
                        if let Some(arr) = val.as_array() {
                            for item in arr.iter().take(30) {
                                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                                let kind = symbol_kind_name(item.get("kind").and_then(Value::as_u64).unwrap_or(0));
                                let uri = item.pointer("/location/uri").and_then(Value::as_str).unwrap_or("");
                                let line = item.pointer("/location/range/start/line").and_then(Value::as_u64).unwrap_or(0) + 1;
                                if !name.is_empty() && !uri.is_empty() {
                                    let rel = crate::tools::display_path(root, &uri_to_path(uri));
                                    lines.push(format!("- {kind} `{name}`  ({rel}:{line})"));
                                }
                            }
                        }
                    }
                }
                if lines.is_empty() {
                    let root_owned = root.to_path_buf();
                    let query_owned = query.to_string();
                    let fallback = tokio::task::spawn_blocking(move || search_workspace_symbols_fallback(&root_owned, &query_owned, 25))
                        .await
                        .unwrap_or_default();
                    if fallback.is_empty() {
                        return (true, format!("No symbols matching \"{query}\"."));
                    }
                    return (true, format!("Symbols matching \"{query}\" (built-in structural search):\n{}", fallback.join("\n")));
                }
                (true, format!("Workspace symbols matching \"{query}\":\n{}", lines.join("\n")))
            }
            "definition" | "references" | "hover" => {
                let Some(ps) = path_str else {
                    return (false, format!("Pass `path`, `line`, and `character` for `{action}`."));
                };
                let file = crate::tools::resolve(root, ps);
                if !crate::tools::inside(root, &file) {
                    return (false, format!("Refused to inspect \"{ps}\": outside workspace root."));
                }
                let c = match self.client_for_path(root, &file).await {
                    Ok(c) => c,
                    Err(why) => {
                        // Zero-binary structural + grep fallback so `definition` and `references` still
                        // work cleanly on unfamiliar repos when no external LSP server is installed.
                        if matches!(action.as_str(), "definition" | "references") {
                            let root_owned = root.to_path_buf();
                            let file_owned = file.clone();
                            let act_owned = action.clone();
                            let fb = tokio::task::spawn_blocking(move || {
                                fallback_def_or_refs(&root_owned, &file_owned, line_1, col_1, &act_owned)
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some(res) = fb {
                                return (true, res);
                            }
                        }
                        return (false, why);
                    }
                };
                let uri = match c.sync_file(&file) {
                    Ok(u) => u,
                    Err(e) => return (false, e),
                };
                let pos = json!({ "line": line_1 - 1, "character": col_1 - 1 });
                // A server that is still reading the project, or that times out, answers "nothing".
                // The built-in search is asked then, as it is when there is no server at all:
                // "No definition found" used to be the whole answer, for a name that is plainly there.
                let built_in = |root: &Path, file: &Path, action: &str| {
                    let (root, file, action) = (root.to_path_buf(), file.to_path_buf(), action.to_string());
                    async move { tokio::task::spawn_blocking(move || fallback_def_or_refs(&root, &file, line_1, col_1, &action)).await.ok().flatten() }
                };
                match action.as_str() {
                    "definition" | "references" => {
                        let (method, params, wait, none) = if action == "definition" {
                            ("textDocument/definition", json!({ "textDocument": { "uri": uri }, "position": pos }), 6, "No definition found.")
                        } else {
                            ("textDocument/references", json!({ "textDocument": { "uri": uri }, "position": pos, "context": { "includeDeclaration": true } }), 8, "No references found.")
                        };
                        match c.request(method, params, Duration::from_secs(wait)).await {
                            Ok(val) if !no_locations(&val) => (true, format_locations(root, &val, none)),
                            answer => match built_in(root, &file, &action).await {
                                Some(found) => (true, format!("{found}\n(The {} language server gave no answer for this position; this is from the built-in search, which goes by name.)", c.program_name)),
                                None => match answer {
                                    Ok(_) => (true, none.to_string()),
                                    Err(e) => (false, e),
                                },
                            },
                        }
                    }
                    "hover" => match c.request("textDocument/hover", json!({ "textDocument": { "uri": uri }, "position": pos }), Duration::from_secs(6)).await {
                        Ok(val) => (true, format_hover(&val)),
                        Err(e) => (false, e),
                    },
                    _ => unreachable!(),
                }
            }
            other => (false, format!("Unknown lsp action \"{other}\". Use: diagnostics, definition, references, hover, symbols, workspace_symbols, status.")),
        }
    }

    /// Structured server detection + active diagnostics snapshot for the Desktop Workspace Inspector.
    #[allow(dead_code)]
    pub fn detected_servers_json() -> Vec<Value> {
        let mut out = Vec::new();
        for spec in SPECS {
            if let Some((found, bin)) = spec.candidates.iter().find_map(|(b, _)| find_on_path(b).map(|p| (p, *b))) {
                out.push(json!({
                    "id": spec.id,
                    "program": bin,
                    "path": found.display().to_string(),
                    "status": "ready",
                }));
            }
        }
        out
    }

    /// Structured snapshot combining active & detected servers plus current diagnostics.
    async fn find_runnable_candidate(&self, spec: &ServerSpec) -> Option<Result<(&'static str, PathBuf), (&'static str, PathBuf, String)>> {
        let mut last_err = None;
        for (bin, _) in spec.candidates {
            let Some(found) = find_on_path(bin) else { continue };
            if self.probed_ok.lock().await.contains(&found) {
                return Some(Ok((*bin, found)));
            }
            match probe_server_binary(bin, &found).await {
                Ok(()) => {
                    self.probed_ok.lock().await.insert(found.clone());
                    return Some(Ok((*bin, found)));
                }
                Err(why) => {
                    last_err = Some((*bin, found, why));
                }
            }
        }
        last_err.map(Err)
    }

    #[allow(dead_code)]
    pub async fn snapshot(&self, root: &Path) -> Value {
        let mut servers = Vec::new();
        for spec in SPECS {
            let active_client = {
                let mut active = self.clients.lock().await;
                if let Some(c) = active.get(spec.id) {
                    if c.alive() {
                        Some(c.clone())
                    } else {
                        active.remove(spec.id);
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(c) = active_client {
                let diag_count: usize = c.diagnostics.lock().unwrap().values().map(|(_, v, _)| v.len()).sum();
                servers.push(json!({
                    "id": c.server_id,
                    "program": c.program_name,
                    "status": "active",
                    "diag_count": diag_count,
                }));
                continue;
            }
            if let Some(why) = self.unavailable.lock().await.get(spec.id).cloned() {
                if let Some((found, bin)) = spec.candidates.iter().find_map(|(b, _)| find_on_path(b).map(|p| (p, *b))) {
                    servers.push(json!({
                        "id": spec.id,
                        "program": bin,
                        "path": found.display().to_string(),
                        "status": "unavailable",
                        "error": why,
                        "diag_count": 0,
                    }));
                }
                continue;
            }
            match self.find_runnable_candidate(spec).await {
                Some(Ok((bin, found))) => {
                    servers.push(json!({
                        "id": spec.id,
                        "program": bin,
                        "path": found.display().to_string(),
                        "status": "ready",
                        "diag_count": 0,
                    }));
                }
                Some(Err((bin, found, why))) => {
                    self.unavailable.lock().await.insert(spec.id.to_string(), why.clone());
                    servers.push(json!({
                        "id": spec.id,
                        "program": bin,
                        "path": found.display().to_string(),
                        "status": "unavailable",
                        "error": why,
                        "diag_count": 0,
                    }));
                }
                None => {}
            }
        }
        let diagnostics = self.all_diagnostics(root).await;
        json!({
            "servers": servers,
            "diagnostics": diagnostics,
        })
    }

    pub async fn status_report(&self) -> String {
        let mut lines = Vec::new();
        lines.push("Language Servers (LSP):".to_string());
        for spec in SPECS {
            let active_client = {
                let mut active = self.clients.lock().await;
                if let Some(c) = active.get(spec.id) {
                    if c.alive() {
                        Some(c.clone())
                    } else {
                        active.remove(spec.id);
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(c) = active_client {
                let diag_count: usize = c.diagnostics.lock().unwrap().values().map(|(_, v,_)| v.len()).sum();
                lines.push(format!("  [ACTIVE]    {:<12} {} ({} cached diagnostic{})", c.server_id, c.program_name, diag_count, if diag_count == 1 { "" } else { "s" }));
                continue;
            }
            if let Some(why) = self.unavailable.lock().await.get(spec.id).cloned() {
                if let Some((found, _)) = spec.candidates.iter().find_map(|(b, _)| find_on_path(b).map(|p| (p, *b))) {
                    lines.push(format!("  [UNAVAILABLE] {:<10} {} ({why})", spec.id, found.display()));
                }
                continue;
            }
            match self.find_runnable_candidate(spec).await {
                Some(Ok((_, found))) => {
                    lines.push(format!("  [READY]     {:<12} {} (starts automatically on edit/query)", spec.id, found.display()));
                }
                Some(Err((_, found, why))) => {
                    self.unavailable.lock().await.insert(spec.id.to_string(), why.clone());
                    lines.push(format!("  [UNAVAILABLE] {:<10} {} ({why})", spec.id, found.display()));
                }
                None => {}
            }
        }
        if lines.len() == 1 {
            lines.push("  No language servers found on PATH. Built-in structural `symbols` outline is always active.".to_string());
            lines.push("  Install e.g. rust-analyzer, typescript-language-server, basedpyright, gopls, or clangd for live compiler diagnostics.".to_string());
        }
        lines.join("\n")
    }

    pub async fn shutdown(&self) {
        let mut map = self.clients.lock().await;
        for (_, c) in map.drain() {
            c.shutdown().await;
        }
    }
}

fn symbol_kind_name(k: u64) -> &'static str {
    match k {
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "fn",
        13 => "var",
        14 => "const",
        23 => "struct",
        26 => "type",
        _ => "symbol",
    }
}

fn flatten_lsp_symbols(val: &Value) -> Vec<CodeSymbol> {
    fn walk(arr: &[Value], prefix: &str, out: &mut Vec<CodeSymbol>) {
        for item in arr {
            let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
            let kind = symbol_kind_name(item.get("kind").and_then(Value::as_u64).unwrap_or(0)).to_string();
            let line = item
                .pointer("/selectionRange/start/line")
                .or_else(|| item.pointer("/range/start/line"))
                .or_else(|| item.pointer("/location/range/start/line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
                + 1;
            let detail = item.get("detail").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let full = if prefix.is_empty() { name.to_string() } else { format!("{prefix}::{name}") };
            out.push(CodeSymbol { name: full.clone(), kind, line, detail });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, &full, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(arr) = val.as_array() {
        walk(arr, "", &mut out);
    }
    out
}

fn format_symbols(path_label: &str, syms: &[CodeSymbol], source: &str) -> String {
    let mut out = format!("Symbols in {path_label} ({source}, {} total):\n", syms.len());
    for s in syms.iter().take(120) {
        let det = if s.detail.is_empty() { String::new() } else { format!(" — {}", crate::tools::clip(&s.detail, 80)) };
        out.push_str(&format!("  L{:<4} {:<10} {}{}\n", s.line, s.kind, s.name, det));
    }
    if syms.len() > 120 {
        out.push_str(&format!("  ... (+{} more)\n", syms.len() - 120));
    }
    out
}

fn format_locations(root: &Path, val: &Value, empty_msg: &str) -> String {
    let mut locs: Vec<(String, u32, u32)> = Vec::new();
    let push_one = |item: &Value, out: &mut Vec<(String, u32, u32)>| {
        let uri = item.get("uri").or_else(|| item.get("targetUri")).and_then(Value::as_str);
        let range = item.get("range").or_else(|| item.get("targetSelectionRange")).or_else(|| item.get("targetRange"));
        if let (Some(u), Some(r)) = (uri, range) {
            let line = r.pointer("/start/line").and_then(Value::as_u64).unwrap_or(0) as u32 + 1;
            let col = r.pointer("/start/character").and_then(Value::as_u64).unwrap_or(0) as u32 + 1;
            out.push((crate::tools::display_path(root, &uri_to_path(u)), line, col));
        }
    };
    if let Some(arr) = val.as_array() {
        for item in arr {
            push_one(item, &mut locs);
        }
    } else if val.is_object() {
        push_one(val, &mut locs);
    }
    if locs.is_empty() {
        return empty_msg.to_string();
    }
    locs.sort();
    locs.dedup();
    let mut out = format!("Found {} location{}:\n", locs.len(), if locs.len() == 1 { "" } else { "s" });
    // Each place comes with the line that is there, so the answer can be used without opening
    // every file it names.
    let mut texts: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for (p, l, c) in locs.iter().take(40) {
        let lines = texts.entry(p.clone()).or_insert_with(|| {
            let path = crate::tools::resolve(root, p);
            let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= 4 * 1024 * 1024);
            small.then(|| std::fs::read(&path).ok()).flatten().and_then(|bytes| crate::textenc::decode(&bytes)).map(|(text, _)| text.lines().map(str::to_string).collect())
        });
        match lines.as_ref().and_then(|lines| lines.get(*l as usize - 1)).map(|line| line.trim()).filter(|line| !line.is_empty()) {
            Some(line) => out.push_str(&format!("- {p}:{l}:{c}  {}\n", crate::tools::clip(line, 160))),
            None => out.push_str(&format!("- {p}:{l}:{c}\n")),
        }
    }
    if locs.len() > 40 {
        out.push_str(&format!("... (+{} more)\n", locs.len() - 40));
    }
    out
}

/// Whether a language server's answer to "where is it" names no place at all.
fn no_locations(val: &Value) -> bool {
    val.is_null() || val.as_array().is_some_and(|a| a.is_empty())
}

fn format_hover(val: &Value) -> String {
    let Some(contents) = val.get("contents") else {
        return "No hover information at this position.".to_string();
    };
    let text = match contents {
        Value::String(s) => s.clone(),
        Value::Object(map) => map.get("value").and_then(Value::as_str).unwrap_or("").to_string(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|x| x.as_str().or_else(|| x.get("value").and_then(Value::as_str)))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    };
    if text.trim().is_empty() {
        "No hover information at this position.".to_string()
    } else {
        crate::tools::clip(text.trim(), 2400)
    }
}

/// Zero-dependency structural symbol extractor for Rust, TS/JS, Python, Go, C/C++/C#, Java, CSS, Markdown.
/// Guarantees instant code-outline & `@symbol:` support even with zero language servers installed.
const FALLBACK_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

pub fn extract_structural_symbols(path: &Path) -> Result<Vec<CodeSymbol>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if meta.len() > FALLBACK_MAX_FILE_BYTES {
        return Err(format!("Skipped {} (file exceeds 4 MB outline cap).", path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let Some((text, _)) = crate::textenc::decode(&bytes) else {
        return Ok(Vec::new());
    };
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    Ok(extract_symbols_from_text(&ext, &text))
}

pub fn extract_symbols_from_text(ext: &str, text: &str) -> Vec<CodeSymbol> {
    // A function first, with whatever stands before `fn`: `pub const fn new`, `pub(crate) async
    // unsafe fn`, `extern "C" fn`. Looked for before the other items, or `const fn new` is taken
    // for a constant called `fn`.
    static RUST_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:(?:const|async|unsafe)\s+)*(?:extern\s+(?:"[^"]*"\s+)?)?(fn)\s+([A-Za-z_][A-Za-z0-9_]*)"#).unwrap()
    });
    // The name ends where the name ends: `const MAX: usize` is `MAX`, not `MAX:`. `static mut X` is `X`.
    static RUST_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(struct|enum|union|trait|type|const|static|mod)\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RUST_MACRO_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap());
    static TS_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(function|class|interface|type|enum|namespace)\s*\*?\s*([A-Za-z_$][A-Za-z0-9_$]*)").unwrap()
    });
    // `module.exports = function main() {`, `exports.run = async (x) => {`, `const f = function () {`.
    static JS_ASSIGNED_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:(?:export\s+)?(?:const|let|var)\s+|(?:module\.)?exports\.)([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?function\b|^\s*module\.exports\s*=\s*(?:async\s+)?function\s*\*?\s*([A-Za-z_$][A-Za-z0-9_$]*)|^\s*(?:module\.)?exports\.([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>").unwrap()
    });
    static TS_CONST_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export\s+)?(const|let)\s+([A-Za-z_$][A-Za-z0-9_$]*)(?:\s*:\s*[^=]+)?\s*=\s*(?:async\s+)?(?:<[^>]*>\s*)?(?:\([^)]*\)(?:\s*:\s*[^=;]+)?|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>").unwrap()
    });
    static SQL_DDL_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)^\s*create\s+(?:or\s+replace\s+)?(?:temp(?:orary)?\s+|materialized\s+|unique\s+)?(table|view|function|procedure|trigger|index|type|schema)\s+(?:if\s+not\s+exists\s+)?(?:["`\[]?[A-Za-z_][A-Za-z0-9_]*["`\]]?\.)?["`\[]?([A-Za-z_][A-Za-z0-9_]*)["`\]]?"#).unwrap()
    });
    // Keep local values out of the outline. Check arrows first so they retain their function kind.
    static TS_EXPORT_BINDING_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*export\s+(?:declare\s+)?(const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:[:=,;]|$)").unwrap()
    });
    static TS_METHOD_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s{2,}(?:public\s+|private\s+|protected\s+|static\s+|readonly\s+|override\s+|async\s+|get\s+|set\s+)*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:<[^>]*>)?\s*\([^;]*\)\s*(?::\s*[^\{]+)?\{").unwrap()
    });
    static PY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:async\s+)?(def|class)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static GO_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(func|type)\s+(?:\([^)]+\)\s+)?([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static C_JAVA_TYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export|public|private|protected|internal|fileprivate|static|final|abstract|virtual|override|async|sealed|data|open|partial|inner|value|\s)*(class|struct|interface|enum|record|trait|module|protocol|object|extension|actor|namespace|union)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    // `def self.build` (Ruby) is `build`, `fun <T> List<T>.second()` (Kotlin) is `second`, `local function f` (Lua).
    static OTHER_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:pub\s+|export\s+|public\s+|private\s+|protected\s+|internal\s+|fileprivate\s+|static\s+|async\s+|override\s+|suspend\s+|abstract\s+|final\s+|open\s+|inline\s+|local\s+|mutating\s+|class\s+)*(?:def|defp|defmacro|fun|func|function|fn)\s+(?:<[^>]*>\s*)?(?:self\.|[A-Za-z_][A-Za-z0-9_<>?,]*[.:])?([A-Za-z_][A-Za-z0-9_?!]*)").unwrap()
    });
    // `void Foo::bar(int x) {` is `bar`.
    static C_LIKE_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|static|inline|virtual|override|extern|constexpr|async|final|abstract|synchronized|unsafe)\s+)*(?:[A-Za-z_][A-Za-z0-9_:<>?*\[\]\s&,.]+?)[\s*&]+(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Za-z_~][A-Za-z0-9_]*)\s*\([^;]*\)\s*(?:const\s*)?(?:noexcept\s*)?(?:override\s*)?(?:throws\s+[^{]+)?\{").unwrap()
    });
    static MD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,4})\s+(.+)$").unwrap());

    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let is_c_style_comments = !matches!(ext, "py" | "pyi" | "md" | "markdown" | "rb" | "lua" | "ex" | "exs");
    let mut in_block_comment = false;
    let mut in_py_triple: Option<&'static str> = None;
    let mut in_sfc_script = !matches!(ext, "vue" | "svelte" | "astro");
    let mut astro_fence_open = false;
    for (idx, line) in lines.iter().copied().enumerate() {
        let line_no = (idx + 1) as u32;
        let trimmed = line.trim();
        // SFC handling: only extract TS/JS symbols from `<script>` in `.vue`/`.svelte` or `---` frontmatter in `.astro`.
        if matches!(ext, "vue" | "svelte") {
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("<script") {
                in_sfc_script = true;
                continue;
            }
            if low.starts_with("</script") {
                in_sfc_script = false;
                continue;
            }
            if !in_sfc_script {
                continue;
            }
        } else if ext == "astro" {
            if trimmed == "---" {
                astro_fence_open = !astro_fence_open;
                in_sfc_script = astro_fence_open;
                continue;
            }
            if !in_sfc_script {
                continue;
            }
        }
        // Skip multiline `/* ... */` comments and Python triple-quoted docstrings/strings so
        // commented-out or string-embedded signatures never pollute the symbol outline.
        if is_c_style_comments {
            if in_block_comment {
                if trimmed.contains("*/") {
                    in_block_comment = false;
                }
                continue;
            }
            if trimmed.starts_with("/*") {
                if !trimmed[2..].contains("*/") {
                    in_block_comment = true;
                }
                continue;
            }
            if trimmed.starts_with("//") || (ext == "sql" && trimmed.starts_with("--")) {
                continue;
            }
        } else if matches!(ext, "py" | "pyi") {
            if let Some(delim) = in_py_triple {
                if trimmed.contains(delim) {
                    in_py_triple = None;
                }
                continue;
            }
            if trimmed.starts_with('#') {
                continue;
            }
            for delim in ["\"\"\"", "'''"] {
                let count = trimmed.matches(delim).count();
                if count % 2 == 1 {
                    in_py_triple = Some(delim);
                    break;
                }
            }
            if in_py_triple.is_some() && (trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''")) {
                continue;
            }
        }
        match ext {
            "rs" => {
                if let Some(c) = RUST_FN_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = RUST_RE.captures(line) {
                    // `const _: () = ...` names nothing.
                    if &c[2] != "_" {
                        out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                    }
                } else if let Some(c) = RUST_MACRO_RE.captures(line) {
                    out.push(CodeSymbol { kind: "macro".to_string(), name: c[1].to_string(), line: line_no, detail: String::new() });
                } else if let Some(name) = rust_impl_target(line) {
                    out.push(CodeSymbol { kind: "impl".to_string(), name, line: line_no, detail: String::new() });
                }
            }
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" | "astro" => {
                if let Some(c) = TS_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = TS_CONST_FN_RE.captures(line) {
                    out.push(CodeSymbol { kind: "fn".to_string(), name: c[2].to_string(), line: line_no, detail: c[1].to_string() });
                } else if let Some(name) = JS_ASSIGNED_FN_RE.captures(line).and_then(|c| c.get(1).or(c.get(2)).or(c.get(3))) {
                    out.push(CodeSymbol { kind: "fn".to_string(), name: name.as_str().to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = TS_EXPORT_BINDING_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = TS_METHOD_RE.captures(line) {
                    let name = &c[1];
                    if !matches!(name, "if" | "for" | "while" | "switch" | "catch" | "return" | "constructor") {
                        out.push(CodeSymbol { kind: "method".to_string(), name: name.to_string(), line: line_no, detail: String::new() });
                    }
                }
            }
            "py" | "pyi" => {
                if let Some(c) = PY_RE.captures(line) {
                    let kind = if &c[1] == "def" { "fn" } else { "class" };
                    out.push(CodeSymbol { kind: kind.to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                }
            }
            "go" => {
                if let Some(c) = GO_RE.captures(line) {
                    let kind = if &c[1] == "func" { "fn" } else { "type" };
                    out.push(CodeSymbol { kind: kind.to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                }
            }
            "sql" => {
                if let Some(c) = SQL_DDL_RE.captures(line) {
                    out.push(CodeSymbol {
                        kind: c[1].to_ascii_lowercase(),
                        name: c[2].to_string(),
                        line: line_no,
                        detail: String::new(),
                    });
                }
            }
            "md" | "markdown" => {
                if let Some(c) = MD_RE.captures(line) {
                    out.push(CodeSymbol { kind: format!("h{}", c[1].len()), name: c[2].trim().to_string(), line: line_no, detail: String::new() });
                }
            }
            _ => {
                // C, C++ and C# put the opening brace on the line after the signature as often as
                // not. Such a signature is read as if the brace were on its own line.
                let joined;
                let trimmed = line.trim_end();
                let line = if (trimmed.ends_with(')') || trimmed.ends_with(") const") || trimmed.ends_with(") override") || trimmed.ends_with(") noexcept")) && lines.get(idx + 1).is_some_and(|next| next.trim_start().starts_with('{')) {
                    joined = format!("{trimmed} {{");
                    joined.as_str()
                } else {
                    line
                };
                let start = line.trim_start();
                if let Some(c) = C_JAVA_TYPE_RE.captures(line) {
                    // Reject C/C++ variable declarations like `struct Node *head = NULL;` or `enum Mode m;`.
                    let kind = &c[1];
                    let is_c_var = matches!(kind, "struct" | "enum" | "union")
                        && !trimmed.contains('{')
                        && (trimmed.contains('=')
                            || (trimmed.ends_with(';')
                                && c.get(2).is_some_and(|m| !trimmed[m.end()..].trim().trim_end_matches(';').trim().is_empty())));
                    if !is_c_var {
                        out.push(CodeSymbol { kind: kind.to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                    }
                } else if let Some(c) = OTHER_FN_RE.captures(line) {
                    out.push(CodeSymbol { kind: "fn".to_string(), name: c[1].to_string(), line: line_no, detail: String::new() });
                } else if ["else", "return", "throw", "new ", "case ", "do ", "}", "using ", "await ", "yield "].iter().any(|kw| start.starts_with(kw)) {
                    // `else if (x) {` and `return f(x) {` are statements, not functions called `if` and `f`.
                } else if let Some(c) = C_LIKE_FN_RE.captures(line) {
                    let name = &c[1];
                    if !matches!(name, "if" | "for" | "foreach" | "while" | "switch" | "catch" | "return" | "sizeof" | "lock" | "using" | "when" | "synchronized") {
                        out.push(CodeSymbol { kind: "fn".to_string(), name: name.to_string(), line: line_no, detail: String::new() });
                    }
                }
            }
        }
    }
    out
}

/// The type an `impl` line is for: `Wrapper` in `impl<T: Into<String>> From<T> for Wrapper<T> {`.
/// Written by hand because the part in `<...>` nests, which a regular expression cannot follow.
fn rust_impl_target(line: &str) -> Option<String> {
    let rest = line.trim_start();
    let rest = rest.strip_prefix("unsafe ").map(str::trim_start).unwrap_or(rest);
    let rest = rest.strip_prefix("impl")?;
    if !rest.starts_with([' ', '<', '\t']) {
        return None;
    }
    // Step over the generic parameters right after `impl`, however deep they nest.
    let rest = rest.trim_start();
    let rest = if rest.starts_with('<') {
        let mut depth = 0i32;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                // `->` in `Fn(u8) -> u8` closes nothing.
                '>' if i > 0 && rest.as_bytes()[i - 1] == b'-' => {}
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        &rest[end?..]
    } else {
        rest
    };
    let head = rest.split('{').next().unwrap_or(rest);
    let head = head.split(" where ").next().unwrap_or(head);
    // With a trait, the type is what follows `for`.
    let target = head.rsplit_once(" for ").map(|(_, t)| t).unwrap_or(head).trim().trim_start_matches(['&', '*']).trim_start_matches("mut ").trim_start_matches("dyn ");
    let name: String = target.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':').collect();
    let name = name.trim_end_matches(':');
    (!name.is_empty() && !name.starts_with(char::is_numeric)).then(|| name.to_string())
}

fn ident_at(text: &str, line_1: u32, col_1: u32) -> Option<String> {
    let line = text.lines().nth(line_1.saturating_sub(1) as usize)?;
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut idx = (col_1.saturating_sub(1) as usize).min(chars.len() - 1);
    let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if !is_id(chars[idx]) && idx > 0 && is_id(chars[idx - 1]) {
        idx -= 1;
    }
    if !is_id(chars[idx]) {
        return None;
    }
    let mut start = idx;
    while start > 0 && is_id(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_id(chars[end]) {
        end += 1;
    }
    let ident: String = chars[start..end].iter().collect();
    (ident.len() >= 2).then_some(ident)
}

fn fallback_def_or_refs(root: &Path, file: &Path, line_1: u32, col_1: u32, action: &str) -> Option<String> {
    let content = std::fs::read_to_string(file).ok()?;
    let ident = ident_at(&content, line_1, col_1)?;
    if action == "definition" {
        let mut defs = Vec::new();
        // Check current file first, then workspace structural symbols.
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        for s in extract_symbols_from_text(&ext, &content) {
            if s.name == ident {
                defs.push(format!("{}:{} [{}] {}", crate::tools::display_path(root, file), s.line, s.kind, s.name));
            }
        }
        if defs.is_empty() {
            for (rel, s) in scan_workspace_symbols(root, &ident, true, 15) {
                defs.push(format!("{rel}:{} [{}] {}", s.line, s.kind, s.name));
            }
        }
        if defs.is_empty() {
            return Some(format!("No structural definition found for `{ident}` (no LSP server installed)."));
        }
        return Some(format!("Definitions of `{ident}` (built-in structural search):\n{}", defs.join("\n")));
    }
    // `references`: parallel word-boundary scan across .gitignore-filtered text files with raw-byte prefilter.
    let re = Regex::new(&format!(r"\b{}\b", regex::escape(&ident))).ok()?;
    let byte_re = regex::bytes::Regex::new(&format!(r"\b{}\b", regex::escape(&ident))).ok()?;
    let hits_shared: Arc<Mutex<Vec<(String, usize, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let hit_count = Arc::new(AtomicUsize::new(0));
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .max_depth(Some(8))
        .max_filesize(Some(FALLBACK_MAX_FILE_BYTES))
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !matches!(n.as_ref(), ".git" | "node_modules" | "target" | ".next" | "dist" | "build" | "__pycache__" | ".venv" | "venv" | "coverage" | ".cache")
        })
        .build_parallel();
    walker.run(|| {
        let re = re.clone();
        let byte_re = byte_re.clone();
        let hits_shared = Arc::clone(&hits_shared);
        let hit_count = Arc::clone(&hit_count);
        let root_p = root.to_path_buf();
        Box::new(move |entry| {
            if hit_count.load(Ordering::Relaxed) >= 40 {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = entry else { return ignore::WalkState::Continue };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "pdf" | "zip" | "gz" | "tar" | "exe" | "dll" | "so" | "dylib" | "wasm" | "mp4" | "mp3" | "ogg" | "wav" | "woff" | "woff2" | "ttf" | "otf" | "lock") {
                    return ignore::WalkState::Continue;
                }
            }
            let Ok(bytes) = std::fs::read(path) else { return ignore::WalkState::Continue };
            if bytes.len() as u64 > FALLBACK_MAX_FILE_BYTES || !byte_re.is_match(&bytes) {
                return ignore::WalkState::Continue;
            }
            let Some((txt, _)) = crate::textenc::decode(&bytes) else { return ignore::WalkState::Continue };
            let rel = crate::tools::display_path(&root_p, path);
            let mut local = Vec::new();
            for (idx, line) in txt.lines().enumerate() {
                if re.is_match(line) {
                    local.push((rel.clone(), idx + 1, line.trim().to_string()));
                    if local.len() >= 15 {
                        break;
                    }
                }
            }
            if !local.is_empty() {
                let added = local.len();
                hits_shared.lock().unwrap().extend(local);
                if hit_count.fetch_add(added, Ordering::Relaxed) + added >= 40 {
                    return ignore::WalkState::Quit;
                }
            }
            ignore::WalkState::Continue
        })
    });
    let mut raw_hits = hits_shared.lock().unwrap().clone();
    raw_hits.sort_by(|a, b| crate::tools::path_priority(&a.0).cmp(&crate::tools::path_priority(&b.0)).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));
    raw_hits.truncate(40);
    let hits: Vec<String> = raw_hits.into_iter().map(|(rel, ln, text)| format!("{rel}:{ln}  {text}")).collect();
    if hits.is_empty() {
        Some(format!("No references found for `{ident}` (built-in search)."))
    } else {
        Some(format!("References to `{ident}` (built-in structural search):\n{}", hits.join("\n")))
    }
}

fn scan_workspace_symbols(root: &Path, query: &str, exact: bool, limit: usize) -> Vec<(String, CodeSymbol)> {
    let trimmed = query.trim();
    let q = trimmed.to_ascii_lowercase();
    let prefilter = (!q.is_empty()).then(|| {
        regex::bytes::RegexBuilder::new(&regex::escape(&q))
            .case_insensitive(true)
            .build()
            .ok()
    }).flatten();
    let hits_shared: Arc<Mutex<Vec<(u8, String, CodeSymbol)>>> = Arc::new(Mutex::new(Vec::new()));
    let scanned = Arc::new(AtomicUsize::new(0));
    let hit_count = Arc::new(AtomicUsize::new(0));
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .require_git(false)
        .max_filesize(Some(FALLBACK_MAX_FILE_BYTES))
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !matches!(n.as_ref(), ".git" | "node_modules" | "target" | ".next" | "dist" | "build" | "__pycache__" | ".venv" | "venv" | "coverage" | ".cache")
        })
        .build_parallel();
    walker.run(|| {
        let prefilter = prefilter.clone();
        let hits_shared = Arc::clone(&hits_shared);
        let scanned = Arc::clone(&scanned);
        let hit_count = Arc::clone(&hit_count);
        let root_p = root.to_path_buf();
        let trimmed = trimmed.to_string();
        let q = q.clone();
        Box::new(move |entry| {
            if scanned.load(Ordering::Relaxed) >= 5000 || hit_count.load(Ordering::Relaxed) >= 4000 || (exact && hit_count.load(Ordering::Relaxed) >= limit) {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = entry else { return ignore::WalkState::Continue };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(
                ext.as_str(),
                "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi" | "go" | "java" | "cs" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hh" | "kt" | "kts" | "rb" | "php" | "swift" | "zig" | "ex" | "exs" | "dart" | "lua" | "scala" | "m" | "mm" | "sql" | "vue" | "svelte" | "astro"
            ) {
                return ignore::WalkState::Continue;
            }
            if scanned.fetch_add(1, Ordering::Relaxed) >= 5000 {
                return ignore::WalkState::Quit;
            }
            let Ok(bytes) = std::fs::read(path) else { return ignore::WalkState::Continue };
            if bytes.len() as u64 > FALLBACK_MAX_FILE_BYTES {
                return ignore::WalkState::Continue;
            }
            if let Some(ref pre) = prefilter {
                if !pre.is_match(&bytes) {
                    return ignore::WalkState::Continue;
                }
            }
            let Some((text, _)) = crate::textenc::decode(&bytes) else { return ignore::WalkState::Continue };
            let syms = extract_symbols_from_text(&ext, &text);
            let rel = crate::tools::display_path(&root_p, path);
            let mut local = Vec::new();
            for s in syms {
                let low = s.name.to_ascii_lowercase();
                let fit = if s.name == trimmed {
                    0u8
                } else if exact {
                    continue;
                } else if low == q {
                    1
                } else if low.starts_with(&q) {
                    2
                } else if q.is_empty() || low.contains(&q) {
                    3
                } else {
                    continue;
                };
                local.push((fit, rel.clone(), s));
            }
            if !local.is_empty() {
                let added = local.len();
                hits_shared.lock().unwrap().extend(local);
                hit_count.fetch_add(added, Ordering::Relaxed);
            }
            ignore::WalkState::Continue
        })
    });
    let mut hits = hits_shared.lock().unwrap().clone();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| crate::tools::path_priority(&a.1).cmp(&crate::tools::path_priority(&b.1))).then_with(|| a.2.name.len().cmp(&b.2.name.len())).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.line.cmp(&b.2.line)));
    hits.truncate(limit);
    hits.into_iter().map(|(_, rel, s)| (rel, s)).collect()
}

/// Fast `.gitignore`-aware fallback symbol search across workspace files for `workspace_symbols` & `@symbol:`.
pub fn search_workspace_symbols_fallback(root: &Path, query: &str, limit: usize) -> Vec<String> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    scan_workspace_symbols(root, query, false, limit)
        .into_iter()
        .map(|(rel, s)| format!("- {} `{}`  ({}:{})", s.kind, s.name, rel, s.line))
        .collect()
}

/// Structured workspace symbol search for Desktop UI Inspector (clickable file + line jump).
#[allow(dead_code)]
pub fn search_workspace_symbols_structured(root: &Path, query: &str, limit: usize) -> Vec<Value> {
    scan_workspace_symbols(root, query, false, limit)
        .into_iter()
        .map(|(rel, s)| {
            json!({
                "name": s.name,
                "kind": s.kind,
                "path": rel,
                "line": s.line,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(ext: &str, source: &str) -> Vec<String> {
        extract_symbols_from_text(ext, source).into_iter().map(|s| format!("{} {}", s.kind, s.name)).collect()
    }

    #[test]
    fn rust_symbols_have_their_real_names() {
        let source = "const MAX_FACTS: usize = 40;\n\
                      pub const fn new() -> Self { Self }\n\
                      static mut COUNTER: u32 = 0;\n\
                      pub(crate) static NAME: &str = \"x\";\n\
                      extern \"C\" fn callback(x: i32) {}\n\
                      pub unsafe extern \"system\" fn raw() {}\n\
                      pub(crate) async unsafe fn both() {}\n\
                      macro_rules! check { () => {} }\n\
                      pub union Bits { a: u8 }\n\
                      impl<T: Into<String>> From<T> for Wrapper<T> {\n\
                      impl Plain {\n\
                      unsafe impl<'a, F: Fn(u8) -> u8> Send for Holder<'a, F> where F: Sync {\n\
                      impl fmt::Display for crate::model::Item {\n\
                      const _: () = assert!(true);\n\
                      pub struct Thing<T>(T);\n\
                      pub type Result<T> = std::result::Result<T, Error>;\n\
                      let implicit = 1;\n";
        assert_eq!(
            names("rs", source),
            [
                "const MAX_FACTS", "fn new", "static COUNTER", "static NAME", "fn callback", "fn raw", "fn both", "macro check", "union Bits", "impl Wrapper", "impl Plain", "impl Holder", "impl crate::model::Item", "struct Thing", "type Result",
            ]
        );
    }

    #[test]
    fn symbols_are_found_in_the_styles_and_languages_people_write() {
        // The opening brace on the next line, a method with its class named, and statements that only look like functions.
        let c = "int main(int argc, char **argv)\n{\n    if (argc > 1) {\n    } else if (argc == 0) {\n    }\n    return run(argc);\n}\n\nvoid Foo::bar(int x) {\n}\nstatic inline size_t count(const char *s)\n{\n}\nint declared(int x);\n";
        assert_eq!(names("cpp", c), ["fn main", "fn bar", "fn count"]);
        let cs = "namespace App.Api\n{\n    public sealed class OrdersController\n    {\n        public async Task<IActionResult> Get(int id)\n        {\n            foreach (var x in items) {\n            }\n            return Ok();\n        }\n    }\n}\n";
        assert_eq!(names("cs", cs), ["namespace App", "class OrdersController", "fn Get"]);
        let java = "public final class Shop {\n    public static List<Item> load(String path) throws IOException {\n    }\n    private void save() {\n    }\n}\npublic interface Store {\n}\n";
        assert_eq!(names("java", java), ["class Shop", "fn load", "fn save", "interface Store"]);
        let rb = "module Billing\n  class Invoice\n    def self.build(attrs)\n    end\n    def total\n    end\n    def paid?\n    end\n  end\nend\n";
        assert_eq!(names("rb", rb), ["module Billing", "class Invoice", "fn build", "fn total", "fn paid?"]);
        let kt = "data class User(val id: Int)\nobject Registry {\n    fun <T> List<T>.second(): T = this[1]\n    suspend fun load(id: Int): User {\n    }\n}\n";
        assert_eq!(names("kt", kt), ["class User", "object Registry", "fn second", "fn load"]);
        let php = "<?php\nfinal class Cart\n{\n    public static function fromSession(array $s): self\n    {\n    }\n    private function total(): int {\n    }\n}\n";
        assert_eq!(names("php", php), ["class Cart", "fn fromSession", "fn total"]);
        let swift = "public struct Point {\n    mutating func move(by d: Int) {\n    }\n}\nextension Point {\n}\nprotocol Shape {\n}\n";
        assert_eq!(names("swift", swift), ["struct Point", "fn move", "extension Point", "protocol Shape"]);
        let lua = "local function helper(x)\nend\nfunction M.run(a)\nend\n";
        assert_eq!(names("lua", lua), ["fn helper", "fn run"]);
        // JavaScript written before `export`.
        let js = "module.exports = function main(argv) {\n}\nexports.run = async (x) => {\n}\nexport function* walk(tree) {\n}\nconst handler = function (req, res) {\n}\nmodule.exports.stop = function () {\n}\n";
        assert_eq!(names("js", js), ["fn main", "fn run", "function walk", "fn handler", "fn stop"]);
    }

    #[test]
    fn a_symbol_search_puts_the_name_itself_first() {
        let root = std::env::temp_dir().join(format!("lscode-symrank-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        // Twelve helpers that have the text in their names come first by file name; the function
        // that is called exactly that is in the last file.
        for i in 0..12 {
            std::fs::write(root.join(format!("src/a{i:02}.rs")), format!("pub fn parse_part_{i}() {{}}\npub fn reparse_{i}() {{}}\n")).unwrap();
        }
        std::fs::write(root.join("src/zz_last.rs"), "pub fn parse(input: &str) {}\npub struct Parser;\n").unwrap();
        std::fs::write(root.join("tests/t.rs"), "fn parse() {}\n").unwrap();
        std::fs::write(root.join("src/ui.kt"), "fun parseKotlin() {}\n").unwrap();
        let found = search_workspace_symbols_fallback(&root, "parse", 10);
        assert_eq!(found.len(), 10);
        assert!(found[0].contains("`parse`") && found[0].contains("src/zz_last.rs"), "the name itself, in the source, is first: {found:?}");
        assert!(found[1].contains("`parse`") && found[1].contains("tests/t.rs"), "then the same name in a test: {found:?}");
        assert!(found[2].contains("`Parser`"), "then the names that start with it, shortest first: {found:?}");
        assert!(found.iter().all(|f| !f.contains("reparse")), "names that only contain it come after those that start with it: {found:?}");
        assert!(search_workspace_symbols_fallback(&root, "parseKotlin", 5).iter().any(|f| f.contains("src/ui.kt")), "Kotlin files are searched");
        // An exact search (go to definition) gives only the name itself.
        let exact = scan_workspace_symbols(&root, "parse", true, 15);
        assert_eq!(exact.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exported_bindings_keep_types_and_arrow_functions_distinct() {
        let source = "export const registry: Registry<Item> = create();\n\
                      export const accepts = (x: unknown): x is Item => valid(x);\n\
                      export const pattern: RegExp = /abc/;\n\
                      export declare const $token: unique symbol;\n\
                      export let count = 0;\n\
                      const local = 1;\n\
                      export const enum State { Ready }\n\
                      // export const commentedOut = 0;\n";
        let symbols = extract_symbols_from_text("ts", source);
        let names: Vec<_> = symbols.iter().map(|s| (s.kind.as_str(), s.name.as_str(), s.line)).collect();
        assert_eq!(names, [
            ("const", "registry", 1),
            ("fn", "accepts", 2),
            ("const", "pattern", 3),
            ("const", "$token", 4),
            ("let", "count", 5),
        ]);
        let js = extract_symbols_from_text("mjs", "export const version = 1;\nconst local = version;");
        assert_eq!(js.len(), 1);
        assert_eq!(js[0].name, "version");
    }

    #[test]
    fn extracts_structural_symbols_across_languages() {
        let rs = extract_symbols_from_text("rs", "pub struct Engine {}\npub async fn run_turn() {}\nimpl Engine {}\n");
        assert_eq!(rs.len(), 3);
        assert_eq!((rs[0].kind.as_str(), rs[0].name.as_str(), rs[0].line), ("struct", "Engine", 1));
        assert_eq!((rs[1].kind.as_str(), rs[1].name.as_str(), rs[1].line), ("fn", "run_turn", 2));

        let ts = extract_symbols_from_text("ts", "export interface User {}\nexport const fetchUser = async (id: string) => {};\nclass Store {}\n");
        assert_eq!(ts.len(), 3);
        assert_eq!((ts[0].kind.as_str(), ts[0].name.as_str()), ("interface", "User"));
        assert_eq!((ts[1].kind.as_str(), ts[1].name.as_str()), ("fn", "fetchUser"));
        assert_eq!((ts[2].kind.as_str(), ts[2].name.as_str()), ("class", "Store"));

        let py = extract_symbols_from_text("py", "class Agent:\n    async def step(self):\n        pass\n");
        assert_eq!(py.len(), 2);
        assert_eq!((py[0].kind.as_str(), py[0].name.as_str(), py[0].line), ("class", "Agent", 1));
        assert_eq!((py[1].kind.as_str(), py[1].name.as_str(), py[1].line), ("fn", "step", 2));
    }

    #[test]
    fn path_uri_roundtrips_cleanly() {
        let tmp = std::env::temp_dir();
        let uri = path_to_uri(&tmp);
        assert!(uri.starts_with("file:///"), "{uri}");
        let back = uri_to_path(&uri);
        assert!(back.exists(), "decoded path should exist: {}", back.display());
    }

    #[test]
    fn canonical_uri_key_matches_percent_encoded_and_uppercase_drives() {
        #[cfg(windows)]
        {
            assert_eq!(canonical_uri_key("file:///E:/Programming/src/app.ts"), canonical_uri_key("file:///e%3A/Programming/src/app.ts"));
            assert_eq!(canonical_uri_key("file:///E:/Programming/src/app.ts"), canonical_uri_key("file:///e:/programming/src/app.ts"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(canonical_uri_key("file:///tmp/my%20file.rs"), canonical_uri_key("file:///tmp/my file.rs"));
        }
    }
}

#[test]
fn late_diagnostics_never_replace_clean_newer_versions() {
    let map = DiagMap::default();
    publish(&map, "a".into(), Some(2), Vec::new());
    publish(&map, "a".into(), Some(1), vec![Diagnostic { path: "a".into(), line: 1, col: 1, severity: 1, message: "late".into(), source: String::new() }]);
    assert!(map.lock().unwrap()["a"].1.is_empty());
    publish(&map, "b".into(), None, vec![]);
    assert_eq!(map.lock().unwrap()["b"].2, None);
}

#[cfg(test)]
#[tokio::test]
async fn roadmap_diagnostics_timeout_unavailable_and_preexisting_errors() {
    let root = std::env::temp_dir();
    let file = root.join("diagnostic-fixture.rs");
    let uri = path_to_uri(&file);
    let key = canonical_uri_key(&uri);
    let manager = LspManager::new();
    let id = spec_for_path(&file).unwrap().id.to_string();
    manager.unavailable.lock().await.insert(id.clone(), "Server unavailable".into());
    let (ok, reason) = manager.run_tool(&root, &json!({"action":"diagnostics","path":"diagnostic-fixture.rs"})).await;
    assert!(!ok && reason == "Server unavailable");
    let (out, _reader) = mpsc::unbounded_channel();
    let c = Arc::new(LspClient {
        server_id: id.clone(), program_name: "fixture".into(), out, pending: Default::default(), diagnostics: Default::default(),
        diag_notify: Default::default(), next_id: Default::default(), save_include_text: AtomicBool::new(false), versions: Default::default(), child: Mutex::new(None), gone: Default::default(),
    });
    manager.clients.lock().await.insert(id, c.clone());
    let mk_doc = |version: i32| SyncedDoc { version, stamp: None, content_hash: [0; 32], last_sent_at: Instant::now() };
    let error = |message: &str| Diagnostic { path: file.display().to_string(), line: 1, col: 1, severity: 1, message: message.to_string(), source: "fixture".into() };
    c.versions.lock().unwrap().insert(uri.clone(), mk_doc(1));
    publish(&c.diagnostics, key.clone(), Some(1), vec![error("old")]);
    manager.baseline.lock().unwrap().insert(key.clone(), Some(vec![error("old")]));
    c.versions.lock().unwrap().insert(uri.clone(), mk_doc(2));
    assert!(c.wait_diagnostics(&uri, Instant::now(), true, Duration::from_millis(20)).await.is_none());
    publish(&c.diagnostics, key.clone(), Some(2), vec![error("old"), error("introduced")]);
    let errors = manager.new_errors(std::slice::from_ref(&file)).await;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].ends_with("introduced"));
    c.versions.lock().unwrap().insert(uri.clone(), mk_doc(3));
    publish(&c.diagnostics, key.clone(), Some(3), Vec::new());
    publish(&c.diagnostics, key.clone(), Some(2), vec![error("late")]);
    assert!(c.wait_diagnostics(&uri, Instant::now(), true, Duration::from_millis(20)).await.unwrap().is_empty());
    assert!(manager.new_errors(std::slice::from_ref(&file)).await.is_empty());

    // An old error that an edit pushed down the file is still the old error; with it, one new one.
    let at = |line: u32, message: &str| Diagnostic { line, ..error(message) };
    manager.baseline.lock().unwrap().insert(key.clone(), Some(vec![at(4, "cannot find name `x`"), at(9, "cannot find name `x`")]));
    c.versions.lock().unwrap().insert(uri.clone(), mk_doc(4));
    publish(&c.diagnostics, key.clone(), Some(4), vec![at(7, "cannot find name `x`"), at(12, "cannot find name `x`"), at(2, "cannot find name `x`"), at(3, "mismatched types")]);
    let errors = manager.new_errors(std::slice::from_ref(&file)).await;
    assert_eq!(errors.len(), 2, "two of the three were there before, wherever they now stand: {errors:?}");
    assert!(errors.iter().any(|e| e.contains(":2 cannot find name")) && errors.iter().any(|e| e.ends_with("mismatched types")), "{errors:?}");

    // Where the file's earlier state is not known, its errors are not called the task's.
    manager.baseline.lock().unwrap().insert(key.clone(), None);
    assert!(manager.new_errors(std::slice::from_ref(&file)).await.is_empty());

    // A server that does not say which version its findings are for is heard all the same.
    manager.baseline.lock().unwrap().insert(key.clone(), Some(Vec::new()));
    c.diagnostics.lock().unwrap().clear();
    let sent_at = Instant::now();
    publish(&c.diagnostics, key.clone(), None, vec![error("from a server without versions")]);
    assert_eq!(c.wait_diagnostics(&uri, sent_at, true, Duration::from_millis(20)).await.map(|l| l.len()), Some(1));
    assert!(c.wait_diagnostics(&uri, Instant::now() + Duration::from_secs(5), true, Duration::from_millis(20)).await.is_none(), "findings from before the text was sent do not count for it");
    assert_eq!(c.wait_diagnostics(&uri, Instant::now() + Duration::from_secs(5), false, Duration::from_millis(20)).await.map(|l| l.len()), Some(1), "unless nothing had to be sent");
    assert_eq!(manager.new_errors(&[file]).await.len(), 1);
}

#[tokio::test]
async fn a_message_that_cannot_be_read_does_not_end_the_reading() {
    let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let stream = format!("{}warming up...\n\n{}{}", frame("{not json"), frame(r#"{"id":1,"result":null}"#), frame(r#"{"method":"x"}"#));
    let mut reader = BufReader::new(stream.as_bytes());
    assert!(matches!(read_lsp_frame(&mut reader).await, Frame::Unreadable));
    assert!(matches!(read_lsp_frame(&mut reader).await, Frame::Message(m) if m["id"] == 1), "a line the server printed by itself is passed over");
    assert!(matches!(read_lsp_frame(&mut reader).await, Frame::Message(m) if m["method"] == "x"));
    assert!(matches!(read_lsp_frame(&mut reader).await, Frame::End));
}

#[tokio::test]
async fn fallback_definition_finds_cross_file_and_large_files_and_broken_server_is_not_ready() {
    let root = std::env::temp_dir().join(format!("lscode-lsp-fallback-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    // Write a > 600 KB Rust file (larger than the old 512 KB and 256 KB caps).
    let mut big = "// padding line for large-file indexing test\n".repeat(15_000);
    big.push_str("pub fn unique_needle_helper_xyz() -> i32 { 42 }\n");
    assert!(big.len() > 600 * 1024);
    std::fs::write(root.join("src/big.rs"), &big).unwrap();
    let caller = root.join("src/caller.rs");
    std::fs::write(&caller, "fn main() { let _ = unique_needle_helper_xyz(); }\n").unwrap();

    // Also ensure many substring matches (`unique_needle_helper_xyz_0..20`) do not crowd out exact match.
    let mut decoys = String::new();
    for i in 0..20 {
        decoys.push_str(&format!("pub fn unique_needle_helper_xyz_{i}() {{}}\n"));
    }
    std::fs::write(root.join("src/a_decoys.rs"), decoys).unwrap();

    let def = fallback_def_or_refs(&root, &caller, 1, 25, "definition").unwrap();
    assert!(def.contains("src/big.rs") && def.contains("unique_needle_helper_xyz"), "got: {def}");

    let refs = fallback_def_or_refs(&root, &caller, 1, 25, "references").unwrap();
    assert!(refs.contains("src/big.rs"), "references must scan >512 KB files, got: {refs}");

    let ws = search_workspace_symbols_fallback(&root, "unique_needle_helper_xyz", 30);
    assert!(ws.iter().any(|h| h.contains("`unique_needle_helper_xyz`")), "got: {ws:?}");

    // A failing executable must be rejected by `probe_server_binary` and never reported as READY.
    #[cfg(windows)]
    let bad_bin = {
        let p = root.join("bad-lsp.cmd");
        std::fs::write(&p, "@echo error: not installed for the toolchain >&2\r\n@exit /b 1\r\n").unwrap();
        p
    };
    #[cfg(not(windows))]
    let bad_bin = {
        use std::os::unix::fs::PermissionsExt;
        let p = root.join("bad-lsp");
        std::fs::write(&p, "#!/bin/sh\necho 'error: not installed for the toolchain' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    assert!(probe_server_binary("rust-analyzer", &bad_bin).await.is_err());

    let mgr = LspManager::new();
    mgr.unavailable.lock().await.insert("rust".to_string(), "cannot execute".to_string());
    let report = mgr.status_report().await;
    assert!(
        !report.lines().any(|l| l.contains("[READY]") && l.contains("rust")),
        "unavailable server must never be reported as [READY]: {report}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wave4_sql_sfc_typed_arrows_c_vars_and_comments_handled_cleanly() {
    let sql = "/* CREATE TABLE ignored_in_comment (id int); */\nCREATE OR REPLACE TABLE public.users (id int);\nCREATE FUNCTION calc_total() RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\n";
    let sql_syms = extract_symbols_from_text("sql", sql);
    assert!(sql_syms.iter().any(|s| s.kind == "table" && s.name == "users"), "{sql_syms:?}");
    assert!(sql_syms.iter().any(|s| s.kind == "function" && s.name == "calc_total"), "{sql_syms:?}");
    assert!(!sql_syms.iter().any(|s| s.name == "ignored_in_comment"), "{sql_syms:?}");

    let ts = "/* export function commentedOut() {} */\nexport const useAuth: AuthHook = <T>(id: T) => id;\n";
    let ts_syms = extract_symbols_from_text("ts", ts);
    assert!(ts_syms.iter().any(|s| s.kind == "fn" && s.name == "useAuth"), "{ts_syms:?}");
    assert!(!ts_syms.iter().any(|s| s.name == "commentedOut"), "{ts_syms:?}");

    let vue = "<template><div>function fakeInHtml() {}</div></template>\n<script setup lang=\"ts\">\nexport function loadUsers() {}\n</script>\n";
    let vue_syms = extract_symbols_from_text("vue", vue);
    assert!(vue_syms.iter().any(|s| s.name == "loadUsers"), "{vue_syms:?}");
    assert!(!vue_syms.iter().any(|s| s.name == "fakeInHtml"), "{vue_syms:?}");

    let c_code = "struct Node {\n  int val;\n};\nstruct Node *head = NULL;\nenum Mode cur;\n";
    let c_syms = extract_symbols_from_text("c", c_code);
    assert_eq!(c_syms.iter().filter(|s| s.name == "Node").count(), 1, "{c_syms:?}");
    assert!(!c_syms.iter().any(|s| s.name == "Mode"), "{c_syms:?}");
}
