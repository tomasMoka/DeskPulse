# 截图历史：最近 50 张截图与恢复入口

把「截完就找不回」补上：设置里打开「保留最近截图」后，每次截图输出（保存 / 复制 / 贴图）都留一份原图和缩略图，托盘「最近截图…」与主窗口「最近截图」页可以重新贴图、复制、定位或删除。对应[功能清单](FEATURE-BACKLOG.md)的 F5。

## 1. 现状调研

| 位置 | 现状 | 结论 |
| --- | --- | --- |
| `src-tauri/src/store.rs` | 只持久化清理历史（50 条）与自定义目录；约定是「版本号 + 原子写 + 损坏即拒写」。 | 截图历史单独一个模块 `shots.rs`，沿用同样的写读约定。 |
| `src-tauri/src/capture/mod.rs:932` `save_capture` | 把 PNG 写到用户选的位置后即结束。 | 写成功之后记一条来源 `save`。 |
| `src-tauri/src/capture/mod.rs:808` `copy_capture` | 把 PNG 放进剪贴板。 | 复制成功后记一条来源 `copy`。 |
| `src-tauri/src/capture/mod.rs:982` `pin_capture` | 建贴图窗口。 | 窗口建好后记一条来源 `pin`。 |
| `src-tauri/src/capture/mod.rs:97` `validate_image` | 已经能从 PNG 头读出宽高。 | 记录时顺带保存尺寸，界面显示 `宽 × 高`。 |
| `png` 依赖 | 只在 Windows 抓屏里用（`capture/win.rs`）；`src-tauri/Cargo.toml` 里是跨平台依赖。 | 缩略图直接用 `png` 解码 + 缩小 + 编码，不新增依赖。 |
| `src-tauri/src/status/mod.rs:680` `open_main_panel` | 已有「拉起主窗口并派发事件」的统一入口（`disklens-open-trends` / `disklens-open-settings`）。 | 托盘加「最近截图…」，派发 `disklens-open-shots`。 |
| `ui/workspace/WorkspaceApp.vue:20` `Page` | 有磁盘分析 / 应用清理 / 状态 / 应用趋势 / 互传五个页。 | 加第六个页「最近截图」。 |

## 2. 存储与裁剪

- 目录：`app_data_dir()/shots/`（与 `cleanup-history.json` 同处），首次记录时创建。
- 索引：`shots.json`，`{ "version": 1, "shots": [ ... ] }`，**最新的排在最前**。
- 每条 `Shot`：`id`、`created_at`（Unix 毫秒）、`width`、`height`、`bytes`（原图字节数）、`source`（`save` / `copy` / `pin`）。
- 文件：`<id>.png` 是原图，`<id>.thumb.png` 是缩略图（长边不超过 240 px，按区域平均缩小）。
- `id` 形如 `shot-<created_at_ms>-<序号>`，只含字母数字与 `-`；从命令传回来时先校验字符集，避免路径穿越。
- 上限：最多 50 条、原图合计 200 MB；超了从最旧的开始删索引与两个文件。索引里文件已不存在的条目在读取时过滤掉。
- 写读约定同 `store.rs`：索引先写临时文件再改名；索引损坏或版本不识别时 `load` 返回空、`record` 返回错误并拒绝覆盖原文件。
- 记录失败只写 warn 日志，不影响截图本身的保存/复制/贴图。

## 3. 记录时机

**开关**：设置中心「截图 → 截图历史」的「保留最近截图（最多 50 张）」（`capture-settings.json` 的 `shots.enabled`，默认关闭，旧设置文件缺字段按关闭处理）。命令 `save_shots_setting` 落盘并广播。关闭后不再记新截图，已有记录仍可查看。

| 出口 | `source` | 时机 |
| --- | --- | --- |
| `save_capture` | `save` | 文件写入成功后一次；`auto_copy` 的附加复制不再重复记 |
| `copy_capture` | `copy` | 写入剪贴板成功后 |
| `pin_capture` | `pin` | 贴图窗口创建成功后 |

## 4. 入口与界面

- 托盘右键菜单在「应用趋势…」之后加「最近截图…」，点它拉起主窗口并切到「最近截图」页（`disklens-open-shots`）。
- 主窗口导航加「最近截图」页（`ShotsPage.vue`），内容是一条横向缩略图条：
  - 每项显示缩略图、时间（月-日 时:分）、尺寸、大小、来源标签（保存 / 复制 / 贴图）。
  - 每项按钮：**重新贴图**（用原图再建一张贴图，不重复记历史）、**复制**、**在文件夹中显示**、**删除**。
  - 空状态提示「还没有截图记录。在 设置中心 → 截图 打开「保留最近截图」后，保存、复制或贴图都会出现在这里。」
  - 头部有 **清空历史**（二次确认，只删 `shots/` 里的文件并重置索引）。
  - 每次切到该页、以及每次操作完成后重新读取列表；删除前要确认。
- 缩略图由后端在记录时生成并通过 `shot_thumb` 返回字节，前端用 `Blob URL` 显示。

## 5. 命令与校验

| 命令 | 作用 |
| --- | --- |
| `shot_history` | 返回最新的截图记录（`Shot` 列表，最新在前） |
| `shot_thumb(id)` | 返回该条目的缩略图 PNG 字节；缩略图缺失时用原图补生成 |
| `shot_pin(id)` | 读原图，复用建贴图窗口的逻辑（`create_pin`），不再记历史 |
| `shot_copy(id)` | 读原图并写入剪贴板（复用原生 `copy_bytes`） |
| `shot_delete(id)` | 删除索引项与该条目的原图、缩略图 |
| `shot_clear()` | 删掉 `shots/` 下的全部文件并重置索引 |
| `shot_reveal(id)` | `open_in_file_manager` 定位原图（`capture::shot_reveal`） |
| `save_shots_setting(shots)` | 打开/关闭「保留最近截图」 |

`shots::image` / `shots::remove` 都先查索引：`id` 不在索引里直接返回「这张截图已不在历史里」；文件只按索引里 `id` 拼出来的固定路径读写。

## 6. 不做

- 不做 OCR 文本历史、不保存标注与编辑过程的状态；重新打开的是已合成好的原图。
- 不做跨设备同步、不做回收站（删历史只删 `shots/` 里的副本，不碰用户原保存位置的文件）。
- 不记录「编辑」入口的中间图（`edit_capture_overlay`），只记录三个输出出口。

## 7. 验证

- `cargo test`：`shots.rs` 9 项（`record` 最新在前与往返、`trim` 的条数与字节上限、`record` 裁剪旧条目并删文件、`load` 过滤缺文件条目、损坏/版本不识别不覆盖、`remove` 只删索引里的文件、`clear` 清空后可继续记录、缩略图尺寸、缺缩略图补生成与非法 `id` 被拒）；`settings.rs` 旧设置文件缺 `shots` 字段时默认关闭。
- 实机（Windows debug 版，CDP 驱动）：导航出现「最近截图」；空状态文案正确；设置中心「截图 → 截图历史」出现「保留最近截图（最多 50 张）」开关，打开后提示「已打开：之后的截图会留在「最近截图」里」。
- 开关行为：关闭时 `copy_capture` 不记历史（0 条）；打开后 `copy_capture` / `pin_capture` / `save_capture` 各记一条（来源 `copy` / `pin` / `save`，顺序为最新在前）；再关掉不再记；重启应用后记录仍在、`shots.enabled` 仍为 true。
- 页面：缩略图条显示 240 px 宽缩略图，行显示 时间 · `宽 × 高 · 大小` · 来源标签；按钮「重新贴图 / 复制 / 在文件资源管理器中显示 / 删除」可用；重新贴图新建贴图窗口但历史条数不变；复制写到剪贴板（剪贴板读出对应尺寸的图）；定位打开资源管理器并选中原图；删除与清空历史经确认框后生效，`shots/` 只剩空索引，空状态提示打开开关的方法。
- 事件入口：`window.dispatchEvent(new Event('disklens-open-shots'))` 会把主窗口切到最近截图页（托盘菜单项走同一事件）。
- 未在本次实机点击托盘菜单本身（托盘图标在 Windows 溢出区，未自动化）；macOS 走同一套跨平台代码（`png` 编解码跨平台），未在 macOS 实机跑。
