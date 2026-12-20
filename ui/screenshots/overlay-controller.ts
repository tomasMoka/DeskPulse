import { invoke, type Region } from '../shared/tauri';
import { saveCapture } from '../shared/capture-save';
import { snapshotBytes, snapshotCanvas } from '../shared/snapshot';
import { paint, type Mark, type Point, type Rect } from './annotation';
import { pixelBounds, readLastArea, rememberArea } from './selection';

interface Controls {
  'desktop': HTMLCanvasElement;
  'dimensions': HTMLOutputElement;
  'color': HTMLInputElement;
  'undo': HTMLButtonElement;
  'redo': HTMLButtonElement;
  'last-area': HTMLButtonElement;
  'open-workbench': HTMLButtonElement;
  'loupe-canvas': HTMLCanvasElement;
  'dismiss': HTMLButtonElement;
  'ocr': HTMLButtonElement;
  'edit': HTMLButtonElement;
  'scroll': HTMLButtonElement;
  'pin': HTMLButtonElement;
  'save': HTMLButtonElement;
  'copy': HTMLButtonElement;
  'annotation': HTMLDialogElement;
  'annotation-value': HTMLTextAreaElement;
  'recognition': HTMLDialogElement;
  'recognition-value': HTMLTextAreaElement;
  'copy-text': HTMLButtonElement;
}

export function mountOverlay(root: HTMLElement): () => void {
  const element = <Key extends string>(id: Key) =>
    root.querySelector('#' + id) as Key extends keyof Controls ? Controls[Key] : HTMLElement;
  const listeners = new AbortController();
  const surface = element('surface');
  const desktop = element('desktop');
  const context = desktop.getContext('2d');
  const frame = element('frame');
  const tools = element('tools');
  const dimensions = element('dimensions');
  const startActions = element('start-actions');
  const loupe = element('loupe');
  const loupeContext = element('loupe-canvas').getContext('2d');
  const toolKeys = { v: 'select', r: 'rect', o: 'ellipse', a: 'arrow', p: 'pen', t: 'text', m: 'pixel', s: 'step', h: 'spotlight' };
  let image: HTMLCanvasElement | HTMLImageElement | null, selection: Rect, preview: Mark;
  let gesture: { type: 'resize' | 'move' | 'new' | 'mark'; edge?: string; start: Point; initial?: Rect; pointerId?: number };
  let lastArea: Rect | null = null;
  let marks: Mark[] = [], undone: Mark[] = [], mode = 'select';
  let busy = false, loading = false, queued = false;

  function announce(message) {
    const hint = element('hint');
    hint.textContent = message;
    hint.hidden = !message;
  }

  function choose(tool) {
    mode = tool;
    surface.dataset.tool = tool;
    for (const button of tools.querySelectorAll<HTMLButtonElement>('[data-tool]')) {
      button.setAttribute('aria-pressed', String(button.dataset.tool === tool));
    }
  }

  function bounds(a, b) {
    return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), w: Math.abs(a.x - b.x), h: Math.abs(a.y - b.y) };
  }

  function clamp(value, low, high) { return Math.max(low, Math.min(value, high)); }

  function point(event) {
    return {
      x: clamp(event.clientX * desktop.width / innerWidth, 0, desktop.width),
      y: clamp(event.clientY * desktop.height / innerHeight, 0, desktop.height)
    };
  }

  function move(rect, dx, dy) {
    return {...rect, x: clamp(rect.x + dx, 0, desktop.width - rect.w), y: clamp(rect.y + dy, 0, desktop.height - rect.h)};
  }

  function resize(rect, edge, dx, dy) {
    let left = rect.x, top = rect.y, right = rect.x + rect.w, bottom = rect.y + rect.h;
    if (edge.includes('w')) left = clamp(left + dx, 0, right - 4);
    if (edge.includes('e')) right = clamp(right + dx, left + 4, desktop.width);
    if (edge.includes('n')) top = clamp(top + dy, 0, bottom - 4);
    if (edge.includes('s')) bottom = clamp(bottom + dy, top + 4, desktop.height);
    return { x: left, y: top, w: right - left, h: bottom - top };
  }

  function updateOutline() {
    frame.hidden = !selection;
    dimensions.hidden = !selection;
    tools.hidden = !selection || !!gesture;
    startActions.hidden = !!selection || !!gesture || loading;
    element('last-area').hidden = !lastArea;
    element('undo').disabled = busy || !marks.length;
    element('redo').disabled = busy || !undone.length;
    if (!selection) return;
    const sx = innerWidth / desktop.width;
    const sy = innerHeight / desktop.height;
    const x = selection.x * sx, y = selection.y * sy, width = selection.w * sx, height = selection.h * sy;
    Object.assign(frame.style, {left: x + 'px', top: y + 'px', width: width + 'px', height: height + 'px'});
    const area = pixelBounds(selection);
    dimensions.textContent = area.w + ' × ' + area.h;
    dimensions.style.left = clamp(x, 6, innerWidth - dimensions.offsetWidth - 6) + 'px';
    dimensions.style.top = Math.max(6, y - dimensions.offsetHeight - 6) + 'px';
    if (!tools.hidden) {
      const below = y + height + 9;
      const preferred = below + tools.offsetHeight <= innerHeight - 6 ? below : y - tools.offsetHeight - 8;
      tools.style.top = clamp(preferred, 6, Math.max(6, innerHeight - tools.offsetHeight - 6)) + 'px';
      tools.style.left = clamp(x + width - tools.offsetWidth, 6, innerWidth - tools.offsetWidth - 6) + 'px';
    }
  }

  function showLoupe(event: PointerEvent): void {
    if (!image || busy || (selection && gesture?.type !== 'new' && gesture?.type !== 'resize')) {
      loupe.hidden = true;
      return;
    }
    const p = point(event);
    const x = Math.min(desktop.width - 1, Math.floor(p.x));
    const y = Math.min(desktop.height - 1, Math.floor(p.y));
    const originX = x - 6, originY = y - 6;
    const left = Math.max(0, originX), top = Math.max(0, originY);
    const width = Math.min(desktop.width, originX + 13) - left;
    const height = Math.min(desktop.height, originY + 13) - top;
    loupeContext.clearRect(0, 0, 104, 104);
    loupeContext.imageSmoothingEnabled = false;
    loupeContext.drawImage(image, left, top, width, height, (left - originX) * 8, (top - originY) * 8, width * 8, height * 8);
    element('loupe-position').textContent = x + ', ' + y;
    loupe.hidden = false;
    const offset = 20;
    const position = (point: number, limit: number, size: number) =>
      clamp(point + (point + offset + size <= limit ? offset : -size - offset), 4, limit - size - 4);
    loupe.style.left = position(event.clientX, innerWidth, loupe.offsetWidth) + 'px';
    loupe.style.top = position(event.clientY, innerHeight, loupe.offsetHeight) + 'px';
  }

  function render() {
    queued = false;
    if (!image) return;
    context.clearRect(0, 0, desktop.width, desktop.height);
    context.drawImage(image, 0, 0);
    if (selection) {
      context.save();
      context.beginPath();
      context.rect(selection.x, selection.y, selection.w, selection.h);
      context.clip();
      if (gesture?.type !== 'new') for (const mark of marks) paint(context, mark);
      if (preview) paint(context, preview);
      context.restore();
    }
    updateOutline();
  }

  function nextRender() {
    if (!queued) {
      queued = true;
      requestAnimationFrame(render);
    }
  }

  function addMark(mark) {
    marks.push(mark);
    undone = [];
    render();
  }

  function markPoint(p) {
    return { x: clamp(p.x, selection.x, selection.x + selection.w), y: clamp(p.y, selection.y, selection.y + selection.h) };
  }

  surface.onpointerdown = event => {
    if (!image || busy || gesture || event.button !== 0) return;
    const start = point(event);
    const edge = (event.target as HTMLElement).dataset.edge;
    const inside = selection && start.x >= selection.x && start.y >= selection.y
      && start.x <= selection.x + selection.w && start.y <= selection.y + selection.h;

    announce('');
    if (selection && edge) {
      gesture = { type: 'resize', edge, start, initial: { ...selection } };
    } else if (inside && mode === 'select') {
      gesture = { type: 'move', start, initial: { ...selection } };
    } else if (!inside) {
      gesture = { type: 'new', start, initial: selection };
      selection = { x: start.x, y: start.y, w: 0, h: 0 };
    } else {
      const color = element('color').value;
      const width = clamp(3 * desktop.width / innerWidth, 2, 12);
      const mark: Mark = { type: mode, start, end: start, color, width, points: [start] };
      if (mode === 'step') {
        mark.number = 1 + marks.filter(item => item.type === 'step').length;
        addMark(mark);
        return;
      }
      if (mode === 'text') {
        const dialog = element('annotation');
        const input = element('annotation-value');
        input.value = '';
        dialog.returnValue = 'cancel';
        dialog.onclose = () => {
          const text = input.value.trim();
          if (dialog.returnValue === 'accept' && text) addMark({ ...mark, text });
        };
        dialog.showModal();
        return;
      }
      gesture = { type: 'mark', start };
      preview = mark;
    }
    gesture.pointerId = event.pointerId;
    surface.setPointerCapture(event.pointerId);
    render();
    showLoupe(event);
  };

  function updateGesture(event) {
    const p = point(event);
    const dx = p.x - gesture.start.x, dy = p.y - gesture.start.y;
    switch (gesture.type) {
      case 'new': selection = bounds(gesture.start, p); break;
      case 'move': selection = move(gesture.initial, dx, dy); break;
      case 'resize': selection = resize(gesture.initial, gesture.edge, dx, dy); break;
      case 'mark':
        preview.end = markPoint(p);
        if (preview.type === 'pen') preview.points.push(preview.end);
        break;
    }
  }

  surface.onpointermove = event => {
    if (gesture?.pointerId === event.pointerId) {
      updateGesture(event);
      nextRender();
    }
    showLoupe(event);
  };
  surface.onpointerup = event => {
    if (gesture?.pointerId !== event.pointerId) return;
    updateGesture(event);
    const finished = gesture;
    gesture = null;
    if (preview) {
      const mark = preview;
      preview = null;
      const rect = bounds(mark.start, mark.end);
      const line = mark.type === 'pen' || mark.type === 'arrow';
      if (line ? Math.max(rect.w, rect.h) > 2 || mark.points.length > 2 : Math.min(rect.w, rect.h) > 2) addMark(mark);
    }
    if (selection) selection = pixelBounds(selection);
    if (finished.type === 'new' && selection) {
      if (selection.w < 4 || selection.h < 4) selection = finished.initial;
      else {
        marks = [];
        undone = [];
        choose('select');
      }
    }
    if (!selection) showStartHint();
    showLoupe(event);
    render();
  };
  function cancelGesture(): void {
    const active = gesture;
    if (!active) return;
    if (active.type !== 'mark') selection = active.initial;
    gesture = preview = null;
    if (surface.hasPointerCapture(active.pointerId)) surface.releasePointerCapture(active.pointerId);
    loupe.hidden = true;
    if (!selection) showStartHint();
    render();
  }
  surface.onpointercancel = event => { if (gesture?.pointerId === event.pointerId) cancelGesture(); };
  surface.onpointerleave = () => { loupe.hidden = true; };
  surface.ondblclick = () => { if (mode === 'select' && selection) element('copy').click(); };

  function undo(redo = false) {
    const from = redo ? undone : marks;
    const to = redo ? marks : undone;
    if (busy || !from.length) return;
    to.push(from.pop());
    render();
  }

  async function png(rect = selection) {
    render();
    const { x, y, w, h } = pixelBounds(rect);
    const output = document.createElement('canvas');
    output.width = w;
    output.height = h;
    output.getContext('2d').drawImage(desktop, x, y, w, h, 0, 0, w, h);
    const blob = await new Promise<Blob | null>(resolve => output.toBlob(resolve, 'image/png'));
    if (!blob) throw new Error('无法编码截图');
    return new Uint8Array(await blob.arrayBuffer());
  }

  /** 选区的原始像素快照（DPIX）：复制、贴图、继续编辑、长图都走它，不再先编 PNG。 */
  function snapshot(rect = selection) {
    render();
    const { x, y, w, h } = pixelBounds(rect);
    return snapshotBytes(desktop, x, y, w, h);
  }

  async function run(task) {
    if (busy || gesture) return;
    busy = true;
    loupe.hidden = true;
    try { await task(); }
    catch (error) { announce(String(error.message || error)); }
    finally { busy = false; if (image) updateOutline(); }
  }

  function clear() {
    image = selection = gesture = preview = null;
    lastArea = null;
    marks = [];
    undone = [];
    loupe.hidden = true;
    desktop.width = desktop.height = 1;
    updateOutline();
  }

  async function dismiss() {
    await invoke('close_capture_overlay');
    clear();
  }

  function showStartHint(): void {
    announce(lastArea ? '拖动框选 · L 上次选区 · Esc 取消' : '拖动框选 · Esc 取消');
  }

  /** 等画面真的合成出一帧：隐藏窗口里 rAF 也在跑；万一被节流就超时先显示，不能卡住。 */
  function nextPaint(): Promise<void> {
    return new Promise(resolve => {
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        resolve();
      };
      const timer = setTimeout(finish, 120);
      requestAnimationFrame(() => requestAnimationFrame(finish));
    });
  }

  function useLastArea(): void {
    if (!image || selection || busy || gesture || !lastArea) return;
    selection = { ...lastArea };
    choose('select');
    loupe.hidden = true;
    announce('');
    render();
  }

  function recordSelection(): void {
    rememberArea(desktop.width, desktop.height, selection);
  }

  function output(command: string) {
    return () => run(async () => {
      if (!selection) return;
      // 保存要落 PNG 文件；复制、贴图、继续编辑都发像素快照。
      const result = command === 'save_capture'
        ? await saveCapture(await png())
        : await invoke(command, snapshot());
      if (command === 'save_capture' && !result) return;
      recordSelection();
      if (command === 'edit_capture_overlay') clear();
      else await dismiss();
    });
  }

  element('copy').onclick = output('copy_capture');
  element('save').onclick = output('save_capture');
  element('edit').onclick = output('edit_capture_overlay');
  element('scroll').onclick = () => run(async () => {
    if (!selection) return;
    const screen = await invoke<Region>('capture_display_size');
    if (!screen.width || !screen.height) throw new Error('无法读取主屏幕尺寸');
    const sx = desktop.width / screen.width;
    const sy = desktop.height / screen.height;
    const x = Math.round(selection.x / sx), y = Math.round(selection.y / sy);
    const right = Math.min(screen.width, Math.round((selection.x + selection.w) / sx));
    const bottom = Math.min(screen.height, Math.round((selection.y + selection.h) / sy));
    if (right - x < 2 || bottom - y < 2) throw new Error('请拖出更大的范围');
    const bytes = snapshot({ x: x * sx, y: y * sy, w: (right - x) * sx, h: (bottom - y) * sy });
    await invoke('set_capture_overlay_region', { region: { x, y, width: right - x, height: bottom - y } });
    await invoke('edit_capture_overlay', bytes);
    recordSelection();
    clear();
  });
  element('pin').onclick = output('pin_capture');
  element('dismiss').onclick = () => run(dismiss);
  element('cancel-start').onclick = () => run(dismiss);
  element('last-area').onclick = useLastArea;
  element('open-workbench').onclick = () => run(async () => {
    await dismiss();
    await invoke('open_capture');
  });
  element('undo').onclick = () => undo();
  element('redo').onclick = () => undo(true);
  for (const button of tools.querySelectorAll<HTMLButtonElement>('[data-tool]')) button.onclick = () => choose(button.dataset.tool);
  element('ocr').onclick = () => run(async () => {
    if (!selection) return;
    announce('正在本机识别文字…');
    const text = await invoke<string>('recognize_capture', await png());
    announce(text ? '' : '选区中没有识别到文字');
    if (text) {
      element('recognition-value').value = text;
      element('recognition').showModal();
    }
  });
  element('copy-text').onclick = () => run(async () => {
    await invoke('copy_recognized_text', { text: element('recognition-value').value });
    element('recognition').close();
    recordSelection();
    await dismiss();
  });

  document.addEventListener('keydown', event => {
    if (root.querySelector('dialog[open]') || event.target instanceof HTMLInputElement || busy) return;
    const key = event.key.toLowerCase();
    if (key === 'escape') {
      event.preventDefault();
      if (gesture) cancelGesture();
      else run(dismiss);
      return;
    }
    if (gesture) return;
    if (!selection && key === 'l' && !event.metaKey && !event.altKey && !event.ctrlKey) {
      event.preventDefault();
      useLastArea();
      return;
    }
    if (!selection) return;
    if (key === 'enter' && !(event.target as HTMLElement).closest('button')) { event.preventDefault(); element('copy').click(); return; }
    if ((event.metaKey || event.ctrlKey) && key === 'z') { event.preventDefault(); undo(event.shiftKey); return; }
    if ((event.metaKey || event.ctrlKey) && (key === 'c' || key === 's')) {
      event.preventDefault();
      element(key === 'c' ? 'copy' : 'save').click();
      return;
    }
    if (event.metaKey || event.altKey || event.ctrlKey) return;
    if (toolKeys[key]) { event.preventDefault(); choose(toolKeys[key]); return; }
    const directions = { arrowleft: [-1, 0], arrowright: [1, 0], arrowup: [0, -1], arrowdown: [0, 1] };
    if (directions[key]) {
      event.preventDefault();
      const [dx, dy] = directions[key].map(value => value * (event.shiftKey ? 10 : 1));
      selection = move(selection, dx, dy);
      render();
    }
  }, { signal: listeners.signal });

  async function load() {
    if (loading) return;
    loading = true;
    try {
      const bytes = await invoke<ArrayBuffer>('take_capture_overlay');
      if (!bytes.byteLength) return;
      clear();
      // 后端直接给像素快照（DPIX）：putImageData 画进离屏 canvas，不再解码 PNG。
      const next = snapshotCanvas(bytes);
      if (!next) throw new Error('无法读取屏幕截图');
      image = next;
      desktop.width = next.width;
      desktop.height = next.height;
      lastArea = readLastArea(desktop.width, desktop.height);
      choose('select');
      render();
      showStartHint();
      // 画完、并且等画面真的出了一帧再让窗口现身：先显示再画，用户会看到一屏空白页面
      // （白屏一闪）；只画完就显示，首帧仍是空页面，要等合成器下一帧才换上新画面（实测 ~70 ms）。
      await nextPaint();
      await invoke('show_capture_overlay');
    } catch (error) {
      announce(String(error.message || error));
      // 画面没画出来时窗口还是隐藏的，收起覆盖层并恢复原来的窗口，别把用户晾在看不见的状态里。
      await invoke('close_capture_overlay').catch(() => {});
    } finally {
      loading = false;
      updateOutline();
    }
  }

  window.addEventListener('resize', updateOutline, { signal: listeners.signal });
  window.addEventListener('disklens-overlay-ready', load, { signal: listeners.signal });
  window.addEventListener('focus', load, { signal: listeners.signal });
  load();
  return () => listeners.abort();
}
