# 截图延迟排查与优化

按下快捷键到选区可见、选好区域到进剪贴板，这两段都太长。本文记录实测出来的延迟来源和对应的改法：**截图内部不再走 PNG，改成原始像素直接传**，并去掉没有必要的等待。

## 1. 现状调研

Windows 开发机（2560×1440，debug 构建）对整屏抓图和编码逐段计时，`capture::tests::timing_bench`（临时）测得：

| 步骤 | 耗时（debug） | 说明 |
| --- | --- | --- |
| `win::grab(None)` | ~405 ms | 其中 GDI（BitBlt + GetDIBits）~45 ms，剩下 ~360 ms 是逐像素 `swap(0,2)` 的 B/R 互换 |
| `win::write_png`（默认压缩） | ~2500 ms | 全屏 PNG 编码，debug 下被放大了两个数量级 |
| `read_capture_png` | ~0 ms | 读回 |
| 浏览器 `canvas.toBlob('image/png')` | ~143 ms | 全屏，WebView2 |
| WebView 解码 PNG（`new Image()`） | 数十 ms | `<img>` 加载 blob URL |

WebView 侧同一台机器对比（同一块 3.7M 像素画布）：

| 操作 | 耗时 |
| --- | --- |
| 3.7M 像素 u32 交换 B/R | 8–13 ms |
| `putImageData`（整屏） | 8 ms |
| `getImageData`（整屏） | 0.3 ms |
| `drawImage` 裁 800×600 | 0.2 ms |

所以延迟不是抓屏本身，而是「**抓完先编码成 PNG → 传给 WebView → WebView 再解码回一张图**」这一来一回，外加两处多余等待。

其他来源（读代码确认）：

| 位置 | 现象 |
| --- | --- |
| `capture/mod.rs` `snapshot_overlay` 的 Windows 分支 | 抓屏前无条件 `sleep(120ms)`。但 `PreserveScreen`（快捷键路径）根本不隐藏窗口，这 120ms 纯属白等（`HideEditor` 已有自己的 250ms）。 |
| `capture/mod.rs` `read_screen` 的 Windows 分支 | 非延时且非窗口模式下 `sleep(120ms)`「给隐藏窗口后的合成器留出刷新时间」。工作台抓屏前确实隐藏了窗口，保留。 |
| `ui/screenshots/*-controller.ts` 的 `png()` | 选完区域按回车复制 / 贴图 / 继续编辑，都先把选区 `toBlob('image/png')` 再交给 Rust `decode_rgba` 解回像素。`decode_rgba` 在 debug 下解一张全屏 PNG 要几百毫秒。 |
| `capture/mod.rs` `copy_image` 的 `dib_from_rgba` | 逐像素 `extend_from_slice` 构造 DIB，debug 下几百万像素也是几百毫秒。 |
| `capture/mod.rs` `read_screen`（Windows） | 工作台抓屏是 `write_png` 再 `read_capture_png`：抓屏本身 40ms，编码 2.5s。 |
| `capture/mod.rs` `record_shot` | 截图历史（默认关闭）在命令返回前同步做：写 PNG 文件 + 解码 PNG 做缩略图。打开后会拖慢复制/贴图。 |

## 2. 方案

### 2.1 截图像素，统一走一个「快照」格式

新增像素快照 `Snapshot { width, height, rgba }`（`capture/mod.rs`）。IPC 上用原始字节：

```text
"DPIX" | width: u32 LE | height: u32 LE | RGBA 像素（每像素 4 字节，行优先，自上而下）
```

- Rust 侧 `Snapshot::wire()` / `Snapshot::from_wire()`；
- 前端 `ui/shared/snapshot.ts`：`snapshotCanvas(buffer)` 把快照 `putImageData` 进一张 canvas，`snapshotBytes(canvas, x, y, w, h)` 把画布一块区域打成快照字节；
- 接收截图的命令（`copy_capture`、`pin_capture`、`edit_capture_overlay`）先看魔数：`DPIX` 走快照，其它按 PNG 处理（`decode_png_snapshot`），旧路径和外部 PNG 仍然能收。

改哪些环节：

| 环节 | 之前 | 之后 |
| --- | --- | --- |
| 快捷键 / 工作台区域 → 覆盖层背景 | `snapshot_overlay` 写 PNG 到临时文件 → 读回 → 传 WebView → `<img>` 解码 | `Snapshot` 直接传 → `putImageData` |
| 工作台「主屏幕 / 固定范围 / 窗口 / 系统框选」 | `read_screen` 写 PNG → 传 WebView → 解码 | `Snapshot` 直接传 → `putImageData` |
| 选区「复制」/「贴图」/「继续编辑」/ 长图 | 浏览器 `toBlob` PNG → Rust 解码 | 浏览器 `getImageData` → 快照 → Rust 直接用 |
| 贴图窗口（`take_pin`） | PNG → `<img>` | 快照 → canvas |
| 保存 PNG、OCR | 保持 PNG（要文件 / 要识别引擎吃 PNG） | 不变 |
| 截图历史 | 同步写 + 缩略图 | 一律丢后台线程，不挡截图；从快照进来时在后台编码 PNG |

### 2.2 去掉逐像素的慢循环

- Windows 抓屏 `capture_rect`：B/R 互换改成按 `u32` 切片一次换两个通道（一行 `word = (v & 0xFF00FF00) | ((v & 0x00FF0000) >> 16) | ((v & 0x0000_00FF) << 16)`），实测 360 ms → 33 ms（debug）。
- `dib_from_rgba` 同样改成「按行倒序 `extend_from_slice` + 一次 u32 换位」，并把 alpha 置为不透明（`| 0xFF000000`），不再逐像素 push。
- 快照统一为 RGBA（macOS 从 PNG 解出就是 RGBA），前端不需要再判平台换通道。

### 2.3 去掉不必要的等待

- `snapshot_overlay` Windows 分支删掉无条件 `sleep(120ms)`：`PreserveScreen` 没有隐藏窗口，`HideEditor` 的 250ms 保留在 `pause` 里。
- 覆盖层在动作（复制 / 贴图 / 保存）完成后立即 `dismiss()`，这条没变；有了快照路径，「复制」这段只有一次 `getImageData` + 一次 IPC，几十毫秒，不需要提前隐藏。

### 2.4 边界

- 保存 PNG 仍由浏览器编码（`toBlob`），因为要落盘成文件；OCR 仍传 PNG（两端识别引擎都吃 PNG）。
- 截图历史打开时会把快照在后台编成 PNG 存储；缩略图生成保持原逻辑（后台）。
- `copy_capture` / `pin_capture` 收到 PNG 仍然兼容（`decode_png_snapshot`）。`shot_copy`（历史里复制）和 `shot_pin`（历史里重新贴图）都是从 PNG 回来，也走解码。
- 不改抓屏手段本身（仍是 GDI `BitBlt`），不改 macOS 的 `screencapture` 命令行路径，只改快照之后的数据流。

## 3. 落点

| 文件 | 改动 |
| --- | --- |
| `src-tauri/src/capture/mod.rs` | `Snapshot` 与 wire 格式、`decode_png_snapshot` / `encode_png_snapshot`、`snapshot_from_request`；`snapshot_overlay` / `read_screen` 返回 `Snapshot`；`take_capture_overlay` / `take_pin` 回快照；`copy_capture` / `pin_capture` / `edit_capture_overlay` 收快照；`record_shot` 改后台线程（`ShotImage::Png` / `ShotImage::Pixels`）；`timing_bench` 手动计时用例。 |
| `src-tauri/src/capture/win.rs` | `swap_red_blue`（u32 快路径）；`copy_rgba`；`dib_from_rgba` 重写；删掉 `decode_rgba` / `copy_image`，统一走 `capture` 的 `decode_png_snapshot`。 |
| `Cargo.toml` | `[profile.dev.package.png]`、`[profile.dev.package.fdeflate]` 的 `opt-level = 3`：开发构建里 PNG 编码从 2.1 s 降到 0.25 s（3.7M 像素），截图历史的缩略图与 macOS 剪贴板编码受益。 |
| `ui/shared/snapshot.ts` | 新增：DPIX 快照的编解码（`snapshotCanvas` / `snapshotBytes` / `isSnapshot`）。 |
| `ui/screenshots/overlay-controller.ts` | 背景用 `snapshotCanvas`；复制 / 贴图 / 继续编辑 / 长图用 `snapshotBytes`；保存和 OCR 仍用 `png()`。 |
| `ui/screenshots/capture-controller.ts` | `bytesImage` 兼容快照与 PNG；`acceptBytes` / 主屏幕抓取改用它；复制 / 贴图发快照。 |
| `ui/screenshots/PinApp.vue`、`capture.css` | 贴图窗口改用 canvas 显示快照（`.pin-view img, .pin-view canvas` 同一套样式）。 |
| `.gitignore`、`AGENT.md` | 登记本文档。 |

## 4. 实测

### 4.1 改前（Windows 开发机，debug 构建，显示器 3840×2160 物理像素）

| 步骤 | 耗时（debug） | 说明 |
| --- | --- | --- |
| `win::grab(None)` | ~405 ms（3.7M 像素） | 其中 GDI（BitBlt + GetDIBits）~45 ms，剩下 ~360 ms 是逐像素 `swap(0,2)` 的 B/R 互换；8.3M 像素按比例放大 |
| `win::write_png`（默认压缩） | ~2500 ms（3.7M 像素） | 全屏 PNG 编码，debug 下被放大了两个数量级 |
| 覆盖层前 `sleep(120ms)`（Windows） | 120 ms | 无条件等待 |
| WebView `canvas.toBlob('image/png')` | ~143 ms（全屏） | 复制 / 贴图 / 继续编辑前都先编 PNG |
| WebView 解码 PNG（`new Image()`） | 数十 ms | `<img>` 加载 blob URL |

整条「按快捷键 → 覆盖层可框选」在 debug 构建里约 **6.6 s**（GDI 抓屏约 0.9 s + PNG 编码约 5.6 s + 等待）。

WebView 侧同一台机器对比（同一块 3.7M 像素画布，`jsperf` 探针）：

| 操作 | 耗时 |
| --- | --- |
| 3.7M 像素 u32 交换 B/R | 8–13 ms |
| `putImageData`（整屏） | 8 ms |
| `getImageData`（整屏） | 0.3 ms |
| `drawImage` 裁 800×600 | 0.2 ms |

### 4.2 改后

`timing_bench`（Windows，debug，3.7M 像素）：`win::grab` 405 → **73 ms**（u32 换位 33 ms + GDI 45 ms）；`encode_png_snapshot` 2128 → **246 ms**（dev 依赖开优化后）；`decode_png_snapshot` 376 → **20 ms**（同上）。

扫描结果：`encode_png_snapshot`（release，3.7M 像素）13 ms / 804 KB；`decode_png_snapshot` 19 ms；`win::grab` 62 ms。

实机（debug，3840×2160，CDP 计时）：

| 段 | 耗时 |
| --- | --- |
| 触发 → 覆盖层窗口可见并派发事件（抓 8.3M 像素 + 显示 + eval） | **181 ms** |
| 事件 → 画面就绪（`take_capture_overlay` 回传 33 MB 快照 482 ms + `putImageData` 5 ms） | **488 ms** |
| 合计（触发 → 画面可框选） | **~670 ms** |
| 选区「复制」→ 覆盖层关闭、剪贴板可读（选中 750×450） | **~145 ms**（改前含 `toBlob` + Rust 解码） |

其它实机核对：覆盖层画布 3840×2160、提示条正常；选区拖动出 750×450 尺寸；剪贴板图片 750×450 且像素颜色与屏幕一致（无 B/R 互换）；贴图窗口 canvas 与像素颜色一致。

### 4.3 主要剩余延迟

- **IPC 传输 33 MB 快照约占 480 ms**（约 70 MB/s）。实测 `capture_screen`：display 33 MB 758 ms、fixed 1.9 MB 309 ms（同样 120 ms 等待 + 抓屏），差值即传输。
- 试过把传输拆成 4×8 MB 并行：471 → 298 ms（1.6×），收益与复杂度不成比例，没做。
- 试过 release 下压缩后再传：PNG Fast 13 ms / 804 KB（3.7M 像素），总耗时约 250 ms，但 debug 下压缩要 246 ms（3.7M）/ 约 550 ms（8.3M），比原始像素更慢——两个构建的最优路径不同，目前统一走原始像素。

### 4.4 后续可做

- 快照传 3 字节 RGB（省 25%）。
- 覆盖层改用透明窗：窗口只显示框选与提示，实时看桌面；选区确认时由 Rust 裁剪内存里的快照，按需取小块给放大镜。这样干脆不传整屏像素。
- 抓屏换 `CreateDIBSection` 直接 BitBlt 到位图（省掉 `GetDIBits` 的一次拷贝）或 DXGI Desktop Duplication。

## 5. 不做

- 不改抓屏为 DXGI Desktop Duplication（收益主要是多帧连抓 / 录屏，单帧 GDI 已经 ~45ms）。
- 不引入 WebCodecs 或硬件解码。
- 不动 macOS 的 `screencapture` 进程方案（macOS 的 `dl_write_display_png` 流程不变，拿到 PNG 后转快照）。
- 不改保存 PNG 与 OCR 的输入格式（仍传 PNG）。
