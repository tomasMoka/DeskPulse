<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import StatusCards from '../shared/StatusCards.vue';
import { size, percent } from '../shared/format';
import { errorText, invoke } from '../shared/tauri';
import { useStatus } from '../shared/useStatus';
import type { ProcessSample } from '../shared/telemetry';
import './dashboard.css';

const props = defineProps<{ active: boolean }>();
const { sample, pending, paused, lastSample, error, refresh, togglePause } = useStatus(() => props.active);
type SortField = 'name' | 'memory' | 'cpu' | 'pid';
const headers: [SortField, string][] = [['name', '名称'], ['memory', '内存'], ['cpu', 'CPU'], ['pid', 'PID']];
const sort = ref<SortField>('memory');
const ascending = ref(false);
const search = ref('');
const page = ref(0);
const pageSize = ref(1);
const tableArea = ref<HTMLElement>();

/** 忽略名单只存在本机浏览器里，按进程名匹配。 */
const IGNORED_KEY = 'disklens.ignored-processes';
function readIgnored(): string[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(IGNORED_KEY) || '[]');
    return Array.isArray(raw) ? raw.filter((name): name is string => typeof name === 'string') : [];
  } catch {
    return [];
  }
}
const ignored = ref<string[]>(readIgnored());
const menu = ref<{ process: ProcessSample; x: number; y: number }>();
const quitDialog = ref<HTMLDialogElement>();
const quitting = ref<ProcessSample>();
const note = ref('');

const filtered = computed(() => {
  const filter = search.value.trim().toLocaleLowerCase();
  const hidden = new Set(ignored.value);
  return (sample.value?.processes || [])
    .filter(process => !hidden.has(process.name))
    .filter(process => !filter ||
      process.name.toLocaleLowerCase().includes(filter) || String(process.pid).includes(filter))
    .sort((left, right) => {
      const field = sort.value;
      const order = field === 'name' ? left.name.localeCompare(right.name) : left[field] - right[field];
      return (ascending.value ? order : -order) || left.pid - right.pid;
    });
});
const pages = computed(() => Math.max(1, Math.ceil(filtered.value.length / pageSize.value)));
const visible = computed(() => filtered.value.slice(page.value * pageSize.value, (page.value + 1) * pageSize.value));
const live = computed(() => {
  if (error.value) return error.value;
  const label = paused.value ? '已暂停' : lastSample.value ? '实时采样' : '等待采样';
  return lastSample.value ? label + ' · ' + new Date(lastSample.value).toLocaleTimeString('zh-CN', { hour12: false }) : label;
});

function sortBy(field: SortField): void {
  ascending.value = sort.value === field ? !ascending.value : field === 'name' || field === 'pid';
  sort.value = field;
  page.value = 0;
  closeMenu();
}
watch(search, () => { page.value = 0; closeMenu(); });
watch(page, () => closeMenu());
watch(pages, value => { page.value = Math.min(page.value, value - 1); });

function closeMenu(): void {
  menu.value = undefined;
}

function openMenu(process: ProcessSample, event: MouseEvent): void {
  const x = Math.max(4, Math.min(event.clientX, window.innerWidth - 168));
  const y = Math.max(4, Math.min(event.clientY, window.innerHeight - 160));
  menu.value = { process, x, y };
}

async function copyPid(process: ProcessSample): Promise<void> {
  closeMenu();
  try {
    // 走原生剪贴板：浏览器的 navigator.clipboard 在 WebView 里会弹出权限提示。
    await invoke('copy_plain_text', { text: String(process.pid) });
    note.value = '已复制 PID ' + process.pid;
  } catch (reason) {
    note.value = errorText(reason);
  }
}

async function reveal(process: ProcessSample): Promise<void> {
  closeMenu();
  try {
    await invoke('reveal_process', { pid: process.pid });
    note.value = '已在文件管理器中显示 ' + process.name;
  } catch (reason) {
    note.value = errorText(reason);
  }
}

function ignore(process: ProcessSample): void {
  closeMenu();
  if (!ignored.value.includes(process.name)) {
    ignored.value = [...ignored.value, process.name];
    try { localStorage.setItem(IGNORED_KEY, JSON.stringify(ignored.value)); } catch { /* 存储不可用时只在本页生效 */ }
  }
  note.value = '已忽略 ' + process.name + ' · 点「显示已忽略的应用」恢复';
}

function restoreIgnored(): void {
  ignored.value = [];
  try { localStorage.removeItem(IGNORED_KEY); } catch { /* 存储不可用时只在本页生效 */ }
  note.value = '已恢复被忽略的应用';
}

function askQuit(process: ProcessSample): void {
  closeMenu();
  quitting.value = process;
  if (quitDialog.value) {
    quitDialog.value.returnValue = 'cancel';
    quitDialog.value.showModal();
  }
}

async function finishQuit(): Promise<void> {
  const process = quitting.value;
  quitting.value = undefined;
  const answer = quitDialog.value?.returnValue;
  if (!process || (answer !== 'term' && answer !== 'force')) return;
  const force = answer === 'force';
  try {
    await invoke('quit_process', { pid: process.pid, force });
    note.value = force
      ? '已强制结束 ' + process.name + '（PID ' + process.pid + '）'
      : '已请求 ' + process.name + ' 退出（PID ' + process.pid + '）';
  } catch (reason) {
    note.value = errorText(reason);
  }
}

function onWindowClick(): void {
  closeMenu();
}
function onWindowKey(event: KeyboardEvent): void {
  if (event.key === 'Escape') closeMenu();
}

let observer: ResizeObserver;
onMounted(() => {
  observer = new ResizeObserver(() => {
    const area = tableArea.value;
    if (!area?.clientHeight) return;
    const rowHeight = parseFloat(getComputedStyle(area).getPropertyValue('--process-row-height')) || 24;
    const head = area.querySelector('thead')?.offsetHeight || rowHeight;
    const next = Math.max(1, Math.floor((area.clientHeight - head) / rowHeight));
    if (next !== pageSize.value) {
      page.value = Math.floor(page.value * pageSize.value / next);
      pageSize.value = next;
    }
  });
  if (tableArea.value) observer.observe(tableArea.value);
  window.addEventListener('click', onWindowClick);
  window.addEventListener('keydown', onWindowKey);
});
onBeforeUnmount(() => {
  observer?.disconnect();
  window.removeEventListener('click', onWindowClick);
  window.removeEventListener('keydown', onWindowKey);
});
</script>

<template>
  <section v-show="active" id="dashboard" class="dashboard" aria-label="系统状态">
    <header class="dashboard-header">
      <div><h1>系统状态</h1><p id="dashboard-device">{{ [sample?.cpu_name, sample?.model].filter(Boolean).join(' · ') }}</p></div>
      <div class="dashboard-live-row">
        <span id="dashboard-live" class="dashboard-live" role="status" :data-live="!!lastSample && !paused && !error">{{ live }}</span>
        <button id="dashboard-pause" :aria-pressed="paused" @click="togglePause">{{ paused ? '继续采样' : '暂停' }}</button>
        <button id="dashboard-refresh" :disabled="pending" @click="refresh()">刷新</button>
      </div>
    </header>
    <StatusCards id="dashboard-metrics" :sample="sample" />
    <section class="dashboard-processes" aria-label="进程监控">
      <header class="process-header">
        <div>
          <h2>高占用进程</h2>
          <span id="process-count">{{ search.trim() ? filtered.length + ' / ' : '' }}{{ sample?.processes.length ?? 0 }} 个</span>
          <span class="process-hint">右键进程可结束、定位、复制 PID 或忽略</span>
        </div>
        <input id="process-search" v-model="search" type="search" placeholder="搜索名称或 PID" aria-label="搜索进程">
      </header>
      <div id="process-table-area" ref="tableArea" class="process-table-area">
        <table>
          <thead><tr><th v-for="[field, label] in headers" :key="field" scope="col" :data-sort-column="field"
            :aria-sort="sort === field ? (ascending ? 'ascending' : 'descending') : undefined">
            <button :data-sort="field" @click="sortBy(field)">{{ label }}</button>
          </th></tr></thead>
          <tbody id="dashboard-processes">
            <tr v-for="process in visible" :key="process.pid" @contextmenu.prevent="openMenu(process, $event)">
              <td :title="process.name">{{ process.name }}</td>
              <td>{{ size(process.memory) }}</td>
              <td><div class="process-cpu"><span class="metric-meter" aria-hidden="true"><i :style="{ width: Math.min(100, Math.max(0, process.cpu)) + '%' }"></i></span>{{ percent(process.cpu) }}</div></td>
              <td>{{ process.pid ?? '—' }}</td>
            </tr>
            <tr v-if="!visible.length"><td colspan="4">{{ sample ? '没有匹配的进程' : '等待采样' }}</td></tr>
          </tbody>
        </table>
      </div>
      <footer class="process-pages">
        <span id="process-note" class="process-note" role="status">{{ note }}</span>
        <button v-if="ignored.length" id="process-restore" type="button" @click="restoreIgnored">
          显示已忽略的 {{ ignored.length }} 个应用
        </button>
        <button id="process-prev" :disabled="page === 0" aria-label="上一页" @click="page--">‹</button>
        <span id="process-page" aria-live="polite">{{ page + 1 }} / {{ pages }}</span>
        <button id="process-next" :disabled="page + 1 >= pages" aria-label="下一页" @click="page++">›</button>
      </footer>
    </section>
    <div v-if="menu" id="process-menu" class="process-menu" role="menu"
      :style="{ left: menu.x + 'px', top: menu.y + 'px' }" @click.stop @contextmenu.prevent>
      <button type="button" role="menuitem" @click="askQuit(menu.process)">结束进程…</button>
      <button type="button" role="menuitem" @click="reveal(menu.process)">在文件夹中显示</button>
      <button type="button" role="menuitem" @click="copyPid(menu.process)">复制 PID</button>
      <button type="button" role="menuitem" @click="ignore(menu.process)">忽略此应用</button>
    </div>
    <dialog id="process-quit" ref="quitDialog" aria-labelledby="process-quit-title" @close="finishQuit">
      <form method="dialog">
        <h2 id="process-quit-title">结束进程？</h2>
        <p v-if="quitting">{{ quitting.name }}（PID {{ quitting.pid }}）· 内存 {{ size(quitting.memory) }}。未保存的数据会丢失。</p>
        <p>「正常退出」先请进程自行关闭；没有响应时再改用「强制结束」。</p>
        <menu>
          <button value="cancel" autofocus>取消</button>
          <button value="term">正常退出</button>
          <button value="force" class="danger">强制结束</button>
        </menu>
      </form>
    </dialog>
  </section>
</template>