import { isWindows } from './platform';
import { invoke } from './tauri';

export { isWindows };

export interface ShortcutSetting {
  enabled: boolean;
  code: string;
  meta: boolean;
  shift: boolean;
  alt: boolean;
  ctrl: boolean;
}

export interface DelaySetting {
  enabled: boolean;
  seconds: number;
}

/** 截图输出偏好：目录、文件名模板与保存后的动作。 */
export interface OutputSetting {
  /** 空字符串表示每次保存都弹对话框。 */
  directory: string;
  /** 支持 {date} 与 {time} 占位符。 */
  template: string;
  auto_copy: boolean;
  auto_save: boolean;
}

/** 应用趋势的提醒偏好；阈值按窗口期增量算，不是当前占用。 */
export interface TrendsSetting {
  alert: boolean;
  notify: boolean;
  threshold_gb: number;
  window_days: number;
}

/** 系统阈值提醒：内存或启动卷使用率越过阈值时发一条系统通知。 */
export interface StatusAlertSetting {
  enabled: boolean;
  /** 内存使用率阈值（百分比）。 */
  memory_percent: number;
  /** 启动卷使用率阈值（百分比）。 */
  disk_percent: number;
}

/** 截图历史：默认关闭，打开后每次保存、复制或贴图都记一条（最多 50 条）。 */
export interface ShotsSetting {
  enabled: boolean;
}

export interface CaptureSettings {
  shortcut: ShortcutSetting;
  delay: DelaySetting;
  output: OutputSetting;
  trends: TrendsSetting;
  status_alert: StatusAlertSetting;
  shots: ShotsSetting;
}

export const defaultShortcut: ShortcutSetting = {
  enabled: true,
  code: 'KeyX',
  meta: !isWindows,
  shift: true,
  alt: false,
  ctrl: isWindows,
};

export const defaultOutput: OutputSetting = {
  directory: '',
  template: 'DeskPulse-{date}-{time}',
  auto_copy: false,
  auto_save: false,
};

export const defaultTrends: TrendsSetting = {
  alert: true,
  notify: false,
  threshold_gb: 5,
  window_days: 7,
};

export const defaultStatusAlert: StatusAlertSetting = {
  enabled: false,
  memory_percent: 85,
  disk_percent: 90,
};

export const defaultShots: ShotsSetting = { enabled: false };

export const defaultSettings: CaptureSettings = {
  shortcut: defaultShortcut,
  delay: { enabled: false, seconds: 3 },
  output: defaultOutput,
  trends: defaultTrends,
  status_alert: defaultStatusAlert,
  shots: defaultShots,
};

/** 阈值与窗口的合法范围；后端 save_trends_setting 仍是最终校验方。 */
export const trendRange = { min: 1, max: 500 } as const;
export const trendWindows = [7, 30] as const;
/** 系统提醒阈值的合法范围；后端 save_status_alert 仍是最终校验方。 */
export const statusAlertRange = { min: 10, max: 99 } as const;

export const delayRange = { min: 1, max: 10 } as const;

/** 与 src-tauri/src/capture/mod.rs 的键码表保持一致，后端仍是最终校验方。 */
const supportedCodes = new Set<string>([
  'KeyA', 'KeyB', 'KeyC', 'KeyD', 'KeyE', 'KeyF', 'KeyG', 'KeyH', 'KeyI', 'KeyJ', 'KeyK', 'KeyL',
  'KeyM', 'KeyN', 'KeyO', 'KeyP', 'KeyQ', 'KeyR', 'KeyS', 'KeyT', 'KeyU', 'KeyV', 'KeyW', 'KeyX',
  'KeyY', 'KeyZ',
  'Digit0', 'Digit1', 'Digit2', 'Digit3', 'Digit4', 'Digit5', 'Digit6', 'Digit7', 'Digit8', 'Digit9',
  'F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9', 'F10', 'F11', 'F12',
  'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown',
  'Space', 'Tab', 'Enter', 'Escape',
  'Equal', 'Minus', 'BracketLeft', 'BracketRight', 'Backquote', 'Semicolon', 'Quote', 'Backslash',
  'Comma', 'Period', 'Slash',
]);

const keyNames: Record<string, string> = {
  Space: '空格',
  Tab: 'Tab',
  Enter: '↩',
  Escape: 'Esc',
  ArrowLeft: '←',
  ArrowRight: '→',
  ArrowUp: '↑',
  ArrowDown: '↓',
  Equal: '=',
  Minus: '-',
  BracketLeft: '[',
  BracketRight: ']',
  Backquote: '`',
  Semicolon: ';',
  Quote: "'",
  Backslash: '\\',
  Comma: ',',
  Period: '.',
  Slash: '/',
};

export function keyLabel(code: string): string {
  if (keyNames[code]) return keyNames[code];
  if (code.startsWith('Key')) return code.slice(3);
  if (code.startsWith('Digit')) return code.slice(5);
  return code;
}

export function isSupportedCode(code: string): boolean {
  return supportedCodes.has(code);
}

/** macOS 用符号顺序拼出 ⌘⇧X；Windows 用 Ctrl+Alt+Shift+Win 的写法。 */
export function shortcutLabel(shortcut: ShortcutSetting): string {
  if (!shortcut.enabled) return '已关闭';
  const modifiers = isWindows
    ? [shortcut.ctrl && 'Ctrl', shortcut.alt && 'Alt', shortcut.shift && 'Shift', shortcut.meta && 'Win']
    : [shortcut.meta && '⌘', shortcut.shift && '⇧', shortcut.alt && '⌥', shortcut.ctrl && '⌃'];
  const keys = [...modifiers.filter(Boolean), keyLabel(shortcut.code)];
  return keys.join(isWindows ? '+' : '');
}

export function isModifierKey(code: string): boolean {
  return /^(Meta|Shift|Alt|Control|CapsLock|Fn)/.test(code);
}

/** 录制提示里展示当前平台可用的修饰键。 */
export const modifierHint = isWindows ? 'Ctrl、Alt、Shift 或 Win' : '⌘、⇧、⌥ 或 ⌃';

function normalize(value: Partial<CaptureSettings> | null | undefined): CaptureSettings {
  const shortcut = { ...defaultShortcut, ...(value?.shortcut ?? {}) };
  const delay = { ...defaultSettings.delay, ...(value?.delay ?? {}) };
  const output = { ...defaultOutput, ...(value?.output ?? {}) };
  const trends = { ...defaultTrends, ...(value?.trends ?? {}) };
  const statusAlert = { ...defaultStatusAlert, ...(value?.status_alert ?? {}) };
  const percent = (raw: unknown, fallback: number) => Math.min(statusAlertRange.max,
    Math.max(statusAlertRange.min, Math.round(Number(raw)) || fallback));
  return {
    shortcut,
    delay: {
      enabled: !!delay.enabled,
      seconds: Math.min(delayRange.max, Math.max(delayRange.min, Number(delay.seconds) || defaultSettings.delay.seconds)),
    },
    output: {
      directory: typeof output.directory === 'string' ? output.directory : '',
      template: output.template?.trim() ? output.template : defaultOutput.template,
      auto_copy: !!output.auto_copy,
      auto_save: !!output.auto_save,
    },
    trends: {
      alert: trends.alert !== false,
      notify: !!trends.notify,
      threshold_gb: Math.min(trendRange.max, Math.max(trendRange.min,
        Math.round(Number(trends.threshold_gb)) || defaultTrends.threshold_gb)),
      window_days: Number(trends.window_days) === 30 ? 30 : defaultTrends.window_days,
    },
    status_alert: {
      enabled: !!statusAlert.enabled,
      memory_percent: percent(statusAlert.memory_percent, defaultStatusAlert.memory_percent),
      disk_percent: percent(statusAlert.disk_percent, defaultStatusAlert.disk_percent),
    },
    shots: { enabled: !!value?.shots?.enabled },
  };
}

export async function readCaptureSettings(): Promise<CaptureSettings> {
  try {
    return normalize(await invoke<CaptureSettings>('capture_settings'));
  } catch {
    return normalize(null);
  }
}

export async function saveShortcut(shortcut: ShortcutSetting): Promise<CaptureSettings> {
  await invoke('save_capture_shortcut', { shortcut });
  broadcast();
  return readCaptureSettings();
}

export async function saveDelay(delay: DelaySetting): Promise<CaptureSettings> {
  await invoke('save_capture_delay', { delay });
  broadcast();
  return readCaptureSettings();
}

export async function saveTrends(trends: TrendsSetting): Promise<CaptureSettings> {
  await invoke('save_trends_setting', { trends });
  broadcast();
  return readCaptureSettings();
}

export async function saveStatusAlert(alert: StatusAlertSetting): Promise<CaptureSettings> {
  await invoke('save_status_alert', { alert });
  broadcast();
  return readCaptureSettings();
}

export async function saveOutput(output: OutputSetting): Promise<CaptureSettings> {
  await invoke('save_capture_output', { output });
  broadcast();
  return readCaptureSettings();
}

export async function saveShots(shots: ShotsSetting): Promise<CaptureSettings> {
  await invoke('save_shots_setting', { shots });
  broadcast();
  return readCaptureSettings();
}

const revisionKey = 'disklens.capture-settings-rev';
const changeEvent = 'disklens-capture-settings';

/**
 * 通知所有窗口重新读取设置：别的窗口靠 storage 事件，同一个窗口靠自定义事件
 * （storage 事件只在其它文档里触发）。
 */
function broadcast(): void {
  localStorage.setItem(revisionKey, String(Date.now()));
  window.dispatchEvent(new Event(changeEvent));
}

export function onCaptureSettingsChange(reload: () => void): () => void {
  const onStorage = (event: StorageEvent) => {
    if (event.key === revisionKey || event.key === null) reload();
  };
  const onLocal = () => reload();
  window.addEventListener('storage', onStorage);
  window.addEventListener(changeEvent, onLocal);
  return () => {
    window.removeEventListener('storage', onStorage);
    window.removeEventListener(changeEvent, onLocal);
  };
}