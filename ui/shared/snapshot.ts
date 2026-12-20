/**
 * 像素快照：后端抓屏后不再编码 PNG，直接把原始像素传给前端画到 canvas。
 *
 * IPC 字节布局（小端）：`DPIX` | width u32 | height u32 | RGBA 像素（每像素 4 字节，行优先，自上而下）。
 * 后端 `capture::Snapshot::wire()` 生成，这里负责反向读取与生成。
 */

const SNAPSHOT_MAGIC = 0x58495044; // 'DPIX' 小端
export const SNAPSHOT_HEADER = 12;

export function isSnapshot(buffer: ArrayBuffer): boolean {
  if (buffer.byteLength < SNAPSHOT_HEADER) return false;
  return new DataView(buffer).getUint32(0, true) === SNAPSHOT_MAGIC;
}

/** 把 DPIX 快照画进一张同尺寸的离屏 canvas；不是快照、或长度对不上时返回 null。 */
export function snapshotCanvas(buffer: ArrayBuffer): HTMLCanvasElement | null {
  if (!isSnapshot(buffer)) return null;
  const view = new DataView(buffer);
  const width = view.getUint32(4, true);
  const height = view.getUint32(8, true);
  if (!width || !height || buffer.byteLength !== SNAPSHOT_HEADER + width * height * 4) return null;
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const pixels = new Uint8ClampedArray(buffer, SNAPSHOT_HEADER, width * height * 4);
  canvas.getContext('2d')!.putImageData(new ImageData(pixels, width, height), 0, 0);
  return canvas;
}

/** 把 canvas 的一块区域打包成 DPIX 快照字节（复制、贴图、继续编辑都发这个）。 */
export function snapshotBytes(source: HTMLCanvasElement, x: number, y: number, w: number, h: number): Uint8Array {
  const data = source.getContext('2d')!.getImageData(x, y, w, h).data;
  const out = new Uint8Array(SNAPSHOT_HEADER + data.byteLength);
  out.set([0x44, 0x50, 0x49, 0x58], 0); // 'D' 'P' 'I' 'X'
  const view = new DataView(out.buffer);
  view.setUint32(4, w, true);
  view.setUint32(8, h, true);
  out.set(data, SNAPSHOT_HEADER);
  return out;
}