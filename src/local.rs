//! Local AI models for LS Code (available for every signed-in LessStrict account).
//!
//! Lets signed-in users discover models already downloaded on their computer (LM Studio, Ollama,
//! Jan, GPT4All, llama.cpp, or any GGUF folder), search and download additional models matched to
//! their device's RAM/VRAM (curated coding & reasoning catalog + live Hugging Face GGUF search),
//! and run them like any other model in LS Code via LM Studio, Ollama, or a managed `llama-server`.
//!
//! All local model traffic stays strictly on this computer (`127.0.0.1`) and never uploads
//! transcripts or incurs LessStrict API usage costs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, future::Either};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::api::{ApiError, Capabilities, ChatRequest, Completion, ModelInfo, Msg, Pricing, StreamEvent, ToolCall};
use crate::settings::{ensure_home, home_dir};

pub const PREFIX: &str = "local:";
const DEFAULT_CONTEXT: u64 = 32_768;
const PROBE_TIMEOUT: Duration = Duration::from_millis(850);
const MAX_SCAN_DEPTH: usize = 5;
const MAX_SCAN_ENTRIES: usize = 5_000;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Configures a child process so Windows never flashes a stray console window.
fn hide_console(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

// ============================================================================
// Hardware detection & device fit estimation
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HardwareInfo {
    pub os: String,
    pub arch: String,
    pub cpu_name: String,
    pub cpu_cores: usize,
    pub ram_total_bytes: u64,
    pub ram_available_bytes: u64,
    pub gpu_name: Option<String>,
    pub gpu_vram_bytes: u64,
    pub gpu_count: usize,
    pub unified_memory: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FitInfo {
    /// "great" | "good" | "tight" | "too_large"
    pub level: String,
    pub label: String,
    pub note: String,
    pub estimated_mem_gb: f64,
}

static HARDWARE_CACHE: OnceLock<HardwareInfo> = OnceLock::new();

pub fn detect_hardware() -> HardwareInfo {
    HARDWARE_CACHE.get_or_init(detect_hardware_fresh).clone()
}

fn detect_hardware_fresh() -> HardwareInfo {
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let cpu_cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let (ram_total_bytes, ram_available_bytes) = detect_ram();
    let cpu_name = detect_cpu_name();
    #[allow(unused_mut)]
    let (mut gpu_name, mut gpu_vram_bytes, mut gpu_count, mut unified_memory) = detect_gpu();

    // Apple Silicon shares unified memory between CPU and Metal GPU (~75% usable for weights/KV).
    #[cfg(target_os = "macos")]
    if arch == "aarch64" && ram_total_bytes > 0 {
        unified_memory = true;
        if gpu_name.is_none() {
            gpu_name = Some(if cpu_name.is_empty() { "Apple Silicon GPU".to_string() } else { format!("{cpu_name} GPU") });
        }
        gpu_vram_bytes = ((ram_total_bytes as f64) * 0.75) as u64;
        gpu_count = gpu_count.max(1);
    }

    let ram_gb = (ram_total_bytes as f64 / 1_073_741_824.0).round() as u64;
    let summary = if let Some(ref g) = gpu_name {
        if gpu_vram_bytes > 0 {
            let vram_gb = (gpu_vram_bytes as f64 / 1_073_741_824.0 * 10.0).round() / 10.0;
            let mult = if gpu_count > 1 { format!("{gpu_count}× ") } else { String::new() };
            let kind = if unified_memory { "unified" } else { "VRAM" };
            format!("{mult}{g} ({vram_gb:.0} GB {kind}) · {ram_gb} GB RAM · {cpu_cores} threads")
        } else {
            format!("{g} · {ram_gb} GB RAM · {cpu_cores} threads")
        }
    } else if ram_gb > 0 {
        format!("CPU only · {ram_gb} GB RAM · {cpu_cores} threads")
    } else {
        format!("{os}/{arch} · {cpu_cores} threads")
    };

    HardwareInfo {
        os,
        arch,
        cpu_name,
        cpu_cores,
        ram_total_bytes,
        ram_available_bytes,
        gpu_name,
        gpu_vram_bytes,
        gpu_count,
        unified_memory,
        summary,
    }
}

#[cfg(windows)]
fn detect_ram() -> (u64, u64) {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut mem = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok != 0 { (mem.ull_total_phys, mem.ull_avail_phys) } else { (0, 0) }
}

#[cfg(target_os = "macos")]
fn detect_ram() -> (u64, u64) {
    let total = run_quiet("sysctl", &["-n", "hw.memsize"]).and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    (total, (total as f64 * 0.65) as u64)
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn detect_ram() -> (u64, u64) {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return (0, 0) };
    let mut total = 0u64;
    let mut avail = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * 1024;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail = rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * 1024;
        }
    }
    (total, if avail > 0 { avail } else { total / 2 })
}

fn detect_cpu_name() -> String {
    #[cfg(windows)]
    {
        if let Some(out) = run_quiet("reg", &["query", r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "/v", "ProcessorNameString"]) {
            for line in out.lines() {
                if let Some((_, val)) = line.split_once("REG_SZ") {
                    let s = val.trim();
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
        }
        return std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default();
    }
    #[cfg(target_os = "macos")]
    {
        return run_quiet("sysctl", &["-n", "machdep.cpu.brand_string"]).map(|s| s.trim().to_string()).unwrap_or_default();
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/cpuinfo") {
            for line in text.lines() {
                if let Some((_, v)) = line.split_once(':') {
                    if line.starts_with("model name") {
                        return v.trim().to_string();
                    }
                }
            }
        }
        String::new()
    }
}

fn detect_gpu() -> (Option<String>, u64, usize, bool) {
    // Prefer nvidia-smi: reports exact VRAM even above 4 GB (Win32_VideoController caps at 4 GB).
    if let Some(out) = run_quiet("nvidia-smi", &["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"]) {
        let mut first_name: Option<String> = None;
        let mut total_mib: u64 = 0;
        let mut count = 0usize;
        for line in out.lines() {
            let mut parts = line.split(',');
            let name = parts.next().map(str::trim).unwrap_or("");
            let mib = parts.next().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
            if !name.is_empty() && mib > 0 {
                if first_name.is_none() {
                    first_name = Some(name.to_string());
                }
                total_mib += mib;
                count += 1;
            }
        }
        if count > 0 {
            return (first_name, total_mib * 1024 * 1024, count, false);
        }
    }

    // Linux AMD / DRM VRAM sysfs check.
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            let mut best_vram = 0u64;
            for entry in entries.flatten() {
                let p = entry.path().join("device/mem_info_vram_total");
                if let Ok(raw) = std::fs::read_to_string(p) {
                    if let Ok(b) = raw.trim().parse::<u64>() {
                        best_vram = best_vram.max(b);
                    }
                }
            }
            if best_vram > 0 {
                return (Some("AMD GPU".to_string()), best_vram, 1, false);
            }
        }
    }

    // Windows non-NVIDIA fallback: read Display Adapters directly from the registry (~15ms,
    // no 1.5-4s PowerShell + WMI cold start), falling back to a bounded 2s PowerShell query only if needed.
    #[cfg(windows)]
    {
        if let Some(out) = run_quiet(
            "reg",
            &[
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}",
                "/s",
                "/v",
                "DriverDesc",
            ],
        ) {
            for line in out.lines() {
                if let Some((_, val)) = line.split_once("REG_SZ") {
                    let name = val.trim();
                    let low = name.to_ascii_lowercase();
                    if !name.is_empty() && !low.contains("microsoft basic") && !low.contains("virtual") && !low.contains("parsec") {
                        return (Some(name.to_string()), 0, 1, false);
                    }
                }
            }
        }
        if let Some(out) = run_quiet(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Microsoft Basic|Virtual|Parsec' } | Select-Object -First 1 -ExpandProperty Name",
            ],
        ) {
            let name = out.trim();
            if !name.is_empty() {
                return (Some(name.to_string()), 0, 1, false);
            }
        }
    }

    (None, 0, 0, false)
}

fn run_quiet(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    hide_console(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // Drain stdout on a short-lived thread so pipe buffers never deadlock before the timeout fires.
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                return status.success().then(|| String::from_utf8_lossy(&bytes).to_string());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Estimates how well a model of `size_bytes` fits on `hw` (weights + ~18% KV cache overhead).
pub fn fit_for_device(size_bytes: u64, hw: &HardwareInfo) -> FitInfo {
    let gb = size_bytes as f64 / 1_073_741_824.0;
    let needed_gb = (gb * 1.18 + 0.6).max(0.8);
    let rounded_need = (needed_gb * 10.0).round() / 10.0;
    let vram_gb = hw.gpu_vram_bytes as f64 / 1_073_741_824.0;
    let ram_gb = hw.ram_total_bytes as f64 / 1_073_741_824.0;

    if size_bytes == 0 {
        return FitInfo {
            level: "good".into(),
            label: "Ready".into(),
            note: "Size unknown; check available memory before loading.".into(),
            estimated_mem_gb: 0.0,
        };
    }

    if vram_gb > 0.0 && needed_gb <= vram_gb * 0.90 {
        let where_txt = if hw.unified_memory { "Unified GPU" } else { "GPU" };
        return FitInfo {
            level: "great".into(),
            label: format!("Great fit · {where_txt}"),
            note: format!("Needs ~{rounded_need:.1} GB — fits completely in your {vram_gb:.0} GB GPU memory for fast tokens."),
            estimated_mem_gb: rounded_need,
        };
    }

    if ram_gb <= 0.0 {
        return FitInfo {
            level: "good".into(),
            label: "Compatible".into(),
            note: format!("Needs ~{rounded_need:.1} GB of memory."),
            estimated_mem_gb: rounded_need,
        };
    }

    // Hybrid GPU+RAM offload when GPU exists and total VRAM+RAM easily holds the model.
    if vram_gb >= 4.0 && !hw.unified_memory && needed_gb <= (vram_gb + ram_gb * 0.65) && needed_gb <= ram_gb * 0.85 {
        return FitInfo {
            level: "good".into(),
            label: "Good fit · GPU + RAM".into(),
            note: format!("Needs ~{rounded_need:.1} GB — splits layers across your {vram_gb:.0} GB GPU and {ram_gb:.0} GB RAM."),
            estimated_mem_gb: rounded_need,
        };
    }

    if needed_gb <= ram_gb * 0.68 {
        return FitInfo {
            level: "good".into(),
            label: if vram_gb > 0.0 { "Good fit · RAM".into() } else { "Good fit · CPU".into() },
            note: format!("Needs ~{rounded_need:.1} GB out of your {ram_gb:.0} GB system RAM."),
            estimated_mem_gb: rounded_need,
        };
    }

    if needed_gb <= ram_gb * 0.90 {
        return FitInfo {
            level: "tight".into(),
            label: "Tight fit".into(),
            note: format!("Needs ~{rounded_need:.1} GB of your {ram_gb:.0} GB RAM — may run slowly; close heavy apps or choose a smaller quant."),
            estimated_mem_gb: rounded_need,
        };
    }

    FitInfo {
        level: "too_large".into(),
        label: "Too large".into(),
        note: format!("Needs ~{rounded_need:.1} GB, which exceeds your {ram_gb:.0} GB RAM."),
        estimated_mem_gb: rounded_need,
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    const GB: f64 = 1_073_741_824.0;
    const MB: f64 = 1_048_576.0;
    if bytes as f64 >= GB {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{:.0} MB", (bytes as f64 / MB).max(1.0))
    }
}

// ============================================================================
// Data models & persistence (~/.lscode/local_models.json)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    LmStudio,
    Ollama,
    Gguf,
    OpenAiLocal,
}

impl RuntimeKind {
    pub fn label(&self) -> &'static str {
        match self {
            RuntimeKind::LmStudio => "LM Studio",
            RuntimeKind::Ollama => "Ollama",
            RuntimeKind::Gguf => "GGUF",
            RuntimeKind::OpenAiLocal => "Local server",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalModel {
    /// Full LS Code model ID: always starts with "local:".
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Model identifier sent to the local OpenAI API (e.g. "qwen2.5-coder:14b" or LM Studio model key).
    pub api_model: String,
    pub runtime: RuntimeKind,
    /// Base URL for live OpenAI-compatible server (empty for direct GGUF launched via managed runner).
    #[serde(default)]
    pub base_url: String,
    /// Path to .gguf file on disk (shard 1 for multi-shard models), when known.
    #[serde(default)]
    pub path: Option<String>,
    /// Optional sibling multimodal projector .gguf for vision support.
    #[serde(default)]
    pub mmproj_path: Option<String>,
    /// Source label ("LM Studio", "Ollama", "LS Code models", "Jan", custom folder, etc.).
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub quant: String,
    #[serde(default)]
    pub params: String,
    #[serde(default)]
    pub context_length: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub loaded: bool,
    /// True if LS Code owns the file (inside ~/.lscode/models) or it can be removed via Ollama.
    #[serde(default)]
    pub removable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub running: bool,
    pub url: String,
    pub cli_path: Option<String>,
    pub models_count: usize,
    pub note: String,
}

fn default_idle_unload_mins() -> i32 {
    5
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalConfig {
    #[serde(default)]
    pub enabled: Vec<String>,
    #[serde(default)]
    pub catalog: Vec<LocalModel>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub context_overrides: BTreeMap<String, u64>,
    #[serde(default)]
    pub custom_endpoints: Vec<String>,
    /// "lscode" (default) or "lmstudio"
    #[serde(default)]
    pub download_target: String,
    /// Auto-unload local models from GPU/RAM after N minutes of inactivity.
    /// `5` = 5 min (default), `0` = immediately after each turn finishes, `-1` = never auto-unload.
    #[serde(default = "default_idle_unload_mins")]
    pub idle_unload_mins: i32,
    /// Automatically unload the previous local model when switching to a cloud model or another model.
    #[serde(default = "default_true")]
    pub unload_on_switch: bool,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            enabled: Vec::new(),
            catalog: Vec::new(),
            folders: Vec::new(),
            context_overrides: BTreeMap::new(),
            custom_endpoints: Vec::new(),
            download_target: String::new(),
            idle_unload_mins: default_idle_unload_mins(),
            unload_on_switch: default_true(),
        }
    }
}

pub fn config_path() -> PathBuf {
    home_dir().join("local_models.json")
}

pub fn models_dir() -> PathBuf {
    home_dir().join("models")
}

pub fn managed_llama_dir() -> PathBuf {
    home_dir().join("runtimes").join("llama")
}

pub fn load_config() -> LocalConfig {
    let Ok(raw) = std::fs::read_to_string(config_path()) else {
        return LocalConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_config(cfg: &LocalConfig) -> Result<(), String> {
    ensure_home().map_err(|e| format!("Could not prepare LS Code folder: {e}"))?;
    let body = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    write_atomic(&config_path(), body.as_bytes())
}

static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
    }
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
    for attempt in 0..8u32 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 7 => {
                std::thread::sleep(Duration::from_millis(20 * (attempt as u64 + 1)));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("Could not save {}: {e}", path.display()));
            }
        }
    }
    Ok(())
}

// ============================================================================
// Active routes & ModelInfo integration
// ============================================================================

#[derive(Debug, Clone)]
pub struct LocalRoute {
    pub model: LocalModel,
    pub context_length: u64,
}

static ACTIVE_LOCAL: RwLock<Vec<Arc<LocalRoute>>> = RwLock::new(Vec::new());
static LOCAL_ALLOWED: RwLock<bool> = RwLock::new(false);

pub fn is_local_id(model_id: &str) -> bool {
    model_id.starts_with(PREFIX)
}

pub fn route(model_id: &str) -> Option<Arc<LocalRoute>> {
    if !is_local_id(model_id) {
        return None;
    }
    if !*LOCAL_ALLOWED.read().ok()? {
        return None;
    }
    let active = ACTIVE_LOCAL.read().ok()?;
    active.iter().find(|r| r.model.id == model_id).cloned()
}

pub fn why_gone(model_id: &str) -> String {
    if !LOCAL_ALLOWED.read().map(|g| *g).unwrap_or(false) {
        return "local models are switched off at LessStrict at the moment".to_string();
    }
    let cfg = load_config();
    if !cfg.enabled.iter().any(|e| e == model_id) {
        return "it is switched off in Settings > Local models".to_string();
    }
    if !cfg.catalog.iter().any(|m| m.id == model_id) {
        return "it is no longer found on this computer (open Settings > Local models and click Scan device)".to_string();
    }
    "its local runtime is not available right now".to_string()
}

pub fn gone(model_id: &str) -> String {
    format!("{model_id} is a local model, and {}. Choose another model with /model or open Settings > Local models.", why_gone(model_id))
}

/// Appends enabled local models right after LessStrict models (before BYO cloud providers).
/// When `allowed == false`, strips local models and clears active local routes.
pub fn extend(models: &mut Vec<ModelInfo>, allowed: bool) {
    if let Ok(mut g) = LOCAL_ALLOWED.write() {
        *g = allowed;
    }
    models.retain(|m| !m.local);
    if !allowed {
        if let Ok(mut active) = ACTIVE_LOCAL.write() {
            active.clear();
        }
        return;
    }
    let cfg = load_config();
    let enabled_set: HashSet<&str> = cfg.enabled.iter().map(String::as_str).collect();
    let mut routes: Vec<Arc<LocalRoute>> = Vec::new();
    let mut local_infos: Vec<ModelInfo> = Vec::new();

    for m in &cfg.catalog {
        if !enabled_set.contains(m.id.as_str()) {
            continue;
        }
        let ctx = cfg.context_overrides.get(&m.id).copied().filter(|&c| c >= 2048).unwrap_or_else(|| if m.context_length >= 2048 { m.context_length } else { DEFAULT_CONTEXT });
        routes.push(Arc::new(LocalRoute { model: m.clone(), context_length: ctx }));
        local_infos.push(ModelInfo {
            id: m.id.clone(),
            name: m.name.clone(),
            description: Some(format!("{} · {}", m.source, format_bytes(m.size_bytes))),
            context_length: ctx,
            max_output_tokens: 0,
            pricing: Pricing::default(),
            capabilities: Capabilities { vision: m.vision, video: false, audio: false, tools: true, reasoning: m.reasoning },
            effort_levels: Vec::new(),
            default_effort: None,
            free: false,
            free_until: String::new(),
            provider: String::new(),
            local: true,
            local_runtime: m.runtime.label().to_string(),
            local_size: format_bytes(m.size_bytes),
            subscription: String::new(),
            team_name: String::new(),
            team_provider: String::new(),
            team_provider_id: String::new(),
            max_images: None,
            max_image_bytes: None,
            max_single_image_bytes: None,
        });
    }

    if let Ok(mut active) = ACTIVE_LOCAL.write() {
        *active = routes;
    }

    // Insert local models after LessStrict cloud models and before BYO providers for clean grouping.
    let insert_at = models.iter().position(|m| !m.provider.is_empty()).unwrap_or(models.len());
    models.splice(insert_at..insert_at, local_infos);
}

// ============================================================================
// Runtime CLI & Server Discovery + On-Disk GGUF / Ollama Manifest Scanner
// ============================================================================

fn real_user_home() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(h) = crate::settings::TEST_HOME.with(|h| h.borrow().clone()) {
        return Some(h);
    }
    dirs::home_dir()
}

pub fn find_cli(name: &str, extra_candidates: &[PathBuf]) -> Option<PathBuf> {
    for p in extra_candidates {
        if p.is_file() {
            return Some(p.clone());
        }
    }
    let path_var = std::env::var_os("PATH")?;
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    for dir in std::env::split_paths(&path_var) {
        if !dir.is_absolute() {
            continue;
        }
        for ext in exts {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn find_lms_cli() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(h) = real_user_home() {
        if cfg!(windows) {
            extras.push(h.join(".lmstudio").join("bin").join("lms.exe"));
            extras.push(h.join(".cache").join("lm-studio").join("bin").join("lms.exe"));
        } else {
            extras.push(h.join(".lmstudio").join("bin").join("lms"));
            extras.push(h.join(".cache").join("lm-studio").join("bin").join("lms"));
        }
    }
    find_cli("lms", &extras)
}

pub fn find_ollama_cli() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            extras.push(PathBuf::from(local).join("Programs").join("Ollama").join("ollama.exe"));
        }
    } else if cfg!(target_os = "macos") {
        extras.push(PathBuf::from("/usr/local/bin/ollama"));
        extras.push(PathBuf::from("/opt/homebrew/bin/ollama"));
        extras.push(PathBuf::from("/Applications/Ollama.app/Contents/Resources/ollama"));
    } else {
        extras.push(PathBuf::from("/usr/local/bin/ollama"));
        extras.push(PathBuf::from("/usr/bin/ollama"));
    }
    find_cli("ollama", &extras)
}

pub fn find_llama_server() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let mut extras = vec![managed_llama_dir().join(exe)];
    // Some GitHub release archives extract into a nested directory (e.g. build/bin/llama-server.exe).
    if let Ok(rd) = std::fs::read_dir(managed_llama_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                extras.push(p.join(exe));
                extras.push(p.join("bin").join(exe));
            }
        }
    }
    find_cli("llama-server", &extras)
}

static LOCAL_PROBE_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static LOCAL_CHAT_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn local_http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder().no_proxy().timeout(timeout).build().unwrap_or_else(|_| reqwest::Client::new())
}

fn local_probe_client() -> reqwest::Client {
    LOCAL_PROBE_CLIENT
        .get_or_init(|| local_http_client(PROBE_TIMEOUT))
        .clone()
}

/// Dedicated localhost-only streaming client (`no_proxy()`, 600s read timeout for cold model load /
/// long local prompt prefill, no total timeout so multi-minute generations never cut off).
fn local_chat_client() -> reqwest::Client {
    LOCAL_CHAT_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(600))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

/// Resolves Ollama's local base URL, honoring `OLLAMA_HOST` when it points to loopback.
pub fn ollama_base() -> String {
    ollama_base_from(std::env::var("OLLAMA_HOST").ok().as_deref())
}

fn ollama_base_from(raw: Option<&str>) -> String {
    const DEFAULT: &str = "http://127.0.0.1:11434";
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT.to_string();
    };
    let with_scheme = if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else if s.starts_with("0.0.0.0:") {
        format!("http://127.0.0.1:{}", &s["0.0.0.0:".len()..])
    } else if s == "0.0.0.0" {
        DEFAULT.to_string()
    } else if s.contains(':') {
        format!("http://{s}")
    } else {
        format!("http://{s}:11434")
    };
    let normalized = with_scheme
        .replace("://0.0.0.0:", "://127.0.0.1:")
        .trim_end_matches('/')
        .to_string();
    if is_safe_local_url(&normalized) {
        normalized
    } else {
        DEFAULT.to_string()
    }
}

fn remote_http_client(read_secs: u64, total_secs: Option<u64>) -> reqwest::Client {
    let mode = crate::settings::Settings::load().proxy_mode;
    crate::settings::http_client_cached(mode, 15, Some(read_secs), total_secs).unwrap_or_else(|_| reqwest::Client::new())
}

pub struct DiscoveryResult {
    pub hardware: HardwareInfo,
    pub runtimes: Vec<RuntimeStatus>,
    pub models: Vec<LocalModel>,
}

/// Discovers all running local servers, installed CLIs, and downloaded models on this computer,
/// updating `~/.lscode/local_models.json` catalog while preserving user enable toggles.
pub async fn scan_device() -> DiscoveryResult {
    let hw_task = tokio::task::spawn_blocking(detect_hardware);
    let cfg = load_config();
    let client = local_probe_client();

    let (lms_res, ollama_res, llama_live, jan_live, vllm_live, custom_live) = tokio::join!(
        probe_lmstudio(&client),
        probe_ollama(&client),
        probe_openai_local(&client, "http://127.0.0.1:8080/v1", "llama.cpp server"),
        probe_openai_local(&client, "http://127.0.0.1:1337/v1", "Jan"),
        probe_openai_local(&client, "http://127.0.0.1:8000/v1", "vLLM"),
        probe_custom_endpoints(&client, &cfg.custom_endpoints),
    );
    let hw = hw_task.await.unwrap_or_else(|_| detect_hardware());

    let lms_cli = find_lms_cli();
    let ollama_cli = find_ollama_cli();
    let llama_cli = find_llama_server();

    let (lms_running, mut lms_models) = lms_res;
    let (ollama_running, mut ollama_models) = ollama_res;

    // Also inspect Ollama on-disk manifests if Ollama wasn't running (shows downloaded models immediately!).
    if !ollama_running {
        let disk_ollama = tokio::task::spawn_blocking(scan_ollama_manifests).await.unwrap_or_default();
        ollama_models.extend(disk_ollama);
    }

    // Scan GGUF folders on a blocking thread so async tasks stay responsive.
    let extra_folders = cfg.folders.clone();
    let mut disk_ggufs = tokio::task::spawn_blocking(move || scan_gguf_roots(&extra_folders)).await.unwrap_or_default();
    if let Some(active_gguf) = managed_server_gguf() {
        for g in &mut disk_ggufs {
            if g.path.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&active_gguf)) {
                g.loaded = true;
            }
        }
    }

    // Cross-enrich & deduplicate LM Studio live models vs LM Studio on-disk GGUFs.
    let mut lm_keys_matched: HashSet<usize> = HashSet::new();
    for lm in &mut lms_models {
        let needle = normalize_key(&lm.api_model);
        for (idx, g) in disk_ggufs.iter().enumerate() {
            if g.source == "LM Studio" && (normalize_key(&g.name).contains(&needle) || needle.contains(&normalize_key(&g.name)) || g.path.as_deref().is_some_and(|p| normalize_key(p).contains(&needle))) {
                if lm.size_bytes == 0 {
                    lm.size_bytes = g.size_bytes;
                }
                if lm.quant.is_empty() {
                    lm.quant = g.quant.clone();
                }
                if lm.params.is_empty() {
                    lm.params = g.params.clone();
                }
                if lm.path.is_none() {
                    lm.path = g.path.clone();
                }
                if lm.mmproj_path.is_none() && g.mmproj_path.is_some() {
                    lm.mmproj_path = g.mmproj_path.clone();
                    lm.vision = true;
                }
                lm_keys_matched.insert(idx);
                break;
            }
        }
    }
    let mut idx = 0usize;
    disk_ggufs.retain(|_| {
        let keep = !lm_keys_matched.contains(&idx);
        idx += 1;
        keep
    });

    // If LM Studio is installed (even when not running), GGUFs inside LM Studio's folder can be run
    // via LM Studio OR managed llama-server. Keep runtime = Gguf for direct runner fallback, or
    // LmStudio when only lms is available.
    let mut all: Vec<LocalModel> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut push_unique = |m: LocalModel| {
        if seen_ids.insert(m.id.clone()) {
            all.push(m);
        }
    };

    for m in lms_models {
        push_unique(m);
    }
    for m in ollama_models {
        push_unique(m);
    }
    for m in disk_ggufs {
        push_unique(m);
    }
    for m in llama_live.1 {
        push_unique(m);
    }
    for m in jan_live.1 {
        push_unique(m);
    }
    for m in vllm_live.1 {
        push_unique(m);
    }
    for m in custom_live {
        push_unique(m);
    }

    // Re-read config before sorting/saving so concurrent toggles/folders/endpoints made during scan are preserved.
    let mut latest_cfg = load_config();

    // Sort: loaded first, then enabled, then LM Studio / Ollama / GGUF, then name.
    let enabled_set: HashSet<&str> = latest_cfg.enabled.iter().map(String::as_str).collect();
    all.sort_by(|a, b| {
        b.loaded
            .cmp(&a.loaded)
            .then_with(|| enabled_set.contains(b.id.as_str()).cmp(&enabled_set.contains(a.id.as_str())))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let lms_count = all.iter().filter(|m| m.runtime == RuntimeKind::LmStudio || m.source == "LM Studio").count();
    let ollama_count = all.iter().filter(|m| m.runtime == RuntimeKind::Ollama).count();
    let gguf_count = all.iter().filter(|m| m.runtime == RuntimeKind::Gguf).count();
    let ollama_url = ollama_base();

    let runtimes = vec![
        RuntimeStatus {
            id: "lmstudio".into(),
            name: "LM Studio".into(),
            installed: lms_cli.is_some() || lms_running || lms_count > 0,
            running: lms_running,
            url: "http://127.0.0.1:1234/v1".into(),
            cli_path: lms_cli.as_ref().map(|p| p.display().to_string()),
            models_count: lms_count,
            note: if lms_running {
                "Server listening on port 1234".into()
            } else if lms_cli.is_some() {
                "Installed — LS Code can start the LM Studio server automatically".into()
            } else if lms_count > 0 {
                "Models found on disk — open LM Studio or use built-in runner".into()
            } else {
                "Not detected".into()
            },
        },
        RuntimeStatus {
            id: "ollama".into(),
            name: "Ollama".into(),
            installed: ollama_cli.is_some() || ollama_running || ollama_count > 0,
            running: ollama_running,
            url: ollama_url.clone(),
            cli_path: ollama_cli.as_ref().map(|p| p.display().to_string()),
            models_count: ollama_count,
            note: if ollama_running {
                format!("Server listening at {ollama_url} (native num_ctx)")
            } else if ollama_cli.is_some() {
                "Installed — LS Code can start Ollama automatically".into()
            } else {
                "Not detected".into()
            },
        },
        RuntimeStatus {
            id: "llama".into(),
            name: "Built-in GGUF runner (llama.cpp)".into(),
            installed: llama_cli.is_some(),
            running: llama_live.0 || managed_server_active().is_some(),
            url: managed_server_active().map(|(_, u)| u).unwrap_or_else(|| "http://127.0.0.1:8080/v1".into()),
            cli_path: llama_cli.as_ref().map(|p| p.display().to_string()),
            models_count: gguf_count,
            note: if let Some((ref mname, _)) = managed_server_active() {
                format!("Running {mname}")
            } else if llama_cli.is_some() {
                "Ready — launches GGUF files on demand with GPU acceleration".into()
            } else {
                "Optional one-click install to run any downloaded GGUF directly without LM Studio or Ollama".into()
            },
        },
    ];

    // Save refreshed catalog while preserving user's enabled toggles & settings.
    latest_cfg.catalog = all.clone();
    let _ = save_config(&latest_cfg);

    DiscoveryResult { hardware: hw, runtimes, models: all }
}

async fn probe_lmstudio(client: &reqwest::Client) -> (bool, Vec<LocalModel>) {
    // Try rich LM Studio v0 API first (returns ALL downloaded models, not just loaded ones!).
    match client.get("http://127.0.0.1:1234/api/v0/models").send().await {
        Ok(res) if res.status().is_success() => {
            if let Ok(v) = res.json::<Value>().await {
                return (true, parse_lmstudio_v0(&v));
            }
        }
        Ok(_) => {}
        // Connection refused / timeout means LM Studio is not listening; skip redundant /v1 probe.
        Err(e) if e.is_connect() || e.is_timeout() => return (false, Vec::new()),
        Err(_) => {}
    }
    // Fallback to OpenAI-compatible /v1/models when server responded with 404 on /api/v0.
    if let Ok(res) = client.get("http://127.0.0.1:1234/v1/models").send().await {
        if res.status().is_success() {
            if let Ok(v) = res.json::<Value>().await {
                return (true, parse_openai_models(&v, "http://127.0.0.1:1234/v1", RuntimeKind::LmStudio, "LM Studio"));
            }
        }
    }
    (false, Vec::new())
}

pub fn parse_lmstudio_v0(v: &Value) -> Vec<LocalModel> {
    let Some(arr) = v.get("data").and_then(Value::as_array) else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let mtype = item.get("type").and_then(Value::as_str).unwrap_or("llm");
        if mtype == "embeddings" || mtype == "embedding" {
            continue;
        }
        let Some(id_raw) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if looks_non_chat(id_raw) {
            continue;
        }
        let state = item.get("state").and_then(Value::as_str).unwrap_or("");
        let quant = item.get("quantization").and_then(Value::as_str).unwrap_or("").to_string();
        let ctx = item
            .get("loaded_context_length")
            .or_else(|| item.get("max_context_length"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_CONTEXT);
        let vision = mtype == "vlm" || looks_vision(id_raw);
        let name = pretty_model_name(id_raw);
        let params = extract_params(id_raw);
        out.push(LocalModel {
            id: format!("{PREFIX}lmstudio/{}", clean_id_segment(id_raw)),
            name,
            api_model: id_raw.to_string(),
            runtime: RuntimeKind::LmStudio,
            base_url: "http://127.0.0.1:1234/v1".to_string(),
            path: None,
            mmproj_path: None,
            source: "LM Studio".to_string(),
            size_bytes: 0,
            quant,
            params,
            context_length: ctx,
            vision,
            reasoning: looks_reasoning(id_raw),
            loaded: state == "loaded",
            removable: false,
        });
    }
    out
}

async fn probe_ollama(client: &reqwest::Client) -> (bool, Vec<LocalModel>) {
    let base = ollama_base();
    let Ok(res) = client.get(format!("{base}/api/tags")).send().await else {
        return (false, Vec::new());
    };
    if !res.status().is_success() {
        return (false, Vec::new());
    }
    let Ok(v) = res.json::<Value>().await else {
        return (true, Vec::new());
    };
    // Also probe /api/ps to know which models are currently loaded in VRAM!
    let mut loaded_names: HashSet<String> = HashSet::new();
    if let Ok(ps) = client.get(format!("{base}/api/ps")).send().await {
        if let Ok(pv) = ps.json::<Value>().await {
            if let Some(arr) = pv.get("models").and_then(Value::as_array) {
                for m in arr {
                    if let Some(n) = m.get("name").and_then(Value::as_str) {
                        loaded_names.insert(n.to_string());
                    }
                }
            }
        }
    }
    (true, parse_ollama_tags(&v, &loaded_names))
}

pub fn parse_ollama_tags(v: &Value, loaded: &HashSet<String>) -> Vec<LocalModel> {
    let Some(arr) = v.get("models").and_then(Value::as_array) else { return Vec::new() };
    let base = ollama_base();
    let mut out = Vec::new();
    for item in arr {
        let Some(tag) = item.get("name").or_else(|| item.get("model")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if looks_non_chat(tag) {
            continue;
        }
        let size_bytes = item.get("size").and_then(Value::as_u64).unwrap_or(0);
        let details = item.get("details");
        let quant = details.and_then(|d| d.get("quantization_level")).and_then(Value::as_str).unwrap_or("").to_string();
        let params = details.and_then(|d| d.get("parameter_size")).and_then(Value::as_str).unwrap_or("").to_string();
        out.push(LocalModel {
            id: format!("{PREFIX}ollama/{}", clean_id_segment(tag)),
            name: pretty_ollama_name(tag),
            api_model: tag.to_string(),
            runtime: RuntimeKind::Ollama,
            base_url: base.clone(),
            path: None,
            mmproj_path: None,
            source: "Ollama".to_string(),
            size_bytes,
            quant,
            params: if params.is_empty() { extract_params(tag) } else { params },
            context_length: DEFAULT_CONTEXT,
            vision: looks_vision(tag),
            reasoning: looks_reasoning(tag),
            loaded: loaded.contains(tag),
            removable: true,
        });
    }
    out
}

async fn probe_openai_local(client: &reqwest::Client, base_url: &str, source: &str) -> (bool, Vec<LocalModel>) {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let Ok(res) = client.get(&url).send().await else { return (false, Vec::new()) };
    if !res.status().is_success() {
        return (false, Vec::new());
    }
    let Ok(v) = res.json::<Value>().await else { return (true, Vec::new()) };
    (true, parse_openai_models(&v, base_url, RuntimeKind::OpenAiLocal, source))
}

async fn probe_custom_endpoints(client: &reqwest::Client, endpoints: &[String]) -> Vec<LocalModel> {
    let mut out = Vec::new();
    for ep in endpoints {
        let clean = ep.trim().trim_end_matches('/');
        if !is_safe_local_url(clean) {
            continue;
        }
        let (_, list) = probe_openai_local(client, clean, clean).await;
        out.extend(list);
    }
    out
}

fn parse_openai_models(v: &Value, base_url: &str, runtime: RuntimeKind, source: &str) -> Vec<LocalModel> {
    let arr = v.get("data").or_else(|| v.get("models")).and_then(Value::as_array).or_else(|| v.as_array());
    let Some(arr) = arr else { return Vec::new() };
    let rt_slug = match runtime {
        RuntimeKind::LmStudio => "lmstudio",
        RuntimeKind::Ollama => "ollama",
        RuntimeKind::Gguf => "gguf",
        RuntimeKind::OpenAiLocal => "server",
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(mid) = item.get("id").or_else(|| item.get("name")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if looks_non_chat(mid) {
            continue;
        }
        let ctx = item.get("context_length").or_else(|| item.get("max_model_len")).and_then(Value::as_u64).unwrap_or(DEFAULT_CONTEXT);
        out.push(LocalModel {
            id: format!("{PREFIX}{rt_slug}/{}", clean_id_segment(mid)),
            name: pretty_model_name(mid),
            api_model: mid.to_string(),
            runtime: runtime.clone(),
            base_url: base_url.trim_end_matches('/').to_string(),
            path: None,
            mmproj_path: None,
            source: source.to_string(),
            size_bytes: 0,
            quant: extract_quant(mid),
            params: extract_params(mid),
            context_length: ctx,
            vision: looks_vision(mid),
            reasoning: looks_reasoning(mid),
            loaded: true,
            removable: false,
        });
    }
    out
}

fn ollama_manifest_tag(parts: &[String]) -> Option<String> {
    if parts.len() < 3 {
        return None;
    }
    let tag = parts.last()?;
    if parts.len() == 3 {
        let (ns, model) = (&parts[0], &parts[1]);
        return Some(if ns == "library" { format!("{model}:{tag}") } else { format!("{ns}/{model}:{tag}") });
    }
    // 4+ segments: `<registry>/<namespace>/<model...>/<tag>`
    let registry = &parts[0];
    let middle = &parts[1..parts.len() - 1];
    if registry == "registry.ollama.ai" {
        if middle.len() == 2 && middle[0] == "library" {
            Some(format!("{}:{tag}", middle[1]))
        } else {
            Some(format!("{}:{tag}", middle.join("/")))
        }
    } else {
        // Preserve non-default registries like `hf.co/unsloth/Qwen3-8B-GGUF:Q4_K_M`!
        Some(format!("{registry}/{}:{tag}", middle.join("/")))
    }
}

/// Scans Ollama's on-disk manifests directory (`~/.ollama/models/manifests` or `OLLAMA_MODELS`)
/// so already-downloaded Ollama models appear even when `ollama serve` is currently stopped.
pub fn scan_ollama_manifests() -> Vec<LocalModel> {
    let root = std::env::var_os("OLLAMA_MODELS")
        .map(PathBuf::from)
        .or_else(|| real_user_home().map(|h| h.join(".ollama").join("models")));
    let Some(root) = root else { return Vec::new() };
    let manifests = root.join("manifests");
    if !manifests.is_dir() {
        return Vec::new();
    }
    let base = ollama_base();
    let mut out = Vec::new();
    let mut files = Vec::new();
    collect_files(&manifests, 0, &mut files, &mut 0);
    for file in files {
        let Ok(rel) = file.strip_prefix(&manifests) else { continue };
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
        let Some(full_tag) = ollama_manifest_tag(&parts) else { continue };
        if looks_non_chat(&full_tag) {
            continue;
        }
        // Read manifest JSON to sum layer sizes cleanly.
        let mut size_bytes = 0u64;
        if let Ok(raw) = std::fs::read_to_string(&file) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(layers) = v.get("layers").and_then(Value::as_array) {
                    for l in layers {
                        size_bytes += l.get("size").and_then(Value::as_u64).unwrap_or(0);
                    }
                }
            }
        }
        out.push(LocalModel {
            id: format!("{PREFIX}ollama/{}", clean_id_segment(&full_tag)),
            name: pretty_ollama_name(&full_tag),
            api_model: full_tag.clone(),
            runtime: RuntimeKind::Ollama,
            base_url: base.clone(),
            path: None,
            mmproj_path: None,
            source: "Ollama".to_string(),
            size_bytes,
            quant: String::new(),
            params: extract_params(&full_tag),
            context_length: DEFAULT_CONTEXT,
            vision: looks_vision(&full_tag),
            reasoning: looks_reasoning(&full_tag),
            loaded: false,
            removable: true,
        });
    }
    out
}

/// Scans standard GGUF folders (LM Studio, LS Code, Jan, GPT4All, plus custom user folders).
pub fn scan_gguf_roots(extra_folders: &[String]) -> Vec<LocalModel> {
    let mut roots: Vec<(PathBuf, String, bool)> = Vec::new();
    let lscode_dir = models_dir();
    roots.push((lscode_dir.clone(), "LS Code".to_string(), true));

    if let Some(h) = real_user_home() {
        roots.push((h.join(".lmstudio").join("models"), "LM Studio".to_string(), false));
        roots.push((h.join(".cache").join("lm-studio").join("models"), "LM Studio".to_string(), false));
        #[cfg(windows)]
        if let Some(app) = std::env::var_os("APPDATA") {
            roots.push((PathBuf::from(app).join("Jan").join("data").join("models"), "Jan".to_string(), false));
        }
        roots.push((h.join("jan").join("models"), "Jan".to_string(), false));
        #[cfg(windows)]
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            roots.push((PathBuf::from(local).join("nomic.ai").join("GPT4All"), "GPT4All".to_string(), false));
        }
        #[cfg(not(windows))]
        roots.push((h.join(".local").join("share").join("nomic.ai").join("GPT4All"), "GPT4All".to_string(), false));
    }

    for f in extra_folders {
        let p = PathBuf::from(f.trim());
        if p.is_dir() {
            let label = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Custom folder".to_string());
            roots.push((p, label, false));
        }
    }

    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<LocalModel> = Vec::new();

    for (root, source, removable) in roots {
        if !root.is_dir() {
            continue;
        }
        let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if !seen_dirs.insert(canon) {
            continue;
        }
        out.extend(scan_gguf_dir(&root, &source, removable));
    }
    out
}

fn mmproj_rank(p: &Path) -> u8 {
    let up = p.file_name().map(|n| n.to_string_lossy().to_ascii_uppercase()).unwrap_or_default();
    if up.contains("BF16") {
        0
    } else if up.contains("F16") || up.contains("FP16") {
        1
    } else if up.contains("Q8_0") {
        2
    } else {
        3
    }
}

fn stem_tokens(s: &str) -> Vec<String> {
    const NOISE: &[&str] = &[
        "mmproj", "model", "gguf", "bf16", "f16", "fp16", "f32", "q8", "q6", "q5", "q4", "q3", "q2", "iq4", "iq3", "iq2", "k", "m", "s", "l", "xl", "xs", "xxs", "0", "instruct", "chat", "it",
    ];
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| t.len() >= 2 && !NOISE.contains(&t.as_str()))
        .collect()
}

fn match_mmproj(stem: &str, single_model_in_dir: bool, mmproj_files: &[PathBuf]) -> Option<PathBuf> {
    if mmproj_files.is_empty() {
        return None;
    }
    if single_model_in_dir {
        return Some(mmproj_files[0].clone());
    }
    let m_tokens = stem_tokens(stem);
    if m_tokens.is_empty() {
        return None;
    }
    let mut best: Option<(usize, u8, &PathBuf)> = None;
    for mm in mmproj_files {
        let mm_name = mm.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mm_tokens = stem_tokens(&mm_name);
        if mm_tokens.is_empty() {
            continue;
        }
        let shared = mm_tokens.iter().filter(|t| m_tokens.iter().any(|mt| mt == *t)).count();
        // Require all tokens of a short mmproj name (or at least 2 meaningful family/size tokens) to overlap
        // so unrelated models in a flat folder never inherit another model's vision projector!
        let needed = mm_tokens.len().min(2);
        if shared >= needed {
            let rank = mmproj_rank(mm);
            let better = match best {
                None => true,
                Some((best_shared, best_rank, _)) => shared > best_shared || (shared == best_shared && rank < best_rank),
            };
            if better {
                best = Some((shared, rank, mm));
            }
        }
    }
    best.map(|(_, _, p)| p.clone())
}

pub fn scan_gguf_dir(root: &Path, source: &str, removable: bool) -> Vec<LocalModel> {
    let mut files = Vec::new();
    let mut visited = 0usize;
    collect_files(root, 0, &mut files, &mut visited);

    // Group files by parent directory so we can pair mmproj*.gguf and merge sharded GGUFs cleanly!
    let mut by_dir: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for f in files {
        let is_gguf = f.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
        if !is_gguf {
            continue;
        }
        if let Some(parent) = f.parent() {
            by_dir.entry(parent.to_path_buf()).or_default().push(f);
        }
    }

    let mut out = Vec::new();
    for (dir, mut ggufs) in by_dir {
        ggufs.sort();
        // Identify multimodal projector companion files (never show as standalone models!),
        // preferring full-precision BF16/F16 projectors over quantized ones.
        let mut mmproj_files: Vec<PathBuf> = ggufs
            .iter()
            .filter(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase().contains("mmproj")).unwrap_or(false))
            .cloned()
            .collect();
        mmproj_files.sort_by_key(|p| (mmproj_rank(p), p.clone()));

        // Group sharded models (e.g. foo-00001-of-00004.gguf + foo-00002-of-00004.gguf -> single entry).
        let mut shards: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        for p in ggufs {
            let fname = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let low = fname.to_ascii_lowercase();
            if low.contains("mmproj") || looks_non_chat(&low) {
                continue;
            }
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            if size < 10_000_000 {
                // Skip tiny partial/metadata stubs (<10 MB).
                continue;
            }
            let group_key = strip_shard_suffix(&fname);
            let entry = shards.entry(group_key).or_insert_with(|| (p.clone(), 0));
            entry.1 += size;
            // Always prefer shard 00001 as the entry path passed to llama-server.
            if low.contains("-00001-of-") {
                entry.0 = p;
            }
        }

        let single_model_in_dir = shards.len() == 1;
        let rel_dir = dir.strip_prefix(root).ok().map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        for (base_stem, (primary_path, total_size)) in shards {
            let stem = base_stem.strip_suffix(".gguf").or_else(|| base_stem.strip_suffix(".GGUF")).unwrap_or(&base_stem);
            let mmproj = match_mmproj(stem, single_model_in_dir, &mmproj_files);
            let quant = extract_quant(stem);
            let params = extract_params(stem).or_else_empty(|| extract_params(&rel_dir));
            let name = pretty_gguf_name(stem, &rel_dir);
            let slug_src = if rel_dir.is_empty() { stem.to_string() } else { format!("{rel_dir}/{stem}") };
            out.push(LocalModel {
                id: format!("{PREFIX}gguf/{}", clean_id_segment(&slug_src)),
                name,
                api_model: stem.to_string(),
                runtime: RuntimeKind::Gguf,
                base_url: String::new(),
                path: Some(primary_path.display().to_string()),
                mmproj_path: mmproj.as_ref().map(|m| m.display().to_string()),
                source: source.to_string(),
                size_bytes: total_size,
                quant,
                params,
                context_length: DEFAULT_CONTEXT,
                vision: mmproj.is_some() || looks_vision(stem) || looks_vision(&rel_dir),
                reasoning: looks_reasoning(stem) || looks_reasoning(&rel_dir),
                loaded: false,
                removable,
            });
        }
    }
    out
}

trait StrEmptyExt {
    fn or_else_empty<F: FnOnce() -> String>(self, f: F) -> String;
}
impl StrEmptyExt for String {
    fn or_else_empty<F: FnOnce() -> String>(self, f: F) -> String {
        if self.is_empty() { f() } else { self }
    }
}

fn collect_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, visited: &mut usize) {
    if depth > MAX_SCAN_DEPTH || *visited >= MAX_SCAN_ENTRIES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        *visited += 1;
        if *visited >= MAX_SCAN_ENTRIES {
            break;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            collect_files(&path, depth + 1, out, visited);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

pub fn strip_shard_suffix(filename: &str) -> String {
    let low = filename.to_ascii_lowercase();
    if let Some(pos) = low.rfind("-of-") {
        if pos >= 6 {
            let before = &filename[..pos];
            if let Some(dash) = before.rfind('-') {
                let digits = &before[dash + 1..];
                if digits.len() == 5 && digits.chars().all(|c| c.is_ascii_digit()) {
                    return format!("{}.gguf", &filename[..dash]);
                }
            }
        }
    }
    filename.to_string()
}

pub fn extract_quant(text: &str) -> String {
    let upper = text.to_ascii_uppercase();
    for pat in [
        "IQ1_S", "IQ1_M", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ2_M", "IQ3_XXS", "IQ3_XS", "IQ3_S", "IQ3_M", "IQ4_XS", "IQ4_NL",
        "Q2_K_L", "Q2_K", "Q3_K_XL", "Q3_K_L", "Q3_K_M", "Q3_K_S", "Q4_K_XL", "Q4_K_M", "Q4_K_S", "Q4_K_L", "Q4_K", "Q4_0", "Q4_1",
        "Q5_K_XL", "Q5_K_M", "Q5_K_S", "Q5_K_L", "Q5_K", "Q5_0", "Q5_1", "Q6_K_XL", "Q6_K", "Q8_0", "MXFP4", "BF16", "F16", "FP16",
    ] {
        if upper.contains(pat) {
            return pat.to_string();
        }
    }
    String::new()
}

pub fn extract_params(text: &str) -> String {
    // Matches patterns like "7B", "14B", "32B", "3.8B", "35B-A3B", "122B-A10B", "0.5B".
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b'b' | b'B') {
                let after = j + 1;
                if after == bytes.len() || !bytes[after].is_ascii_alphanumeric() {
                    // Check for MoE active params suffix like -A3B or -A10B
                    let mut end = after;
                    if end + 3 <= bytes.len() && matches!(bytes[end], b'-' | b'_') && matches!(bytes[end + 1], b'a' | b'A') && bytes[end + 2].is_ascii_digit() {
                        let mut k = end + 2;
                        while k < bytes.len() && (bytes[k].is_ascii_digit() || bytes[k] == b'.') {
                            k += 1;
                        }
                        if k < bytes.len() && matches!(bytes[k], b'b' | b'B') {
                            end = k + 1;
                        }
                    }
                    return text[i..end].to_ascii_uppercase().replace('_', "-");
                }
            }
        }
    }
    String::new()
}

fn looks_non_chat(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    ["embed", "bge-", "e5-", "nomic-embed", "mxbai-embed", "rerank", "whisper", "tts", "kokoro", "flux", "sdxl", "stable-diffusion"]
        .iter()
        .any(|k| low.contains(k))
}

fn looks_vision(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    ["vision", "-vl", "_vl", "llava", "pixtral", "gemma-3", "gemma3", "qwen2.5-vl", "qwen3-vl", "minicpm-v", "internvl"]
        .iter()
        .any(|k| low.contains(k))
}

fn looks_reasoning(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    ["r1", "qwq", "qwen3", "think", "reason", "o1", "o3", "deepseek-r"].iter().any(|k| low.contains(k))
}

fn pretty_model_name(raw: &str) -> String {
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    tail.strip_suffix(".gguf").or_else(|| tail.strip_suffix(".GGUF")).unwrap_or(tail).replace('_', " ")
}

fn pretty_ollama_name(tag: &str) -> String {
    if let Some((base, ver)) = tag.split_once(':') {
        if ver == "latest" { base.to_string() } else { format!("{base} ({ver})") }
    } else {
        tag.to_string()
    }
}

fn pretty_gguf_name(stem: &str, rel_dir: &str) -> String {
    let base = stem.replace('_', " ");
    if base.len() >= 6 {
        base
    } else if let Some(folder) = rel_dir.rsplit('/').next().filter(|s| !s.is_empty()) {
        format!("{folder} · {base}")
    } else {
        base
    }
}

fn clean_id_segment(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.len() <= 72 { trimmed.to_string() } else { trimmed[trimmed.len() - 72..].trim_start_matches('-').to_string() }
}

fn normalize_key(s: &str) -> String {
    s.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

pub fn is_safe_local_url(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = u.host_str() else { return false };
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

// ============================================================================
// Curated Device-Smart Recommended Catalog + Live Hugging Face GGUF Search
// ============================================================================

pub struct RecommendedSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub family: &'static str,
    pub category: &'static str,
    pub about: &'static str,
    pub params: &'static str,
    pub quant: &'static str,
    pub size_gb: f64,
    pub context: u64,
    pub vision: bool,
    pub reasoning: bool,
    pub ollama_tag: &'static str,
    pub hf_repo: &'static str,
    pub hf_file: &'static str,
}

pub const RECOMMENDED: &[RecommendedSpec] = &[
    RecommendedSpec {
        id: "qwen2.5-coder-3b",
        name: "Qwen2.5-Coder 3B",
        family: "Qwen",
        category: "Fast",
        about: "Ultra-fast local coding model for laptops and low-RAM machines",
        params: "3B",
        quant: "Q4_K_M",
        size_gb: 2.0,
        context: 32_768,
        vision: false,
        reasoning: false,
        ollama_tag: "qwen2.5-coder:3b",
        hf_repo: "Qwen/Qwen2.5-Coder-3B-Instruct-GGUF",
        hf_file: "qwen2.5-coder-3b-instruct-q4_k_m.gguf",
    },
    RecommendedSpec {
        id: "qwen3-4b",
        name: "Qwen3 4B",
        family: "Qwen",
        category: "Fast",
        about: "Compact reasoning + tool-calling model that runs smoothly on almost any PC",
        params: "4B",
        quant: "Q4_K_M",
        size_gb: 2.5,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "qwen3:4b",
        hf_repo: "Qwen/Qwen3-4B-GGUF",
        hf_file: "Qwen3-4B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "llama3.2-3b",
        name: "Llama 3.2 3B",
        family: "Llama",
        category: "Fast",
        about: "Snappy everyday assistant for quick edits and explanations",
        params: "3B",
        quant: "Q4_K_M",
        size_gb: 2.0,
        context: 65_536,
        vision: false,
        reasoning: false,
        ollama_tag: "llama3.2:3b",
        hf_repo: "bartowski/Llama-3.2-3B-Instruct-GGUF",
        hf_file: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "gemma3-4b",
        name: "Gemma 3 4B",
        family: "Gemma",
        category: "Vision",
        about: "Lightweight multimodal model with strong coding and image understanding",
        params: "4B",
        quant: "Q4_K_M",
        size_gb: 3.3,
        context: 65_536,
        vision: true,
        reasoning: false,
        ollama_tag: "gemma3:4b",
        hf_repo: "bartowski/google_gemma-3-4b-it-GGUF",
        hf_file: "google_gemma-3-4b-it-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "qwen2.5-coder-7b",
        name: "Qwen2.5-Coder 7B",
        family: "Qwen",
        category: "Coding",
        about: "Best-in-class 7B local coding specialist for 8 GB VRAM / 16 GB RAM machines",
        params: "7B",
        quant: "Q4_K_M",
        size_gb: 4.7,
        context: 32_768,
        vision: false,
        reasoning: false,
        ollama_tag: "qwen2.5-coder:7b",
        hf_repo: "Qwen/Qwen2.5-Coder-7B-Instruct-GGUF",
        hf_file: "qwen2.5-coder-7b-instruct-q4_k_m.gguf",
    },
    RecommendedSpec {
        id: "qwen3-8b",
        name: "Qwen3 8B",
        family: "Qwen",
        category: "Reasoning",
        about: "Strong hybrid thinking and agentic tool calling in a nimble 8B footprint",
        params: "8B",
        quant: "Q4_K_M",
        size_gb: 5.0,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "qwen3:8b",
        hf_repo: "Qwen/Qwen3-8B-GGUF",
        hf_file: "Qwen3-8B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "deepseek-r1-8b",
        name: "DeepSeek-R1 8B",
        family: "DeepSeek",
        category: "Reasoning",
        about: "Step-by-step reasoning distilled into an 8B model for debugging and math",
        params: "8B",
        quant: "Q4_K_M",
        size_gb: 4.9,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "deepseek-r1:8b",
        hf_repo: "bartowski/DeepSeek-R1-Distill-Llama-8B-GGUF",
        hf_file: "DeepSeek-R1-Distill-Llama-8B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "llama3.1-8b",
        name: "Llama 3.1 8B",
        family: "Llama",
        category: "Coding",
        about: "Reliable general-purpose model with solid tool calling and long context",
        params: "8B",
        quant: "Q4_K_M",
        size_gb: 4.9,
        context: 65_536,
        vision: false,
        reasoning: false,
        ollama_tag: "llama3.1:8b",
        hf_repo: "bartowski/Meta-Llama-3.1-8B-Instruct-GGUF",
        hf_file: "Meta-Llama-3.1-8B-Instruct-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "gemma3-12b",
        name: "Gemma 3 12B",
        family: "Gemma",
        category: "Vision",
        about: "Sharp multimodal model for UI screenshots, docs, and general engineering",
        params: "12B",
        quant: "Q4_K_M",
        size_gb: 8.1,
        context: 65_536,
        vision: true,
        reasoning: false,
        ollama_tag: "gemma3:12b",
        hf_repo: "bartowski/google_gemma-3-12b-it-GGUF",
        hf_file: "google_gemma-3-12b-it-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "qwen2.5-coder-14b",
        name: "Qwen2.5-Coder 14B",
        family: "Qwen",
        category: "Coding",
        about: "Sweet-spot local coding powerhouse for 12–16 GB VRAM or 24–32 GB RAM",
        params: "14B",
        quant: "Q4_K_M",
        size_gb: 9.0,
        context: 32_768,
        vision: false,
        reasoning: false,
        ollama_tag: "qwen2.5-coder:14b",
        hf_repo: "Qwen/Qwen2.5-Coder-14B-Instruct-GGUF",
        hf_file: "qwen2.5-coder-14b-instruct-q4_k_m.gguf",
    },
    RecommendedSpec {
        id: "qwen3-14b",
        name: "Qwen3 14B",
        family: "Qwen",
        category: "Reasoning",
        about: "High-accuracy local reasoning, code generation, and multi-step tool use",
        params: "14B",
        quant: "Q4_K_M",
        size_gb: 9.3,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "qwen3:14b",
        hf_repo: "Qwen/Qwen3-14B-GGUF",
        hf_file: "Qwen3-14B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "phi4-14b",
        name: "Phi-4 14B",
        family: "Phi",
        category: "Reasoning",
        about: "Compact 14B model that punches well above its weight on algorithms and logic",
        params: "14B",
        quant: "Q4_K_M",
        size_gb: 9.1,
        context: 16_384,
        vision: false,
        reasoning: false,
        ollama_tag: "phi4:14b",
        hf_repo: "bartowski/phi-4-GGUF",
        hf_file: "phi-4-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "devstral-24b",
        name: "Devstral Small 24B",
        family: "Mistral",
        category: "Coding",
        about: "Agentic software engineering model built specifically for multi-file codebase edits",
        params: "24B",
        quant: "Q4_K_M",
        size_gb: 14.3,
        context: 65_536,
        vision: false,
        reasoning: false,
        ollama_tag: "devstral:24b",
        hf_repo: "mistralai/Devstral-Small-2505_gguf",
        hf_file: "devstralQ4_K_M.gguf",
    },
    RecommendedSpec {
        id: "qwen3-30b-a3b",
        name: "Qwen3 30B-A3B (MoE)",
        family: "Qwen",
        category: "Coding",
        about: "Mixture-of-Experts with 30B knowledge and blazing-fast 3B active token speed",
        params: "30B-A3B",
        quant: "Q4_K_M",
        size_gb: 18.6,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "qwen3:30b-a3b",
        hf_repo: "Qwen/Qwen3-30B-A3B-GGUF",
        hf_file: "Qwen3-30B-A3B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "gemma3-27b",
        name: "Gemma 3 27B",
        family: "Gemma",
        category: "Vision",
        about: "Flagship local multimodal model for 24 GB VRAM / 32+ GB unified memory",
        params: "27B",
        quant: "Q4_K_M",
        size_gb: 17.4,
        context: 65_536,
        vision: true,
        reasoning: false,
        ollama_tag: "gemma3:27b",
        hf_repo: "bartowski/google_gemma-3-27b-it-GGUF",
        hf_file: "google_gemma-3-27b-it-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "qwen2.5-coder-32b",
        name: "Qwen2.5-Coder 32B",
        family: "Qwen",
        category: "Coding",
        about: "Frontier-grade local coding model for 24 GB+ VRAM or 32–64 GB RAM workstations",
        params: "32B",
        quant: "Q4_K_M",
        size_gb: 19.9,
        context: 32_768,
        vision: false,
        reasoning: false,
        ollama_tag: "qwen2.5-coder:32b",
        hf_repo: "Qwen/Qwen2.5-Coder-32B-Instruct-GGUF",
        hf_file: "qwen2.5-coder-32b-instruct-q4_k_m.gguf",
    },
    RecommendedSpec {
        id: "qwen3-32b",
        name: "Qwen3 32B",
        family: "Qwen",
        category: "Reasoning",
        about: "Deep architectural reasoning and tool-use powerhouse for high-memory workstations",
        params: "32B",
        quant: "Q4_K_M",
        size_gb: 20.2,
        context: 32_768,
        vision: false,
        reasoning: true,
        ollama_tag: "qwen3:32b",
        hf_repo: "Qwen/Qwen3-32B-GGUF",
        hf_file: "Qwen3-32B-Q4_K_M.gguf",
    },
    RecommendedSpec {
        id: "llama3.3-70b",
        name: "Llama 3.3 70B",
        family: "Llama",
        category: "Coding",
        about: "Workstation-class 70B model for 48–64+ GB VRAM or Apple Silicon Max/Ultra",
        params: "70B",
        quant: "Q4_K_M",
        size_gb: 42.5,
        context: 65_536,
        vision: false,
        reasoning: false,
        ollama_tag: "llama3.3:70b",
        hf_repo: "bartowski/Llama-3.3-70B-Instruct-GGUF",
        hf_file: "Llama-3.3-70B-Instruct-Q4_K_M.gguf",
    },
];

fn fit_rank(level: &str) -> u8 {
    match level {
        "great" => 0,
        "good" => 1,
        "tight" => 2,
        _ => 3,
    }
}

pub fn recommended_for_device(hw: &HardwareInfo, installed: &[LocalModel]) -> Vec<Value> {
    let mut items: Vec<(u8, f64, Value)> = RECOMMENDED
        .iter()
        .map(|spec| {
            let size_bytes = (spec.size_gb * 1_073_741_824.0) as u64;
            let fit = fit_for_device(size_bytes, hw);
            let is_installed = installed.iter().any(|m| {
                m.api_model.eq_ignore_ascii_case(spec.ollama_tag)
                    || m.path.as_deref().is_some_and(|p| p.to_ascii_lowercase().ends_with(&spec.hf_file.to_ascii_lowercase()))
                    || normalize_key(&m.name) == normalize_key(spec.name)
            });
            let rank = fit_rank(&fit.level);
            // Within same fit tier, prefer larger (stronger) models first for "great" and "good", smaller first for "tight"/"too_large".
            let sort_size = if rank <= 1 { -spec.size_gb } else { spec.size_gb };
            (
                rank,
                sort_size,
                json!({
                    "id": spec.id,
                    "name": spec.name,
                    "family": spec.family,
                    "category": spec.category,
                    "about": spec.about,
                    "params": spec.params,
                    "quant": spec.quant,
                    "size_bytes": size_bytes,
                    "size_label": format!("{:.1} GB", spec.size_gb),
                    "context": spec.context,
                    "vision": spec.vision,
                    "reasoning": spec.reasoning,
                    "ollama_tag": spec.ollama_tag,
                    "hf_repo": spec.hf_repo,
                    "hf_file": spec.hf_file,
                    "fit": fit,
                    "installed": is_installed,
                }),
            )
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
    items.into_iter().map(|(_, _, v)| v).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct HfFileOption {
    pub file: String,
    pub quant: String,
    pub size_bytes: u64,
    pub size_label: String,
    pub fit: FitInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct HfSearchResult {
    pub repo: String,
    pub name: String,
    pub author: String,
    pub downloads: u64,
    pub likes: u64,
    pub params: String,
    pub vision: bool,
    pub reasoning: bool,
    pub files: Vec<HfFileOption>,
}

/// Live Hugging Face Hub GGUF model search enriched with exact file sizes and device-fit badges.
pub async fn search_huggingface(query: &str, hw: &HardwareInfo) -> Result<Vec<HfSearchResult>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let client = remote_http_client(12, Some(15));
    let mut url = reqwest::Url::parse("https://huggingface.co/api/models").map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("search", q)
        .append_pair("filter", "gguf")
        .append_pair("sort", "downloads")
        .append_pair("direction", "-1")
        .append_pair("limit", "16")
        .append_pair("full", "true");

    let res = client
        .get(url)
        .header("User-Agent", format!("lscode/{}", crate::api::VERSION))
        .send()
        .await
        .map_err(|e| format!("Could not search Hugging Face: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("Hugging Face search returned status {}.", res.status().as_u16()));
    }
    let raw: Vec<Value> = res.json().await.map_err(|e| format!("Could not read Hugging Face results: {e}"))?;

    // Extract candidate repos and their best GGUF filenames.
    struct Cand {
        repo: String,
        downloads: u64,
        likes: u64,
        picks: Vec<String>,
    }
    let mut cands = Vec::new();
    for item in raw {
        let Some(repo) = item.get("id").and_then(Value::as_str).map(|s| s.to_string()) else { continue };
        if looks_non_chat(&repo) {
            continue;
        }
        let downloads = item.get("downloads").and_then(Value::as_u64).unwrap_or(0);
        let likes = item.get("likes").and_then(Value::as_u64).unwrap_or(0);
        let siblings: Vec<String> = item
            .get("siblings")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.get("rfilename").and_then(Value::as_str))
                    .filter(|f| {
                        let low = f.to_ascii_lowercase();
                        low.ends_with(".gguf") && !low.contains("mmproj") && !is_secondary_shard(&low)
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if siblings.is_empty() {
            continue;
        }
        let picks = pick_best_quants(&siblings);
        if !picks.is_empty() {
            cands.push(Cand { repo, downloads, likes, picks });
        }
        if cands.len() >= 10 {
            break;
        }
    }

    // Fetch exact file byte sizes from HF tree API in parallel (fast, 4s timeout per repo).
    let size_client = remote_http_client(4, Some(6));
    let mut handles = Vec::new();
    for c in cands {
        let cl = size_client.clone();
        handles.push(tokio::spawn(async move {
            let sizes = fetch_hf_file_sizes(&cl, &c.repo).await;
            (c, sizes)
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        let Ok((c, sizes)) = h.await else { continue };
        let (author, name) = c.repo.split_once('/').unwrap_or(("", &c.repo));
        let mut files: Vec<HfFileOption> = c
            .picks
            .into_iter()
            .map(|file| {
                let shards = expand_hf_shards(&file);
                let size_bytes: u64 = shards.iter().map(|sf| sizes.get(sf).copied().unwrap_or(0)).sum();
                let quant = extract_quant(&file);
                let fit = fit_for_device(size_bytes, hw);
                HfFileOption {
                    file,
                    quant: if quant.is_empty() { "GGUF".into() } else { quant },
                    size_bytes,
                    size_label: if size_bytes > 0 { format_bytes(size_bytes) } else { "Unknown size".into() },
                    fit,
                }
            })
            .collect();
        // Put best-fitting quantization first!
        files.sort_by_key(|f| fit_rank(&f.fit.level));
        results.push(HfSearchResult {
            repo: c.repo.clone(),
            name: name.to_string(),
            author: author.to_string(),
            downloads: c.downloads,
            likes: c.likes,
            params: extract_params(&c.repo),
            vision: looks_vision(&c.repo),
            reasoning: looks_reasoning(&c.repo),
            files,
        });
    }
    Ok(results)
}

/// Returns true when a GGUF shard filename is shard 2+ (e.g. `-00002-of-00012.gguf`, `-00010-of-00012.gguf`),
/// so search results only list shard `00001` as the downloadable entry point.
pub fn is_secondary_shard(filename: &str) -> bool {
    let low = filename.to_ascii_lowercase();
    let Some(pos) = low.rfind("-of-") else { return false };
    if pos < 6 {
        return false;
    }
    let before = &low[..pos];
    let Some(dash) = before.rfind('-') else { return false };
    let digits = &before[dash + 1..];
    digits.len() == 5 && digits.chars().all(|c| c.is_ascii_digit()) && digits.parse::<u32>().is_ok_and(|n| n > 1)
}

/// Expands a sharded Hugging Face GGUF filename (`foo-00001-of-00003.gguf`) into all shard names
/// so both size estimation and downloads cover every shard. Returns `[file]` for single-file GGUFs.
pub fn expand_hf_shards(file: &str) -> Vec<String> {
    let low = file.to_ascii_lowercase();
    if let Some(idx) = low.rfind("-00001-of-") {
        let rest = &file[idx + 10..];
        if let Some(dot) = rest.find('.') {
            let count_str = &rest[..dot];
            let ext = &rest[dot..];
            if count_str.len() == 5 {
                if let Ok(total) = count_str.parse::<u32>() {
                    if (2..=32).contains(&total) {
                        let prefix = &file[..idx];
                        return (1..=total).map(|i| format!("{prefix}-{i:05}-of-{total:05}{ext}")).collect();
                    }
                }
            }
        }
    }
    vec![file.to_string()]
}

fn pick_best_quants(files: &[String]) -> Vec<String> {
    let preferred = ["Q4_K_M", "Q4_K_S", "IQ4_XS", "Q5_K_M", "Q6_K", "Q8_0", "Q3_K_M"];
    let mut chosen: Vec<String> = Vec::new();
    for q in preferred {
        // Prefer single-file GGUFs over multi-shard ones when both exist in the same repo.
        let pick = files
            .iter()
            .find(|f| f.to_ascii_uppercase().contains(q) && !f.to_ascii_lowercase().contains("-00001-of-") && !chosen.iter().any(|c| c == *f))
            .or_else(|| files.iter().find(|f| f.to_ascii_uppercase().contains(q) && !chosen.iter().any(|c| c == *f)));
        if let Some(f) = pick {
            chosen.push(f.clone());
            if chosen.len() >= 4 {
                break;
            }
        }
    }
    if chosen.is_empty() {
        chosen.extend(files.iter().take(3).cloned());
    }
    chosen
}

async fn fetch_hf_file_sizes(client: &reqwest::Client, repo: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    let url = format!("https://huggingface.co/api/models/{repo}/tree/main");
    let Ok(res) = client.get(&url).header("User-Agent", format!("lscode/{}", crate::api::VERSION)).send().await else {
        return map;
    };
    if !res.status().is_success() {
        return map;
    }
    let Ok(arr) = res.json::<Vec<Value>>().await else { return map };
    for entry in arr {
        let Some(path) = entry.get("path").and_then(Value::as_str) else { continue };
        let size = entry
            .get("lfs")
            .and_then(|l| l.get("size"))
            .and_then(Value::as_u64)
            .or_else(|| entry.get("size").and_then(Value::as_u64))
            .unwrap_or(0);
        if size > 0 {
            map.insert(path.to_string(), size);
        }
    }
    map
}

// ============================================================================
// Download Manager (Ollama pull + Resumable Hugging Face GGUF + llama.cpp runner)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub id: String,
    pub name: String,
    pub status: String,
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: u64,
    pub done: bool,
    pub ok: bool,
    pub error: Option<String>,
}

struct ActiveJob {
    progress: DownloadProgress,
    cancel: CancellationToken,
}

static DOWNLOADS: LazyLock<Mutex<HashMap<String, ActiveJob>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn active_downloads() -> Vec<DownloadProgress> {
    DOWNLOADS.lock().map(|m| m.values().map(|j| j.progress.clone()).collect()).unwrap_or_default()
}

pub fn cancel_download(id: &str) -> bool {
    if let Ok(mut map) = DOWNLOADS.lock() {
        if let Some(job) = map.get_mut(id) {
            job.cancel.cancel();
            job.progress.status = "Cancelling…".into();
            return true;
        }
    }
    false
}

fn update_job(id: &str, prog: DownloadProgress, on_progress: &Arc<dyn Fn(DownloadProgress) + Send + Sync>) {
    if let Ok(mut map) = DOWNLOADS.lock() {
        if prog.done {
            map.remove(id);
        } else if let Some(j) = map.get_mut(id) {
            j.progress = prog.clone();
        }
    }
    on_progress(prog);
}

pub struct DownloadSpec {
    pub id: String,
    pub name: String,
    /// "ollama" | "hf"
    pub method: String,
    pub ollama_tag: String,
    pub hf_repo: String,
    pub hf_file: String,
    /// "lscode" | "lmstudio"
    pub target_dir: String,
}

pub fn start_download(spec: DownloadSpec, on_progress: Arc<dyn Fn(DownloadProgress) + Send + Sync>) -> Result<(), String> {
    let cancel = CancellationToken::new();
    let init = DownloadProgress {
        id: spec.id.clone(),
        name: spec.name.clone(),
        status: "Starting download…".into(),
        downloaded: 0,
        total: 0,
        speed_bps: 0,
        done: false,
        ok: false,
        error: None,
    };
    {
        let mut map = DOWNLOADS.lock().map_err(|_| "Download manager lock error".to_string())?;
        if map.contains_key(&spec.id) {
            return Err(format!("{} is already downloading.", spec.name));
        }
        map.insert(spec.id.clone(), ActiveJob { progress: init.clone(), cancel: cancel.clone() });
    }
    on_progress(init);

    tokio::spawn(async move {
        let res = if spec.method == "ollama" {
            download_via_ollama(&spec, &cancel, &on_progress).await
        } else {
            download_via_hf(&spec, &cancel, &on_progress).await
        };
        match res {
            Ok(model_id_opt) => {
                // Rescan & auto-enable the downloaded model so it shows up in the model picker immediately!
                let scan = scan_device().await;
                if let Some(mid) = model_id_opt.or_else(|| {
                    scan.models
                        .iter()
                        .find(|m| {
                            (!spec.ollama_tag.is_empty() && m.api_model.eq_ignore_ascii_case(&spec.ollama_tag))
                                || (!spec.hf_file.is_empty() && m.path.as_deref().is_some_and(|p| p.to_ascii_lowercase().ends_with(&spec.hf_file.to_ascii_lowercase())))
                        })
                        .map(|m| m.id.clone())
                }) {
                    let _ = set_enabled(&mid, true);
                }
                update_job(
                    &spec.id,
                    DownloadProgress {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        status: "Ready to use".into(),
                        downloaded: 1,
                        total: 1,
                        speed_bps: 0,
                        done: true,
                        ok: true,
                        error: None,
                    },
                    &on_progress,
                );
            }
            Err(err) => {
                update_job(
                    &spec.id,
                    DownloadProgress {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        status: if cancel.is_cancelled() { "Cancelled".into() } else { "Failed".into() },
                        downloaded: 0,
                        total: 0,
                        speed_bps: 0,
                        done: true,
                        ok: false,
                        error: Some(err),
                    },
                    &on_progress,
                );
            }
        }
    });
    Ok(())
}

async fn download_via_ollama(spec: &DownloadSpec, cancel: &CancellationToken, on_progress: &Arc<dyn Fn(DownloadProgress) + Send + Sync>) -> Result<Option<String>, String> {
    if spec.ollama_tag.trim().is_empty() {
        return Err("Missing Ollama model tag.".into());
    }
    ensure_ollama_running().await?;
    let client = local_http_client(Duration::from_secs(3600));
    let res = client
        .post(format!("{}/api/pull", ollama_base()))
        .json(&json!({ "name": spec.ollama_tag, "stream": true }))
        .send()
        .await
        .map_err(|e| format!("Could not reach Ollama to pull {}: {e}", spec.ollama_tag))?;
    if !res.status().is_success() {
        return Err(format!("Ollama refused to pull {} (status {}).", spec.ollama_tag, res.status().as_u16()));
    }

    let mut stream = res.bytes_stream();
    let mut buf = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_bytes = 0u64;
    let mut speed_bps = 0u64;

    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err("Download cancelled.".into()),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = next else { break };
        let bytes = chunk.map_err(|e| format!("Ollama stream interrupted: {e}"))?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(nl) = buf.find('\n') {
            let line = buf[..nl].trim().to_string();
            buf.drain(..=nl);
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                return Err(err.to_string());
            }
            let status = v.get("status").and_then(Value::as_str).unwrap_or("Downloading…").to_string();
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
            let completed = v.get("completed").and_then(Value::as_u64).unwrap_or(0);
            let elapsed = last_emit.elapsed().as_secs_f64();
            if elapsed >= 0.25 || status == "success" {
                if completed > last_bytes && elapsed > 0.05 {
                    speed_bps = ((completed - last_bytes) as f64 / elapsed) as u64;
                }
                last_bytes = completed;
                last_emit = Instant::now();
                update_job(
                    &spec.id,
                    DownloadProgress {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        status,
                        downloaded: completed,
                        total,
                        speed_bps,
                        done: false,
                        ok: false,
                        error: None,
                    },
                    on_progress,
                );
            }
        }
    }
    Ok(Some(format!("{PREFIX}ollama/{}", clean_id_segment(&spec.ollama_tag))))
}

async fn download_via_hf(spec: &DownloadSpec, cancel: &CancellationToken, on_progress: &Arc<dyn Fn(DownloadProgress) + Send + Sync>) -> Result<Option<String>, String> {
    let repo = spec.hf_repo.trim().trim_matches('/');
    let file = spec.hf_file.trim().trim_start_matches('/');
    if repo.is_empty() || file.is_empty() || repo.contains("..") || file.contains("..") || !file.to_ascii_lowercase().ends_with(".gguf") {
        return Err("Invalid Hugging Face GGUF repository or filename.".into());
    }

    // Choose destination folder: ~/.lscode/models/<repo>/<file> (or ~/.lmstudio/models/<repo>/<file>).
    let base_dir = if spec.target_dir == "lmstudio" {
        real_user_home().map(|h| h.join(".lmstudio").join("models")).unwrap_or_else(models_dir)
    } else {
        models_dir()
    };
    let safe_repo_parts: Vec<&str> = repo.split('/').filter(|s| !s.is_empty() && *s != "." && *s != "..").collect();
    let mut dest_dir = base_dir;
    for part in safe_repo_parts {
        dest_dir = dest_dir.join(part);
    }
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("Could not create folder {}: {e}", dest_dir.display()))?;

    let shards = expand_hf_shards(file);
    let shard_total = shards.len();
    let client = remote_http_client(60, None);

    for (idx, shard_file) in shards.iter().enumerate() {
        let file_name = Path::new(shard_file).file_name().ok_or("Invalid filename")?;
        let final_path = dest_dir.join(file_name);
        if final_path.is_file() && std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0) > 10_000_000 {
            // Already downloaded shard (e.g. resuming a multi-shard model).
            continue;
        }
        let part_path = dest_dir.join(format!("{}.part", file_name.to_string_lossy()));
        let url = format!("https://huggingface.co/{repo}/resolve/main/{shard_file}");

        // Support resumable download if a .part file already exists. If the server answers 416
        // (stale or oversized .part file), wipe it and retry cleanly from byte 0.
        let mut existing = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let mut req = client.get(&url).header("User-Agent", format!("lscode/{}", crate::api::VERSION));
        if existing > 0 {
            req = req.header("Range", format!("bytes={existing}-"));
        }
        let mut res = tokio::select! {
            _ = cancel.cancelled() => return Err("Download cancelled.".into()),
            r = req.send() => r.map_err(|e| format!("Could not reach Hugging Face: {e}"))?,
        };
        if res.status().as_u16() == 416 && existing > 0 {
            let _ = std::fs::remove_file(&part_path);
            existing = 0;
            let retry = client.get(&url).header("User-Agent", format!("lscode/{}", crate::api::VERSION));
            res = tokio::select! {
                _ = cancel.cancelled() => return Err("Download cancelled.".into()),
                r = retry.send() => r.map_err(|e| format!("Could not reach Hugging Face: {e}"))?,
            };
        }
        let status = res.status();
        if !status.is_success() && status.as_u16() != 206 {
            return Err(format!("Hugging Face returned HTTP {} for {shard_file}.", status.as_u16()));
        }
        let resumed = status.as_u16() == 206 && existing > 0;
        let content_len = res.content_length().unwrap_or(0);
        let total = if resumed { existing + content_len } else { content_len };

        let mut out_file = if resumed {
            tokio::fs::OpenOptions::new().append(true).open(&part_path).await.map_err(|e| e.to_string())?
        } else {
            tokio::fs::File::create(&part_path).await.map_err(|e| e.to_string())?
        };

        let mut downloaded = if resumed { existing } else { 0 };
        let mut last_bytes = downloaded;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut stream = res.bytes_stream();
        let shard_tag = if shard_total > 1 { format!(" (shard {}/{})", idx + 1, shard_total) } else { String::new() };

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = out_file.flush().await;
                    return Err("Download cancelled (partial file kept for resume).".into());
                }
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("Download interrupted: {e}"))?;
            out_file.write_all(&bytes).await.map_err(|e| format!("Disk write error: {e}"))?;
            downloaded += bytes.len() as u64;

            let elapsed = last_emit.elapsed().as_secs_f64();
            if elapsed >= 0.25 {
                let speed_bps = if elapsed > 0.05 && downloaded >= last_bytes { ((downloaded - last_bytes) as f64 / elapsed) as u64 } else { 0 };
                last_bytes = downloaded;
                last_emit = Instant::now();
                update_job(
                    &spec.id,
                    DownloadProgress {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        status: format!("Downloading {}{}…", file_name.to_string_lossy(), shard_tag),
                        downloaded,
                        total,
                        speed_bps,
                        done: false,
                        ok: false,
                        error: None,
                    },
                    on_progress,
                );
            }
        }
        out_file.flush().await.map_err(|e| e.to_string())?;
        drop(out_file);

        // Move completed shard into place atomically.
        if final_path.exists() {
            let _ = std::fs::remove_file(&final_path);
        }
        std::fs::rename(&part_path, &final_path).map_err(|e| format!("Could not finalize downloaded model: {e}"))?;
    }
    Ok(None)
}

/// One-click installer for the official `ggml-org/llama.cpp` prebuilt runner into `~/.lscode/runtimes/llama/`.
/// Uses Vulkan on Windows (works on NVIDIA, AMD, and Intel GPUs without CUDA toolkit install),
/// Metal on Apple Silicon macOS, and Vulkan/CPU on Linux.
pub fn start_install_llama_runtime(on_progress: Arc<dyn Fn(DownloadProgress) + Send + Sync>) -> Result<(), String> {
    let job_id = "__runtime_llama".to_string();
    let cancel = CancellationToken::new();
    let init = DownloadProgress {
        id: job_id.clone(),
        name: "Built-in GGUF runner (llama.cpp)".into(),
        status: "Checking latest llama.cpp release…".into(),
        downloaded: 0,
        total: 0,
        speed_bps: 0,
        done: false,
        ok: false,
        error: None,
    };
    {
        let mut map = DOWNLOADS.lock().map_err(|_| "Download manager lock error".to_string())?;
        if map.contains_key(&job_id) {
            return Err("Built-in GGUF runner is already installing.".into());
        }
        map.insert(job_id.clone(), ActiveJob { progress: init.clone(), cancel: cancel.clone() });
    }
    on_progress(init);

    tokio::spawn(async move {
        let res = install_llama_inner(&job_id, &cancel, &on_progress).await;
        match res {
            Ok(()) => update_job(
                &job_id,
                DownloadProgress {
                    id: job_id.clone(),
                    name: "Built-in GGUF runner (llama.cpp)".into(),
                    status: "Installed and ready".into(),
                    downloaded: 1,
                    total: 1,
                    speed_bps: 0,
                    done: true,
                    ok: true,
                    error: None,
                },
                &on_progress,
            ),
            Err(err) => update_job(
                &job_id,
                DownloadProgress {
                    id: job_id.clone(),
                    name: "Built-in GGUF runner (llama.cpp)".into(),
                    status: "Failed".into(),
                    downloaded: 0,
                    total: 0,
                    speed_bps: 0,
                    done: true,
                    ok: false,
                    error: Some(err),
                },
                &on_progress,
            ),
        }
    });
    Ok(())
}

async fn install_llama_inner(job_id: &str, cancel: &CancellationToken, on_progress: &Arc<dyn Fn(DownloadProgress) + Send + Sync>) -> Result<(), String> {
    let client = remote_http_client(60, Some(600));
    let rel: Value = client
        .get("https://api.github.com/repos/ggml-org/llama.cpp/releases/latest")
        .header("User-Agent", format!("lscode/{}", crate::api::VERSION))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not check llama.cpp releases: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Could not read release list: {e}"))?;

    let assets = rel.get("assets").and_then(Value::as_array).ok_or("No downloadable release assets found.")?;
    let wanted_patterns: &[&str] = if cfg!(all(windows, target_arch = "x86_64")) {
        &["bin-win-vulkan-x64.zip", "bin-win-cpu-x64.zip", "bin-win-avx2-x64.zip"]
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        &["bin-win-cpu-arm64.zip", "bin-win-llvm-arm64.zip"]
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        &["bin-macos-arm64.zip", "bin-macos-arm64.tar.gz"]
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        &["bin-macos-x64.zip", "bin-macos-x64.tar.gz"]
    } else {
        &["bin-ubuntu-vulkan-x64.tar.gz", "bin-ubuntu-vulkan-x64.zip", "bin-ubuntu-x64.tar.gz", "bin-ubuntu-x64.zip"]
    };

    let mut chosen: Option<(String, String)> = None;
    'outer: for pat in wanted_patterns {
        for a in assets {
            let name = a.get("name").and_then(Value::as_str).unwrap_or("");
            let dl = a.get("browser_download_url").and_then(Value::as_str).unwrap_or("");
            if name.ends_with(pat) && dl.starts_with("https://github.com/ggml-org/llama.cpp/") {
                chosen = Some((name.to_string(), dl.to_string()));
                break 'outer;
            }
        }
    }
    let (asset_name, download_url) = chosen.ok_or("No matching llama.cpp binary was found for this OS/CPU.")?;

    let target = managed_llama_dir();
    std::fs::create_dir_all(&target).map_err(|e| format!("Could not create runtime folder: {e}"))?;
    let archive_path = target.join(&asset_name);

    let res = tokio::select! {
        _ = cancel.cancelled() => return Err("Cancelled.".into()),
        r = client.get(&download_url).header("User-Agent", format!("lscode/{}", crate::api::VERSION)).send() => r.map_err(|e| e.to_string())?,
    };
    if !res.status().is_success() {
        return Err(format!("Download returned HTTP {}.", res.status().as_u16()));
    }
    let total = res.content_length().unwrap_or(0);
    let mut out = tokio::fs::File::create(&archive_path).await.map_err(|e| e.to_string())?;
    let mut downloaded = 0u64;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut stream = res.bytes_stream();
    while let Some(chunk) = tokio::select! { _ = cancel.cancelled() => return Err("Cancelled.".into()), c = stream.next() => c } {
        let bytes = chunk.map_err(|e| e.to_string())?;
        out.write_all(&bytes).await.map_err(|e| e.to_string())?;
        downloaded += bytes.len() as u64;
        if last_emit.elapsed() >= Duration::from_millis(250) {
            last_emit = Instant::now();
            update_job(
                job_id,
                DownloadProgress {
                    id: job_id.into(),
                    name: "Built-in GGUF runner (llama.cpp)".into(),
                    status: format!("Downloading {asset_name}…"),
                    downloaded,
                    total,
                    speed_bps: 0,
                    done: false,
                    ok: false,
                    error: None,
                },
                on_progress,
            );
        }
    }
    out.flush().await.map_err(|e| e.to_string())?;
    drop(out);

    update_job(
        job_id,
        DownloadProgress {
            id: job_id.into(),
            name: "Built-in GGUF runner (llama.cpp)".into(),
            status: "Extracting runner…".into(),
            downloaded: total,
            total,
            speed_bps: 0,
            done: false,
            ok: false,
            error: None,
        },
        on_progress,
    );

    // Extract archive using native OS tools (zero extra crates).
    let ap = archive_path.clone();
    let td = target.clone();
    let extract = tokio::task::spawn_blocking(move || -> Result<(), String> {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                    ap.display().to_string().replace('\'', "''"),
                    td.display().to_string().replace('\'', "''")
                ),
            ]);
            hide_console(&mut cmd);
            let st = cmd.status().map_err(|e| format!("Could not extract archive: {e}"))?;
            if !st.success() {
                return Err("Could not extract llama.cpp archive.".into());
            }
        }
        #[cfg(not(windows))]
        {
            let ok = if ap.to_string_lossy().ends_with(".tar.gz") {
                Command::new("tar").args(["-xzf", &ap.to_string_lossy(), "-C", &td.to_string_lossy()]).status().map(|s| s.success()).unwrap_or(false)
            } else {
                Command::new("unzip").args(["-o", &ap.to_string_lossy(), "-d", &td.to_string_lossy()]).status().map(|s| s.success()).unwrap_or(false)
            };
            if !ok {
                return Err("Could not extract llama.cpp archive.".into());
            }
        }
        let _ = std::fs::remove_file(&ap);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?;
    extract?;

    if find_llama_server().is_none() {
        return Err("Archive extracted, but llama-server executable was not found inside.".into());
    }
    Ok(())
}

// ============================================================================
// Managed local runtime startup & chat execution
// ============================================================================

struct ManagedLlama {
    gguf_path: String,
    mmproj_path: Option<String>,
    ctx: u64,
    model_name: String,
    base_url: String,
    child: Child,
    stderr_tail: Arc<Mutex<Vec<String>>>,
}

static MANAGED_LLAMA: LazyLock<Mutex<Option<ManagedLlama>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManagedLlamaRecord {
    pid: u32,
    port: u16,
    gguf_path: String,
    model_name: String,
    base_url: String,
}

fn managed_llama_state_path() -> PathBuf {
    managed_llama_dir().join("server.json")
}

fn read_managed_record() -> Option<ManagedLlamaRecord> {
    let raw = std::fs::read_to_string(managed_llama_state_path()).ok()?;
    let rec: ManagedLlamaRecord = serde_json::from_str(&raw).ok()?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], rec.port));
    if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(60)).is_ok() {
        Some(rec)
    } else {
        let _ = std::fs::remove_file(managed_llama_state_path());
        None
    }
}

fn write_managed_record(rec: &ManagedLlamaRecord) {
    if let Ok(bytes) = serde_json::to_vec(rec) {
        let _ = write_atomic(&managed_llama_state_path(), &bytes);
    }
}

fn managed_server_active() -> Option<(String, String)> {
    if let Ok(mut guard) = MANAGED_LLAMA.lock() {
        if let Some(srv) = guard.as_mut() {
            if srv.child.try_wait().ok().flatten().is_some() {
                *guard = None;
                let _ = std::fs::remove_file(managed_llama_state_path());
            } else {
                return Some((srv.model_name.clone(), srv.base_url.clone()));
            }
        }
    }
    read_managed_record().map(|r| (r.model_name, r.base_url))
}

fn managed_server_gguf() -> Option<String> {
    if let Ok(mut guard) = MANAGED_LLAMA.lock() {
        if let Some(srv) = guard.as_mut() {
            if srv.child.try_wait().ok().flatten().is_none() {
                return Some(srv.gguf_path.clone());
            }
            *guard = None;
        }
    }
    read_managed_record().map(|r| r.gguf_path)
}

pub fn stop_managed_server() {
    let mut killed_pid: Option<u32> = None;
    if let Ok(mut guard) = MANAGED_LLAMA.lock() {
        if let Some(mut srv) = guard.take() {
            killed_pid = Some(srv.child.id());
            let _ = srv.child.kill();
            let _ = srv.child.wait();
        }
    }
    // Also stop a cross-process or orphaned llama-server owned by the daemon/prior run!
    let state_path = managed_llama_state_path();
    if let Ok(raw) = std::fs::read_to_string(&state_path) {
        if let Ok(rec) = serde_json::from_str::<ManagedLlamaRecord>(&raw) {
            if rec.pid > 0 && killed_pid != Some(rec.pid) {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], rec.port));
                if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(60)).is_ok() {
                    crate::background::kill_tree(rec.pid);
                }
            }
        }
        let _ = std::fs::remove_file(&state_path);
    }
}

pub async fn ensure_ollama_running() -> Result<(), String> {
    let client = local_probe_client();
    let tags_url = format!("{}/api/tags", ollama_base());
    if client.get(&tags_url).send().await.is_ok_and(|r| r.status().is_success()) {
        return Ok(());
    }
    let cli = find_ollama_cli().ok_or("Ollama is not installed on this computer.")?;
    let mut cmd = Command::new(&cli);
    cmd.arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if std::env::var_os("OLLAMA_CONTEXT_LENGTH").is_none() {
        cmd.env("OLLAMA_CONTEXT_LENGTH", DEFAULT_CONTEXT.to_string());
    }
    hide_console(&mut cmd);
    cmd.spawn().map_err(|e| format!("Could not start Ollama: {e}"))?;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if client.get(&tags_url).send().await.is_ok_and(|r| r.status().is_success()) {
            return Ok(());
        }
    }
    Err(format!("Ollama started, but did not respond at {} yet.", ollama_base()))
}

pub async fn ensure_lmstudio_running() -> Result<(), String> {
    let client = local_probe_client();
    if client.get("http://127.0.0.1:1234/v1/models").send().await.is_ok_and(|r| r.status().is_success()) {
        return Ok(());
    }
    let cli = find_lms_cli().ok_or("LM Studio's server is not running. Open LM Studio and start the Local Server (port 1234).")?;
    let mut cmd = Command::new(&cli);
    cmd.args(["server", "start"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    hide_console(&mut cmd);
    let _ = tokio::task::spawn_blocking(move || cmd.status()).await;
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if client.get("http://127.0.0.1:1234/v1/models").send().await.is_ok_and(|r| r.status().is_success()) {
            return Ok(());
        }
    }
    Err("Could not reach LM Studio on port 1234. Open LM Studio and enable Local Server.".into())
}

enum ManagedStartError {
    Cancelled,
    Unavailable(String),
    Failed(String),
}

impl From<ManagedStartError> for ApiError {
    fn from(e: ManagedStartError) -> Self {
        match e {
            ManagedStartError::Cancelled => ApiError::Cancelled,
            ManagedStartError::Unavailable(message) => ApiError::Server { status: 400, code: "local_runner_unavailable".into(), message },
            ManagedStartError::Failed(message) => ApiError::Server { status: 500, code: "local_runner_failed".into(), message },
        }
    }
}

async fn ensure_managed_llama(model: &LocalModel, ctx: u64, cancel: &CancellationToken) -> Result<String, ManagedStartError> {
    // chat holds the exclusive local stream permit until the last response byte.
    let gguf = model.path.as_deref().ok_or_else(|| ManagedStartError::Unavailable("Missing GGUF file path for this model.".into()))?;
    if !Path::new(gguf).is_file() {
        return Err(ManagedStartError::Unavailable(format!("Model file not found on disk: {gguf}")));
    }
    let clamped_ctx = ctx.clamp(4096, 131_072);
    let wanted_mmproj = model.mmproj_path.as_ref().filter(|p| Path::new(p).is_file()).cloned();

    // Reuse existing llama-server only if it is alive AND serving this exact GGUF, context size, and mmproj.
    {
        if let Ok(mut guard) = MANAGED_LLAMA.lock() {
            if let Some(srv) = guard.as_mut() {
                let alive = srv.child.try_wait().ok().flatten().is_none();
                if alive && srv.gguf_path == gguf && srv.ctx == clamped_ctx && srv.mmproj_path == wanted_mmproj {
                    return Ok(srv.base_url.clone());
                }
                let _ = srv.child.kill();
                let _ = srv.child.wait();
                *guard = None;
            }
        }
    }

    let bin = find_llama_server().ok_or_else(|| ManagedStartError::Unavailable("Built-in GGUF runner (llama-server) is not installed.".into()))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| ManagedStartError::Failed(format!("Could not reserve a local port: {e}")))?;
    let port = listener.local_addr().map_err(|e| ManagedStartError::Failed(e.to_string()))?.port();
    drop(listener);

    let mut cmd = Command::new(&bin);
    cmd.args([
        "--model",
        gguf,
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "--ctx-size",
        &clamped_ctx.to_string(),
        "--parallel",
        "1",
        "--jinja",
        "-ngl",
        "99",
    ]);
    if let Some(ref mm) = wanted_mmproj {
        cmd.args(["--mmproj", mm]);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    hide_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| ManagedStartError::Failed(format!("Could not start local model runner: {e}")))?;
    let stderr_tail: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(mut buf) = tail.lock() {
                    if buf.len() >= 20 {
                        buf.remove(0);
                    }
                    buf.push(trimmed.chars().take(240).collect());
                }
            }
        });
    }
    let base_url = format!("http://127.0.0.1:{port}/v1");
    let health_url = format!("http://127.0.0.1:{port}/health");
    let pid = child.id();

    {
        if let Ok(mut guard) = MANAGED_LLAMA.lock() {
            *guard = Some(ManagedLlama {
                gguf_path: gguf.to_string(),
                mmproj_path: wanted_mmproj,
                ctx: clamped_ctx,
                model_name: model.name.clone(),
                base_url: base_url.clone(),
                child,
                stderr_tail: stderr_tail.clone(),
            });
        }
    }
    write_managed_record(&ManagedLlamaRecord {
        pid,
        port,
        gguf_path: gguf.to_string(),
        model_name: model.name.clone(),
        base_url: base_url.clone(),
    });

    let client = local_http_client(Duration::from_secs(2));
    // Wait up to 240s so large 30B/70B GGUFs finish cold-loading into VRAM/RAM.
    for _ in 0..960 {
        if cancel.is_cancelled() {
            stop_managed_server();
            return Err(ManagedStartError::Cancelled);
        }
        // Check if llama-server exited early (e.g. out of memory or unsupported GGUF arch).
        if let Ok(mut guard) = MANAGED_LLAMA.lock() {
            if let Some(srv) = guard.as_mut() {
                if let Ok(Some(code)) = srv.child.try_wait() {
                    let diag = srv
                        .stderr_tail
                        .lock()
                        .ok()
                        .and_then(|lines| {
                            lines
                                .iter()
                                .rev()
                                .find(|l| {
                                    let low = l.to_ascii_lowercase();
                                    low.contains("error") || low.contains("failed") || low.contains("out of memory") || low.contains("unknown")
                                })
                                .or_else(|| lines.last())
                                .cloned()
                        })
                        .unwrap_or_default();
                    *guard = None;
                    let detail = if diag.is_empty() {
                        "The model may be too large for available RAM/VRAM or use an unsupported GGUF architecture.".to_string()
                    } else {
                        diag
                    };
                    return Err(ManagedStartError::Failed(format!("The local model runner exited while loading {} (exit {code}): {detail}", model.name)));
                }
            }
        }
        if let Ok(res) = client.get(&health_url).send().await {
            if res.status().is_success() {
                return Ok(base_url);
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => {
                stop_managed_server();
                return Err(ManagedStartError::Cancelled);
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
    stop_managed_server();
    Err(ManagedStartError::Failed(format!("Timed out waiting for {} to load into memory.", model.name)))
}

async fn ensure_ollama_gguf_import(model: &LocalModel, ctx: u64) -> Result<String, String> {
    let gguf = model.path.as_deref().ok_or("Missing GGUF path.")?;
    ensure_ollama_running().await?;
    let cli = find_ollama_cli().ok_or("Ollama CLI not found.")?;
    let tag = format!("lscode-{}", clean_id_segment(&model.api_model).chars().take(48).collect::<String>());
    // Check if already imported in Ollama.
    let client = local_probe_client();
    if let Ok(res) = client.get(format!("{}/api/tags", ollama_base())).send().await {
        if let Ok(v) = res.json::<Value>().await {
            if v.get("models")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|m| m.get("name").and_then(Value::as_str).is_some_and(|n| n == tag || n == format!("{tag}:latest"))))
            {
                return Ok(tag);
            }
        }
    }
    let mf_path = std::env::temp_dir().join(format!("lscode-modelfile-{}.txt", std::process::id()));
    let escaped = gguf.replace('"', "\\\"");
    let num_ctx = ctx.clamp(4096, 131_072);
    std::fs::write(&mf_path, format!("FROM \"{escaped}\"\nPARAMETER num_ctx {num_ctx}\n")).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&cli);
    cmd.args(["create", &tag, "-f", &mf_path.to_string_lossy()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    hide_console(&mut cmd);
    let out = tokio::task::spawn_blocking(move || cmd.output()).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&mf_path);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("Could not import GGUF into Ollama: {err}"));
    }
    Ok(tag)
}

/// Builds a native Ollama `/api/chat` payload so `options.num_ctx` and `keep_alive` are honored cleanly
/// (Ollama's `/v1/chat/completions` silently ignores `num_ctx` and truncates at 4096 tokens).
fn ollama_chat_body(api_model: &str, ctx: u64, idle_mins: i32, req: &ChatRequest<'_>) -> Value {
    let mut messages: Vec<Value> = Vec::with_capacity(req.messages.len() + 1);
    if !req.system.is_empty() {
        messages.push(json!({ "role": "system", "content": req.system }));
    }
    for m in req.messages {
        match m {
            Msg::User { content } => {
                messages.push(json!({ "role": "user", "content": content }));
            }
            Msg::Images { content, images } => {
                let b64_images: Vec<&str> = images
                    .iter()
                    .filter_map(|url| url.split_once("base64,").map(|(_, b64)| b64))
                    .collect();
                let mut msg = json!({ "role": "user", "content": content });
                if !b64_images.is_empty() {
                    msg["images"] = json!(b64_images);
                }
                messages.push(msg);
            }
            Msg::Assistant { content, tool_calls, .. } => {
                let mut msg = json!({ "role": "assistant", "content": content });
                if !tool_calls.is_empty() {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            let args = serde_json::from_str::<Value>(&tc.arguments)
                                .ok()
                                .filter(|v| v.is_object())
                                .unwrap_or_else(|| json!({}));
                            json!({
                                "function": {
                                    "name": tc.name,
                                    "arguments": args,
                                }
                            })
                        })
                        .collect();
                    msg["tool_calls"] = Value::Array(calls);
                }
                messages.push(msg);
            }
            Msg::Tool { name, content, .. } => {
                let mut msg = json!({ "role": "tool", "content": content });
                if !name.is_empty() {
                    msg["tool_name"] = json!(name);
                }
                messages.push(msg);
            }
        }
    }

    let mut options = json!({
        "num_ctx": ctx.clamp(2048, 262_144),
    });
    if let Some(temp) = req.temperature {
        options["temperature"] = json!(temp);
    }
    if let Some(max_t) = req.max_tokens {
        options["num_predict"] = json!(max_t);
    }

    // Honor LS Code's idle auto-unload setting directly in Ollama (`keep_alive`).
    // When set to 0 ("after each turn"), keep hot for 2m during multi-step tool loops and let
    // `on_turn_finished()` send `keep_alive: 0` once the whole turn completes.
    let keep_alive = if idle_mins < 0 {
        json!(-1)
    } else if idle_mins == 0 {
        json!("2m")
    } else {
        json!(format!("{idle_mins}m"))
    };

    let mut body = json!({
        "model": api_model,
        "messages": messages,
        "stream": true,
        "keep_alive": keep_alive,
        "options": options,
    });
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
    }
    body
}

#[derive(Default)]
struct OllamaStreamState {
    out: Completion,
    think: crate::providers::ThinkSplitter,
    next_call: usize,
    done: bool,
    error: Option<String>,
}

impl OllamaStreamState {
    fn feed(&mut self, v: &Value, events: &mpsc::UnboundedSender<StreamEvent>) {
        if let Some(err) = v.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            self.error = Some(err.to_string());
            return;
        }
        if let Some(msg) = v.get("message") {
            if let Some(t) = msg.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                self.think.disable();
                let _ = events.send(StreamEvent::Reasoning(t.to_string()));
            }
            if let Some(c) = msg.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let out_text = &mut self.out.text;
                self.think.push(
                    c,
                    &mut |txt| {
                        out_text.push_str(txt);
                        let _ = events.send(StreamEvent::Text(txt.to_string()));
                    },
                    &mut |rsn| {
                        let _ = events.send(StreamEvent::Reasoning(rsn.to_string()));
                    },
                );
            }
            if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
                for tc in calls {
                    let Some(func) = tc.get("function") else { continue };
                    let name = func.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            self.next_call += 1;
                            format!("call_ollama_{}", self.next_call)
                        });
                    let arguments = match func.get("arguments") {
                        Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
                        Some(val) if !val.is_null() => val.to_string(),
                        _ => "{}".to_string(),
                    };
                    let call = ToolCall { id, name, arguments };
                    let _ = events.send(StreamEvent::ToolCall(call.clone()));
                    self.out.tool_calls.push(call);
                }
            }
        }
        if let Some(n) = v.get("prompt_eval_count").and_then(Value::as_u64).filter(|&n| n > 0) {
            self.out.usage.input_tokens = n;
        }
        if let Some(n) = v.get("eval_count").and_then(Value::as_u64).filter(|&n| n > 0) {
            self.out.usage.output_tokens = n;
        }
        if v.get("done").and_then(Value::as_bool) == Some(true) {
            self.done = true;
            if let Some(reason) = v.get("done_reason").and_then(Value::as_str) {
                self.out.finish_reason = reason.to_string();
            }
        }
    }

    fn finish(mut self, events: &mpsc::UnboundedSender<StreamEvent>) -> Completion {
        let out_text = &mut self.out.text;
        self.think.finish(
            &mut |txt| {
                out_text.push_str(txt);
                let _ = events.send(StreamEvent::Text(txt.to_string()));
            },
            &mut |rsn| {
                let _ = events.send(StreamEvent::Reasoning(rsn.to_string()));
            },
        );
        if self.out.finish_reason.is_empty() || (self.out.finish_reason == "stop" && !self.out.tool_calls.is_empty()) {
            self.out.finish_reason = if self.out.tool_calls.is_empty() { "stop".into() } else { "tool_calls".into() };
        }
        self.out.usage.billed_via = "local".to_string();
        self.out
    }
}

async fn ollama_chat(
    base: &str,
    api_model: &str,
    ctx: u64,
    req: &ChatRequest<'_>,
    events: &mpsc::UnboundedSender<StreamEvent>,
    cancel: &CancellationToken,
) -> Result<Completion, ApiError> {
    let client = local_chat_client();
    let idle_mins = idle_unload_mins();
    let body = ollama_chat_body(api_model, ctx, idle_mins, req);
    let url = format!("{}/api/chat", base.trim_end_matches('/'));
    let res = tokio::select! {
        _ = cancel.cancelled() => return Err(ApiError::Cancelled),
        _ = tokio::time::sleep(Duration::from_secs(600)) => return Err(ApiError::Network("Ollama did not answer in time".into())),
        r = client.post(&url).json(&body).send() => r.map_err(|e| ApiError::Network(format!("Ollama: {e}")))?,
    };
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let text = res.text().await.unwrap_or_default();
        let low = text.to_ascii_lowercase();
        if low.contains("context length") || low.contains("exceed_context_size") || low.contains("n_ctx") || low.contains("too many tokens") {
            return Err(ApiError::Server {
                status,
                code: "context_length_exceeded".into(),
                message: format!("Ollama: {text}"),
            });
        }
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| if text.trim().is_empty() { format!("Ollama returned HTTP {status}") } else { text });
        return Err(ApiError::Server { status, code: "ollama_error".into(), message: format!("Ollama: {msg}") });
    }

    let mut state = OllamaStreamState::default();
    let mut stream = res.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            c = stream.next() => c,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(|e| ApiError::Network(format!("Ollama stream interrupted: {e}")))?;
        buf.extend_from_slice(&chunk);
        let mut cursor = 0usize;
        while let Some(rel) = buf[cursor..].iter().position(|b| *b == b'\n') {
            let end = cursor + rel + 1;
            let line = String::from_utf8_lossy(&buf[cursor..end]);
            cursor = end;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                state.feed(&v, events);
                if state.error.is_some() {
                    break;
                }
            }
        }
        if cursor > 0 {
            buf.drain(..cursor);
        }
        if state.error.is_some() {
            break;
        }
    }
    if !buf.is_empty() && state.error.is_none() {
        let trailing = String::from_utf8_lossy(&buf);
        let trimmed = trailing.trim();
        if !trimmed.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                state.feed(&v, events);
            }
        }
    }
    if let Some(err) = state.error.take() {
        let low = err.to_ascii_lowercase();
        let code = if low.contains("context length") || low.contains("too many tokens") || low.contains("n_ctx") {
            "context_length_exceeded"
        } else {
            "ollama_error"
        };
        return Err(ApiError::Server { status: 400, code: code.into(), message: format!("Ollama: {err}") });
    }
    if !state.done {
        return Err(ApiError::Network("Ollama closed the connection before finishing the answer.".into()));
    }
    Ok(state.finish(events))
}

// ============================================================================
// Automatic GPU/RAM idle unloading & activity tracking
// ============================================================================

struct LocalActivity {
    in_flight: usize,
    last_done: Instant,
    last_runtime: Option<RuntimeKind>,
    last_api_model: String,
    pending_unload: bool,
}

impl Default for LocalActivity {
    fn default() -> Self {
        Self {
            in_flight: 0,
            last_done: Instant::now(),
            last_runtime: None,
            last_api_model: String::new(),
            pending_unload: false,
        }
    }
}

static LOCAL_ACTIVITY: LazyLock<Mutex<LocalActivity>> = LazyLock::new(|| Mutex::new(LocalActivity::default()));
static WATCHDOG_STARTED: AtomicBool = AtomicBool::new(false);

// There is one managed llama-server per process. A different GGUF replaces it,
// and switching to any external runtime stops it. Protect the entire stream,
// including startup. External servers can still handle requests concurrently.
static LOCAL_STREAMS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());
type LocalStreamPermit<'a> = Either<tokio::sync::RwLockWriteGuard<'a, ()>, tokio::sync::RwLockReadGuard<'a, ()>>;

async fn reserve_local_stream<'a>(
    streams: &'a tokio::sync::RwLock<()>,
    runtime: &RuntimeKind,
    cancel: &CancellationToken,
) -> Result<LocalStreamPermit<'a>, ApiError> {
    let exclusive = *runtime == RuntimeKind::Gguf;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ApiError::Cancelled),
        permit = streams.write(), if exclusive => Ok(Either::Left(permit)),
        permit = streams.read(), if !exclusive => Ok(Either::Right(permit)),
    }
}

struct LocalActivityGuard;

impl Drop for LocalActivityGuard {
    fn drop(&mut self) {
        if let Ok(mut act) = LOCAL_ACTIVITY.lock() {
            act.in_flight = act.in_flight.saturating_sub(1);
            act.last_done = Instant::now();
        }
    }
}

fn begin_local_activity(model: &LocalModel) -> LocalActivityGuard {
    if let Ok(mut act) = LOCAL_ACTIVITY.lock() {
        act.in_flight += 1;
        act.last_done = Instant::now();
        act.last_runtime = Some(model.runtime.clone());
        act.last_api_model = model.api_model.clone();
        act.pending_unload = true;
    }
    ensure_idle_watchdog();
    LocalActivityGuard
}

fn clear_pending_unload() {
    if let Ok(mut act) = LOCAL_ACTIVITY.lock() {
        act.pending_unload = false;
    }
}

fn ensure_idle_watchdog() {
    if WATCHDOG_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let mins = idle_unload_mins();
                if mins <= 0 {
                    continue;
                }
                // Never race a new stream between checking idle time and eviction.
                let Ok(_permit) = LOCAL_STREAMS.try_write() else { continue };
                let due: Option<(Option<RuntimeKind>, String)> = {
                    let Ok(mut act) = LOCAL_ACTIVITY.lock() else { continue };
                    if act.in_flight == 0 && act.pending_unload && act.last_done.elapsed() >= Duration::from_secs((mins as u64) * 60) {
                        act.pending_unload = false;
                        Some((act.last_runtime.clone(), act.last_api_model.clone()))
                    } else {
                        None
                    }
                };
                let Some((rt, api_model)) = due else { continue };
                // Stop managed llama-server whenever idle timeout elapses.
                stop_managed_server();
                match rt {
                    Some(RuntimeKind::LmStudio) => {
                        if let Some(cli) = find_lms_cli() {
                            let target = api_model.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let mut cmd = Command::new(&cli);
                                if target.is_empty() {
                                    cmd.args(["unload", "--all"]);
                                } else {
                                    cmd.args(["unload", &target]);
                                }
                                cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                                hide_console(&mut cmd);
                                let _ = cmd.status();
                            })
                            .await;
                        }
                    }
                    Some(RuntimeKind::Ollama) => {
                        // Ollama normally honors `keep_alive`; send explicit `keep_alive: 0` as belt-and-suspenders.
                        if !api_model.is_empty() {
                            let client = local_http_client(Duration::from_secs(5));
                            let _ = client
                                .post(format!("{}/api/generate", ollama_base()))
                                .json(&json!({ "model": api_model, "keep_alive": 0 }))
                                .send()
                                .await;
                        }
                    }
                    _ => {}
                }
            }
        });
    } else {
        WATCHDOG_STARTED.store(false, Ordering::Release);
    }
}

pub fn idle_unload_mins() -> i32 {
    load_config().idle_unload_mins
}

pub fn unload_on_switch_enabled() -> bool {
    load_config().unload_on_switch
}

pub fn idle_unload_label(mins: i32) -> String {
    if mins < 0 {
        "Never".to_string()
    } else if mins == 0 {
        "After each turn".to_string()
    } else {
        format!("After {mins} min")
    }
}

pub fn set_idle_unload_mins(mins: i32) -> Result<String, String> {
    if mins < -1 || mins > 1440 {
        return Err("Idle unload must be Never (-1), After each turn (0), or 1 to 1440 minutes.".into());
    }
    let mut cfg = load_config();
    cfg.idle_unload_mins = mins;
    save_config(&cfg)?;
    if mins > 0 {
        ensure_idle_watchdog();
    }
    Ok(format!("Local GPU auto-unload set to: {}.", idle_unload_label(mins)))
}

pub fn set_unload_on_switch(on: bool) -> Result<String, String> {
    let mut cfg = load_config();
    cfg.unload_on_switch = on;
    save_config(&cfg)?;
    Ok(if on {
        "Local models will automatically unload when switching to another model.".into()
    } else {
        "Local models will stay loaded when switching models (until idle timeout or manual unload).".into()
    })
}

/// Called when an agent turn completes. When auto-unload is set to `0` ("After each turn"),
/// immediately evicts the local model from GPU/RAM (as long as no other request is in flight).
pub fn on_turn_finished(model_id: &str) {
    if is_local_id(model_id) && idle_unload_mins() == 0 {
        unload_if_idle(model_id);
    }
}

/// Called when a session switches away from a local model to a cloud/BYO model or another local model.
/// Frees the previous model's GPU/RAM immediately when `unload_on_switch` is enabled.
pub fn on_model_switched(prev_model_id: &str, next_model_id: &str) {
    if is_local_id(prev_model_id) && prev_model_id != next_model_id && unload_on_switch_enabled() {
        unload_if_idle(prev_model_id);
    }
}

fn unload_if_idle(model_id: &str) {
    let idle_since = match LOCAL_ACTIVITY.lock() {
        Ok(act) if act.in_flight == 0 => act.last_done,
        _ => return,
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let mid = model_id.to_owned();
        handle.spawn(async move {
            // Queue each distinct helper's cleanup. A new request may have won
            // the race to the runtime, in which case its own idle policy applies.
            let _permit = LOCAL_STREAMS.write().await;
            {
                let Ok(mut act) = LOCAL_ACTIVITY.lock() else { return };
                if act.in_flight != 0 || act.last_done != idle_since {
                    return;
                }
                act.pending_unload = false;
            }
            let _ = unload_model(&mid).await;
        });
    } else if let Ok(_permit) = LOCAL_STREAMS.try_write() {
        clear_pending_unload();
        stop_managed_server();
    }
}

/// Runs one chat turn on a local model, auto-starting its runtime as needed.
/// Never sends any data or transcripts to LessStrict servers.
pub async fn chat(
    _http: &reqwest::Client,
    route: &LocalRoute,
    req: &ChatRequest<'_>,
    events: &mpsc::UnboundedSender<StreamEvent>,
    cancel: &CancellationToken,
) -> Result<Completion, ApiError> {
    let _permit = reserve_local_stream(&LOCAL_STREAMS, &route.model.runtime, cancel).await?;
    let _activity = begin_local_activity(&route.model);
    let client = local_chat_client();
    let (base_url, api_model, runtime_name) = match route.model.runtime {
        RuntimeKind::Ollama => {
            stop_managed_server();
            ensure_ollama_running().await.map_err(|m| ApiError::Server { status: 400, code: "local_runner_unavailable".into(), message: m })?;
            let base = ollama_base();
            return ollama_chat(&base, &route.model.api_model, route.context_length, req, events, cancel).await;
        }
        RuntimeKind::LmStudio => {
            stop_managed_server();
            ensure_lmstudio_running().await.map_err(|m| ApiError::Server { status: 400, code: "local_runner_unavailable".into(), message: m })?;
            ("http://127.0.0.1:1234/v1".to_string(), route.model.api_model.clone(), "LM Studio".to_string())
        }
        RuntimeKind::OpenAiLocal => {
            stop_managed_server();
            let base = if route.model.base_url.is_empty() { "http://127.0.0.1:8080/v1".to_string() } else { route.model.base_url.clone() };
            (base, route.model.api_model.clone(), route.model.source.clone())
        }
        RuntimeKind::Gguf => {
            // 1. Prefer built-in / installed llama-server (direct GGUF with full GPU Vulkan/Metal offload & mmproj).
            if find_llama_server().is_some() {
                let base = ensure_managed_llama(&route.model, route.context_length, cancel).await.map_err(ApiError::from)?;
                (base, route.model.api_model.clone(), "Built-in GGUF runner".to_string())
            } else if route.model.source == "LM Studio" && find_lms_cli().is_some() {
                // 2. If this GGUF lives in LM Studio's folder, spin up LM Studio server and load it!
                ensure_lmstudio_running().await.map_err(|m| ApiError::Server { status: 400, code: "local_runner_unavailable".into(), message: m })?;
                let key = resolve_lmstudio_key(&route.model).await.unwrap_or_else(|| route.model.api_model.clone());
                ("http://127.0.0.1:1234/v1".to_string(), key, "LM Studio".to_string())
            } else if find_ollama_cli().is_some() {
                // 3. Fallback: auto-import GGUF into Ollama with `PARAMETER num_ctx` and run via native `/api/chat`.
                let tag = ensure_ollama_gguf_import(&route.model, route.context_length)
                    .await
                    .map_err(|m| ApiError::Server { status: 400, code: "local_runner_unavailable".into(), message: m })?;
                let base = ollama_base();
                return ollama_chat(&base, &tag, route.context_length, req, events, cancel).await;
            } else {
                return Err(ApiError::Server {
                    status: 400,
                    code: "local_runner_unavailable".into(),
                    message: "No local model runner is installed yet. Open Settings > Local models and click \"Install built-in runner\" (or start LM Studio / Ollama).".into(),
                });
            }
        }
    };

    let openai_route = crate::providers::local_route(&runtime_name, &base_url);
    let mut out = crate::providers::chat(&client, &openai_route, &api_model, req, events, cancel).await?;
    out.usage.billed_via = "local".to_string();
    Ok(out)
}

/// Immediately unloads EVERY loaded local model across Built-in GGUF runner, Ollama, and LM Studio.
pub async fn unload_all() -> Result<String, String> {
    clear_pending_unload();
    let mut freed: Vec<String> = Vec::new();

    if let Some((name, _)) = managed_server_active() {
        stop_managed_server();
        freed.push(format!("{name} (Built-in runner)"));
    }

    // Ollama: probe /api/ps quickly and unload any loaded models.
    let probe = local_probe_client();
    let base = ollama_base();
    if let Ok(ps) = probe.get(format!("{base}/api/ps")).send().await {
        if let Ok(v) = ps.json::<Value>().await {
            let names: Vec<String> = v
                .get("models")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_string)).collect())
                .unwrap_or_default();
            if !names.is_empty() {
                let cl = local_http_client(Duration::from_secs(8));
                for name in &names {
                    let _ = cl.post(format!("{base}/api/generate")).json(&json!({ "model": name, "keep_alive": 0 })).send().await;
                }
                if names.len() == 1 {
                    freed.push(format!("{} (Ollama)", names[0]));
                } else {
                    freed.push(format!("{} Ollama models", names.len()));
                }
            }
        }
    }

    // LM Studio: probe /api/v0/models and unload if any model is currently loaded.
    if let Ok(res) = probe.get("http://127.0.0.1:1234/api/v0/models").send().await {
        if let Ok(v) = res.json::<Value>().await {
            let loaded_lms: Vec<String> = v
                .get("data")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|m| m.get("state").and_then(Value::as_str) == Some("loaded"))
                        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if !loaded_lms.is_empty() {
                if let Some(cli) = find_lms_cli() {
                    let ok = tokio::task::spawn_blocking(move || {
                        let mut cmd = Command::new(&cli);
                        cmd.args(["unload", "--all"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                        hide_console(&mut cmd);
                        cmd.status().map(|s| s.success()).unwrap_or(false)
                    })
                    .await
                    .unwrap_or(false);
                    if ok {
                        if loaded_lms.len() == 1 {
                            freed.push(format!("{} (LM Studio)", loaded_lms[0]));
                        } else {
                            freed.push(format!("{} LM Studio models", loaded_lms.len()));
                        }
                    }
                }
            }
        }
    }

    if freed.is_empty() {
        Ok("No local models are currently loaded in GPU or system memory.".into())
    } else {
        Ok(format!("Freed GPU/RAM memory: unloaded {}.", freed.join(", ")))
    }
}

/// Immediately unloads a local model from GPU/RAM to free VRAM.
pub async fn unload_model(model_id: &str) -> Result<String, String> {
    let cfg = load_config();
    let Some(model) = cfg.catalog.iter().find(|m| m.id == model_id).cloned() else {
        return Err("That local model was not found.".into());
    };
    match model.runtime {
        RuntimeKind::Ollama => {
            let client = local_http_client(Duration::from_secs(10));
            let res = client
                .post(format!("{}/api/generate", ollama_base()))
                .json(&json!({ "model": model.api_model, "keep_alive": 0 }))
                .send()
                .await
                .map_err(|e| format!("Could not reach Ollama to unload {}: {e}", model.name))?;
            if !res.status().is_success() {
                return Err(format!("Ollama returned HTTP {} while unloading {}.", res.status().as_u16(), model.name));
            }
            Ok(format!("Unloaded {} from Ollama memory.", model.name))
        }
        RuntimeKind::LmStudio => {
            let cli = find_lms_cli().ok_or("LM Studio CLI (`lms`) was not found; eject the model inside LM Studio.")?;
            let target = model.api_model.clone();
            let out = tokio::task::spawn_blocking(move || {
                let mut cmd = Command::new(&cli);
                cmd.args(["unload", &target]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                hide_console(&mut cmd);
                cmd.output()
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Could not run `lms unload`: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if err.is_empty() { format!("Could not unload {} in LM Studio.", model.name) } else { err });
            }
            Ok(format!("Unloaded {} from LM Studio memory.", model.name))
        }
        RuntimeKind::Gguf => {
            stop_managed_server();
            Ok(format!("Stopped built-in runner and freed VRAM for {}.", model.name))
        }
        RuntimeKind::OpenAiLocal => Err(format!("{} is managed by its external server ({}). Unload it from that server.", model.name, model.source)),
    }
}

/// Unloads all active models on a runtime (`"llama"`, `"ollama"`, or `"lmstudio"`).
pub async fn unload_runtime(runtime_id: &str) -> Result<String, String> {
    match runtime_id {
        "llama" => {
            stop_managed_server();
            Ok("Stopped built-in GGUF runner and freed GPU memory.".into())
        }
        "ollama" => {
            let client = local_http_client(Duration::from_secs(10));
            let base = ollama_base();
            let ps = client.get(format!("{base}/api/ps")).send().await.map_err(|e| format!("Ollama is not reachable: {e}"))?;
            let v: Value = ps.json().await.map_err(|e| e.to_string())?;
            let names: Vec<String> = v
                .get("models")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_string)).collect())
                .unwrap_or_default();
            if names.is_empty() {
                return Ok("No Ollama models are currently loaded in memory.".into());
            }
            for name in &names {
                let _ = client.post(format!("{base}/api/generate")).json(&json!({ "model": name, "keep_alive": 0 })).send().await;
            }
            Ok(format!("Unloaded {} Ollama model(s) from memory.", names.len()))
        }
        "lmstudio" => {
            let cli = find_lms_cli().ok_or("LM Studio CLI (`lms`) was not found.")?;
            let out = tokio::task::spawn_blocking(move || {
                let mut cmd = Command::new(&cli);
                cmd.args(["unload", "--all"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                hide_console(&mut cmd);
                cmd.output()
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Could not run `lms unload --all`: {e}"))?;
            if !out.status.success() {
                return Err("Could not unload LM Studio models.".into());
            }
            Ok("Unloaded all LM Studio models from memory.".into())
        }
        _ => Err("Unknown local runtime.".into()),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalBenchmarkResult {
    pub model_id: String,
    pub model_name: String,
    pub runtime: String,
    pub ok: bool,
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub output_tokens: u64,
    pub tok_per_sec: f64,
    pub preview: String,
    pub error: Option<String>,
}

/// Runs a compact 1-turn live speed probe on a local model, measuring real TTFT and tokens/sec.
pub async fn benchmark_model(model_id: &str, cancel: &CancellationToken) -> LocalBenchmarkResult {
    let local_route = route(model_id).or_else(|| {
        let cfg = load_config();
        let m = cfg.catalog.into_iter().find(|m| m.id == model_id)?;
        let ctx = cfg
            .context_overrides
            .get(&m.id)
            .copied()
            .filter(|&c| c >= 2048)
            .unwrap_or_else(|| if m.context_length >= 2048 { m.context_length } else { DEFAULT_CONTEXT });
        Some(Arc::new(LocalRoute { model: m, context_length: ctx }))
    });
    let Some(local_route) = local_route else {
        return LocalBenchmarkResult {
            model_id: model_id.to_string(),
            model_name: model_id.to_string(),
            runtime: String::new(),
            ok: false,
            ttft_ms: 0,
            total_ms: 0,
            output_tokens: 0,
            tok_per_sec: 0.0,
            preview: String::new(),
            error: Some("Model not found in local catalog. Click Scan device first.".into()),
        };
    };

    let started = Instant::now();
    let (tx, mut rx) = mpsc::unbounded_channel::<StreamEvent>();
    let first_token = Arc::new(Mutex::new(None::<Instant>));
    let ft_clone = first_token.clone();
    let reader = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, StreamEvent::Text(_) | StreamEvent::Reasoning(_)) {
                if let Ok(mut g) = ft_clone.lock() {
                    if g.is_none() {
                        *g = Some(Instant::now());
                    }
                }
            }
        }
    });

    let msgs = vec![Msg::User {
        content: "Reply with the numbers 1 through 20 separated by spaces, and nothing else.".into(),
    }];
    let req = ChatRequest {
        model: &local_route.model.id,
        system: "Be concise. Follow instructions literally.",
        messages: &msgs,
        tools: &[],
        effort: None,
        max_tokens: Some(64),
        temperature: Some(0.0),
        session: "local-bench",
        task: None,
        cache: false,
    };

    let client = local_chat_client();
    let res = chat(&client, &local_route, &req, &tx, cancel).await;
    drop(tx);
    let _ = reader.await;

    let total = started.elapsed();
    let ttft = first_token
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|t| t.saturating_duration_since(started))
        .unwrap_or(total);

    match res {
        Ok(comp) => {
            let out_tokens = if comp.usage.output_tokens > 0 {
                comp.usage.output_tokens
            } else {
                crate::compact::tokens_of(&comp.text).max(1)
            };
            let gen_secs = total.saturating_sub(ttft).as_secs_f64();
            let eff_secs = if gen_secs >= 0.05 { gen_secs } else { total.as_secs_f64().max(0.001) };
            let tps = ((out_tokens as f64 / eff_secs) * 10.0).round() / 10.0;
            let preview = comp.text.trim().chars().take(120).collect();
            LocalBenchmarkResult {
                model_id: local_route.model.id.clone(),
                model_name: local_route.model.name.clone(),
                runtime: local_route.model.runtime.label().to_string(),
                ok: true,
                ttft_ms: ttft.as_millis() as u64,
                total_ms: total.as_millis() as u64,
                output_tokens: out_tokens,
                tok_per_sec: tps,
                preview,
                error: None,
            }
        }
        Err(err) => LocalBenchmarkResult {
            model_id: local_route.model.id.clone(),
            model_name: local_route.model.name.clone(),
            runtime: local_route.model.runtime.label().to_string(),
            ok: false,
            ttft_ms: ttft.as_millis() as u64,
            total_ms: total.as_millis() as u64,
            output_tokens: 0,
            tok_per_sec: 0.0,
            preview: String::new(),
            error: Some(err.to_string()),
        },
    }
}

async fn resolve_lmstudio_key(model: &LocalModel) -> Option<String> {
    let client = local_http_client(PROBE_TIMEOUT);
    let (_, list) = probe_lmstudio(&client).await;
    let needle = normalize_key(&model.name);
    list.into_iter()
        .find(|m| normalize_key(&m.api_model).contains(&needle) || needle.contains(&normalize_key(&m.api_model)))
        .map(|m| m.api_model)
}

// ============================================================================
// Config mutation helpers (called by Settings UI, TUI, and CLI — all paid-gated)
// ============================================================================

pub fn set_enabled(model_id: &str, on: bool) -> Result<String, String> {
    let mut cfg = load_config();
    let model_name = cfg.catalog.iter().find(|m| m.id == model_id).map(|m| m.name.clone()).unwrap_or_else(|| model_id.to_string());
    if on {
        if !cfg.enabled.iter().any(|x| x == model_id) {
            cfg.enabled.push(model_id.to_string());
        }
        save_config(&cfg)?;
        Ok(format!("{model_name} is now enabled in your model picker."))
    } else {
        cfg.enabled.retain(|x| x != model_id);
        save_config(&cfg)?;
        Ok(format!("{model_name} is hidden from your model picker."))
    }
}

pub fn set_context(model_id: &str, ctx: u64) -> Result<String, String> {
    if ctx < 2048 || ctx > 1_048_576 {
        return Err("Context length must be between 2,048 and 1,048,576 tokens.".into());
    }
    let mut cfg = load_config();
    cfg.context_overrides.insert(model_id.to_string(), ctx);
    save_config(&cfg)?;
    Ok(format!("Context length set to {}k tokens.", ctx / 1024))
}

pub fn add_folder(folder: &str) -> Result<String, String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() {
        return Err("Enter a folder path containing GGUF models.".into());
    }
    let p = PathBuf::from(trimmed);
    if !p.is_dir() {
        return Err(format!("Folder does not exist: {trimmed}"));
    }
    let canon = std::fs::canonicalize(&p).unwrap_or(p).display().to_string();
    let mut cfg = load_config();
    if !cfg.folders.iter().any(|f| f.eq_ignore_ascii_case(&canon)) {
        cfg.folders.push(canon.clone());
        save_config(&cfg)?;
    }
    Ok(format!("Added model folder: {canon}"))
}

pub fn remove_folder(folder: &str) -> Result<String, String> {
    let mut cfg = load_config();
    let before = cfg.folders.len();
    cfg.folders.retain(|f| !f.eq_ignore_ascii_case(folder.trim()));
    if cfg.folders.len() == before {
        return Err("That folder was not in your custom scan list.".into());
    }
    save_config(&cfg)?;
    Ok("Removed custom model folder.".into())
}

pub fn add_custom_endpoint(url: &str) -> Result<String, String> {
    let clean = url.trim().trim_end_matches('/').to_string();
    if !is_safe_local_url(&clean) {
        return Err("Local server URL must use localhost or 127.0.0.1 (for example http://127.0.0.1:8080/v1).".into());
    }
    let mut cfg = load_config();
    if !cfg.custom_endpoints.iter().any(|e| e.eq_ignore_ascii_case(&clean)) {
        cfg.custom_endpoints.push(clean.clone());
        save_config(&cfg)?;
    }
    Ok(format!("Added local endpoint: {clean}"))
}

pub fn remove_custom_endpoint(url: &str) -> Result<String, String> {
    let mut cfg = load_config();
    cfg.custom_endpoints.retain(|e| !e.eq_ignore_ascii_case(url.trim().trim_end_matches('/')));
    save_config(&cfg)?;
    Ok("Removed local endpoint.".into())
}

/// Safely deletes ONLY models owned by LS Code (`~/.lscode/models/...`) or registered in Ollama.
/// Never deletes files inside a user's external LM Studio or custom folders.
pub async fn delete_model(model_id: &str) -> Result<String, String> {
    let mut cfg = load_config();
    let Some(model) = cfg.catalog.iter().find(|m| m.id == model_id).cloned() else {
        return Err("That local model was not found.".into());
    };
    match model.runtime {
        RuntimeKind::Ollama => {
            ensure_ollama_running().await?;
            let client = local_http_client(Duration::from_secs(15));
            let res = client
                .delete(format!("{}/api/delete", ollama_base()))
                .json(&json!({ "name": model.api_model }))
                .send()
                .await
                .map_err(|e| format!("Could not delete from Ollama: {e}"))?;
            if !res.status().is_success() {
                return Err(format!("Ollama refused to delete {} (status {}).", model.api_model, res.status().as_u16()));
            }
        }
        RuntimeKind::Gguf => {
            let Some(ref path_str) = model.path else {
                return Err("Model path is unknown.".into());
            };
            let root = std::fs::canonicalize(models_dir()).map_err(|_| "Only models downloaded by LS Code can be deleted from here.".to_string())?;
            let target = std::fs::canonicalize(path_str).map_err(|e| format!("Model file not found: {e}"))?;
            if !target.starts_with(&root) {
                return Err("Only models inside LS Code's own models folder can be deleted here. Manage LM Studio or external files in their own app.".into());
            }
            stop_managed_server();
            // Remove all sibling shards safely inside LS Code's models folder!
            let mut to_remove = vec![target.clone()];
            if let (Some(parent), Some(fname)) = (target.parent(), target.file_name().and_then(|n| n.to_str())) {
                for shard in expand_hf_shards(fname).into_iter().skip(1) {
                    let cand = parent.join(&shard);
                    if let Ok(canon) = std::fs::canonicalize(&cand) {
                        if canon.starts_with(&root) && canon != target {
                            to_remove.push(canon);
                        }
                    }
                }
            }
            for f in to_remove {
                std::fs::remove_file(&f).map_err(|e| format!("Could not delete file {}: {e}", f.display()))?;
            }
        }
        _ => {
            return Err("External server models cannot be deleted from LS Code; disable or remove them in their app.".into());
        }
    }
    cfg.enabled.retain(|x| x != model_id);
    cfg.catalog.retain(|m| m.id != model_id);
    save_config(&cfg)?;
    Ok(format!("Deleted {}.", model.name))
}

/// Builds the full Settings > Local models JSON payload for the Desktop Window UI.
pub fn view(allowed: bool, reason: &str) -> Value {
    let hw = detect_hardware();
    let cfg = load_config();
    if !allowed {
        return json!({
            "allowed": false,
            "reason": reason,
            "hardware": hw,
            "runtimes": [],
            "models": [],
            "recommended": recommended_for_device(&hw, &[]).into_iter().take(4).collect::<Vec<_>>(),
            "downloads": [],
            "folders": [],
            "custom_endpoints": [],
            "models_dir": models_dir().display().to_string(),
        });
    }
    let enabled_set: HashSet<&str> = cfg.enabled.iter().map(String::as_str).collect();
    let models_json: Vec<Value> = cfg
        .catalog
        .iter()
        .map(|m| {
            let ctx = cfg.context_overrides.get(&m.id).copied().unwrap_or(m.context_length);
            let fit = fit_for_device(m.size_bytes, &hw);
            json!({
                "id": m.id,
                "name": m.name,
                "api_model": m.api_model,
                "runtime": m.runtime,
                "runtime_label": m.runtime.label(),
                "source": m.source,
                "path": m.path,
                "size_bytes": m.size_bytes,
                "size_label": format_bytes(m.size_bytes),
                "quant": m.quant,
                "params": m.params,
                "context_length": ctx,
                "vision": m.vision,
                "reasoning": m.reasoning,
                "loaded": m.loaded,
                "removable": m.removable,
                "enabled": enabled_set.contains(m.id.as_str()),
                "fit": fit,
            })
        })
        .collect();

    let lms_cli = find_lms_cli();
    let ollama_cli = find_ollama_cli();
    let llama_cli = find_llama_server();
    let lms_count = cfg.catalog.iter().filter(|m| m.runtime == RuntimeKind::LmStudio || m.source == "LM Studio").count();
    let ollama_count = cfg.catalog.iter().filter(|m| m.runtime == RuntimeKind::Ollama).count();
    let gguf_count = cfg.catalog.iter().filter(|m| m.runtime == RuntimeKind::Gguf).count();

    let runtimes = vec![
        RuntimeStatus {
            id: "lmstudio".into(),
            name: "LM Studio".into(),
            installed: lms_cli.is_some() || lms_count > 0,
            running: cfg.catalog.iter().any(|m| m.runtime == RuntimeKind::LmStudio),
            url: "http://127.0.0.1:1234/v1".into(),
            cli_path: lms_cli.as_ref().map(|p| p.display().to_string()),
            models_count: lms_count,
            note: if lms_cli.is_some() { "Detected — click Scan device to refresh live status".into() } else if lms_count > 0 { "LM Studio models found on disk".into() } else { "Not detected".into() },
        },
        RuntimeStatus {
            id: "ollama".into(),
            name: "Ollama".into(),
            installed: ollama_cli.is_some() || ollama_count > 0,
            running: cfg.catalog.iter().any(|m| m.runtime == RuntimeKind::Ollama && m.loaded),
            url: ollama_base(),
            cli_path: ollama_cli.as_ref().map(|p| p.display().to_string()),
            models_count: ollama_count,
            note: if ollama_cli.is_some() { "Detected — supports native num_ctx, direct pulls, and on-demand start".into() } else { "Not detected".into() },
        },
        RuntimeStatus {
            id: "llama".into(),
            name: "Built-in GGUF runner (llama.cpp)".into(),
            installed: llama_cli.is_some(),
            running: managed_server_active().is_some(),
            url: managed_server_active().map(|(_, u)| u).unwrap_or_default(),
            cli_path: llama_cli.as_ref().map(|p| p.display().to_string()),
            models_count: gguf_count,
            note: if llama_cli.is_some() { "Ready — runs any GGUF directly with GPU acceleration".into() } else { "Click Install runner to run any downloaded GGUF directly".into() },
        },
    ];

    json!({
        "allowed": true,
        "reason": "",
        "hardware": hw,
        "runtimes": runtimes,
        "models": models_json,
        "recommended": recommended_for_device(&hw, &cfg.catalog),
        "downloads": active_downloads(),
        "folders": cfg.folders,
        "custom_endpoints": cfg.custom_endpoints,
        "models_dir": models_dir().display().to_string(),
        "download_target": if cfg.download_target.is_empty() { "lscode" } else { cfg.download_target.as_str() },
        "idle_unload_mins": cfg.idle_unload_mins,
        "unload_on_switch": cfg.unload_on_switch,
    })
}

pub fn view_with_scan(allowed: bool, reason: &str, scan: DiscoveryResult) -> Value {
    let mut v = view(allowed, reason);
    if allowed {
        v["hardware"] = json!(scan.hardware);
        v["runtimes"] = json!(scan.runtimes);
    }
    v
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collab_local_gguf_stream_blocks_replacement_and_runtime_switches() {
        for other in [RuntimeKind::Gguf, RuntimeKind::Ollama, RuntimeKind::LmStudio, RuntimeKind::OpenAiLocal] {
            let streams = tokio::sync::RwLock::new(());
            let cancel = CancellationToken::new();
            let managed = reserve_local_stream(&streams, &RuntimeKind::Gguf, &cancel).await.unwrap();
            assert!(streams.try_write().is_err(), "idle cleanup must wait for a response");
            let queued = reserve_local_stream(&streams, &other, &cancel);
            tokio::pin!(queued);
            assert!(futures_util::poll!(&mut queued).is_pending(), "{other:?} would replace a live runner");
            drop(managed);
            let _next = tokio::time::timeout(Duration::from_secs(1), queued).await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn collab_local_external_streams_share_access_and_cancel_waiting_gguf() {
        let streams = tokio::sync::RwLock::new(());
        let live = CancellationToken::new();
        let first = reserve_local_stream(&streams, &RuntimeKind::Ollama, &live).await.unwrap();
        let second = tokio::time::timeout(Duration::from_secs(1), reserve_local_stream(&streams, &RuntimeKind::LmStudio, &live))
            .await
            .unwrap()
            .unwrap();
        let cancel = CancellationToken::new();
        let waiting = reserve_local_stream(&streams, &RuntimeKind::Gguf, &cancel);
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        cancel.cancel();
        assert!(matches!(tokio::time::timeout(Duration::from_secs(1), waiting).await, Ok(Err(ApiError::Cancelled))));
        assert!(streams.try_read().is_ok(), "a cancelled writer must leave the fair queue");
        drop((first, second));
        assert!(streams.try_write().is_ok());
        // Pre-cancelled requests must never select a runtime, even when it is free.
        for kind in [RuntimeKind::OpenAiLocal, RuntimeKind::Gguf] {
            assert!(matches!(reserve_local_stream(&streams, &kind, &cancel).await, Err(ApiError::Cancelled)));
        }
    }

    fn test_hw(ram_gb: u64, vram_gb: u64, unified: bool) -> HardwareInfo {
        HardwareInfo {
            os: "windows".into(),
            arch: "x86_64".into(),
            cpu_name: "Test CPU".into(),
            cpu_cores: 16,
            ram_total_bytes: ram_gb * 1_073_741_824,
            ram_available_bytes: (ram_gb * 3 / 4) * 1_073_741_824,
            gpu_name: if vram_gb > 0 { Some("Test GPU".into()) } else { None },
            gpu_vram_bytes: vram_gb * 1_073_741_824,
            gpu_count: usize::from(vram_gb > 0),
            unified_memory: unified,
            summary: String::new(),
        }
    }

    #[test]
    fn device_fit_accurately_ranks_gpu_hybrid_tight_and_too_large() {
        let rtx12 = test_hw(32, 12, false);
        assert_eq!(fit_for_device(5 * 1_073_741_824, &rtx12).level, "great", "5 GB fits fully in 12 GB VRAM");
        assert_eq!(fit_for_device(15 * 1_073_741_824, &rtx12).level, "good", "15 GB hybrid GPU+RAM on 32 GB");
        assert_eq!(fit_for_device(42 * 1_073_741_824, &rtx12).level, "too_large", "42 GB exceeds 32 GB RAM");

        let laptop8 = test_hw(8, 0, false);
        assert_eq!(fit_for_device(2 * 1_073_741_824, &laptop8).level, "good", "2 GB fits on 8 GB laptop");
        assert_eq!(fit_for_device(5 * 1_073_741_824, &laptop8).level, "tight", "5 GB is tight on 8 GB laptop");
        assert_eq!(fit_for_device(14 * 1_073_741_824, &laptop8).level, "too_large");

        let mac64 = test_hw(64, 48, true);
        assert_eq!(fit_for_device(20 * 1_073_741_824, &mac64).level, "great");
    }

    #[test]
    fn gguf_scanner_pairs_mmproj_groups_shards_and_parses_metadata() {
        let dir = std::env::temp_dir().join(format!("lscode-local-scan-{}", uuid::Uuid::new_v4().simple()));
        let sub = dir.join("org").join("Qwen3-14B-Vision-GGUF");
        std::fs::create_dir_all(&sub).unwrap();

        // Create two shards (>10MB each) + one mmproj companion file.
        let stub = vec![0u8; 11 * 1024 * 1024];
        std::fs::write(sub.join("Qwen3-14B-Q4_K_M-00001-of-00002.gguf"), &stub).unwrap();
        std::fs::write(sub.join("Qwen3-14B-Q4_K_M-00002-of-00002.gguf"), &stub).unwrap();
        std::fs::write(sub.join("mmproj-Qwen3-14B-F16.gguf"), &stub).unwrap();

        let found = scan_gguf_dir(&dir, "LM Studio", false);
        assert_eq!(found.len(), 1, "two shards + mmproj must collapse into one model entry");
        let m = &found[0];
        assert_eq!(m.quant, "Q4_K_M");
        assert_eq!(m.params, "14B");
        assert!(m.vision, "mmproj companion marks model as vision-capable");
        assert!(m.mmproj_path.is_some());
        assert_eq!(m.size_bytes, 22 * 1024 * 1024, "sums both shard sizes");
        assert!(m.path.as_deref().unwrap().ends_with("00001-of-00002.gguf"));
        assert!(!m.removable);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_lmstudio_v0_and_ollama_tags_and_skips_embeddings() {
        let lms = parse_lmstudio_v0(&json!({
            "data": [
                { "id": "qwen2.5-coder-14b-instruct", "type": "llm", "state": "loaded", "quantization": "Q4_K_M", "max_context_length": 32768 },
                { "id": "text-embedding-nomic-embed-text-v1.5", "type": "embeddings", "state": "not-loaded" },
                { "id": "gemma-3-12b-it", "type": "vlm", "state": "not-loaded", "quantization": "Q4_K_M", "max_context_length": 65536 }
            ]
        }));
        assert_eq!(lms.len(), 2);
        assert!(lms[0].loaded);
        assert_eq!(lms[0].runtime, RuntimeKind::LmStudio);
        assert!(lms[1].vision);

        let mut loaded = HashSet::new();
        loaded.insert("qwen3:14b".to_string());
        let oll = parse_ollama_tags(
            &json!({
                "models": [
                    { "name": "qwen3:14b", "size": 9_300_000_000u64, "details": { "parameter_size": "14.8B", "quantization_level": "Q4_K_M" } },
                    { "name": "nomic-embed-text:latest", "size": 274_000_000u64 }
                ]
            }),
            &loaded,
        );
        assert_eq!(oll.len(), 1);
        assert!(oll[0].loaded);
        assert!(oll[0].reasoning);
        assert_eq!(oll[0].quant, "Q4_K_M");
    }

    #[test]
    fn paid_plan_gate_strips_local_models_and_routes_when_disallowed() {
        let home = std::env::temp_dir().join(format!("lscode-local-gate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let model = LocalModel {
            id: "local:ollama/qwen3:8b".into(),
            name: "qwen3 (8b)".into(),
            api_model: "qwen3:8b".into(),
            runtime: RuntimeKind::Ollama,
            base_url: "http://127.0.0.1:11434/v1".into(),
            path: None,
            mmproj_path: None,
            source: "Ollama".into(),
            size_bytes: 5_000_000_000,
            quant: "Q4_K_M".into(),
            params: "8B".into(),
            context_length: 32_768,
            vision: false,
            reasoning: true,
            loaded: true,
            removable: true,
        };
        save_config(&LocalConfig { enabled: vec![model.id.clone()], catalog: vec![model.clone()], ..Default::default() }).unwrap();

        let mut list = vec![ModelInfo {
            id: "ls-main".into(),
            name: "LS Main".into(),
            description: None,
            context_length: 128_000,
            max_output_tokens: 16_000,
            pricing: Pricing::default(),
            capabilities: Capabilities { vision: true, video: false, audio: false, tools: true, reasoning: false },
            effort_levels: Vec::new(),
            default_effort: None,
            free: false,
            free_until: String::new(),
            provider: String::new(),
            local: false,
            local_runtime: String::new(),
            local_size: String::new(),
            subscription: String::new(),
            team_name: String::new(),
            team_provider: String::new(),
            team_provider_id: String::new(),
            max_images: None,
            max_image_bytes: None,
            max_single_image_bytes: None,
        }];

        // Feature flag off (allowed = false): zero local models and route() returns None!
        extend(&mut list, false);
        assert_eq!(list.len(), 1);
        assert!(route("local:ollama/qwen3:8b").is_none());
        assert!(why_gone("local:ollama/qwen3:8b").contains("switched off at LessStrict"));
        assert_eq!(view(false, "switched off")["allowed"], json!(false));

        // Signed-in account (allowed = true): local model appears cleanly with provider == "" and local == true!
        extend(&mut list, true);
        assert_eq!(list.len(), 2);
        assert!(list[1].local);
        assert!(list[1].provider.is_empty());
        assert_eq!(list[1].local_runtime, "Ollama");
        assert!(route("local:ollama/qwen3:8b").is_some());

        // Switching back to disallowed immediately revokes route and removes model.
        extend(&mut list, false);
        assert_eq!(list.len(), 1);
        assert!(route("local:ollama/qwen3:8b").is_none());

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn recommended_catalog_sorts_best_fits_first_and_validates_local_urls() {
        let small = test_hw(8, 0, false);
        let recs = recommended_for_device(&small, &[]);
        assert!(!recs.is_empty());
        assert_eq!(recs[0]["fit"]["level"], json!("good"), "small laptop gets runnable models first");
        assert_eq!(recs.last().unwrap()["fit"]["level"], json!("too_large"), "70B lands at bottom");

        assert!(is_safe_local_url("http://127.0.0.1:8080/v1"));
        assert!(is_safe_local_url("http://localhost:1234/v1"));
        assert!(!is_safe_local_url("https://example.com/v1"));
        assert!(!is_safe_local_url("file:///etc/passwd"));

        assert_eq!(
            expand_hf_shards("model-q4_k_m-00001-of-00003.gguf"),
            vec!["model-q4_k_m-00001-of-00003.gguf", "model-q4_k_m-00002-of-00003.gguf", "model-q4_k_m-00003-of-00003.gguf"]
        );
        assert_eq!(expand_hf_shards("single-Q4_K_M.gguf"), vec!["single-Q4_K_M.gguf"]);
        let picked = pick_best_quants(&["m-q4_k_m-00001-of-00002.gguf".into(), "m-q4_k_m.gguf".into()]);
        assert_eq!(picked, vec!["m-q4_k_m.gguf"]);
    }

    #[test]
    fn ollama_native_chat_honors_num_ctx_streams_thinking_and_tools_and_pairs_mmproj_safely() {
        // 1. OLLAMA_HOST loopback resolution & safety
        assert_eq!(ollama_base_from(None), "http://127.0.0.1:11434");
        assert_eq!(ollama_base_from(Some("0.0.0.0:11435")), "http://127.0.0.1:11435");
        assert_eq!(ollama_base_from(Some("localhost:11436/")), "http://localhost:11436");
        assert_eq!(ollama_base_from(Some("https://evil.example.com")), "http://127.0.0.1:11434");

        // 2. Non-default Ollama registries (hf.co) preserve full registry prefix
        assert_eq!(
            ollama_manifest_tag(&["registry.ollama.ai".into(), "library".into(), "qwen3".into(), "8b".into()]),
            Some("qwen3:8b".into())
        );
        assert_eq!(
            ollama_manifest_tag(&["hf.co".into(), "unsloth".into(), "Qwen3-8B-GGUF".into(), "Q4_K_M".into()]),
            Some("hf.co/unsloth/Qwen3-8B-GGUF:Q4_K_M".into())
        );

        // 3. >5-shard HF filter catches shard 6, 12, etc. while keeping shard 1
        assert!(!is_secondary_shard("model-00001-of-00012.gguf"));
        assert!(is_secondary_shard("model-00006-of-00012.gguf"));
        assert!(is_secondary_shard("model-00012-of-00012.gguf"));
        assert!(!is_secondary_shard("model-q4_k_m.gguf"));

        // 4. Flat folder with two unrelated models only pairs mmproj to its matching model
        let dir = std::env::temp_dir().join(format!("lscode-local-mmproj-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = vec![0u8; 11 * 1024 * 1024];
        std::fs::write(dir.join("Qwen3-VL-8B-Q4_K_M.gguf"), &stub).unwrap();
        std::fs::write(dir.join("DeepSeek-R1-8B-Q4_K_M.gguf"), &stub).unwrap();
        std::fs::write(dir.join("mmproj-Qwen3-VL-8B-Q8_0.gguf"), &stub).unwrap();
        std::fs::write(dir.join("mmproj-Qwen3-VL-8B-BF16.gguf"), &stub).unwrap();
        let found = scan_gguf_dir(&dir, "Custom", false);
        let qwen = found.iter().find(|m| m.name.contains("Qwen3")).unwrap();
        let ds = found.iter().find(|m| m.name.contains("DeepSeek")).unwrap();
        assert!(qwen.mmproj_path.as_deref().unwrap().contains("BF16"), "should prefer BF16 mmproj");
        assert!(ds.mmproj_path.is_none(), "unrelated model in same flat folder must not inherit Qwen3 mmproj");
        let _ = std::fs::remove_dir_all(&dir);

        // 5. Native Ollama /api/chat payload carries options.num_ctx and base64 images
        let msgs = vec![
            Msg::Images {
                content: "Describe this".into(),
                images: vec!["data:image/png;base64,iVBORw0KGgo=".into()],
            },
            Msg::Assistant {
                content: String::new(),
                tool_calls: vec![ToolCall { id: "c1".into(), name: "read_file".into(), arguments: r#"{"path":"a.rs"}"#.into() }],
                reasoning_details: Vec::new(),
            },
            Msg::Tool { tool_call_id: "c1".into(), name: "read_file".into(), content: "fn main() {}".into() },
        ];
        let req = ChatRequest {
            model: "local:ollama/qwen3:8b",
            system: "Be helpful",
            messages: &msgs,
            tools: &[],
            effort: None,
            max_tokens: Some(1024),
            temperature: Some(0.2),
            session: "s1",
            task: None,
            cache: false,
        };
        let body = ollama_chat_body("qwen3:8b", 65_536, 5, &req);
        assert_eq!(body["options"]["num_ctx"], json!(65_536));
        assert_eq!(body["options"]["num_predict"], json!(1024));
        assert_eq!(body["keep_alive"], json!("5m"));
        assert_eq!(ollama_chat_body("qwen3:8b", 65_536, -1, &req)["keep_alive"], json!(-1));
        assert_eq!(ollama_chat_body("qwen3:8b", 65_536, 0, &req)["keep_alive"], json!("2m"));
        assert_eq!(idle_unload_label(-1), "Never");
        assert_eq!(idle_unload_label(0), "After each turn");
        assert_eq!(idle_unload_label(10), "After 10 min");
        let dcfg = LocalConfig::default();
        assert_eq!(dcfg.idle_unload_mins, 5);
        assert!(dcfg.unload_on_switch);
        assert_eq!(body["messages"][1]["images"][0], json!("iVBORw0KGgo="));
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["arguments"]["path"], json!("a.rs"));
        assert_eq!(body["messages"][3]["tool_name"], json!("read_file"));

        // 6. Native Ollama NDJSON stream extracts thinking, <think> fallback, tool_calls, and token usage
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = OllamaStreamState::default();
        st.feed(&json!({ "message": { "role": "assistant", "content": "<thi" }, "done": false }), &tx);
        st.feed(&json!({ "message": { "role": "assistant", "content": "nk>plan</think>\nDone!" }, "done": false }), &tx);
        st.feed(&json!({ "message": { "role": "assistant", "content": "", "tool_calls": [{ "function": { "name": "grep", "arguments": { "pattern": "foo" } } }] }, "done": true, "done_reason": "stop", "prompt_eval_count": 321, "eval_count": 45 }), &tx);
        let comp = st.finish(&tx);
        assert_eq!(comp.text, "Done!");
        assert_eq!(comp.tool_calls.len(), 1);
        assert_eq!(comp.tool_calls[0].name, "grep");
        assert_eq!(comp.usage.input_tokens, 321);
        assert_eq!(comp.usage.output_tokens, 45);
        assert_eq!(comp.usage.billed_via, "local");
        assert_eq!(comp.finish_reason, "tool_calls");
        let mut saw_reason = String::new();
        while let Ok(ev) = rx.try_recv() {
            if let StreamEvent::Reasoning(r) = ev {
                saw_reason.push_str(&r);
            }
        }
        assert_eq!(saw_reason, "plan");
    }
}
