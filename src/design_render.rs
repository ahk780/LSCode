//! The design check that looks at the real page.
//!
//! It opens an address (or a local HTML file) in the Chrome, Edge or Chromium already installed on
//! the computer, without a window, at phone width and at desktop width. For each it measures what
//! only a real page can show: whether it scrolls sideways and what sticks out, script errors, text
//! too faint against what is actually behind it, things too small to tap, fields that make an iPhone
//! zoom, broken images. It also saves a picture of each width for the model (or the user) to look at.
//!
//! Nothing is installed or downloaded. If no such browser is on the computer, it says so.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The browser to use: the one named in LSCODE_BROWSER, else the first found in the usual places (cached).
pub fn find_browser() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LSCODE_BROWSER") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p.trim())).filter(|p| p.exists());
        }
    }
    static CACHED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut places: Vec<PathBuf> = Vec::new();
            if cfg!(windows) {
                for root in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
                    if let Ok(base) = std::env::var(root) {
                        for tail in ["Google\\Chrome\\Application\\chrome.exe", "Microsoft\\Edge\\Application\\msedge.exe", "Chromium\\Application\\chrome.exe", "BraveSoftware\\Brave-Browser\\Application\\brave.exe"] {
                            places.push(Path::new(&base).join(tail));
                        }
                    }
                }
            } else if cfg!(target_os = "macos") {
                for app in ["Google Chrome.app/Contents/MacOS/Google Chrome", "Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "Chromium.app/Contents/MacOS/Chromium", "Brave Browser.app/Contents/MacOS/Brave Browser"] {
                    places.push(Path::new("/Applications").join(app));
                    if let Some(home) = dirs::home_dir() {
                        places.push(home.join("Applications").join(app));
                    }
                }
            } else {
                let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
                for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable", "brave-browser"] {
                    for d in &dirs {
                        places.push(d.join(name));
                    }
                }
            }
            places.into_iter().find(|p| p.is_file())
        })
        .clone()
}

/// Whether the browser must be started without its sandbox. Chrome on Linux will not start as the
/// root user with its sandbox on: it prints "Running as root without --no-sandbox is not supported"
/// and quits. So as root on Linux the sandbox is turned off; for any other user, and on Windows and
/// macOS, it stays on.
pub fn sandbox_off() -> bool {
    cfg!(target_os = "linux") && whoami::username().map(|u| u == "root").unwrap_or(false)
}

/// Turns what the model gave (an address, or a file in the project) into an address a browser opens.
pub fn address(cwd: &Path, given: &str) -> Result<String, String> {
    let g = given.trim();
    let lower = g.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(g.to_string());
    }
    if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("data:") {
        return Err("Give an http or https address, or an HTML file in the project.".to_string());
    }
    let path = crate::tools::resolve(cwd, g);
    if !path.is_file() {
        return Err(format!("There is no file at {}. Give an http or https address, or an HTML file.", crate::tools::display_path(cwd, &path)));
    }
    let full = path.canonicalize().unwrap_or(path);
    let text = full.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text).to_string();
    let encoded: String = text.chars().map(|c| if c == ' ' { "%20".to_string() } else if c == '#' { "%23".to_string() } else { c.to_string() }).collect();
    Ok(if encoded.starts_with('/') { format!("file://{encoded}") } else { format!("file:///{encoded}") })
}

struct Cdp {
    ws: Socket,
    next: u64,
    session: Option<String>,
    /// Messages that arrived while waiting for something else.
    events: Vec<Value>,
}

impl Cdp {
    async fn read(&mut self) -> Result<Value, String> {
        loop {
            match self.ws.next().await {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).map_err(|_| "the browser sent something unreadable".to_string()),
                Some(Ok(_)) => continue,
                _ => return Err("the browser closed".to_string()),
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = &self.session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::text(msg.to_string())).await.map_err(|_| "the browser closed".to_string())?;
        loop {
            let m = self.read().await?;
            if m.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = m.get("error") {
                    return Err(format!("{method}: {}", e.get("message").and_then(Value::as_str).unwrap_or("failed")));
                }
                return Ok(m.get("result").cloned().unwrap_or(Value::Null));
            }
            self.events.push(m);
        }
    }

    /// Waits until the browser reports the named event, or the time runs out.
    async fn wait_for(&mut self, method: &str, limit: Duration) -> bool {
        if let Some(i) = self.events.iter().position(|e| e.get("method").and_then(Value::as_str) == Some(method)) {
            self.events.remove(i);
            return true;
        }
        let found = tokio::time::timeout(limit, async {
            loop {
                match self.read().await {
                    Ok(m) if m.get("method").and_then(Value::as_str) == Some(method) => return true,
                    Ok(m) => self.events.push(m),
                    Err(_) => return false,
                }
            }
        })
        .await;
        found.unwrap_or(false)
    }

    /// Keeps reading for a moment, so late scripts and their errors are seen.
    async fn settle(&mut self, time: Duration) {
        let _ = tokio::time::timeout(time, async {
            while let Ok(m) = self.read().await {
                self.events.push(m);
            }
        })
        .await;
    }

    /// Script errors reported since the last call.
    fn take_errors(&mut self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.events.drain(..) {
            let p = &e["params"];
            let text = match e.get("method").and_then(Value::as_str) {
                Some("Runtime.exceptionThrown") => {
                    let d = &p["exceptionDetails"];
                    d["exception"]["description"].as_str().or(d["text"].as_str()).map(|s| s.lines().next().unwrap_or("").to_string())
                }
                Some("Log.entryAdded") if p["entry"]["level"] == "error" => p["entry"]["text"].as_str().map(|s| match p["entry"]["url"].as_str() {
                    Some(u) if !u.is_empty() => format!("{s} ({u})"),
                    _ => s.to_string(),
                }),
                _ => None,
            };
            if let Some(t) = text.map(|t| crate::tools::clip(&t, 200)).filter(|t| !t.is_empty()) {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }
}

/// What is measured inside the page. It returns plain data; the wording is done in Rust.
const MEASURE: &str = r##"(() => {
  const W = window.innerWidth;
  const phone = W < 600;
  const cv = document.createElement('canvas'); cv.width = cv.height = 1;
  const cx = cv.getContext('2d', { willReadFrequently: true });
  const rgba = (c) => { cx.clearRect(0, 0, 1, 1); cx.fillStyle = '#000'; cx.fillStyle = c; cx.fillRect(0, 0, 1, 1); const d = cx.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const lum = (c) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]); };
  const hex = (c) => '#' + [c[0], c[1], c[2]].map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');
  const name = (e) => { let s = e.tagName.toLowerCase(); if (e.id) s += '#' + e.id; const k = typeof e.className === 'string' ? e.className.trim().split(/\s+/).filter(Boolean).slice(0, 2) : []; if (k.length) s += '.' + k.join('.'); return s; };
  const words = (e) => (e.innerText || e.getAttribute('aria-label') || e.getAttribute('placeholder') || e.value || '').trim().replace(/\s+/g, ' ').slice(0, 40);
  const shown = (e) => { const r = e.getBoundingClientRect(); if (r.width < 1 || r.height < 1) return false; const s = getComputedStyle(e); return s.visibility !== 'hidden' && s.display !== 'none' && Number(s.opacity) > 0.05; };
  const clipped = (e) => { for (let p = e.parentElement; p && p !== document.documentElement; p = p.parentElement) { const s = getComputedStyle(p); if (/(auto|scroll|hidden|clip)/.test(s.overflowX) && p !== document.body) return true; } return false; };
  const out = { width: W, pageWidth: Math.max(document.documentElement.scrollWidth, document.body ? document.body.scrollWidth : 0), pageHeight: document.documentElement.scrollHeight, sticking: [], faint: [], small: [], taps: [], fields: [], broken: [], viewport: !!document.querySelector('meta[name="viewport"]'), empty: !document.body || document.body.innerText.trim().length < 2 };
  const all = Array.from(document.querySelectorAll('body *')).slice(0, 6000);

  if (out.pageWidth > W + 1) {
    let over = all.filter((e) => shown(e) && e.getBoundingClientRect().right > W + 1 && !clipped(e));
    let hidden = false;
    if (!over.length) { hidden = true; over = all.filter((e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.right > W + 1 && !clipped(e); }); }
    const set = new Set(over);
    for (const e of over) { if (Array.from(e.children).some((c) => set.has(c))) continue; out.sticking.push({ el: name(e) + (hidden ? ' (not visible, but it still takes up room)' : ''), text: words(e), to: Math.round(e.getBoundingClientRect().right) }); if (out.sticking.length >= 5) break; }
  }

  const behind = (e) => { for (let p = e; p; p = p.parentElement) { const s = getComputedStyle(p); if (s.backgroundImage && s.backgroundImage !== 'none') return null; const c = rgba(s.backgroundColor); if (c[3] > 0.98) return c; if (c[3] > 0.02) return null; } return [255, 255, 255, 1]; };
  const seenFaint = new Set(), seenSmall = new Set();
  for (const e of all) {
    if (!Array.from(e.childNodes).some((n) => n.nodeType === 3 && n.textContent.trim().length > 1)) continue;
    if (!shown(e) || e.closest('[disabled],[aria-disabled="true"],[aria-hidden="true"]')) continue;
    const s = getComputedStyle(e);
    const size = parseFloat(s.fontSize);
    if (size < 11.95) { const k = Math.round(size * 10); if (!seenSmall.has(k) && out.small.length < 5) { seenSmall.add(k); out.small.push({ el: name(e), text: words(e), size: Math.round(size * 10) / 10 }); } }
    let faded = false; for (let p = e; p; p = p.parentElement) { if (Number(getComputedStyle(p).opacity) < 0.99) { faded = true; break; } }
    const fg = rgba(s.color); if (fg[3] < 0.98 || faded) continue;
    const bg = behind(e); if (!bg) continue;
    const a = lum(fg), b = lum(bg); const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    const large = size >= 24 || (size >= 18.66 && Number(s.fontWeight) >= 700);
    if (ratio < (large ? 3 : 4.5)) { const k = hex(fg) + hex(bg); if (!seenFaint.has(k)) { seenFaint.add(k); out.faint.push({ el: name(e), text: words(e), fg: hex(fg), bg: hex(bg), ratio: Math.round(ratio * 10) / 10, size: Math.round(size) }); } }
  }
  out.faintCount = out.faint.length; out.faint = out.faint.sort((x, y) => x.ratio - y.ratio).slice(0, 6);

  if (phone) {
    for (const e of document.querySelectorAll('a[href], button, input:not([type=hidden]), select, textarea, summary, [role=button], [role=tab], [role=link]')) {
      if (!shown(e) || e.disabled) continue;
      const r = e.getBoundingClientRect(); const s = getComputedStyle(e);
      if (e.tagName === 'A' && s.display.startsWith('inline') && e.parentElement && e.parentElement.innerText.trim().length > e.innerText.trim().length + 12) continue;
      let w = r.width, h = r.height;
      if ((e.type === 'checkbox' || e.type === 'radio') && e.closest('label')) { const l = e.closest('label').getBoundingClientRect(); w = l.width; h = l.height; }
      if (Math.min(w, h) < 35.5) { out.tapCount = (out.tapCount || 0) + 1; if (out.taps.length < 5) out.taps.push({ el: name(e), text: words(e), w: Math.round(w), h: Math.round(h) }); }
      if (/^(INPUT|TEXTAREA|SELECT)$/.test(e.tagName) && !/^(checkbox|radio|range|button|submit|file|color)$/.test(e.type || '') && parseFloat(s.fontSize) < 15.95) { if (out.fields.length < 5) out.fields.push({ el: name(e), text: words(e), size: Math.round(parseFloat(s.fontSize) * 10) / 10 }); }
    }
  }
  for (const i of document.images) { if (i.complete && i.naturalWidth === 0 && i.getAttribute('src')) { if (out.broken.length < 5) out.broken.push(i.getAttribute('src').slice(0, 80)); } }
  return out;
})()"##;

pub struct View {
    pub label: &'static str,
    pub width: u32,
    pub picture: Option<PathBuf>,
    pub must: Vec<String>,
    pub should: Vec<String>,
}

pub struct Rendered {
    pub address: String,
    pub views: Vec<View>,
}

fn quoted(v: &Value) -> String {
    let (el, text) = (v["el"].as_str().unwrap_or(""), v["text"].as_str().unwrap_or(""));
    if text.is_empty() { el.to_string() } else { format!("{el} \"{text}\"") }
}

fn judge(label: &'static str, width: u32, m: &Value, errors: Vec<String>, picture: Option<PathBuf>) -> View {
    let (mut must, mut should) = (Vec::new(), Vec::new());
    let list = |key: &str, each: &dyn Fn(&Value) -> String| m[key].as_array().map(|a| a.iter().map(each).collect::<Vec<_>>().join("; ")).unwrap_or_default();
    if m["empty"] == true {
        must.push("The page shows nothing: the body is empty. Check that it loaded and that its scripts ran.".to_string());
    }
    for e in errors {
        must.push(format!("Script error: {e}"));
    }
    let page = m["pageWidth"].as_u64().unwrap_or(0);
    if page > width as u64 + 1 {
        let what = list("sticking", &|v| format!("{} reaches {}", quoted(v), v["to"]));
        must.push(format!("The page scrolls sideways: it is {page} wide on a {width} screen. Sticking out: {}. Let it wrap, shrink or scroll inside its own box.", if what.is_empty() { "(could not tell which element)".to_string() } else { what }));
    }
    if width < 600 && m["viewport"] == false {
        must.push("There is no viewport setting, so phones show the desktop page shrunk. Add <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">.".to_string());
    }
    let broken = list("broken", &|v| v.as_str().unwrap_or("").to_string());
    if !broken.is_empty() {
        must.push(format!("Images that did not load: {broken}."));
    }
    let faint = list("faint", &|v| format!("{} {} on {} is {} to 1", quoted(v), v["fg"].as_str().unwrap_or(""), v["bg"].as_str().unwrap_or(""), v["ratio"]));
    if !faint.is_empty() {
        let worst = m["faint"][0]["ratio"].as_f64().unwrap_or(9.0);
        let line = format!("Text too faint to read comfortably ({} colour pairs; 4.5 to 1 is needed, 3 to 1 for large text): {faint}.", m["faintCount"]);
        if worst < 3.0 { must.push(line) } else { should.push(line) }
    }
    let taps = list("taps", &|v| format!("{} is {}x{}", quoted(v), v["w"], v["h"]));
    if !taps.is_empty() {
        should.push(format!("Tap targets smaller than 36px (aim for 44), {} in all: {taps}.", m["tapCount"]));
    }
    let fields = list("fields", &|v| format!("{} at {}px", quoted(v), v["size"]));
    if !fields.is_empty() {
        should.push(format!("Fields with text under 16px, which makes iPhones zoom the page when tapped: {fields}."));
    }
    let small = list("small", &|v| format!("{} at {}px", quoted(v), v["size"]));
    if !small.is_empty() {
        should.push(format!("Text under 12px: {small}."));
    }
    View { label, width, picture, must, should }
}

async fn run(browser: &Path, address: &str, keep: &Path) -> Result<Rendered, String> {
    let profile = keep.join("profile");
    let _ = std::fs::create_dir_all(&profile);
    let mut cmd = tokio::process::Command::new(browser);
    cmd.args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-gpu", "--hide-scrollbars", "--mute-audio", "--disable-background-networking"]);
    cmd.arg(format!("--user-data-dir={}", profile.display()));
    if sandbox_off() {
        cmd.arg("--no-sandbox");
    }
    cmd.arg("about:blank").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    {
        use crate::proc::Quiet;
        cmd.quiet();
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start the browser: {e}"))?;
    let stderr = child.stderr.take().ok_or("could not read from the browser")?;
    let mut lines = BufReader::new(stderr).lines();
    let ws_url = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(i) = line.find("ws://") {
                return Some(line[i..].trim().to_string());
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .ok_or("the browser did not start in time")?;
    // The browser keeps writing to that pipe; keep reading so it never blocks.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

    let (ws, _) = tokio_tungstenite::connect_async(&ws_url).await.map_err(|_| "could not talk to the browser".to_string())?;
    let mut cdp = Cdp { ws, next: 0, session: None, events: Vec::new() };
    let target = cdp.call("Target.createTarget", json!({ "url": "about:blank" })).await?;
    let attached = cdp.call("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true })).await?;
    cdp.session = attached["sessionId"].as_str().map(str::to_string);
    for domain in ["Page.enable", "Runtime.enable", "Log.enable"] {
        cdp.call(domain, json!({})).await?;
    }
    let mut views = Vec::new();
    for (label, width, height, mobile) in [("PHONE", 390u32, 844u32, true), ("DESKTOP", 1280, 800, false)] {
        cdp.call("Emulation.setDeviceMetricsOverride", json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": mobile })).await?;
        cdp.call("Emulation.setTouchEmulationEnabled", json!({ "enabled": mobile })).await?;
        cdp.events.clear();
        let nav = cdp.call("Page.navigate", json!({ "url": address })).await?;
        if let Some(err) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
            return Err(format!("the page did not open ({err}). Is the project running at that address?"));
        }
        cdp.wait_for("Page.loadEventFired", Duration::from_secs(25)).await;
        cdp.settle(Duration::from_millis(1200)).await;
        let errors = cdp.take_errors();
        let measured = cdp.call("Runtime.evaluate", json!({ "expression": MEASURE.replace("window.innerWidth", &width.to_string()), "returnByValue": true })).await?;
        let m = measured["result"]["value"].clone();
        let tall = m["pageHeight"].as_u64().unwrap_or(height as u64).clamp(height as u64, 4000);
        let shot = cdp.call("Page.captureScreenshot", json!({ "format": "png", "captureBeyondViewport": true, "clip": { "x": 0, "y": 0, "width": width, "height": tall, "scale": 1 } })).await;
        let picture = shot.ok().and_then(|s| s["data"].as_str().map(str::to_string)).and_then(|data| {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
            let path = keep.join(format!("{}.png", label.to_ascii_lowercase()));
            std::fs::write(&path, bytes).ok()?;
            Some(path)
        });
        views.push(judge(label, width, &m, errors, picture));
    }
    let _ = cdp.call("Browser.close", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    let _ = child.start_kill();
    let _ = std::fs::remove_dir_all(&profile);
    Ok(Rendered { address: address.to_string(), views })
}

/// Opens the address at phone and desktop width and reports what it finds. `keep` is the folder for the pictures.
pub async fn check(address: &str, keep: &Path) -> Result<Rendered, String> {
    let browser = find_browser().ok_or("No Chrome, Edge or Chromium was found on this computer, so the page could not be opened. Install one, or set LSCODE_BROWSER to its path. Until then, check the page by hand at 390 and 1280 wide.")?;
    std::fs::create_dir_all(keep).map_err(|e| format!("could not make a folder for the pictures: {e}"))?;
    tokio::time::timeout(Duration::from_secs(90), run(&browser, address, keep)).await.map_err(|_| "the browser took too long".to_string())?
}

/// A folder of its own for one check's pictures.
pub fn picture_dir() -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    std::env::temp_dir().join("lscode-design").join(format!("{stamp}"))
}

pub fn has_must(r: &Rendered) -> bool {
    r.views.iter().any(|v| !v.must.is_empty())
}

pub fn render(r: &Rendered, can_see: bool) -> String {
    let mut s = format!("Looked at {} in a real browser.\n", r.address);
    for v in &r.views {
        s.push_str(&format!("\n{} ({} wide)", v.label, v.width));
        if let Some(p) = &v.picture {
            s.push_str(&format!("  picture: {}", p.display()));
        }
        s.push('\n');
        if v.must.is_empty() && v.should.is_empty() {
            s.push_str("  Nothing found by measuring.\n");
        }
        for m in &v.must {
            s.push_str(&format!("  MUST FIX    {m}\n"));
        }
        for m in &v.should {
            s.push_str(&format!("  SHOULD FIX  {m}\n"));
        }
    }
    let any = r.views.iter().any(|v| !v.must.is_empty() || !v.should.is_empty());
    if any {
        s.push_str("\nFix these by changing the lines that cause them, not by rewriting the page, then run this check again to see that they are gone and nothing else broke.\n");
    }
    s.push_str(if can_see {
        "Now open both pictures with view_image and look: is one thing clearly the most important, is the spacing even, do edges line up, does anything look cramped, cut off or unfinished?"
    } else {
        "Measuring cannot judge how it looks. The pictures are saved at the paths above for the user to open."
    });
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_made_safely() {
        let cwd = std::env::temp_dir().join(format!("lscode-render-test-{}", std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(cwd.join("my page.html"), "<p>x</p>").unwrap();
        assert_eq!(address(&cwd, " http://localhost:3000/a ").unwrap(), "http://localhost:3000/a");
        let file = address(&cwd, "my page.html").unwrap();
        assert!(file.starts_with("file:///") && file.ends_with("/my%20page.html") && !file.contains('\\') && !file.contains("?/"), "{file}");
        assert!(address(&cwd, "javascript:alert(1)").is_err() && address(&cwd, "ftp://x/y").is_err() && address(&cwd, "missing.html").is_err());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn measurements_become_plain_findings() {
        let m = json!({
            "pageWidth": 442, "empty": false, "viewport": true,
            "sticking": [{ "el": "span.tip", "text": "Late 41 min", "to": 442 }],
            "faint": [{ "el": "p.note", "text": "Updated", "fg": "#b0b0b0", "bg": "#ffffff", "ratio": 2.2, "size": 14 }], "faintCount": 1,
            "taps": [{ "el": "button.x", "text": "", "w": 24, "h": 24 }], "tapCount": 3,
            "fields": [{ "el": "input#email", "text": "Email", "size": 14 }],
            "small": [], "broken": ["hero.png"]
        });
        let v = judge("PHONE", 390, &m, vec!["ReferenceError: $ is not defined".into()], None);
        let must = v.must.join("\n");
        assert!(must.contains("Script error: ReferenceError") && must.contains("442 wide on a 390 screen") && must.contains("span.tip \"Late 41 min\" reaches 442") && must.contains("hero.png") && must.contains("2.2 to 1"), "{must}");
        let should = v.should.join("\n");
        assert!(should.contains("3 in all") && should.contains("button.x is 24x24") && should.contains("input#email \"Email\" at 14px"), "{should}");
        let clean = judge("DESKTOP", 1280, &json!({ "pageWidth": 1280, "empty": false, "viewport": true }), vec![], None);
        assert!(clean.must.is_empty() && clean.should.is_empty());
        let text = render(&Rendered { address: "http://x".into(), views: vec![v, clean] }, true);
        assert!(text.contains("PHONE (390 wide)") && text.contains("Nothing found by measuring.") && text.contains("view_image") && text.contains("not by rewriting the page"));
    }

    /// Needs a browser on the computer, so it is skipped where there is none and on build machines.
    #[tokio::test]
    async fn a_real_page_is_opened_and_measured() {
        // Build machines differ in whether their browser may start without a display or a sandbox.
        if find_browser().is_none() || std::env::var("CI").is_ok() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("lscode-render-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bad.html"),
            r#"<!doctype html><html lang="en"><head><meta name="viewport" content="width=device-width, initial-scale=1"><title>t</title>
<style>body{margin:0;font:16px sans-serif;background:#fff}.wide{width:700px;background:#eee}.pale{color:#c8c8c8}.x{width:20px;height:20px;padding:0;border:0}input{font-size:13px}</style></head>
<body><h1>Orders</h1><div class="wide">A box that is too wide</div><p class="pale">Updated a moment ago</p><button class="x" aria-label="Close">x</button><input placeholder="Search"><script>missingFunction()</script></body></html>"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("good.html"),
            r#"<!doctype html><html lang="en"><head><meta name="viewport" content="width=device-width, initial-scale=1"><title>t</title>
<style>body{margin:16px;font:16px sans-serif;background:#fff;color:#16181d}button{min-height:44px;padding:0 16px;font-size:16px}input{font-size:16px;height:44px}</style></head>
<body><h1>Orders</h1><p>Three orders are waiting.</p><label>Search <input></label> <button>Send reminders</button></body></html>"#,
        )
        .unwrap();
        let bad = check(&address(&dir, "bad.html").unwrap(), &dir.join("bad")).await.unwrap();
        let phone = &bad.views[0];
        let (must, should) = (phone.must.join("\n"), phone.should.join("\n"));
        assert!(must.contains("missingFunction") && must.contains("scrolls sideways") && must.contains("div.wide") && must.contains("too faint"), "{must}");
        assert!(should.contains("smaller than 36px") && should.contains("under 16px"), "{should}");
        assert!(phone.picture.as_ref().is_some_and(|p| std::fs::metadata(p).map(|m| m.len() > 1000).unwrap_or(false)));
        // On a desktop the wide box fits, and tap sizes are not judged.
        assert!(!bad.views[1].must.join("\n").contains("scrolls sideways") && bad.views[1].should.iter().all(|s| !s.contains("Tap targets")));
        let good = check(&address(&dir, "good.html").unwrap(), &dir.join("good")).await.unwrap();
        assert!(good.views.iter().all(|v| v.must.is_empty() && v.should.is_empty()), "{}", render(&good, true));
        assert!(!has_must(&good) && has_must(&bad));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
