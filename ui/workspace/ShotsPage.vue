<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { errorText, invoke } from '../shared/tauri';
import { size } from '../shared/format';
import { fileManagerName } from '../shared/platform';
import './shots.css';

const props = defineProps<{ active: boolean }>();

interface Shot {
  id: string;
  created_at: number;
  width: number;
  height: number;
  bytes: number;
  source: string;
}

const SOURCE_LABELS: Record<string, string> = { save: '保存', copy: '复制', pin: '贴图' };

const shots = ref<Shot[]>([]);
const thumbs = ref<Record<string, string>>({});
const loading = ref(false);
const busyId = ref('');
const error = ref('');
const status = ref('');
const pending = ref<Shot>();
const confirmDialog = ref<HTMLDialogElement>();
const clearDialog = ref<HTMLDialogElement>();

const total = computed(() => shots.value.reduce((sum, shot) => sum + shot.bytes, 0));

function stamp(ms: number): string {
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, '0');
  return pad(date.getMonth() + 1) + '-' + pad(date.getDate()) +
    ' ' + pad(date.getHours()) + ':' + pad(date.getMinutes());
}

function releaseThumbs(): void {
  for (const url of Object.values(thumbs.value)) URL.revokeObjectURL(url);
  thumbs.value = {};
}

/** 缩略图按需取，已经取过的直接复用，避免每次刷新都重新拉一遍。 */
async function loadThumbs(list: Shot[]): Promise<void> {
  const alive = new Set(list.map(shot => shot.id));
  for (const [id, url] of Object.entries(thumbs.value)) {
    if (alive.has(id)) continue;
    URL.revokeObjectURL(url);
    delete thumbs.value[id];
  }
  for (const shot of list) {
    if (thumbs.value[shot.id]) continue;
    try {
      const bytes = await invoke<ArrayBuffer>('shot_thumb', { id: shot.id });
      thumbs.value[shot.id] = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
    } catch {
      /* 缩略图失败就留空框，不影响操作按钮 */
    }
  }
}

async function load(): Promise<void> {
  if (loading.value) return;
  loading.value = true;
  try {
    const list = await invoke<Shot[]>('shot_history');
    shots.value = list;
    error.value = '';
    await loadThumbs(list);
  } catch (reason) {
    error.value = errorText(reason);
  } finally {
    loading.value = false;
  }
}

async function act(shot: Shot, name: 'shot_pin' | 'shot_copy' | 'shot_reveal', done: string): Promise<void> {
  if (busyId.value) return;
  busyId.value = shot.id;
  try {
    await invoke(name, { id: shot.id });
    status.value = done;
  } catch (reason) {
    status.value = errorText(reason);
  } finally {
    busyId.value = '';
  }
}

function askDelete(shot: Shot): void {
  pending.value = shot;
  confirmDialog.value?.showModal();
}

async function confirmDelete(): Promise<void> {
  const shot = pending.value;
  pending.value = undefined;
  if (!shot || confirmDialog.value?.returnValue !== 'delete') return;
  busyId.value = shot.id;
  try {
    await invoke('shot_delete', { id: shot.id });
    status.value = '已删除这张截图的历史副本';
    await load();
  } catch (reason) {
    status.value = errorText(reason);
  } finally {
    busyId.value = '';
  }
}

function askClear(): void {
  if (!shots.value.length) return;
  clearDialog.value?.showModal();
}

async function confirmClear(): Promise<void> {
  if (clearDialog.value?.returnValue !== 'clear') return;
  try {
    await invoke('shot_clear');
    status.value = '已清空最近截图';
    await load();
  } catch (reason) {
    status.value = errorText(reason);
  }
}

watch(() => props.active, active => {
  if (active) void load();
}, { immediate: true });

onBeforeUnmount(releaseThumbs);
</script>

<template>
  <section v-show="active" id="shots" class="shots" aria-label="最近截图">
    <header class="shots-header">
      <div>
        <h1>最近截图</h1>
        <p>每次保存、复制或贴图都会留一份原图与缩略图。最新的排在最前，最多保留 50 张；删历史只删这里的副本，不影响你保存的位置。</p>
      </div>
      <div class="shots-actions">
        <span id="shots-total" class="shots-total" role="status">共 {{ shots.length }} 张 · {{ size(total) }}</span>
        <button id="shots-clear" :disabled="loading || !shots.length" @click="askClear">清空历史</button>
        <button id="shots-refresh" class="primary" :disabled="loading" @click="load">刷新</button>
      </div>
    </header>

    <p v-if="error" class="shots-error" role="alert">{{ error }}</p>

    <div id="shots-strip" class="shots-strip" aria-label="截图缩略图">
      <article v-for="shot in shots" :key="shot.id" class="shot-card" :data-shot="shot.id">
        <div class="shot-frame">
          <img v-if="thumbs[shot.id]" :src="thumbs[shot.id]" :alt="'截图 ' + stamp(shot.created_at)" draggable="false">
        </div>
        <div class="shot-meta">
          <strong>{{ stamp(shot.created_at) }}</strong>
          <small>{{ shot.width }} × {{ shot.height }} · {{ size(shot.bytes, 2) }}</small>
          <span class="shot-source">{{ SOURCE_LABELS[shot.source] ?? shot.source }}</span>
        </div>
        <div class="shot-acts">
          <button type="button" :disabled="busyId === shot.id"
            @click="act(shot, 'shot_pin', '已用这张截图新建贴图')">重新贴图</button>
          <button type="button" :disabled="busyId === shot.id"
            @click="act(shot, 'shot_copy', '已复制到剪贴板')">复制</button>
          <button type="button" :disabled="busyId === shot.id"
            @click="act(shot, 'shot_reveal', '已在' + fileManagerName + '中显示')">在{{ fileManagerName }}中显示</button>
          <button type="button" class="danger" :disabled="busyId === shot.id" @click="askDelete(shot)">删除</button>
        </div>
      </article>
      <p v-if="!shots.length" class="shots-empty">还没有截图记录。在 设置中心 → 截图 打开「保留最近截图」后，保存、复制或贴图都会出现在这里。</p>
    </div>

    <footer class="shots-footer">
      <span id="shots-status" role="status">{{ status }}</span>
      <span class="shots-hint">托盘右键菜单的「最近截图…」也会打开这一页</span>
    </footer>

    <dialog id="shot-delete" ref="confirmDialog" aria-labelledby="shot-delete-title" @close="confirmDelete">
      <form method="dialog">
        <h2 id="shot-delete-title">删除这条截图记录？</h2>
        <p v-if="pending">只删除历史里的原图副本与缩略图，已保存到别处的文件不受影响。</p>
        <menu><button value="cancel" autofocus>取消</button><button value="delete" class="danger">删除</button></menu>
      </form>
    </dialog>

    <dialog id="shots-clear-dialog" ref="clearDialog" aria-labelledby="shots-clear-title" @close="confirmClear">
      <form method="dialog">
        <h2 id="shots-clear-title">清空最近截图？</h2>
        <p>会删除历史里的 {{ shots.length }} 份原图副本与缩略图，已保存到别处的文件不受影响。</p>
        <menu><button value="cancel" autofocus>取消</button><button value="clear" class="danger">清空</button></menu>
      </form>
    </dialog>
  </section>
</template>