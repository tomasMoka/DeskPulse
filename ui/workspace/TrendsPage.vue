<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { onCaptureSettingsChange } from '../shared/capture-settings';
import { size } from '../shared/format';
import { errorText, invoke, listen, type UnlistenFn } from '../shared/tauri';
import TrendDetail, { type TrendRow } from './TrendDetail.vue';
import './trends.css';

const props = defineProps<{ active: boolean }>();

interface TrendAlert {
  name: string;
  growth: number;
  window_days: number;
}

interface TrendReport {
  measured_at: number | null;
  days: number;
  measured_now: boolean;
  rows: TrendRow[];
  spark_dates: string[];
  alerts: TrendAlert[];
  skipped: number;
  truncated: boolean;
  elapsed_ms: number;
  note: string;
}

type SortField = 'week' | 'today' | 'month' | 'bytes' | 'name';
const sortOptions: [SortField, string][] = [
  ['week', '按 7 天增长'],
  ['today', '按今天增长'],
  ['month', '按 30 天增长'],
  ['bytes', '按当前占用'],
  ['name', '按名称'],
];
/** 表头列与排序字段的对应；表头点击与下拉选择共用同一个排序状态。 */
const columns: [SortField, string][] = [
  ['name', '应用'],
  ['bytes', '占用'],
  ['today', '今天'],
  ['week', '7 天'],
  ['month', '30 天'],
];

const report = ref<TrendReport | null>(null);
const busy = ref(false);
const cancelling = ref(false);
const status = ref('');
const filter = ref('');
const sort = ref<SortField>('week');
const ascending = ref(false);
/** 详情视图的应用名；为 null 时显示列表。 */
const selected = ref<string | null>(null);
const progress = ref('');

const rows = computed(() => {
  const needle = filter.value.trim().toLocaleLowerCase();
  const list = (report.value?.rows ?? []).filter(row =>
    !needle || row.name.toLocaleLowerCase().includes(needle));
  return [...list].sort((left, right) => {
    if (sort.value === 'name') {
      const byName = left.name.localeCompare(right.name, 'zh-CN');
      return (ascending.value ? byName : -byName) || right.bytes - left.bytes;
    }
    const field = sort.value;
    const leftValue = left[field];
    const rightValue = right[field];
    // 空值（没有基准）不管升降序都排在最后，避免它把有数据的行挤到看不见的位置。
    if (leftValue === null || rightValue === null) {
      if (leftValue === null && rightValue === null) return right.bytes - left.bytes;
      return leftValue === null ? 1 : -1;
    }
    return (ascending.value ? leftValue - rightValue : rightValue - leftValue)
      || right.bytes - left.bytes;
  });
});

/** 提示带：命中阈值的应用名与增量，最多列三个。 */
const alertSummary = computed(() => {
  const alerts = report.value?.alerts ?? [];
  if (!alerts.length) return '';
  const names = alerts.slice(0, 3).map(alert => alert.name + ' · ' + delta(alert.growth));
  const rest = alerts.length - names.length;
  const days = alerts[0]?.window_days ?? 7;
  return `${alerts.length} 个应用 ${days} 天增长超过阈值：${names.join('、')}${rest > 0 ? ` 等 ${rest} 个` : ''}`;
});

const total = computed(() => (report.value?.rows ?? []).reduce((sum, row) => sum + row.bytes, 0));
const measuredText = computed(() => {
  const at = report.value?.measured_at;
  if (!at) return '还没有采样';
  const date = new Date(at);
  const day = `${date.getMonth() + 1}-${date.getDate()}`;
  const clock = date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false });
  return `采样于 ${day} ${clock} · 已记录 ${report.value?.days ?? 0} 天`;
});

/** 详情视图要用整份报告里的原始行，搜索过滤不影响。 */
const selectedRow = computed(() =>
  (report.value?.rows ?? []).find(row => row.name === selected.value) ?? null);

/** 增量的显示：null 表示没有基准，正数带 +，负数用减号，绝对值按大小选单位。 */
function delta(value: number | null): string {
  if (value === null || !Number.isFinite(value)) return '—';
  if (Math.abs(value) < 512) return '0 B';
  return (value > 0 ? '+' : '−') + size(Math.abs(value));
}

function trendOf(value: number | null): 'up' | 'down' | 'flat' {
  if (value === null) return 'flat';
  if (value > 512) return 'up';
  if (value < -512) return 'down';
  return 'flat';
}

/** 把 30 天序列折成 SVG 折线；缺失日断开，避免用直线把没有数据的日子连起来。 */
function sparkLines(row: TrendRow): string[] {
  const values = row.spark;
  const known = values.filter((value): value is number => value !== null);
  if (known.length < 2) return [];
  const min = Math.min(...known);
  const max = Math.max(...known);
  const span = max - min || 1;
  const width = 96;
  const height = 22;
  const step = width / Math.max(1, values.length - 1);
  const lines: string[] = [];
  let current: string[] = [];
  for (const [index, value] of values.entries()) {
    if (value === null) {
      if (current.length) lines.push(current.join(' '));
      current = [];
      continue;
    }
    const x = index * step;
    const y = 2 + (height - 4) * (1 - (value - min) / span);
    current.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  }
  if (current.length) lines.push(current.join(' '));
  return lines;
}

/** 点表头：同一列切换升降序，换列时按「增量看降序、名称看升序」给默认方向。 */
function sortBy(field: SortField): void {
  ascending.value = sort.value === field ? !ascending.value : field === 'name';
  sort.value = field;
}

function openDetail(name: string): void {
  selected.value = name;
}

async function load(silent = false): Promise<void> {
  // 测量进行中不要拿旧快照盖掉进度；测量结束时自己会写回报告。
  if (busy.value) return;
  try {
    report.value = await invoke<TrendReport>('app_trends');
    if (!silent) status.value = report.value.note;
  } catch (reason) {
    if (!silent) status.value = errorText(reason);
  }
}

/** 在「现在量一次」（测量中时为「取消测量」）之间切换。 */
async function measureNow(): Promise<void> {
  if (cancelling.value) return;
  if (busy.value) {
    cancelling.value = true;
    progress.value = '正在取消测量…';
    try {
      await invoke('cancel_trends');
    } catch (reason) {
      cancelling.value = false;
      status.value = errorText(reason);
    }
    return;
  }
  busy.value = true;
  progress.value = '正在测量应用数据目录…';
  let measured: TrendReport | null = null;
  try {
    measured = await invoke<TrendReport>('measure_app_trends');
  } catch (reason) {
    status.value = errorText(reason);
  } finally {
    busy.value = false;
    cancelling.value = false;
    progress.value = '';
  }
  if (!measured) return;
  report.value = measured;
  status.value = measured.truncated
    ? '测量完成，部分目录达到条目上限，数字按已读到的部分计算'
    : '测量完成 · ' + measured.rows.length + ' 个应用';
  // 测量期间改过提醒阈值或窗口时，报告里的标记还是旧口径：按当前设置静默再读一次。
  void load(true);
}

/// 定位用趋势自己的命令：`reveal` 的守卫只认扫描会话里的路径，趋势页的目录永远过不去。
function reveal(path: string): void {
  void invoke('reveal_trend_path', { path }).catch(reason => {
    status.value = '定位失败：' + errorText(reason);
  });
}

let unlisten: UnlistenFn | undefined;
let stopSettingsWatch: (() => void) | undefined;
onMounted(async () => {
  unlisten = await listen<{ current: string; bytes: number }>('trends-progress', payload => {
    progress.value = '正在测量 ' + payload.current + ' · ' + size(payload.bytes);
  }).catch(() => undefined);
  // 阈值、窗口期与提醒开关改完后重读报告，让标记、提示带和行内高亮跟上。
  stopSettingsWatch = onCaptureSettingsChange(() => {
    if (props.active) void load();
  });
});

// 每次切回这一页都重读：后台采样落盘、设置改动或另一窗口测量后都能看到新数据。
watch(() => props.active, active => {
  if (active) void load();
}, { immediate: true });

onBeforeUnmount(() => {
  unlisten?.();
  stopSettingsWatch?.();
});
</script>

<template>
  <section v-show="active" id="trends" class="trends" aria-label="应用趋势">
    <header class="trends-header">
      <div>
        <h1>应用趋势</h1>
        <p>按应用数据目录统计占用，比较今天、7 天与 30 天的增量。只测量，不删除。</p>
      </div>
      <div class="trends-actions">
        <span id="trends-measured" class="trends-measured" role="status">{{ measuredText }}</span>
        <button id="trends-measure" class="primary" :disabled="cancelling" :aria-busy="busy" @click="measureNow">
          {{ cancelling ? '正在取消…' : busy ? '取消测量' : '现在量一次' }}
        </button>
        <select id="trends-sort" v-model="sort" aria-label="排序方式">
          <option v-for="[value, label] in sortOptions" :key="value" :value="value">{{ label }}</option>
        </select>
      </div>
    </header>

    <p v-if="alertSummary && !selectedRow" id="trends-alert" class="trends-alert" role="status">
      <span aria-hidden="true">▲</span> {{ alertSummary }}
    </p>

    <div v-if="!selectedRow" class="trends-toolbar">
      <input id="trends-search" v-model="filter" type="search" placeholder="搜索应用" aria-label="搜索应用">
      <span id="trends-total" class="trends-total">
        共 {{ report?.rows.length ?? 0 }} 个应用 · {{ size(total) }}
      </span>
      <span v-if="report?.truncated" class="trends-warn">部分目录达到条目上限</span>
    </div>

    <TrendDetail v-if="selectedRow" :row="selectedRow" :dates="report?.spark_dates ?? []"
      @back="selected = null" @reveal="reveal" />

    <div v-else id="trends-body" class="trends-body">
      <table v-if="rows.length">
        <thead>
          <tr>
            <th v-for="[field, label] in columns" :key="field" scope="col"
              :class="field === 'name' ? 'trends-name' : undefined"
              :aria-sort="sort === field ? (ascending ? 'ascending' : 'descending') : undefined">
              <button type="button" :data-sort="field" @click="sortBy(field)">{{ label }}</button>
            </th>
            <th scope="col" class="trends-spark">30 天走势</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="row in rows" :key="row.name">
            <tr class="trends-row" :data-alert="row.flagged || undefined" tabindex="0"
              :title="'查看 ' + row.name + ' 的趋势详情'"
              @click="openDetail(row.name)" @keydown.enter.prevent="openDetail(row.name)"
              @keydown.space.prevent="openDetail(row.name)">
              <td class="trends-name" :title="row.flagged ? '窗口期增长超过阈值' : undefined">
                <span class="trends-caret" aria-hidden="true">›</span>
                <span v-if="row.flagged" class="trends-flag" aria-hidden="true">▲</span>
                {{ row.name }}
              </td>
              <td class="trends-bytes">{{ size(row.bytes) }}</td>
              <td class="trends-delta" :data-trend="trendOf(row.today)">{{ delta(row.today) }}</td>
              <td class="trends-delta" :data-trend="trendOf(row.week)">{{ delta(row.week) }}</td>
              <td class="trends-delta" :data-trend="trendOf(row.month)">{{ delta(row.month) }}</td>
              <td class="trends-spark">
                <svg viewBox="0 0 96 22" role="img" :aria-label="row.name + ' 最近 30 天占用走势'">
                  <polyline v-for="(line, index) in sparkLines(row)" :key="index" :points="line"
                    fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"
                    stroke-linejoin="round" />
                </svg>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
      <div v-else class="trends-empty">
        <p v-if="!report">正在读取采样记录…</p>
        <p v-else-if="filter.trim()">没有匹配的应用。</p>
        <p v-else>还没有采样记录。</p>
        <button v-if="report && !filter.trim()" class="primary" :disabled="cancelling" @click="measureNow">
          {{ cancelling ? '正在取消…' : busy ? '取消测量' : '现在量一次' }}
        </button>
      </div>
    </div>

    <footer class="trends-footer">
      <span id="trends-status" role="status">{{ progress || status }}</span>
      <span v-if="report?.measured_now" class="trends-elapsed">本次测量用时 {{ report.elapsed_ms }} ms</span>
    </footer>
  </section>
</template>