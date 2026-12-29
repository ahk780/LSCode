//! Native truly transparent, frameless, always-on-top, freely draggable overlay window hosting
//! the floating 3D LS-Line Robot across Windows (WebView2), macOS (WKWebView), and Linux (WebKitGTK).
//!
//! - On Windows: strips Windows 11 DWM card/rounded-corner/border/shadow (`with_undecorated_shadow(false)`,
//!   pure `WS_POPUP`, `DWMWA_WINDOW_CORNER_PREFERENCE = DONOTROUND`, `DWMWA_BORDER_COLOR = NONE`,
//!   empty-region `DwmEnableBlurBehindWindow`) and uses direct Win32 `ShowWindow(SW_SHOWNOACTIVATE)`
//!   and `ShowWindow(SW_HIDE)`.
//! - On macOS & Linux (X11 + Wayland): uses transparent borderless always-on-top `tao` + `wry`
//!   (`build_gtk` on Linux, `with_has_shadow(false)` on macOS) with native `window.drag_window()`
//!   and cross-platform `window.__lsVoiceRecv(...)` messaging.

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use serde_json::{Value, json};
    use tao::dpi::LogicalSize;
    use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
    use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
    use tao::window::{Window, WindowBuilder, WindowId};
    use wry::http::Request;
    use wry::{WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

    use super::super::{Ui, asset, is_own_page};

/// Snug pure-icon footprint (default, captions off) — keeps surrounding desktop clickable.
const COMPACT_W: i32 = 192;
const COMPACT_H: i32 = 148;
/// Expanded footprint only when user explicitly enables live captions in Settings -> Voice & Jarvis.
const CAPTION_W: i32 = 340;
const CAPTION_H: i32 = 210;

struct DragAnchor {
    win_x: i32,
    win_y: i32,
    cur_x: i32,
    cur_y: i32,
}

pub struct VoiceOverlay {
    window: Window,
    webview: WebView,
    visible: bool,
    ready: bool,
    captions: bool,
    pending: Vec<String>,
    drag: Option<DragAnchor>,
}

impl VoiceOverlay {
    pub fn create(
        event_loop: &EventLoopWindowTarget<Ui>,
        context: &mut WebContext,
        proxy: EventLoopProxy<Ui>,
    ) -> Option<Self> {
        let cfg = crate::voice::VoiceConfig::load();
        let captions = cfg.show_captions;
        let (init_w, init_h) = if captions { (CAPTION_W, CAPTION_H) } else { (COMPACT_W, COMPACT_H) };

        let window = WindowBuilder::new()
            .with_title("")
            .with_inner_size(LogicalSize::new(init_w as f64, init_h as f64))
            .with_transparent(true)
            .with_decorations(false)
            .with_undecorated_shadow(false)
            .with_focused(false)
            .with_focusable(false)
            .with_drag_and_drop(false)
            .with_resizable(false)
            .with_always_on_top(true)
            .with_skip_taskbar(true)
            .with_visible(false)
            .build(event_loop)
            .ok()?;

        let hwnd = window.hwnd() as *mut c_void;
        set_overlay_cloak(hwnd, true);
        install_frameless_subclass(hwnd);
        configure_overlay_hwnd(hwnd, captions, cfg.overlay_x, cfg.overlay_y);

        let ipc_proxy = proxy.clone();
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_transparent(true)
            .with_background_color((0, 0, 0, 0))
            .with_asynchronous_custom_protocol("lscode".into(), move |_id, request: Request<Vec<u8>>, responder| {
                responder.respond(asset(request.uri().path()));
            })
            .with_browser_accelerator_keys(false)
            // It is made while the user may be typing in the main window: a page takes the keyboard when
            // it is made, unless it is told not to.
            .with_focused(false)
            .with_url("lscode://localhost/voice-overlay.html")
            .with_navigation_handler(|url: String| is_own_page(&url))
            .with_ipc_handler(move |req: Request<String>| {
                if !is_own_page(&req.uri().to_string()) {
                    return;
                }
                if let Ok(msg) = serde_json::from_str::<Value>(req.body()) {
                    match msg["t"].as_str() {
                        Some("voice_overlay_ready") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceOverlayReady);
                        }
                        Some("voice_overlay_hidden") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceHide);
                        }
                        Some("voice_focus_main") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceFocusMain);
                        }
                        Some("voice_drag_start") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceDragStart);
                        }
                        Some("voice_drag_move") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceDragMove);
                        }
                        Some("voice_drag_end") => {
                            let _ = ipc_proxy.send_event(Ui::VoiceDragEnd);
                        }
                        _ => {}
                    }
                }
            });
        let webview = builder.build(&window).ok()?;

        grant_own_microphone_permission(&webview);
        // Re-assert zero-border/zero-shadow styles & pure alpha after WebView2 attaches its child HWND,
        // and explicitly keep both the native HWND and WebView2 controller hidden & cloaked until show().
        strip_chrome_and_enable_alpha(hwnd);
        let _ = webview.set_visible(false);
        hide_window_now(hwnd);
        set_overlay_cloak(hwnd, true);

        Some(Self {
            window,
            webview,
            visible: false,
            ready: false,
            captions,
            pending: Vec::new(),
            drag: None,
        })
    }

    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    pub fn mark_ready(&mut self) {
        self.ready = true;
        let queued = std::mem::take(&mut self.pending);
        for msg in queued {
            self.send_raw(&msg);
        }
    }

    #[allow(dead_code)]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn set_captions(&mut self, enabled: bool) {
        if self.captions == enabled {
            return;
        }
        let hwnd = self.window.hwnd() as *mut c_void;
        let old_rect = get_window_rect(hwnd);
        let old_center_x = (old_rect.l + old_rect.r) / 2;
        self.captions = enabled;
        let (nw, nh) = scaled_size(hwnd, enabled);
        let new_x = clamp_x(old_center_x - nw / 2, nw);
        let new_y = clamp_y(old_rect.t, nh);
        unsafe {
            if self.visible {
                SetWindowPos(hwnd, HWND_TOPMOST, new_x, new_y, nw, nh, SWP_NOACTIVATE | SWP_FRAMECHANGED);
            } else {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    new_x,
                    new_y,
                    nw,
                    nh,
                    SWP_HIDEWINDOW | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        let cfg = crate::voice::VoiceConfig::load();
        if cfg.overlay_x.is_some() || cfg.overlay_y.is_some() {
            let _ = crate::voice::VoiceConfig::apply_patch(&json!({
                "overlay_x": new_x,
                "overlay_y": new_y,
            }));
        }
    }

    pub fn show(&mut self) {
        let cfg = crate::voice::VoiceConfig::load();
        self.captions = cfg.show_captions;
        let hwnd = self.window.hwnd() as *mut c_void;
        strip_chrome_and_enable_alpha(hwnd);
        position_overlay(hwnd, self.captions, cfg.overlay_x, cfg.overlay_y, true);
        let _ = self.webview.set_visible(true);
        self.visible = true;
        set_overlay_cloak(hwnd, false);
        show_no_activate(hwnd);
    }

    pub fn hide(&mut self) {
        self.drag = None;
        self.visible = false;
        let _ = self.webview.set_visible(false);
        let hwnd = self.window.hwnd() as *mut c_void;
        // Always cloak + invoke Win32 SW_HIDE + SWP_HIDEWINDOW directly — never rely on tao's cached
        // WindowFlags::VISIBLE diff (which skips hiding when shown via SW_SHOWNOACTIVATE!).
        set_overlay_cloak(hwnd, true);
        hide_window_now(hwnd);
    }

    pub fn begin_drag(&mut self) {
        let hwnd = self.window.hwnd() as *mut c_void;
        let rect = get_window_rect(hwnd);
        let pt = get_cursor_pos();
        self.drag = Some(DragAnchor {
            win_x: rect.l,
            win_y: rect.t,
            cur_x: pt.x,
            cur_y: pt.y,
        });
    }

    pub fn move_drag(&mut self) {
        let Some(anchor) = &self.drag else { return };
        let hwnd = self.window.hwnd() as *mut c_void;
        let pt = get_cursor_pos();
        let (w, h) = scaled_size(hwnd, self.captions);
        let nx = clamp_x(anchor.win_x + (pt.x - anchor.cur_x), w);
        let ny = clamp_y(anchor.win_y + (pt.y - anchor.cur_y), h);
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    pub fn end_drag(&mut self) {
        if self.drag.take().is_none() {
            return;
        }
        let hwnd = self.window.hwnd() as *mut c_void;
        let rect = get_window_rect(hwnd);
        let _ = crate::voice::VoiceConfig::apply_patch(&json!({
            "overlay_x": rect.l,
            "overlay_y": rect.t,
        }));
    }

    /// Forgets where the user put the robot, so it is next shown in its usual place.
    pub fn forget_position() {
        let _ = crate::voice::VoiceConfig::apply_patch(&json!({
            "overlay_x": Value::Null,
            "overlay_y": Value::Null,
        }));
    }

    pub fn reset_position(&mut self) {
        Self::forget_position();
        let hwnd = self.window.hwnd() as *mut c_void;
        position_overlay(hwnd, self.captions, None, None, self.visible);
    }

    pub fn post(&mut self, json_text: String) {
        if self.ready {
            self.send_raw(&json_text);
        } else if self.pending.len() < 16 {
            self.pending.push(json_text);
        }
    }

    fn send_raw(&self, json_text: &str) {
        let h = windows_core::HSTRING::from(json_text);
        let _ = unsafe { self.webview.webview().PostWebMessageAsJson(&h) };
    }
}

/// Automatically grants WebView2 microphone permission strictly for LS Code's own built-in
/// `lscode://localhost/voice-overlay.html` page so "Hey LS" starts immediately with zero blocked prompts.
fn grant_own_microphone_permission(webview: &WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_STATE_ALLOW,
    };
    use windows_core::PWSTR;

    let handler = webview2_com::PermissionRequestedEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION;
        unsafe { args.PermissionKind(&mut kind)? };
        let mut uri_ptr = PWSTR::null();
        let uri = unsafe {
            if args.Uri(&mut uri_ptr).is_ok() && !uri_ptr.is_null() {
                let s = uri_ptr.to_string().unwrap_or_default();
                CoTaskMemFree(uri_ptr.0.cast());
                s
            } else {
                String::new()
            }
        };
        if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE && is_own_page(&uri) {
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    let _ = unsafe { webview.webview().add_PermissionRequested(&handler, &mut token) };
}

// ---------- Win32 Zero-Box Transparency, Multi-Monitor Positioning & Drag Helpers ----------

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Rect {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct DwmBlurBehind {
    dw_flags: u32,
    f_enable: i32,
    h_rgn_blur: *mut c_void,
    f_transition_on_maximized: i32,
}

#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(
        hwnd: *mut c_void,
        proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize,
        uid: usize,
        ref_data: usize,
    ) -> i32;
    fn DefSubclassProc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETTEXT: u32 = 0x000C;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NCPAINT: u32 = 0x0085;
const WM_NCACTIVATE: u32 = 0x0086;

/// Subclasses the overlay HWND so DefWindowProcW can NEVER paint the classic Windows
/// light-blue Aero caption/title bar ("LS Voice") on WM_NCACTIVATE, WM_NCPAINT, or WM_SETTEXT!
unsafe extern "system" fn overlay_frameless_subclass(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _uid: usize,
    _ref_data: usize,
) -> isize {
    match msg {
        WM_NCCALCSIZE => 0,
        WM_NCPAINT => 0,
        WM_NCACTIVATE => 1,
        WM_ERASEBKGND => 1,
        WM_SETTEXT => 1,
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

fn install_frameless_subclass(hwnd: *mut c_void) {
    const SUBCLASS_ID: usize = 0x4C53_564F; // "LSVO"
    unsafe {
        let _ = SetWindowSubclass(hwnd, overlay_frameless_subclass, SUBCLASS_ID, 0);
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(pv: *const c_void);
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: *mut c_void, attr: u32, pv: *const c_void, cb: u32) -> i32;
    fn DwmEnableBlurBehindWindow(hwnd: *mut c_void, bb: *const DwmBlurBehind) -> i32;
    fn DwmExtendFrameIntoClientArea(hwnd: *mut c_void, margins: *const Margins) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetWindowLongPtrW(hwnd: *mut c_void, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, new_long: isize) -> isize;
    fn SetWindowPos(hwnd: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn MonitorFromPoint(pt: Point, flags: u32) -> *mut c_void;
    fn GetMonitorInfoW(mon: *mut c_void, info: *mut MonitorInfo) -> i32;
    fn GetDpiForWindow(hwnd: *mut c_void) -> u32;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
}

const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;

const WS_POPUP: isize = 0x8000_0000u32 as isize;
const WS_VISIBLE: isize = 0x1000_0000;
const WS_CLIPSIBLINGS: isize = 0x0400_0000;
const WS_CLIPCHILDREN: isize = 0x0200_0000;

const WS_EX_DLGMODALFRAME: isize = 0x0000_0001;
const WS_EX_TOPMOST: isize = 0x0000_0008;
const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
const WS_EX_WINDOWEDGE: isize = 0x0000_0100;
const WS_EX_CLIENTEDGE: isize = 0x0000_0200;
const WS_EX_STATICEDGE: isize = 0x0002_0000;
const WS_EX_APPWINDOW: isize = 0x0004_0000;
const WS_EX_NOACTIVATE: isize = 0x0800_0000;

const HWND_TOPMOST: *mut c_void = (-1isize) as *mut c_void;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;
const SWP_HIDEWINDOW: u32 = 0x0080;
const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

// Windows 11 DWM attributes to eliminate every trace of card corners, border ring, and drop shadow.
const DWMWA_CLOAK: u32 = 13;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMSBT_NONE: u32 = 1;
const DWM_BB_ENABLE: u32 = 0x0000_0001;
const DWM_BB_BLURREGION: u32 = 0x0000_0002;

fn set_overlay_cloak(hwnd: *mut c_void, cloak: bool) {
    let val: u32 = u32::from(cloak);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&val as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn strip_chrome_and_enable_alpha(hwnd: *mut c_void) {
    unsafe {
        // 1. Replace tao's WS_CAPTION | WS_SYSMENU | WS_THICKFRAME with a pure borderless WS_POPUP.
        let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let visible_bit = cur_style & WS_VISIBLE;
        let pure_style = WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | visible_bit;
        SetWindowLongPtrW(hwnd, GWL_STYLE, pure_style);

        // 2. Strip window/client edges and appwindow chrome; enforce toolwindow + no-activate + topmost.
        let cur_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let strip_ex = WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME | WS_EX_STATICEDGE | WS_EX_APPWINDOW;
        let pure_ex = (cur_ex & !strip_ex) | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, pure_ex);

        // 3. Disable Windows 11 rounded corners, 1px DWM border ring, and system Mica/Acrylic backdrop.
        let no_round = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&no_round as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let no_border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&no_border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let no_backdrop = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&no_backdrop as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        // 4. Clear any residual glass frame margins (so DWM never paints a dark/shadow card),
        //    and bind an empty blur-behind region for pure per-pixel alpha compositing of WebView2!
        let zero_margins = Margins { left: 0, right: 0, top: 0, bottom: 0 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &zero_margins);
        let region = CreateRectRgn(0, 0, -1, -1);
        let bb = DwmBlurBehind {
            dw_flags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            f_enable: 1,
            h_rgn_blur: region,
            f_transition_on_maximized: 0,
        };
        let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
        if !region.is_null() {
            let _ = DeleteObject(region);
        }

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn get_window_rect(hwnd: *mut c_void) -> Rect {
    let mut r = Rect::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

fn get_cursor_pos() -> Point {
    let mut pt = Point::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    pt
}

fn scaled_size(hwnd: *mut c_void, captions: bool) -> (i32, i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd).max(96) } as i64;
    let (lw, lh) = if captions { (CAPTION_W, CAPTION_H) } else { (COMPACT_W, COMPACT_H) };
    ((lw as i64 * dpi / 96) as i32, (lh as i64 * dpi / 96) as i32)
}

fn virtual_bounds() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);
        (vx, vy, vx + vw, vy + vh)
    }
}

fn clamp_x(x: i32, w: i32) -> i32 {
    let (vl, _, vr, _) = virtual_bounds();
    let max_x = (vr - w).max(vl);
    x.clamp(vl, max_x)
}

fn clamp_y(y: i32, h: i32) -> i32 {
    let (_, vt, _, vb) = virtual_bounds();
    let max_y = (vb - h).max(vt);
    y.clamp(vt, max_y)
}

fn configure_overlay_hwnd(hwnd: *mut c_void, captions: bool, saved_x: Option<i32>, saved_y: Option<i32>) {
    strip_chrome_and_enable_alpha(hwnd);
    position_overlay(hwnd, captions, saved_x, saved_y, false);
}

fn position_overlay(hwnd: *mut c_void, captions: bool, saved_x: Option<i32>, saved_y: Option<i32>, visible: bool) {
    let (w, h) = scaled_size(hwnd, captions);
    let (x, y) = if let (Some(sx), Some(sy)) = (saved_x, saved_y) {
        (clamp_x(sx, w), clamp_y(sy, h))
    } else {
        unsafe {
            let mon = MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MonitorInfo {
                size: std::mem::size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            if !mon.is_null() && GetMonitorInfoW(mon, &mut info) != 0 {
                let cx = info.work.l + ((info.work.r - info.work.l) - w) / 2;
                (cx, info.work.t + 6)
            } else {
                (600, 8)
            }
        }
    };
    unsafe {
        if visible {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_FRAMECHANGED);
        } else {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_HIDEWINDOW | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

fn show_no_activate(hwnd: *mut c_void) {
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn hide_window_now(hwnd: *mut c_void) {
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use super::*;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn SetFocus(hwnd: *mut c_void) -> *mut c_void;
        fn GetFocus() -> *mut c_void;
    }

    #[test]
    #[ignore = "makes real windows (none of them is shown)"]
    fn making_the_overlay_leaves_the_keyboard_where_it_was() {
        use std::time::{Duration, Instant};
        use tao::event_loop::{ControlFlow, EventLoopBuilder};
        use tao::platform::run_return::EventLoopExtRunReturn;
        use tao::platform::windows::EventLoopBuilderExtWindows;

        let mut event_loop = EventLoopBuilder::<Ui>::with_user_event().with_any_thread(true).build();
        let typing = WindowBuilder::new().with_visible(false).build(&event_loop).unwrap();
        let here = typing.hwnd() as *mut c_void;
        unsafe { SetFocus(here) };
        assert_eq!(unsafe { GetFocus() }, here, "the window being typed in has the keyboard to begin with");

        let data_dir = std::env::temp_dir().join("lscode-voice-overlay-live-test");
        let _ = std::fs::create_dir_all(&data_dir);
        let mut ctx = WebContext::new(Some(data_dir));
        let proxy = event_loop.create_proxy();
        let _overlay = VoiceOverlay::create(&event_loop, &mut ctx, proxy).expect("create VoiceOverlay");
        // A page asks for the keyboard from a program of its own, so it would get it a moment later.
        let until = Instant::now() + Duration::from_millis(1500);
        event_loop.run_return(|_, _, flow| *flow = if Instant::now() < until { ControlFlow::WaitUntil(until) } else { ControlFlow::Exit });
        assert_eq!(unsafe { GetFocus() }, here, "the voice window took the keyboard");
    }

    #[test]
    #[ignore = "opens real Windows WebView2 overlay for visual & hide verification"]
    fn live_win11_overlay_zero_box_and_hide_check() {
        use std::time::{Duration, Instant};
        use tao::event::Event as WinEvent;
        use tao::event_loop::{ControlFlow, EventLoopBuilder};
        use tao::platform::run_return::EventLoopExtRunReturn;
        use tao::platform::windows::EventLoopBuilderExtWindows;

        let mut event_loop = EventLoopBuilder::<Ui>::with_user_event().with_any_thread(true).build();
        let proxy = event_loop.create_proxy();
        let data_dir = std::env::temp_dir().join("lscode-voice-overlay-live-test");
        let _ = std::fs::create_dir_all(&data_dir);
        let mut ctx = WebContext::new(Some(data_dir));
        let mut ov = VoiceOverlay::create(&event_loop, &mut ctx, proxy).expect("create VoiceOverlay");
        let hwnd = ov.window.hwnd() as *mut c_void;

        // Must start completely hidden — even across hidden repositioning and WebView2 init!
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "overlay must start hidden");
        position_overlay(hwnd, false, None, None, false);
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "hidden reposition must never show overlay");

        let out_dir = std::env::var("LSCODE_OVERLAY_TEST_OUT").unwrap_or_else(|_| std::env::temp_dir().display().to_string());
        let capture = |name: &str, r: Rect| {
            let pad = 40;
            let x = (r.l - pad).max(0);
            let y = (r.t - pad).max(0);
            let w = (r.r - r.l) + pad * 2;
            let h = (r.b - r.t) + pad * 2;
            let path = PathBuf::from(&out_dir).join(name);
            let ps = format!(
                "Add-Type -AssemblyName System.Drawing; $b = New-Object System.Drawing.Bitmap({w},{h}); $g = [System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen({x},{y},0,0,$b.Size); $b.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $b.Dispose()",
                path.display().to_string().replace('\'', "''")
            );
            let _ = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
                .status();
            println!("CAPTURED {} rect=({},{},{},{})", path.display(), r.l, r.t, r.r, r.b);
        };

        let start = Instant::now();
        let mut step = 0u8;
        let mut saved_rect = Rect::default();

        event_loop.run_return(|ev, _, flow| {
            *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50));
            if let WinEvent::UserEvent(Ui::VoiceOverlayReady) = ev {
                ov.mark_ready();
                if step == 0 {
                    assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "voice_overlay_ready must never make overlay visible");
                }
            }
            let ms = start.elapsed().as_millis();
            if step == 0 && ms >= 400 {
                assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "overlay must stay hidden before explicit show()");
                step = 1;
                ov.show();
                ov.post(json!({ "t": "voice_demo", "state": "speaking", "show_captions": false }).to_string());
                assert_eq!(unsafe { IsWindowVisible(hwnd) }, 1, "overlay must be visible after show()");
                saved_rect = get_window_rect(hwnd);
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
                let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
                println!("SHOWN ready={} style=0x{:x} ex=0x{:x} rect=({},{},{},{})", ov.ready, style, ex, saved_rect.l, saved_rect.t, saved_rect.r, saved_rect.b);
            } else if step == 1 && ms >= 1600 {
                step = 2;
                assert!(ov.ready, "overlay WebView2 must report ready cleanly");
                // Stress-test WM_NCACTIVATE, WM_NCPAINT, WM_SETTEXT & drag to prove Windows NEVER paints a title bar!
                unsafe {
                    let _ = SendMessageW(hwnd, WM_NCACTIVATE, 1, 0);
                    let _ = SendMessageW(hwnd, WM_NCPAINT, 1, 0);
                    let _ = SendMessageW(hwnd, WM_NCACTIVATE, 0, 0);
                    let _ = SendMessageW(hwnd, WM_NCPAINT, 1, 0);
                }
                capture("live-win11-overlay-shown.png", saved_rect);
                // Also capture hover state to verify tight mic & close icons!
                let _ = ov.webview.evaluate_script("document.getElementById('stage').classList.add('force-controls');");
            } else if step == 2 && ms >= 2000 {
                step = 3;
                capture("live-win11-overlay-hover.png", saved_rect);
                ov.hide();
                assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "overlay MUST be invisible immediately after hide()");
            } else if step == 3 && ms >= 2400 {
                step = 4;
                capture("live-win11-overlay-hidden.png", saved_rect);
                *flow = ControlFlow::Exit;
            }
        });
        assert_eq!(step, 4);
    }
}
}

#[cfg(not(windows))]
mod platform {
    use serde_json::{Value, json};
    use tao::dpi::{LogicalSize, PhysicalPosition};
    use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
    use tao::window::{Window, WindowBuilder, WindowId};
    use wry::http::Request;
    use wry::{PermissionKind, PermissionResponse, WebContext, WebView, WebViewBuilder};

    use super::super::{Ui, asset, is_own_page};

    const COMPACT_W: f64 = 192.0;
    const COMPACT_H: f64 = 148.0;
    const CAPTION_W: f64 = 340.0;
    const CAPTION_H: f64 = 210.0;

    pub struct VoiceOverlay {
        window: Window,
        webview: WebView,
        visible: bool,
        ready: bool,
        captions: bool,
        pending: Vec<String>,
    }

    impl VoiceOverlay {
        pub fn create(
            event_loop: &EventLoopWindowTarget<Ui>,
            context: &mut WebContext,
            proxy: EventLoopProxy<Ui>,
        ) -> Option<Self> {
            let cfg = crate::voice::VoiceConfig::load();
            let captions = cfg.show_captions;
            let (init_w, init_h) = if captions { (CAPTION_W, CAPTION_H) } else { (COMPACT_W, COMPACT_H) };

            let mut wb = WindowBuilder::new()
                .with_title("")
                .with_inner_size(LogicalSize::new(init_w, init_h))
                .with_transparent(true)
                .with_decorations(false)
                .with_focused(false)
                .with_resizable(false)
                .with_always_on_top(true)
                .with_visible(false);

            #[cfg(target_os = "macos")]
            {
                use tao::platform::macos::WindowBuilderExtMacOS;
                wb = wb.with_has_shadow(false);
            }
            #[cfg(target_os = "linux")]
            {
                use tao::platform::unix::WindowBuilderExtUnix;
                wb = wb.with_skip_taskbar(true);
            }

            let window = wb.build(event_loop).ok()?;
            position_window(&window, captions, cfg.overlay_x, cfg.overlay_y);

            let ipc_proxy = proxy.clone();
            let builder = WebViewBuilder::new_with_web_context(context)
                .with_transparent(true)
                .with_background_color((0, 0, 0, 0))
                .with_autoplay(true)
                .with_permission_handler(|kind| match kind {
                    PermissionKind::Microphone | PermissionKind::Autoplay => PermissionResponse::Allow,
                    _ => PermissionResponse::Default,
                })
                .with_asynchronous_custom_protocol("lscode".into(), move |_id, request: Request<Vec<u8>>, responder| {
                    responder.respond(asset(request.uri().path()));
                })
                .with_focused(false)
                .with_url("lscode://localhost/voice-overlay.html")
                .with_navigation_handler(|url: String| is_own_page(&url))
                .with_ipc_handler(move |req: Request<String>| {
                    if !is_own_page(&req.uri().to_string()) {
                        return;
                    }
                    if let Ok(msg) = serde_json::from_str::<Value>(req.body()) {
                        match msg["t"].as_str() {
                            Some("voice_overlay_ready") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceOverlayReady);
                            }
                            Some("voice_overlay_hidden") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceHide);
                            }
                            Some("voice_focus_main") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceFocusMain);
                            }
                            Some("voice_drag_start") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceDragStart);
                            }
                            Some("voice_drag_move") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceDragMove);
                            }
                            Some("voice_drag_end") => {
                                let _ = ipc_proxy.send_event(Ui::VoiceDragEnd);
                            }
                            _ => {}
                        }
                    }
                });

            #[cfg(target_os = "linux")]
            let webview = {
                use tao::platform::unix::WindowExtUnix;
                use wry::WebViewBuilderExtUnix;
                let vbox = window.default_vbox()?;
                builder.build_gtk(vbox).ok()?
            };
            #[cfg(not(target_os = "linux"))]
            let webview = builder.build(&window).ok()?;

            let _ = webview.set_visible(false);
            window.set_visible(false);

            Some(Self {
                window,
                webview,
                visible: false,
                ready: false,
                captions,
                pending: Vec::new(),
            })
        }

        pub fn window_id(&self) -> WindowId {
            self.window.id()
        }

        pub fn mark_ready(&mut self) {
            self.ready = true;
            let queued = std::mem::take(&mut self.pending);
            for msg in queued {
                self.send_raw(&msg);
            }
        }

        #[allow(dead_code)]
        pub fn is_visible(&self) -> bool {
            self.visible
        }

        pub fn set_captions(&mut self, enabled: bool) {
            if self.captions == enabled {
                return;
            }
            self.captions = enabled;
            let (w, h) = if enabled { (CAPTION_W, CAPTION_H) } else { (COMPACT_W, COMPACT_H) };
            self.window.set_inner_size(LogicalSize::new(w, h));
            let cfg = crate::voice::VoiceConfig::load();
            position_window(&self.window, enabled, cfg.overlay_x, cfg.overlay_y);
        }

        pub fn show(&mut self) {
            let cfg = crate::voice::VoiceConfig::load();
            self.captions = cfg.show_captions;
            let (w, h) = if self.captions { (CAPTION_W, CAPTION_H) } else { (COMPACT_W, COMPACT_H) };
            self.window.set_inner_size(LogicalSize::new(w, h));
            position_window(&self.window, self.captions, cfg.overlay_x, cfg.overlay_y);
            let _ = self.webview.set_visible(true);
            self.window.set_visible(true);
            self.visible = true;
        }

        pub fn hide(&mut self) {
            self.visible = false;
            let _ = self.webview.set_visible(false);
            self.window.set_visible(false);
        }

        pub fn begin_drag(&mut self) {
            let _ = self.window.drag_window();
        }

        pub fn move_drag(&mut self) {
            // Native OS window drag (`window.drag_window()`) tracks pointer movement directly on Wayland, X11, and macOS.
        }

        pub fn end_drag(&mut self) {
            if let Ok(pos) = self.window.outer_position() {
                let _ = crate::voice::VoiceConfig::apply_patch(&json!({
                    "overlay_x": pos.x,
                    "overlay_y": pos.y,
                }));
            }
        }

        pub fn forget_position() {
            let _ = crate::voice::VoiceConfig::apply_patch(&json!({
                "overlay_x": Value::Null,
                "overlay_y": Value::Null,
            }));
        }

        pub fn reset_position(&mut self) {
            Self::forget_position();
            position_window(&self.window, self.captions, None, None);
        }

        pub fn post(&mut self, json_text: String) {
            if self.ready {
                self.send_raw(&json_text);
            } else if self.pending.len() < 16 {
                self.pending.push(json_text);
            }
        }

        fn send_raw(&self, json_text: &str) {
            let safe = json_text.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
            let _ = self.webview.evaluate_script(&format!("window.__lsVoiceRecv&&window.__lsVoiceRecv({safe});"));
        }
    }

    fn position_window(window: &Window, captions: bool, saved_x: Option<i32>, saved_y: Option<i32>) {
        if let (Some(x), Some(y)) = (saved_x, saved_y) {
            window.set_outer_position(PhysicalPosition::new(x, y));
            return;
        }
        if let Some(mon) = window.primary_monitor().or_else(|| window.current_monitor()) {
            let scale = mon.scale_factor().max(1.0);
            let mon_pos = mon.position();
            let mon_size = mon.size();
            let w_px = ((if captions { CAPTION_W } else { COMPACT_W }) * scale) as i32;
            let cx = mon_pos.x + (mon_size.width as i32 - w_px) / 2;
            let cy = mon_pos.y + (12.0 * scale) as i32;
            window.set_outer_position(PhysicalPosition::new(cx, cy));
        }
    }
}

pub use platform::VoiceOverlay;
