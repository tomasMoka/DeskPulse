//! Windows 抓屏、剪贴板与全局热键。只在 `cfg(windows)` 下编译。

use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc, Mutex, Once,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND, RECT},
    Graphics::{
        Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
        Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
            GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
            HGDIOBJ, SRCCOPY,
        },
    },
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        Ole::{CF_DIB, CF_UNICODETEXT},
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{
        Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
            MOD_WIN,
        },
        WindowsAndMessaging::{
            DispatchMessageW, GetClassNameW, GetForegroundWindow, GetMessageW, GetSystemMetrics,
            GetTopWindow, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostThreadMessageW,
            TranslateMessage, GWL_EXSTYLE, GW_HWNDNEXT, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN,
            SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_APP,
            WM_HOTKEY, WS_EX_TOOLWINDOW,
        },
    },
};

const MAX_PIXELS: u64 = 40_000_000;
const HOTKEY_ID: i32 = 1;
const WAKE_MESSAGE: u32 = WM_APP + 1;
/// 收起工作台后等焦点回到别的应用的时间；超时后按 Z 序找第一个其它应用的窗口。
const FOCUS_TIMEOUT: Duration = Duration::from_secs(3);
/// 前台一直是本进程的窗口时，连续几次轮询后不再等待。
const FOCUS_STUCK_POLLS: u32 = 3;
const FOCUS_POLL: Duration = Duration::from_millis(40);

pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn display_size() -> (u32, u32) {
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN).max(0) as u32,
            GetSystemMetrics(SM_CYSCREEN).max(0) as u32,
        )
    }
}

/// 虚拟桌面的物理像素范围：多显示器时左上角可能为负。
fn desktop_bounds() -> (i32, i32, u32, u32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(0) as u32,
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(0) as u32,
        )
    }
}

/// 抓取主屏幕。`region` 使用物理像素，坐标已由调用方校验。
pub fn grab(region: Option<(u32, u32, u32, u32)>) -> Result<Screen, String> {
    let (width, height) = display_size();
    if width < 2 || height < 2 {
        return Err("无法读取主屏幕尺寸".into());
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("主屏幕尺寸超出截图上限".into());
    }
    let rgba = capture_rect(0, 0, width, height)?;
    let (x, y, w, h) = match region {
        None => (0, 0, width, height),
        Some(region) => {
            let (x, y, w, h) = region;
            if w < 2 || h < 2 || x.saturating_add(w) > width || y.saturating_add(h) > height {
                return Err("固定范围超出主屏幕，请重新选择".into());
            }
            (x, y, w, h)
        }
    };
    if (x, y, w, h) == (0, 0, width, height) {
        return Ok(Screen {
            width,
            height,
            rgba,
        });
    }
    let stride = width as usize * 4;
    let mut cropped = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let start = row as usize * stride + x as usize * 4;
        cropped.extend_from_slice(&rgba[start..start + w as usize * 4]);
    }
    Ok(Screen {
        width: w,
        height: h,
        rgba: cropped,
    })
}

/// 抓取当前窗口。工作台收起后焦点可能还没回到目标窗口，这里最多等 `FOCUS_TIMEOUT`；
/// 前台一直是本进程的窗口时不再等待，直接按 Z 序取第一个其它应用的窗口。
pub fn grab_window() -> Result<Screen, String> {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    let mut stuck = 0;
    loop {
        let foreground = unsafe { GetForegroundWindow() };
        if is_target(foreground) {
            return shoot(foreground);
        }
        stuck = if is_own_process(foreground) {
            stuck + 1
        } else {
            0
        };
        if stuck >= FOCUS_STUCK_POLLS || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(FOCUS_POLL);
    }
    let window = front_window().ok_or("没有找到可截取的窗口，请先切换到目标窗口再试")?;
    shoot(window)
}

/// 按 Z 序找第一个可以截取的其它应用窗口。
fn front_window() -> Option<HWND> {
    let mut window = unsafe { GetTopWindow(std::ptr::null_mut()) };
    while !window.is_null() {
        if is_target(window) {
            return Some(window);
        }
        window = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    None
}

/// 按窗口矩形抓屏：先取 DWM 可视边框，再裁到虚拟桌面内。
fn shoot(window: HWND) -> Result<Screen, String> {
    let frame = window_frame(window).ok_or("无法读取目标窗口的位置")?;
    let (x, y, width, height) =
        super::clip_to_desktop(frame, desktop_bounds()).ok_or("目标窗口不在可见屏幕内")?;
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("目标窗口尺寸超出截图上限".into());
    }
    Ok(Screen {
        width,
        height,
        rgba: capture_rect(x, y, width, height)?,
    })
}

/// 窗口在物理像素下的矩形。优先用 DWM 可视边框，避开窗口阴影与最大化的屏幕外边框。
fn window_frame(window: HWND) -> Option<(i32, i32, u32, u32)> {
    let mut bounds: RECT = unsafe { std::mem::zeroed() };
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    let dwm = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut bounds as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    let source = if dwm == 0 {
        bounds
    } else if unsafe { GetWindowRect(window, &mut rect) } != 0 {
        rect
    } else {
        return None;
    };
    let width = (source.right - source.left).max(0) as u32;
    let height = (source.bottom - source.top).max(0) as u32;
    (width > 1 && height > 1).then_some((source.left, source.top, width, height))
}

fn is_own_process(window: HWND) -> bool {
    let mut process = 0u32;
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    process != 0 && process == unsafe { GetCurrentProcessId() }
}

/// 桌面、任务栏这类外壳窗口不是用户想截的「当前窗口」。
fn is_shell_window(window: HWND) -> bool {
    let mut buffer = [0u16; 32];
    let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return false;
    }
    matches!(
        String::from_utf16_lossy(&buffer[..length as usize]).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// 可作为「当前窗口」的目标：其它进程、可见、未最小化、有标题、不是工具窗口或后台挂起的窗口。
fn is_target(window: HWND) -> bool {
    if window.is_null() || is_own_process(window) || is_shell_window(window) {
        return false;
    }
    unsafe {
        if IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
            return false;
        }
        if (GetWindowLongW(window, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0 {
            return false;
        }
        if GetWindowTextLengthW(window) == 0 {
            return false;
        }
        // 被 DWM 隐藏的窗口（UWP 后台、切换虚拟桌面时的窗口）看起来是可见的，实际抓不到。
        let mut cloaked = 0u32;
        let result = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        result != 0 || cloaked == 0
    }
}

fn capture_rect(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Err("无法读取屏幕画面".into());
        }
        let memory = CreateCompatibleDC(screen);
        if memory.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen);
            return Err("无法创建截图画面".into());
        }
        let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
        if bitmap.is_null() {
            DeleteDC(memory);
            ReleaseDC(std::ptr::null_mut(), screen);
            return Err("无法创建截图画面".into());
        }
        let previous = SelectObject(memory, bitmap as HGDIOBJ);
        let copied = BitBlt(
            memory,
            0,
            0,
            width as i32,
            height as i32,
            screen,
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        ) != 0;
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
        info.bmiHeader.biWidth = width as i32;
        info.bmiHeader.biHeight = -(height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut buffer = vec![0u8; width as usize * height as usize * 4];
        let lines = if copied {
            GetDIBits(
                memory,
                bitmap,
                0,
                height,
                buffer.as_mut_ptr() as *mut c_void,
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        SelectObject(memory, previous);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        if lines != height as i32 {
            return Err("截屏失败，请重试".into());
        }
        swap_red_blue(&mut buffer);
        Ok(buffer)
    }
}

/// GDI 的 32 位 DIB 是 BGRX，画布要 RGBA：按 u32 一次换 R 与 B。
/// 逐像素 `swap(0, 2)` 在开发构建里全屏要 ~360 ms，这个写法 ~30 ms。
fn swap_red_blue(pixels: &mut [u8]) {
    debug_assert!(pixels.len().is_multiple_of(4));
    // SAFETY: 长度按 4 字节对齐检查过；u32 对齐由 Vec 分配保证（至少 4 字节对齐）。
    let words = unsafe {
        std::slice::from_raw_parts_mut(pixels.as_mut_ptr() as *mut u32, pixels.len() / 4)
    };
    for word in words.iter_mut() {
        let value = *word;
        *word =
            (value & 0xFF00_FF00) | ((value & 0x00FF_0000) >> 16) | ((value & 0x0000_00FF) << 16);
    }
}

/// 只给测试与手工排查用：正常抓屏路径不再落 PNG。
#[cfg(test)]
pub fn write_png(
    path: &std::path::Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(rgba)
        .map_err(|error| error.to_string())
}

/// 把 RGBA（行优先、自上而下）写进剪贴板（CF_DIB）。
pub fn copy_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_PIXELS
        || rgba.len() != width as usize * height as usize * 4
    {
        return Err("图片尺寸无效".into());
    }
    let dib = dib_from_rgba(width, height, rgba);
    set_clipboard(u32::from(CF_DIB), &dib)
}

pub fn copy_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("没有可复制的文字".into());
    }
    let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    set_clipboard(u32::from(CF_UNICODETEXT), &bytes)
}

/// Windows 自带 OCR（`Windows.Media.Ocr`）：PNG 字节进，识别出的纯文本出。
/// 引擎只认 BGRA8 预乘的软件位图，超过 `MaxImageDimension` 的画面先等比缩小再识别。
pub fn recognize_text(bytes: &[u8]) -> Result<String, String> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    if bytes.is_empty() {
        return Err("没有可识别的画面".into());
    }
    // 识别在阻塞线程上同步等待 WinRT 异步结果，这里把线程初始化成 MTA。
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = ocr_engine_text(bytes).map_err(|error| {
        let message = error.to_string();
        if message.contains("no OCR language") {
            "本机没有可用的文字识别语言包，请在系统设置里添加至少一种语言的 OCR 组件".to_owned()
        } else {
            format!("文字识别失败：{message}")
        }
    });
    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

/// 优先用系统界面语言对应的识别引擎，其次用户语言配置，最后任意已装语言。
/// 引擎语言不匹配时中文会被识别成乱码，所以不能只依赖 `TryCreateFromUserProfileLanguages`。
fn ocr_engine() -> windows::core::Result<windows::Media::Ocr::OcrEngine> {
    use windows::Media::Ocr::OcrEngine;

    if let Some(language) = recognizer_language() {
        if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&language) {
            return Ok(engine);
        }
    }
    OcrEngine::TryCreateFromUserProfileLanguages()
}

fn recognizer_language() -> Option<windows::Globalization::Language> {
    use windows::Media::Ocr::OcrEngine;

    let languages = OcrEngine::AvailableRecognizerLanguages().ok()?;
    let count = languages.Size().ok()?;
    let mut candidates = Vec::new();
    for index in 0..count {
        if let Ok(language) = languages.GetAt(index) {
            candidates.push(language);
        }
    }
    if candidates.is_empty() {
        return None;
    }
    if let Some(prefix) = ui_language_prefix() {
        let matched = candidates.iter().find(|language| {
            language
                .LanguageTag()
                .map(|tag| tag.to_string().to_ascii_lowercase().starts_with(&prefix))
                .unwrap_or(false)
        });
        if let Some(language) = matched {
            return Some(language.clone());
        }
    }
    candidates.into_iter().next()
}

/// 系统界面语言的主标签，例如 zh-CN → `zh`。
fn ui_language_prefix() -> Option<String> {
    use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};

    let language_id = unsafe { GetUserDefaultUILanguage() };
    let mut buffer = [0u16; 85];
    let written = unsafe {
        LCIDToLocaleName(
            u32::from(language_id),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            0,
        )
    };
    if written <= 0 {
        return None;
    }
    let tag = String::from_utf16_lossy(&buffer[..(written as usize - 1).min(buffer.len())]);
    Some(
        tag.split('-')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase(),
    )
}

fn ocr_engine_text(bytes: &[u8]) -> windows::core::Result<String> {
    use windows::{
        Graphics::Imaging::{
            BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform,
            ColorManagementMode, ExifOrientationMode,
        },
        Media::Ocr::OcrEngine,
        Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    };

    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.get()?;
    writer.FlushAsync()?.get()?;
    writer.DetachStream()?;
    stream.Seek(0)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
    let limit = OcrEngine::MaxImageDimension().unwrap_or(8192);
    let (width, height) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    let bitmap = if width > limit || height > limit {
        let scale = f64::from(limit) / f64::from(width.max(height));
        let transform = BitmapTransform::new()?;
        transform.SetScaledWidth(((f64::from(width) * scale).round() as u32).max(1))?;
        transform.SetScaledHeight(((f64::from(height) * scale).round() as u32).max(1))?;
        decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::IgnoreExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .get()?
    } else {
        decoder
            .GetSoftwareBitmapConvertedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
            )?
            .get()?
    };

    let engine = ocr_engine().map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            format!("no OCR language: {error}"),
        )
    })?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let text = result.Text()?.to_string();
    Ok(text.trim().to_owned())
}

fn dib_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut dib = Vec::with_capacity(40 + stride * height as usize);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&((stride * height as usize) as u32).to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    // CF_DIB 是自下而上：先按行倒序整行拷贝，再统一换 R/B（一次 u32 循环）。
    for row in (0..height as usize).rev() {
        let start = row * stride;
        dib.extend_from_slice(&rgba[start..start + stride]);
    }
    let pixels = &mut dib[40..];
    let words = unsafe {
        std::slice::from_raw_parts_mut(pixels.as_mut_ptr() as *mut u32, pixels.len() / 4)
    };
    for word in words.iter_mut() {
        let value = *word;
        let swapped =
            (value & 0xFF00_FF00) | ((value & 0x00FF_0000) >> 16) | ((value & 0x0000_00FF) << 16);
        // 剪贴板图片一律不透明（第 4 字节是 alpha）。
        *word = swapped | 0xFF00_0000;
    }
    dib
}

fn set_clipboard(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if handle.is_null() {
            return Err("无法分配剪贴板内存".into());
        }
        let target = GlobalLock(handle);
        if target.is_null() {
            GlobalFree(handle);
            return Err("无法写入剪贴板内存".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
        GlobalUnlock(handle);
        if !open_clipboard() {
            GlobalFree(handle);
            return Err("剪贴板被其他应用占用，请稍后重试".into());
        }
        EmptyClipboard();
        let stored = SetClipboardData(format, handle);
        CloseClipboard();
        if stored.is_null() {
            GlobalFree(handle);
            return Err("无法写入剪贴板".into());
        }
        Ok(())
    }
}

fn open_clipboard() -> bool {
    for _ in 0..20 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

enum Request {
    Set {
        vk: u32,
        modifiers: u32,
        reply: mpsc::SyncSender<bool>,
    },
    Clear {
        reply: mpsc::SyncSender<bool>,
    },
}

static REQUESTS: Mutex<Vec<Request>> = Mutex::new(Vec::new());
static CALLBACK: Mutex<Option<fn()>> = Mutex::new(None);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();

fn start_thread() {
    START.call_once(|| {
        std::thread::spawn(|| unsafe {
            THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                match message.message {
                    WAKE_MESSAGE => drain(),
                    WM_HOTKEY if message.wParam == HOTKEY_ID as usize => trigger(),
                    _ => {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        });
    });
}

fn trigger() {
    let callback = CALLBACK.lock().map(|slot| *slot).ok().flatten();
    if let Some(callback) = callback {
        callback();
    }
}

fn drain() {
    let requests = match REQUESTS.lock() {
        Ok(mut queue) => std::mem::take(&mut *queue),
        Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
    };
    for request in requests {
        match request {
            Request::Set {
                vk,
                modifiers,
                reply,
            } => {
                let _ = reply.send(register_now(vk, modifiers));
            }
            Request::Clear { reply } => {
                let _ = reply.send(unregister_now());
            }
        }
    }
}

fn register_now(vk: u32, modifiers: u32) -> bool {
    unsafe {
        UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        RegisterHotKey(
            std::ptr::null_mut(),
            HOTKEY_ID,
            modifiers | MOD_NOREPEAT,
            vk,
        ) != 0
    }
}

fn unregister_now() -> bool {
    unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) != 0 }
}

fn wake() {
    for _ in 0..200 {
        let thread = THREAD_ID.load(Ordering::SeqCst);
        if thread != 0 && unsafe { PostThreadMessageW(thread, WAKE_MESSAGE, 0, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn set_hotkey(vk: u32, modifiers: u32, callback: fn()) -> bool {
    start_thread();
    if let Ok(mut slot) = CALLBACK.lock() {
        *slot = Some(callback);
    }
    let (reply, received) = mpsc::sync_channel(1);
    match REQUESTS.lock() {
        Ok(mut queue) => queue.push(Request::Set {
            vk,
            modifiers,
            reply,
        }),
        Err(poisoned) => poisoned.into_inner().push(Request::Set {
            vk,
            modifiers,
            reply,
        }),
    }
    wake();
    received
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(false)
}

pub fn clear_hotkey() -> bool {
    start_thread();
    let (reply, received) = mpsc::sync_channel(1);
    match REQUESTS.lock() {
        Ok(mut queue) => queue.push(Request::Clear { reply }),
        Err(poisoned) => poisoned.into_inner().push(Request::Clear { reply }),
    }
    wake();
    received
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(false)
}

pub fn hotkey_modifiers(shortcut: &crate::settings::ShortcutSetting) -> u32 {
    let mut mask = 0;
    if shortcut.ctrl {
        mask |= MOD_CONTROL;
    }
    if shortcut.alt {
        mask |= MOD_ALT;
    }
    if shortcut.shift {
        mask |= MOD_SHIFT;
    }
    if shortcut.meta {
        mask |= MOD_WIN;
    }
    mask
}

pub fn vkcode(code: &str) -> Option<u32> {
    Some(match code {
        "KeyA" => 0x41,
        "KeyB" => 0x42,
        "KeyC" => 0x43,
        "KeyD" => 0x44,
        "KeyE" => 0x45,
        "KeyF" => 0x46,
        "KeyG" => 0x47,
        "KeyH" => 0x48,
        "KeyI" => 0x49,
        "KeyJ" => 0x4A,
        "KeyK" => 0x4B,
        "KeyL" => 0x4C,
        "KeyM" => 0x4D,
        "KeyN" => 0x4E,
        "KeyO" => 0x4F,
        "KeyP" => 0x50,
        "KeyQ" => 0x51,
        "KeyR" => 0x52,
        "KeyS" => 0x53,
        "KeyT" => 0x54,
        "KeyU" => 0x55,
        "KeyV" => 0x56,
        "KeyW" => 0x57,
        "KeyX" => 0x58,
        "KeyY" => 0x59,
        "KeyZ" => 0x5A,
        "Digit0" => 0x30,
        "Digit1" => 0x31,
        "Digit2" => 0x32,
        "Digit3" => 0x33,
        "Digit4" => 0x34,
        "Digit5" => 0x35,
        "Digit6" => 0x36,
        "Digit7" => 0x37,
        "Digit8" => 0x38,
        "Digit9" => 0x39,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "Space" => 0x20,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Escape" => 0x1B,
        "Backquote" => 0xC0,
        "Minus" => 0xBD,
        "Equal" => 0xBB,
        "BracketLeft" => 0xDB,
        "BracketRight" => 0xDD,
        "Backslash" => 0xDC,
        "Semicolon" => 0xBA,
        "Quote" => 0xDE,
        "Comma" => 0xBC,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_red_blue_exchanges_the_r_and_b_channels() {
        let mut pixels = vec![10, 20, 30, 255, 1, 2, 3, 4];
        swap_red_blue(&mut pixels);
        assert_eq!(pixels, vec![30, 20, 10, 255, 3, 2, 1, 4]);
    }

    #[test]
    fn dib_rows_are_bottom_up_and_channels_swapped() {
        // 2×2：第一行红、绿，第二行蓝、白。
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, // 顶行
            0, 0, 255, 255, 255, 255, 255, 0, // 底行（alpha 0 也要变不透明）
        ];
        let dib = dib_from_rgba(2, 2, &rgba);
        assert_eq!(dib.len(), 40 + 2 * 2 * 4);
        // 头：40 字节、宽 2、高 2、1 平面、32 位、BI_RGB。
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(dib[12..14].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 32);
        // 底行先写：蓝 → BGRA(255,0,0,255)；白 → (255,255,255,255)。
        assert_eq!(&dib[40..48], &[255, 0, 0, 255, 255, 255, 255, 255]);
        // 顶行：红 → (0,0,255,255)；绿 → (0,255,0,255)。
        assert_eq!(&dib[48..56], &[0, 0, 255, 255, 0, 255, 0, 255]);
    }
}
