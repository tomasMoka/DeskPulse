use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

const SETTINGS_FILE: &str = "capture-settings.json";
const MIN_DELAY_SECONDS: u64 = 1;
const MAX_DELAY_SECONDS: u64 = 10;
const DEFAULT_TEMPLATE: &str = "DeskPulse-{date}-{time}";
const DEFAULT_TREND_THRESHOLD_GB: u64 = 5;
const MIN_TREND_THRESHOLD_GB: u64 = 1;
const MAX_TREND_THRESHOLD_GB: u64 = 500;
const DEFAULT_TREND_WINDOW_DAYS: u64 = 7;
const DEFAULT_MEMORY_ALERT_PERCENT: u64 = 85;
const DEFAULT_DISK_ALERT_PERCENT: u64 = 90;
const MIN_STATUS_ALERT_PERCENT: u64 = 10;
const MAX_STATUS_ALERT_PERCENT: u64 = 99;

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ShortcutSetting {
    pub enabled: bool,
    /// KeyboardEvent.code 值，例如 KeyX、Digit1、F5。
    pub code: String,
    pub meta: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Default for ShortcutSetting {
    fn default() -> Self {
        // macOS 默认 ⌘⇧X；Windows 默认 Ctrl+Shift+X。
        #[cfg(windows)]
        let (meta, ctrl) = (false, true);
        #[cfg(not(windows))]
        let (meta, ctrl) = (true, false);
        Self {
            enabled: true,
            code: "KeyX".into(),
            meta,
            shift: true,
            alt: false,
            ctrl,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct DelaySetting {
    pub enabled: bool,
    pub seconds: u64,
}

impl Default for DelaySetting {
    fn default() -> Self {
        Self {
            enabled: false,
            seconds: 3,
        }
    }
}

/// 截图输出偏好：目录、文件名模板与保存后的动作。
#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct OutputSetting {
    /// 空字符串表示每次保存都弹对话框。
    pub directory: String,
    /// 支持 {date} 与 {time} 占位符，由前端按本地时间渲染。
    pub template: String,
    /// 保存成功后复制到剪贴板。
    pub auto_copy: bool,
    /// 目录非空时直接写入，不弹对话框。
    pub auto_save: bool,
}

impl Default for OutputSetting {
    fn default() -> Self {
        Self {
            directory: String::new(),
            template: DEFAULT_TEMPLATE.into(),
            auto_copy: false,
            auto_save: false,
        }
    }
}

impl OutputSetting {
    fn normalized(mut self) -> Self {
        self.directory = self.directory.trim().to_string();
        if self.template.trim().is_empty() {
            self.template = DEFAULT_TEMPLATE.into();
        }
        self
    }
}

/// 应用趋势的提醒偏好。阈值按窗口期增量算，不是当前占用。
#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct TrendsSetting {
    /// 在应用趋势页标记超过阈值的应用。
    pub alert: bool,
    /// 同时发系统通知。默认关，用户主动打开后才会打扰。
    pub notify: bool,
    /// 窗口期增量阈值（GB）。
    pub threshold_gb: u64,
    /// 比较窗口：7 或 30 天，其他值回落到 7。
    pub window_days: u64,
}

impl Default for TrendsSetting {
    fn default() -> Self {
        Self {
            alert: true,
            notify: false,
            threshold_gb: DEFAULT_TREND_THRESHOLD_GB,
            window_days: DEFAULT_TREND_WINDOW_DAYS,
        }
    }
}

impl TrendsSetting {
    pub fn normalized(mut self) -> Self {
        self.threshold_gb = self
            .threshold_gb
            .clamp(MIN_TREND_THRESHOLD_GB, MAX_TREND_THRESHOLD_GB);
        if self.window_days != 30 {
            self.window_days = DEFAULT_TREND_WINDOW_DAYS;
        }
        self
    }
}

/// 系统阈值提醒：内存或启动卷使用率超过设定值时发系统通知。
#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct StatusAlertSetting {
    pub enabled: bool,
    /// 内存使用率阈值（百分比）。
    pub memory_percent: u64,
    /// 启动卷使用率阈值（百分比）。
    pub disk_percent: u64,
}

impl Default for StatusAlertSetting {
    fn default() -> Self {
        Self {
            enabled: false,
            memory_percent: DEFAULT_MEMORY_ALERT_PERCENT,
            disk_percent: DEFAULT_DISK_ALERT_PERCENT,
        }
    }
}

impl StatusAlertSetting {
    pub fn normalized(mut self) -> Self {
        self.memory_percent = self
            .memory_percent
            .clamp(MIN_STATUS_ALERT_PERCENT, MAX_STATUS_ALERT_PERCENT);
        self.disk_percent = self
            .disk_percent
            .clamp(MIN_STATUS_ALERT_PERCENT, MAX_STATUS_ALERT_PERCENT);
        self
    }
}

/// 截图历史：默认关闭，打开后每次保存、复制或贴图都记一条（最多 50 条）。
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ShotsSetting {
    pub enabled: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct CaptureSettings {
    pub shortcut: ShortcutSetting,
    pub delay: DelaySetting,
    pub output: OutputSetting,
    pub trends: TrendsSetting,
    pub status_alert: StatusAlertSetting,
    pub shots: ShotsSetting,
}

impl CaptureSettings {
    fn normalized(mut self) -> Self {
        self.delay.seconds = self
            .delay
            .seconds
            .clamp(MIN_DELAY_SECONDS, MAX_DELAY_SECONDS);
        self.output = self.output.normalized();
        self.trends = self.trends.normalized();
        self.status_alert = self.status_alert.normalized();
        self
    }
}

pub struct SettingsState {
    settings: Mutex<CaptureSettings>,
}

impl SettingsState {
    pub fn new(settings: CaptureSettings) -> Self {
        Self {
            settings: Mutex::new(settings),
        }
    }

    pub fn snapshot(&self) -> Result<CaptureSettings, String> {
        self.settings
            .lock()
            .map(|settings| settings.clone())
            .map_err(|error| error.to_string())
    }

    pub fn output(&self) -> Result<OutputSetting, String> {
        self.snapshot().map(|settings| settings.output)
    }
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let directory = app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?;
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    Ok(directory.join(SETTINGS_FILE))
}

pub fn load(app: &AppHandle) -> CaptureSettings {
    settings_path(app)
        .ok()
        .and_then(|file| fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<CaptureSettings>(&bytes).ok())
        .map(CaptureSettings::normalized)
        .unwrap_or_default()
}

fn store(app: &AppHandle, settings: &CaptureSettings) -> Result<(), String> {
    let path = settings_path(app)?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?;
    fs::write(path, bytes).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn save_shots_setting(
    app: AppHandle,
    state: State<'_, SettingsState>,
    shots: ShotsSetting,
) -> Result<(), String> {
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.shots = shots;
        settings.clone()
    };
    log::info!("保存截图历史开关：{}", next.shots.enabled);
    store(&app, &next)
}

#[tauri::command]
pub fn capture_settings(state: State<'_, SettingsState>) -> Result<CaptureSettings, String> {
    state
        .settings
        .lock()
        .map(|settings| settings.clone())
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn save_capture_shortcut(
    app: AppHandle,
    state: State<'_, SettingsState>,
    shortcut: ShortcutSetting,
) -> Result<(), String> {
    let previous = state
        .settings
        .lock()
        .map(|settings| settings.shortcut.clone())
        .map_err(|error| error.to_string())?;
    if let Err(error) = crate::capture::apply_shortcut(&shortcut) {
        // 新组合不可用时回退到上一次的可用设置。
        let _ = crate::capture::apply_shortcut(&previous);
        return Err(error);
    }
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.shortcut = shortcut;
        settings.clone()
    };
    store(&app, &next)
}

#[tauri::command]
pub fn save_capture_delay(
    app: AppHandle,
    state: State<'_, SettingsState>,
    delay: DelaySetting,
) -> Result<(), String> {
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.delay = DelaySetting {
            enabled: delay.enabled,
            seconds: delay.seconds.clamp(MIN_DELAY_SECONDS, MAX_DELAY_SECONDS),
        };
        settings.clone()
    };
    crate::capture::set_delay(next.delay.seconds);
    if let Err(error) = crate::status::refresh_capture_menu(&app, next.delay.seconds) {
        // 菜单刷新失败不应阻止设置生效，下次启动会重新读取。
        eprintln!("deskpulse: 刷新截图菜单失败：{error}");
    }
    store(&app, &next)
}

#[tauri::command]
pub fn save_capture_output(
    app: AppHandle,
    state: State<'_, SettingsState>,
    output: OutputSetting,
) -> Result<(), String> {
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.output = output.normalized();
        settings.clone()
    };
    store(&app, &next)?;
    log::info!(
        "保存截图输出偏好：目录={} 自动保存={} 自动复制={}",
        if next.output.directory.is_empty() {
            "<每次询问>"
        } else {
            &next.output.directory
        },
        next.output.auto_save,
        next.output.auto_copy
    );
    Ok(())
}

#[tauri::command]
pub fn save_trends_setting(
    app: AppHandle,
    state: State<'_, SettingsState>,
    trends: TrendsSetting,
) -> Result<(), String> {
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.trends = trends.normalized();
        settings.clone()
    };
    store(&app, &next)?;
    log::info!(
        "保存趋势提醒：标记={} 通知={} 阈值={} GB 窗口={} 天",
        next.trends.alert,
        next.trends.notify,
        next.trends.threshold_gb,
        next.trends.window_days
    );
    Ok(())
}

#[tauri::command]
pub fn save_status_alert(
    app: AppHandle,
    state: State<'_, SettingsState>,
    alert: StatusAlertSetting,
) -> Result<(), String> {
    let next = {
        let mut settings = state.settings.lock().map_err(|error| error.to_string())?;
        settings.status_alert = alert.normalized();
        settings.clone()
    };
    store(&app, &next)?;
    log::info!(
        "保存系统阈值提醒：开启={} 内存={}% 启动卷={}%",
        next.status_alert.enabled,
        next.status_alert.memory_percent,
        next.status_alert.disk_percent
    );
    Ok(())
}

/// 选一个保存目录；取消返回 None。
#[tauri::command]
pub async fn pick_save_directory(app: AppHandle) -> Result<Option<String>, String> {
    let (send, mut receive) = tauri::async_runtime::channel(1);
    app.dialog().file().pick_folder(move |path| {
        let _ = send.try_send(path);
    });
    let picked = receive.recv().await.flatten();
    Ok(picked
        .and_then(|path| path.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    use super::{
        CaptureSettings, OutputSetting, StatusAlertSetting, TrendsSetting, DEFAULT_TEMPLATE,
    };

    #[test]
    fn older_settings_files_gain_output_defaults() {
        let text = r#"{
            "shortcut": {"enabled": false, "code": "KeyP", "meta": true, "shift": false, "alt": false, "ctrl": false},
            "delay": {"enabled": true, "seconds": 42}
        }"#;
        let settings: CaptureSettings = serde_json::from_str(text).unwrap();
        assert!(!settings.shortcut.enabled);
        assert_eq!(settings.shortcut.code, "KeyP");
        // 缺失字段取默认值，延时被夹到上限。
        assert!(!settings.shots.enabled, "旧设置文件里截图历史默认关闭");
        let settings = settings.normalized();
        assert_eq!(settings.delay.seconds, 10);
        assert_eq!(settings.output.template, DEFAULT_TEMPLATE);
        assert!(settings.output.directory.is_empty());
        assert!(!settings.output.auto_save);
        assert!(!settings.output.auto_copy);
    }

    #[test]
    fn trend_threshold_and_window_are_clamped() {
        let setting = TrendsSetting {
            threshold_gb: 0,
            window_days: 12,
            ..TrendsSetting::default()
        }
        .normalized();
        assert_eq!(setting.threshold_gb, 1, "0 GB 夹到下限");
        assert_eq!(setting.window_days, 7, "只接受 7 与 30 天");

        let setting = TrendsSetting {
            threshold_gb: 9_999,
            window_days: 30,
            ..TrendsSetting::default()
        }
        .normalized();
        assert_eq!(setting.threshold_gb, 500);
        assert_eq!(setting.window_days, 30);
    }

    #[test]
    fn older_settings_files_without_trends_get_defaults() {
        let text = r#"{"shortcut":{"enabled":true,"code":"KeyX","meta":true,"shift":true,"alt":false,"ctrl":false}}"#;
        let settings = serde_json::from_str::<CaptureSettings>(text)
            .unwrap()
            .normalized();
        assert!(settings.trends.alert, "默认标记打开");
        assert!(!settings.trends.notify, "默认不发系统通知");
        assert_eq!(settings.trends.threshold_gb, 5);
        assert_eq!(settings.trends.window_days, 7);
    }

    #[test]
    fn older_settings_files_without_status_alert_get_defaults() {
        let text = r#"{"shortcut":{"enabled":true,"code":"KeyX","meta":true,"shift":true,"alt":false,"ctrl":false}}"#;
        let settings = serde_json::from_str::<CaptureSettings>(text)
            .unwrap()
            .normalized();
        assert!(!settings.status_alert.enabled, "默认不开启系统提醒");
        assert_eq!(settings.status_alert.memory_percent, 85);
        assert_eq!(settings.status_alert.disk_percent, 90);
    }

    #[test]
    fn status_alert_percent_is_clamped() {
        let low = StatusAlertSetting {
            enabled: true,
            memory_percent: 0,
            disk_percent: 0,
        }
        .normalized();
        assert_eq!(low.memory_percent, 10);
        assert_eq!(low.disk_percent, 10);

        let high = StatusAlertSetting {
            enabled: true,
            memory_percent: 999,
            disk_percent: 999,
        }
        .normalized();
        assert_eq!(high.memory_percent, 99);
        assert_eq!(high.disk_percent, 99);
    }

    #[test]
    fn empty_template_falls_back_to_default() {
        let output = OutputSetting {
            template: "   ".into(),
            ..OutputSetting::default()
        }
        .normalized();
        assert_eq!(output.template, DEFAULT_TEMPLATE);
    }
}
