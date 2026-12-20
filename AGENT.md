# 桌面脉搏 · DeskPulse

桌面脉搏（DeskPulse）是一款 macOS 和 Windows 桌面应用。界面使用 Vue 3 和 TypeScript，Tauri 2 负责连接前端与 Rust 后端，Objective-C 桥接代码负责调用 macOS 原生 API。

系统设计、进程与窗口边界、平台契约和迁移计划见 [架构设计](docs/ARCHITECTURE.md)。新增设备互传的方案见 [互传架构](docs/DEVICE-HUB-ARCHITECTURE.md)。截图快捷键与延时截图设置见 [截图设置](docs/CAPTURE-SETTINGS.md)，Windows 截图链路见 [Windows 能力](docs/WINDOWS-PARITY.md)，托盘菜单入口见 [托盘菜单](docs/TRAY-MENU.md)，更新红点与一键更新见 [更新提示](docs/UPDATE-BADGE.md)，标题栏配色见 [窗口标题栏](docs/WINDOW-CHROME.md)，可切换的科技感配色与材质 token 见 [主题配色](docs/THEME-PALETTES.md)，按天记录的应用占用与增量口径见 [应用趋势](docs/APP-TRENDS.md)，异常增长阈值与提醒见 [趋势提醒](docs/TREND-ALERTS.md)，Windows 应用清理见 [Windows 应用清理](docs/WINDOWS-CLEANUP.md)，清理结果的统计口径见 [清理结果的空间语义](docs/CLEANUP-RESULT.md)，构建产物盘点见 [构建产物盘点](docs/BUILD-ARTIFACTS.md)，贴图增强见 [贴图增强](docs/PIN-ENHANCEMENTS.md)，系统阈值提醒见 [系统阈值提醒](docs/STATUS-ALERTS.md)，进程操作见 [进程操作](docs/PROCESS-ACTIONS.md)，截图历史见 [截图历史](docs/SHOT-HISTORY.md)，截图延迟的排查与快照传输见 [截图延迟](docs/CAPTURE-LATENCY.md)。

## 常用命令

在项目根目录运行以下命令。

| 命令 | 用途 |
| --- | --- |
| `npm ci` | 按锁文件安装依赖 |
| `npm run dev` | 在 `127.0.0.1:1420` 启动 Vite 并打开开发版应用 |
| `npm run typecheck` | 检查 TypeScript 和 Vue 模板类型 |
| `npm run ui:build` | 将五个前端入口构建到 `ui-dist/` |
| `npm run build` | 构建前端、编译 Rust 并为当前平台打包 |
| `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check` | 检查 Rust 代码格式 |

构建产物位于 `src-tauri/target/`。指定 `--target` 后，产物位于对应目标目录的 `release/bundle/` 下。源码位于 `ui/`、`src-tauri/src/` 和 `src-tauri/native/`，`ui-dist/`、`node_modules/`、`dist/` 和 `src-tauri/target/` 均为生成目录。

`npm run ui:build` 与 Rust 检查在 PR 上由 `.github/workflows/checks.yml` 覆盖：前端类型检查、`cargo fmt --check`、macOS 与 Windows 的 `cargo clippy -- -D warnings` 和 `cargo test`。Windows 的抓屏与热键用例需要可交互桌面会话，CI 里按名字跳过，本地仍默认执行。

## 跨平台打包

| 平台 | Rust 目标 | 打包产物 |
| --- | --- | --- |
| macOS Intel | `x86_64-apple-darwin` | `.app` |
| macOS Apple Silicon | `aarch64-apple-darwin` | `.app` |
| macOS 双架构 | `universal-apple-darwin` | 双架构 `.app` |
| Windows x64 | `x86_64-pc-windows-msvc` | NSIS 安装程序 `.exe` |
| Windows ARM64 | `aarch64-pc-windows-msvc` | NSIS 安装程序 `.exe` |

先用 `rustup target add <目标>` 安装 Rust 目标，再运行 `npm run build -- --target <目标>`。macOS 双架构包需要同时安装两个 Darwin 目标，并使用支持 arm64 的 Xcode SDK。Windows 打包需要相应架构的 MSVC C++ 工具和 Windows SDK，运行需要 WebView2。Windows 构建覆盖使用 `src-tauri/tauri.windows.conf.json`。

Windows 构建提供磁盘分析、系统状态、天气、互传、应用清理和截图（全局快捷键、区域选区、系统框选、当前窗口、主屏幕与固定区域、延时、贴图、OCR、复制与保存）。系统状态卡片里的 GPU 使用率、电池功率与健康度、温度、风扇、机型在两端都尽量给出：macOS 走 IOKit/SMC，Windows 走 PDH 性能计数器与 WMI，读不到时保持缺失（界面显示「—」）。应用清理两端都可用：macOS 走 `Library` 规则与废纸篓，Windows 走 `%LOCALAPPDATA%`、`%APPDATA%`、`%TEMP%` 规则与回收站；Windows 目录身份用卷序列号 + 文件索引，详见 [Windows 应用清理](docs/WINDOWS-CLEANUP.md)。截图命令层跨平台共用，Windows 的抓屏、剪贴板与全局热键在 `src-tauri/src/capture/win.rs`，按目标平台隔离编译；新增原生依赖时同样按平台拆分。Windows 的「窗口」截图取前台窗口：收起工作台后轮询 `GetForegroundWindow`（最多 3 秒），前台仍属本进程时按 Z 序取第一个其它应用窗口，矩形优先用 `DWMWA_EXTENDED_FRAME_BOUNDS` 并裁到虚拟桌面。

`.github/workflows/desktop-build.yml` 可手动运行，也可由 `v*` 标签触发。它使用现有 Tauri 构建入口和 sidecar 钩子生成 macOS 通用 DMG、Windows x64 与 ARM64 NSIS 安装程序，并验证主程序及 sidecar 的架构。工作流从 `src-tauri/target/<目标>/release/bundle/` 上传安装包到 Actions Artifacts；`release` job 汇总三个平台的产物、生成 `latest.json`，并为标签对应的版本建立草稿 Release，检查后一键发布即可。

## 更新签名

升级包用 minisign 签名，应用的公钥写在 `src-tauri/tauri.conf.json` 的 `plugins.updater.pubkey`，随二进制编译进去；私钥只保存在仓库的 GitHub Actions Secrets 里（`TAURI_SIGNING_PRIVATE_KEY` 存密钥字符串、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 存口令）。

- `bundle.createUpdaterArtifacts` 为 `true`，`tauri build` 在 CI 里用 Secrets 中的密钥自动为每个升级包生成 `.sig`。发布签名因此与具体机器无关：换电脑、换系统都不影响，只要 Secrets 还在就能签出同样的签名。
- 本地打包时需要自己设 `TAURI_SIGNING_PRIVATE_KEY`（密钥字符串，`signer sign` 只认字符串）与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，否则构建报错。
- 密钥丢失或口令忘记会导致无法再签出可被老版本接受的升级包，届时必须换新密钥并接受一次手动安装。私钥与口令必须在 Secrets 之外另做备份（密码管理器或离线介质），不要提交进仓库。
- `npm run updater:manifest -- <目录> [说明文件]`：给了密钥就先签再拼清单；没给密钥则要求每个包旁已有 `.sig`（CI 产出的形态），只拼清单。发布说明写在根目录 `RELEASE-NOTES.md`，同时用于 `latest.json` 的 `notes` 与 Release 正文。

## 源码入口

| 功能 | 对应文件或目录 |
| --- | --- |
| 主窗口、磁盘分析和缓存清理 | `ui/workspace/WorkspaceApp.vue`、`ui/workspace/storage.ts`、`src-tauri/src/scan/` |
| 缓存规则、清理守卫与 Windows 目录身份 | `src-tauri/src/scan/cache_rules/`、`src-tauri/src/scan/cleanup.rs`、`src-tauri/src/scan/guard.rs`、`src-tauri/src/scan/win.rs` |
| 主窗口状态面板和共享状态卡片 | `ui/workspace/DashboardPage.vue`、`ui/shared/StatusCards.vue`、`ui/shared/useStatus.ts`、`src-tauri/src/status/mod.rs` |
| 应用趋势页、按天快照与增量口径 | `ui/workspace/TrendsPage.vue`、`src-tauri/src/trends.rs` |
| 趋势提醒阈值、系统通知与去重 | `ui/workspace/SettingsDialog.vue`、`src-tauri/src/settings.rs`、`tauri-plugin-notification` |
| 应用图标、原生托盘和页面标识 | `src-tauri/icons/`、`ui/shared/brand.ts`、`ui/shared/assets/` |
| 互传 Tab、版本化状态和后台进程 | `ui/workspace/transfer/`、`ui/shared/device-hub/`、`src-tauri/src/device_hub/`、`crates/device-hub-*/` |
| 主题偏好和配色 | `ui/shared/theme.ts`、`ui/shared/style.css`、`ui/workspace/WorkspaceApp.vue`、`set_app_theme` |
| 主窗口右上角齿轮与 `⌘,` / `Ctrl+,` 键盘入口、设置中心五个分组、托盘「截图」子菜单 | `ui/workspace/SettingsCenter.vue`、`ui/workspace/WorkspaceApp.vue`、`src-tauri/src/status/mod.rs` |
| 菜单栏弹窗和天气 | `ui/monitor/MonitorApp.vue`、`ui/monitor/WeatherPanel.vue`、`src-tauri/src/status/weather.rs` |
| 截图工作台、选区覆盖层和贴图窗口 | `ui/screenshots/*App.vue`、`ui/screenshots/*-controller.ts`、`src-tauri/src/capture/mod.rs` |
| 截图像素快照（DPIX）编解码 | `ui/shared/snapshot.ts`、`src-tauri/src/capture/mod.rs` |
| 截图设置面板、快捷键与延时配置 | `ui/workspace/SettingsDialog.vue`、`ui/shared/capture-settings.ts`、`src-tauri/src/settings.rs` |
| Windows 抓屏、剪贴板、全局热键与 OCR | `src-tauri/src/capture/win.rs`、`src-tauri/Cargo.toml` |
| Windows 传感器（GPU 使用率、温度、风扇、电池、机型） | `src-tauri/src/status/win_sensors.rs` |
| 标题栏配色与更新状态 | `src-tauri/src/caption.rs`、`ui/shared/updates.ts`、`ui/shared/platform.ts` |
| macOS 截图、快捷键、OCR 和硬件指标采集 | `src-tauri/native/capture.m`、`src-tauri/native/telemetry.m`、`src-tauri/build.rs` |
| 窗口路由、权限和命令注册 | `vite.config.ts`、`src-tauri/tauri.conf.json`、`src-tauri/capabilities/`、`src-tauri/src/main.rs` |

每个原生窗口都有独立的 HTML 入口和 Vue 应用。调整窗口入口时，同步检查 `tauri.conf.json` 中的 URL、截图模块中动态贴图窗口的 URL，以及 Vite 的入口配置。通过 `ui/shared/tauri.ts` 调用带类型的 Tauri IPC。常规界面状态和渲染由 Vue 管理。Vue 组件负责初始化和释放截图控制器，控制器负责 Canvas 绘制、指针和键盘交互。

## 互传开发

互传位于主窗口「状态」右侧。当前主窗口可通过受限 IPC 查询、启动和停止独立 Daemon。macOS 使用用户私有 Unix Socket，Windows 使用限当前用户的 Named Pipe。切换 Tab 或关闭桌面窗口时，已运行的服务继续可重连。局域网互传通过显式确认的 HTTP 开启。手机扫码后，需在电脑上同意，才能上传文件或下载电脑分享的文件。接收默认写入下载目录下的 DeskPulse 文件夹，也可以在开启前选择其他目录。域模型、本机 IPC 和双向文件流可以脱离 Tauri 测试。

```sh
cargo test --locked -p device-hub-domain -p device-hub-protocol -p device-hub-core -p device-hub-api -p device-hub-daemon
cargo run --locked -p device-hub-daemon -- --check
```

手机上传记录保存在 Daemon 运行目录的 `uploads.sqlite3` 中，分片写入接收目录下的 `.deskpulse-incoming`。后台先把分片写盘，再在同一个数据库事务中保存分片哈希和已确认偏移。最终交付前校验已记录的分片，通过无覆盖提交处理重名文件。Daemon 重启后，手机需要重新配对，提供续传码并重选原文件。续传要求接收目录与原任务一致。电脑分享给手机的文件授权限于当前会话。正式分发的 HTTPS 信任方案待实现。

电脑发给手机的下载由 `sharing/download.rs` 处理。每次打开时校验源文件的身份、大小和修改时间，响应使用单段 Range 及 ETag/If-Range。乱序和重复下载范围会合并，进度取从文件开头开始的连续区间。完成表示后台已发送全部字节，手机本地的保存结果由浏览器管理。

Tauri 开发与打包钩子通过 `scripts/prepare-device-hub.mjs` 自动准备同架构的 sidecar。根 `Cargo.lock` 供整个 Cargo Workspace 共用。`.cargo/config.toml` 将构建产物保留在 `src-tauri/target/`。

## 主题

主窗口右上角的「设置 → 主题…」独立设置配色与外观。配色有雾银紫、玄岩铜、靛夜蓝、深松绿，默认雾银紫，保存在 `disklens.palette`。外观可跟随系统或固定浅色、深色，沿用 `disklens.theme`。`ui/shared/theme.ts` 负责读取、应用和同步各窗口的设置，`set_app_theme` 负责原生窗口外观。浅色和深色各有 macOS 与 Windows 版标识，应用内双窗标识随配色与外观更新。macOS Dock 运行图标以及 Windows 窗口和托盘图标跟随浅色、深色外观，安装图标使用固定银紫色。配色与磁盘面积图的变量在 `ui/shared/palettes.css` 定义，共用界面变量在 `ui/shared/style.css` 定义。应用标识 `local.disklens.tauri` 继续用于现有设置。

网页与应用内双窗标识共用 `docs/_includes/deskpulse-mark.svg`。修改图形后，在安装 Pillow 并执行 `npm ci` 的环境中运行 `python3 scripts/generate-brand-icons.py` 更新系统与网站图标。

## 必须保留的行为

- 磁盘分析只读。清理只预览允许列表内的缓存，执行前重新校验选中路径，通过校验后将其移入系统废纸篓（Windows 为回收站）。含符号链接/重解析点、跨卷、扫描不完整或目录身份已变化的缓存不可清理。批量清理在 `ui/workspace/CleanupDialog.vue` 预览和勾选，后端通过 `src-tauri/src/scan/cleanup.rs` 逐项处理，并在执行前重新读取运行中的应用。容量口径统一写「已移入废纸篓／回收站的逻辑大小」，并说明文件仍占空间、可从废纸篓或回收站恢复；默认只勾选安全项，计划含高风险项时必须勾选确认才能执行。规则按平台拆在 `src-tauri/src/scan/cache_rules/macos.rs` 与 `windows.rs`，目标由 `Root`（主目录、`%LOCALAPPDATA%`、`%APPDATA%`、`%TEMP%`）解析；Windows 首版只覆盖可重建的已知缓存，失败项逐项给原因，不降级为永久删除。
- 主窗口、菜单栏和全局快捷键截图先冻结屏幕画面，再切换焦点。工作台的即时区域截图先隐藏工作台，方便截取其他内容。图像命令传输二进制 PNG 数据，OCR 使用 macOS Vision。`ui/screenshots/selection.ts` 只保存上次成功输出的选区坐标与画面尺寸。滚动片段重叠无法确定时保留待拼接图像，由用户输入重叠像素重试。
- 主窗口状态面板和菜单栏弹窗共用 Rust 采样器。传感器读数不可用时按缺失值处理。监控视图未激活时，前端停止后台轮询。
- 入口分两层，两端一致：托盘右键菜单只放「动作」——打开、截图（子菜单：区域截图 / 延时截图 · N 秒 / 截图工作台）、应用趋势、设置、退出；主题、更新与截图参数等配置全部收进主窗口右上角齿轮打开的设置中心（`SettingsCenter.vue`，左侧分组：通用 / 主题 / 截图 / 提醒 / 更新），`⌘,` / `Ctrl+,` 也打开它。设置中心与「选择文件夹…」相互独立，齿轮与「选择文件夹…」同在右上角工具区。区域截图在面板收起并绘制后调用 `start_capture_overlay`。更新状态同步到设置中心的「更新」分组、品牌红点和托盘文案：品牌图标上的红点保留一键更新语义（进入「更新」分组并直接下载安装），托盘提示变为「桌面脉搏 · 有新版本」。结构细节见 [托盘菜单与设置中心](docs/TRAY-MENU.md)。
- 截图设置保存在 `app_config_dir()/capture-settings.json`，由 `src-tauri/src/settings.rs` 读写，前端只通过命令读写而不放 `localStorage`。文件含 `shortcut`、`delay`、`output` 三段；`output` 的目录为空时保存仍弹对话框，目录非空且开启自动保存时直接写入，文件名由模板按本地时间渲染，同名文件追加 `-2` 而不是覆盖。全局快捷键在启动时注册，修改后先注销旧组合再注册新组合，注册失败要回滚到上一次可用组合；延时秒数同时决定打开截图时的等待时长和托盘菜单「延时截图 · N 秒」的标题。关闭快捷键后，其余截图入口仍需可用。macOS 与 Windows 使用同一套调整逻辑，只是原生注册实现不同。
- 单实例由 `tauri-plugin-single-instance` 保证，必须注册为第一个插件；重复启动只唤起主窗口后退出。开机自启走 `tauri-plugin-autostart`，状态以系统为准、不写进 JSON。日志用 `tauri-plugin-log` 写到 `app_log_dir()/DeskPulse.log`，保留 7 份；`src-tauri/src/lifecycle.rs` 提供自启、打开日志目录与诊断导出三个命令。
- 界面尺寸与字号统一走 `ui/shared/style.css` 的 token：字号阶梯 `--text-xxs`…`--text-hero`，控件尺度 `--control-h` / `-sm` / `-xs` 与配套圆角、内边距、字号。按钮、下拉框、输入框共用同一套高度与圆角，下拉框箭头由背景渐变绘制（覆盖背景时要写 `background-color`，否则箭头会被简写重置）。新增控件一律引用 token，不再写死 px；细节见 [界面尺寸与字号](docs/UI-SYSTEM.md)。
- 窗口保留系统标题栏与系统自带的收起/最大化/关闭按钮；标题栏颜色跟随主题：`ui/shared/theme.ts` 在每次 `applyTheme()` 时把 `--page` / `--text` 上报给 `caption::set_window_caption`，Windows 11 用 `DWMWA_CAPTION_COLOR` 上色、Windows 10 只切换深浅，macOS 为 no-op。关闭窗口仍是隐藏到托盘。
- 天气请求向配置的服务商发送所选城市的坐标。保留本地缓存、数据来源标注及使用历史缓存的回退逻辑。

## Intel Mac 本地构建

`scripts/tauri-local.sh` 仅在使用 macOS 10.x SDK 的 Intel Mac 上启用兼容编译器和链接器。本地框架桩文件位于已忽略的 `.local-sdk/`。在这类机器上，通过 npm 脚本运行构建，让 Rust 链接和 Objective-C 编译都使用兼容工具链。应用声明的最低 macOS 版本见 `src-tauri/tauri.conf.json`。

`.cargo/config.toml` 的 `[env] MACOSX_DEPLOYMENT_TARGET = "12.3"` 不要删除。`tauri dev` 不读取 `bundle.macOS.minimumSystemVersion`，缺少该变量时 C／Objective-C 会跟随本机 SDK 的部署目标（例如 SDK 15.x 用 `-mmacosx-version-min=15.2`），使 `src-tauri/native/capture.m` 里的 `CGDisplayCreateImage` 被判为在 macOS 15 已废弃不可用，`npm run dev` 直接编译失败。该值需与 `src-tauri/tauri.conf.json` 的最低版本保持一致。

## 验证改动

- 修改前端后，运行类型检查和 Vite 构建。
- 修改主题后，检查主窗口与状态弹窗同步、重开后保留设置，以及跟随系统时响应系统外观变化。
- 调整窗口入口后，对照构建产物检查所有窗口的 URL，包括动态创建的贴图窗口。
- 测试清理和截图时，使用临时测试数据或模拟 IPC。Windows 清理用临时夹具目录走「扫描 → 计划 → 执行」全链路，`cargo test --bin disklens windows_ -- --ignored --nocapture` 可扫描真实主目录核对规则命中。Windows 上验证清理时确认：目标在回收站里可恢复、运行中的应用被跳过、文档与 `AppData` 根目录被守卫拒绝。
- 修改截图设置后，检查快捷键立即生效、重启后保留，延时秒数与工作台、托盘菜单文案一致。
- 切换配色或深浅外观后，检查主窗口标题栏颜色同步，重启后仍与主题一致。
- Windows 上 `cargo test --bin disklens` 会真实抓屏并临时注册/注销全局热键，需要可交互的桌面会话；无桌面的 CI 不要执行截图测试。
- 需要确认端到端行为时，在 macOS 上实际运行对应的原生流程。
