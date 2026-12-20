# 贴图增强：缩放、透明度与鼠标穿透

把「置顶贴图」从一张静态图片补成一扇可操作的浮窗：滚轮缩放、Ctrl+滚轮调透明度、双击或按 `T` 切换鼠标穿透、`Esc` 关闭。对应[功能清单](FEATURE-BACKLOG.md)的 F6。

## 1. 现状调研

| 位置 | 现状 | 结论 |
| --- | --- | --- |
| `src-tauri/src/capture/mod.rs` `pin_capture` | 建贴图窗口时只设 `always_on_top` 与尺寸上限（600×440 内等比缩小），窗口不透明、有系统标题栏，没有缩放/透明/穿透命令。 | 需要新增窗口级命令与透明窗。 |
| `ui/screenshots/PinApp.vue` | 只把 `take_pin` 拿到的字节渲染成一张 `<img>`，没有任何交互。 | 交互全部在前端，窗口尺寸变化交给后端。 |
| `ui/screenshots/capture.css` `body.pin-view` | 背景写死 `var(--sidebar)`，窗口本身不透明。 | 透明要窗口 + CSS 两层同时透明。 |
| `src-tauri/tauri.conf.json` | 没有 `macOSPrivateApi`，`tauri` 依赖没有 `macos-private-api` 特性。 | 透明窗在 macOS 上需要这个开关（见第 3 节）。 |

## 2. 交互一览

| 操作 | 效果 |
| --- | --- |
| 滚轮 | 缩放：窗口等比放大 / 缩小（每次 1.1 倍），内容中心留在原处 |
| 鼠标悬停 | 右上角浮出工具栏：`−` `+`、透明度滑块、`穿透`、`关闭`、原始尺寸角标（如 `420 × 260`） |
| `Ctrl` + 滚轮 | 透明度 ±5%（20%–100%），贴着窗口背景透出身后的内容 |
| 双击图片 / 点「穿透」/ 按 `T` | 切换鼠标穿透；穿透时工具栏收起，底部提示「鼠标穿透中 · 按 T 恢复」 |
| `Esc` / 点「关闭」 | 关闭这张贴图 |
| `+` / `=` / `-` | 放大 / 缩小 |
| `0` | 透明度回到 100% |

窗口仍有系统标题栏，可以拖动与按系统按钮关闭。工具栏上的双击不算穿透。

## 3. 实现

### 3.1 窗口级命令

| 命令 | 作用 |
| --- | --- |
| `zoom_pin(factor)` | `scaled_pin_size` 按比例算新尺寸：单次倍率限 0.2–5.0，宽高各夹在 80–8000 物理像素；先按原外框中心把窗口左上角挪回一半差值，再 `set_size`，所以缩放时内容中心不动。 |
| `pin_click_through(ignore)` | `set_ignore_cursor_events(ignore)`。开启后鼠标事件落到身后的窗口，键盘仍可操作（窗口保持焦点时 `T` 可恢复）。 |
| `close_pin()` | 关闭贴图窗口。 |

三个命令都先校验窗口标签必须以 `pin-` 开头（`pin_window`），别处调用直接返回「贴图窗口不可用」。贴图窗口的内容仍走原来的 `take_pin` 一次性读取，读完即从 `state.pins` 移除。

### 3.2 透明窗口

贴图的透明度要「透出身后的内容」，窗口本身必须是透明的：

- `pin_capture` 建窗口时 `.transparent(true)`。
- `tauri.conf.json` 打开 `app.macOSPrivateApi: true`，`Cargo.toml` 的 `tauri` 特性补 `macos-private-api`（缺一个 `cargo build` 会报特性与配置不匹配；Tauri 2.12.1 之后该特性本身已是空操作，但配置与特性仍需一致）。
- CSS：`html:has(> body.pin-view)` 与 `body.pin-view` 都设透明背景，图片的 `opacity` 才能露出后面。

Windows 上透明窗走 DWM 的「模糊区为空」（`DwmEnableBlurBehindWindow`）方案，没做额外处理。

### 3.3 前端

`PinApp.vue` 在原来的 `<img>` 外套一层 `.pin-stage`，监听 `wheel`（`passive: false`，`preventDefault`）、`dblclick` 与 `window.keydown`。透明度是 CSS 的 `opacity`（0.2–1，步进 0.05），`Ctrl+滚轮` 与工具栏滑块共用同一个 `clampOpacity`。穿透状态由后端成功后回写 `clickThrough`，工具栏随之隐藏并显示提示。

## 4. 边界与已知限制

- 缩放只改窗口大小，不重采样原图：放大后是平台缩放显示，清晰度到原始像素为止。
- 鼠标穿透后，点击与悬停都穿过贴图；要恢复交互，贴图窗口需保持焦点并按 `T`，或先切回该窗口（`Alt+Tab` / `⌘Tab`）再按 `T`。不提供「穿透后仍可点」的中间态。
- 透明窗口在少数系统上可能回退为不透明背景，此时透明度只表现为「在面板上变淡」。
- 贴图之间没有分组/批量管理（`state.pins` 已按 `pin-N` 编号，后续可基于它做）。
- 透明窗依赖 `macOSPrivateApi`；若将来上架 Mac App Store 需要重新评估。

## 5. 验证

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test --bin disklens -- --skip windows_`、`npm run typecheck`、`npm run ui:build` 全通过。
- 新增 `scaled_pin_size_keeps_ratio_and_clamps_bad_factors`：1.5 倍等比、1.0 倍不变、太小夹到 80、因子 0 / 9 / NaN 返回 `None`、没有宽高不能缩放。
- Windows 开发机（debug 版，`--remote-debugging-port` + UIA）实测：
  - 贴图窗口背景透明，透明度 0.9 时能看到身后的窗口内容；`html`/`body` 计算背景为 `rgba(0, 0, 0, 0)`。
  - 悬停出工具栏（`− + 透明 [滑块] 穿透 关闭 420 × 260`），按钮在 UIA 树里可见。
  - 滚轮：`420×260 → 462×286`；点「放大」同样 1.1 倍。
  - `Ctrl+滚轮`：`opacity 1 → 0.95 → 0.9`。
  - 点「穿透」后窗口扩展样式出现 `WS_EX_TRANSPARENT`，提示「鼠标穿透中 · 按 T 恢复」并收起工具栏；按 `T` 恢复、`Esc` 关闭；双击图片同样进入穿透。
- 未做：macOS 的透明窗与穿透实机验证（`macOSPrivateApi` 在 macOS 上是开关，本机无法判定）。

## 6. 不做

- 旋转、翻转、贴图分组、贴图缩略图列表。
- 缩放时重采样图片。
- 穿透状态持久化（关窗即忘）。