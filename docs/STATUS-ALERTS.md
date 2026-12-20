# 系统阈值提醒：内存与启动卷占用

在后台上限看内存与启动卷两项占用，越过设定阈值时发一条系统通知；同一项 30 分钟内最多一条。对应[功能清单](FEATURE-BACKLOG.md)的 C2。

## 1. 现状调研

| 位置 | 现状 | 结论 |
| --- | --- | --- |
| `src-tauri/src/settings.rs` | `CaptureSettings` 管 `shortcut` / `delay` / `output` / `trends` 四段，命令各自落盘同一个 `capture-settings.json`。 | 加一段 `status_alert`，旧文件靠 `#[serde(default)]` 补默认值。 |
| `src-tauri/src/status/mod.rs` `Sampler` | 已经有内存与磁盘读数，但每次采样还会刷新 CPU、进程、网络、传感器。 | 阈值检查不需要那么重，单独给一个只刷内存与卷容量的 `pressure()`。 |
| `src-tauri/src/main.rs` | 已有「应用趋势」的异常增长提醒：`tauri-plugin-notification` 已接入，`app.notification().builder()` 直接可用。 | 通知复用插件，不新增依赖。 |
| `ui/workspace/SettingsCenter.vue` | 「提醒」分组只有应用趋势的阈值与窗口。 | 同组追加「系统状态」小节。 |
| 全项目 | 没有任何「上次提醒时间」记录。 | 冷却只需要进程内的 `HashMap<Kind, Instant>`，重启即清。 |

## 2. 判定口径

- **只看两项**：内存使用率（已用 / 总量）与启动卷使用率（已用 / 总量），由 `alerts::evaluate` 纯函数判定；达到阈值也算越过。
- **阈值**：整数百分比，各自可设，限制 10–99，默认内存 85%、启动卷 90%。内存阈值按使用率而非绝对量，跨内存大小的机器通用。
- **启动卷的选法**：macOS 取 `/System/Volumes/Data`（退回 `/`），Windows 取 `SystemDrive` 对应卷（退回第一个卷）——与状态页的「启动卷」卡片同源，从 `Sampler` 抽成了 `startup_disk` 共用。
- **默认关闭**，需要在「设置 → 提醒 → 系统状态」里打开，打开后按钮旁提示「内存或磁盘接近上限时会发系统通知」。
- 数值文案：容量按 1024 进制，≥1 GB 保留一位小数（如 `14.9 GB`），≥1 MB 取整 MB，再小用 KB。

## 3. 去重与采样

- **冷却**：`AlertLog::due` 按种类记上次提醒的 `Instant`，30 分钟内同种类不再发；内存与启动卷互不影响。
- **采样**：`main.rs` 的 `setup` 里起一个异步循环，每 60 秒读一次设置；`enabled` 为假直接跳过。需要数据时在阻塞线程里调 `Sampler::pressure()`（`refresh_memory` + `disks.refresh(true)`），不刷新 CPU、进程、网络与传感器。
- **不改**：状态页自身的采样节奏与卡片不变；`pressure()` 只是追加的读取入口。
- 应用重启后冷却清零（内存里），同一分钟内最多一条；属于可接受的行为。

## 4. 设置项与存储

`capture-settings.json` 新增：

```json
"status_alert": { "enabled": false, "memory_percent": 85, "disk_percent": 90 }
```

- 命令：`save_status_alert(alert)`（校验并夹紧 10–99，写入后记一条 `log::info!`）。
- 前端：`readCaptureSettings` 的 `normalize` 把缺字段补成默认值，`saveStatusAlert` 保存后 `broadcast()` 通知其它窗口重读。
- 旧版本写出的文件没有这一段，读取时按 `#[serde(default)]` 得到「关闭、85%、90%」。

## 5. 界面与通知文案

设置中心「提醒」分组内新增「系统状态」：

- 勾选框「内存或启动卷接近上限时发系统通知」（`#status-alert`）
- 「内存使用率超过 __ %」（`#status-memory`）与「启动卷使用率超过 __ %」（`#status-disk`），关闭状态下禁用
- 提示：后台每分钟看一次内存与启动卷占用，越过阈值才发系统通知；同一项 30 分钟内最多一条。

通知标题「桌面脉搏 · 系统提醒」，正文：

| 种类 | 正文 |
| --- | --- |
| 内存 | `内存使用率 62%（9.9 GB / 15.9 GB），超过 85% 阈值` |
| 启动卷 | `启动卷已用 41%（剩余 172.5 GB / 共 293.0 GB），超过 90% 阈值` |

同时写一条 `log::info!("系统提醒：…")`，方便在日志里核对。Windows 开发版通知标题会显示为 PowerShell/脚本名（WinRT toast 需要已安装应用标识），安装版正常；这是插件已知行为，与应用趋势提醒一致。

## 6. 验证

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test --bin disklens -- --skip windows_`、`npm run typecheck`、`npm run ui:build` 全通过。
- `alerts.rs` 单测：四舍五入与总量为 0；等于阈值触发、低于阈值不触发、启动卷按剩余算；两项可同时触发；冷却 29 分钟挡住、30 分钟放行、不同项互不影响；容量文案 `14.9 GB` / `512 MB` / `2 KB`。
- `settings.rs` 单测：旧文件缺 `status_alert` 取默认值（关、85、90）；0 与 999 夹到 10 / 99。
- Windows 开发机（debug 版）实测：设置面板「提醒」分组出现「系统状态」三件控件；勾选后 `capture-settings.json` 写入 `enabled: true`；打开期间日志每分钟出现两条「系统提醒」（内存 60% / 启动卷 41%，阈值 10%），阈值调到默认 85/90 后不再触发。
- 未做：macOS 的通知权限与提示样式实机确认。

## 7. 不做

- CPU、GPU、温度、网络、电池、传感器等更多规则的阈值提醒。
- 静默时段、每项独立的冷却时长、重启后保留冷却。
- 通知点击回到状态页（应用趋势那套点击回页只对趋势通知生效）。