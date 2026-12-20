<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import DashboardPage from './DashboardPage.vue';
import CleanupDialog from './CleanupDialog.vue';
import SettingsCenter from './SettingsCenter.vue';
import ShotsPage from './ShotsPage.vue';
import TransferPage from './transfer/TransferPage.vue';
import TrendsPage from './TrendsPage.vue';
import BrandMark from '../shared/BrandMark.vue';
import { number, size } from '../shared/format';
import { fileManagerName, isMac, trashName } from '../shared/platform';
import { readTheme, syncNativeTheme } from '../shared/theme';
import { errorText, invoke, listen, type UnlistenFn } from '../shared/tauri';
import { hasUpdate, startUpdateWatch, updateVersion } from '../shared/updates';
import { buildTreemap, cacheBlockReason, completenessNote, incomplete, totalOf,
  type ArtifactProgress, type ArtifactReport, type BatchCleanupResult, type CacheApp, type CleanupOutcome,
  type CleanupPlan, type CleanupProgress, type Entry, type LargeFile, type LargeFileList, type PlanItem,
  type ScanFinished, type ScanOptions, type ScanProgress, type ScanReport, type ScanView, type TypeShare }
  from './storage';

type Page = 'disk' | 'caches' | 'dashboard' | 'trends' | 'shots' | 'transfer';
/** 磁盘页的四种视图：面积图、大文件、类型构成、构建产物（只读）。 */
type View = 'map' | 'large' | 'types' | 'artifacts';

const page = ref<Page>('disk');
const cancelling = ref(false);
const scanning = ref(false);
/** 正在运行的扫描类型；磁盘扫描与缓存扫描共用一个后端会话。 */
const runningKind = ref<'disk' | 'caches' | null>(null);
const scanToken = ref(0);
const scanDirectories = ref(0);
const scanFiles = ref(0);
const scanBytes = ref(0);
const scanCurrent = ref('');
const scanElapsed = ref(0);
const scanOutcome = ref<ScanFinished['outcome'] | null>(null);
const finishedToken = ref(0);
const relatedBusy = ref(false);
/** 清理是独立会话，只锁住清理入口，不再禁用页面交互。 */
const cleaning = ref(false);
const cleanMoved = ref(0);
const options = ref<ScanOptions>({ thresholds: [], default_threshold: 0, categories: [] });
const viewsBusy = ref(false);
const largeConfirm = ref<HTMLDialogElement>();
/** 清理会话类型，决定呼吸圆点归属哪个导航项。 */
const cleanupKind = ref<'caches' | 'large' | null>(null);
/** 构建产物盘点：独立只读会话，与磁盘、缓存扫描互不影响。 */
const artifactReport = ref<ArtifactReport>();
const artifactBusy = ref(false);
const artifactProgress = ref<ArtifactProgress>();
const artifactError = ref('');

const cached = computed(() => page.value === 'caches');
const diskVisible = computed(() => page.value === 'disk' || page.value === 'caches');

/**
 * 磁盘分析页与应用清理页各自持有一份显示状态，切换页面只切换当前槽；
 * 后台任务按任务类型写入对应槽，结果不会因用户停留在别的页面而丢失。
 */
interface PageState {
  hasScan: boolean;
  location: string | null;
  rootPath: string | null;
  indexStale: boolean;
  status: string;
  error: string;
  allRows: Entry[];
  apps: CacheApp[];
  filter: string;
  stack: string[];
  selected: number;
  aggregateSelected: boolean;
  scanWasCache: boolean;
  threshold: number;
  largeFiles: LargeFileList | null;
  typeShares: TypeShare[];
  largeSelected: string[];
  largePlan: CleanupPlan | null;
  cachePage: number;
  view: View;
  relatedScope: Entry | undefined;
}
function newPageState(): PageState {
  return {
    hasScan: false, location: null, rootPath: null, indexStale: false,
    status: '可双击文件夹进入下一层', error: '', allRows: [], apps: [],
    filter: '', stack: [], selected: -1, aggregateSelected: false, scanWasCache: false,
    threshold: 0, largeFiles: null, typeShares: [], largeSelected: [], largePlan: null,
    cachePage: 0, view: 'map', relatedScope: undefined,
  };
}
const diskState = ref<PageState>(newPageState());
const cachesState = ref<PageState>(newPageState());
/** 盘点结果涉及的项目数量。 */
const artifactProjects = computed(() => new Set(artifactReport.value?.items.map(item => item.project) ?? []).size);

/** 当前页的显示状态槽：渲染与页面内交互只读这个槽。 */
const slot = computed(() => cached.value ? cachesState.value : diskState.value);
/** 按任务类型取目标槽：后台任务写入结果时不受当前停留页面影响。 */
const slotFor = (caches: boolean): PageState => caches ? cachesState.value : diskState.value;

/** 下列别名让模板与页面内交互沿用原字段名，实际读写的是当前页的槽。 */
function field<K extends keyof PageState>(key: K) {
  return computed<PageState[K]>({
    get: () => slot.value[key],
    set: value => { slot.value[key] = value; },
  });
}
const view = field('view');
const hasScan = field('hasScan');
const location = field('location');
const rootPath = field('rootPath');
const indexStale = field('indexStale');
const status = field('status');
const error = field('error');
const allRows = field('allRows');
const apps = field('apps');
const filter = field('filter');
const stack = field('stack');
const selected = field('selected');
const aggregateSelected = field('aggregateSelected');
const scanWasCache = field('scanWasCache');
const threshold = field('threshold');
const largeFiles = field('largeFiles');
const typeShares = field('typeShares');
const largeSelected = field('largeSelected');
const largePlan = field('largePlan');
const cachePage = field('cachePage');
const relatedScope = field('relatedScope');

/** 当前运行的扫描是否就是本页展示的那一类；磁盘页不显示缓存扫描的进度，反之亦然。 */
const scanMatchesPage = computed(() => runningKind.value !== null &&
  (runningKind.value === 'caches') === cached.value);
/** 运行指示只挂在所属导航项上：磁盘扫描点亮「磁盘分析」，缓存扫描与清理点亮「应用清理」。 */
const scanNav = computed<Page | null>(() => {
  if (cleaning.value) return cleanupKind.value === 'large' ? 'disk' : 'caches';
  if (!scanning.value) return null;
  return runningKind.value === 'caches' ? 'caches' : 'disk';
});
/** 不可删除的大文件及原因（由后端守卫判定）。 */
const largeBlocked = computed(() => {
  const map = new Map<string, string>();
  for (const item of largePlan.value?.blocked ?? []) {
    map.set(item.path, item.blocked || '不可删除');
  }
  return map;
});
const largeDeletable = computed(() => largePlan.value?.items ?? []);
const largeSelectedItems = computed<PlanItem[]>(() =>
  largeDeletable.value.filter(item => largeSelected.value.includes(item.path)));
/** 磁盘页控件是否禁用：相关缓存预览或扫描正在进行。清理不占用这里。 */
const diskBusy = computed(() => relatedBusy.value || scanning.value);
const rows = computed(() => {
  if (cached.value && !scanWasCache.value) return [];
  return scanWasCache.value && filter.value
    ? allRows.value.filter(row => row.app === filter.value) : allRows.value;
});
const filters = computed(() => [
  { name: '', candidates: scanWasCache.value ? allRows.value.length : 0 }, ...apps.value,
]);
/** 只显示检测到缓存的条目；当前筛选始终保留，避免选中项被隐藏后无处取消。 */
const visibleFilters = computed(() => filters.value.filter(app =>
  !app.name || app.candidates > 0 || app.name === filter.value));
/** 一个应用都没有检测到缓存时不显示筛选条。 */
const filterVisible = computed(() => cached.value &&
  (!!filter.value || apps.value.some(app => app.candidates > 0)));
const total = computed(() => totalOf(rows.value));
const active = computed(() => rows.value[selected.value]);
const relatedDirectory = computed(() => page.value === 'disk' && !aggregateSelected.value && active.value?.directory
  ? active.value : undefined);
const activeCacheBlock = computed(() => active.value ? cacheBlockReason(active.value) : '');
const pageSize = ref(1);
const pageCount = computed(() => Math.max(1, Math.ceil(rows.value.length / pageSize.value)));
const entries = ref<HTMLElement>();
const map = ref<HTMLElement>();
const confirmation = ref<HTMLDialogElement>();
const confirmed = ref<Entry>();
const cleanupDialog = ref<InstanceType<typeof CleanupDialog>>();
const mapWidth = ref(0);
const mapHeight = ref(0);
const tiles = computed(() => buildTreemap(rows.value, filter.value, mapWidth.value, mapHeight.value));
const displayed = computed(() => {
  const start = cached.value ? cachePage.value * pageSize.value : 0;
  const end = cached.value ? start + pageSize.value : rows.value.length;
  return rows.value.slice(start, end).map((row, offset) => ({ row, index: start + offset }));
});
const incompleteRows = computed(() => rows.value.filter(row => incomplete(row)).length);
const emptyText = computed(() => {
  if (error.value) return error.value;
  // 应用清理页在本次启动还没扫过缓存时，给出显式的开始方式而不是「未发现缓存」。
  if (cached.value && !scanWasCache.value) {
    return scanning.value ? '磁盘扫描进行中，结束后点「重新扫描」开始扫描应用缓存' : '点「重新扫描」开始扫描应用缓存';
  }
  if (scanning.value) return '正在扫描…';
  if (!hasScan.value) return '选择文件夹以生成面积图';
  if (view.value === 'large') return '没有超过阈值的文件';
  if (view.value === 'types') return '本次扫描没有可统计的文件';
  if (cached.value) return (filter.value ? filter.value + ' · ' : '') + '未发现可预览的缓存';
  return '没有可显示的项目';
});
const scanCounts = computed(() => number(scanDirectories.value) + ' 个目录 · ' +
  number(scanFiles.value) + ' 个文件 · ' + size(scanBytes.value, 2));
const scanElapsedText = computed(() => '已用时 ' + Math.round(scanElapsed.value / 1000) + ' 秒');
const locationText = computed(() => {
  if (cached.value) return '应用缓存预览';
  if (view.value === 'large') return '大文件 · 超过 ' + size(threshold.value, 0);
  if (view.value === 'types') return '类型构成';
  return location.value || (hasScan.value ? '个人目录' : '选择一个文件夹');
});
const staleNote = computed(() => indexStale.value ? '索引已失效，请重新扫描' : '');

function resetScanProgress(): void {
  scanDirectories.value = 0;
  scanFiles.value = 0;
  scanBytes.value = 0;
  scanCurrent.value = '';
  scanElapsed.value = 0;
}

/** 应用一次进度快照。计数由后端节流推送，前端不做额外轮询。 */
function applyProgress(payload: ScanProgress): void {
  const starting = !scanning.value;
  const target = slotFor(payload.kind === 'caches');
  scanning.value = true;
  runningKind.value = payload.kind;
  target.hasScan = true;
  scanToken.value = payload.token;
  scanDirectories.value = payload.directories;
  scanFiles.value = payload.files;
  scanBytes.value = payload.bytes;
  scanCurrent.value = payload.current;
  scanElapsed.value = payload.elapsed_ms;
  if (starting) target.status = payload.phase === 'aggregating' ? '正在汇总…' : '正在扫描…';
}

/** 应用终态。同一个 token 只生效一次，避免重复推送把界面状态来回覆盖。 */
function applyFinished(payload: ScanFinished): void {
  if (payload.token < finishedToken.value) return;
  if (payload.token === finishedToken.value && finishedToken.value !== 0) return;
  const target = slotFor(payload.kind === 'caches');
  finishedToken.value = payload.token;
  scanToken.value = payload.token;
  scanOutcome.value = payload.outcome;
  scanning.value = false;
  runningKind.value = null;
  if (payload.outcome === 'cancelled') {
    target.error = '';
    target.status = '扫描已取消';
    return;
  }
  if (payload.outcome === 'failed') {
    target.error = payload.message || '扫描失败';
    target.status = target.error;
    return;
  }
  if (!target.allRows.length) target.status = '扫描已完成 · 重新扫描可查看结果';
}

/** 读取后端快照。有扫描在跑时返回 true 并转入观察态，由事件负责收尾。 */
async function reconcileScan(): Promise<boolean> {
  try {
    const snapshot = await invoke<ScanProgress | null>('scan_progress');
    if (!snapshot) {
      scanning.value = false;
      runningKind.value = null;
      return false;
    }
    applyProgress(snapshot);
    return true;
  } catch (reason) {
    status.value = errorText(reason);
    return false;
  }
}

/** 清理进度只用来维护导航圆点与状态文案，界面主体不受影响。 */
function applyCleanupProgress(payload: CleanupProgress): void {
  cleaning.value = true;
  cleanupKind.value = payload.kind;
  cleanMoved.value = payload.moved;
  if (payload.current) {
    const target = payload.kind === 'large' ? diskState.value : cachesState.value;
    target.status = (payload.kind === 'large' ? '正在删除大文件 · ' : '正在清理 · ') + payload.current;
  }
}

function applyCleanupFinished(payload: CleanupOutcome): void {
  cleaning.value = false;
  cleanupKind.value = null;
  cleanMoved.value = payload.moved;
  const target = payload.kind === 'large' ? diskState.value : cachesState.value;
  target.status = payload.outcome === 'failed'
    ? (payload.message || '清理失败')
    : '已移入' + trashName + ' ' + payload.moved + ' 项 · 可恢复 ' + size(payload.trashed_bytes, 2) +
      (payload.failed ? ' · 跳过 ' + payload.failed + ' 项' : ' · 清空后释放');
  // 清理会改变磁盘内容，磁盘页索引随之后端已标记失效；另一页的显示不受影响。
  diskState.value.indexStale = true;
  if (payload.kind === 'large') {
    diskState.value.largeSelected = [];
    diskState.value.largeFiles = null;
    if (page.value === 'disk' && diskState.value.view === 'large') void loadLargeFiles();
  }
}

/**
 * 先订阅再取快照：订阅在前，快照与事件之间不会漏掉终态。
 * 返回值表示是否已有一个扫描在跑，调用方据此决定要不要发起启动扫描。
 */
async function subscribeScan(): Promise<boolean> {
  try {
    const [progress, finished, cleanupProgress, cleanupFinished, artifactProgressListener] = await Promise.all([
      listen<ScanProgress>('scan-progress', applyProgress),
      listen<ScanFinished>('scan-finished', applyFinished),
      listen<CleanupProgress>('cleanup-progress', applyCleanupProgress),
      listen<CleanupOutcome>('cleanup-finished', applyCleanupFinished),
      listen<ArtifactProgress>('artifact-progress', applyArtifactProgress),
    ]);
    if (unmounted) {
      progress();
      finished();
      cleanupProgress();
      cleanupFinished();
      artifactProgressListener();
      return false;
    }
    unlisteners.push(progress, finished, cleanupProgress, cleanupFinished, artifactProgressListener);
    const running = await reconcileScan();
    try {
      const snapshot = await invoke<CleanupProgress | null>('cleanup_progress');
      if (snapshot) applyCleanupProgress(snapshot);
    } catch { /* 快照失败不影响扫描状态 */ }
    return running;
  } catch (reason) {
    status.value = errorText(reason);
    return false;
  }
}

function cacheStatus(prefix = '', target: PageState = slot.value): void {
  const incompleteCount = target.allRows.filter(row => incomplete(row)).length;
  target.status = prefix + target.allRows.length + ' 个候选缓存 · ' +
    (target.filter || target.apps.length + ' 类应用及工具') +
    (incompleteCount ? ' · ' + incompleteCount + ' 项扫描不完整' : '');
}

/** 用索引中的一层更新列表，不发起新的遍历。 */
function applyView(next: ScanView): void {
  location.value = next.path;
  allRows.value = next.rows;
  apps.value = [];
  selected.value = -1;
  aggregateSelected.value = false;
  cachePage.value = 0;
  const skipped = next.skipped + next.rows.reduce((sum, row) => sum + row.skipped, 0);
  status.value = next.rows.length + ' 项 · ' + size(next.size, 2) +
    (skipped ? ' · 跳过 ' + skipped + ' 项' : '') +
    (next.completeness !== 'complete' ? ' · 大小约为估算值' : '');
}

async function loadChildren(path: string): Promise<void> {
  if (scanning.value || diskBusy.value) return;
  if (indexStale.value) {
    status.value = staleNote.value;
    return;
  }
  error.value = '';
  try {
    const next = await invoke<ScanView>('scan_children', { token: scanToken.value, path });
    applyView(next);
  } catch (reason) {
    error.value = errorText(reason);
    status.value = error.value;
  }
}

async function loadLargeFiles(): Promise<void> {
  if (viewsBusy.value) return;
  viewsBusy.value = true;
  error.value = '';
  try {
    largeFiles.value = await invoke<LargeFileList>('scan_large_files',
      { token: scanToken.value, threshold: threshold.value });
    status.value = largeFiles.value.items.length + ' 个超过 ' + size(threshold.value, 0) + ' 的文件' +
      (largeFiles.value.omitted ? ' · 另有 ' + largeFiles.value.omitted + ' 个未列出' : '');
    largeSelected.value = [];
    await loadLargePlan();
  } catch (reason) {
    error.value = errorText(reason);
    status.value = error.value;
  } finally {
    viewsBusy.value = false;
  }
}

async function loadTypes(): Promise<void> {
  if (viewsBusy.value) return;
  viewsBusy.value = true;
  error.value = '';
  try {
    typeShares.value = await invoke<TypeShare[]>('scan_type_breakdown', { token: scanToken.value });
    status.value = typeShares.value.length ? '按七类统计文件构成' : '没有可统计的文件';
  } catch (reason) {
    error.value = errorText(reason);
    status.value = error.value;
  } finally {
    viewsBusy.value = false;
  }
}

async function switchView(mode: View): Promise<void> {
  if (view.value === mode || cached.value) return;
  view.value = mode;
  selected.value = -1;
  if (mode === 'large' && !largeFiles.value) await loadLargeFiles();
  else if (mode === 'types' && !typeShares.value.length) await loadTypes();
}

/** 只读盘点构建产物：不写文件、不进入清理计划。 */
async function scanArtifacts(): Promise<void> {
  if (artifactBusy.value) return;
  artifactBusy.value = true;
  artifactError.value = '';
  artifactProgress.value = undefined;
  try {
    artifactReport.value = await invoke<ArtifactReport>('scan_artifacts', { path: location.value });
  } catch (reason) {
    artifactError.value = errorText(reason);
  } finally {
    artifactBusy.value = false;
    artifactProgress.value = undefined;
  }
}

async function cancelArtifacts(): Promise<void> {
  try { await invoke('cancel_artifacts'); } catch { /* 取消失败时保持原状态 */ }
}

function applyArtifactProgress(payload: ArtifactProgress): void {
  if (!artifactBusy.value) return;
  artifactProgress.value = payload;
}

/** 最后活动时间转成「N 天前」这样的相对描述；未知时明确写未知。 */
function artifactAge(at: number | null): string {
  if (!at) return '未知';
  const diff = Math.max(0, Date.now() - at);
  const day = 86400000;
  if (diff >= day) return Math.floor(diff / day) + ' 天前';
  if (diff >= 3600000) return Math.floor(diff / 3600000) + ' 小时前';
  if (diff >= 60000) return Math.floor(diff / 60000) + ' 分钟前';
  return '刚刚';
}

async function changeThreshold(value: number): Promise<void> {
  threshold.value = value;
  largeFiles.value = null;
  largeSelected.value = [];
  await loadLargeFiles();
}

/** 后端守卫判定每个大文件是否可删，结果缓存为计划，供逐行显示原因。 */
async function loadLargePlan(): Promise<void> {
  if (!largeFiles.value?.items.length) return;
  try {
    largePlan.value = await invoke<CleanupPlan>('plan_large_files', {
      paths: largeFiles.value.items.map(item => item.path),
    });
  } catch (reason) {
    status.value = errorText(reason);
  }
}

function toggleLargeFile(path: string, blocked: boolean): void {
  if (blocked || cleaning.value) return;
  const next = largeSelected.value.includes(path)
    ? largeSelected.value.filter(item => item !== path)
    : [...largeSelected.value, path];
  largeSelected.value = next;
}

function toggleAllLargeFiles(): void {
  if (cleaning.value) return;
  const selectable = largeDeletable.value.map(item => item.path);
  const allSelected = selectable.length > 0 && selectable.every(path => largeSelected.value.includes(path));
  largeSelected.value = allSelected ? [] : selectable;
}

/** 删除前先刷新一次守卫计划，确保勾选的项仍可删，再展示逐项确认。 */
async function askLargeDelete(): Promise<void> {
  if (cleaning.value || !largeSelected.value.length || !largeConfirm.value) return;
  status.value = '正在准备删除计划…';
  await loadLargePlan();
  const stillValid = largeDeletable.value.filter(item => largeSelected.value.includes(item.path));
  if (!stillValid.length) {
    status.value = '所选文件都无法删除，请重新选择';
    return;
  }
  largeConfirm.value.returnValue = 'cancel';
  largeConfirm.value.showModal();
}

async function confirmLargeDelete(): Promise<void> {
  if (largeConfirm.value?.returnValue !== 'delete') return;
  const paths = largeDeletable.value
    .filter(item => largeSelected.value.includes(item.path))
    .map(item => item.path);
  if (!paths.length) return;
  cleaning.value = true;
  cleanupKind.value = 'large';
  diskState.value.status = '正在删除大文件…';
  try {
    const result = await invoke<BatchCleanupResult>('delete_large_files', { paths });
    const moved = new Set(result.moved);
    diskState.value.largeFiles = diskState.value.largeFiles
      ? { ...diskState.value.largeFiles, items: diskState.value.largeFiles.items.filter(item => !moved.has(item.path)) }
      : null;
    diskState.value.largeSelected = [];
    diskState.value.status = result.moved.length
      ? '已移入' + trashName + ' ' + result.moved.length + ' 项 · 可恢复 ' + size(result.trashed_bytes, 2) + ' · 重新扫描可更新磁盘图'
      : '未删除任何文件';
    diskState.value.indexStale = true;
  } catch (reason) {
    diskState.value.status = errorText(reason);
  } finally {
    cleaning.value = false;
    cleanupKind.value = null;
  }
}

/** 发起一次完整扫描：只在启动、重扫与选择文件夹时发生。 */
async function scan(path: string | null, caches: boolean, prefix = ''): Promise<void> {
  if (scanning.value && (await reconcileScan())) return;
  const target = slotFor(caches);
  cancelling.value = false;
  target.hasScan = true;
  target.scanWasCache = caches;
  target.indexStale = false;
  target.error = '';
  target.allRows = [];
  target.apps = [];
  target.largeFiles = null;
  target.largePlan = null;
  target.largeSelected = [];
  target.typeShares = [];
  target.view = 'map';
  target.selected = -1;
  target.aggregateSelected = false;
  target.cachePage = 0;
  target.stack = [];
  target.status = prefix + '正在扫描…';
  resetScanProgress();
  scanOutcome.value = null;
  scanning.value = true;
  runningKind.value = caches ? 'caches' : 'disk';
  try {
    const report = await invoke<ScanReport>('scan_folder', { path, caches });
    if (cancelling.value) throw new Error('扫描已取消');
    target.location = report.path;
    target.rootPath = report.path;
    target.allRows = report.rows;
    target.apps = report.cache_apps || [];
    if (caches) cacheStatus(prefix, target);
    else {
      const skipped = report.skipped + report.rows.reduce((sum, row) => sum + row.skipped, 0);
      target.status = prefix + report.rows.length + ' 项 · ' + size(totalOf(report.rows), 2) +
        (skipped ? ' · 跳过 ' + skipped + ' 项' : '');
    }
  } catch (reason) {
    if (errorText(reason) === 'scan-in-progress') {
      // 后端已有扫描在运行：转为观察者，由 scan-finished 收尾。
      target.status = prefix + '正在扫描…';
      await reconcileScan();
      return;
    }
    if (errorText(reason) === 'cleanup-in-progress') {
      target.error = '清理正在进行，请稍候再扫描';
      target.status = target.error;
      scanning.value = false;
      runningKind.value = null;
      return;
    }
    target.error = cancelling.value ? '扫描已取消' : errorText(reason);
    target.status = prefix + target.error;
    scanning.value = false;
    runningKind.value = null;
  } finally {
    cancelling.value = false;
  }
}

function resetDiskHistory(): void {
  // 选择文件夹会切到磁盘页，直接清磁盘槽，避免此时别名仍指向缓存页。
  diskState.value.stack = [];
  diskState.value.filter = '';
}

function switchPage(mode: Page): void {
  if (mode === page.value) return;
  page.value = mode;
  // 页面切换只改变展示位置，任何情况下都不发起扫描；
  // 有扫描在后台运行时只补齐可能漏掉的进度。
  if ((mode === 'disk' || mode === 'caches') && scanning.value) void reconcileScan();
}

function updateFilter(name: string): void {
  filter.value = name;
  selected.value = -1;
  cachePage.value = 0;
  cacheStatus();
}

function changePage(delta: number): void {
  cachePage.value += delta;
  selected.value = -1;
}

async function select(index: number, aggregate = false): Promise<void> {
  selected.value = index;
  aggregateSelected.value = aggregate;
  if (cached.value) {
    cachePage.value = Math.floor(index / pageSize.value);
  } else {
    await nextTick();
    entries.value?.querySelector('[data-row="' + index + '"]')?.scrollIntoView({ block: 'nearest' });
  }
}

async function previewRelated(directory: Entry): Promise<void> {
  if (diskBusy.value || page.value !== 'disk') return;
  const previousStatus = status.value;
  relatedBusy.value = true;
  cancelling.value = false;
  status.value = '正在查找相关缓存…';
  try {
    const report = await invoke<ScanReport>('scan_related_caches', { path: directory.path });
    if (cancelling.value) throw new Error('扫描已取消');
    status.value = previousStatus;
    if (page.value === 'disk') {
      relatedScope.value = directory;
      cleanupDialog.value?.open(report.rows, directory.title, directory.path);
    }
  } catch (reason) {
    status.value = cancelling.value ? '扫描已取消' : errorText(reason);
  } finally {
    relatedBusy.value = false;
    cancelling.value = false;
  }
}

function openCacheCleanup(): void {
  relatedScope.value = undefined;
  cleanupDialog.value?.open(rows.value, filter.value);
}

function rescanCleanup(moved: boolean): void {
  if (!relatedScope.value) void scan(null, true);
  else if (moved) void scan(location.value, false);
  else void previewRelated(relatedScope.value);
}

async function command(name: string, args?: Record<string, unknown>): Promise<void> {
  try { await invoke(name, args); }
  catch (reason) { status.value = errorText(reason); }
}

async function choose(): Promise<void> {
  try {
    const path = await invoke<string | null>('plugin:dialog|open', { options: { directory: true, multiple: false } });
    if (!path) return;
    resetDiskHistory();
    page.value = 'disk';
    await scan(path, false);
  } catch (reason) { status.value = errorText(reason); }
}

/** 进入下一层：读索引，未展开时后端只补全这一层。 */
async function enter(index: number): Promise<void> {
  const row = rows.value[index];
  if (!row || diskBusy.value || view.value !== 'map') return;
  if (!cached.value && row.directory) {
    if (location.value) stack.value.push(location.value);
    await loadChildren(row.path);
  } else void command('reveal', { path: row.path });
}

async function back(): Promise<void> {
  if (indexStale.value) {
    status.value = staleNote.value;
    return;
  }
  const path = stack.value.pop();
  const target = path ?? rootPath.value;
  if (target) await loadChildren(target);
}

function askTrash(): void {
  if (!active.value || activeCacheBlock.value || diskBusy.value || cleaning.value || !confirmation.value) return;
  confirmed.value = active.value;
  confirmation.value.returnValue = 'cancel';
  confirmation.value.showModal();
}

async function finishTrash(): Promise<void> {
  const row = confirmed.value;
  confirmed.value = undefined;
  if (confirmation.value?.returnValue !== 'trash' || !row || diskBusy.value) return;
  status.value = '正在移入' + trashName + '…';
  try {
    const trashed = await invoke<number>('trash_cache', { path: row.path });
    await scan(null, true, row.title + ' 已移入' + trashName + ' · 可恢复 ' + size(trashed, 2) + ' · ');
  } catch (reason) {
    status.value = errorText(reason);
  }
}

/** 清理走独立会话，结果回来后再更新对应页面的状态槽。 */
async function applyCleanup(paths: string[]): Promise<BatchCleanupResult> {
  const related = page.value === 'disk' && !!relatedScope.value;
  if (diskBusy.value || (!cached.value && !related)) throw new Error('请先完成应用缓存扫描');
  const target = related ? diskState.value : cachesState.value;
  cleaning.value = true;
  target.status = '正在清理…';
  try {
    const result = await invoke<BatchCleanupResult>('start_cleanup', { paths });
    if (related) {
      diskState.value.indexStale = true;
      target.status = result.moved.length
        ? '已移入' + trashName + ' ' + result.moved.length + ' 项 · 可恢复 ' + size(result.trashed_bytes, 2) + ' · 重新扫描可更新磁盘图'
        : '未移动任何项目';
      return result;
    }
    const moved = new Set(result.moved);
    const removedByApp = new Map<string, number>();
    target.allRows = target.allRows.filter(row => {
      if (!moved.has(row.path)) return true;
      if (row.app) removedByApp.set(row.app, (removedByApp.get(row.app) ?? 0) + 1);
      return false;
    });
    target.apps = target.apps.map(app => ({ ...app, candidates: app.candidates - (removedByApp.get(app.name) ?? 0) }));
    target.selected = -1;
    target.cachePage = 0;
    cacheStatus('已移入' + trashName + ' ' + result.moved.length + ' 项 · 可恢复 ' + size(result.trashed_bytes, 2) + ' · ', target);
    return result;
  } catch (reason) {
    target.status = errorText(reason);
    throw reason;
  } finally {
    cleaning.value = false;
  }
}

const nativeTools = ref(false);
const settingsCenter = ref<InstanceType<typeof SettingsCenter>>();
const captureErrorDialog = ref<HTMLDialogElement>();
const captureError = ref('');

const openDashboard = () => switchPage('dashboard');
/** 托盘「设置…」、齿轮按钮与 ⌘, / Ctrl+, 都打开同一个设置中心，默认落在「通用」。 */
const openSettings = (pane: 'general' | 'theme' | 'capture' | 'alerts' | 'update' = 'general') =>
  void settingsCenter.value?.open({ pane });
const openTrends = () => switchPage('trends');
/** 托盘「最近截图…」派发这个事件。 */
const openShots = () => switchPage('shots');
const openTheme = () => void settingsCenter.value?.open({ pane: 'theme' });
/** 品牌图标红点的一键更新：打开「更新」分组并自动下载安装。 */
const openUpdate = () => void settingsCenter.value?.open({ pane: 'update', autoInstall: true });
/** 事件监听器不能把 Event 当成分组参数传进去，单独转一手。 */
const openSettingsEvent = () => openSettings();

/** 设置面板的键盘入口：macOS ⌘,、Windows Ctrl+,。录制组合键时对话框在捕获阶段先拦住按键，不会和这里抢。 */
const settingsShortcut = isMac ? '⌘,' : 'Ctrl+,';
function openSettingsByKeyboard(event: KeyboardEvent): void {
  if (event.code !== 'Comma' || event.repeat || event.altKey || event.shiftKey) return;
  if (isMac ? !event.metaKey : !event.ctrlKey) return;
  event.preventDefault();
  openSettings();
}

async function captureFromSettings(): Promise<void> {
  // 让 WebView 先绘制收起菜单后的画面，再请求原生截图。
  await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  try {
    await invoke('start_capture_overlay', { delayed: false });
  } catch (reason) {
    captureError.value = errorText(reason);
    captureErrorDialog.value?.showModal();
  }
}

let observer: ResizeObserver;
let unmounted = false;
const unlisteners: UnlistenFn[] = [];
onMounted(() => {
  syncNativeTheme(readTheme());
  startUpdateWatch();
  void invoke<boolean>('has_native_tools').then(value => { nativeTools.value = value; }).catch(() => {});
  void invoke<ScanOptions>('scan_options').then(value => {
    options.value = value;
    if (!diskState.value.threshold) diskState.value.threshold = value.default_threshold;
  }).catch(() => {});
  window.addEventListener('disklens-open-status', openDashboard);
  window.addEventListener('disklens-open-settings', openSettingsEvent);
  // 托盘「应用趋势…」与点通知都派发这个事件。
  window.addEventListener('disklens-open-trends', openTrends);
  window.addEventListener('disklens-open-shots', openShots);
  window.addEventListener('disklens-open-theme', openTheme);
  window.addEventListener('disklens-open-update', openUpdate);
  window.addEventListener('keydown', openSettingsByKeyboard);
  // 启动即扫描个人目录；已有扫描在跑时只接管观察，不重复发起。
  void subscribeScan().then(running => {
    if (!running && !unmounted) void scan(null, false);
  });
  observer = new ResizeObserver(() => {
    mapWidth.value = map.value?.clientWidth || 0;
    mapHeight.value = map.value?.clientHeight || 0;
    if (!cached.value || !entries.value?.clientHeight) return;
    const rowHeight = parseFloat(getComputedStyle(entries.value).getPropertyValue('--cache-row-height')) || 41;
    const next = Math.max(1, Math.floor(entries.value.clientHeight / rowHeight));
    if (next === pageSize.value) return;
    pageSize.value = next;
    cachePage.value = selected.value >= 0
      ? Math.floor(selected.value / pageSize.value) : Math.min(cachePage.value, pageCount.value - 1);
  });
  if (map.value) observer.observe(map.value);
  if (entries.value) observer.observe(entries.value);
});
onBeforeUnmount(() => {
  unmounted = true;
  unlisteners.splice(0).forEach(unlisten => unlisten());
  window.removeEventListener('disklens-open-status', openDashboard);
  window.removeEventListener('disklens-open-settings', openSettingsEvent);
  window.removeEventListener('disklens-open-trends', openTrends);
  window.removeEventListener('disklens-open-shots', openShots);
  window.removeEventListener('disklens-open-theme', openTheme);
  window.removeEventListener('disklens-open-update', openUpdate);
  window.removeEventListener('keydown', openSettingsByKeyboard);
  observer?.disconnect();
  document.body.classList.remove('cache-mode');
});
watch(cached, value => document.body.classList.toggle('cache-mode', value), { immediate: true });
</script>

<template>
  <header class="top">
    <div class="brand">
      <button id="update-badge" type="button" class="mark-button" :class="{ 'has-update': hasUpdate }"
        :aria-label="hasUpdate ? `有新版本 v${updateVersion}，点击立即更新` : '检查更新'"
        :title="hasUpdate ? `有新版本 v${updateVersion}，点击立即更新` : '检查更新'"
        @click="openUpdate">
        <BrandMark class="mark" />
        <span v-if="hasUpdate" class="update-dot" aria-hidden="true"></span>
      </button>
      <span>桌面脉搏</span>
    </div>
    <nav aria-label="工作区">
      <button id="analyze" :aria-pressed="page === 'disk'" :data-scanning="scanNav === 'disk' || undefined"
        :aria-busy="scanNav === 'disk' || undefined" :title="scanNav === 'disk' ? (scanCurrent || '正在扫描') : undefined"
        @click="switchPage('disk')">磁盘分析</button>
      <button v-if="nativeTools" id="caches" :aria-pressed="cached" :data-scanning="scanNav === 'caches' || undefined"
        :aria-busy="scanNav === 'caches' || undefined"
        :title="scanNav === 'caches' ? (cleaning ? '正在清理' : (scanCurrent || '正在扫描')) : undefined"
        @click="switchPage('caches')">应用清理</button>
      <button id="dashboard-tab" :aria-pressed="page === 'dashboard'" @click="switchPage('dashboard')">状态</button>
      <button v-if="nativeTools" id="trends-tab" :aria-pressed="page === 'trends'" @click="switchPage('trends')">应用趋势</button>
      <button id="shots-tab" :aria-pressed="page === 'shots'" @click="switchPage('shots')">最近截图</button>
      <button id="transfer-tab" :aria-pressed="page === 'transfer'" @click="switchPage('transfer')">互传</button>
    </nav>
    <div class="main-header-actions">
      <button id="settings" type="button" class="gear-button" :data-update="hasUpdate || undefined"
        :aria-label="hasUpdate ? `设置（有新版本 v${updateVersion}）` : '设置'"
        :title="hasUpdate ? `设置 · 有新版本 v${updateVersion}` : '设置 ' + settingsShortcut"
        @click="openSettings()">
        <svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.7"
          stroke-linecap="round" stroke-linejoin="round">
          <circle cx="12" cy="12" r="3.2" />
          <path d="M19.1 14.4a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.7 1.7 0 0 0-1.87-.34 1.7 1.7 0 0 0-1.03 1.56V21a2 2 0 1 1-4 0v-.11a1.7 1.7 0 0 0-1.11-1.56 1.7 1.7 0 0 0-1.87.34l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.7 1.7 0 0 0 .34-1.87 1.7 1.7 0 0 0-1.56-1.03H3a2 2 0 1 1 0-4h.11a1.7 1.7 0 0 0 1.56-1.11 1.7 1.7 0 0 0-.34-1.87l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.7 1.7 0 0 0 1.87.34H9a1.7 1.7 0 0 0 1.03-1.56V3a2 2 0 1 1 4 0v.11a1.7 1.7 0 0 0 1.03 1.56 1.7 1.7 0 0 0 1.87-.34l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.7 1.7 0 0 0-.34 1.87V9a1.7 1.7 0 0 0 1.56 1.03H21a2 2 0 1 1 0 4h-.11a1.7 1.7 0 0 0-1.56 1.03Z" />
        </svg>
      </button>
      <button v-show="diskVisible" id="choose" class="primary" :disabled="diskBusy" @click="choose">选择文件夹…</button>
    </div>
  </header>
  <SettingsCenter ref="settingsCenter" @capture="captureFromSettings" />
  <dialog v-if="isMac" ref="captureErrorDialog" aria-labelledby="capture-error-title">
    <h2 id="capture-error-title">无法开始截图</h2>
    <p role="alert">{{ captureError }}</p>
    <form method="dialog"><menu><button type="submit">关闭</button></menu></form>
  </dialog>
  <div v-show="filterVisible" id="cache-app" class="cache-apps" role="group" aria-label="筛选应用">
    <button v-for="app in visibleFilters" :key="app.name" type="button" :disabled="diskBusy" :data-app="app.name"
      :data-empty="app.candidates === 0" :aria-pressed="app.name === filter"
      :aria-label="(app.name || '全部应用') + '，' + app.candidates + ' 个候选缓存'"
      :title="(app.name || '全部应用') + '，' + app.candidates + ' 个候选缓存'" @click="updateFilter(app.name)">
      <span>{{ app.name || '全部应用' }}</span><small>{{ app.candidates }}</small>
    </button>
  </div>
  <main v-show="diskVisible" id="disk-main">
    <aside aria-label="目录列表">
      <div class="summary">
        <span>{{ cached ? '应用缓存' : (view === 'artifacts' ? '构建产物' : (view === 'map' ? '当前目录' : '视图')) }}</span>
        <strong id="total">{{ view === 'artifacts' ? (artifactReport ? size(artifactReport.total, 2) : '—') : (rows.length ? size(total, 2) : '—') }}</strong>
        <span id="count">{{ view === 'artifacts'
          ? (artifactReport ? artifactReport.items.length + ' 个产物' : (artifactBusy ? '正在盘点…' : '只读盘点'))
          : (rows.length ? rows.length + ' 项 · 逻辑大小' : '逻辑大小') }}</span>
      </div>
      <div v-show="view !== 'artifacts'" id="entries" ref="entries" class="entries">
        <button v-for="{ row, index } in displayed" :key="row.path" class="entry" :data-row="index"
          :aria-pressed="selected === index" :title="row.path" @click="select(index)"
          @dblclick="enter(index)" @keydown.enter.prevent="enter(index)">
          <span>{{ row.title }}</span>
          <small>{{ (row.app && !filter ? row.app + ' · ' : '') + (incomplete(row) ? '约 ' : '') +
            size(row.bytes, 2) + (row.skipped ? ' · 跳过 ' + row.skipped + ' 项' : '') }}</small>
        </button>
      </div>
      <p v-if="view === 'artifacts'" class="panel-note aside-note">
        按项目标记识别，只统计 Node、Rust、Go 等常见项目下的固定产物目录；不会删除任何文件。
      </p>
      <div v-show="cached" id="entry-pages" class="entry-pages" aria-label="缓存列表分页">
        <button id="previous-page" :disabled="diskBusy || cachePage === 0" aria-label="上一页" @click="changePage(-1)">‹</button>
        <span id="entry-page" aria-live="polite">{{ rows.length ? (cachePage + 1) + ' / ' + pageCount : '—' }}</span>
        <button id="next-page" :disabled="diskBusy || cachePage + 1 >= pageCount" aria-label="下一页" @click="changePage(1)">›</button>
      </div>
    </aside>
    <section class="main-panel" aria-label="磁盘面积图">
      <div class="toolbar">
        <button v-show="!cached && view === 'map'" id="back" :disabled="diskBusy || !stack.length" aria-label="返回上一级" @click="back">‹ 返回</button>
        <div id="location" class="path" :title="location || undefined">{{ locationText }}</div>
        <div v-show="!cached" class="view-switch" role="group" aria-label="磁盘视图">
          <button type="button" :aria-pressed="view === 'map'" :disabled="diskBusy" @click="switchView('map')">面积图</button>
          <button type="button" :aria-pressed="view === 'large'" :disabled="diskBusy" @click="switchView('large')">大文件</button>
          <button type="button" :aria-pressed="view === 'types'" :disabled="diskBusy" @click="switchView('types')">类型构成</button>
          <button type="button" :aria-pressed="view === 'artifacts'" :disabled="diskBusy" @click="switchView('artifacts')">构建产物</button>
        </div>
        <select v-if="!cached && view === 'large' && options.thresholds.length" id="large-threshold"
          :value="threshold" :disabled="viewsBusy" aria-label="大文件阈值" @change="changeThreshold(Number(($event.target as HTMLSelectElement).value))">
          <option v-for="value in options.thresholds" :key="value" :value="value">≥ {{ size(value, 0) }}</option>
        </select>
        <!-- 应用清理页在尚未扫过缓存时也要能发起扫描，空状态提示指向的就是这个按钮。 -->
        <button id="refresh" :disabled="diskBusy || (!hasScan && !cached)" @click="scan(location, cached)">重新扫描</button>
        <button v-if="cached" type="button" class="primary" aria-haspopup="dialog"
          :disabled="diskBusy || cleaning || !!error || !rows.length" @click="openCacheCleanup">一键清理</button>
        <button v-show="scanning && scanMatchesPage" id="cancel" :disabled="cancelling"
          @click="cancelling = true; status = '正在取消扫描…'; command('cancel_scan')">取消扫描</button>
      </div>
      <div id="map" ref="map" class="map">
        <div v-if="scanning && scanMatchesPage" id="scan-progress" class="scan-strip" role="status" aria-live="polite">
          <span class="scan-counts">{{ scanCounts }}</span>
          <span class="scan-current" :title="scanCurrent || undefined">{{ scanCurrent || '正在准备…' }}</span>
          <span class="scan-elapsed">{{ scanElapsedText }}</span>
        </div>
        <template v-if="!cached && view === 'large'">
          <div class="large-toolbar">
            <button type="button" :disabled="!largeDeletable.length || cleaning" @click="toggleAllLargeFiles">
              {{ largeDeletable.length && largeDeletable.every(item => largeSelected.includes(item.path)) ? '取消全选' : '全选可删' }}
            </button>
            <span class="large-count">已选 {{ largeSelectedItems.length }} 项 · {{ size(largeSelectedItems.reduce((sum, item) => sum + item.size, 0), 2) }}</span>
            <button type="button" class="danger" :disabled="!largeSelectedItems.length || cleaning || viewsBusy" @click="askLargeDelete">删除所选</button>
          </div>
          <ul v-if="largeFiles?.items.length" class="panel-list">
            <li v-for="file in largeFiles.items" :key="file.path">
              <label class="panel-row large-row" :title="file.path" :class="{ blocked: largeBlocked.has(file.path) }">
                <input type="checkbox" :checked="largeSelected.includes(file.path)"
                  :disabled="largeBlocked.has(file.path) || cleaning"
                  @change="toggleLargeFile(file.path, largeBlocked.has(file.path))" />
                <span>{{ file.path.split('/').pop() }}</span>
                <small :title="file.parent">{{ file.parent }}</small>
                <strong>{{ size(file.size, 2) }}</strong>
                <em v-if="largeBlocked.has(file.path)" class="large-block-reason" :title="largeBlocked.get(file.path)">{{ largeBlocked.get(file.path) }}</em>
                <button v-else type="button" class="large-reveal" :title="'在' + fileManagerName + '中显示'" @click="command('reveal', { path: file.path })">显示</button>
              </label>
            </li>
          </ul>
          <p v-if="largeFiles?.omitted" class="panel-note">只列出最大的 {{ largeFiles.items.length }} 个，另有 {{ largeFiles.omitted }} 个超过阈值的文件未列出。</p>
        </template>
        <ul v-else-if="!cached && view === 'types'" class="panel-list">
          <li v-for="share in typeShares" :key="share.category">
            <div class="panel-row static">
              <span>{{ share.category }}</span>
              <span class="type-bar" aria-hidden="true"><i :style="{ width: share.share.toFixed(1) + '%' }"></i></span>
              <strong>{{ size(share.bytes, 2) }}</strong>
              <small>{{ share.share.toFixed(1) }}%</small>
            </div>
          </li>
        </ul>
        <div v-else-if="!cached && view === 'artifacts'" class="artifact-panel">
          <div class="large-toolbar">
            <button type="button" :disabled="artifactBusy" @click="scanArtifacts">
              {{ artifactReport ? '重新盘点' : '开始盘点' }}
            </button>
            <span v-if="artifactBusy" class="large-count" role="status">
              已检查 {{ artifactProgress?.directories ?? 0 }} 个目录<template v-if="artifactProgress?.current"> · {{ artifactProgress.current }}</template>
            </span>
            <span v-else-if="artifactReport" class="large-count">
              {{ artifactProjects }} 个项目 · {{ artifactReport.items.length }} 个产物 · {{ size(artifactReport.total, 2) }}
            </span>
            <button v-if="artifactBusy" type="button" @click="cancelArtifacts">取消</button>
          </div>
          <ul v-if="artifactReport?.items.length" class="panel-list artifact-list">
            <li v-for="item in artifactReport.items" :key="item.path">
              <div class="panel-row static artifact-row">
                <span class="artifact-main">
                  <strong>{{ item.name }} · {{ item.kind }}（{{ item.kind_label }}）</strong>
                  <small :title="item.path">{{ item.project }}</small>
                </span>
                <small class="artifact-evidence">{{ item.evidence }}</small>
                <small class="artifact-age">最后活动 {{ artifactAge(item.last_active) }}<template v-if="item.skipped"> · 跳过 {{ item.skipped }} 项</template><template v-if="item.in_use"> · 可能正在使用</template></small>
                <strong>{{ item.skipped ? '约 ' : '' }}{{ size(item.size, 2) }}</strong>
                <button type="button" class="large-reveal" :title="'在' + fileManagerName + '中显示'" @click="command('reveal', { path: item.path })">显示</button>
              </div>
            </li>
          </ul>
          <p v-else-if="!artifactBusy && !artifactError" class="panel-note">
            还没有盘点结果。构建产物只读盘点，不会删除任何文件。
          </p>
          <p v-if="artifactReport?.cancelled" class="panel-note">盘点已取消，下面是已完成的部分。</p>
          <p v-if="artifactReport?.skipped" class="panel-note">有 {{ artifactReport.skipped }} 个条目无法读取，相关大小按「约」显示。</p>
          <p v-if="artifactReport?.truncated" class="panel-note">达到遍历上限，结果可能不完整；可以缩小范围到具体项目目录再盘点。</p>
          <p v-if="artifactReport?.unresolved" class="panel-note">另有 {{ artifactReport.unresolved }} 个同名目录没有项目标记，无法确认归属，未计入。</p>
          <p v-if="artifactError" class="panel-note cleanup-error" role="alert">{{ artifactError }}</p>
        </div>
        <template v-else>
          <p v-if="!rows.length && !(scanning && scanMatchesPage)" class="empty">{{ emptyText }}</p>
          <button v-for="({ item, x, y, width, height }, index) in tiles" :key="item.title + item.index"
            class="tile" :data-row="item.index" :aria-pressed="selected === item.index"
            :title="item.aggregate ? item.title + ' · ' + size(item.bytes, 2) : rows[item.index].path"
            :style="{ left: x + 3 + 'px', top: y + 3 + 'px', width: Math.max(0, width - 6) + 'px',
              height: Math.max(0, height - 6) + 'px', background: 'var(--tile-' + (index % 5 + 1) + ')' }"
            @click="select(item.index, item.aggregate)" @dblclick="!item.aggregate && enter(item.index)"
            @keydown.enter.prevent="item.aggregate ? select(item.index, true) : enter(item.index)">
            <span v-show="height >= 35 && width >= 40">{{ item.title }}</span>
            <small v-show="height >= 55 && width >= 52">{{ size(item.bytes, 2) }}</small>
          </button>
        </template>
      </div>
      <footer>
        <div id="status" role="status">{{ staleNote || status }}</div>
        <button v-if="nativeTools && relatedDirectory" type="button" class="primary" :disabled="diskBusy"
          aria-haspopup="dialog" @click="previewRelated(relatedDirectory)">查看相关缓存</button>
        <button id="reveal" :disabled="diskBusy || !active" @click="command('reveal', { path: active.path })">在{{ fileManagerName }}中显示</button>
        <button v-show="cached" id="trash" class="danger" :title="activeCacheBlock || undefined"
          :disabled="diskBusy || cleaning || !active || !!activeCacheBlock" @click="askTrash">移入{{ trashName }}…</button>
      </footer>
    </section>
  </main>
  <DashboardPage :active="page === 'dashboard'" />
  <TrendsPage :active="page === 'trends'" />
  <ShotsPage :active="page === 'shots'" />
  <TransferPage :active="page === 'transfer'" />
  <CleanupDialog ref="cleanupDialog" :apply="applyCleanup" @rescan="rescanCleanup" />
  <dialog id="confirmation" ref="confirmation" @close="finishTrash">
    <form method="dialog">
      <h2>移入{{ trashName }}？</h2>
      <p v-if="confirmed" id="candidate">{{ confirmed.path }} · {{ size(confirmed.bytes, 2) }}。建议先退出 {{ confirmed.app || '相关应用' }}。</p>
      <menu><button value="cancel" autofocus>取消</button><button value="trash" class="danger">移入{{ trashName }}</button></menu>
    </form>
  </dialog>
  <dialog id="large-confirmation" ref="largeConfirm" @close="confirmLargeDelete">
    <form method="dialog">
      <h2>删除选中的大文件？</h2>
      <p>将移入{{ trashName }}，可从{{ trashName }}恢复。共 {{ largeSelectedItems.length }} 项 · {{ size(largeSelectedItems.reduce((sum, item) => sum + item.size, 0), 2) }}。</p>
      <ul class="confirm-list">
        <li v-for="item in largeSelectedItems" :key="item.path">{{ item.title }} · {{ size(item.size, 2) }}</li>
      </ul>
      <menu><button value="cancel" autofocus>取消</button><button value="delete" class="danger">删除</button></menu>
    </form>
  </dialog>
</template>
