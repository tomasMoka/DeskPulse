# 桌面脉搏 · DeskPulse

DeskPulse 0.3 使用 Rust + Tauri 2。前端使用 Vue 3、TypeScript 和 Vite 多页面构建。Rust 后端负责文件扫描、取消、缓存规则及清理校验。

[在线功能手册](https://ptylll.github.io/DeskPulse/) · [仓库内功能文档](docs/index.md)

## 运行和构建

安装 Node.js、rustup 和 带 macOS 11 或更新 SDK 的 Apple Command Line Tools 或 Xcode，然后在项目根目录运行：

```sh
npm ci
npm run typecheck
npm run dev
npm run build
```

开发时由 Tauri 启动 Vite，发布构建将页面生成到 `ui-dist/`。项目通过 `rust-toolchain.toml` 固定 Rust 版本。构建后的应用在 `src-tauri/target/release/bundle/macos/DeskPulse.app`。在对应架构的 Mac 上执行构建即可生成本机版本。项目未配置 Developer ID 和 Apple 公证。


## 目录结构

维护入口和验证流程见 [AGENT.md](AGENT.md)。系统设计、数据流与迁移步骤见 [架构设计](docs/ARCHITECTURE.md)。新增设备互传的方案见 [互传架构](docs/DEVICE-HUB-ARCHITECTURE.md)。

| 目录 | 内容 |
| --- | --- |
| `ui/index.html`、`ui/workspace/` | 主窗口入口、磁盘分析、应用清理、系统状态、应用趋势与设置中心 |
| `ui/monitor/` | 菜单栏弹窗和天气 |
| `ui/screenshots/` | 截图工作台、屏幕选区、标注、拼接和贴图窗口 |
| `ui/shared/` | 公共样式和两处共用的状态卡片 |
| `src-tauri/src/` | Rust 应用入口，以及 `scan`、`status`、`capture` 功能模块 |
| `src-tauri/native/` | 截图、OCR、快捷键和硬件传感器的 macOS 原生桥接 |
| `src-tauri/icons/`、`src-tauri/capabilities/` | 应用资源与 Tauri 窗口权限 |
| `scripts/` | 本地开发命令与旧版 SDK 兼容脚本 |
| `ui-dist/`、`dist/`、`src-tauri/target/` | 本机打包产物与编译缓存 |

## 使用

- 主窗口右上角的齿轮打开设置中心（也按 `⌘,` / `Ctrl+,`），里面分「通用 / 主题 / 截图 / 提醒 / 更新」五组。配色有雾银紫（默认）、玄岩铜、靛夜蓝、深松绿、深夜霓虹、玻璃偏振、终端仪表、极光岩板八套。浅色、深色或跟随系统可独立选择，设置会保存并同步到桌面窗口。应用内标识和运行中的系统图标随浅色、深色外观切换。主题、更新与截图参数都在这个面板里，托盘右键菜单只放「打开 / 截图 / 应用趋势 / 设置 / 退出」。
- 点击「磁盘分析」扫描个人目录，或点「选择文件夹…」分析其他目录。
- 左侧列表与右侧面积图联动。双击文件夹进入下一层，也可以返回、重新扫描或取消。
- 左键点击 macOS 菜单栏的 DeskPulse 图标打开实时状态面板，再点击一次或点击面板外即可收起。右键菜单可打开主窗口或退出。面板显示 CPU、内存、启动卷、物理网络接口、电池和五个高内存进程。
- 菜单栏面板的「天气」支持搜索城市，查看实时温度、风和湿度、逐小时天气、五日预报以及日出日落。所选城市和最近一次预报保存在本机。联网请求访问 Open-Meteo；预报不可用时尝试 MET Norway。请求只发送搜索词或选定城市的坐标。备用预报的字段取决于服务数据。
- 「应用清理」按平台扫描已知缓存：macOS 覆盖 32 个桌面应用及 Xcode DerivedData、npm 下载缓存，Windows 覆盖 Chrome、Edge、VS Code 等常见应用与 npm、Cargo、Gradle、pip 等开发缓存。可按应用筛选并预览缓存路径及大小。仅完整扫描的允许目录可以移到废纸篓（Windows 为回收站），执行前会重新检查目录身份、运行状态与守卫。Gemini 的原生应用有独立规则，浏览器版使用所处浏览器的缓存。
- 在「应用清理」点击「一键清理」可审阅当前筛选范围的缓存。选择「全部应用」可批量处理多个应用。推荐缓存预先勾选，Xcode、npm 等额外目录由你选择。完成后可查看已移动的项目与跳过原因，并直接打开废纸篓或回收站。
- 「应用趋势」按应用数据目录记录每天占用，比较今天、7 天与 30 天的增量，点一行可看走势与每日增量。打开页面只读已存快照，点「现在量一次」立即测量，测量中可以取消；启动 45 秒后也会在后台静默记一次。设置中心「提醒」分组可设异常增长阈值、比较窗口与系统通知。
- 面积图按文件逻辑大小计算，对很小的项设最小权重，长列表会归并末尾项目。符号链接、其他卷及不可访问项会跳过。

执行 `cargo test --manifest-path src-tauri/Cargo.toml` 可检查临时目录下的扫描与缓存身份校验。

天气数据来自 [Open-Meteo](https://open-meteo.com/) 和 [MET Norway](https://api.met.no/)，使用 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。界面会换算城市时区和单位，并按日汇总备用预报。

## 手机互传

1. 打开主窗口「状态」右侧的「互传」，选择和手机同网的地址。按需选择接收目录，再确认可信局域网选项。
2. 开启后用手机相机扫码，在网页点击「申请配对」，然后在电脑端确认设备。
3. 手机可选择文件发给电脑。电脑点设备旁的「发送文件…」，手机在同一网页下载。
4. 上传中断时，可在当前网页点击「继续发送」。如果需要关闭网页、关闭互传或重启后台，请先保留手机页显示的续传码。之后用原接收目录重新开启互传并扫码配对，在「恢复之前的上传」填入续传码并选择原文件。

电脑端「上传记录」显示手机上传进度，也可以取消未完成的上传。电脑发给手机时，支持断点续传的浏览器可以在当次配对内继续下载。源文件如有变动，需要在电脑上重新分享。手机网页显示电脑发送进度，保存结果以浏览器的下载管理器为准。默认接收位置为下载目录下的 DeskPulse 文件夹，同名文件会自动编号。

当前局域网连接使用 HTTP。扫码后无法打开页面时，在手机的系统浏览器里粘贴「手机访问地址」，保留 `http://`。检查局域网地址是否选对，以及手机的代理是否绕过该地址。电脑上的网页访问提示可以用来区分网络未到达和配对失败。

## 旧版 Intel 开发环境

当前开发机仍使用 macOS 10.15 SDK。运行 `npm run dev` 或 `npm run build` 时，项目脚本会为 C／Objective-C 编译和 Rust 链接选用本地兼容层。应用包的最低运行版本仍为 macOS 12.3。新版 SDK 会直接运行 Tauri。

使用新版 SDK 时，`.cargo/config.toml` 里的 `[env] MACOSX_DEPLOYMENT_TARGET = "12.3"` 负责把 C／Objective-C 的部署目标固定在 12.3。`tauri dev` 不读取 `bundle.macOS.minimumSystemVersion`，删掉该变量会让编译跟随本机 SDK（例如 15.x），使 `CGDisplayCreateImage` 被判为已废弃而编译失败。

如需在另一台旧版 Intel 开发机重建同一兼容环境，将 macOS 11.3 SDK 内 `System/Library/Frameworks/UniformTypeIdentifiers.framework/Versions/A/UniformTypeIdentifiers.tbd` 放到项目的 `.local-sdk/frameworks/UniformTypeIdentifiers.framework/UniformTypeIdentifiers.tbd`。此文件只用于本机链接，不会打包到应用内。常规开发直接安装较新的 Apple Command Line Tools 或 Xcode 即可。

## 截图工作台

- 主窗口点「设置 → 截图 → 立即区域截图」或按 `⌘⇧X` 会先冻结主屏幕当前画面，DeskPulse 当前页面也可直接框选。首次框选和调整边缘时有像素放大镜，方向键可微调位置，`L` 可恢复同分辨率下上一次成功输出的选区。回车、双击或 `⌘C` 可复制，`⌘S` 可保存 PNG。框选入口和托盘「截图」子菜单都能打开截图工作台。在其他屏幕框选可使用工作台的「系统框选」。要截取系统下拉菜单，可从托盘「截图 → 延时截图 · N 秒」，再展开目标菜单。
- 选择「追加窗口」可将多张窗口截图纵向合成。框选后点「长图」可固定主屏范围，手动滚动后截取下一段。画面重复时跳过追加，重叠不明确时保留片段，可输入重叠像素后点击「应用重叠」。
- 方框、椭圆、箭头、画笔、文字、像素化、步骤编号、高亮和裁剪支持撤销、重做。可复制、保存 PNG、置顶贴图或通过 macOS Vision 本机识别文字。
- 在设置中心「截图 → 截图历史」打开「保留最近截图」（默认关闭）后，每次保存、复制或贴图都会留在「最近截图」里（最多 50 张，原图与缩略图存于应用数据目录），主窗口「最近截图」页或托盘「最近截图…」可以重新贴图、复制、在文件夹中显示、删除或清空。
- 贴图是透明浮窗：悬停出工具条，滚轮缩放、`Ctrl+滚轮` 调透明度、双击或按 `T` 切换鼠标穿透、`Esc` 关闭，角标显示原始尺寸。
- 首次抓屏需要 macOS 屏幕录制权限。可在授权前先导入图片体验编辑功能。

## 系统状态

从主窗口的「状态」或菜单栏的「详细状态」打开。两处共用实时采样。卡片显示系统热状态、CPU、GPU、内存和交换空间、启动卷、网络、电池以及各风扇转速。进程表支持按内存或 CPU 排序、按名称或 PID 搜索及翻页。右键进程可结束（正常退出 / 强制结束，需确认）、在文件管理器中显示、复制 PID 或忽略此应用。传感器字段取决于机型和系统提供的数据。设置中心「提醒 → 系统状态」可开启内存或启动卷阈值提醒：后台每分钟看一次，越过阈值发系统通知，同一项 30 分钟内最多一条。


## 跨平台打包

构建入口是 `npm run build -- --target <目标>`。macOS 支持 Intel、Apple Silicon 和通用包，Windows 支持 x64 和 ARM64 的 NSIS 安装程序。

| 系统 | 目标 |
| --- | --- |
| macOS | `x86_64-apple-darwin`、`aarch64-apple-darwin`、`universal-apple-darwin` |
| Windows | `x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc` |

### GitHub Actions 安装包

工作流进入默认分支后，在 GitHub 仓库的 **Actions → Desktop Packages → Run workflow** 选择要打包的分支。推送 `v*` 版本标签也会启动打包。运行完成后，从该次运行的 **Artifacts** 下载对应 ZIP 并解压。

| Actions 产物 | 安装文件 |
| --- | --- |
| `DeskPulse-macOS-Universal` | Intel 和 Apple Silicon 共用的 `.dmg` |
| `DeskPulse-Windows-x64` | x64 NSIS 安装程序 `-setup.exe` |
| `DeskPulse-Windows-ARM64` | ARM64 NSIS 安装程序 `-setup.exe` |

GitHub Actions 产物使用 Tauri 配置中的版本号。macOS 应用使用 ad hoc 签名。Apple 公证和 Windows 发布者签名需另行配置。

Windows 版提供磁盘分析、系统状态、天气以及全局快捷键、区域选区、系统框选、当前窗口和主屏截图，截图可标注、复制、保存和置顶贴图，OCR 走系统自带的 `Windows.Media.Ocr`。应用清理也覆盖 Windows（缓存移入回收站，首版只处理常见应用与开发缓存）。系统状态里的 GPU 使用率、温度、风扇、电池与机型，macOS 走 IOKit/SMC，Windows 走性能计数器与 WMI，读不到的项显示「—」。构建依赖、产物目录与 CI 矩阵见 [AGENT.md](AGENT.md#跨平台打包)。
