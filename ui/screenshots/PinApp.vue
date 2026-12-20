<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { errorText, invoke } from '../shared/tauri';

const message = ref('正在加载截图…');
const imageUrl = ref('');
const natural = ref({ width: 0, height: 0 });
/** 0.2–1：1 为完全不透明。窗口本身是透明的，降下来就能看到身后的内容。 */
const opacity = ref(1);
const clickThrough = ref(false);
const hint = ref('');
let disposed = false;

const zoomStep = 1.1;
const opacityStep = 0.05;

function release(): void {
  if (imageUrl.value) URL.revokeObjectURL(imageUrl.value);
  imageUrl.value = '';
}

function loaded(event: Event): void {
  const img = event.target as HTMLImageElement;
  natural.value = { width: img.naturalWidth, height: img.naturalHeight };
}

function failed(): void {
  release();
  message.value = '无法读取贴图';
}

function clampOpacity(value: number): number {
  return Math.min(1, Math.max(0.2, Math.round(value * 20) / 20));
}

async function zoom(factor: number): Promise<void> {
  try {
    await invoke('zoom_pin', { factor });
  } catch (reason) {
    hint.value = errorText(reason);
  }
}

async function toggleClickThrough(): Promise<void> {
  const next = !clickThrough.value;
  try {
    await invoke('pin_click_through', { ignore: next });
    clickThrough.value = next;
    hint.value = next ? '鼠标穿透中 · 按 T 恢复' : '';
  } catch (reason) {
    hint.value = errorText(reason);
  }
}

async function closePin(): Promise<void> {
  try {
    await invoke('close_pin');
  } catch (reason) {
    hint.value = errorText(reason);
  }
}

function onWheel(event: WheelEvent): void {
  if (event.ctrlKey) {
    opacity.value = clampOpacity(opacity.value + (event.deltaY < 0 ? opacityStep : -opacityStep));
    return;
  }
  void zoom(event.deltaY < 0 ? zoomStep : 1 / zoomStep);
}

function setOpacityFromRange(event: Event): void {
  opacity.value = clampOpacity(Number((event.target as HTMLInputElement).value) / 100);
}

function onDoubleClick(event: MouseEvent): void {
  // 工具栏上的双击不算。
  if (clickThrough.value || (event.target as HTMLElement).closest('.pin-tools')) return;
  void toggleClickThrough();
}

function onKey(event: KeyboardEvent): void {
  if (event.key === 'Escape') void closePin();
  else if (event.key === '+' || event.key === '=') void zoom(zoomStep);
  else if (event.key === '-') void zoom(1 / zoomStep);
  else if (event.key === 't' || event.key === 'T') void toggleClickThrough();
  else if (event.key === '0') opacity.value = 1;
}

onMounted(async () => {
  window.addEventListener('keydown', onKey);
  try {
    const bytes = await invoke<ArrayBuffer>('take_pin');
    if (!disposed) imageUrl.value = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
  } catch (reason) { message.value = errorText(reason); }
});
onBeforeUnmount(() => {
  disposed = true;
  window.removeEventListener('keydown', onKey);
  release();
});
</script>

<template>
  <div v-if="imageUrl" class="pin-stage" @wheel.prevent="onWheel" @dblclick="onDoubleClick">
    <img :src="imageUrl" alt="置顶截图" draggable="false" :style="{ opacity }" @error="failed" @load="loaded">
    <div v-if="!clickThrough" class="pin-tools" role="toolbar" aria-label="贴图操作">
      <button type="button" title="缩小（-）" aria-label="缩小" @click.stop="zoom(1 / zoomStep)">−</button>
      <button type="button" title="放大（+）" aria-label="放大" @click.stop="zoom(zoomStep)">+</button>
      <label class="pin-opacity" title="透明度（Ctrl+滚轮）">
        透明
        <input type="range" min="20" max="100" step="5" :value="Math.round(opacity * 100)"
          aria-label="透明度" @input="setOpacityFromRange">
      </label>
      <button type="button" title="鼠标穿透（双击图片或按 T）" @click.stop="toggleClickThrough">穿透</button>
      <button type="button" title="关闭（Esc）" @click.stop="closePin">关闭</button>
      <span v-if="natural.width" class="pin-size" :title="'原始尺寸 ' + natural.width + ' × ' + natural.height">
        {{ natural.width }} × {{ natural.height }}
      </span>
    </div>
    <p v-if="hint" class="pin-hint" role="status">{{ hint }}</p>
  </div>
  <p v-else id="pin-message">{{ message }}</p>
</template>