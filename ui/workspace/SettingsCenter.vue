<script setup lang="ts">
import { relaunch } from '@tauri-apps/plugin-process';
import type { DownloadEvent } from '@tauri-apps/plugin-updater';
import { computed, onBeforeUnmount, ref } from 'vue';
import { version } from '../../package.json';
import { getHubSnapshot, stopHubService } from '../shared/device-hub/client';
import {
  defaultShortcut, delayRange, isModifierKey, isSupportedCode, keyLabel, modifierHint, readCaptureSettings,
  saveDelay, saveOutput, saveShots, saveShortcut, saveStatusAlert, saveTrends, shortcutLabel, statusAlertRange,
  trendRange, trendWindows,
  type CaptureSettings, type OutputSetting, type ShortcutSetting, type StatusAlertSetting,
  type TrendsSetting,
} from '../shared/capture-settings';
import { isMac } from '../shared/platform';
import { errorText, invoke } from '../shared/tauri';
import {
  changePalette, changeTheme, palettes, readPalette, readTheme,
  type Palette, type ThemePreference,
} from '../shared/theme';
import {
  checkForUpdate, checked, checking, dropUpdate, error as updateError, hasUpdate, native,
  releaseUpdate, update,
} from '../shared/updates';

/** 设置中心的分组；托盘「设置…」、齿轮按钮与 ⌘, / Ctrl+, 都落到这里。 */
type Pane = 'general' | 'theme' | 'capture' | 'alerts' | 'update';

type OpenOptions = { pane?: Pane; autoInstall?: boolean };

const emit = defineEmits<(event: 'capture') => void>();

const groups: { id: Pane; label: string }[] = [
  { id: 'general', label: '通用' },
  { id: 'theme', label: '主题' },
  { id: 'capture', label: '截图' },
  { id: 'alerts', label: '提醒' },
  { id: 'update', label: '更新' },
];
const appearances = [
  { value: 'system', label: '跟随系统' },
  { value: 'light', label: '浅色' },
  { value: 'dark', label: '深色' },
] as const;

const dialog = ref<HTMLDialogElement>();
const pane = ref<Pane>('general');
const settings = ref<CaptureSettings>({
  shortcut: { ...defaultShortcut },
  delay: { enabled: false, seconds: 3 },
  output: { directory: '', template: 'DeskPulse-{date}-{time}', auto_copy: false, auto_save: false },
  trends: { alert: true, notify: false, threshold_gb: 5, window_days: 7 },
  status_alert: { enabled: false, memory_percent: 85, disk_percent: 90 },
  shots: { enabled: false },
});
const threshold = ref(settings.value.trends.threshold_gb);
const memoryThreshold = ref(settings.value.status_alert.memory_percent);
const diskThreshold = ref(settings.value.status_alert.disk_percent);
const template = ref(settings.value.output.template);
const autostart = ref(false);
const autostartBusy = ref(false);
const delaySeconds = ref(3);
const recording = ref(false);
const busy = ref(false);
const message = ref('');
const palette = ref(readPalette());
const theme = ref(readTheme());
const phase = ref<'download' | 'install' | 'restart'>();
const installed = ref(false);
const received = ref(0);
const total = ref<number>();
const progress = computed(() => total.value ? Math.min(100, Math.floor(received.value / total.value * 100)) : undefined);
const shortcutText = isMac ? '⌘,' : 'Ctrl+,';

function sync(next: CaptureSettings): void {
  settings.value = next;
  threshold.value = next.trends.threshold_gb;
  memoryThreshold.value = next.status_alert.memory_percent;
  diskThreshold.value = next.status_alert.disk_percent;
  delaySeconds.value = next.delay.seconds;
  template.value = next.output.template;
}

/**
 * autoInstall 为真时（品牌图标红点的一键更新）发现更新就直接下载安装，
 * 否则只在新版本可用时等用户点「下载并安装」。面板已打开时不再重复 showModal。
 */
async function open(options: OpenOptions = {}): Promise<void> {
  pane.value = options.pane ?? 'general';
  if (dialog.value?.open) {
    if (options.autoInstall && update.value && !phase.value) void installUpdate();
    return;
  }
  message.value = '';
  recording.value = false;
  sync(await readCaptureSettings());
  palette.value = readPalette();
  theme.value = readTheme();
  void refreshAutostart();
  dialog.value?.showModal();
  if (!native || installed.value || phase.value) return;
  if (options.autoInstall) {
    if (update.value) {
      void installUpdate();
      return;
    }
    void checkForUpdate().then(() => {
      if (update.value) void installUpdate();
    });
  }
}

/** 自启状态以系统为准，每次打开面板现场查询。 */
async function refreshAutostart(): Promise<void> {
  try {
    autostart.value = await invoke<boolean>('autostart_enabled');
  } catch (reason) {
    autostart.value = false;
    announce('无法读取开机自启状态：' + errorText(reason));
  }
}

function announce(text: string): void {
  message.value = text;
}

function stopRecording(note = ''): void {
  recording.value = false;
  window.removeEventListener('keydown', captureKey, true);
  if (note) announce(note);
}

async function applyShortcut(next: ShortcutSetting): Promise<boolean> {
  busy.value = true;
  try {
    sync(await saveShortcut(next));
    announce('快捷键已更新为 ' + shortcutLabel(settings.value.shortcut));
    return true;
  } catch (reason) {
    announce(errorText(reason));
    return false;
  } finally {
    busy.value = false;
  }
}

function captureKey(event: KeyboardEvent): void {
  if (!recording.value) return;
  event.preventDefault();
  event.stopPropagation();
  if (event.repeat) return;
  if (event.code === 'Escape') {
    stopRecording('已取消更改');
    return;
  }
  if (!event.code) {
    announce('无法识别这个按键，请再按一次');
    return;
  }
  if (isModifierKey(event.code)) {
    announce('请再按一个字母、数字或功能键');
    return;
  }
  if (!isSupportedCode(event.code)) {
    announce('暂不支持 ' + keyLabel(event.code) + '，请换一个按键');
    return;
  }
  if (!event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    announce('快捷键至少需要搭配 ' + modifierHint);
    return;
  }
  const next: ShortcutSetting = {
    enabled: true,
    code: event.code,
    meta: event.metaKey,
    shift: event.shiftKey,
    alt: event.altKey,
    ctrl: event.ctrlKey,
  };
  void applyShortcut(next).then(ok => {
    if (ok) stopRecording();
  });
}

function startRecording(): void {
  if (recording.value) return;
  announce('请按下新的组合键，Esc 取消');
  recording.value = true;
  window.addEventListener('keydown', captureKey, true);
}

async function resetShortcut(): Promise<void> {
  stopRecording();
  await applyShortcut({ ...defaultShortcut });
}

async function toggleShortcut(): Promise<void> {
  stopRecording();
  await applyShortcut({ ...settings.value.shortcut, enabled: !settings.value.shortcut.enabled });
}

async function saveDelaySettings(next: { enabled: boolean; seconds: number }): Promise<void> {
  busy.value = true;
  try {
    sync(await saveDelay(next));
    announce('延时截图已设为 ' + settings.value.delay.seconds + ' 秒');
  } catch (reason) {
    announce(errorText(reason));
  } finally {
    busy.value = false;
  }
}

function toggleDelay(event: Event): void {
  const enabled = (event.target as HTMLInputElement).checked;
  void saveDelaySettings({ enabled, seconds: settings.value.delay.seconds });
}

function applyDelay(): void {
  const raw = Number(delaySeconds.value);
  const seconds = Math.min(delayRange.max, Math.max(delayRange.min, Number.isFinite(raw) ? Math.round(raw) : settings.value.delay.seconds));
  delaySeconds.value = seconds;
  void saveDelaySettings({ enabled: settings.value.delay.enabled, seconds });
}

async function saveOutputSettings(next: OutputSetting, note: string): Promise<void> {
  busy.value = true;
  try {
    sync(await saveOutput(next));
    announce(note);
  } catch (reason) {
    announce(errorText(reason));
  } finally {
    busy.value = false;
  }
}

async function pickDirectory(): Promise<void> {
  try {
    const picked = await invoke<string | null>('pick_save_directory');
    if (!picked) return;
    await saveOutputSettings({ ...settings.value.output, directory: picked }, '保存目录已设为 ' + picked);
  } catch (reason) {
    announce(errorText(reason));
  }
}

function clearDirectory(): void {
  void saveOutputSettings({ ...settings.value.output, directory: '' }, '保存目录已清除，保存时会询问位置');
}

function applyTemplate(): void {
  const value = template.value.trim() || 'DeskPulse-{date}-{time}';
  template.value = value;
  void saveOutputSettings({ ...settings.value.output, template: value }, '文件名模板已更新');
}

function toggleAutoSave(event: Event): void {
  const checked_ = (event.target as HTMLInputElement).checked;
  void saveOutputSettings({ ...settings.value.output, auto_save: checked_ },
    checked_ ? '目录已设置时直接保存' : '保存时会先询问位置');
}

function toggleAutoCopy(event: Event): void {
  const checked_ = (event.target as HTMLInputElement).checked;
  void saveOutputSettings({ ...settings.value.output, auto_copy: checked_ },
    checked_ ? '保存后会自动复制到剪贴板' : '保存后不再自动复制');
}

async function toggleShots(event: Event): Promise<void> {
  const enabled = (event.target as HTMLInputElement).checked;
  busy.value = true;
  try {
    sync(await saveShots({ enabled }));
    announce(enabled ? '已打开：之后的截图会留在「最近截图」里' : '已关闭：之后的截图不再记入最近截图');
  } catch (reason) {
    announce(errorText(reason));
  } finally {
    busy.value = false;
  }
}

async function saveTrendSettings(next: TrendsSetting, note: string): Promise<void> {
  busy.value = true;
  try {
    sync(await saveTrends(next));
    announce(note);
  } catch (reason) {
    announce(errorText(reason));
  } finally {
    busy.value = false;
  }
}

function toggleTrendAlert(event: Event): void {
  const wanted = (event.target as HTMLInputElement).checked;
  void saveTrendSettings({ ...settings.value.trends, alert: wanted },
    wanted ? '会在应用趋势页标记超过阈值的应用' : '不再标记异常增长');
}

function toggleTrendNotify(event: Event): void {
  const wanted = (event.target as HTMLInputElement).checked;
  void saveTrendSettings({ ...settings.value.trends, notify: wanted },
    wanted ? '异常增长时会发一次系统通知' : '不再发系统通知');
}

async function saveStatusAlertSetting(next: StatusAlertSetting, note: string): Promise<void> {
  busy.value = true;
  try {
    sync(await saveStatusAlert(next));
    announce(note);
  } catch (reason) {
    announce(errorText(reason));
  } finally {
    busy.value = false;
  }
}

function toggleStatusAlert(event: Event): void {
  const wanted = (event.target as HTMLInputElement).checked;
  void saveStatusAlertSetting({ ...settings.value.status_alert, enabled: wanted },
    wanted ? '内存或磁盘接近上限时会发系统通知' : '不再发系统状态通知');
}

function applyStatusAlert(): void {
  const clamp = (raw: number, fallback: number) => Math.min(statusAlertRange.max,
    Math.max(statusAlertRange.min, Number.isFinite(raw) ? Math.round(raw) : fallback));
  const memory = clamp(memoryThreshold.value, settings.value.status_alert.memory_percent);
  const disk = clamp(Number(diskThreshold.value), settings.value.status_alert.disk_percent);
  memoryThreshold.value = memory;
  diskThreshold.value = disk;
  void saveStatusAlertSetting({ ...settings.value.status_alert, memory_percent: memory, disk_percent: disk },
    '阈值已设为内存 ' + memory + '%、启动卷 ' + disk + '%');
}

function changeTrendWindow(event: Event): void {
  const days = Number((event.target as HTMLSelectElement).value) === 30 ? 30 : 7;
  void saveTrendSettings({ ...settings.value.trends, window_days: days }, '比较窗口已设为 ' + days + ' 天');
}

function applyThreshold(): void {
  const raw = Number(threshold.value);
  const gb = Math.min(trendRange.max, Math.max(trendRange.min,
    Number.isFinite(raw) ? Math.round(raw) : settings.value.trends.threshold_gb));
  threshold.value = gb;
  void saveTrendSettings({ ...settings.value.trends, threshold_gb: gb }, '阈值已设为 ' + gb + ' GB');
}

async function toggleAutostart(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement;
  const wanted = input.checked;
  autostartBusy.value = true;
  try {
    await invoke('set_autostart', { enabled: wanted });
    autostart.value = wanted;
    announce(wanted ? '已开启开机自启' : '已关闭开机自启');
  } catch (reason) {
    input.checked = !wanted;
    announce('设置开机自启失败：' + errorText(reason));
  } finally {
    autostartBusy.value = false;
  }
}

async function openLogs(): Promise<void> {
  try {
    await invoke('open_log_folder');
    announce('已在文件管理器中打开日志目录');
  } catch (reason) {
    announce('打开日志目录失败：' + errorText(reason));
  }
}

async function exportDiagnostics(): Promise<void> {
  try {
    const saved = await invoke<string | null>('export_diagnostics');
    announce(saved ? '诊断信息已保存：' + saved : '已取消导出');
  } catch (reason) {
    announce('导出失败：' + errorText(reason));
  }
}

function selectPalette(value: Palette): void {
  changePalette(value);
  palette.value = value;
  announce('配色已切换为「' + (palettes.find(option => option.id === value)?.label ?? value) + '」');
}

function selectTheme(value: ThemePreference): void {
  changeTheme(value);
  theme.value = value;
  announce('外观已设为' + (appearances.find(option => option.value === value)?.label ?? value));
}

/** 收起面板、等 WebView 画出桌面后再请求原生抓屏。 */
function startAreaCapture(): void {
  stopRecording();
  dialog.value?.close();
  emit('capture');
}

async function ensureSharingClosed() {
  const hub = await getHubSnapshot();
  if (hub.sharing || hub.service === 'upgrade_required') {
    throw new Error('请先在「互传」中关闭局域网互传及后台服务。');
  }
  return hub;
}

function onDownload(event: DownloadEvent) {
  if (event.event === 'Started') total.value = event.data.contentLength;
  if (event.event === 'Progress') received.value += event.data.chunkLength;
}

async function restart(): Promise<void> {
  phase.value = 'restart';
  try {
    await relaunch();
  } catch (reason) {
    updateError.value = `无法自动重启，请退出后重新打开 DeskPulse：${errorText(reason)}`;
    phase.value = undefined;
  }
}

async function installUpdate(): Promise<void> {
  if (!update.value || phase.value || checking.value) return;
  const candidate = update.value;
  updateError.value = '';
  total.value = undefined;
  received.value = 0;
  phase.value = 'download';
  try {
    await ensureSharingClosed();
    await candidate.download(onDownload, { timeout: 300_000 });
    phase.value = 'install';
    const hub = await ensureSharingClosed();
    if (hub.service === 'idle') await stopHubService();
    await candidate.install();
    installed.value = true;
    dropUpdate();
    releaseUpdate(candidate);
    await restart();
  } catch (reason) {
    updateError.value = `更新未安装：${errorText(reason)}`;
    phase.value = undefined;
    // A new check releases any package bytes retained by a failed installation.
    releaseUpdate(candidate);
    dropUpdate();
  }
}

/** 下载安装期间不允许 Esc 或遮罩点击关掉面板，避免流程中断在半途。 */
function onCancel(event: Event): void {
  if (phase.value) event.preventDefault();
  stopRecording();
}

onBeforeUnmount(() => stopRecording());

defineExpose({ open });
</script>

<template>
  <dialog ref="dialog" class="settings-center" aria-labelledby="settings-title" @cancel="onCancel">
    <form method="dialog">
      <header class="settings-head">
        <h2 id="settings-title">设置</h2>
        <button type="button" class="settings-close" aria-label="关闭设置" title="关闭" @click="dialog?.close()">×</button>
      </header>
      <div class="settings-body">
        <nav class="settings-nav" aria-label="设置分类">
          <button v-for="group in groups" :key="group.id" type="button" :data-pane="group.id"
            :aria-current="pane === group.id ? 'page' : undefined" @click="pane = group.id">
            <span>{{ group.label }}</span>
            <i v-if="group.id === 'update' && hasUpdate" class="settings-dot" aria-hidden="true"></i>
          </button>
        </nav>
        <div class="settings-pane">
          <section v-if="pane === 'general'" aria-labelledby="general-label">
            <h3 id="general-label">通用</h3>
            <label class="settings-toggle"><input id="autostart" type="checkbox" :checked="autostart"
              :disabled="autostartBusy" @change="toggleAutostart"> 开机时自动启动桌面脉搏</label>
            <div class="settings-row">
              <button type="button" id="open-logs" @click="openLogs">打开日志文件夹</button>
              <button type="button" id="export-diagnostics" @click="exportDiagnostics">导出诊断…</button>
            </div>
            <ul class="settings-entry-list" aria-label="设置入口">
              <li><span>快捷键</span><small>{{ shortcutText }} 打开这个面板</small></li>
              <li><span>主窗口</span><small>右上角齿轮按钮</small></li>
              <li><span>托盘菜单</span><small>设置…</small></li>
            </ul>
            <p class="settings-hint">诊断文件包含版本、平台、当前设置与最近日志，反馈问题时可直接附上。</p>
          </section>

          <section v-else-if="pane === 'theme'" aria-labelledby="theme-label">
            <h3 id="theme-label">主题</h3>
            <p class="settings-note">配色</p>
            <div class="palette-options" role="group" aria-label="配色">
              <button v-for="option in palettes" :key="option.id" type="button"
                :aria-pressed="palette === option.id" @click="selectPalette(option.id)">
                <span class="palette-sample" :data-palette="option.id" aria-hidden="true"><i></i><i></i><i></i></span>
                <span>{{ option.label }}</span>
              </button>
            </div>
            <p class="settings-note">外观</p>
            <div class="appearance-options" role="group" aria-label="外观">
              <button v-for="option in appearances" :key="option.value" type="button"
                :aria-pressed="theme === option.value" @click="selectTheme(option.value)">{{ option.label }}</button>
            </div>
            <p class="settings-hint">配色保存在本机，主窗口、状态弹窗、截图窗口与托盘图标会一起切换。</p>
          </section>

          <section v-else-if="pane === 'capture'" aria-labelledby="capture-label">
            <h3 id="capture-label">截图</h3>
            <div class="shortcut-row">
              <kbd id="shortcut-value" :data-recording="recording">{{ recording ? '请按下新的组合键…' : shortcutLabel(settings.shortcut) }}</kbd>
              <div class="shortcut-actions">
                <button v-if="!recording" type="button" id="shortcut-record" :disabled="busy" @click="startRecording">更改</button>
                <button v-else type="button" id="shortcut-cancel" @click="stopRecording('已取消更改')">取消</button>
                <button type="button" id="shortcut-reset" :disabled="busy" @click="resetShortcut">恢复默认</button>
                <button type="button" id="shortcut-toggle" :aria-pressed="settings.shortcut.enabled" :disabled="busy"
                  @click="toggleShortcut">{{ settings.shortcut.enabled ? '已启用' : '已关闭' }}</button>
              </div>
            </div>
            <p class="settings-hint">录制时直接按下新组合，需包含 {{ modifierHint }}；Esc 取消。组合被其他应用占用时会保留原来的快捷键。</p>

            <p class="settings-note">延时截图</p>
            <div class="settings-row">
              <label class="settings-toggle"><input id="delay-enabled" type="checkbox" :checked="settings.delay.enabled"
                :disabled="busy" @change="toggleDelay"> 截图工作台默认勾选延时</label>
              <label class="settings-inline">等待
                <input id="delay-seconds" v-model.number="delaySeconds" type="number" :min="delayRange.min"
                  :max="delayRange.max" step="1" :disabled="busy" @change="applyDelay">
                秒
              </label>
            </div>
            <p class="settings-hint">托盘「截图 → 延时截图」会等待同样的秒数，标题显示为「延时截图 · {{ settings.delay.seconds }} 秒」。</p>

            <p class="settings-note">保存与输出</p>
            <div class="settings-row">
              <code id="output-directory">{{ settings.output.directory || '每次保存时询问位置' }}</code>
              <button type="button" id="output-pick" :disabled="busy" @click="pickDirectory">选择目录…</button>
              <button v-if="settings.output.directory" type="button" id="output-clear" :disabled="busy" @click="clearDirectory">清除</button>
            </div>
            <label class="settings-field" for="output-template">文件名模板
              <input id="output-template" v-model="template" :disabled="busy" @change="applyTemplate">
            </label>
            <div class="settings-row">
              <label class="settings-toggle"><input id="output-auto-save" type="checkbox" :checked="settings.output.auto_save"
                :disabled="busy" @change="toggleAutoSave"> 目录已设置时直接保存</label>
              <label class="settings-toggle"><input id="output-auto-copy" type="checkbox" :checked="settings.output.auto_copy"
                :disabled="busy" @change="toggleAutoCopy"> 保存后复制到剪贴板</label>
            </div>
            <p class="settings-hint">模板支持 {date} 与 {time}，同名文件会自动追加 -2、-3，不会覆盖。</p>

            <p class="settings-note">截图历史</p>
            <div class="settings-row">
              <label class="settings-toggle"><input id="shots-enabled" type="checkbox" :checked="settings.shots.enabled"
                :disabled="busy" @change="toggleShots"> 保留最近截图（最多 50 张）</label>
            </div>
            <p class="settings-hint">打开后，每次保存、复制或贴图都会在主窗口「最近截图」页留一份原图与缩略图，只存在本机；关闭后不再记新截图，已有记录仍可查看。</p>

            <p class="settings-note">入口</p>
            <ul class="settings-entry-list" aria-label="截图入口">
              <li><span>全局快捷键</span><small>{{ settings.shortcut.enabled ? shortcutLabel(settings.shortcut) + ' 直接进入区域选区' : '已关闭，可用下面这些入口' }}</small></li>
              <li><span>托盘菜单</span><small>截图 → 区域截图 · 延时截图 · 截图工作台</small></li>
              <li><span>状态弹窗</span><small>顶部「截图」按钮</small></li>
              <li><span>本面板</span><small><button type="button" id="capture-now" @click="startAreaCapture">立即区域截图</button></small></li>
              <li><span>截图工作台</span><small>区域、系统框选、窗口、主屏幕、导入图片与延时</small></li>
            </ul>
          </section>

          <section v-else-if="pane === 'alerts'" aria-labelledby="alerts-label">
            <h3 id="alerts-label">提醒</h3>
            <div class="settings-row">
              <label class="settings-toggle"><input id="trends-alert" type="checkbox" :checked="settings.trends.alert"
                :disabled="busy" @change="toggleTrendAlert"> 标记增长过快的应用</label>
              <label class="settings-inline">窗口
                <select id="trends-window" :value="settings.trends.window_days" :disabled="busy" @change="changeTrendWindow">
                  <option v-for="days in trendWindows" :key="days" :value="days">{{ days }} 天</option>
                </select>
              </label>
              <label class="settings-inline">阈值
                <input id="trends-threshold" v-model.number="threshold" type="number" :min="trendRange.min"
                  :max="trendRange.max" step="1" :disabled="busy || !settings.trends.alert" @change="applyThreshold">
                GB
              </label>
            </div>
            <label class="settings-toggle"><input id="trends-notify" type="checkbox" :checked="settings.trends.notify"
              :disabled="busy || !settings.trends.alert" @change="toggleTrendNotify"> 同时发系统通知（每天最多一次）</label>
            <p class="settings-hint">
              按应用数据目录统计占用，涨过阈值才提醒；减少不提醒，没有可比基准的新应用也不提醒。
              Windows 开发版通知的标题会显示为 PowerShell，安装版正常。
            </p>
            <h3 class="settings-section">系统状态</h3>
            <label class="settings-toggle"><input id="status-alert" type="checkbox"
              :checked="settings.status_alert.enabled" :disabled="busy" @change="toggleStatusAlert">
              内存或启动卷接近上限时发系统通知</label>
            <div class="settings-row">
              <label class="settings-inline">内存使用率超过
                <input id="status-memory" v-model.number="memoryThreshold" type="number" :min="statusAlertRange.min"
                  :max="statusAlertRange.max" step="1" :disabled="busy || !settings.status_alert.enabled"
                  @change="applyStatusAlert"> %
              </label>
              <label class="settings-inline">启动卷使用率超过
                <input id="status-disk" v-model.number="diskThreshold" type="number" :min="statusAlertRange.min"
                  :max="statusAlertRange.max" step="1" :disabled="busy || !settings.status_alert.enabled"
                  @change="applyStatusAlert"> %
              </label>
            </div>
            <p class="settings-hint">
              后台每分钟看一次内存与启动卷占用，越过阈值才发系统通知；同一项 30 分钟内最多一条。
            </p>
          </section>

          <section v-else aria-labelledby="update-label">
            <h3 id="update-label">更新</h3>
            <p class="settings-note">当前版本 v{{ version }}</p>
            <div aria-live="polite">
              <p v-if="phase === 'restart'">更新已安装，正在重启…</p>
              <p v-else-if="phase === 'install'">正在安装已验证的更新…</p>
              <template v-else-if="phase === 'download'">
                <p>正在下载并验证更新<span v-if="progress !== undefined"> {{ progress }}%</span>…</p>
                <progress aria-label="下载进度" :value="progress" max="100"></progress>
              </template>
              <p v-else-if="checking">正在检查更新…</p>
              <p v-else-if="installed">更新已安装，重启后生效。</p>
              <p v-else-if="update">发现新版本 <strong>v{{ update.version }}</strong>，安装后将重启 DeskPulse。</p>
              <p v-else-if="checked && !updateError">已是最新版本。</p>
              <p v-if="updateError" class="settings-error">{{ updateError }}</p>
            </div>
            <p v-if="update?.body && !phase" class="settings-notes">{{ update.body }}</p>
            <div class="settings-row">
              <button v-if="installed" type="button" class="primary" :disabled="!!phase" @click="restart">重新启动</button>
              <button v-else-if="update" type="button" class="primary" :disabled="checking || !!phase"
                @click="installUpdate">下载并安装</button>
              <button v-else type="button" :disabled="checking || !!phase" @click="checkForUpdate">检查更新</button>
            </div>
            <p class="settings-hint">有新版本时主窗口品牌图标会出现红点，点一下即开始下载安装；托盘提示也会显示「有新版本」。</p>
          </section>
        </div>
      </div>
      <footer class="settings-foot">
        <p id="settings-status" class="settings-status" role="status">{{ message }}</p>
        <menu><button class="primary" :disabled="!!phase">完成</button></menu>
      </footer>
    </form>
  </dialog>
</template>

<style scoped>
.settings-center {
  width: min(760px, 94vw); max-height: calc(100vh - 32px); padding: 0; overflow: hidden;
  border-radius: calc(var(--panel-radius) + 2px);
}
.settings-center form { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; max-height: inherit; overflow: hidden; }
.settings-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 16px 18px 12px; border-bottom: 1px solid var(--line); }
.settings-head h2 { margin: 0; font-size: var(--text-lg); }
.settings-close { min-width: var(--control-h-sm); min-height: var(--control-h-sm); padding: 0; font-size: var(--text-md); line-height: 1; }
.settings-body { display: grid; grid-template-columns: 168px minmax(0, 1fr); min-height: min(56vh, 430px); min-width: 0; }
.settings-nav { display: grid; align-content: start; gap: 2px; padding: 10px 8px; border-right: 1px solid var(--line); background: var(--sidebar); }
.settings-nav button { display: flex; align-items: center; justify-content: space-between; gap: 6px; min-height: var(--control-h); padding: 0 var(--control-pad-x-sm); border-color: transparent; background: transparent; color: var(--muted); text-align: start; }
.settings-nav button:hover:not(:disabled) { background: var(--selected); filter: none; }
.settings-nav button[aria-current="page"] { color: var(--accent); background: var(--selected); border-color: var(--accent-line); }
.settings-dot { width: 7px; height: 7px; flex: none; border-radius: 50%; background: var(--danger-dot, #e0533f); }
.settings-pane { min-height: 0; overflow: auto; padding: 14px 18px 16px; }
.settings-pane h3 { margin: 0 0 10px; color: var(--muted); font-size: var(--text-sm); }
.settings-pane h3.settings-section { margin-top: 16px; }
.settings-note { margin: 14px 0 7px; color: var(--muted); font-size: var(--text-sm); }
.settings-pane > section > .settings-note:first-of-type { margin-top: 0; }
.settings-hint { margin: 7px 0 0; color: var(--muted); font-size: var(--text-xs); }
.settings-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-top: 8px; }
.settings-toggle, .settings-inline { display: inline-flex; align-items: center; gap: 6px; color: var(--muted); font-size: var(--text-sm); }
.settings-inline input, .settings-inline select {
  min-height: var(--control-h-sm); padding: 0 7px; border: 1px solid var(--line); border-radius: var(--control-radius-sm);
  background: var(--input); color: inherit; font: inherit; font-size: var(--control-font-sm);
}
.settings-inline input { width: 62px; }
.settings-field { display: block; margin-top: 10px; color: var(--muted); font-size: var(--text-sm); }
.settings-field input {
  display: block; width: 100%; margin-top: 5px; min-height: var(--control-h); padding: 0 10px;
  border: 1px solid var(--line); border-radius: var(--control-radius); background: var(--input);
  color: inherit; font: inherit; font-size: var(--control-font);
}
.settings-row code {
  flex: 1; min-width: 160px; min-height: var(--control-h-sm); display: flex; align-items: center; padding: 0 9px;
  border: 1px solid var(--line); border-radius: var(--control-radius-sm); background: var(--input);
  font-size: var(--text-xs); overflow-wrap: anywhere;
}
.shortcut-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.shortcut-row kbd {
  min-width: 92px; min-height: var(--control-h); display: inline-flex; align-items: center; justify-content: center;
  padding: 0 10px; border: 1px solid var(--line); border-radius: var(--control-radius);
  background: var(--input); font: 600 var(--text-md) ui-monospace, SFMono-Regular, Menlo, monospace; text-align: center;
}
.shortcut-row kbd[data-recording="true"] { color: var(--accent); border-color: var(--accent-line); }
.shortcut-actions { display: flex; gap: 6px; flex-wrap: wrap; }
.shortcut-actions button { min-height: var(--control-h-sm); padding: 0 var(--control-pad-x-sm); font-size: var(--control-font-sm); }
.shortcut-actions button[aria-pressed="true"] { color: var(--accent); border-color: var(--accent-line); background: var(--selected); }
.settings-entry-list { display: grid; gap: 6px; margin: 8px 0 0; padding: 0; list-style: none; }
.settings-entry-list li { display: flex; align-items: center; justify-content: space-between; gap: 12px; font-size: var(--text-sm); }
.settings-entry-list small { color: var(--muted); text-align: right; }
.settings-entry-list button { min-height: var(--control-h-xs); padding: 0 var(--control-pad-x-sm); font-size: var(--control-font-sm); }
.palette-options, .appearance-options { display: grid; gap: 8px; }
.palette-options { grid-template-columns: repeat(2, minmax(0, 1fr)); }
.appearance-options { grid-template-columns: repeat(3, minmax(0, 1fr)); }
.palette-options button { display: flex; align-items: center; gap: 8px; }
.palette-options button[aria-pressed="true"], .appearance-options button[aria-pressed="true"] {
  color: var(--accent); border-color: var(--accent-line); background: var(--selected);
}
.palette-sample { display: grid; grid-template-columns: repeat(3, 1fr); width: 36px; height: 16px; overflow: hidden; flex: none; border: 1px solid var(--line); border-radius: 4px; }
.palette-sample i:nth-child(1) { background: var(--page); }
.palette-sample i:nth-child(2) { background: var(--tile-1); }
.palette-sample i:nth-child(3) { background: var(--accent); }
.settings-error { color: var(--danger-text); }
.settings-notes { white-space: pre-wrap; overflow: auto; max-height: min(160px, 28vh); padding: 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--input); }
progress { width: 100%; accent-color: var(--accent); }
.settings-foot { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 18px 14px; border-top: 1px solid var(--line); }
.settings-status { min-height: 18px; margin: 0; flex: 1; font-size: var(--text-sm); color: var(--muted); }
.settings-foot menu { margin: 0; }
@media (max-width: 720px) {
  .settings-center { width: min(94vw, 560px); }
  .settings-body { grid-template-columns: 1fr; grid-template-rows: auto minmax(0, 1fr); }
  .settings-nav { grid-auto-flow: column; justify-content: start; overflow: auto; border-right: 0; border-bottom: 1px solid var(--line); }
  .settings-nav button { padding-inline: var(--control-pad-x-sm); }
}
</style>