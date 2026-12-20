#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod caption;
#[cfg(any(target_os = "macos", windows))]
mod capture;
mod device_hub;
mod lifecycle;
mod scan;
#[cfg(any(target_os = "macos", windows))]
mod settings;
mod shots;
mod status;
mod store;
mod trends;

use scan::cleanup::{CleanupPlan, PlanItem};
use scan::{Completeness, Entry, IndexNode, LargeFile, Scan, ScanPhase, ScanProgress, TypeShare};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

/// 把路径移到废纸篓。macOS 上走 NSFileManager 而不是 Finder：Finder 方式需要用户授权
/// 「控制访达」，在无头进程里会直接失败；NSFileManager 不需要额外授权，恢复时从废纸篓拖出即可。
fn move_to_trash(path: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::new();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context.delete(path).map_err(|error| error.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path).map_err(|error| error.to_string())
    }
}

/// 扫描类型：磁盘分析与缓存扫描共用同一个互斥会话。
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ScanKind {
    #[default]
    Disk,
    Caches,
}

/// 扫描终态，随 scan-finished 事件一起下发。
#[derive(Clone, serde::Serialize)]
struct ScanOutcome {
    token: u64,
    kind: ScanKind,
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// 进度事件与快照：在遍历计数之外带上扫描类型。
#[derive(Clone, serde::Serialize)]
struct ScanSnapshot {
    #[serde(flatten)]
    progress: ScanProgress,
    kind: ScanKind,
}

#[derive(Default)]
struct Session {
    active: bool,
    kind: ScanKind,
    rows: Vec<Entry>,
    related_rows: Vec<Entry>,
    progress: Option<ScanProgress>,
    token: u64,
    started_at: Option<Instant>,
    /// 只有磁盘/缓存扫描会推进度事件；相关缓存预览等短任务不复用这套状态。
    tracked: bool,
    /// 磁盘索引。缓存扫描不建索引。
    root: Option<IndexNode>,
    large_files: Vec<LargeFile>,
    types: Vec<(&'static str, u64)>,
    /// 索引失效后拒绝再读，提示用户重新扫描。
    index_invalid: bool,
}

impl Session {
    /// 开一个新扫描令牌，并清空上一次的计数。
    fn begin(&mut self, kind: ScanKind) -> u64 {
        self.token = self.token.wrapping_add(1).max(1);
        self.active = true;
        self.kind = kind;
        self.progress = None;
        self.started_at = Some(Instant::now());
        self.tracked = true;
        self.token
    }

    fn drop_index(&mut self) {
        self.root = None;
        self.large_files.clear();
        self.types.clear();
        self.index_invalid = false;
    }
}

/// 清理会话的进度快照。
#[derive(Clone, serde::Serialize)]
struct CleanupProgress {
    token: u64,
    /// 任务类型：目录清理（caches）或大文件删除（large）。
    kind: &'static str,
    index: usize,
    total: usize,
    current: String,
    moved: usize,
    failed: usize,
}

#[derive(Default)]
struct CleanupSession {
    /// 当前清理令牌，快照命令据此与事件对齐。
    #[allow(dead_code)]
    token: u64,
    progress: Option<CleanupProgress>,
}

#[derive(Clone, serde::Serialize)]
struct CleanupOutcome {
    token: u64,
    /// 任务类型：目录清理（caches）或大文件删除（large）。
    kind: &'static str,
    outcome: &'static str,
    moved: usize,
    failed: usize,
    /// 成功移入废纸篓／回收站条目的逻辑大小之和；文件仍在废纸篓里占空间，可恢复。
    trashed_bytes: u64,
    /// 真正不再占用磁盘的字节数；首版只有移入废纸篓一种处置方式，恒为 0。
    released_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// 构建产物盘点：只读，与磁盘、缓存扫描互不影响。
#[derive(Default)]
struct ArtifactState {
    active: bool,
}

#[derive(Clone, Default)]
struct AppState {
    session: Arc<Mutex<Session>>,
    cleanup: Arc<Mutex<Option<CleanupSession>>>,
    artifacts: Arc<Mutex<ArtifactState>>,
    artifact_cancelled: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    /// 清理会话令牌的单调来源：会话对象本身用完即清，令牌不能跟着归零。
    cleanup_seq: Arc<AtomicU64>,
    /// 应用趋势正在测量；同时只允许一次，避免重复扫盘。
    trend_busy: Arc<Mutex<bool>>,
    trend_cancelled: Arc<AtomicBool>,
}

fn home(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().home_dir().map_err(|error| error.to_string())
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

/// 把一次进度同时写进会话快照并广播给所有窗口。
fn publish_progress(app: &AppHandle, state: &AppState, payload: ScanProgress) {
    let mut kind = ScanKind::Disk;
    if let Ok(mut session) = state.session.lock() {
        kind = session.kind;
        session.progress = Some(payload.clone());
    }
    let _ = app.emit(
        "scan-progress",
        ScanSnapshot {
            progress: payload,
            kind,
        },
    );
}

/// 扫描守卫。无论是正常返回、提前 return 还是 panic，Drop 都会复位会话并补发一次终态事件，
/// 避免前端停留在「扫描中」而无法再发起扫描。
struct ScanGuard {
    app: AppHandle,
    state: AppState,
    token: u64,
    finished: bool,
}

impl ScanGuard {
    fn new(app: AppHandle, state: AppState, token: u64) -> Self {
        Self {
            app,
            state,
            token,
            finished: false,
        }
    }

    fn finish(mut self, outcome: &'static str, message: Option<String>) {
        self.finished = true;
        self.settle(outcome, message);
    }

    fn settle(&self, outcome: &'static str, message: Option<String>) {
        let mut kind = ScanKind::Disk;
        if let Ok(mut session) = self.state.session.lock() {
            kind = session.kind;
            session.active = false;
            session.progress = None;
            session.started_at = None;
            session.tracked = false;
            if outcome != "completed" {
                // 中断的扫描留下的索引不完整，不允许再被当成当前结果使用。
                session.index_invalid = session.root.is_some();
            }
        }
        let payload = ScanOutcome {
            token: self.token,
            kind,
            outcome,
            message,
        };
        let _ = self.app.emit("scan-finished", payload);
    }
}

impl Drop for ScanGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.settle("failed", Some("扫描意外终止".into()));
        }
    }
}

/// 清理守卫：无论正常结束还是 panic，都保证复位清理会话并补发一次终态。
struct CleanupGuard {
    app: AppHandle,
    state: AppState,
    token: u64,
    finished: bool,
}

impl CleanupGuard {
    fn new(app: AppHandle, state: AppState, token: u64) -> Self {
        Self {
            app,
            state,
            token,
            finished: false,
        }
    }

    fn finish(mut self, outcome: CleanupOutcome) {
        self.finished = true;
        self.settle(outcome);
    }

    fn settle(&self, payload: CleanupOutcome) {
        if let Ok(mut cleanup) = self.state.cleanup.lock() {
            *cleanup = None;
        }
        let _ = self.app.emit("cleanup-finished", payload);
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.settle(CleanupOutcome {
                token: self.token,
                kind: "caches",
                outcome: "failed",
                moved: 0,
                failed: 0,
                trashed_bytes: 0,
                released_bytes: 0,
                message: Some("清理意外终止".into()),
            });
        }
    }
}

#[tauri::command]
async fn scan_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    path: Option<String>,
    caches: bool,
) -> Result<Scan, String> {
    let root = match (caches, path) {
        (false, Some(path)) if Path::new(&path).is_absolute() => PathBuf::from(path),
        (false, Some(_)) => return Err("请选择绝对路径".into()),
        _ => home(&app)?,
    };
    let state = state.inner().clone();
    let dir = data_dir(&app)?;
    let kind = if caches {
        ScanKind::Caches
    } else {
        ScanKind::Disk
    };
    let token = {
        if state
            .cleanup
            .lock()
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("cleanup-in-progress".into());
        }
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active {
            // 错误码供前端识别为「已在扫描」，直接进入观察态而不是弹错误。
            return Err("scan-in-progress".into());
        }
        state.cancelled.store(false, Ordering::Relaxed);
        session.rows.clear();
        session.related_rows.clear();
        session.drop_index();
        session.begin(kind)
    };
    let guard = ScanGuard::new(app.clone(), state.clone(), token);
    let scan_state = state.clone();
    let scan_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let sink_state = scan_state.clone();
        let sink = move |payload: ScanProgress| publish_progress(&scan_app, &sink_state, payload);
        let mut tracker = scan::Tracker::new(token, Some(&sink));
        if caches {
            scan::running_apps().map(|running| {
                let last_sizes = last_cleanup_sizes(&dir);
                scan::caches_reported(
                    &root,
                    &scan_state.cancelled,
                    &running,
                    &last_sizes,
                    &mut tracker,
                )
            })
        } else {
            scan::disk_reported(&root, &scan_state.cancelled, &mut tracker)
                .map_err(|error| error.to_string())
        }
    })
    .await
    .map_err(|error| error.to_string())?;

    match result {
        Ok(report) => {
            {
                let mut session = state.session.lock().map_err(|error| error.to_string())?;
                session.rows = report.rows.clone();
                session.root = report.root.clone();
                session.large_files = report.large_files.clone();
                session.types = report.types.clone();
            }
            guard.finish("completed", None);
            Ok(report)
        }
        Err(error) => {
            if state.cancelled.load(Ordering::Relaxed) {
                guard.finish("cancelled", None);
                Err("扫描已取消".into())
            } else {
                guard.finish("failed", Some(error.clone()));
                Err(error)
            }
        }
    }
}

/// 返回当前扫描快照。无扫描进行时返回 null，供前端在重载或切回页面后补齐状态。
#[tauri::command]
fn scan_progress(state: State<'_, AppState>) -> Result<Option<ScanSnapshot>, String> {
    let session = state.session.lock().map_err(|error| error.to_string())?;
    if !session.active || !session.tracked {
        return Ok(None);
    }
    let progress = session.progress.clone().unwrap_or(ScanProgress {
        token: session.token,
        directories: 0,
        files: 0,
        bytes: 0,
        current: String::new(),
        elapsed_ms: session
            .started_at
            .map(|started| started.elapsed().as_millis() as u64)
            .unwrap_or(0),
        phase: ScanPhase::Walking,
    });
    Ok(Some(ScanSnapshot {
        progress,
        kind: session.kind,
    }))
}

/// 索引中一层目录的视图。
#[derive(Clone, serde::Serialize)]
struct ScanView {
    path: String,
    size: u64,
    rows: Vec<Entry>,
    skipped: u64,
    completeness: Completeness,
    expanded: bool,
    nodes: usize,
}

fn view_of(node: &IndexNode) -> ScanView {
    ScanView {
        path: node.path.clone(),
        size: node.size,
        rows: scan::children_rows(node),
        skipped: node.skipped,
        completeness: node.completeness,
        // 只有真正补全过的节点才算已展开；取消留下的部分子项仍需补全。
        expanded: node.children.is_some() && node.completeness != Completeness::DepthTruncated,
        nodes: node.count(),
    }
}

/// 从索引读一层子项。节点未展开时先补全，补全结果合并回同一索引。
#[tauri::command]
async fn scan_children(
    app: AppHandle,
    state: State<'_, AppState>,
    token: u64,
    path: String,
) -> Result<ScanView, String> {
    let state = state.inner().clone();
    let (node, needs_expand) = {
        let session = state.session.lock().map_err(|error| error.to_string())?;
        if session.kind != ScanKind::Disk {
            return Err("请先扫描磁盘".into());
        }
        let root = session.root.as_ref().ok_or("索引已失效，请重新扫描")?;
        if session.index_invalid {
            return Err("索引已失效，请重新扫描".into());
        }
        let node = root.find(&path).ok_or("该目录不在本次索引中")?;
        if token != session.token && !session.active {
            return Err("扫描结果已更新，请重新选择目录".into());
        }
        // 被取消的补全会留下部分子项并把节点保持为 DepthTruncated，这类节点允许重新补全。
        let needs_expand =
            node.children.is_none() || node.completeness == Completeness::DepthTruncated;
        (node.clone(), needs_expand)
    };
    if !needs_expand {
        return Ok(view_of(&node));
    }

    let mut node = node;
    state.cancelled.store(false, Ordering::Relaxed);
    let expand_state = state.clone();
    let cancelled = expand_state.cancelled.clone();
    let expanded = tauri::async_runtime::spawn_blocking(move || {
        let result = scan::expand(&mut node, &cancelled);
        (node, result)
    })
    .await
    .map_err(|error| error.to_string())?;
    let (node, result) = expanded;

    {
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.index_invalid || session.root.is_none() {
            return Err("索引已失效，请重新扫描".into());
        }
        if let Some(root) = session.root.as_mut() {
            if let Some(target) = root.find_mut(&node.path) {
                *target = node.clone();
            }
        }
    }
    let _ = app;
    result?;
    Ok(view_of(&node))
}

/// 大文件视图：按阈值过滤，不重新遍历。
#[derive(Clone, serde::Serialize)]
struct LargeFileList {
    threshold: u64,
    items: Vec<LargeFile>,
    total: usize,
    omitted: usize,
}

#[tauri::command]
fn scan_large_files(
    state: State<'_, AppState>,
    token: u64,
    threshold: Option<u64>,
) -> Result<LargeFileList, String> {
    let session = state.session.lock().map_err(|error| error.to_string())?;
    if session.kind != ScanKind::Disk {
        return Err("请先扫描磁盘".into());
    }
    if session.index_invalid {
        return Err("索引已失效，请重新扫描".into());
    }
    let _ = token;
    let threshold = threshold.unwrap_or(scan::LARGE_FILE_THRESHOLD);
    let (items, omitted) =
        scan::large_files(&session.large_files, threshold, scan::LARGE_FILE_LIMIT);
    let total = items.len() + omitted;
    Ok(LargeFileList {
        threshold,
        items,
        total,
        omitted,
    })
}

#[tauri::command]
fn scan_type_breakdown(state: State<'_, AppState>, token: u64) -> Result<Vec<TypeShare>, String> {
    let session = state.session.lock().map_err(|error| error.to_string())?;
    if session.kind != ScanKind::Disk {
        return Err("请先扫描磁盘".into());
    }
    if session.index_invalid {
        return Err("索引已失效，请重新扫描".into());
    }
    let _ = token;
    Ok(scan::type_shares(&session.types))
}

#[tauri::command]
async fn scan_related_caches(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: String,
) -> Result<Scan, String> {
    if !cfg!(target_os = "macos") || window.label() != "main" {
        return Err("相关缓存预览仅支持 macOS 主窗口".into());
    }
    let home = home(&app)?;
    let state = state.inner().clone();
    let selected = {
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active || session.kind != ScanKind::Caches {
            return Err("请先完成目录扫描".into());
        }
        session.related_rows.clear();
        let selected = session
            .rows
            .iter()
            .find(|row| row.directory && row.path == path)
            .cloned()
            .ok_or("请选择本次扫描中的目录")?;
        state.cancelled.store(false, Ordering::Relaxed);
        session.active = true;
        session.tracked = false;
        selected
    };
    tauri::async_runtime::spawn_blocking(move || {
        let result = scan::running_apps().and_then(|running| {
            scan::related_caches(
                &home,
                &selected,
                &state.cancelled,
                &running,
                &HashMap::new(),
            )
        });
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        session.active = false;
        if state.cancelled.load(Ordering::Relaxed) {
            return Err("扫描已取消".into());
        }
        let result = result?;
        session.related_rows = result.rows.clone();
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 只读盘点构建产物：识别项目根，测量固定产物目录的大小与最后活动时间。
#[tauri::command]
async fn scan_artifacts(
    app: AppHandle,
    state: State<'_, AppState>,
    path: Option<String>,
) -> Result<scan::artifacts::ArtifactReport, String> {
    let root = match path {
        Some(path) if Path::new(&path).is_absolute() => PathBuf::from(path),
        Some(_) => return Err("请选择绝对路径".into()),
        None => home(&app)?,
    };
    let state = state.inner().clone();
    {
        let mut artifacts = state.artifacts.lock().map_err(|error| error.to_string())?;
        if artifacts.active {
            return Err("构建产物盘点正在进行，请稍候".into());
        }
        artifacts.active = true;
    }
    state.artifact_cancelled.store(false, Ordering::Relaxed);
    let cancelled = state.artifact_cancelled.clone();
    let progress_app = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let mut emitted = Instant::now();
        let mut sink = move |payload: scan::artifacts::Progress| {
            if emitted.elapsed() < std::time::Duration::from_millis(200) {
                return;
            }
            emitted = Instant::now();
            let _ = progress_app.emit("artifact-progress", payload);
        };
        scan::artifacts::scan(&root, &cancelled, &mut sink)
    })
    .await;
    if let Ok(mut artifacts) = state.artifacts.lock() {
        artifacts.active = false;
    }
    outcome.map_err(|error| error.to_string())?
}

#[tauri::command]
fn cancel_artifacts(state: State<'_, AppState>) {
    state.artifact_cancelled.store(true, Ordering::Relaxed);
}

#[tauri::command]
fn cancel_scan(state: State<'_, AppState>) {
    state.cancelled.store(true, Ordering::Relaxed);
}

/// 在系统文件管理器里定位一个路径。调用方负责先校验路径来源。
fn open_in_file_manager(path: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("/usr/bin/open");
        command.args(["-R", path]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let root = std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录")?;
        let mut command = Command::new(PathBuf::from(root).join("explorer.exe"));
        command.arg(format!("/select,{path}"));
        command
    };
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn reveal(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let session = state.session.lock().map_err(|error| error.to_string())?;
    let known = session.rows.iter().any(|entry| entry.path == path)
        || session
            .root
            .as_ref()
            .and_then(|root| root.find(&path))
            .is_some();
    if !known {
        return Err("请先扫描这个项目".into());
    }
    open_in_file_manager(&path)
}

/// 应用趋势页的定位。路径不在扫描会话里，白名单改用趋势存储里的目录清单。
#[tauri::command]
fn reveal_trend_path(app: AppHandle, path: String) -> Result<(), String> {
    let dir = data_dir(&app)?;
    let store = trends::load(&dir);
    if !trends::is_known_path(&store, &path) {
        return Err("这个目录不在趋势记录里，先量一次再定位".into());
    }
    open_in_file_manager(&path)
}

#[tauri::command]
async fn trash_cache(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<u64, String> {
    let home = home(&app)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active || session.kind != ScanKind::Caches {
            return Err("请先扫描应用缓存".into());
        }
        let running = scan::running_apps()?;
        let roots = scan::Roots::resolve(&home);
        scan::cleanup::move_cache(&roots, &mut session.rows, &path, &running, move_to_trash)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn trash_caches(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<scan::cleanup::BatchResult, String> {
    if window.label() != "main" {
        return Err("批量清理只从主窗口发起".into());
    }
    let home = home(&app)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active || session.kind != ScanKind::Caches {
            return Err("请先扫描应用缓存".into());
        }
        let running = scan::running_apps()?;
        let roots = scan::Roots::resolve(&home);
        Ok(scan::cleanup::move_batch(
            &roots,
            &mut session.rows,
            paths,
            &running,
            move_to_trash,
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 生成清理计划。只读，不产生任何文件系统改动。
#[tauri::command]
async fn plan_cleanup(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<CleanupPlan, String> {
    let home = home(&app)?;
    let dir = data_dir(&app)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cancelled = state.cancelled.clone();
        let (rows, custom_dirs) = {
            let mut session = state.session.lock().map_err(|error| error.to_string())?;
            if session.active {
                return Err("请先等待扫描完成".into());
            }
            (
                std::mem::take(&mut session.rows),
                store::load_custom_dirs(&dir),
            )
        };
        let running = scan::running_apps().unwrap_or_default();
        let plan = scan::cleanup::plan_with_custom(
            &home,
            &rows,
            &paths,
            &running,
            &custom_dirs,
            &cancelled,
        );
        if let Ok(mut session) = state.session.lock() {
            session.rows = rows;
        }
        Ok(plan)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 扫描视图的固定选项：大文件阈值四档与类型构成分类。
#[derive(serde::Serialize)]
struct ScanOptions {
    thresholds: Vec<u64>,
    default_threshold: u64,
    categories: Vec<&'static str>,
}

#[tauri::command]
fn scan_options() -> ScanOptions {
    ScanOptions {
        thresholds: scan::LARGE_FILE_THRESHOLDS.to_vec(),
        default_threshold: scan::LARGE_FILE_THRESHOLD,
        categories: scan::TYPE_CATEGORIES.to_vec(),
    }
}

/// 清理规则目录：分组、风险等级与规则清单，供界面分组渲染。
#[derive(serde::Serialize)]
struct Catalog {
    groups: Vec<CatalogGroup>,
    rules: Vec<CatalogRule>,
    protected: Vec<&'static str>,
}

#[derive(serde::Serialize)]
struct CatalogGroup {
    key: &'static str,
    label: &'static str,
}

#[derive(serde::Serialize)]
struct CatalogRule {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    risk: &'static str,
    risk_label: &'static str,
    recovery: &'static str,
    default_checked: bool,
}

#[tauri::command]
fn cleanup_catalog() -> Catalog {
    use scan::cache_rules::{RuleGroup, APPS, RULES};
    let mut rules = Vec::new();
    for rule in RULES
        .iter()
        .map(|rule| rule.meta)
        .chain(APPS.iter().map(|app| app.meta))
    {
        rules.push(CatalogRule {
            id: rule.id,
            name: rule.name,
            group: rule.group.key(),
            risk: rule.risk.key(),
            risk_label: rule.risk.label(),
            recovery: rule.recovery,
            default_checked: rule.risk.default_checked(),
        });
    }
    Catalog {
        groups: RuleGroup::ALL
            .iter()
            .filter(|group| **group != RuleGroup::Custom)
            .map(|group| CatalogGroup {
                key: group.key(),
                label: group.label(),
            })
            .collect(),
        rules,
        protected: scan::guard::PROTECTED_LABELS.to_vec(),
    }
}

/// 上一次清理中每个路径记录的大小，用于回涨判定。
fn last_cleanup_sizes(dir: &Path) -> HashMap<String, u64> {
    let mut sizes = HashMap::new();
    if let Some(record) = store::load_history(dir).into_iter().next() {
        for item in record.items {
            sizes.insert(item.path, item.size);
        }
    }
    sizes
}

#[tauri::command]
fn cleanup_history(app: AppHandle) -> Result<Vec<store::CleanupRecord>, String> {
    Ok(store::load_history(&data_dir(&app)?))
}

/// 把设置里的提醒偏好转成判定规则。
fn alert_rule(settings: &settings::TrendsSetting) -> trends::AlertRule {
    trends::AlertRule {
        enabled: settings.alert,
        threshold: settings.threshold_gb * 1_000_000_000,
        window_days: settings.window_days as i64,
    }
}

/// 有命中且用户打开了通知时发一条系统通知；同一天只发一次。
/// 通知失败只记日志：页面里的标记仍在，不影响主流程。
fn notify_alerts(
    app: &AppHandle,
    dir: &Path,
    report: &trends::TrendReport,
    rule: trends::AlertRule,
) {
    if report.alerts.is_empty() {
        return;
    }
    let day = trends::today();
    if trends::notified_today(dir, day.day) {
        return;
    }
    let names: Vec<String> = report
        .alerts
        .iter()
        .take(3)
        .map(|alert| {
            format!(
                "{} {}",
                alert.name,
                crate::trends::growth_label(alert.growth)
            )
        })
        .collect();
    let rest = report.alerts.len().saturating_sub(names.len());
    let body = format!(
        "{} 个应用 {} 天增长超过 {} GB：{}{}",
        report.alerts.len(),
        report.alerts[0].window_days,
        rule.threshold / 1_000_000_000,
        names.join("、"),
        if rest > 0 {
            format!(" 等 {rest} 个")
        } else {
            String::new()
        }
    );
    {
        use tauri_plugin_notification::NotificationExt;
        if let Err(error) = app
            .notification()
            .builder()
            .title("桌面脉搏 · 应用占用增长")
            .body(&body)
            .show()
        {
            log::warn!("应用趋势：发送系统通知失败：{error}");
            return;
        }
    }
    if let Err(error) = trends::mark_notified(dir, day.day) {
        log::warn!("应用趋势：记录通知日期失败：{error}");
    }
}

/// 读取已存的应用趋势快照，不做测量。没有记录时返回空报告。
#[tauri::command]
fn app_trends(
    app: AppHandle,
    settings: State<'_, settings::SettingsState>,
) -> Result<trends::TrendReport, String> {
    let dir = data_dir(&app)?;
    let store = trends::load(&dir);
    let rule = settings
        .snapshot()
        .map(|snapshot| alert_rule(&snapshot.trends))?;
    Ok(trends::report(&store, None, &trends::today(), rule))
}

/// 立即测量一次各应用数据目录的占用，覆盖今天的快照并返回报告。
#[tauri::command]
async fn measure_app_trends(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: State<'_, settings::SettingsState>,
) -> Result<trends::TrendReport, String> {
    let dir = data_dir(&app)?;
    let home = home(&app)?;
    let snapshot = settings.snapshot()?;
    let rule = alert_rule(&snapshot.trends);
    let notify = snapshot.trends.notify;
    let state = state.inner().clone();
    {
        let mut busy = state.trend_busy.lock().map_err(|error| error.to_string())?;
        if *busy {
            return Err("正在测量应用占用，请稍候".into());
        }
        *busy = true;
    }
    state.trend_cancelled.store(false, Ordering::Relaxed);
    let cancelled = state.trend_cancelled.clone();
    let progress_app = app.clone();
    let target = dir.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let roots = scan::Roots::resolve(&home);
        let mut emitted = Instant::now();
        let mut progress = move |name: &str, bytes: u64| {
            if emitted.elapsed() < std::time::Duration::from_millis(250) {
                return;
            }
            emitted = Instant::now();
            let _ = progress_app.emit(
                "trends-progress",
                serde_json::json!({ "current": name, "bytes": bytes }),
            );
        };
        let measured = trends::measure(&roots, &cancelled, &mut progress);
        if cancelled.load(Ordering::Relaxed) {
            return Err("测量已取消".to_string());
        }
        if measured.apps.is_empty() {
            return Err("没有找到可测量的应用数据目录".to_string());
        }
        let day = trends::today();
        let snapshot = trends::snapshot(day, &measured);
        let store = trends::Store::record_and_save(&target, snapshot, &measured)?;
        Ok(trends::report(
            &store,
            Some(&measured),
            &trends::today(),
            rule,
        ))
    })
    .await;
    if let Ok(mut busy) = state.trend_busy.lock() {
        *busy = false;
    }
    // 外层是 join 错误，内层是测量/落盘错误，两层都要展开。
    let report = outcome.map_err(|error| error.to_string())??;
    if notify {
        notify_alerts(&app, &dir, &report, rule);
    }
    Ok(report)
}

#[tauri::command]
fn cancel_trends(state: State<'_, AppState>) {
    state.trend_cancelled.store(true, Ordering::Relaxed);
}

#[tauri::command]
fn cleanup_progress(state: State<'_, AppState>) -> Result<Option<CleanupProgress>, String> {
    let cleanup = state.cleanup.lock().map_err(|error| error.to_string())?;
    Ok(cleanup
        .as_ref()
        .and_then(|session| session.progress.clone()))
}

#[tauri::command]
async fn start_cleanup(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<scan::cleanup::BatchResult, String> {
    let home = home(&app)?;
    let dir = data_dir(&app)?;
    let state = state.inner().clone();
    let token = {
        let mut cleanup = state.cleanup.lock().map_err(|error| error.to_string())?;
        if cleanup.is_some() {
            return Err("cleanup-in-progress".into());
        }
        let mut session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active {
            return Err("scan-in-progress".into());
        }
        let token = state.cleanup_seq.fetch_add(1, Ordering::Relaxed) + 1;
        *cleanup = Some(CleanupSession {
            token,
            progress: None,
        });
        session.index_invalid = session.root.is_some();
        token
    };
    let guard = CleanupGuard::new(app.clone(), state.clone(), token);
    let cleanup_state = state.clone();
    let cleanup_app = app.clone();
    let sink_state = state.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let (rows, custom_dirs) = {
            let mut session = cleanup_state
                .session
                .lock()
                .map_err(|error| error.to_string())?;
            (
                std::mem::take(&mut session.rows),
                store::load_custom_dirs(&dir),
            )
        };
        let running = scan::running_apps().unwrap_or_default();
        let plan = scan::cleanup::plan_with_custom(
            &home,
            &rows,
            &paths,
            &running,
            &custom_dirs,
            &cleanup_state.cancelled,
        );
        let wanted = plan
            .items
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>();
        let planned: Vec<PlanItem> = plan.items.clone();
        let mut rows = rows;
        let done = std::cell::Cell::new(0usize);
        let failed = std::cell::Cell::new(0usize);
        let report_progress = |index: usize, total: usize, current: &str| {
            let payload = CleanupProgress {
                token,
                kind: "caches",
                index,
                total,
                current: current.to_owned(),
                moved: done.get(),
                failed: failed.get(),
            };
            if let Ok(mut cleanup) = sink_state.cleanup.lock() {
                if let Some(session) = cleanup.as_mut() {
                    session.progress = Some(payload.clone());
                }
            }
            let _ = cleanup_app.emit("cleanup-progress", payload);
        };
        let roots = scan::Roots::resolve(&home);
        let result = scan::cleanup::execute_with_custom(
            &roots,
            &mut rows,
            &wanted,
            &running,
            &custom_dirs,
            move_to_trash,
            |index, total, current| {
                if !current.is_empty() {
                    done.set(index);
                }
                report_progress(index, total, current);
            },
        );
        done.set(result.moved.len());
        failed.set(result.skipped.len());
        let record = store::CleanupRecord {
            finished_at: now_millis(),
            items: planned
                .iter()
                .map(|item| store::CleanupItem {
                    path: item.path.clone(),
                    size: item.size,
                    risk: format!("{:?}", item.risk),
                    ok: result.moved.contains(&item.path),
                    reason: result
                        .skipped
                        .iter()
                        .find(|skipped| skipped.path == item.path)
                        .map(|skipped| skipped.reason.clone()),
                    disposition: "trash".into(),
                    recovery: item.recovery.clone(),
                })
                .collect(),
            succeeded: result.moved.len(),
            failed: result.skipped.len(),
            skipped: plan.blocked.len(),
            trashed_bytes: result.trashed_bytes,
            released_bytes: result.released_bytes,
        };
        let _ = store::append_history(&dir, record);
        if let Ok(mut session) = cleanup_state.session.lock() {
            session.rows = rows;
        }
        Ok::<_, String>(result)
    })
    .await
    .map_err(|error| error.to_string())?;

    match result {
        Ok(result) => {
            let outcome = if result.skipped.is_empty() {
                "completed"
            } else if result.moved.is_empty() {
                "failed"
            } else {
                "partial"
            };
            guard.finish(CleanupOutcome {
                token,
                kind: "caches",
                outcome,
                moved: result.moved.len(),
                failed: result.skipped.len(),
                trashed_bytes: result.trashed_bytes,
                released_bytes: result.released_bytes,
                message: None,
            });
            Ok(result)
        }
        Err(error) => {
            guard.finish(CleanupOutcome {
                token,
                kind: "caches",
                outcome: "failed",
                moved: 0,
                failed: 0,
                trashed_bytes: 0,
                released_bytes: 0,
                message: Some(error.clone()),
            });
            Err(error)
        }
    }
}

/// 大文件删除计划：逐项校验守卫，确认位于本次索引的大文件清单内。
#[tauri::command]
fn plan_large_files(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<scan::cleanup::CleanupPlan, String> {
    let home = home(&app)?;
    let session = state.session.lock().map_err(|error| error.to_string())?;
    if session.kind != ScanKind::Disk {
        return Err("请先扫描磁盘".into());
    }
    if session.index_invalid {
        return Err("索引已失效，请重新扫描".into());
    }
    Ok(scan::cleanup::plan_large_files(
        &home,
        &session.large_files,
        &paths,
    ))
}

/// 大文件删除：独立会话，逐项守卫 + 废纸篓，结果写入清理历史。
#[tauri::command]
async fn delete_large_files(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<scan::cleanup::BatchResult, String> {
    let home = home(&app)?;
    let dir = data_dir(&app)?;
    let state = state.inner().clone();
    let (token, large_files) = {
        let mut cleanup = state.cleanup.lock().map_err(|error| error.to_string())?;
        if cleanup.is_some() {
            return Err("cleanup-in-progress".into());
        }
        let session = state.session.lock().map_err(|error| error.to_string())?;
        if session.active {
            return Err("scan-in-progress".into());
        }
        if session.kind != ScanKind::Disk || session.index_invalid {
            return Err("请先扫描磁盘".into());
        }
        let token = state.cleanup_seq.fetch_add(1, Ordering::Relaxed) + 1;
        *cleanup = Some(CleanupSession {
            token,
            progress: None,
        });
        (token, session.large_files.clone())
    };
    let guard = CleanupGuard::new(app.clone(), state.clone(), token);
    let sink_state = state.clone();
    let sink_app = app.clone();
    let planned = scan::cleanup::plan_large_files(&home, &large_files, &paths);
    let wanted: Vec<String> = planned.items.iter().map(|item| item.path.clone()).collect();
    let wanted_for_history = planned.items.clone();
    let blocked_count = planned.blocked.len();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let report_progress = |index: usize, total: usize, current: &str| {
            let payload = CleanupProgress {
                token,
                kind: "large",
                index,
                total,
                current: current.to_owned(),
                moved: 0,
                failed: 0,
            };
            if let Ok(mut cleanup) = sink_state.cleanup.lock() {
                if let Some(session) = cleanup.as_mut() {
                    session.progress = Some(payload.clone());
                }
            }
            let _ = sink_app.emit("cleanup-progress", payload);
        };
        let result = scan::cleanup::delete_large_files(
            &home,
            &large_files,
            &wanted,
            move_to_trash,
            report_progress,
        );
        let moved: std::collections::HashSet<String> = result.moved.iter().cloned().collect();
        let record = store::CleanupRecord {
            finished_at: now_millis(),
            items: wanted_for_history
                .iter()
                .map(|item| store::CleanupItem {
                    path: item.path.clone(),
                    size: item.size,
                    risk: format!("{:?}", item.risk),
                    ok: moved.contains(&item.path),
                    reason: result
                        .skipped
                        .iter()
                        .find(|skipped| skipped.path == item.path)
                        .map(|skipped| skipped.reason.clone()),
                    disposition: "trash".into(),
                    recovery: item.recovery.clone(),
                })
                .collect(),
            succeeded: result.moved.len(),
            failed: result.skipped.len(),
            skipped: blocked_count,
            trashed_bytes: result.trashed_bytes,
            released_bytes: result.released_bytes,
        };
        let _ = store::append_history(&dir, record);
        if let Ok(mut session) = sink_state.session.lock() {
            session.index_invalid = session.root.is_some();
        }
        Ok::<_, String>(result)
    })
    .await
    .map_err(|error| error.to_string())?;

    match outcome {
        Ok(result) => {
            let outcome = if result.skipped.is_empty() {
                "completed"
            } else if result.moved.is_empty() {
                "failed"
            } else {
                "partial"
            };
            guard.finish(CleanupOutcome {
                token,
                kind: "large",
                outcome,
                moved: result.moved.len(),
                failed: result.skipped.len(),
                trashed_bytes: result.trashed_bytes,
                released_bytes: result.released_bytes,
                message: None,
            });
            Ok(result)
        }
        Err(error) => {
            guard.finish(CleanupOutcome {
                token,
                kind: "large",
                outcome: "failed",
                moved: 0,
                failed: 0,
                trashed_bytes: 0,
                released_bytes: 0,
                message: Some(error.clone()),
            });
            Err(error)
        }
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[tauri::command]
fn custom_dirs(app: AppHandle) -> Result<Vec<String>, String> {
    Ok(store::load_custom_dirs(&data_dir(&app)?))
}

#[tauri::command]
fn add_custom_dir(app: AppHandle, path: String) -> Result<Vec<String>, String> {
    let home = home(&app)?;
    let dir = data_dir(&app)?;
    let target = PathBuf::from(&path);
    if !target.is_absolute() {
        return Err("请选择绝对路径".into());
    }
    let meta = std::fs::symlink_metadata(&target).map_err(|_| "目录不存在".to_string())?;
    if !meta.is_dir() {
        return Err("只能添加目录".into());
    }
    scan::guard::check(&home, &target).map_err(|reject| reject.reason())?;
    let mut dirs = store::load_custom_dirs(&dir);
    if !dirs.iter().any(|item| item == &path) {
        dirs.push(path);
        store::save_custom_dirs(&dir, &dirs)?;
    }
    Ok(dirs)
}

#[tauri::command]
fn remove_custom_dir(app: AppHandle, path: String) -> Result<Vec<String>, String> {
    let dir = data_dir(&app)?;
    let mut dirs = store::load_custom_dirs(&dir);
    dirs.retain(|item| item != &path);
    store::save_custom_dirs(&dir, &dirs)?;
    Ok(dirs)
}

#[tauri::command]
async fn open_trash(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("只从主窗口打开回收站或废纸篓".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        let _ = &app;
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("/usr/bin/open");
            command.arg(home(&app)?.join(".Trash"));
            command
        };
        #[cfg(windows)]
        let mut command = {
            let root = std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录")?;
            let mut command = Command::new(PathBuf::from(root).join("explorer.exe"));
            command.arg("shell:RecycleBinFolder");
            command
        };
        let status = command.status().map_err(|error| error.to_string())?;
        if !status.success() {
            return Err("无法打开回收站或废纸篓，请在系统中手动打开".into());
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn has_native_tools() -> bool {
    cfg!(any(target_os = "macos", windows))
}

#[tauri::command]
fn has_capture_tools() -> bool {
    cfg!(any(target_os = "macos", windows))
}

#[derive(serde::Serialize)]
struct CaptureFeatures {
    ocr: bool,
    window: bool,
    system_area: bool,
}

/// 截图工作台按能力显示按钮：两端都提供区域、当前窗口与系统框选（Windows 用同一个覆盖层选区实现）。
#[tauri::command]
fn capture_features() -> CaptureFeatures {
    CaptureFeatures {
        ocr: true,
        window: true,
        system_area: true,
    }
}

#[tauri::command]
fn set_app_theme(app: AppHandle, preference: &str, dark: bool) -> Result<(), String> {
    let theme = match preference {
        "system" => None,
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => return Err("不支持的主题".into()),
    };
    app.set_theme(theme);
    status::set_brand_theme(&app, dark)
}

macro_rules! handler {
    ($($module:ident::$command:ident),* $(,)?) => {
        tauri::generate_handler![
            device_hub::hub_get_snapshot,
            device_hub::hub_start_service,
            device_hub::hub_stop_service,
            device_hub::hub_networks,
            device_hub::hub_open_share,
            device_hub::hub_share_control,
            device_hub::hub_offer_files,
            has_native_tools,
            has_capture_tools,
            capture_features,
            set_app_theme,
            lifecycle::autostart_enabled,
            lifecycle::set_autostart,
            lifecycle::open_log_folder,
            lifecycle::export_diagnostics,
            status::set_update_available,
            caption::set_window_caption,
            settings::capture_settings,
            settings::save_capture_shortcut,
            settings::save_capture_delay,
            settings::save_capture_output,
            settings::pick_save_directory,
            settings::save_trends_setting,
            settings::save_status_alert,
            settings::save_shots_setting,
            scan_folder,
            scan_progress,
            scan_children,
            scan_large_files,
            reveal_trend_path,
            scan_type_breakdown,
            scan_options,
            scan_related_caches,
            scan_artifacts,
            cancel_artifacts,
            app_trends,
            measure_app_trends,
            cancel_trends,
            cancel_scan,
            reveal,
            trash_cache,
            trash_caches,
            cleanup_catalog,
            plan_cleanup,
            start_cleanup,
            cleanup_progress,
            cleanup_history,
            plan_large_files,
            delete_large_files,
            custom_dirs,
            add_custom_dir,
            remove_custom_dir,
            open_trash,
            status::system_status,
            status::open_main,
            status::open_dashboard,
            status::weather::search_weather_cities,
            status::weather::weather_forecast,
            $($module::$command),*
        ]
    };
}

fn main() {
    let builder = tauri::Builder::default()
        // 单实例插件必须最先注册：第二个进程会在这里唤起已有窗口后退出。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            log::info!("检测到重复启动，唤起主窗口");
            if let Err(error) = status::open_main(app.clone()) {
                log::warn!("唤起主窗口失败：{error}");
            }
        }))
        .plugin(
            tauri_plugin_log::Builder::new()
                .targets([
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                        file_name: Some("DeskPulse".into()),
                    }),
                ])
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(7))
                .max_file_size(2 * 1024 * 1024)
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .manage(AppState::default())
        .manage(device_hub::Lifecycle::default())
        .manage(Arc::new(Mutex::new(status::Sampler::default())))
        .manage(capture::CaptureState::default())
        .setup(|app| {
            let settings = settings::load(app.handle());
            app.manage(settings::SettingsState::new(settings.clone()));
            status::setup(app.handle(), settings.delay.seconds)?;
            capture::setup(app.handle(), &settings);
            // 点通知回到应用趋势页。注册了 Rust 侧动作处理后，插件才会要求系统回报点击。
            {
                use tauri_plugin_notification::NotificationExt;
                let handle = app.handle().clone();
                if let Err(error) = app.notification().on_action(move |performed| {
                    if matches!(performed.action_id(), "tap" | "default") {
                        status::open_trends(&handle);
                    }
                }) {
                    log::warn!("无法注册通知点击处理：{error}");
                }
            }
            // 应用趋势一天一条快照。启动 45 秒后若今天还没有记录，后台静默测一次；
            // 失败只记日志，不打扰用户，也不再安排定时器。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(45)).await;
                    let dir = match data_dir(&handle) {
                        Ok(dir) => dir,
                        Err(error) => {
                            log::warn!("应用趋势：找不到数据目录：{error}");
                            return;
                        }
                    };
                    let settings = handle
                        .state::<settings::SettingsState>()
                        .snapshot()
                        .unwrap_or_default();
                    let rule = alert_rule(&settings.trends);
                    let notify = settings.trends.notify;
                    let target = dir.clone();
                    let notify_handle = handle.clone();
                    let measured = tauri::async_runtime::spawn_blocking(move || {
                        trends::sweep(&handle, &target, rule)
                    })
                    .await;
                    match measured {
                        Ok(Some(report)) if notify => {
                            notify_alerts(&notify_handle, &dir, &report, rule)
                        }
                        Ok(_) => {}
                        Err(error) => log::warn!("应用趋势：后台采样失败：{error}"),
                    }
                });
            }
            // 系统阈值提醒：每分钟看一次内存与启动卷占用，超过设置值时发通知；
            // 同一项 30 分钟内只发一条，关掉开关后不再发。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut log = status::alerts::AlertLog::default();
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        let Some(alert) = handle
                            .state::<settings::SettingsState>()
                            .snapshot()
                            .ok()
                            .map(|settings| settings.status_alert)
                        else {
                            continue;
                        };
                        if !alert.enabled {
                            continue;
                        }
                        let sampler =
                            Arc::clone(handle.state::<Arc<Mutex<status::Sampler>>>().inner());
                        let pressure = tauri::async_runtime::spawn_blocking(move || {
                            sampler
                                .lock()
                                .ok()
                                .and_then(|mut sampler| sampler.pressure())
                        })
                        .await
                        .ok()
                        .flatten();
                        let Some(pressure) = pressure else {
                            continue;
                        };
                        let thresholds = status::alerts::Thresholds {
                            memory_percent: alert.memory_percent,
                            disk_percent: alert.disk_percent,
                        };
                        for item in status::alerts::evaluate(
                            pressure.memory_used,
                            pressure.memory_total,
                            pressure.disk_available,
                            pressure.disk_total,
                            &thresholds,
                        ) {
                            if !log.due(item.kind, Instant::now()) {
                                continue;
                            }
                            log::info!("系统提醒：{}", item.body);
                            use tauri_plugin_notification::NotificationExt;
                            if let Err(error) = handle
                                .notification()
                                .builder()
                                .title("桌面脉搏 · 系统提醒")
                                .body(&item.body)
                                .show()
                            {
                                log::warn!("系统提醒：发送通知失败：{error}");
                            }
                        }
                    }
                });
            }
            log::info!(
                "桌面脉搏 {} 启动于 {} {}",
                app.package_info().version,
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            Ok(())
        })
        .on_window_event(|window, event| {
            status::window_event(window, event);
            #[cfg(any(target_os = "macos", windows))]
            capture::drop_pin(window, event);
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());

    let builder = builder.invoke_handler(handler![
        capture::open_capture,
        capture::capture_screen,
        capture::start_capture_overlay,
        capture::take_capture_overlay,
        capture::show_capture_overlay,
        capture::close_capture_overlay,
        capture::edit_capture_overlay,
        capture::set_capture_overlay_region,
        capture::take_capture_scroll_region,
        capture::capture_display_size,
        capture::capture_shortcut,
        capture::take_capture,
        capture::recognize_capture,
        capture::copy_capture,
        capture::copy_recognized_text,
        capture::copy_plain_text,
        capture::save_capture,
        capture::pin_capture,
        capture::take_pin,
        capture::zoom_pin,
        capture::pin_click_through,
        capture::close_pin,
        capture::shot_history,
        capture::shot_thumb,
        capture::shot_pin,
        capture::shot_copy,
        capture::shot_delete,
        capture::shot_clear,
        capture::shot_reveal,
        status::quit_process,
        status::reveal_process
    ]);

    builder
        .run(tauri::generate_context!())
        .expect("DeskPulse could not start");
}
