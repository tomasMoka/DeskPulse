use std::{
    collections::HashMap,
    fs,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::Duration,
};
#[cfg(target_os = "macos")]
use std::{
    ffi::{c_char, c_void, CStr, CString},
    os::unix::ffi::OsStrExt,
    process::Command,
};
use tauri::{
    ipc::{InvokeBody, Request, Response},
    AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::DialogExt;

use crate::settings::ShortcutSetting;

#[cfg(windows)]
mod win;

const MAX_BYTES: usize = 75 * 1024 * 1024;
const DEFAULT_DELAY_SECONDS: u64 = 3;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
static APP: OnceLock<AppHandle> = OnceLock::new();
static DELAY_SECONDS: AtomicU64 = AtomicU64::new(DEFAULT_DELAY_SECONDS);

#[cfg(target_os = "macos")]
extern "C" {
    fn dl_recognize_text(bytes: *const u8, length: usize) -> *mut c_char;
    fn dl_free_text(text: *mut c_char);
    fn dl_copy_image(bytes: *const u8, length: usize) -> bool;
    fn dl_copy_text(bytes: *const u8, length: usize) -> bool;
    fn dl_set_capture_hotkey(keycode: u32, modifiers: u32, callback: extern "C" fn()) -> bool;
    fn dl_clear_capture_hotkey();
    fn dl_capture_screen_size(width: *mut u32, height: *mut u32);
    fn dl_prepare_capture_overlay(window: *mut c_void);
    fn dl_write_display_png(path: *const c_char) -> bool;
}

type ImageResult = Result<Vec<u8>, String>;

pub struct CaptureState {
    busy: AtomicBool,
    shortcut: AtomicBool,
    inbox: Mutex<Option<ImageResult>>,
    overlay: Mutex<Option<Vec<u8>>>,
    restore_editor: AtomicBool,
    overlay_region: Mutex<Option<Region>>,
    scroll_seed: Mutex<Option<Region>>,
    pins: Mutex<HashMap<String, Vec<u8>>>,
    next_pin: AtomicU64,
}

impl Default for CaptureState {
    fn default() -> Self {
        Self {
            busy: AtomicBool::new(false),
            shortcut: AtomicBool::new(false),
            inbox: Mutex::new(None),
            overlay: Mutex::new(None),
            restore_editor: AtomicBool::new(false),
            overlay_region: Mutex::new(None),
            scroll_seed: Mutex::new(None),
            pins: Mutex::new(HashMap::new()),
            next_pin: AtomicU64::new(0),
        }
    }
}

pub fn set_delay(seconds: u64) {
    DELAY_SECONDS.store(seconds.clamp(1, 10), Ordering::Relaxed);
}

fn delay_seconds() -> u64 {
    DELAY_SECONDS.load(Ordering::Relaxed).clamp(1, 10)
}

struct CaptureGuard<'a>(&'a AtomicBool);

impl Drop for CaptureGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn editor(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window("capture")
        .ok_or_else(|| "截图工作台不可用".into())
}

fn validate_image(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() > MAX_BYTES
        || bytes.len() < 24
        || !bytes.starts_with(PNG)
        || &bytes[12..16] != b"IHDR"
    {
        return Err("截图格式有误或图片超过 75 MB".into());
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 40_000_000 {
        return Err("图片超过 4000 万像素".into());
    }
    Ok((width, height))
}

fn image_from_request(request: &Request<'_>) -> Result<Vec<u8>, String> {
    if let InvokeBody::Raw(bytes) = request.body() {
        validate_image(bytes)?;
        Ok(bytes.clone())
    } else {
        Err("未收到截图数据".into())
    }
}

/// 把窗口矩形裁到桌面范围内，返回物理像素坐标；与桌面没有交集时返回 None。
/// Windows 抓取当前窗口时，最大化的窗口和副屏上的窗口都可能超出桌面范围。
#[cfg_attr(not(windows), allow(dead_code))]
fn clip_to_desktop(
    rect: (i32, i32, u32, u32),
    desktop: (i32, i32, u32, u32),
) -> Option<(i32, i32, u32, u32)> {
    let (x, y, width, height) = rect;
    let (left, top, desk_width, desk_height) = desktop;
    let start_x = x.max(left);
    let start_y = y.max(top);
    let end_x = x.saturating_add(width as i32).min(left + desk_width as i32);
    let end_y = y
        .saturating_add(height as i32)
        .min(top + desk_height as i32);
    let clipped_width = end_x.checked_sub(start_x)?;
    let clipped_height = end_y.checked_sub(start_y)?;
    (clipped_width > 1 && clipped_height > 1).then_some((
        start_x,
        start_y,
        clipped_width as u32,
        clipped_height as u32,
    ))
}

#[tauri::command]
pub fn open_capture(app: AppHandle) -> Result<(), String> {
    if let Some(status) = app.get_webview_window("status") {
        let _ = status.hide();
    }
    let window = editor(&app)?;
    window
        .show()
        .and_then(|_| window.unminimize())
        .and_then(|_| window.set_focus())
        .map_err(|error| error.to_string())
}

#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
pub struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[tauri::command]
pub fn capture_display_size() -> Region {
    let mut region = Region {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    #[cfg(target_os = "macos")]
    unsafe {
        dl_capture_screen_size(&mut region.width, &mut region.height);
    }
    // Windows 统一按物理像素工作，与 GDI 位图、Tauri 显示器尺寸保持一致。
    #[cfg(windows)]
    {
        let (width, height) = win::display_size();
        region.width = width;
        region.height = height;
    }
    region
}

#[cfg(target_os = "macos")]
fn read_screen(mode: &str, delayed: bool, seconds: u64, region: Option<Region>) -> ImageResult {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let path = directory.path().join("capture.png");
    let mut process = Command::new("/usr/sbin/screencapture");
    process.args(["-x", "-t", "png"]);
    match mode {
        "area" => {
            process.arg("-is");
        }
        "window" => {
            process.arg("-iw");
        }
        "display" => {
            process.args(["-m", "-T", "0"]);
        }
        "fixed" => {
            let region = region.ok_or("请先设置固定截图范围")?;
            let screen = capture_display_size();
            if region.width < 2
                || region.height < 2
                || region.x.saturating_add(region.width) > screen.width
                || region.y.saturating_add(region.height) > screen.height
            {
                return Err("固定范围超出主屏幕，请重新选择".into());
            }
            process.arg(format!(
                "-R{},{},{},{}",
                region.x, region.y, region.width, region.height
            ));
        }
        _ => return Err("不支持的截图方式".into()),
    }
    std::thread::sleep(if delayed {
        Duration::from_secs(seconds)
    } else {
        Duration::from_millis(250)
    });
    let output = process
        .arg(&path)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() || !path.is_file() {
        let message = String::from_utf8_lossy(&output.stderr);
        if message.is_empty() && (output.status.success() || mode != "display") {
            return Err("已取消截图".into());
        }
        return Err(
            "截图失败。请在系统设置的屏幕录制权限中允许 桌面脉搏；权限变更后重新启动。".into(),
        );
    }
    read_capture_png(&path)
}

#[cfg(windows)]
fn read_screen(mode: &str, delayed: bool, seconds: u64, region: Option<Region>) -> ImageResult {
    if !matches!(mode, "display" | "fixed" | "window") {
        return Err("Windows 版暂不支持这种截图方式".into());
    }
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let path = directory.path().join("capture.png");
    if delayed {
        std::thread::sleep(Duration::from_secs(seconds));
    } else if mode != "window" {
        // 给隐藏窗口后的合成器留出刷新时间。
        std::thread::sleep(Duration::from_millis(120));
    }
    let screen = if mode == "window" {
        // 抓当前窗口前先等焦点离开工作台，避免把刚收起的 DeskPulse 当成目标。
        win::grab_window()?
    } else {
        let fixed = if mode == "fixed" {
            let region = region.ok_or("请先设置固定截图范围")?;
            Some((region.x, region.y, region.width, region.height))
        } else {
            None
        };
        win::grab(fixed)?
    };
    win::write_png(&path, screen.width, screen.height, &screen.rgba)?;
    read_capture_png(&path)
}

fn read_capture_png(path: &std::path::Path) -> ImageResult {
    let size = fs::metadata(path).map_err(|error| error.to_string())?.len();
    if size > MAX_BYTES as u64 {
        return Err("截图文件超过 75 MB".into());
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    validate_image(&bytes)?;
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OverlayCapture {
    HideEditor,
    PreserveScreen { delayed: bool },
}

impl OverlayCapture {
    fn for_window(label: &str, delayed: bool) -> Result<Self, String> {
        match label {
            "capture" if !delayed => Ok(Self::HideEditor),
            "main" | "status" | "capture" => Ok(Self::PreserveScreen { delayed }),
            _ => Err("此窗口无法开始截图".into()),
        }
    }
}

fn snapshot_overlay(mode: OverlayCapture, seconds: u64) -> ImageResult {
    let pause = match mode {
        OverlayCapture::HideEditor => Duration::from_millis(250),
        OverlayCapture::PreserveScreen { delayed: true } => Duration::from_secs(seconds),
        OverlayCapture::PreserveScreen { delayed: false } => Duration::ZERO,
    };
    if !pause.is_zero() {
        std::thread::sleep(pause);
    }
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let path = directory.path().join("display.png");
    #[cfg(target_os = "macos")]
    {
        let native_path =
            CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
        if unsafe { dl_write_display_png(native_path.as_ptr()) } {
            return read_capture_png(&path);
        }
        // Let the system screenshot service present its normal permission handling.
        read_screen("display", false, seconds, None)
    }
    #[cfg(windows)]
    {
        std::thread::sleep(Duration::from_millis(120));
        let screen = win::grab(None)?;
        win::write_png(&path, screen.width, screen.height, &screen.rgba)?;
        read_capture_png(&path)
    }
}

async fn run_capture(
    app: &AppHandle,
    mode: String,
    delayed: bool,
    from_editor: bool,
    region: Option<Region>,
) -> ImageResult {
    let state = app.state::<CaptureState>();
    if state.busy.swap(true, Ordering::Acquire) {
        return Err("已有截图正在进行".into());
    }
    let _guard = CaptureGuard(&state.busy);
    let window = editor(app)?;
    let was_visible = window.is_visible().unwrap_or(false);
    let seconds = delay_seconds();
    window.hide().map_err(|error| error.to_string())?;
    let result =
        tauri::async_runtime::spawn_blocking(move || read_screen(&mode, delayed, seconds, region))
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result);
    if from_editor || was_visible {
        let _ = open_capture(app.clone());
    }
    result
}

#[tauri::command]
pub async fn capture_screen(
    app: AppHandle,
    mode: String,
    delayed: bool,
    region: Option<Region>,
) -> Result<Response, String> {
    run_capture(&app, mode, delayed, true, region)
        .await
        .map(Response::new)
}

fn overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window("capture-overlay")
        .ok_or_else(|| "截图选区不可用".into())
}

fn send_to_editor(
    app: &AppHandle,
    result: ImageResult,
    region: Option<Region>,
) -> Result<(), String> {
    let state = app.state::<CaptureState>();
    *state
        .scroll_seed
        .lock()
        .map_err(|error| error.to_string())? = region;
    let mut inbox = app
        .state::<CaptureState>()
        .inner()
        .inbox
        .lock()
        .map_err(|error| error.to_string())?;
    *inbox = Some(result);
    drop(inbox);
    open_capture(app.clone())?;
    editor(app)?
        .eval("window.dispatchEvent(new Event('disklens-capture-ready'))")
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn start_capture_overlay(
    app: AppHandle,
    window: WebviewWindow,
    delayed: bool,
) -> Result<(), String> {
    let mode = OverlayCapture::for_window(window.label(), delayed)?;
    select_on_screen(app, mode).await
}

async fn select_on_screen(app: AppHandle, mode: OverlayCapture) -> Result<(), String> {
    let window = overlay_window(&app)?;
    if window.is_visible().unwrap_or(false) {
        return window.set_focus().map_err(|error| error.to_string());
    }
    let state = app.state::<CaptureState>();
    if state.busy.swap(true, Ordering::Acquire) {
        return Err("已有截图正在进行".into());
    }
    let _guard = CaptureGuard(&state.busy);
    let editor_window = editor(&app)?;
    let restore = editor_window.is_visible().unwrap_or(false);
    let monitor = window
        .primary_monitor()
        .map_err(|error| error.to_string())?
        .ok_or("无法定位主屏幕")?;
    let hide_editor = || {
        if let Some(status) = app.get_webview_window("status") {
            let _ = status.hide();
        }
        editor_window.hide().map_err(|error| error.to_string())
    };
    let hide_first = mode == OverlayCapture::HideEditor;
    if hide_first {
        hide_editor()?;
    }
    let seconds = delay_seconds();
    let result = tauri::async_runtime::spawn_blocking(move || snapshot_overlay(mode, seconds))
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
    let shown = result.and_then(|bytes| {
        if !hide_first {
            hide_editor()?;
        }
        window
            .set_position(*monitor.position())
            .map_err(|error| error.to_string())?;
        window
            .set_size(*monitor.size())
            .map_err(|error| error.to_string())?;
        *state.overlay.lock().map_err(|error| error.to_string())? = Some(bytes);
        state.restore_editor.store(restore, Ordering::Relaxed);
        let (send, receive) = tauri::async_runtime::channel(1);
        let app_window = window.clone();
        window
            .run_on_main_thread(move || {
                let result = (|| {
                    #[cfg(target_os = "macos")]
                    unsafe {
                        dl_prepare_capture_overlay(app_window.ns_window()?);
                    }
                    app_window.show()?;
                    app_window.set_focus()?;
                    app_window.eval("window.dispatchEvent(new Event('disklens-overlay-ready'))")
                })();
                let _ = send.try_send(result);
            })
            .map_err(|error| error.to_string())?;
        Ok(receive)
    });
    let result = match shown {
        Ok(mut receive) => receive
            .recv()
            .await
            .ok_or("无法显示选区".to_owned())
            .and_then(|result| result.map_err(|error| error.to_string())),
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = window.hide();
        if let Ok(mut pending) = state.overlay.lock() {
            pending.take();
        }
        state.restore_editor.store(false, Ordering::Relaxed);
        if restore {
            let _ = open_capture(app.clone());
        }
    }
    result
}

#[tauri::command]
pub fn take_capture_overlay(
    window: WebviewWindow,
    state: State<'_, CaptureState>,
) -> Result<Response, String> {
    if window.label() != "capture-overlay" {
        return Err("截图选区不可用".into());
    }
    let image = state
        .overlay
        .lock()
        .map_err(|error| error.to_string())?
        .take();
    Ok(Response::new(image.unwrap_or_default()))
}

#[tauri::command]
pub fn close_capture_overlay(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    dismiss_capture_overlay(&app, window, true)
}

fn dismiss_capture_overlay(
    app: &AppHandle,
    window: WebviewWindow,
    restore_focus: bool,
) -> Result<(), String> {
    if window.label() != "capture-overlay" {
        return Err("截图选区不可用".into());
    }
    window.hide().map_err(|error| error.to_string())?;
    let state = app.state::<CaptureState>();
    state
        .overlay
        .lock()
        .map_err(|error| error.to_string())?
        .take();
    state
        .overlay_region
        .lock()
        .map_err(|error| error.to_string())?
        .take();
    let restore_editor = state.restore_editor.swap(false, Ordering::Relaxed);
    if restore_focus && restore_editor {
        open_capture(app.clone())?;
    }
    Ok(())
}

#[tauri::command]
pub fn edit_capture_overlay(
    app: AppHandle,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<(), String> {
    let bytes = image_from_request(&request)?;
    let state = app.state::<CaptureState>();
    let region = state
        .overlay_region
        .lock()
        .map_err(|error| error.to_string())?
        .take();
    dismiss_capture_overlay(&app, window, false)?;
    send_to_editor(&app, Ok(bytes), region)
}

#[tauri::command]
pub fn set_capture_overlay_region(
    window: WebviewWindow,
    state: State<'_, CaptureState>,
    region: Region,
) -> Result<(), String> {
    if window.label() != "capture-overlay" {
        return Err("截图选区不可用".into());
    }
    let screen = capture_display_size();
    if region.width < 2
        || region.height < 2
        || region.x.saturating_add(region.width) > screen.width
        || region.y.saturating_add(region.height) > screen.height
    {
        return Err("选区超出主屏幕".into());
    }
    *state
        .overlay_region
        .lock()
        .map_err(|error| error.to_string())? = Some(region);
    Ok(())
}

#[tauri::command]
pub fn take_capture_scroll_region(
    state: State<'_, CaptureState>,
) -> Result<Option<Region>, String> {
    Ok(state
        .scroll_seed
        .lock()
        .map_err(|error| error.to_string())?
        .take())
}

pub fn quick_capture(app: AppHandle, delayed: bool) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) =
            select_on_screen(app.clone(), OverlayCapture::PreserveScreen { delayed }).await
        {
            if error != "已有截图正在进行" {
                let _ = send_to_editor(&app, Err(error), None);
            }
        }
    });
}

// macOS 虚拟键码，覆盖字母、数字、功能键、方向键与常用符号。
#[cfg(target_os = "macos")]
fn keycode(code: &str) -> Option<u32> {
    Some(match code {
        "KeyA" => 0,
        "KeyS" => 1,
        "KeyD" => 2,
        "KeyF" => 3,
        "KeyH" => 4,
        "KeyG" => 5,
        "KeyZ" => 6,
        "KeyX" => 7,
        "KeyC" => 8,
        "KeyV" => 9,
        "KeyB" => 11,
        "KeyQ" => 12,
        "KeyW" => 13,
        "KeyE" => 14,
        "KeyR" => 15,
        "KeyY" => 16,
        "KeyT" => 17,
        "Digit1" => 18,
        "Digit2" => 19,
        "Digit3" => 20,
        "Digit4" => 21,
        "Digit6" => 22,
        "Digit5" => 23,
        "Digit9" => 25,
        "Digit7" => 26,
        "Digit8" => 28,
        "Digit0" => 29,
        "Equal" => 24,
        "Minus" => 27,
        "BracketRight" => 30,
        "BracketLeft" => 33,
        "KeyO" => 31,
        "KeyU" => 32,
        "KeyI" => 34,
        "KeyP" => 35,
        "Enter" => 36,
        "KeyL" => 37,
        "KeyJ" => 38,
        "Quote" => 39,
        "KeyK" => 40,
        "Semicolon" => 41,
        "Backslash" => 42,
        "Comma" => 43,
        "Slash" => 44,
        "KeyN" => 45,
        "KeyM" => 46,
        "Period" => 47,
        "Tab" => 48,
        "Space" => 49,
        "Backquote" => 50,
        "Escape" => 53,
        "F1" => 122,
        "F2" => 120,
        "F3" => 99,
        "F4" => 118,
        "F5" => 96,
        "F6" => 97,
        "F7" => 98,
        "F8" => 100,
        "F9" => 101,
        "F10" => 109,
        "F11" => 103,
        "F12" => 111,
        "ArrowLeft" => 123,
        "ArrowRight" => 124,
        "ArrowDown" => 125,
        "ArrowUp" => 126,
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
fn modifiers(shortcut: &ShortcutSetting) -> u32 {
    let mut mask = 0;
    if shortcut.meta {
        mask |= 0x0100; // cmdKey
    }
    if shortcut.shift {
        mask |= 0x0200; // shiftKey
    }
    if shortcut.alt {
        mask |= 0x0800; // optionKey
    }
    if shortcut.ctrl {
        mask |= 0x1000; // controlKey
    }
    mask
}

fn capture_hotkey_pressed() {
    if let Some(app) = APP.get() {
        quick_capture(app.clone(), false);
    }
}

#[cfg(target_os = "macos")]
extern "C" fn shortcut_capture() {
    capture_hotkey_pressed();
}

#[cfg(target_os = "macos")]
fn register_hotkey(code: u32, mask: u32) -> bool {
    unsafe { dl_set_capture_hotkey(code, mask, shortcut_capture) }
}

#[cfg(target_os = "macos")]
fn unregister_hotkey() {
    unsafe { dl_clear_capture_hotkey() };
}

#[cfg(windows)]
fn register_hotkey(code: u32, mask: u32) -> bool {
    win::set_hotkey(code, mask, capture_hotkey_pressed)
}

#[cfg(windows)]
fn unregister_hotkey() {
    let _ = win::clear_hotkey();
}

pub fn apply_shortcut(shortcut: &ShortcutSetting) -> Result<(), String> {
    let Some(app) = APP.get() else {
        return Err("截图快捷键尚未初始化".into());
    };
    let state = app.state::<CaptureState>();
    if !shortcut.enabled {
        unregister_hotkey();
        state.shortcut.store(false, Ordering::Relaxed);
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let (code, mask) = {
        let code = keycode(&shortcut.code).ok_or("请再按一个字母、数字或功能键")?;
        (code, modifiers(shortcut))
    };
    #[cfg(windows)]
    let (code, mask) = {
        let code = win::vkcode(&shortcut.code).ok_or("请再按一个字母、数字或功能键")?;
        (code, win::hotkey_modifiers(shortcut))
    };
    if mask == 0 {
        return Err("快捷键至少需要搭配一个修饰键".into());
    }
    let registered = register_hotkey(code, mask);
    state.shortcut.store(registered, Ordering::Relaxed);
    if !registered {
        return Err("这个组合已被其他应用占用，请换一个".into());
    }
    Ok(())
}

pub fn setup(app: &AppHandle, settings: &crate::settings::CaptureSettings) {
    let _ = APP.set(app.clone());
    set_delay(settings.delay.seconds);
    if let Err(error) = apply_shortcut(&settings.shortcut) {
        eprintln!("deskpulse: 截图快捷键注册失败：{error}");
    }
}

#[tauri::command]
pub fn capture_shortcut(state: State<'_, CaptureState>) -> bool {
    state.shortcut.load(Ordering::Relaxed)
}

#[tauri::command]
pub fn take_capture(state: State<'_, CaptureState>) -> Result<Response, String> {
    state
        .inbox
        .lock()
        .map_err(|error| error.to_string())?
        .take()
        .unwrap_or_else(|| Ok(Vec::new()))
        .map(Response::new)
}

#[tauri::command]
pub async fn recognize_capture(request: Request<'_>) -> Result<String, String> {
    let bytes = image_from_request(&request)?;
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || win::recognize_text(&bytes))
            .await
            .map_err(|error| error.to_string())?
    }
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            let text = unsafe { dl_recognize_text(bytes.as_ptr(), bytes.len()) };
            if text.is_null() {
                return Err("系统文字识别未完成".into());
            }
            let result = unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned();
            unsafe { dl_free_text(text) };
            Ok(result)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

#[tauri::command]
pub async fn copy_capture(app: AppHandle, request: Request<'_>) -> Result<(), String> {
    let bytes = image_from_request(&request)?;
    copy_bytes(app.clone(), bytes.clone()).await?;
    record_shot(&app, &bytes, "copy");
    Ok(())
}

async fn copy_bytes(app: AppHandle, bytes: Vec<u8>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        copy_on_main(app, move || unsafe {
            dl_copy_image(bytes.as_ptr(), bytes.len())
        })
        .await
    }
    #[cfg(windows)]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(move || win::copy_image(&bytes))
            .await
            .map_err(|error| error.to_string())?
    }
}

#[tauri::command]
pub async fn copy_recognized_text(app: AppHandle, text: String) -> Result<(), String> {
    copy_clipboard_text(app, text).await
}

/// 把任意文本写进剪贴板。与识别文字共用同一套原生实现，不走浏览器剪贴板，
/// 免掉 WebView 的剪贴板权限提示（状态页「复制 PID」用）。
#[tauri::command]
pub async fn copy_plain_text(app: AppHandle, text: String) -> Result<(), String> {
    copy_clipboard_text(app, text).await
}

async fn copy_clipboard_text(app: AppHandle, text: String) -> Result<(), String> {
    if text.len() > 512 * 1024 {
        return Err("文字内容过长".into());
    }
    #[cfg(target_os = "macos")]
    {
        copy_on_main(app, move || unsafe {
            dl_copy_text(text.as_ptr(), text.len())
        })
        .await
    }
    #[cfg(windows)]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(move || win::copy_text(&text))
            .await
            .map_err(|error| error.to_string())?
    }
}

#[cfg(target_os = "macos")]
async fn copy_on_main(
    app: AppHandle,
    action: impl FnOnce() -> bool + Send + 'static,
) -> Result<(), String> {
    let (send, mut receive) = tauri::async_runtime::channel(1);
    app.run_on_main_thread(move || {
        let _ = send.try_send(action());
    })
    .map_err(|error| error.to_string())?;
    if receive.recv().await == Some(true) {
        Ok(())
    } else {
        Err("无法写入剪贴板".into())
    }
}

/// 用设置里的模板生成本次保存的文件名，占位符按本地时间替换。
fn render_capture_name(template: &str) -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let date = format!(
        "{:04}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    );
    let clock = format!("{:02}{:02}{:02}", now.hour(), now.minute(), now.second());
    template.replace("{date}", &date).replace("{time}", &clock)
}

/// Windows 与 macOS 都不允许出现在文件名里的字符。
const RESERVED: &str = r#"/\:*?"<>|"#;

/// 清掉文件名里的路径分隔符与保留字符，并限制长度。
fn sanitize_capture_name(name: &str) -> String {
    let trimmed = name
        .trim()
        .trim_end_matches(".png")
        .trim_end_matches(".PNG");
    let cleaned: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_control() || RESERVED.contains(ch) {
                '-'
            } else {
                ch
            }
        })
        .collect();
    let limited: String = cleaned
        .trim_matches(|ch| ch == '.' || ch == ' ')
        .chars()
        .take(120)
        .collect();
    if limited.is_empty() {
        "DeskPulse".into()
    } else {
        limited
    }
}

/// 同名文件不覆盖，追加 -2、-3 直到不冲突。
fn unique_capture_path(directory: &std::path::Path, stem: &str) -> std::path::PathBuf {
    let candidate = directory.join(format!("{stem}.png"));
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..1000 {
        let next = directory.join(format!("{stem}-{index}.png"));
        if !next.exists() {
            return next;
        }
    }
    candidate
}

#[tauri::command]
pub async fn save_capture(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, crate::settings::SettingsState>,
    request: Request<'_>,
) -> Result<Option<String>, String> {
    let bytes = image_from_request(&request)?;
    let output = state.output()?;
    let stem = sanitize_capture_name(&render_capture_name(&output.template));
    let directory = output.directory.trim().to_string();
    let usable = !directory.is_empty() && std::path::Path::new(&directory).is_dir();

    let path = if output.auto_save && usable {
        unique_capture_path(std::path::Path::new(&directory), &stem)
    } else {
        if output.auto_save {
            log::warn!("截图保存目录不可用，改用对话框：{directory}");
        }
        let (send, mut receive) = tauri::async_runtime::channel(1);
        let mut dialog = app
            .dialog()
            .file()
            .add_filter("PNG", &["png"])
            .set_file_name(format!("{stem}.png"))
            .set_parent(&window);
        if usable {
            dialog = dialog.set_directory(&directory);
        }
        dialog.save_file(move |picked| {
            let _ = send.try_send(picked);
        });
        let Some(picked) = receive.recv().await.flatten() else {
            return Ok(None);
        };
        picked.into_path().map_err(|error| error.to_string())?
    };

    let bytes = tauri::async_runtime::spawn_blocking(move || {
        fs::write(&path, &bytes).map_err(|error| error.to_string())?;
        Ok::<_, String>((bytes, path))
    })
    .await
    .map_err(|error| error.to_string())??;
    let (bytes, path) = bytes;

    record_shot(&app, &bytes, "save");
    if output.auto_copy {
        if let Err(error) = copy_bytes(app.clone(), bytes).await {
            log::warn!("保存后复制图片失败：{error}");
        }
    }
    log::info!("截图已保存：{}", path.display());
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// 建一张贴图窗口。`pin_capture` 与「最近截图」的「重新贴图」共用这一份。
fn open_pin_window(
    app: &AppHandle,
    state: &CaptureState,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let (width, height) = validate_image(&bytes)?;
    let id = state.next_pin.fetch_add(1, Ordering::Relaxed);
    let label = format!("pin-{id}");
    state
        .pins
        .lock()
        .map_err(|error| error.to_string())?
        .insert(label.clone(), bytes);
    let scale = (600.0 / f64::from(width))
        .min(440.0 / f64::from(height))
        .min(1.0);
    let result =
        WebviewWindowBuilder::new(app, &label, WebviewUrl::App("screenshots/pin.html".into()))
            .title("桌面脉搏 贴图")
            .inner_size(
                (f64::from(width) * scale).max(170.0),
                (f64::from(height) * scale).max(90.0),
            )
            .always_on_top(true)
            // 透明窗口才能让贴图的透明度露出身后的内容。macOS 还需要
            // tauri.conf.json 里的 macOSPrivateApi，否则窗口背景仍是不透明的。
            .transparent(true)
            .build();
    if let Err(error) = result {
        if let Ok(mut pins) = state.pins.lock() {
            pins.remove(&label);
        }
        log::warn!("贴图窗口 {label} 创建失败：{error}");
        return Err(error.to_string());
    }
    log::info!("贴图窗口 {label} 已创建");
    Ok(label)
}

/// 把一次截图输出记进历史。失败只记日志，不影响截图本身。
/// 设置里没打开「保留最近截图」时直接跳过。
fn record_shot(app: &AppHandle, bytes: &[u8], source: &str) {
    let enabled = app
        .state::<crate::settings::SettingsState>()
        .snapshot()
        .map(|settings| settings.shots.enabled)
        .unwrap_or(false);
    if !enabled {
        return;
    }
    let Ok((width, height)) = validate_image(bytes) else {
        return;
    };
    let Ok(dir) = crate::data_dir(app) else {
        return;
    };
    if let Err(error) = crate::shots::record(&dir, bytes, width, height, source) {
        log::warn!("写入截图历史失败：{error}");
    }
}

#[tauri::command]
pub async fn pin_capture(
    app: AppHandle,
    state: State<'_, CaptureState>,
    request: Request<'_>,
) -> Result<(), String> {
    let bytes = image_from_request(&request)?;
    let record = bytes.clone();
    open_pin_window(&app, &state, bytes)?;
    record_shot(&app, &record, "pin");
    Ok(())
}

#[tauri::command]
pub fn shot_history(app: AppHandle) -> Result<Vec<crate::shots::Shot>, String> {
    let dir = crate::data_dir(&app)?;
    Ok(crate::shots::load(&dir))
}

#[tauri::command]
pub fn shot_thumb(app: AppHandle, id: String) -> Result<Response, String> {
    let dir = crate::data_dir(&app)?;
    Ok(Response::new(crate::shots::thumb(&dir, &id)?))
}

#[tauri::command]
pub async fn shot_pin(
    app: AppHandle,
    state: State<'_, CaptureState>,
    id: String,
) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    let bytes = crate::shots::image(&dir, &id)?;
    open_pin_window(&app, &state, bytes).map(|_| ())
}

#[tauri::command]
pub async fn shot_copy(app: AppHandle, id: String) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    let bytes = crate::shots::image(&dir, &id)?;
    copy_bytes(app, bytes).await
}

#[tauri::command]
pub fn shot_delete(app: AppHandle, id: String) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    crate::shots::remove(&dir, &id)
}

#[tauri::command]
pub fn shot_clear(app: AppHandle) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    crate::shots::clear(&dir)
}

/// 「最近截图」的定位：路径只取 `shots/` 里索引登记过的那张原图。
#[tauri::command]
pub fn shot_reveal(app: AppHandle, id: String) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    let path = crate::shots::path_of(&dir, &id)?;
    crate::open_in_file_manager(&path.to_string_lossy())
}

#[tauri::command]
pub fn take_pin(window: WebviewWindow, state: State<'_, CaptureState>) -> Result<Response, String> {
    if !window.label().starts_with("pin-") {
        return Err("贴图窗口不可用".into());
    }
    state
        .pins
        .lock()
        .map_err(|error| error.to_string())?
        .remove(window.label())
        .map(Response::new)
        .ok_or_else(|| "贴图内容已读取".into())
}

pub fn drop_pin(window: &tauri::Window, event: &WindowEvent) {
    if window.label().starts_with("pin-") && matches!(event, WindowEvent::Destroyed) {
        if let Ok(mut pins) = window.state::<CaptureState>().pins.lock() {
            pins.remove(window.label());
        }
    }
}

/// 贴图缩放后的物理像素尺寸：等比、只在合理范围内变化。
fn scaled_pin_size(width: u32, height: u32, factor: f64) -> Option<(u32, u32)> {
    if !factor.is_finite() || !(0.2..=5.0).contains(&factor) || width == 0 || height == 0 {
        return None;
    }
    const MIN: f64 = 80.0;
    const MAX: f64 = 8000.0;
    let scale = |value: u32| ((f64::from(value) * factor).round().clamp(MIN, MAX)) as u32;
    Some((scale(width), scale(height)))
}

fn pin_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label().starts_with("pin-") {
        Ok(())
    } else {
        Err("贴图窗口不可用".into())
    }
}

/// 缩放贴图：窗口和内容一起等比变大或变小，保持原比例，并让内容中心留在原处。
#[tauri::command]
pub fn zoom_pin(window: WebviewWindow, factor: f64) -> Result<(), String> {
    pin_window(&window)?;
    let before = window.inner_size().map_err(|error| error.to_string())?;
    let (width, height) = scaled_pin_size(before.width, before.height, factor)
        .ok_or_else(|| "缩放比例无效".to_owned())?;
    if let Ok(position) = window.outer_position() {
        // 中心不变：新尺寸比原来小就把左上角往右下挪回去，反之亦然。
        let shift = |from: u32, to: u32, at: i32| {
            i32::try_from(i64::from(at) + (i64::from(from) - i64::from(to)) / 2).unwrap_or(at)
        };
        let _ = window.set_position(tauri::PhysicalPosition::new(
            shift(before.width, width, position.x),
            shift(before.height, height, position.y),
        ));
    }
    window
        .set_size(tauri::PhysicalSize::new(width, height))
        .map_err(|error| error.to_string())
}

/// 鼠标穿透：开启后点击与悬停都穿过贴图，键盘仍可操作。
#[tauri::command]
pub fn pin_click_through(window: WebviewWindow, ignore: bool) -> Result<(), String> {
    pin_window(&window)?;
    window
        .set_ignore_cursor_events(ignore)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn close_pin(window: WebviewWindow) -> Result<(), String> {
    pin_window(&window)?;
    window.close().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_capture_matches_display_size() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.png");
        let screen = win::grab(None).expect("截屏失败");
        assert_eq!((screen.width, screen.height), win::display_size());
        win::write_png(&path, screen.width, screen.height, &screen.rgba).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            validate_image(&bytes).unwrap(),
            (screen.width, screen.height)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_cropped_capture_uses_physical_region() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("crop.png");
        let screen = win::grab(Some((0, 0, 120, 80))).expect("截屏失败");
        assert_eq!((screen.width, screen.height), (120, 80));
        win::write_png(&path, screen.width, screen.height, &screen.rgba).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(validate_image(&bytes).unwrap(), (120, 80));
    }

    #[cfg(windows)]
    #[test]
    fn windows_png_roundtrips_to_clipboard_pixels() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("roundtrip.png");
        let screen = win::grab(Some((0, 0, 32, 24))).expect("截屏失败");
        win::write_png(&path, screen.width, screen.height, &screen.rgba).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let (width, height, rgba) = win::decode_rgba(&bytes).unwrap();
        assert_eq!((width, height), (32, 24));
        assert_eq!(rgba.len(), 32 * 24 * 4);
    }

    #[cfg(windows)]
    #[test]
    fn windows_window_capture_matches_the_foreground_frame() {
        let screen = win::grab_window().expect("抓取当前窗口失败");
        assert!(screen.width > 1 && screen.height > 1);
        assert_eq!(
            screen.rgba.len(),
            screen.width as usize * screen.height as usize * 4
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("window.png");
        win::write_png(&path, screen.width, screen.height, &screen.rgba).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            validate_image(&bytes).unwrap(),
            (screen.width, screen.height)
        );
    }

    #[test]
    fn window_frames_are_clipped_to_the_desktop() {
        let desktop = (0, 0, 1920, 1080);
        // 完整可见的窗口保持原样。
        assert_eq!(
            clip_to_desktop((100, 80, 800, 600), desktop),
            Some((100, 80, 800, 600))
        );
        // 最大化的窗口边框在屏幕外，裁掉负偏移。
        assert_eq!(
            clip_to_desktop((-8, -8, 1936, 1096), desktop),
            Some((0, 0, 1920, 1080))
        );
        // 位于主屏左侧的副屏坐标可以是负数。
        assert_eq!(
            clip_to_desktop((-1280, 0, 1280, 1024), (-1280, 0, 3200, 1080)),
            Some((-1280, 0, 1280, 1024))
        );
        // 完全在桌面外或退化到 1 像素的窗口没有可截内容。
        assert_eq!(clip_to_desktop((2200, 0, 400, 400), desktop), None);
        assert_eq!(clip_to_desktop((-30, 100, 30, 400), desktop), None);
        assert_eq!(clip_to_desktop((10, 10, 1, 400), desktop), None);
    }

    #[test]
    fn scaled_pin_size_keeps_ratio_and_clamps_bad_factors() {
        assert_eq!(scaled_pin_size(300, 200, 1.5), Some((450, 300)));
        assert_eq!(scaled_pin_size(300, 200, 1.0), Some((300, 200)));
        assert_eq!(
            scaled_pin_size(100, 50, 0.2),
            Some((80, 80)),
            "再小也不低于 80"
        );
        assert_eq!(scaled_pin_size(300, 200, 0.0), None, "因子为 0 无效");
        assert_eq!(scaled_pin_size(300, 200, 9.0), None, "单次放大超出上限无效");
        assert_eq!(scaled_pin_size(300, 200, f64::NAN), None);
        assert_eq!(scaled_pin_size(0, 200, 1.2), None, "没有宽高的贴图不能缩放");
    }

    #[test]
    fn capture_names_render_placeholders_and_stay_safe() {
        let rendered = render_capture_name("快照-{date}-{time}");
        assert!(!rendered.contains("{date}"));
        assert!(!rendered.contains("{time}"));
        assert_eq!(sanitize_capture_name(&rendered), rendered);

        assert_eq!(sanitize_capture_name("a/b:c"), "a-b-c");
        assert_eq!(sanitize_capture_name("shot.png"), "shot");
        assert_eq!(sanitize_capture_name("   "), "DeskPulse");
    }

    #[cfg(windows)]
    #[test]
    fn windows_hotkey_registers_and_clears() {
        let key = win::vkcode("F12").unwrap();
        let modifiers = win::hotkey_modifiers(&ShortcutSetting {
            enabled: true,
            code: "F12".into(),
            meta: false,
            shift: true,
            alt: true,
            ctrl: true,
        });
        assert!(win::set_hotkey(key, modifiers, || {}), "注册全局热键失败");
        assert!(win::clear_hotkey(), "注销全局热键失败");
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_shortcut_maps_to_control_shift_x() {
        let shortcut = ShortcutSetting::default();
        assert_eq!(win::vkcode(&shortcut.code), Some(0x58));
        assert_eq!(win::hotkey_modifiers(&shortcut), 2 | 4);
        assert_eq!(win::vkcode("F13"), None);
        assert_eq!(win::vkcode("ShiftLeft"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn default_shortcut_maps_to_command_shift_x() {
        let shortcut = ShortcutSetting::default();
        assert_eq!(keycode(&shortcut.code), Some(7));
        assert_eq!(modifiers(&shortcut), 0x0100 | 0x0200);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsupported_keys_are_rejected() {
        assert_eq!(keycode("F13"), None);
        assert_eq!(keycode("ShiftLeft"), None);
        assert_eq!(keycode("MediaPlayPause"), None);
    }

    #[test]
    fn screenshot_buttons_preserve_current_screen_except_in_the_editor() {
        for window in ["main", "status"] {
            assert_eq!(
                OverlayCapture::for_window(window, false).unwrap(),
                OverlayCapture::PreserveScreen { delayed: false }
            );
        }
        assert_eq!(
            OverlayCapture::for_window("capture", false).unwrap(),
            OverlayCapture::HideEditor
        );
        assert_eq!(
            OverlayCapture::for_window("capture", true).unwrap(),
            OverlayCapture::PreserveScreen { delayed: true }
        );
        assert!(OverlayCapture::for_window("capture-overlay", false).is_err());
    }
}
