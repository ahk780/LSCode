//! Language Server Protocol (LSP) client + zero-dependency structural symbol outline.
//!
//! Automatically connects to installed language servers (`rust-analyzer`, `typescript-language-server`,
//! `vtsls`, `basedpyright-langserver`, `pyright-langserver`, `gopls`, `clangd`, `zls`, `lua-language-server`,
//! `csharp-ls`, etc.) lazily on first file edit or query:
//! - Automatic post-edit compiler/type diagnostics appended right after `write_file` / `edit_file` / `multi_edit`
//! - `lsp` tool supporting `diagnostics`, `definition`, `references`, `hover`, `symbols`, `workspace_symbols`, `status`
//! - Built-in zero-dependency structural symbol extractor so `symbols` / `@symbol:` ALWAYS work even
//!   when no language server binary is installed on the machine.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Value, json};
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

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let p = dir.join(format!("{bin}{ext}"));
            if p.is_file() {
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
fn identity(d: &Diagnostic) -> (u32, u32, String, String) {
    (d.line, d.col, d.source.clone(), d.message.clone())
}

struct LspClient {
    server_id: String,
    program_name: String,
    out: mpsc::UnboundedSender<String>,
    pending: PendingMap,
    diagnostics: DiagMap,
    diag_notify: Arc<tokio::sync::Notify>,
    next_id: std::sync::atomic::AtomicU64,
    /// Tracks `(document_version, last_synced_stamp)` per URI so repeated read-only LSP queries
    /// on unchanged files skip disk reads and redundant `didChange`/`didSave` re-indexing storms.
    versions: Mutex<HashMap<String, (i32, Option<(std::time::SystemTime, u64)>)>>,
    child: Mutex<Option<tokio::process::Child>>,
}

impl LspClient {
    fn alive(&self) -> bool {
        !self.out.is_closed()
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
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Some(msg) = read_lsp_frame(&mut reader).await {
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
            // EOF: fail any waiting requests immediately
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
            versions: Mutex::new(HashMap::new()),
            child: Mutex::new(Some(child)),
        });

        let root_uri = path_to_uri(root);
        let init_params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": root.file_name().and_then(|n| n.to_str()).unwrap_or("workspace") }],
            "capabilities": {
                "textDocument": {
                    "publishDiagnostics": { "relatedInformation": false },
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
        client.request("initialize", init_params, Duration::from_secs(12)).await?;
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
        const MAX_LSP_SYNC_BYTES: u64 = 4 * 1024 * 1024;
        let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        if meta.len() > MAX_LSP_SYNC_BYTES {
            return Err(format!("{} is larger than 4 MB; skipping LSP sync.", path.display()));
        }
        let stamp = meta.modified().ok().map(|m| (m, meta.len()));
        let uri = path_to_uri(path);
        {
            let versions = self.versions.lock().unwrap();
            if let Some((_, prev_stamp)) = versions.get(&uri) {
                if stamp.is_some() && *prev_stamp == stamp {
                    return Ok(uri);
                }
            }
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let mut versions = self.versions.lock().unwrap();
        if let Some((ver, prev_stamp)) = versions.get_mut(&uri) {
            *ver += 1;
            *prev_stamp = stamp;
            let v = *ver;
            drop(versions);
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": v },
                    "contentChanges": [{ "text": text }]
                }),
            );
            self.notify("textDocument/didSave", json!({ "textDocument": { "uri": uri }, "text": text }));
        } else {
            versions.insert(uri.clone(), (1, stamp));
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
        }
        Ok(uri)
    }

    async fn wait_diagnostics(&self, uri: &str, _since: Instant, wait: Duration) -> Option<Vec<Diagnostic>> {
        let expected = self.versions.lock().unwrap().get(uri).map(|(v, _)| *v)?;
        let key = canonical_uri_key(uri);
        let deadline = Instant::now() + wait;
        loop {
            // Register waiter BEFORE checking map so a notification arriving right after unlock is never missed.
            let notified = self.diag_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let map = self.diagnostics.lock().unwrap();
                if let Some((_, list, version)) = map.get(&key) {
                    if *version == Some(expected) {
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

async fn read_lsp_frame<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Option<Value> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let len = content_length?;
    if len == 0 || len > 16 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

/// Manages lazily-started LSP servers for one workspace session.
#[derive(Default)]
pub struct LspManager {
    baseline: Mutex<HashMap<String, Vec<Diagnostic>>>,
    clients: tokio::sync::Mutex<HashMap<String, Arc<LspClient>>>,
    unavailable: tokio::sync::Mutex<HashMap<String, String>>,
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
        let found = spec.candidates.iter().find_map(|(bin, args)| find_on_path(bin).map(|p| (p, *args)));
        let Some((program, args)) = found else {
            let names: Vec<&str> = spec.candidates.iter().map(|(b, _)| *b).collect();
            let why = format!("No {} language server found on PATH (tried {}).", spec.id, names.join(", "));
            self.unavailable.lock().await.insert(spec.id.to_string(), why.clone());
            return Err(why);
        };
        match LspClient::start(spec.id, &program, args, root).await {
            Ok(client) => {
                self.clients.lock().await.insert(spec.id.to_string(), client.clone());
                Ok(client)
            }
            Err(why) => {
                self.unavailable.lock().await.insert(spec.id.to_string(), why.clone());
                Err(why)
            }
        }
    }

    /// Automatic post-edit diagnostics: syncs the edited file to its language server (if installed)
    /// and returns a compact formatted diagnostic block when errors or warnings appear.
    pub async fn baseline(&self, paths: impl Iterator<Item = PathBuf>) {
        let clients = self.clients.lock().await;
        let mut baseline = self.baseline.lock().unwrap();
        for file in paths {
            let key = canonical_uri_key(&path_to_uri(&file));
            baseline
                .entry(key.clone())
                .or_insert_with(|| clients.values().find_map(|c| c.diagnostics.lock().unwrap().get(&key).map(|(_, list, _)| list.clone())).unwrap_or_default());
        }
    }
    pub fn reset_baseline(&self) {
        self.baseline.lock().unwrap().clear();
    }

    pub async fn new_errors(&self, files: &[PathBuf]) -> Vec<String> {
        let clients = self.clients.lock().await;
        let mut errors = Vec::new();
        for p in files {
            let uri = path_to_uri(p);
            let key = canonical_uri_key(&uri);
            for c in clients.values() {
                let Some((version, _)) = c.versions.lock().unwrap().get(&uri).copied() else {
                    continue;
                };
                let map = c.diagnostics.lock().unwrap();
                let Some((_, list, Some(v))) = map.get(&key) else {
                    continue;
                };
                if *v != version {
                    continue;
                }
                let before = self.baseline.lock().unwrap();
                for d in list.iter().filter(|d| d.severity == 1).take(15) {
                    if !before.get(&key).is_some_and(|old| old.iter().any(|b| identity(b) == identity(d))) {
                        errors.push(format!("{}:{} {}", p.display(), d.line, d.message));
                    }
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
        let uri = client.sync_file(file).ok()?;
        let Some(diags) = client.wait_diagnostics(&uri, since, Duration::from_millis(1400)).await else {
            return Some("\n\n[LSP status unknown. No diagnostics for this edit version. Use package checks.]".into());
        };
        let serious: Vec<&Diagnostic> = diags.iter().filter(|d| d.severity <= 2).collect();
        if serious.is_empty() {
            return None;
        }
        let rel = crate::tools::display_path(root, file);
        let mut out = format!("\n\n[LSP diagnostics for {rel} ({} issue{})]\n", serious.len(), if serious.len() == 1 { "" } else { "s" });
        for d in serious.iter().take(15) {
            let src = if d.source.is_empty() { String::new() } else { format!(" · {}", d.source) };
            let known = self.baseline.lock().unwrap().get(&canonical_uri_key(&uri)).is_some_and(|old| old.iter().any(|b| identity(b) == identity(d)));
            let label = if known { "pre-existing" } else { "new" };
            out.push_str(&format!("- {}:{} [{label} {}{src}] {}\n", d.line, d.col, d.severity_label(), d.message));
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
                            if let Ok(uri) = c.sync_file(&file) {
                                let Some(diags) = c.wait_diagnostics(&uri, since, Duration::from_secs(2)).await else {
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
                // Zero-dependency structural fallback so outline ALWAYS works even without an LSP installed!
                match extract_structural_symbols(&file) {
                    Ok(syms) if !syms.is_empty() => (true, format_symbols(&crate::tools::display_path(root, &file), &syms, "built-in outline")),
                    Ok(_) => (true, format!("No symbols found in {}.", crate::tools::display_path(root, &file))),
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
                match action.as_str() {
                    "definition" => match c.request("textDocument/definition", json!({ "textDocument": { "uri": uri }, "position": pos }), Duration::from_secs(6)).await {
                        Ok(val) => (true, format_locations(root, &val, "No definition found.")),
                        Err(e) => (false, e),
                    },
                    "references" => match c.request("textDocument/references", json!({ "textDocument": { "uri": uri }, "position": pos, "context": { "includeDeclaration": true } }), Duration::from_secs(8)).await {
                        Ok(val) => (true, format_locations(root, &val, "No references found.")),
                        Err(e) => (false, e),
                    },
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
    #[allow(dead_code)]
    pub async fn snapshot(&self, root: &Path) -> Value {
        let active = self.clients.lock().await;
        let mut servers = Vec::new();
        for spec in SPECS {
            if let Some(c) = active.get(spec.id) {
                let diag_count: usize = c.diagnostics.lock().unwrap().values().map(|(_, v, _)| v.len()).sum();
                servers.push(json!({
                    "id": c.server_id,
                    "program": c.program_name,
                    "status": "active",
                    "diag_count": diag_count,
                }));
            } else if let Some((found, bin)) = spec.candidates.iter().find_map(|(b, _)| find_on_path(b).map(|p| (p, *b))) {
                servers.push(json!({
                    "id": spec.id,
                    "program": bin,
                    "path": found.display().to_string(),
                    "status": "ready",
                    "diag_count": 0,
                }));
            }
        }
        drop(active);
        let diagnostics = self.all_diagnostics(root).await;
        json!({
            "servers": servers,
            "diagnostics": diagnostics,
        })
    }

    pub async fn status_report(&self) -> String {
        let active = self.clients.lock().await;
        let mut lines = Vec::new();
        lines.push("Language Servers (LSP):".to_string());
        for spec in SPECS {
            if let Some(c) = active.get(spec.id) {
                let diag_count: usize = c.diagnostics.lock().unwrap().values().map(|(_, v,_)| v.len()).sum();
                lines.push(format!("  [ACTIVE]    {:<12} {} ({} cached diagnostic{})", c.server_id, c.program_name, diag_count, if diag_count == 1 { "" } else { "s" }));
            } else if let Some((found, _)) = spec.candidates.iter().find_map(|(b, _)| find_on_path(b).map(|p| (p, *b))) {
                lines.push(format!("  [READY]     {:<12} {} (starts automatically on edit/query)", spec.id, found.display()));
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
    let mut out = format!("Found {} location{}:\n", locs.len(), if locs.len() == 1 { "" } else { "s" });
    for (p, l, c) in locs.iter().take(40) {
        out.push_str(&format!("- {p}:{l}:{c}\n"));
    }
    out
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
pub fn extract_structural_symbols(path: &Path) -> Result<Vec<CodeSymbol>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if meta.len() > 2 * 1024 * 1024 {
        return Err(format!("Skipped {} (file exceeds 2 MB outline cap).", path.display()));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    Ok(extract_symbols_from_text(&ext, &text))
}

pub fn extract_symbols_from_text(ext: &str, text: &str) -> Vec<CodeSymbol> {
    static RUST_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(fn|struct|enum|trait|type|const|static|mod)\s+(?:<[^>]*>\s*)?([A-Za-z_][A-Za-z0-9_:]*)").unwrap()
    });
    static RUST_IMPL_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:unsafe\s+)?impl(?:\s*<[^>]*>)?\s+(?:[A-Za-z0-9_:<>]+\s+for\s+)?([A-Za-z_][A-Za-z0-9_:]*)").unwrap()
    });
    static TS_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(function|class|interface|type|enum)\s+([A-Za-z_$][A-Za-z0-9_$]*)").unwrap()
    });
    static TS_CONST_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export\s+)?(const|let)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?(?:\([^)]*\)(?:\s*:\s*[^=;]+)?|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>").unwrap()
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
        Regex::new(r"^\s*(?:public|private|protected|internal|static|final|abstract|virtual|override|async|sealed|data|open|\s)*(class|struct|interface|enum|record|trait|module|protocol)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static OTHER_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:pub\s+|export\s+|public\s+|private\s+|protected\s+|internal\s+|static\s+|async\s+|override\s+|suspend\s+)*(?:def|defp|fun|func|function|fn)\s+([A-Za-z_][A-Za-z0-9_?!]*)").unwrap()
    });
    static C_LIKE_FN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|static|inline|virtual|override|extern|constexpr|async|final)\s+)*(?:[A-Za-z_][A-Za-z0-9_:<>?*\[\]\s&]+?)\s+([A-Za-z_][A-Za-z0-9_]*)\s*\([^;]*\)\s*(?:const\s*)?(?:throws\s+[^{]+)?\{").unwrap()
    });
    static MD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,4})\s+(.+)$").unwrap());

    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = (idx + 1) as u32;
        match ext {
            "rs" => {
                if let Some(c) = RUST_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = RUST_IMPL_RE.captures(line) {
                    out.push(CodeSymbol { kind: "impl".to_string(), name: c[1].to_string(), line: line_no, detail: String::new() });
                }
            }
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                if let Some(c) = TS_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = TS_CONST_FN_RE.captures(line) {
                    out.push(CodeSymbol { kind: "fn".to_string(), name: c[2].to_string(), line: line_no, detail: c[1].to_string() });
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
            "md" | "markdown" => {
                if let Some(c) = MD_RE.captures(line) {
                    out.push(CodeSymbol { kind: format!("h{}", c[1].len()), name: c[2].trim().to_string(), line: line_no, detail: String::new() });
                }
            }
            _ => {
                if let Some(c) = C_JAVA_TYPE_RE.captures(line) {
                    out.push(CodeSymbol { kind: c[1].to_string(), name: c[2].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = OTHER_FN_RE.captures(line) {
                    out.push(CodeSymbol { kind: "fn".to_string(), name: c[1].to_string(), line: line_no, detail: String::new() });
                } else if let Some(c) = C_LIKE_FN_RE.captures(line) {
                    let name = &c[1];
                    if !matches!(name, "if" | "for" | "while" | "switch" | "catch" | "return" | "sizeof") {
                        out.push(CodeSymbol { kind: "fn".to_string(), name: name.to_string(), line: line_no, detail: String::new() });
                    }
                }
            }
        }
    }
    out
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
            for hit in search_workspace_symbols_fallback(root, &ident, 15) {
                if hit.ends_with(&format!(" {ident}")) || hit.contains(&format!(" {ident} ")) {
                    defs.push(hit);
                }
            }
        }
        if defs.is_empty() {
            return Some(format!("No structural definition found for `{ident}` (no LSP server installed)."));
        }
        return Some(format!("Definitions of `{ident}` (built-in structural search):\n{}", defs.join("\n")));
    }
    // `references`: fast word-boundary scan across .gitignore-filtered source files.
    let re = Regex::new(&format!(r"\b{}\b", regex::escape(&ident))).ok()?;
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .max_depth(Some(8))
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !matches!(n.as_ref(), ".git" | "node_modules" | "target" | ".next" | "dist" | "build" | "__pycache__" | ".venv")
        })
        .build();
    let mut hits = Vec::new();
    for entry in walker.flatten() {
        if hits.len() >= 40 {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if entry.metadata().map(|m| m.len() > 256 * 1024).unwrap_or(true) {
            continue;
        }
        let Ok(txt) = std::fs::read_to_string(entry.path()) else { continue };
        let rel = crate::tools::display_path(root, entry.path());
        for (idx, line) in txt.lines().enumerate() {
            if re.is_match(line) {
                hits.push(format!("{rel}:{}  {}", idx + 1, line.trim()));
                if hits.len() >= 40 {
                    break;
                }
            }
        }
    }
    if hits.is_empty() {
        Some(format!("No references found for `{ident}` (built-in search)."))
    } else {
        Some(format!("References to `{ident}` (built-in structural search):\n{}", hits.join("\n")))
    }
}

/// Fast `.gitignore`-aware fallback symbol search across workspace files for `workspace_symbols` & `@symbol:`.
pub fn search_workspace_symbols_fallback(root: &Path, query: &str, limit: usize) -> Vec<String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .max_filesize(Some(512 * 1024))
        .build();
    let mut scanned = 0usize;
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi" | "go" | "java" | "cs" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hh") {
            continue;
        }
        scanned += 1;
        if scanned > 1500 {
            break;
        }
        let Ok(syms) = extract_structural_symbols(path) else { continue };
        let rel = crate::tools::display_path(root, path);
        for s in syms {
            if s.name.to_ascii_lowercase().contains(&q) {
                hits.push(format!("- {} `{}`  ({}:{})", s.kind, s.name, rel, s.line));
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}

/// Structured workspace symbol search for Desktop UI Inspector (clickable file + line jump).
#[allow(dead_code)]
pub fn search_workspace_symbols_structured(root: &Path, query: &str, limit: usize) -> Vec<Value> {
    let q = query.trim().to_ascii_lowercase();
    let mut hits = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .max_filesize(Some(512 * 1024))
        .build();
    let mut scanned = 0usize;
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi" | "go" | "java" | "cs" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hh") {
            continue;
        }
        scanned += 1;
        if scanned > 1500 {
            break;
        }
        let Ok(syms) = extract_structural_symbols(path) else { continue };
        let rel = crate::tools::display_path(root, path);
        for s in syms {
            if q.is_empty() || s.name.to_ascii_lowercase().contains(&q) {
                hits.push(json!({
                    "name": s.name,
                    "kind": s.kind,
                    "path": rel,
                    "line": s.line,
                }));
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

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
        diag_notify: Default::default(), next_id: Default::default(), versions: Default::default(), child: Mutex::new(None),
    });
    manager.clients.lock().await.insert(id, c.clone());
    let error = |message: &str| Diagnostic { path: file.display().to_string(), line: 1, col: 1, severity: 1, message: message.to_string(), source: "fixture".into() };
    c.versions.lock().unwrap().insert(uri.clone(), (1, None));
    publish(&c.diagnostics, key.clone(), Some(1), vec![error("old")]);
    manager.baseline(std::iter::once(file.clone())).await;
    c.versions.lock().unwrap().insert(uri.clone(), (2, None));
    assert!(c.wait_diagnostics(&uri, Instant::now(), Duration::from_millis(20)).await.is_none());
    publish(&c.diagnostics, key.clone(), Some(2), vec![error("old"), error("introduced")]);
    let errors = manager.new_errors(std::slice::from_ref(&file)).await;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].ends_with("introduced"));
    c.versions.lock().unwrap().insert(uri.clone(), (3, None));
    publish(&c.diagnostics, key.clone(), Some(3), Vec::new());
    publish(&c.diagnostics, key, Some(2), vec![error("late")]);
    assert!(c.wait_diagnostics(&uri, Instant::now(), Duration::from_millis(20)).await.unwrap().is_empty());
    assert!(manager.new_errors(&[file]).await.is_empty());
}
