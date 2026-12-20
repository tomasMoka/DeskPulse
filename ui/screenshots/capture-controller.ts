import { invoke as call, type Region } from '../shared/tauri';
import { saveCapture } from '../shared/capture-save';
import {
  onCaptureSettingsChange, readCaptureSettings, shortcutLabel, type CaptureSettings,
} from '../shared/capture-settings';
import { box, dim, paint, type Mark } from './annotation';
import { findOverlapRows } from './stitch';
import { snapshotBytes, snapshotCanvas } from '../shared/snapshot';

interface Controls {
  'import': HTMLButtonElement;
  'file': HTMLInputElement;
  'ink': HTMLInputElement;
  'weight': HTMLInputElement;
  'undo': HTMLButtonElement;
  'redo': HTMLButtonElement;
  'combine': HTMLSelectElement;
  'delay': HTMLInputElement;
  'overlap': HTMLInputElement;
  'apply-overlap': HTMLButtonElement;
  'set-region': HTMLButtonElement;
  'next-frame': HTMLButtonElement;
  'cancel-region': HTMLButtonElement;
  'canvas': HTMLCanvasElement;
  'ocr': HTMLButtonElement;
  'pin': HTMLButtonElement;
  'copy': HTMLButtonElement;
  'save': HTMLButtonElement;
  'text-dialog': HTMLDialogElement;
  'annotation-text': HTMLTextAreaElement;
  'ocr-dialog': HTMLDialogElement;
  'ocr-output': HTMLTextAreaElement;
  'copy-text': HTMLButtonElement;
}

export function mountWorkbench(root: HTMLElement): () => void {
  const node = <Key extends string>(id: Key) =>
    root.querySelector('#' + id) as Key extends keyof Controls ? Controls[Key] : HTMLElement;
  const listeners = new AbortController();
  const canvas = node('canvas');
  const ink = node('ink');
  const maxPixels = 40_000_000;
  // Windows 的「窗口」直接抓当前窗口，和 macOS 的逐个点选窗口不是一回事。
  const currentWindow = navigator.userAgent.includes('Windows');
  const drawing = canvas.getContext('2d');
  let base: HTMLCanvasElement, preview: Mark, tool = 'rect';
  let actions: Mark[] = [], undone: Mark[] = [];
  let busy = false, queued = false, pendingExternal = false;
  let delaySeconds = 3;
  let region: Region;
  let pendingScrollFrame: HTMLImageElement | HTMLCanvasElement | undefined;
  let regionReference: { screen: Region; image: HTMLImageElement | HTMLCanvasElement; previous: {
    base: HTMLCanvasElement; actions: Mark[]; undone: Mark[]; region: Region
  }};

  function status(message) { node('capture-status').textContent = message; }

  function controls() {
    canvas.hidden = !base;
    node('empty-capture').hidden = !!base;
    node('undo').disabled = busy || !actions.length;
    node('redo').disabled = busy || !undone.length;
    for (const id of ['ocr', 'pin', 'copy', 'save'] as const) node(id).disabled = busy || !base;
    const scroll = node('combine').value === 'scroll';
    node('set-region').hidden = !scroll || !!regionReference;
    node('next-frame').hidden = !scroll || !region || !!regionReference;
    node('cancel-region').hidden = !regionReference;
    node('apply-overlap').hidden = !scroll || !pendingScrollFrame;
    node('apply-overlap').disabled = busy || !node('overlap').value || !node('overlap').checkValidity();
    for (const id of ['set-region', 'next-frame', 'cancel-region'] as const) node(id).disabled = busy;
    node('combine').disabled = busy || !!regionReference;
    for (const button of root.querySelectorAll<HTMLButtonElement>('[data-capture], #import')) button.disabled = busy || !!regionReference;
    if (regionReference) {
      for (const id of ['ocr', 'pin', 'copy', 'save', 'undo', 'redo'] as const) node(id).disabled = true;
    }
  }

  function sizeAllowed(width, height) {
    return width > 0 && height > 0 && width * height <= maxPixels && width <= 16000 && height <= 16000;
  }


  function currentCrop() {
    const last = [...actions].reverse().find(mark => mark.type === 'crop');
    return last ? box(last) : { x: 0, y: 0, w: base.width, h: base.height };
  }

  function render(guides = true) {
    if (!base) return;
    drawing.clearRect(0, 0, canvas.width, canvas.height);
    drawing.drawImage(base, 0, 0);
    for (const mark of actions) paint(drawing, mark);
    if (!guides) return;
    if (preview) paint(drawing, preview);
    const crop = preview?.type === 'crop' ? box(preview) : currentCrop();
    if (crop.w !== base.width || crop.h !== base.height) {
      drawing.save();
      dim(drawing, crop, '#0008');
      drawing.strokeStyle = getComputedStyle(root).getPropertyValue('--capture-guide').trim();
      drawing.lineWidth = Math.max(2, base.width / 560);
      drawing.setLineDash([9, 5]);
      drawing.strokeRect(crop.x, crop.y, crop.w, crop.h);
      drawing.restore();
    }
  }

  function addMark(mark) {
    actions.push(mark);
    undone = [];
    render();
    controls();
  }

  function coordinate(event) {
    const rect = canvas.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(canvas.width, (event.clientX - rect.left) * canvas.width / rect.width)),
      y: Math.max(0, Math.min(canvas.height, (event.clientY - rect.top) * canvas.height / rect.height))
    };
  }

  root.querySelectorAll<HTMLButtonElement>('[data-tool]').forEach(button => {
    button.onclick = () => {
      tool = button.dataset.tool;
      for (const other of root.querySelectorAll<HTMLButtonElement>('[data-tool]')) {
        other.setAttribute('aria-pressed', String(other === button));
      }
    };
  });

  canvas.onpointerdown = event => {
    if (busy || !base || event.button !== 0) return;
    const start = coordinate(event);
    const mark: Mark = { type: regionReference ? 'crop' : tool, start, end: start, color: ink.value, width: Number(node('weight').value), points: [start] };
    if (mark.type === 'step') {
      mark.number = 1 + actions.filter(item => item.type === 'step').length;
      addMark(mark);
      return;
    }
    if (mark.type === 'text') {
      const dialog = node('text-dialog');
      node('annotation-text').value = '';
      dialog.returnValue = 'cancel';
      dialog.onclose = () => {
        const text = node('annotation-text').value.trim();
        if (dialog.returnValue === 'accept' && text) addMark({ ...mark, text });
      };
      dialog.showModal();
      return;
    }
    preview = mark;
    canvas.setPointerCapture(event.pointerId);
  };

  canvas.onpointermove = event => {
    if (!preview) return;
    preview.end = coordinate(event);
    if (preview.type === 'pen') preview.points.push(preview.end);
    if (!queued) {
      queued = true;
      requestAnimationFrame(() => { queued = false; render(); });
    }
  };

  canvas.onpointerup = event => {
    if (!preview) return;
    const mark = preview;
    preview = null;
    mark.end = coordinate(event);
    const { w, h } = box(mark);
    if (regionReference) {
      if (Math.min(w, h) >= 8) commitRegion(box(mark));
      else render();
      return;
    }
    const line = mark.type === 'arrow' || mark.type === 'pen';
    if (line ? Math.max(w, h) >= 2 || mark.points.length > 1 : Math.min(w, h) >= 4) addMark(mark);
    else render();
  };
  canvas.onpointercancel = () => { preview = null; render(); };

  node('undo').onclick = () => {
    if (!actions.length || busy) return;
    undone.push(actions.pop());
    render();
    controls();
  };
  node('redo').onclick = () => {
    if (!undone.length || busy) return;
    actions.push(undone.pop());
    render();
    controls();
  };
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && regionReference) { restoreBeforeRegion(); return; }
    if (!event.metaKey || root.querySelector('dialog[open]') || event.target instanceof HTMLInputElement) return;
    const key = event.key.toLowerCase();
    if (key === 'z') {
      event.preventDefault();
      node(event.shiftKey ? 'redo' : 'undo').click();
    } else if (key === 'c' || key === 's') {
      event.preventDefault();
      node(key === 'c' ? 'copy' : 'save').click();
    }
  }, { signal: listeners.signal });

  async function decode(blob: Blob): Promise<HTMLImageElement> {
    const url = URL.createObjectURL(blob);
    try {
      const image = new Image();
      await new Promise((resolve, reject) => {
        image.onload = resolve;
        image.onerror = () => reject(new Error('无法读取截图图片'));
        image.src = url;
      });
      if (!sizeAllowed(image.naturalWidth, image.naturalHeight)) throw new Error('图片尺寸超过工作台上限');
      return image;
    } finally {
      URL.revokeObjectURL(url);
    }
  }

  function bitmap(source: HTMLImageElement | HTMLCanvasElement) {
    const image = document.createElement('canvas');
    image.width = source.width;
    image.height = source.height;
    image.getContext('2d').drawImage(source, 0, 0);
    return image;
  }

  function matchesTail(before: HTMLCanvasElement, after: HTMLImageElement | HTMLCanvasElement): boolean {
    if (before.height < after.height) return false;
    const sample = document.createElement('canvas');
    sample.width = after.width;
    sample.height = Math.min(128, after.height);
    const previous = before.getContext('2d');
    const next = sample.getContext('2d', { willReadFrequently: true });
    for (let y = 0; y < after.height; y += sample.height) {
      const rows = Math.min(sample.height, after.height - y);
      next.clearRect(0, 0, after.width, rows);
      next.drawImage(after, 0, y, after.width, rows, 0, 0, after.width, rows);
      const tail = previous.getImageData(0, before.height - after.height + y, after.width, rows).data;
      const frame = next.getImageData(0, 0, after.width, rows).data;
      if (tail.some((value, index) => value !== frame[index])) return false;
    }
    return true;
  }

  function findOverlap(before: HTMLCanvasElement, after: HTMLImageElement | HTMLCanvasElement, manual: number | null) {
    if (matchesTail(before, after)) return 'unchanged';
    if (manual !== null) return manual;
    const stride = Math.max(1, Math.ceil(after.height / 630));
    const width = Math.min(104, after.width);
    const height = Math.min(before.height, after.height);
    const rows = Math.max(1, Math.floor(height / stride));
    const inputs = [before, after].map((source, index) => {
      const sample = document.createElement('canvas');
      sample.width = width;
      sample.height = rows;
      const context = sample.getContext('2d', { willReadFrequently: true });
      context.drawImage(source, 0, index === 0 ? source.height - rows * stride : 0,
        source.width, rows * stride, 0, 0, width, rows);
      return context.getImageData(0, 0, width, rows);
    });
    const overlap = findOverlapRows(inputs[0], inputs[1], stride);
    return overlap === null ? null : overlap * stride;
  }

  function restoreBeforeRegion() {
    ({ base, actions, undone, region } = regionReference.previous);
    regionReference = null;
    preview = null;
    if (base) {
      canvas.width = base.width;
      canvas.height = base.height;
      render();
    }
    controls();
    status('已取消框选');
    if (pendingExternal) takePending();
  }

  function commitRegion(rect) {
    const { screen, image } = regionReference;
    const sx = image.width / screen.width;
    const sy = image.height / screen.height;
    const x = Math.round(rect.x / sx);
    const y = Math.round(rect.y / sy);
    const width = Math.min(screen.width - x, Math.round(rect.w / sx));
    const height = Math.min(screen.height - y, Math.round(rect.h / sy));
    if (width < 2 || height < 2) { status('请选择更大的区域'); return; }
    const selected = document.createElement('canvas');
    selected.width = Math.round(width * sx);
    selected.height = Math.round(height * sy);
    selected.getContext('2d').drawImage(image, Math.round(x * sx), Math.round(y * sy),
      selected.width, selected.height, 0, 0, selected.width, selected.height);
    regionReference = null;
    assemble(selected, 'replace');
    region = { x, y, width, height };
    controls();
    status('固定范围已选中。截取下一段后，' + delaySeconds + ' 秒内滚动一点并停下');
    if (pendingExternal) takePending();
  }

  function assemble(image: HTMLImageElement | HTMLCanvasElement, mode: string): boolean {
    if (!base || mode === 'replace') {
      base = bitmap(image);
      actions = [];
      region = null;
    } else {
      let overlap = 0;
      if (mode === 'scroll') {
        if (base.width !== image.width) throw new Error('滚动片段宽度不同，请以相同宽度重新框选');
        const override = node('overlap').value;
        const match = findOverlap(base, image, override === '' ? null : Number(override));
        if (match === 'unchanged') {
          pendingScrollFrame = undefined;
          status('画面没有变化。滚动一段再继续截取');
          controls();
          return false;
        }
        if (match === null || !Number.isInteger(match) || match < 0 || match >= Math.min(base.height, image.height)) {
          pendingScrollFrame = image;
          status(override === ''
            ? '无法确认重叠。片段已保留，可输入重叠像素后重试'
            : '重叠像素超出范围。请调整后再应用');
          controls();
          return false;
        }
        overlap = match;
      }
      const width = Math.max(base.width, image.width);
      const height = base.height + image.height - overlap;
      if (!sizeAllowed(width, height)) throw new Error('拼接结果超过画布尺寸上限');
      const next = document.createElement('canvas');
      next.width = width;
      next.height = height;
      const context = next.getContext('2d');
      context.drawImage(base, 0, 0);
      context.drawImage(image, 0, overlap, image.width, image.height - overlap,
        0, base.height, image.width, image.height - overlap);
      base = next;
      actions = actions.filter(mark => mark.type !== 'crop');
    }
    pendingScrollFrame = undefined;
    undone = [];
    canvas.width = base.width;
    canvas.height = base.height;
    render();
    status(base.width + ' × ' + base.height + ' 像素');
    controls();
    return true;
  }

  async function run(operation) {
    if (busy) return;
    busy = true;
    controls();
    try { await operation(); }
    catch (error) { status(String(error.message || error)); }
    finally {
      busy = false; controls();
      if (pendingExternal && !regionReference) takePending();
    }
  }

  /** 后端给的是像素快照（DPIX）；PNG（旧数据、导入图片）仍走 <img> 解码。 */
  async function bytesImage(bytes: ArrayBuffer): Promise<HTMLImageElement | HTMLCanvasElement> {
    const snapshot = snapshotCanvas(bytes);
    return snapshot ?? decode(new Blob([bytes], { type: 'image/png' }));
  }

  async function acceptBytes(bytes: ArrayBuffer, mode: string) {
    assemble(await bytesImage(bytes), mode);
  }

  root.querySelectorAll<HTMLButtonElement>('[data-capture]').forEach(button => {
    button.onclick = () => run(async () => {
      const mode = button.dataset.capture;
      const delayed = node('delay').checked;
      // Windows 没有 screencapture 的系统级框选，用同一个覆盖层选区顶上；
      // 「区域」在替换模式下也走覆盖层，两者结果都会经 disklens-capture-ready 回到工作台。
      const usesOverlay = mode === 'area' || (currentWindow && mode === 'system-area');
      if (usesOverlay && (mode === 'system-area' || node('combine').value === 'replace')) {
        status(delayed ? delaySeconds + ' 秒后抓屏，请现在展开要截取的菜单' : '正在打开屏幕选区…');
        await call('start_capture_overlay', { delayed });
        status('可继续编辑或开始新截图');
        return;
      }
      status('正在截图…');
      const bytes = await call<ArrayBuffer>('capture_screen', { mode: mode === 'system-area' ? 'area' : mode, delayed });
      await acceptBytes(bytes, node('combine').value);
    });
  });

  node('combine').onchange = () => {
    const mode = node('combine').value;
    const tip = node('assembly-tip');
    node('overlap-control').hidden = mode !== 'scroll';
    tip.hidden = mode === 'replace';
    tip.textContent = mode === 'scroll'
      ? '缓慢滚动并保留一段重复内容。重叠无法自动匹配时，可手动输入像素。'
      : currentWindow
        ? '选「窗口」会先收起工作台再抓当前窗口。要截别的窗口请先切过去，或勾选延时留出切换时间。'
        : '选「窗口」逐个截图，按截取顺序纵向合成，保留各窗口阴影。';
    controls();
  };

  node('set-region').onclick = () => run(async () => {
    const screen = await call<Region>('capture_display_size');
    if (!screen.width || !screen.height) throw new Error('无法读取主屏幕尺寸');
    status('正在截取主屏幕供框选…');
    const bytes = await call<ArrayBuffer>('capture_screen', { mode: 'display', delayed: false });
    const image = await bytesImage(bytes);
    regionReference = { screen, image, previous: { base, actions, undone, region } };
    base = bitmap(image);
    actions = [];
    undone = [];
    canvas.width = base.width;
    canvas.height = base.height;
    render();
    status('在截图上拖出固定范围，按 Esc 取消');
  });
  node('cancel-region').onclick = restoreBeforeRegion;
  node('next-frame').onclick = () => run(async () => {
    status(delaySeconds + ' 秒后抓取固定范围，请先滚动一点并停下');
    const bytes = await call<ArrayBuffer>('capture_screen', { mode: 'fixed', delayed: true, region });
    await acceptBytes(bytes, 'scroll');
  });
  node('overlap').oninput = controls;
  node('apply-overlap').onclick = () => run(async () => {
    if (pendingScrollFrame && node('overlap').value !== '' && assemble(pendingScrollFrame, 'scroll')) {
      node('overlap').value = '';
    }
  });
  node('import').onclick = () => node('file').click();
  node('file').onchange = () => {
    const files = Array.from(node('file').files);
    node('file').value = '';
    run(async () => {
      for (const [index, file] of files.entries()) {
        if (file.size > 75 * 1024 * 1024) throw new Error('导入文件超过 75 MB');
        const mode = node('combine').value;
        assemble(await decode(file), index > 0 && mode === 'replace' ? 'stack' : mode);
      }
    });
  };

  async function png() {
    render(false);
    const crop = currentCrop();
    const image = document.createElement('canvas');
    image.width = crop.w;
    image.height = crop.h;
    image.getContext('2d').drawImage(canvas, crop.x, crop.y, crop.w, crop.h, 0, 0, crop.w, crop.h);
    render();
    const blob = await new Promise<Blob | null>(resolve => image.toBlob(resolve, 'image/png'));
    if (!blob) throw new Error('无法编码截图');
    return new Uint8Array(await blob.arrayBuffer());
  }

  /** 裁剪后的原始像素快照（DPIX），复制与贴图走它，不再编 PNG。 */
  function snapshot() {
    render(false);
    const crop = currentCrop();
    const bytes = snapshotBytes(canvas, crop.x, crop.y, crop.w, crop.h);
    render();
    return bytes;
  }

  node('copy').onclick = () => run(async () => {
    await call('copy_capture', snapshot());
    status('图片已复制');
  });
  node('save').onclick = () => run(async () => {
    const saved = await saveCapture(await png());
    status(saved ? 'PNG 已保存：' + saved : '已取消保存');
  });
  node('pin').onclick = () => run(async () => {
    await call('pin_capture', snapshot());
    status('已创建置顶贴图');
  });
  node('ocr').onclick = () => run(async () => {
    status('正在本机识别文字…');
    const text = await call<string>('recognize_capture', await png());
    node('ocr-output').value = text;
    if (text) node('ocr-dialog').showModal();
    status(text ? '识别完成' : '没有识别到文字');
  });
  node('copy-text').onclick = () => run(async () => {
    await call('copy_recognized_text', { text: node('ocr-output').value });
    status('文字已复制');
    node('ocr-dialog').close();
  });

  const takePending = () => {
    if (busy || regionReference) { pendingExternal = true; return; }
    pendingExternal = false;
    run(async () => {
      const bytes = await call<ArrayBuffer>('take_capture');
      if (!bytes.byteLength) return;
      const scrollRegion = await call<Region | null>('take_capture_scroll_region');
      if (scrollRegion) {
        await acceptBytes(bytes, 'replace');
        region = scrollRegion;
        node('combine').value = 'scroll';
        node('combine').dispatchEvent(new Event('change'));
        status('长图范围已设定，可滚动后截取下一段');
      } else {
        await acceptBytes(bytes, node('combine').value);
      }
    });
  };
  function applySettings(settings: CaptureSettings): void {
    delaySeconds = settings.delay.seconds;
    node('delay').checked = settings.delay.enabled;
    node('delay-seconds').textContent = String(delaySeconds);
    node('shortcut').textContent = settings.shortcut.enabled
      ? shortcutLabel(settings.shortcut) + ' 快速区域截图'
      : '全局快捷键已关闭，可从菜单栏或窗口按钮进入截图';
  }

  window.addEventListener('disklens-capture-ready', takePending, { signal: listeners.signal });
  takePending();
  const refreshSettings = () => {
    void readCaptureSettings().then(applySettings).catch(error => status(String(error)));
  };
  const stopSettingsWatch = onCaptureSettingsChange(refreshSettings);
  window.addEventListener('focus', refreshSettings);
  void readCaptureSettings().then(async settings => {
    applySettings(settings);
    if (!settings.shortcut.enabled) return;
    const available = await call<boolean>('capture_shortcut');
    if (!available) node('shortcut').textContent = '快捷键被占用或不可用，可从菜单栏进入截图';
  }).catch(error => status(String(error)));
  void call<{ ocr: boolean; window: boolean; system_area: boolean }>('capture_features').then(features => {
    if (!features.ocr) node('ocr').hidden = true;
    if (!features.window) {
      for (const id of ['window', 'system-area'] as const) {
        const button = root.querySelector<HTMLButtonElement>(`[data-capture="${id}"]`);
        if (button) button.hidden = true;
      }
    }
  }).catch(() => {});
  controls();
  return () => {
    stopSettingsWatch();
    window.removeEventListener('focus', refreshSettings);
    listeners.abort();
  };
}
