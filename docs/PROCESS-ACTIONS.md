# 进程操作：结束进程、定位、复制 PID 与忽略

状态页的进程表从只读变成可操作：右键进程行可以结束进程（正常退出 / 强制结束，需二次确认）、在文件管理器中显示、复制 PID，或者把这个进程名加入忽略列表。对应[功能清单](FEATURE-BACKLOG.md)的 C3。

## 1. 现状调研

| 位置 | 现状 | 结论 |
| --- | --- | --- |
| `src-tauri/src/status/mod.rs` `Process` | 每 2 秒采样一次，只有 `pid` / `name` / `memory` / `cpu` 四个字段。`Sampler` 持有 `sysinfo::System`，可以按 PID 取进程并 `kill`。 | 结束进程走 `sysinfo`；定位用的可执行文件路径按需查，不塞进每 2 秒的采样里。 |
| `src-tauri/src/main.rs` `open_in_file_manager` | 已在（`open -R` / `explorer /select,`），供磁盘页与趋势页的「显示」按钮用。 | 进程定位复用同一个函数，另加只接收 PID 的 `reveal_process`。 |
| `ui/workspace/DashboardPage.vue` | 进程表只读，行里没有可交互元素。 | 右键菜单 + 原生 `<dialog>` 确认，沿用现有的 `dialog` 样式。 |
| 忽略名单 | 全项目没有相关存储。 | 只放在前端 `localStorage`（`disklens.ignored-processes`），不上后端、不跨设备同步；页面给「显示已忽略的 N 个应用」的入口。 |
| `capture::copy_recognized_text` | 已有把文本写进原生剪贴板的命令（macOS 走 `dl_copy_text`，Windows 走 `win::copy_text`）。 | 浏览器的 `navigator.clipboard` 在 WebView 里要先有窗口焦点，还会弹剪贴板权限提示（实测：失焦时抛 `Document is not focused`，聚焦后弹出「权限提示」窗口）。复制 PID 复用原生剪贴板：把 `copy_recognized_text` 的实现抽成 `copy_clipboard_text`，新命令 `copy_plain_text(text)`。 |

## 2. 交互

在状态页的进程表里**右键任一进程行**打开菜单：

| 菜单项 | 行为 |
| --- | --- |
| 结束进程… | 弹出确认框，写明进程名、PID、内存；确认框里有「取消 / 正常退出 / 强制结束」。 |
| 在文件夹中显示 | 用系统文件管理器定位该进程的可执行文件；读不到路径时提示「读不到这个进程的可执行文件」。 |
| 复制 PID | 调 `copy_plain_text` 把 PID 写入剪贴板，状态里提示「已复制 PID 1234」。 |
| 忽略此应用 | 按进程名忽略，列表立即隐藏该名字的所有进程；提示「已忽略 ✓ 名称」，可点「显示已忽略的 N 个应用」恢复。 |

- 右键菜单在点击别处、按 `Esc`、翻页、排序、搜索或忽略后自动关闭。
- 菜单与确认框关闭后，在进程区头部用一行小字给出结果（已结束 / 已复制 / 失败原因）。
- 表格上方加一句提示：「右键进程可结束、定位、复制 PID 或忽略」。

## 3. 判定与后端

### 3.1 允许结束哪些进程

- 拒绝 `pid <= 4`（Unix 的 init 与内核线程、Windows 的 System / Idle）与 **本进程 PID**，返回「不能结束这个进程」。这条规则抽成纯函数 `end_allowed`，单测覆盖。
- 其余进程结束前按该 PID 刷新一次进程表；查不到视为「进程已退出或不存在」。

### 3.2 正常退出与强制结束

| 选项 | Unix | Windows |
| --- | --- | --- |
| 正常退出 | `kill_with(Signal::Term)`（SIGTERM），进程可清理后自行退出 | `taskkill /PID n`（不带 `/F`，向窗口发 WM_CLOSE） |
| 强制结束 | `Process::kill()`（SIGKILL） | `Process::kill()`（TerminateProcess） |

- 正常退出失败（Unix 信号没送到 / Windows `taskkill` 返回非零）返回「进程没有响应正常退出，可以改用强制结束」，不自动升级成强制结束。实测 Windows 上 `taskkill /PID`（不带 `/F`）能把控制台 `ping` 结束掉；GUI 进程通常是收到 WM_CLOSE。
- 强制结束失败（权限不够等）返回「结束失败，可能需要管理员权限」。
- 成功后清空采样缓存（`cached = None`），最多 2 秒内状态页就能看到进程消失。

### 3.3 新命令

| 命令 | 作用 |
| --- | --- |
| `quit_process(pid, force)` | 走 `Sampler::end_process`。`force` 为 `true` 是强制结束，`false` 是正常退出。 |
| `reveal_process(pid)` | `Sampler::process_path(pid)` 取可执行文件路径，再交给 `open_in_file_manager`。 |

`process_path` 只在点到「在文件夹中显示」时才刷新那一个 PID 的 `exe`，进程表采样不带路径字段。

`copy_plain_text(text)` 在 `capture/mod.rs`，与识别文字共用 `copy_clipboard_text`；Windows 走 `win::copy_text`，macOS 走 `dl_copy_text`，不经过浏览器剪贴板，也就没有焦点和权限提示的问题。

## 4. 边界与限制

- 权限不足的进程（其它用户、系统保护进程）结束会失败并给出原因；工具不尝试提权。
- 不提示保存：确认框只写「未保存的数据会丢失」，由用户自己判断。
- 忽略只按进程名匹配，不同路径同名进程会一起隐藏；忽略名单只在本机浏览器存储里。
- 不在状态页展示进程树、命令行、用户、父子关系等更多字段。
- 不记忆「上次确认」；每次结束都要确认。

## 5. 验证

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test --bin disklens -- --skip windows_`、`npm run typecheck`、`npm run ui:build`。
- Rust 单测：`end_allowed` 拒绝 0–4 与本进程 PID、允许普通进程；起一个子进程后 `end_process(pid, true)` 能让它退出。
- Windows 开发机实测（debug 版 + `--remote-debugging-port` 驱动界面，再对照系统进程表与剪贴板）：
  - 右键进程行出现菜单（结束进程… / 在文件夹中显示 / 复制 PID / 忽略此应用）；点「结束进程…」出确认框，标题、进程名、PID、内存与三个按钮都在。
  - 以 `ping` 子进程为靶：点「正常退出」→ 状态「已请求 PING.EXE 退出（PID 10408）」且进程消失；再起一个 `ping`，点「强制结束」→ 状态「已强制结束 PING.EXE（PID 9172）」且进程消失。日志里有「进程 10408 已请求退出」「进程 9172 已强制结束」。
  - 「复制 PID」→ 状态「已复制 PID 3068」，`Get-Clipboard` 读出 `3068`。
  - 「在文件夹中显示」→ 状态「已在文件管理器中显示 node.exe」，资源管理器定位到该文件。
  - 「忽略此应用」→ 该名字的行消失，底部出现「显示已忽略的 1 个应用」，`localStorage` 写入 `["Memory Compression"]`；点恢复后行回来、键被移除。
  - 先试了 `navigator.clipboard.writeText`：窗口未聚焦时报 `Document is not focused`，聚焦后出现 WebView 的「权限提示」窗口，所以改为原生剪贴板命令。
- 未做：macOS 的 SIGTERM 路径与 Finder 定位实机验证。

## 6. 不做

- 提权结束进程、批量结束多个进程。
- 进程详情面板（命令行、环境变量、打开的文件）。
- 忽略名单的持久化到后端或跨窗口同步。