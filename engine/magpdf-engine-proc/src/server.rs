//! 管道服务端：会话建立、心跳、文档、瓦片渲染与取回、基准方法（《接口协议》第 4、6.3 节）。
//!
//! 一条连接一个读循环 + 一个写循环。读循环收到请求后按方法派发：不碰 PDFium 的（`session.*`、
//! `bench.*`、`tile.fetch`）在通信线程上直接应答；渲染请求立即应答 `requestIds`，瓦片在后台渲染完成后
//! 以 `render.tileReady` 事件送达。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::method_permissions::needs;
use crate::ocr::Recognizer;
use crate::ocr_cache::OcrCache;
use crate::picture_out;
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use magpdf_engine::batch::{BatchError, BatchReport, SerialBatch};
use magpdf_engine::builtin::BuiltinError;
use magpdf_engine::calibration::CalibrationError;
use magpdf_engine::component::{ComponentKind, ComponentProblem};
use magpdf_engine::edit::{
    Change, EditError, HitMode, ImageCropView, ObjectId, ObjectSummary, Paint, PathStyle,
    ShapeSpec, ZOrder, check_seam_numbers,
};
use magpdf_engine::image_component::{ImageAsset, ImageKind, SealPicture, SeamEdge};
use magpdf_engine::ocr_layer::{OcrLayer, OcrLayerLine};
use magpdf_engine::overlay::{BaseCut, OverlayError};
use magpdf_engine::prepare;
use magpdf_engine::save::SaveError;
use magpdf_engine::scan_page::PageKind;
use magpdf_ipc::frame::{self, Incoming};
use magpdf_ipc::messages::{
    self, BenchEngineParams, Check, CheckSeverity, Color, ColorDocumentParams, ColorObjectsParams,
    ColorPickParams, ColorShowParams, ColorShown, ColorSpace, CompPlaceParams, CompPlaceResult,
    CompSetFieldParams, CompSetTabOrderParams, CompUpdateParams, ComponentInfo, ComponentValues,
    DocChanged, DocCloseParams, DocInfo, DocOpenParams, DocSaveParams, DocSaveResult, DocSaved,
    DocSnapshot, DocSnapshotParams, EchoParams, EditDeleteParams, EditExplodeFormParams,
    EditExplodeFormResult, EditInsertShapeParams, EditResult, EditSetStyleParams,
    EditSetTextParams, EditSetTextResult, EditTransformEachParams, EditTransformParams,
    EditZOrderParams, ErrorCode, ExtractPurpose, Fidelity, FidelityCheckParams, FidelityResult,
    HelloParams, HelloResult, HistoryJumpParams, HistoryList, HistoryParams, JsonValue, LayerMode,
    OBJ_LIST_MAX, ObjDetail, ObjDetailKind, ObjGetParams, ObjHitTestParams, ObjListParams,
    PageChange, PageColors, PageInfo, PingParams, RenderTilesParams, RenderTilesResult, Request,
    RequestId, Response, RoundtripParams, RoundtripResult, RpcError, SaveMode, StallParams,
    StyleDetail, TextDetail, TileCoord, TileFetchParams, TileFetchResult, ZOrderOp, method,
};
use magpdf_ipc::shm::{self, Layout, MappedRegion};
use magpdf_ipc::{PROTOCOL_VERSION, pipe, pump};
use pdfium_sys::Matrix;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{Semaphore, mpsc};

use crate::pdfium_thread::{
    EditOp, Edited, EngineError, EngineHandle, Layer, Notice, PageFidelity, PageShape,
    SnapshotConfig,
};
use crate::recovery::{DocRecovery, RecoveryFile};
use crate::slots::{SlotTable, TileKey};

/// 引擎配置（命令行参数）。
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub pipe: String,
    pub session: String,
    pub recovery: Option<PathBuf>,
    pub slots: u32,
    /// 打开只给测试用的方法（`bench.stall`）。
    pub test_hooks: bool,
}

impl EngineConfig {
    /// 解析 `--pipe <名字> --session <ID> [--recovery <路径>] [--slots <n>] [--test-hooks]`。
    pub fn from_args(args: impl Iterator<Item = String>) -> Result<Self> {
        let mut pipe = None;
        let mut session = None;
        let mut recovery = None;
        let mut slots = shm::DEFAULT_SLOTS;
        let mut test_hooks = false;
        let mut it = args;
        while let Some(flag) = it.next() {
            let mut value = || -> Result<String> {
                it.next().with_context(|| format!("参数 {flag} 缺少取值"))
            };
            match flag.as_str() {
                "--pipe" => pipe = Some(value()?),
                "--session" => session = Some(value()?),
                "--recovery" => recovery = Some(PathBuf::from(value()?)),
                "--slots" => slots = value()?.parse().context("槽位数不是整数")?,
                "--test-hooks" => test_hooks = true,
                other => anyhow::bail!("未知参数 {other}"),
            }
        }
        Ok(Self {
            pipe: pipe.context("缺少 --pipe")?,
            session: session.context("缺少 --session")?,
            recovery,
            slots,
            test_hooks,
        })
    }
}

/// 后台任务发给主进程的消息：要等 PDFium 线程的请求的响应，或事件（通知）。
/// 不等 PDFium 的请求由读循环直接应答，不走这里。
#[derive(Debug)]
pub enum Outgoing {
    Response(Response),
    Event(String, JsonValue),
}

/// 引擎会话的全部状态，通信线程与 PDFium 线程的交接点。
pub struct Engine {
    pub pipe: String,
    pub session_id: String,
    pub engine: EngineHandle,
    /// PDFium 线程主动发出来的通知（后台保真校验的结论）。连接建立时取走，转成事件发给主进程；
    /// 一个引擎只服务一条连接，所以只取一次。
    pub notices: Mutex<Option<mpsc::UnboundedReceiver<Notice>>>,
    pub shm: Mutex<MappedRegion>,
    pub slots: Mutex<SlotTable>,
    pub recovery: Mutex<RecoveryFile>,
    /// 已打开文档的路径（docId → 路径）。恢复文件按路径记账，通信线程查它就行，不用去等 PDFium 线程。
    pub doc_paths: Mutex<HashMap<u32, String>>,
    recognizer: Mutex<Recognizer>,
    ocr_slot: Arc<Semaphore>,
    /// 识别结果缓存，`session.hello` 给了缓存目录之后才有（`<cacheDir>/ocr-cache`）。
    ocr_cache: Mutex<Option<OcrCache>>,
    /// 引擎启动时从恢复文件读回的文档，在 `session.hello` 的返回值里告诉主进程。
    pub restored: Mutex<Vec<DocInfo>>,
    /// 渲染期间的测量开关：为 true 时把"渲染 + 写入共享内存"的耗时记进 `bench_samples`。
    pub measure: AtomicBool,
    pub bench_samples: Mutex<Vec<f64>>,
    pub shutdown: AtomicBool,
    pub next_request_id: AtomicU32,
    pub pdfium_revision: String,
    /// 是否认只给测试用的方法。
    pub test_hooks: bool,
}

impl Engine {
    /// 往指定连接发一条事件（渲染任务完成时用）。
    pub fn event_to<T: serde::Serialize>(
        &self,
        out: &mpsc::UnboundedSender<Outgoing>,
        name: &str,
        params: &T,
    ) {
        if let Some(value) = frame::json_value(params) {
            let _ = out.send(Outgoing::Event(name.to_owned(), value));
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("pipe", &self.pipe)
            .field("session", &self.session_id)
            .field("slots", &self.slots.lock().map(|s| s.slots()))
            .finish_non_exhaustive()
    }
}

/// 运行引擎，直到 `session.shutdown`，或者主进程那一头的连接断开。
///
/// 一个引擎只服务启动它的那个主进程的一条连接：管道名里有主进程的 PID 和随机串，主进程每次都是
/// 换一个名字重新启动引擎，不会回头再连。所以连接一断（主进程崩溃、被结束，或者它决定换掉这个引擎）
/// 引擎就退出，不留下来等。
pub async fn run(config: EngineConfig) -> Result<i32> {
    let engine = Arc::new(Engine::start(config)?);
    let pipe_name = engine.pipe.clone();
    let restored = engine.restored.lock().map(|r| r.len()).unwrap_or(0);
    // 管道名不写进日志：它是路径的样子，里面有主进程的进程号和随机串，对排查没用
    tracing::info!(
        pid = std::process::id(),
        pdfium = %engine.pdfium_revision,
        restored,
        "engine started"
    );
    let mut server = pipe::create_server(&pipe_name)?;
    if pipe::accept(&mut server).await?.is_some() {
        serve_connection(engine.clone(), server).await;
        if !engine.shutdown.load(Ordering::SeqCst) {
            tracing::info!("主进程的连接断了，引擎退出");
        }
    }
    engine.engine.shutdown();
    Ok(0)
}

impl Engine {
    fn start(config: EngineConfig) -> Result<Self> {
        let recovery_path = config
            .recovery
            .clone()
            .unwrap_or_else(|| PathBuf::from("magpdf-recovery.json"));
        let mut recovery = RecoveryFile::load(&recovery_path);
        // 共享内存由引擎创建（引擎重启时沿用同一会话的映射）。
        let region = shm::create(&config.session, Layout::new(config.slots))?;
        let (engine, notices) = EngineHandle::spawn(Some(snapshot_config(&recovery_path)))?;
        // 恢复：重新打开恢复文件里的文档。有自动备份的读备份（没保存的修改还在），路径仍记原来的。
        let mut restored = Vec::new();
        for (index, doc) in recovery.state().docs.clone().iter().enumerate() {
            let snapshot = doc
                .snapshot
                .as_deref()
                .filter(|file| Path::new(file).is_file());
            match engine.open_blocking(&doc.path, snapshot, doc.draft) {
                Ok(info) => restored.push(info),
                // 日志里不写文件路径（《工程规范》4）。
                Err(e) => tracing::warn!("恢复文件里的第 {} 份文档打不开：{e}", index + 1),
            }
        }
        if !restored.is_empty() {
            let _ = recovery.save();
        }
        let doc_paths = restored
            .iter()
            .map(|d| (d.doc_id, d.path.clone()))
            .collect();
        Ok(Self {
            pipe: config.pipe,
            session_id: config.session,
            engine,
            notices: Mutex::new(Some(notices)),
            shm: Mutex::new(region),
            slots: Mutex::new(SlotTable::new(config.slots)),
            recovery: Mutex::new(recovery),
            doc_paths: Mutex::new(doc_paths),
            recognizer: Mutex::new(Recognizer::default()),
            ocr_slot: Arc::new(Semaphore::new(1)),
            ocr_cache: Mutex::new(None),
            restored: Mutex::new(restored),
            measure: AtomicBool::new(false),
            bench_samples: Mutex::new(Vec::new()),
            shutdown: AtomicBool::new(false),
            next_request_id: AtomicU32::new(1),
            pdfium_revision: format!("pdfium {}", pdfium_sys::Library::linked_version()),
            test_hooks: config.test_hooks,
        })
    }
}

/// 自动备份（方案 9.3）写在恢复文件旁边，文件名以恢复文件的名字开头（`session-<PID>-…pdf`），
/// 主进程退出、用户答复了恢复对话框时按恢复文件里记的路径删掉。间隔默认 2 分钟，`session.configure` 按偏好
/// 设置改；环境变量 `MAGPDF_RECOVERY_INTERVAL_MS` 可以改（测试用，设了之后 `session.configure` 不再改间隔）。
fn snapshot_config(recovery_path: &Path) -> SnapshotConfig {
    const DEFAULT_INTERVAL: Duration = Duration::from_secs(120);
    let interval = std::env::var("MAGPDF_RECOVERY_INTERVAL_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(DEFAULT_INTERVAL, Duration::from_millis);
    SnapshotConfig {
        dir: recovery_path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        prefix: recovery_path
            .file_stem()
            .map_or_else(|| "magpdf".to_owned(), |s| s.to_string_lossy().into_owned()),
        interval,
    }
}

/// 自动备份写好了：记进恢复文件，删掉这份文档上一份备份。
fn record_snapshot(engine: &Engine, doc_id: u32, file: &Path) {
    let Some(path) = engine
        .doc_paths
        .lock()
        .ok()
        .and_then(|paths| paths.get(&doc_id).cloned())
    else {
        // 文档已经关了：备份没用了
        let _ = std::fs::remove_file(file);
        return;
    };
    let file = file.to_string_lossy().into_owned();
    if let Ok(mut recovery) = engine.recovery.lock() {
        if let Some(old) = recovery.set_snapshot(&path, file.clone())
            && old != file
        {
            let _ = std::fs::remove_file(old);
        }
        let _ = recovery.save();
    }
}

/// 这份文档的自动备份作废了（存好了、关掉了）：从恢复文件里去掉，删掉文件。
fn drop_snapshot(engine: &Engine, path: &str) {
    if let Ok(mut recovery) = engine.recovery.lock()
        && let Some(file) = recovery.take_snapshot(path)
    {
        let _ = std::fs::remove_file(file);
        let _ = recovery.save();
    }
}

/// 读循环能立刻应答的方法：不等 PDFium 线程。其余方法（包括不认识的）交给本连接的工作任务。
fn answered_inline(method_name: &str) -> bool {
    matches!(
        method_name,
        method::SESSION_HELLO
            | method::SESSION_PING
            | method::SESSION_SHUTDOWN
            | method::RENDER_TILES
            | method::RENDER_CANCEL
            | method::TILE_FETCH
            | method::BENCH_ECHO
            | method::BENCH_STALL
    )
}

/// 把一条待发消息编码成帧，排进写队列。
fn enqueue(msg: &Outgoing, pending: &mut VecDeque<Vec<u8>>) {
    let framed = match msg {
        Outgoing::Response(resp) => frame::encode(resp),
        Outgoing::Event(name, params) => frame::encode(&frame::notification(name, params)),
    };
    match framed {
        Ok(bytes) => pending.push_back(bytes),
        Err(e) => tracing::error!("编码消息失败：{e}"),
    }
}

/// 服务一条连接。命名管道是半双工的，读写放在同一个事件循环里（pump）：可读时把完整帧取出来处理，
/// 可写时把排队的响应与事件写出去。
///
/// 不等 PDFium 的请求（见 [`answered_inline`]）在读循环里直接应答：渲染请求立即应答 requestId，瓦片
/// 完成时以 `render.tileReady` 事件发出。要等 PDFium 线程的请求（`doc.open` 等）按到达顺序交给一个
/// 工作任务，响应经 `out_tx` 送回；读循环不等它们，所以 PDFium 忙的时候 `session.ping` 照样有应答。
/// OCR 拿到 PDFium 位图后交给后台推理，后续文档请求可以继续。
async fn serve_connection(engine: Arc<Engine>, conn: NamedPipeServer) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();
    let (slow_tx, mut slow_rx) = mpsc::unbounded_channel::<Request>();
    let worker = tokio::spawn({
        let engine = engine.clone();
        let out = out_tx.clone();
        async move {
            while let Some(req) = slow_rx.recv().await {
                let resp = dispatch(&engine, req.id, &req.method, req.params.as_ref(), &out).await;
                if let Some(resp) = resp
                    && out.send(Outgoing::Response(resp)).is_err()
                {
                    break;
                }
            }
        }
    });
    // PDFium 线程主动发出来的通知，转成事件。
    let notices = engine.notices.lock().ok().and_then(|mut n| n.take());
    let forwarder = notices.map(|mut notices| {
        let out = out_tx.clone();
        let engine = engine.clone();
        tokio::spawn(async move {
            while let Some(notice) = notices.recv().await {
                if let Notice::Snapshot { doc_id, file, .. } = &notice {
                    record_snapshot(&engine, *doc_id, file);
                    continue;
                }
                if let Some(event) = notice_event(notice)
                    && out.send(event).is_err()
                {
                    break;
                }
            }
        })
    });
    let mut reader = pump::FrameReader::new();
    let mut pending: VecDeque<Vec<u8>> = VecDeque::new();
    let mut written = 0usize;
    let mut closed = false;
    loop {
        // 1. 后台任务送来的响应与事件，编码后排队。
        while let Ok(msg) = out_rx.try_recv() {
            enqueue(&msg, &mut pending);
        }
        // 2. 尽量写。
        while let Some(front) = pending.front() {
            match pump::write_frame(&conn, &mut written, front) {
                Ok(()) => {
                    pending.pop_front();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    tracing::warn!("写管道失败，连接关闭：{e}");
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            break;
        }
        // 收到 session.shutdown 之后，等它的应答写出去再退出。
        if engine.shutdown.load(Ordering::SeqCst) && pending.is_empty() {
            break;
        }
        // 3. 尽量读，取完整帧。
        if let Err(e) = reader.pump(&conn) {
            tracing::info!("主进程断开连接：{e}");
            break;
        }
        while let Ok(Some(body)) = reader.next_frame() {
            let Ok(value) = serde_json::from_slice(&body) else {
                tracing::warn!("收到无法解析的帧，忽略");
                continue;
            };
            match Incoming::from_value(value) {
                Ok(Incoming::Request(req)) if answered_inline(&req.method) => {
                    let resp =
                        dispatch(&engine, req.id, &req.method, req.params.as_ref(), &out_tx).await;
                    if let Some(resp) = resp {
                        enqueue(&Outgoing::Response(resp), &mut pending);
                    }
                }
                Ok(Incoming::Request(req)) => {
                    if slow_tx.send(req).is_err() {
                        tracing::error!("处理队列已经关闭，请求被丢弃");
                    }
                }
                Ok(Incoming::Notification(_)) => {}
                Ok(Incoming::Response(resp)) => {
                    tracing::warn!("引擎收到了一条响应（id {}），忽略", resp.id);
                }
                Err(e) => tracing::warn!("无法解析的消息：{e}"),
            }
        }
        // 4. 等下一件事：管道可读；后台任务送来了响应或事件；还有没写完的帧而管道可写。
        //    定时醒一次只是兜底。
        tokio::select! {
            _ = conn.readable() => {}
            msg = out_rx.recv() => {
                if let Some(msg) = msg {
                    enqueue(&msg, &mut pending);
                }
            }
            _ = conn.writable(), if !pending.is_empty() => {}
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    worker.abort();
    if let Some(forwarder) = forwarder {
        forwarder.abort();
    }
}

/// PDFium 线程的通知对应哪条事件。
fn notice_event(notice: Notice) -> Option<Outgoing> {
    match notice {
        Notice::Fidelity {
            doc_id,
            page_id,
            fidelity,
        } => {
            let (status, reason, read_only) = wire_fidelity(fidelity);
            let result = FidelityResult {
                doc_id,
                page_id,
                status,
                reason,
                read_only,
            };
            frame::json_value(&result)
                .map(|value| Outgoing::Event(messages::event::FIDELITY_RESULT.to_owned(), value))
        }
        // 不发事件，记进恢复文件（见 serve_connection）
        Notice::Snapshot { .. } => None,
    }
}

/// 保真校验状态在协议里的写法：状态、原因、是不是连添加都不行，分开三个字段。
fn wire_fidelity(fidelity: PageFidelity) -> (Fidelity, Option<String>, Option<bool>) {
    match fidelity {
        PageFidelity::Pending => (Fidelity::Pending, None, None),
        PageFidelity::Ok => (Fidelity::Ok, None, None),
        PageFidelity::OverlayOnly(reason) => (
            Fidelity::OverlayOnly,
            Some(reason.to_owned()),
            prepare::read_only(reason).then_some(true),
        ),
    }
}

/// 派发一条请求；`None` 表示不需要应答。
async fn dispatch(
    engine: &Arc<Engine>,
    id: RequestId,
    method_name: &str,
    params: Option<&JsonValue>,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> Option<Response> {
    match handle_request(engine, id, method_name, params, out).await {
        Ok(Some(resp)) => Some(resp),
        Ok(None) => None,
        Err(e) => Some(frame::response_err(id, e)),
    }
}

/// 入口查作者给的权限（[`crate::method_permissions`] 那张表）：请求里 `docId` 指的那份文档缺哪一样就报 2006。
///
/// 要查权限的方法都不在读循环里直接应答（[`answered_inline`]），而是交给按到达顺序一个一个处理的工作任务（见
/// [`serve_connection`]），所以前面的 `doc.unlock` 做完了才查后面的请求。查和做之间还可能插进别的请求的只有
/// `render.region`（内容到 PDFium 线程空闲时才画）。插进来也不要紧：一份文档的权限只会从受限变成解开，`docId` 不
/// 重用，查过放行的不会又变成不许；插进来的内容（`page.insert` 别的文件）也要那份文件许可复制。
async fn check_permissions(
    engine: &Engine,
    method_name: &str,
    params: Option<&JsonValue>,
) -> std::result::Result<(), RpcError> {
    // 不认识的方法下面照样报“未知方法”
    if needs(method_name, ExtractPurpose::default()).is_none_or(<[_]>::is_empty) {
        return Ok(());
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Target {
        doc_id: u32,
        #[serde(default)]
        purpose: ExtractPurpose,
    }
    let target: Target = decode(params)?;
    let needs = needs(method_name, target.purpose).unwrap_or_default();
    let permissions = engine
        .engine
        .permissions(target.doc_id)
        .await
        .map_err(map_engine_error)?;
    permissions.require(needs)
}

/// 处理一条请求。返回 `Ok(None)` 表示没有要在这一轮直接返回的应答。
async fn handle_request(
    engine: &Arc<Engine>,
    id: RequestId,
    method_name: &str,
    params: Option<&JsonValue>,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> std::result::Result<Option<Response>, RpcError> {
    check_permissions(engine, method_name, params).await?;
    match method_name {
        method::OCR_PAGE => {
            let p: messages::OcrPageParams = decode(params)?;
            let permit = engine
                .ocr_slot
                .clone()
                .try_acquire_owned()
                .map_err(|_| ErrorCode::OcrBusy.error())?;
            let bitmap = engine
                .engine
                .ocr_bitmap(p.doc_id, p.page_id)
                .await
                .map_err(map_engine_error)?;
            let engine = engine.clone();
            let out = out.clone();
            let cache = engine.ocr_cache.lock().ok().and_then(|cache| cache.clone());
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let mut recognizer = engine
                        .recognizer
                        .lock()
                        .map_err(|_| ErrorCode::OcrFailed.error())?;
                    recognizer.recognize(p, bitmap, cache.as_ref())
                })
                .await
                .unwrap_or_else(|_| Err(ErrorCode::OcrFailed.error()));
                let response = match result {
                    Ok(result) => frame::response_ok(id, &result),
                    Err(error) => frame::response_err(id, error),
                };
                let _ = out.send(Outgoing::Response(response));
            });
            Ok(None)
        }
        method::OCR_CLEAR_CACHE => {
            let cache = engine.ocr_cache.lock().ok().and_then(|cache| cache.clone());
            let (files, bytes) = match cache {
                Some(cache) => tokio::task::spawn_blocking(move || cache.clear())
                    .await
                    .unwrap_or_else(|error| Err(std::io::Error::other(error)))
                    .map_err(|error| {
                        ErrorCode::WriteFailed.error_with(format!("识别缓存清不掉：{error}"))
                    })?,
                None => (0, 0),
            };
            let result = messages::OcrClearCacheResult { files, bytes };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::SESSION_HELLO => {
            let p: HelloParams = decode(params)?;
            if !p.cache_dir.is_empty() {
                let cache = OcrCache::new(Path::new(&p.cache_dir).join("ocr-cache"));
                if let Ok(mut slot) = engine.ocr_cache.lock() {
                    *slot = Some(cache.clone());
                }
                // 启动时清理一次：90 天没用过的、超出上限的
                tokio::task::spawn_blocking(move || {
                    let _ = cache.trim(
                        crate::ocr_cache::LIMIT,
                        crate::ocr_cache::MAX_AGE,
                        std::time::SystemTime::now(),
                    );
                });
            }
            let mut result = hello_result(engine);
            if p.protocol != PROTOCOL_VERSION {
                // 协议不一致时也返回引擎的版本，主进程据此提示"安装文件不完整"。
                result.capabilities.clear();
            }
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::SESSION_CONFIGURE => {
            let p: messages::ConfigureParams = decode(params)?;
            if p.history_limit.is_some_and(|n| !(1..=1000).contains(&n)) {
                return Err(ErrorCode::InvalidArgument.error_with("historyLimit 要在 1–1000 之间"));
            }
            if p.recovery_interval_sec
                .is_some_and(|s| !(10..=86_400).contains(&s))
            {
                return Err(
                    ErrorCode::InvalidArgument.error_with("recoveryIntervalSec 要在 10–86400 之间")
                );
            }
            // 测试用环境变量 MAGPDF_RECOVERY_INTERVAL_MS 改过间隔时以它为准（见 snapshot_config）
            let interval = p
                .recovery_interval_sec
                .filter(|_| std::env::var_os("MAGPDF_RECOVERY_INTERVAL_MS").is_none())
                .map(|s| Duration::from_secs(u64::from(s)));
            engine
                .engine
                .configure(p.history_limit.map(|n| n as usize), interval)
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &true)))
        }
        method::SESSION_PING => {
            let p: PingParams = decode(params)?;
            Ok(Some(frame::response_ok(id, &p)))
        }
        method::SESSION_SHUTDOWN => {
            engine.shutdown.store(true, Ordering::SeqCst);
            Ok(Some(frame::response_ok(id, &true)))
        }
        method::DOC_OPEN => {
            let p: DocOpenParams = decode(params)?;
            let draft = p.draft.unwrap_or(false);
            let info = engine
                .engine
                .open(p.path, p.password, p.snapshot.clone(), draft)
                .await
                .map_err(map_engine_error)?;
            if let Ok(mut paths) = engine.doc_paths.lock() {
                paths.insert(info.doc_id, info.path.clone());
            }
            if let Ok(mut recovery) = engine.recovery.lock() {
                recovery.upsert(DocRecovery {
                    path: info.path.clone(),
                    page_id: 0,
                    scale: 1.0,
                    origin_x: 0,
                    origin_y: 0,
                    // 从上次留下的自动备份打开的：这次的备份写出来之前，再崩溃也还能从它恢复
                    snapshot: p.snapshot,
                    draft,
                });
                let _ = recovery.save();
            }
            Ok(Some(frame::response_ok(id, &info)))
        }
        method::DOC_CREATE_BLANK => {
            let p: messages::DocCreateBlankParams = decode(params)?;
            engine
                .engine
                .create_blank(p.path, p.width, p.height, p.pages)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &())))
        }
        method::TEMPLATE_BUILTINS => {
            let templates = engine
                .engine
                .builtin_templates()
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &templates)))
        }
        method::DOC_CREATE_BUILTIN => {
            let p: messages::DocCreateBuiltinParams = decode(params)?;
            engine
                .engine
                .create_builtin(p.path, p.id)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &())))
        }
        method::TEMPLATE_INSPECT => {
            let p: messages::TemplateInspectParams = decode(params)?;
            let preview = engine
                .engine
                .inspect_template(p)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &preview)))
        }
        method::OVERLAY_BASE_PAGE => {
            let p: messages::OverlayBasePageParams = decode(params)?;
            let page = engine
                .engine
                .overlay_base_page(p.path, p.page, p.max_side)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &page)))
        }
        method::DOC_CREATE_OVERLAY => {
            let p: messages::DocCreateOverlayParams = decode(params)?;
            let cut = BaseCut {
                page: p.cut.page as usize,
                crop: p.cut.crop,
                scale: p.cut.scale,
            };
            engine
                .engine
                .create_overlay(p.path, p.source, cut)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &())))
        }
        method::DOC_EXPORT_TEMPLATE => {
            let p: messages::DocExportTemplateParams = decode(params)?;
            let preview = engine
                .engine
                .export_template(p.doc_id, p.path)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &preview)))
        }
        method::DOC_CLOSE => {
            let p: DocCloseParams = decode(params)?;
            if !engine.engine.close_doc(p.doc_id).await {
                return Err(
                    ErrorCode::InvalidArgument.error_with(format!("文档 {} 不存在", p.doc_id))
                );
            }
            let path = engine
                .doc_paths
                .lock()
                .ok()
                .and_then(|mut paths| paths.remove(&p.doc_id));
            // 同一个文件可能打开了两次；还有别的 docId 指着它时，恢复文件里的记录要留着。
            let still_open = path.as_ref().is_some_and(|path| {
                engine
                    .doc_paths
                    .lock()
                    .is_ok_and(|paths| paths.values().any(|other| other == path))
            });
            if let Some(path) = path
                && !still_open
            {
                drop_snapshot(engine, &path);
                if let Ok(mut recovery) = engine.recovery.lock() {
                    recovery.remove(&path);
                    let _ = recovery.save();
                }
            }
            Ok(Some(frame::response_ok(id, &())))
        }
        method::DOC_UNLOCK => {
            // 解不开参数时只说不合法：serde 的说法里可能带着传进来的值
            let p: messages::DocUnlockParams = decode(params)
                .map_err(|_| ErrorCode::InvalidArgument.error_with("doc.unlock 的参数不合法"))?;
            let info = engine
                .engine
                .unlock(p.doc_id, p.owner_password)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &info)))
        }
        method::DOC_SAVE => {
            let p: DocSaveParams = decode(params)?;
            let saved = engine
                .engine
                .save(p.doc_id, p.path, p.mode)
                .await
                .map_err(map_engine_error)?;
            let mode = if saved.appended.is_some() {
                SaveMode::Incremental
            } else {
                SaveMode::Full
            };
            if saved.path != saved.previous_path {
                let keep_old = engine.doc_paths.lock().is_ok_and(|mut paths| {
                    paths.insert(p.doc_id, saved.path.clone());
                    paths.values().any(|other| *other == saved.previous_path)
                });
                if let Ok(mut recovery) = engine.recovery.lock() {
                    recovery.rename(&saved.previous_path, &saved.path, keep_old);
                    let _ = recovery.save();
                }
            }
            // 存好了：没保存的修改的自动备份作废
            drop_snapshot(engine, &saved.path);
            engine.event_to(
                out,
                messages::event::DOC_SAVED,
                &DocSaved {
                    doc_id: p.doc_id,
                    path: saved.path.clone(),
                    title: saved.title.clone(),
                    mode,
                    version: wire_version(saved.version),
                },
            );
            let result = DocSaveResult {
                path: saved.path,
                title: saved.title,
                bytes: saved.bytes,
                dropped: u32::try_from(saved.dropped).unwrap_or(u32::MAX),
                mode,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::DOC_SNAPSHOT => {
            let p: DocSnapshotParams = decode(params)?;
            let (version, shapes) = engine
                .engine
                .snapshot(p.doc_id, p.page_ids)
                .await
                .map_err(map_engine_error)?;
            let pages = shapes.iter().map(wire_page).collect();
            let snapshot = DocSnapshot {
                version: wire_version(version),
                pages,
            };
            Ok(Some(frame::response_ok(id, &snapshot)))
        }
        method::OBJ_LIST => {
            let p: ObjListParams = decode(params)?;
            let objects = engine
                .engine
                .objects(p.doc_id, p.page_id)
                .await
                .map_err(map_engine_error)?;
            let limit = p.limit.unwrap_or(OBJ_LIST_MAX).min(OBJ_LIST_MAX) as usize;
            let page: Vec<messages::ObjectSummary> = objects
                .iter()
                .skip(p.offset as usize)
                .take(limit)
                .map(wire_object)
                .collect();
            Ok(Some(frame::response_ok(id, &page)))
        }
        method::OBJ_HIT_TEST => {
            let p: ObjHitTestParams = decode(params)?;
            let mode = match p.mode {
                messages::HitMode::Top => HitMode::Top,
                messages::HitMode::All => HitMode::All,
            };
            let hits = engine
                .engine
                .hit_test(p.doc_id, p.page_id, (p.point[0], p.point[1]), mode)
                .await
                .map_err(map_engine_error)?;
            let hits: Vec<messages::ObjectSummary> = hits.iter().map(wire_object).collect();
            Ok(Some(frame::response_ok(id, &hits)))
        }
        method::OBJ_GET => {
            let p: ObjGetParams = decode(params)?;
            let mut details = Vec::with_capacity(p.ids.len());
            for object in p.ids {
                if p.detail == ObjDetailKind::Style {
                    let style = engine
                        .engine
                        .style(p.doc_id, ObjectId(object))
                        .await
                        .map_err(map_engine_error)?;
                    details.push(ObjDetail {
                        id: object,
                        text: None,
                        style: Some(StyleDetail {
                            fill: style.fill.map(wire_color),
                            stroke: style.stroke.map(wire_color),
                            line_width: style.line_width,
                            dash: style.dash,
                            opacity: style.opacity,
                            blend_mode: style.blend_mode,
                        }),
                    });
                    continue;
                }
                let text = match engine.engine.text_info(p.doc_id, ObjectId(object)).await {
                    Ok(text) => Some(TextDetail {
                        content: text.text,
                        font: text.font,
                        size: text.size,
                        editable: text.blocked.is_none(),
                        reason: text.blocked,
                    }),
                    Err(EngineError::Edit(EditError::NotText(_))) => None,
                    // 读不出字（比如字形没有 Unicode）：仍然是文字对象，只是不能改
                    Err(EngineError::Edit(EditError::Text(reason))) => Some(TextDetail {
                        content: String::new(),
                        font: String::new(),
                        size: 0.0,
                        editable: false,
                        reason: Some(reason),
                    }),
                    Err(e) => return Err(map_engine_error(e)),
                };
                details.push(ObjDetail {
                    id: object,
                    text,
                    style: None,
                });
            }
            Ok(Some(frame::response_ok(id, &details)))
        }
        method::TEXT_LINE => {
            let p: messages::TextLineParams = decode(params)?;
            let line = engine
                .engine
                .text_line(p.doc_id, ObjectId(p.id))
                .await
                .map_err(map_engine_error)?;
            let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
            let result = messages::TextLineResult {
                ids: line.ids.iter().map(|id| id.0).collect(),
                text: line.text,
                bounds: line.bounds.map(|b| [b.left, b.bottom, b.right, b.top]),
                segments: line
                    .segments
                    .into_iter()
                    .map(|segment| messages::TextLineSegment {
                        id: segment.id.0,
                        start: count(segment.start),
                        end: count(segment.end),
                        font: segment.font,
                    })
                    .collect(),
                blocked: line.blocked,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::TEXT_CHECK_TEXT => {
            let p: messages::TextCheckTextParams = decode(params)?;
            let scope = text_scope(p.scope);
            let check = engine
                .engine
                .check_text(p.doc_id, ObjectId(p.id), p.text, scope)
                .await
                .map_err(map_engine_error)?;
            let result = messages::TextCheckTextResult {
                substituted: (!check.substituted.is_empty())
                    .then(|| check.substituted.iter().collect()),
                substitute_font: check.substitute_font,
                // 和改字被拒绝时给的说法一样
                blocked: check
                    .blocked
                    .map(|error| map_engine_error(EngineError::Edit(error)).message),
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_SET_TEXT => {
            let p: EditSetTextParams = decode(params)?;
            let scope = text_scope(p.scope);
            let (change, outcome) = engine
                .engine
                .set_text(
                    p.doc_id,
                    u64::from(p.base_version),
                    ObjectId(p.id),
                    p.text,
                    scope,
                )
                .await
                .map_err(map_engine_error)?;
            announce_change(engine, p.doc_id, &change, out);
            let result = EditSetTextResult {
                version: wire_version(change.version),
                tier: outcome.tier,
                font_replaced: outcome.font_replaced,
                font: outcome.font,
                ids: outcome.ids.iter().map(|id| id.0).collect(),
                substituted: (!outcome.substituted.is_empty())
                    .then(|| outcome.substituted.iter().collect()),
                substitute_font: outcome.substitute_font,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_SET_TEXT_FONT => {
            let p: messages::EditSetTextFontParams = decode(params)?;
            let font = p.font.map(|choice| magpdf_engine::edit::FontRequest {
                family: choice.family,
                bold: choice.bold,
                italic: choice.italic,
            });
            let (change, outcome) = engine
                .engine
                .set_text_font(
                    p.doc_id,
                    u64::from(p.base_version),
                    ObjectId(p.id),
                    font,
                    p.size,
                )
                .await
                .map_err(map_engine_error)?;
            announce_change(engine, p.doc_id, &change, out);
            let result = messages::EditSetTextFontResult {
                version: wire_version(change.version),
                font: outcome.font,
                size: outcome.size,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::FONT_SYSTEM => {
            // 第一次要扫描字体目录：既不占 PDFium 线程，也不让本连接排在后面的请求等着，所以放到阻塞线程里做，
            // 做完经 out 送回应答（同 OCR）。之后的调用直接读已经扫好的列表。
            let out = out.clone();
            tokio::spawn(async move {
                let response = match tokio::task::spawn_blocking(system_fonts).await {
                    Ok(result) => frame::response_ok(id, &result),
                    Err(_) => frame::response_err(
                        id,
                        ErrorCode::Internal.error_with("系统字体列表读不出来"),
                    ),
                };
                let _ = out.send(Outgoing::Response(response));
            });
            Ok(None)
        }
        method::FONT_DOCUMENT => {
            let p: messages::FontDocumentParams = decode(params)?;
            // 参数先查：空的、太多、有重复的都不用去问 PDFium 线程
            if p.page_ids.is_empty() || p.page_ids.len() > messages::FONT_DOCUMENT_MAX_PAGES {
                return Err(ErrorCode::InvalidArgument.error_with(format!(
                    "pageIds 要有 1 到 {} 个页",
                    messages::FONT_DOCUMENT_MAX_PAGES
                )));
            }
            let mut seen = std::collections::HashSet::new();
            if !p.page_ids.iter().all(|page_id| seen.insert(*page_id)) {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 里有重复的页"));
            }
            // 缓存里没有的页要等 PDFium 线程空闲时才查，第一次还要扫描系统字体目录：另起一个任务等，
            // 请求接着往下处理，不挡后面的渲染（同 ocr.pageKinds、font.system）。
            let engine = engine.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let response = match document_fonts(&engine, p).await {
                    Ok(result) => frame::response_ok(id, &result),
                    Err(error) => frame::response_err(id, error),
                };
                let _ = out.send(Outgoing::Response(response));
            });
            Ok(None)
        }
        method::EDIT_TRANSFORM => {
            let p: EditTransformParams = decode(params)?;
            let [a, b, c, d, e, f] = p.matrix;
            let op = EditOp::Transform {
                ids: object_ids(&p.ids),
                matrix: Matrix { a, b, c, d, e, f },
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_TRANSFORM_EACH => {
            let p: EditTransformEachParams = decode(params)?;
            let items = p
                .items
                .iter()
                .map(|item| {
                    let [a, b, c, d, e, f] = item.matrix;
                    (object_ids(&item.ids), Matrix { a, b, c, d, e, f })
                })
                .collect();
            let op = EditOp::TransformEach {
                items,
                label: p.label.unwrap_or_default(),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_SET_STYLE => {
            let p: EditSetStyleParams = decode(params)?;
            let (doc_id, base_version) = (p.doc_id, p.base_version);
            let op = style_op(p)?;
            apply_edit(engine, id, doc_id, Some(base_version), op, out).await
        }
        method::COLOR_DOCUMENT => {
            let p: ColorDocumentParams = decode(params)?;
            // 一页页问 PDFium 线程，页与页之间别的任务插得进来；另起一个任务等，不挡后面的请求
            let engine = engine.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let response = match pages_colors(&engine, p).await {
                    Ok(result) => frame::response_ok(id, &result),
                    Err(error) => frame::response_err(id, error),
                };
                let _ = out.send(Outgoing::Response(response));
            });
            Ok(None)
        }
        method::COLOR_OBJECTS => {
            let p: ColorObjectsParams = decode(params)?;
            let colors = engine
                .engine
                .object_colors(p.doc_id, object_ids(&p.ids))
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &colors)))
        }
        method::COLOR_PICK => {
            let p: ColorPickParams = decode(params)?;
            let picked = engine
                .engine
                .pick_color(
                    p.doc_id,
                    p.page_id,
                    (p.point[0], p.point[1]),
                    p.scale,
                    object_ids(&p.hidden),
                )
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &picked)))
        }
        method::COLOR_SHOW => {
            let p: ColorShowParams = decode(params)?;
            let rgb = engine
                .engine
                .show_color(p.doc_id, p.color)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &ColorShown { rgb })))
        }
        method::EDIT_INSERT_SHAPE => {
            let p: EditInsertShapeParams = decode(params)?;
            let spec = ShapeSpec {
                kind: p.shape,
                from: (p.from[0], p.from[1]),
                to: (p.to[0], p.to[1]),
                radius: p.radius.unwrap_or(0.0),
                fill: p.style.fill.map(paint).transpose()?,
                stroke: p.style.stroke.map(paint).transpose()?,
                line_width: p.style.line_width,
                dash: p.style.dash,
                opacity: p.style.opacity,
            };
            let op = EditOp::InsertShape {
                page_id: p.page_id,
                spec,
            };
            let change = run_edit(engine, p.doc_id, Some(p.base_version), op, out).await?;
            place_response(id, &change)
        }
        method::EDIT_DELETE => {
            let p: EditDeleteParams = decode(params)?;
            let op = EditOp::Delete {
                ids: object_ids(&p.ids),
                with_seam_group: p.with_seam_group.unwrap_or(false),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::OBJ_IMAGE_CROP => {
            let p: messages::ObjImageCropParams = decode(params)?;
            let view = engine
                .engine
                .image_crop(p.doc_id, ObjectId(p.id))
                .await
                .map_err(map_engine_error)?;
            // 编 PNG 不占 PDFium 线程
            let result = tokio::task::spawn_blocking(move || wire_image_crop(&view))
                .await
                .map_err(|_| ErrorCode::Internal.error_with("预览图编码失败"))??;
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::OBJ_IMAGE_SOURCE => {
            let p: messages::ObjImageSourceParams = decode(params)?;
            let source = engine
                .engine
                .image_source(p.doc_id, ObjectId(p.id))
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &source)))
        }
        method::OBJ_EXPORT_IMAGE => {
            let p: messages::ObjExportImageParams = decode(params)?;
            let target = PathBuf::from(&p.path);
            let (source, data) = engine
                .engine
                .original_image(p.doc_id, ObjectId(p.id), p.format, p.path)
                .await
                .map_err(map_engine_error)?;
            // 图在 PDFium 线程上画好了；编码、写盘另起任务做，大图不挡后面的请求
            respond_later(out, async move {
                let written =
                    tokio::task::spawn_blocking(move || picture_out::write_original(&target, data))
                        .await;
                match written {
                    Ok(Ok(())) => frame::response_ok(id, &source),
                    Ok(Err(error)) => {
                        let error = EngineError::Save(SaveError::Io(error));
                        frame::response_err(id, map_engine_error(error))
                    }
                    Err(_) => {
                        frame::response_err(id, ErrorCode::Internal.error_with("导出原图失败"))
                    }
                }
            });
            Ok(None)
        }
        method::EDIT_CROP_IMAGE => {
            let p: messages::EditCropImageParams = decode(params)?;
            let op = EditOp::CropImage {
                id: ObjectId(p.id),
                rect: p.rect,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_SET_CLIP => {
            let p: messages::EditSetClipParams = decode(params)?;
            let op = EditOp::SetClip {
                ids: object_ids(&p.ids),
                shape: p.shape.map(ObjectId),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_REPLACE_IMAGE => {
            let p: messages::EditReplaceImageParams = decode(params)?;
            // 名字、数据的规则和上限同 comp.placeImage
            let image = tokio::task::spawn_blocking(move || decode_image(&p.name, &p.data))
                .await
                .map_err(|_| ErrorCode::Internal.error_with("图片读取失败"))?
                .map_err(|problem| comp_invalid(&problem))?;
            let op = EditOp::ReplaceImage {
                id: ObjectId(p.id),
                image,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::CLIPBOARD_COPY => {
            let p: messages::ClipboardCopyParams = decode(params)?;
            let copied = engine
                .engine
                .copy(p.doc_id, object_ids(&p.ids))
                .await
                .map_err(map_engine_error)?;
            let bounds = copied.bounds;
            let result = messages::ClipboardInfo {
                token: copied.token,
                count: u32::try_from(copied.count).unwrap_or(u32::MAX),
                bounds: [bounds.left, bounds.bottom, bounds.right, bounds.top],
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_PASTE => {
            let p: messages::EditPasteParams = decode(params)?;
            let op = EditOp::Paste {
                page_id: p.page_id,
                token: p.token,
                at: p.at.map(|[x, y]| (x, y)),
            };
            paste_edit(engine, id, p.doc_id, p.base_version, op, out).await
        }
        method::EDIT_DUPLICATE => {
            let p: messages::EditDuplicateParams = decode(params)?;
            let [dx, dy] = p.offset;
            let op = EditOp::Duplicate {
                ids: object_ids(&p.ids),
                offset: (dx, dy),
            };
            paste_edit(engine, id, p.doc_id, p.base_version, op, out).await
        }
        method::COMP_DISSOLVE => {
            let p: messages::CompDissolveParams = decode(params)?;
            let op = EditOp::Dissolve {
                ids: object_ids(&p.ids),
            };
            let edited = run_edit_full(engine, p.doc_id, Some(p.base_version), op, out).await?;
            let done = edited
                .dissolved
                .ok_or_else(|| ErrorCode::Internal.error_with("解散之后找不到结果"))?;
            let result = messages::CompDissolveResult {
                version: wire_version(edited.change.version),
                dissolved: done.dissolved,
                kept_whole: done.kept_whole,
                ids: done.ids.iter().map(|id| id.0).collect(),
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_EXPLODE_FORM => {
            let p: EditExplodeFormParams = decode(params)?;
            let op = EditOp::ExplodeForm { id: ObjectId(p.id) };
            let edited = run_edit_full(engine, p.doc_id, Some(p.base_version), op, out).await?;
            let ids = edited
                .exploded
                .ok_or_else(|| ErrorCode::Internal.error_with("拆开之后找不到拆出来的对象"))?;
            let result = EditExplodeFormResult {
                version: wire_version(edited.change.version),
                ids: ids.iter().map(|id| id.0).collect(),
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_GROUP => {
            let p: messages::EditGroupParams = decode(params)?;
            let op = EditOp::Group {
                ids: object_ids(&p.ids),
            };
            let edited = run_edit_full(engine, p.doc_id, Some(p.base_version), op, out).await?;
            let group = edited
                .group
                .ok_or_else(|| ErrorCode::Internal.error_with("编组之后找不到新的组"))?;
            let result = messages::EditGroupResult {
                version: wire_version(edited.change.version),
                group,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::EDIT_UNGROUP => {
            let p: messages::EditUngroupParams = decode(params)?;
            let op = EditOp::Ungroup {
                ids: object_ids(&p.ids),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_REGROUP => {
            let p: messages::EditRegroupParams = decode(params)?;
            let op = EditOp::Regroup {
                ids: object_ids(&p.ids),
                from: p.from,
                into: p.into,
                index: p.index as usize,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_SET_META => {
            let p: messages::EditSetMetaParams = decode(params)?;
            let (name, locked) = (p.name, p.locked);
            if p.group.is_some() && p.no_print.is_some() {
                return Err(ErrorCode::InvalidArgument.error_with("noPrint 只能和 ids 一起给"));
            }
            let op = match (p.ids, p.group) {
                (Some(ids), None) => EditOp::SetMeta {
                    ids: object_ids(&ids),
                    name,
                    locked,
                    no_print: p.no_print,
                },
                (None, Some(group)) => EditOp::SetGroupMeta {
                    page_id: group.page_id,
                    group: group.id,
                    name,
                    locked,
                },
                _ => {
                    return Err(ErrorCode::InvalidArgument.error_with("ids 和 group 要正好给一个"));
                }
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::PAGE_DELETE => {
            let p: messages::PageDeleteParams = decode(params)?;
            if p.page_ids.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 不能是空的"));
            }
            let op = EditOp::DeletePages {
                page_ids: p.page_ids,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::PAGE_INSERT => {
            let p: messages::PageInsertParams = decode(params)?;
            let at = p.at as usize;
            let op = match p.source {
                messages::PageSource::Blank { width, height } => {
                    EditOp::InsertBlankPage { at, width, height }
                }
                messages::PageSource::File { path, pages } => EditOp::InsertFilePages {
                    at,
                    path: PathBuf::from(path),
                    pages: pages.map(|pages| pages.into_iter().map(|p| p as usize).collect()),
                },
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::DOC_WRITE_COPY => {
            let p: messages::DocWriteCopyParams = decode(params)?;
            let bytes = engine
                .engine
                .write_copy(p.doc_id, p.path)
                .await
                .map_err(map_engine_error)?;
            let result = messages::DocWriteCopyResult { bytes };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::PAGE_EXTRACT => {
            let p: messages::PageExtractParams = decode(params)?;
            if p.page_ids.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 不能是空的"));
            }
            let extracted = engine
                .engine
                .extract_pages(p.doc_id, p.page_ids, p.path.clone(), object_ids(&p.hidden))
                .await
                .map_err(map_engine_error)?;
            let title = Path::new(&p.path)
                .file_name()
                .map_or_else(|| p.path.clone(), |n| n.to_string_lossy().into_owned());
            let result = messages::PageExtractResult {
                path: p.path,
                title,
                bytes: extracted.bytes,
                hidden: extracted.hidden,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::BATCH_CHECK => {
            let p: messages::BatchCheckParams = decode(params)?;
            let batch =
                (p.total.is_some() || p.start.is_some() || p.step.is_some()).then(|| SerialBatch {
                    total: p.total.unwrap_or(1),
                    start: p.start.unwrap_or(1),
                    step: p.step.unwrap_or(1),
                });
            let report = engine
                .engine
                .batch_check(p.doc_id, batch)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &batch_result(report))))
        }
        method::BATCH_PREPARE => {
            let p: messages::BatchPrepareParams = decode(params)?;
            let batch = SerialBatch {
                total: p.total,
                start: p.start,
                step: p.step,
            };
            let pages = engine
                .engine
                .batch_prepare(p.doc_id, p.path, batch)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(
                id,
                &serde_json::json!({ "pages": pages }),
            )))
        }
        method::SPLIT_DETECT => {
            let p: messages::SplitDetectParams = decode(params)?;
            let found = engine
                .engine
                .split_detect(p.doc_id, p.page_id)
                .await
                .map_err(map_engine_error)?;
            let result = messages::SplitDetectResult {
                grid: found.map(|grid| messages::SplitGuess {
                    cols: grid.cols,
                    rows: grid.rows,
                    margins: messages::SplitMargins {
                        top: grid.margins.top,
                        right: grid.margins.right,
                        bottom: grid.margins.bottom,
                        left: grid.margins.left,
                    },
                }),
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::PRINT_PREVIEW => {
            // 纸张和可打印区域是主进程向打印机问好的（界面不能直接调）；页不存在、尺寸不合法报 3005
            let p: messages::PrintLayoutPreviewParams = decode(params)?;
            let result = engine
                .engine
                .print_preview(p)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::BARCODE_READ => {
            // 整页大小的图读码要几百毫秒：另起任务等，不挡后面的请求
            let p: messages::BarcodeReadParams = decode(params)?;
            let engine = engine.clone();
            respond_later(out, async move {
                match engine.engine.barcode_read(p).await {
                    Ok((version, inspection)) => frame::response_ok(
                        id,
                        &messages::BarcodeRead {
                            version: wire_version(version),
                            barcodes: inspection.barcodes,
                            checks: inspection.checks,
                        },
                    ),
                    Err(error) => frame::response_err(id, map_engine_error(error)),
                }
            });
            Ok(None)
        }
        method::TEXT_CHECK_NUMBERS => {
            // 和缩略图一样：PDFium 线程空闲时才查，另起任务等，不挡后面的请求
            let p: messages::TextCheckNumbersParams = decode(params)?;
            let engine = engine.clone();
            respond_later(out, async move {
                match engine.engine.check_numbers(p).await {
                    Ok((version, numbers)) => frame::response_ok(
                        id,
                        &messages::WrongNumbers {
                            version: wire_version(version),
                            numbers,
                        },
                    ),
                    Err(error) => frame::response_err(id, map_engine_error(error)),
                }
            });
            Ok(None)
        }
        method::PRINT_CHECK => {
            // 和 print.preview 一样：有打印设置时纸张和可打印区域是主进程向打印机问好的，界面不能直接调；
            // 页不存在、尺寸或分辨率不合法报 3005
            let p: messages::PrintLayoutCheckParams = decode(params)?;
            let result = engine
                .engine
                .print_check(p)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::PRINT_CALIBRATION => {
            // 纸张是主进程向打印机问好的，界面不能直接调；纸张太小、偏移不合法报 3005
            let p: messages::PrintLayoutCalibrationParams = decode(params)?;
            engine
                .engine
                .print_calibration(p)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &())))
        }
        method::PAGE_MOVE => {
            let p: messages::PageMoveParams = decode(params)?;
            if p.page_ids.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 不能是空的"));
            }
            let op = EditOp::MovePages {
                page_ids: p.page_ids,
                to: p.to as usize,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::PAGE_ROTATE => {
            let p: messages::PageRotateParams = decode(params)?;
            if p.angle % 90 != 0 {
                return Err(ErrorCode::InvalidArgument.error_with("angle 要是 90 的倍数"));
            }
            if p.page_ids.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 不能是空的"));
            }
            let op = EditOp::RotatePages {
                page_ids: p.page_ids,
                quarter_turns: p.angle / 90,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::PAGE_DESKEW => {
            let p: messages::PageDeskewParams = decode(params)?;
            let op = EditOp::Deskew {
                pages: p.pages.iter().map(|p| (p.page_id, p.angle)).collect(),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::PAGE_SET_CROP_BOX => {
            let p: messages::PageSetCropBoxParams = decode(params)?;
            if p.page_ids.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pageIds 不能是空的"));
            }
            if p.rect.is_some_and(|r| r.iter().any(|v| !v.is_finite())) {
                return Err(ErrorCode::InvalidArgument.error_with("rect 要是有限的数"));
            }
            let op = EditOp::CropPages {
                page_ids: p.page_ids,
                rect: p.rect.map(|[left, bottom, right, top]| pdfium_sys::Rect {
                    left,
                    bottom,
                    right,
                    top,
                }),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::EDIT_Z_ORDER => {
            let p: EditZOrderParams = decode(params)?;
            let op = match (p.op, p.index) {
                (ZOrderOp::Forward, _) => ZOrder::Forward,
                (ZOrderOp::Backward, _) => ZOrder::Backward,
                (ZOrderOp::Front, _) => ZOrder::Front,
                (ZOrderOp::Back, _) => ZOrder::Back,
                (ZOrderOp::Index, Some(index)) => ZOrder::Index(index as usize),
                (ZOrderOp::Index, None) => {
                    return Err(ErrorCode::InvalidArgument.error_with("op 为 index 时要给 index"));
                }
            };
            let op = EditOp::Reorder {
                ids: object_ids(&p.ids),
                op,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::COMP_PLACE => {
            let p: CompPlaceParams = decode(params)?;
            let Some(kind) = ComponentKind::parse(&p.kind) else {
                return Err(
                    ErrorCode::InvalidArgument.error_with(format!("不认识组件类型 {}", p.kind))
                );
            };
            let op = EditOp::PlaceComponent {
                page_id: p.page_id,
                kind,
                params: p.params,
                at: (p.at[0], p.at[1]),
            };
            let change = run_edit(engine, p.doc_id, Some(p.base_version), op, out).await?;
            place_response(id, &change)
        }
        method::COMP_PLACE_IMAGE => {
            let p: messages::CompPlaceImageParams = decode(params)?;
            let kind = ImageKind::parse(p.kind.as_deref().unwrap_or("image"))
                .ok_or_else(|| ErrorCode::InvalidArgument.error_with("不认识的图片类型"))?;
            let image = tokio::task::spawn_blocking(move || decode_image(&p.name, &p.data))
                .await
                .map_err(|_| ErrorCode::Internal.error_with("图片读取失败"))?
                .map_err(|problem| comp_invalid(&problem))?;
            let op = EditOp::PlaceImage {
                page_id: p.page_id,
                kind,
                image,
                at: (p.at[0], p.at[1]),
            };
            let change = run_edit(engine, p.doc_id, Some(p.base_version), op, out).await?;
            place_response(id, &change)
        }
        method::COMP_PLACE_SEAM_SEAL => {
            let p: messages::CompPlaceSeamSealParams = decode(params)?;
            // 不用文档、不用图片就能查的先查：页数不对是参数不合法，宽和位置不对是组件参数不合法
            check_seam_pages(&p.page_ids)?;
            check_seam_numbers(p.width, p.top).map_err(|problem| comp_invalid(&problem))?;
            let (name, data) = (p.name, p.data);
            let picture = tokio::task::spawn_blocking(move || decode_seam_picture(&name, &data))
                .await
                .map_err(|_| ErrorCode::Internal.error_with("图片读取失败"))?
                .map_err(|problem| comp_invalid(&problem))?;
            let op = EditOp::PlaceSeamSeal {
                page_ids: p.page_ids,
                picture,
                edge: match p.edge {
                    messages::SeamEdge::Right => SeamEdge::Right,
                    messages::SeamEdge::Left => SeamEdge::Left,
                },
                width: p.width,
                top: p.top,
            };
            let edited = run_edit_full(engine, p.doc_id, Some(p.base_version), op, out).await?;
            let seam = edited
                .seam
                .ok_or_else(|| ErrorCode::Internal.error_with("盖章之后找不到新的分片"))?;
            let result = messages::CompPlaceSeamSealResult {
                version: wire_version(edited.change.version),
                comp_ids: seam.ids.iter().map(|id| id.0).collect(),
                group: seam.group,
            };
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::OCR_PAGE_KINDS => {
            // PDFium 线程空闲时才判断（见 `PdfiumEngine::page_kinds`）：在这里等的话，后面的请求（渲染瓦片）
            // 也发不到 PDFium 线程，就成了先判断完再渲染。所以另起一个任务等结果，请求接着往下处理。
            let p: messages::OcrPageKindsParams = decode(params)?;
            let engine = engine.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let response = match engine.engine.page_kinds(p.doc_id, p.page_ids.clone()).await {
                    Ok(kinds) => {
                        let pages = p
                            .page_ids
                            .into_iter()
                            .zip(kinds)
                            .map(|(page_id, kind)| messages::OcrPageKindEntry {
                                page_id,
                                kind: match kind {
                                    PageKind::Regular => messages::OcrPageKind::Regular,
                                    PageKind::Scan => messages::OcrPageKind::Scan,
                                    PageKind::ScanWithText => messages::OcrPageKind::ScanWithText,
                                },
                            })
                            .collect();
                        frame::response_ok(id, &messages::OcrPageKindsResult { pages })
                    }
                    Err(error) => frame::response_err(id, map_engine_error(error)),
                };
                let _ = out.send(Outgoing::Response(response));
            });
            Ok(None)
        }
        method::RENDER_THUMBNAIL => {
            // 和 ocr.pageKinds 一样：PDFium 线程空闲时才画，另起任务等，不挡后面的请求
            let p: messages::RenderThumbnailParams = decode(params)?;
            let engine = engine.clone();
            respond_later(out, async move {
                match engine
                    .engine
                    .thumbnail(p.doc_id, p.page_id, p.width, p.height)
                    .await
                {
                    Ok(thumbnail) => frame::response_ok(
                        id,
                        &messages::RenderThumbnailResult {
                            page_id: p.page_id,
                            width: thumbnail.width,
                            height: thumbnail.height,
                            png: thumbnail.png,
                        },
                    ),
                    Err(error) => frame::response_err(id, map_engine_error(error)),
                }
            });
            Ok(None)
        }
        method::RENDER_REGION => {
            // 和缩略图一样：PDFium 线程空闲时才画，另起任务等，不挡后面的请求（瓦片请求不在这里排队，
            // 在读循环里就处理了）。参数和页的检查在引擎里做，不合法的马上回 3005。
            let p: messages::RenderRegionParams = decode(params)?;
            let engine = engine.clone();
            respond_later(out, async move {
                match engine
                    .engine
                    .region(p.doc_id, p.page_id, p.rect, p.dpi)
                    .await
                {
                    Ok(image) => frame::response_ok(
                        id,
                        &messages::RenderRegionResult {
                            page_id: p.page_id,
                            rect: image.rect,
                            width: image.width,
                            height: image.height,
                            png: image.png,
                        },
                    ),
                    Err(error) => frame::response_err(id, map_engine_error(error)),
                }
            });
            Ok(None)
        }
        method::OCR_APPLY_LAYER => {
            let p: messages::OcrApplyLayerParams = decode(params)?;
            let op = EditOp::OcrLayer {
                page_id: p.page_id,
                layer: ocr_layer(p.language, p.lines),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::OCR_APPLY_LAYERS => {
            let p: messages::OcrApplyLayersParams = decode(params)?;
            if p.pages.is_empty() {
                return Err(ErrorCode::InvalidArgument.error_with("pages 不能是空的"));
            }
            let op = EditOp::OcrLayers {
                layers: p
                    .pages
                    .into_iter()
                    .map(|page| (page.page_id, ocr_layer(page.language, page.lines)))
                    .collect(),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::COMP_UPDATE => {
            let p: CompUpdateParams = decode(params)?;
            let op = EditOp::UpdateComponent {
                id: ObjectId(p.comp_id),
                params: p.params,
                at: p.at.map(|[x, y]| (x, y)),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::COMP_SET_FIELD => {
            let p: CompSetFieldParams = decode(params)?;
            let op = EditOp::SetField {
                id: ObjectId(p.comp_id),
                name: p.name,
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::COMP_SET_TAB_ORDER => {
            let p: CompSetTabOrderParams = decode(params)?;
            let op = EditOp::SetTabOrder {
                page_id: p.page_id,
                ids: p.comp_ids.into_iter().map(ObjectId).collect(),
            };
            apply_edit(engine, id, p.doc_id, Some(p.base_version), op, out).await
        }
        method::HISTORY_UNDO => {
            let p: HistoryParams = decode(params)?;
            apply_edit(engine, id, p.doc_id, None, EditOp::Undo, out).await
        }
        method::HISTORY_REDO => {
            let p: HistoryParams = decode(params)?;
            apply_edit(engine, id, p.doc_id, None, EditOp::Redo, out).await
        }
        method::HISTORY_LIST => {
            let p: HistoryParams = decode(params)?;
            let history = engine
                .engine
                .history(p.doc_id)
                .await
                .map_err(map_engine_error)?;
            let list = HistoryList {
                entries: history
                    .entries
                    .into_iter()
                    .zip(1..)
                    .map(|(entry, index)| messages::HistoryEntry {
                        index,
                        label: entry.label,
                        time: entry.at_ms,
                    })
                    .collect(),
                current: u32::try_from(history.applied).unwrap_or(u32::MAX),
            };
            Ok(Some(frame::response_ok(id, &list)))
        }
        method::HISTORY_JUMP => {
            let p: HistoryJumpParams = decode(params)?;
            let op = EditOp::Jump {
                applied: p.index as usize,
            };
            apply_edit(engine, id, p.doc_id, None, op, out).await
        }
        method::FIDELITY_CHECK => {
            let p: FidelityCheckParams = decode(params)?;
            // 结论不在应答里：每一页各发一条 fidelity.result（《接口协议》6.9）。
            engine
                .engine
                .check_fidelity(p.doc_id, p.page_ids)
                .await
                .map_err(map_engine_error)?;
            Ok(Some(frame::response_ok(id, &())))
        }
        method::RENDER_TILES => {
            let p: RenderTilesParams = decode(params)?;
            if !(p.scale.is_finite() && p.scale > 0.0) {
                return Err(ErrorCode::InvalidArgument.error_with("scale 必须是正数"));
            }
            let request_ids = schedule_tiles(engine, p, out.clone());
            Ok(Some(frame::response_ok(
                id,
                &RenderTilesResult { request_ids },
            )))
        }
        method::RENDER_CANCEL => Ok(Some(frame::response_ok(id, &()))),
        method::TILE_FETCH => {
            let p: TileFetchParams = decode(params)?;
            let result = fetch_tile(engine, p)?;
            Ok(Some(frame::response_ok(id, &result)))
        }
        method::BENCH_ECHO => {
            let p: EchoParams = decode(params)?;
            Ok(Some(frame::response_ok(id, &p)))
        }
        method::BENCH_STALL if engine.test_hooks => {
            let p: StallParams = decode(params)?;
            // 故意把通信循环卡住，用来测主进程的心跳超时。这条请求在读循环里直接处理，
            // 所以卡住期间别的请求（包括 session.ping）都得不到应答。
            std::thread::sleep(Duration::from_millis(u64::from(p.ms)));
            Ok(Some(frame::response_ok(id, &())))
        }
        method::BENCH_ROUNDTRIP => {
            let p: RoundtripParams = decode(params)?;
            // 这里跑在通信线程上，不经过管道：测的是"处理一条请求"的开销，管道本身的开销由主进程测。
            let mut durations = Vec::with_capacity(p.count as usize);
            for i in 0..p.count {
                let started = std::time::Instant::now();
                let echo = EchoParams { t: u64::from(i) };
                let value = frame::json_value(&echo);
                let bytes = frame::encode(&frame::response_ok(id, &echo))
                    .map_err(|e| ErrorCode::Internal.error_with(e.to_string()))?;
                let _ = value;
                std::hint::black_box(&bytes);
                durations.push(started.elapsed().as_secs_f64() * 1e6);
            }
            Ok(Some(frame::response_ok(
                id,
                &RoundtripResult {
                    durations_us: durations,
                },
            )))
        }
        method::BENCH_ENGINE => {
            let p: BenchEngineParams = decode(params)?;
            let result = crate::bench::run(engine, p).await?;
            Ok(Some(frame::response_ok(id, &result)))
        }
        other => Err(ErrorCode::Protocol.error_with(format!("未知方法 {other}"))),
    }
}

/// 识别结果换成要写进页面的文字层。
fn ocr_layer(language: messages::OcrLanguage, lines: Vec<messages::OcrLayerLine>) -> OcrLayer {
    OcrLayer {
        engine: crate::ocr::ENGINE_NAME.to_owned(),
        lang: crate::ocr::layer_language(language).to_owned(),
        lines: lines
            .into_iter()
            .map(|line| OcrLayerLine {
                text: line.text,
                quad: line.quad.map(|[x, y]| (x, y)),
                chars: line.chars.unwrap_or_default(),
            })
            .collect(),
    }
}

fn hello_result(engine: &Engine) -> HelloResult {
    HelloResult {
        protocol: PROTOCOL_VERSION,
        engine_version: messages::ENGINE_VERSION.to_owned(),
        pdfium_revision: engine.pdfium_revision.clone(),
        capabilities: vec!["shm.tiles".to_owned(), "bench.engine".to_owned()],
        pid: std::process::id(),
        restored: engine
            .restored
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default(),
    }
}

/// 为每张瓦片建一个后台任务，返回立即应答的 requestId 列表。
fn schedule_tiles(
    engine: &Arc<Engine>,
    p: RenderTilesParams,
    out: mpsc::UnboundedSender<Outgoing>,
) -> Vec<u32> {
    // 分层渲染（方案 3.2）：这一批瓦片只画页面的一层。它是拖动预览要的，不是用户换了地方看，
    // 不记成视图：对象层的瓦片在被拖对象那里，记了的话恢复出来的视图就跑到那里去了。
    if p.layer.is_none() {
        record_view(engine, &p);
    }
    let layer = p.layer.as_ref().map(|layer| {
        let ids = object_ids(&layer.object_ids);
        Arc::new(match layer.mode {
            LayerMode::Without => Layer::Without(ids),
            LayerMode::Only => Layer::Only(ids),
        })
    });
    let fingerprint = layer.as_deref().map(layer_fingerprint);
    let mut ids = Vec::with_capacity(p.tiles.len());
    for TileCoord { x, y } in p.tiles {
        let request_id = engine.next_request_id.fetch_add(1, Ordering::Relaxed);
        ids.push(request_id);
        let whole = TileKey::new(p.doc_id, p.page_id, p.scale, x, y);
        let key = fingerprint.map_or(whole, |fingerprint| whole.in_layer(fingerprint));
        let engine = engine.clone();
        let out = out.clone();
        let layer = layer.clone();
        tokio::spawn(async move {
            render_and_publish(&engine, request_id, key, layer.as_deref(), &out).await;
        });
    }
    ids
}

/// 一层的指纹：留哪些对象、是去掉还是只留。只用来把各层的瓦片在槽位表里分开。
fn layer_fingerprint(layer: &Layer) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    layer.hash(&mut hasher);
    hasher.finish()
}

/// 记录视图（恢复文件用）：docId、页码、缩放与瓦片位置。每次渲染请求更新一次并立即落盘（演示级实现，
/// 文件很小；真实实现按方案 9.3 每 2 分钟写增量）。
fn record_view(engine: &Engine, p: &RenderTilesParams) {
    let Some(first) = p.tiles.first() else {
        return;
    };
    let Some(path) = engine
        .doc_paths
        .lock()
        .ok()
        .and_then(|paths| paths.get(&p.doc_id).cloned())
    else {
        return;
    };
    let doc = DocRecovery {
        path,
        page_id: p.page_id,
        scale: p.scale,
        origin_x: first.x,
        origin_y: first.y,
        // 只换视图：upsert 保留原来记的自动备份
        snapshot: None,
        draft: false,
    };
    if let Ok(mut recovery) = engine.recovery.lock() {
        recovery.upsert(doc);
        let _ = recovery.save();
    }
}

/// 渲染一块瓦片、写进共享内存槽位，然后发 `render.tileReady`。
async fn render_and_publish(
    engine: &Arc<Engine>,
    request_id: u32,
    key: TileKey,
    layer: Option<&Layer>,
    out: &mpsc::UnboundedSender<Outgoing>,
) {
    let scale = key.scale();
    let (bitmap, version) = match engine
        .engine
        .render_tile(
            key.doc_id,
            key.page_id,
            scale,
            (key.x, key.y),
            layer.cloned(),
        )
        .await
    {
        Ok(rendered) => rendered,
        Err(e) => {
            tracing::warn!("瓦片渲染失败：{e}");
            return;
        }
    };
    let (slot, generation) = match write_tile(engine, &key, bitmap.bgra()) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("写入共享内存失败：{e}");
            return;
        }
    };
    let ready = messages::TileReady {
        request_id,
        doc_id: key.doc_id,
        page_id: key.page_id,
        scale,
        x: key.x,
        y: key.y,
        version: wire_version(version),
        slot,
        generation,
    };
    engine.event_to(out, messages::event::RENDER_TILE_READY, &ready);
}

fn write_tile(
    engine: &Engine,
    key: &TileKey,
    pixels: &[u8],
) -> std::result::Result<(u32, u32), String> {
    let slot = {
        let mut table = engine.slots.lock().map_err(|_| "槽位表锁失效")?;
        table.acquire(*key)
    };
    let started = std::time::Instant::now();
    let generation = {
        let mut region = engine.shm.lock().map_err(|_| "共享内存锁失效")?;
        region.write_tile(slot, pixels).map_err(|e| e.to_string())?
    };
    if engine.measure.load(Ordering::Relaxed)
        && let Ok(mut samples) = engine.bench_samples.lock()
    {
        samples.push(started.elapsed().as_secs_f64() * 1e6);
    }
    if let Ok(mut table) = engine.slots.lock() {
        table.commit(slot, generation);
    }
    Ok((slot, generation))
}

fn fetch_tile(
    engine: &Engine,
    p: TileFetchParams,
) -> std::result::Result<TileFetchResult, RpcError> {
    let region = engine.shm.lock().map_err(|_| ErrorCode::Internal.error())?;
    let generation = region
        .generation(p.slot)
        .map_err(|e| ErrorCode::TileGenerationStale.error_with(e.to_string()))?;
    if generation != p.generation {
        return Err(ErrorCode::TileGenerationStale.error_with(format!(
            "槽位 {} 期望代数 {}，当前 {}",
            p.slot, p.generation, generation
        )));
    }
    Ok(TileFetchResult {
        slot: p.slot,
        generation,
        width: shm::TILE_SIZE,
        height: shm::TILE_SIZE,
    })
}

/// 另起一个任务等 `response` 出结果，出来了再把应答排进写队列；调用的地方接着返回 `Ok(None)`，这一轮不应答。
/// 等 PDFium 线程空闲才做的请求（缩略图、`render.region`）都这样处理：在工作任务里等的话，后面的请求
/// 也发不到 PDFium 线程，成了先把这一个做完再做别的。
fn respond_later(
    out: &mpsc::UnboundedSender<Outgoing>,
    response: impl Future<Output = Response> + Send + 'static,
) {
    let out = out.clone();
    tokio::spawn(async move {
        let _ = out.send(Outgoing::Response(response.await));
    });
}

fn decode<T: serde::de::DeserializeOwned>(
    params: Option<&JsonValue>,
) -> std::result::Result<T, RpcError> {
    let value = params.cloned().unwrap_or(JsonValue::Null);
    let value = serde_json::to_value(value)
        .map_err(|e| ErrorCode::InvalidArgument.error_with(format!("参数不合法：{e}")))?;
    serde_json::from_value(value)
        .map_err(|e| ErrorCode::InvalidArgument.error_with(format!("参数不合法：{e}")))
}

/// 图片的 Base64 解成字节，大小限制在这里查（`comp.placeImage` 和 `comp.placeSeamSeal` 一样）。
fn image_bytes(data: &str) -> std::result::Result<Vec<u8>, ComponentProblem> {
    const MAX_BYTES: usize = messages::MAX_IMAGE_FILE_BYTES;
    let problem = |message: &str| ComponentProblem {
        key: "image",
        message: message.to_owned(),
    };
    let too_large = || problem("单张图片不能超过 24 MiB");
    if data.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err(too_large());
    }
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| problem("图片数据不完整"))?;
    if bytes.len() > MAX_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

fn decode_image(name: &str, data: &str) -> std::result::Result<ImageAsset, ComponentProblem> {
    ImageAsset::decode(name, image_bytes(data)?)
}

/// 骑缝章的印章图片：解出像素（PNG 的透明通道保留，EXIF 方向转正），等着按页数切。
fn decode_seam_picture(
    name: &str,
    data: &str,
) -> std::result::Result<SealPicture, ComponentProblem> {
    SealPicture::decode(name, &image_bytes(data)?)
}

/// `comp.placeSeamSeal` 的页数：2 到 200 页，不许重复。
fn check_seam_pages(page_ids: &[u32]) -> std::result::Result<(), RpcError> {
    let max = messages::SEAM_SEAL_MAX_PAGES;
    if !(2..=max).contains(&page_ids.len()) {
        return Err(ErrorCode::InvalidArgument.error_with(format!(
            "骑缝章要盖 2 到 {max} 页，现在给了 {} 页",
            page_ids.len()
        )));
    }
    let mut seen = std::collections::HashSet::with_capacity(page_ids.len());
    if !page_ids.iter().all(|page_id| seen.insert(*page_id)) {
        return Err(ErrorCode::InvalidArgument.error_with("pageIds 里有重复的页"));
    }
    Ok(())
}

fn place_response(
    id: RequestId,
    change: &Change,
) -> std::result::Result<Option<Response>, RpcError> {
    let comp_id = change
        .pages
        .iter()
        .find_map(|page| page.added.first())
        .ok_or_else(|| ErrorCode::Internal.error_with("置入之后找不到新对象"))?;
    let result = CompPlaceResult {
        comp_id: comp_id.0,
        version: wire_version(change.version),
        checks: Vec::new(),
    };
    Ok(Some(frame::response_ok(id, &result)))
}

/// `edit.setStyle` 的参数换成引擎的修改：一次只给一样。
fn style_op(p: EditSetStyleParams) -> std::result::Result<EditOp, RpcError> {
    let invalid = |message: &str| ErrorCode::InvalidArgument.error_with(message);
    if p.no_fill == Some(false) || p.no_stroke == Some(false) {
        return Err(invalid("noFill、noStroke 只能是 true"));
    }
    let ids = object_ids(&p.ids);
    let mut ops = Vec::new();
    if let Some(fill) = p.fill {
        ops.push(EditOp::Fill {
            ids: ids.clone(),
            paint: paint(fill)?,
        });
    }
    if let Some(opacity) = p.opacity {
        ops.push(EditOp::Opacity {
            ids: ids.clone(),
            opacity,
        });
    }
    let styles = [
        p.stroke.map(paint).transpose()?.map(PathStyle::Stroke),
        p.no_fill.map(|_| PathStyle::NoFill),
        p.no_stroke.map(|_| PathStyle::NoStroke),
        p.line_width.map(PathStyle::LineWidth),
        p.dash.map(PathStyle::Dash),
    ];
    ops.extend(styles.into_iter().flatten().map(|style| EditOp::PathStyle {
        ids: ids.clone(),
        style,
    }));
    if let Some(mode) = p.blend_mode {
        ops.push(EditOp::Blend {
            ids: ids.clone(),
            mode,
        });
    }
    let mut ops = ops.into_iter();
    match (ops.next(), ops.next()) {
        (Some(op), None) => Ok(op),
        (None, _) => Err(invalid("没有给出要改的样式")),
        (Some(_), Some(_)) => Err(invalid("一次只能改一种样式")),
    }
}

/// 执行一条修改命令（或撤销、重做）：成功后先推送 `doc.changed`，再应答新的版本号。
async fn apply_edit(
    engine: &Arc<Engine>,
    id: RequestId,
    doc_id: u32,
    base_version: Option<u32>,
    op: EditOp,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> std::result::Result<Option<Response>, RpcError> {
    let change = run_edit(engine, doc_id, base_version, op, out).await?;
    let version = wire_version(change.version);
    Ok(Some(frame::response_ok(id, &EditResult { version })))
}

/// 执行粘贴、复制对象，应答带上新对象的编号。
async fn paste_edit(
    engine: &Arc<Engine>,
    id: RequestId,
    doc_id: u32,
    base_version: u32,
    op: EditOp,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> std::result::Result<Option<Response>, RpcError> {
    let edited = run_edit_full(engine, doc_id, Some(base_version), op, out).await?;
    let ids = edited
        .pasted
        .ok_or_else(|| ErrorCode::Internal.error_with("粘贴之后找不到新对象"))?;
    let result = messages::EditPasteResult {
        version: wire_version(edited.change.version),
        ids: ids.iter().map(|id| id.0).collect(),
    };
    Ok(Some(frame::response_ok(id, &result)))
}

/// 执行一条修改命令，成功后推送 `doc.changed`。应答由调用方发。
async fn run_edit(
    engine: &Arc<Engine>,
    doc_id: u32,
    base_version: Option<u32>,
    op: EditOp,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> std::result::Result<Change, RpcError> {
    Ok(run_edit_full(engine, doc_id, base_version, op, out)
        .await?
        .change)
}

/// 同 [`run_edit`]，连修改的其余结果（盖骑缝章的各条编号）一起给调用方。
async fn run_edit_full(
    engine: &Arc<Engine>,
    doc_id: u32,
    base_version: Option<u32>,
    op: EditOp,
    out: &mpsc::UnboundedSender<Outgoing>,
) -> std::result::Result<Edited, RpcError> {
    let edited = engine
        .engine
        .edit(doc_id, base_version.map(u64::from), op)
        .await
        .map_err(map_engine_error)?;
    // 什么都没变（历史记录原地不动、层级本来就是那样）：不推送，界面收到它会把文档标成已修改
    if !edited.change.pages.is_empty() || edited.change.pages_changed {
        announce(engine, doc_id, &edited.change, edited.pages.as_deref(), out);
    }
    Ok(edited)
}

/// 推送 `doc.changed`（页面本身没有变的修改）。
fn announce_change(
    engine: &Arc<Engine>,
    doc_id: u32,
    change: &Change,
    out: &mpsc::UnboundedSender<Outgoing>,
) {
    announce(engine, doc_id, change, None, out);
}

/// 推送 `doc.changed`。页面本身变了时 `pages` 是变了之后的全部页面。
fn announce(
    engine: &Arc<Engine>,
    doc_id: u32,
    change: &Change,
    pages: Option<&[PageShape]>,
    out: &mpsc::UnboundedSender<Outgoing>,
) {
    let version = wire_version(change.version);
    let changed = DocChanged {
        doc_id,
        version,
        changes: change
            .pages
            .iter()
            .map(|page| PageChange {
                page_id: u32::try_from(page.page).unwrap_or(u32::MAX),
                added: page.added.iter().map(|id| id.0).collect(),
                removed: page.removed.iter().map(|id| id.0).collect(),
                modified: page.modified.iter().map(|id| id.0).collect(),
                area: page.area.map(|r| [r.left, r.bottom, r.right, r.top]),
            })
            .collect(),
        pages_changed: change.pages_changed,
        pages: pages.map(|pages| pages.iter().map(wire_page).collect()),
    };
    engine.event_to(out, messages::event::DOC_CHANGED, &changed);
}

/// `doc.snapshot`、`doc.changed` 里的一页。
fn wire_page(shape: &PageShape) -> PageInfo {
    let (fidelity, fidelity_reason, read_only) = wire_fidelity(shape.fidelity);
    PageInfo {
        page_id: u32::try_from(shape.page_id).unwrap_or(u32::MAX),
        index: u32::try_from(shape.index).unwrap_or(u32::MAX),
        width: shape.width,
        height: shape.height,
        fidelity,
        fidelity_reason,
        read_only,
        // PDFium 给的是 90° 的倍数（0–3），协议里写度数。
        rotate: shape
            .detail
            .map(|d| u16::try_from(d.rotation.rem_euclid(4)).unwrap_or(0) * 90),
        crop_box: shape
            .detail
            .and_then(|d| d.visible)
            .map(|b| [b.left, b.bottom, b.right, b.top]),
    }
}

/// `obj.imageCrop` 的应答：预览图编成带透明通道的 PNG，Base64。
fn wire_image_crop(view: &ImageCropView) -> std::result::Result<messages::ImageCropInfo, RpcError> {
    let bitmap = &view.bitmap;
    let (width, height) = (bitmap.width(), bitmap.height());
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for &[b, g, r, a] in bitmap.row(y).as_chunks::<4>().0 {
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    let mut png = Vec::new();
    let encode = |png: &mut Vec<u8>| -> std::result::Result<(), png::EncodingError> {
        let mut encoder = png::Encoder::new(png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // 只给界面看一眼，压得快些
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgba)?;
        writer.finish()
    };
    encode(&mut png).map_err(|e| ErrorCode::Internal.error_with(format!("预览图编码失败：{e}")))?;
    Ok(messages::ImageCropInfo {
        png: STANDARD.encode(&png),
        width,
        height,
        size_pt: view.size_pt,
        rect: view.rect,
    })
}

/// 文档版本号在协议里是 32 位。
fn wire_version(version: u64) -> u32 {
    u32::try_from(version).unwrap_or(u32::MAX)
}

fn object_ids(ids: &[u64]) -> Vec<ObjectId> {
    ids.iter().copied().map(ObjectId).collect()
}

fn wire_object(object: &ObjectSummary) -> messages::ObjectSummary {
    messages::ObjectSummary {
        id: object.id.0,
        kind: match object.kind {
            pdfium_sys::ObjectKind::Text => messages::ObjectKind::Text,
            pdfium_sys::ObjectKind::Path => messages::ObjectKind::Path,
            pdfium_sys::ObjectKind::Image => messages::ObjectKind::Image,
            pdfium_sys::ObjectKind::Shading => messages::ObjectKind::Shading,
            pdfium_sys::ObjectKind::Form => messages::ObjectKind::Form,
            pdfium_sys::ObjectKind::Unknown => messages::ObjectKind::Unknown,
        },
        bbox: object.bounds.map(|b| [b.left, b.bottom, b.right, b.top]),
        z: u32::try_from(object.z).unwrap_or(u32::MAX),
        // 套打底图、自己锁着、在锁着的组里
        locked: object.backdrop || object.locked,
        no_print: object.no_print.then_some(true),
        name: object.name.clone(),
        groups: (!object.groups.is_empty()).then(|| object.groups.clone()),
        pickable: object.pickable,
        added: object.added,
        cropped: object.cropped.then_some(true),
        clipped: object.clipped.then_some(true),
        outset: object.outset,
        tilted: object.tilted.then_some(true),
        layer: object.layer.clone(),
        image: object.image.as_ref().map(|image| messages::ImageInfo {
            kind: image.kind.name().to_owned(),
            name: image.name.clone(),
            pixel_width: image.pixel_width,
            pixel_height: image.pixel_height,
            dpi: image.dpi,
            opacity: image.opacity,
            seam: image.seam.as_ref().map(|seam| messages::SeamPart {
                group: seam.group.clone(),
                index: seam.index,
                count: seam.count,
            }),
        }),
        comp: object.component.as_ref().map(|spec| ComponentInfo {
            text_box: object.text_box.map(|text_box| messages::TextBox {
                size: text_box.size,
                overflow: text_box.overflow,
                scale: text_box.scale,
            }),
            field: object.field.as_ref().map(|field| messages::FieldInfo {
                name: field.name.clone(),
                tab: field.tab,
            }),
            substituted: object.substituted.as_ref().map(|substituted| {
                messages::FontSubstitution {
                    font: substituted.font.clone(),
                    chars: substituted.chars.clone(),
                }
            }),
            modified: object.modified.then_some(true),
            too_new: object.too_new.then_some(true),
            kind: spec.kind.name().to_owned(),
            params: ComponentValues {
                content: spec.content.clone(),
                size: spec.size,
                ec_level: spec.qr_level().map(str::to_owned),
                color: spec.resolved_color().map(str::to_owned),
                border: spec.stamp_border().map(str::to_owned),
                date_format: spec.resolved_date_format().map(str::to_owned),
                checkbox: spec
                    .resolved_checkbox()
                    .map(|options| messages::CheckboxParams {
                        state: Some(options.state),
                        label_side: Some(options.label_side),
                        line_width: Some(options.line_width),
                        font_size: Some(options.font_size),
                    }),
                extra: wire_extra(spec),
            },
        }),
        ocr_text: object.ocr_text.then_some(true),
        backdrop: object.backdrop.then_some(true),
    }
}

/// `font.system` 的返回值：引擎里按族合好的系统字体表（见 [`magpdf_engine::fonts`]）。
fn system_fonts() -> messages::FontSystemResult {
    messages::FontSystemResult {
        fonts: magpdf_engine::fonts::system_families()
            .iter()
            .map(|family| messages::SystemFont {
                family: family.family.clone(),
                aliases: family.aliases.clone(),
                embeddable: family.embeddable,
                cjk: family.cjk,
                bold: family.has_bold(),
                italic: family.has_italic(),
                builtin: family.builtin().map(|files| messages::BuiltinFont {
                    regular: files.regular.clone(),
                    bold: files.bold.clone(),
                }),
            })
            .collect(),
    }
}

/// `color.document`：一页一个任务地问 PDFium 线程，几页之间别的任务插得进来。
async fn pages_colors(
    engine: &Arc<Engine>,
    params: ColorDocumentParams,
) -> std::result::Result<Vec<PageColors>, RpcError> {
    let mut pages = Vec::with_capacity(params.page_ids.len());
    for page_id in params.page_ids {
        let colors = engine
            .engine
            .page_colors(params.doc_id, page_id)
            .await
            .map_err(map_engine_error)?;
        pages.push(PageColors { page_id, colors });
    }
    Ok(pages)
}

/// `font.document`：让 PDFium 线程查这几页用到的字体（缓存里没有的页空闲时一页一页查），再在这里把字体名对上
/// 这台电脑上的字体（[`magpdf_engine::fonts::Classifier`]）。对字体要用到系统字体库，第一次建它要扫描字体目录，
/// 所以放在阻塞线程里做，和查页面同时进行；PDFium 线程只做页面那一步。
async fn document_fonts(
    engine: &Arc<Engine>,
    params: messages::FontDocumentParams,
) -> std::result::Result<messages::FontDocumentResult, RpcError> {
    let prepare = async {
        if magpdf_engine::fonts::system_fonts_ready() {
            return Ok(());
        }
        tokio::task::spawn_blocking(magpdf_engine::fonts::prepare_system_fonts).await
    };
    let (prepared, scanned) = tokio::join!(
        prepare,
        engine.engine.document_fonts(params.doc_id, params.page_ids)
    );
    let scan = scanned.map_err(map_engine_error)?;
    if prepared.is_err() {
        return Err(ErrorCode::Internal.error_with("系统字体列表读不出来"));
    }
    let mut classifier = magpdf_engine::fonts::Classifier::system();
    let pages = scan
        .pages
        .into_iter()
        .map(|(page_id, fonts)| messages::PageFonts {
            page_id,
            fonts: classifier
                .describe(&fonts)
                .into_iter()
                .map(wire_document_font)
                .collect(),
        })
        .collect();
    Ok(messages::FontDocumentResult {
        version: wire_version(scan.version),
        pages,
    })
}

fn wire_document_font(font: magpdf_engine::fonts::DocumentFont) -> messages::DocumentFont {
    use magpdf_engine::fonts::FontState;
    messages::DocumentFont {
        name: font.name,
        state: match font.state {
            FontState::Embedded => messages::FontState::Embedded,
            FontState::Subset => messages::FontState::Subset,
            FontState::Standard => messages::FontState::Standard,
            FontState::System => messages::FontState::System,
            FontState::Missing => messages::FontState::Missing,
        },
        family: font.family,
        uses: font.uses,
    }
}

/// 组件全部特有参数现在的值；没有特有参数的组件省略。
fn wire_extra(
    spec: &magpdf_engine::component::ComponentSpec,
) -> Option<BTreeMap<String, messages::ComponentParamValue>> {
    use magpdf_engine::component::OwnedValue;
    let all = spec.resolved_extras();
    (!all.is_empty()).then(|| {
        all.into_iter()
            .map(|(key, value)| {
                let value = match value {
                    OwnedValue::Str(text) => messages::ComponentParamValue::Text(text),
                    OwnedValue::Number(number) => messages::ComponentParamValue::Number(number),
                    OwnedValue::Bool(flag) => messages::ComponentParamValue::Bool(flag),
                };
                (key, value)
            })
            .collect()
    })
}

/// 8 位 RGB 换成协议里的颜色（分量 0–1）。不透明度不在里面。
fn wire_color(color: pdfium_sys::Rgba) -> Color {
    let unit = |c: u8| f32::from(c) / 255.0;
    Color {
        space: ColorSpace::Rgb,
        components: vec![unit(color.r), unit(color.g), unit(color.b)],
        id: None,
    }
}

/// 协议里的颜色换成引擎要写的颜色：RGB 换成 8 位，别的色彩空间原样交给引擎核对。
fn paint(color: Color) -> std::result::Result<Paint, RpcError> {
    if color.space != ColorSpace::Rgb {
        return Ok(Paint::Other(color));
    }
    rgb_bytes(&color).map(|(r, g, b)| Paint::Rgb([r, g, b]))
}

/// 把 RGB 颜色换成 8 位的。三个分量都要在 0–1 之间。
fn rgb_bytes(color: &Color) -> std::result::Result<(u8, u8, u8), RpcError> {
    if color.id.is_some() {
        return Err(ErrorCode::InvalidArgument.error_with("RGB 颜色不带 id"));
    }
    let [r, g, b] = color.components[..] else {
        return Err(ErrorCode::InvalidArgument.error_with("RGB 颜色要有三个分量"));
    };
    if ![r, g, b].iter().all(|c| (0.0..=1.0).contains(c)) {
        return Err(ErrorCode::InvalidArgument.error_with("颜色分量要在 0 到 1 之间"));
    }
    let byte = |c: f32| (c * 255.0).round() as u8;
    Ok((byte(r), byte(g), byte(b)))
}

/// 批量生成前检查的结果，换成协议的样子。
fn batch_result(report: BatchReport) -> messages::BatchCheckResult {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    messages::BatchCheckResult {
        total: report.batch.total,
        start: report.batch.start,
        step: report.batch.step,
        pages: count(report.pages),
        columns: report.columns,
        preview: report
            .preview
            .into_iter()
            .map(|row| messages::BatchPreviewRow {
                n: row.n,
                values: row.values,
            })
            .collect(),
        problems: report
            .problems
            .into_iter()
            .map(|problem| messages::BatchProblem {
                n: problem.n,
                page: count(problem.page),
                component: problem.component,
                key: problem.key.to_owned(),
                message: problem.message,
            })
            .collect(),
        problem_count: count(report.problem_count),
    }
}

/// 协议里的改字范围换成引擎的，没给是只改点到的对象。
fn text_scope(scope: Option<messages::TextScope>) -> magpdf_engine::edit::TextScope {
    match scope.unwrap_or_default() {
        messages::TextScope::Object => magpdf_engine::edit::TextScope::Object,
        messages::TextScope::Line => magpdf_engine::edit::TextScope::Line,
    }
}

fn map_engine_error(e: EngineError) -> RpcError {
    if let EngineError::InvalidArgument(message) = e {
        return RpcError::new(ErrorCode::InvalidArgument, message);
    }
    // 插页的源文件、套打的底图作者不许复制内容。说的是别的文件：不带 `data.need`，带了界面会给当前文档弹权限密码框
    if matches!(&e, EngineError::Protected(_)) {
        return RpcError::new(ErrorCode::PermissionDenied, e.to_string());
    }
    // 读底图、做底图的错误：说法是写给用户看的
    if let EngineError::Overlay(overlay) = &e {
        return RpcError::new(overlay_error_code(overlay), overlay.to_string());
    }
    // 校准页的纸张、偏移不合法：说法是写给用户看的
    if let EngineError::Calibration(CalibrationError::Argument(message)) = &e {
        return RpcError::new(ErrorCode::InvalidArgument, message.as_str());
    }
    // 内置模板做文档时出的错：放不上组件、找不到字体……和用户自己放组件时一样处理；定义本身有问题是我们的错
    if let EngineError::Builtin(builtin) = e {
        return match builtin {
            BuiltinError::Edit(edit) => map_engine_error(EngineError::Edit(edit)),
            definition @ BuiltinError::Definition { .. } => {
                ErrorCode::Internal.error_with(definition.to_string())
            }
        };
    }
    // 总数不对、有一张检查不通过：说法是写给用户看的
    if let EngineError::Batch(batch @ (BatchError::Invalid(_) | BatchError::Build(_))) = &e {
        return RpcError::new(ErrorCode::InvalidArgument, batch.to_string());
    }
    if let EngineError::Edit(EditError::Component(problem)) = &e {
        return comp_invalid(problem);
    }
    if matches!(&e, EngineError::NotOwner) {
        return ErrorCode::PasswordWrong.error();
    }
    if let EngineError::Edit(EditError::Source(source)) = &e {
        // 和 doc.open 用一样的错误码；给用户看的说法放在 message 里，原始的错误放在 detail 里
        let code = open_error_code(source, false);
        let message = match code {
            ErrorCode::FileNotFound => "要插入的文件不存在",
            ErrorCode::PasswordRequired => "要插入的文件要密码才能打开，插不了",
            ErrorCode::FileDamaged => "要插入的文件坏了，打不开",
            ErrorCode::Unsupported => "要插入的文件用了不认识的加密方式",
            _ => "要插入的文件打不开",
        };
        let mut error = RpcError::new(code, message);
        error.data = code.error_with(source.to_string()).data;
        return error;
    }
    // 打开时补不了的页连添加都不行，不能说“只能叠加内容”
    if let EngineError::Edit(edit @ EditError::PageNotEditable { reason, .. }) = &e
        && prepare::read_only(reason)
    {
        let mut error = RpcError::new(ErrorCode::PageOverlayOnly, *reason);
        error.data = Some(JsonValue::Object(BTreeMap::from([
            ("detail".to_owned(), JsonValue::String(edit.to_string())),
            ("readOnly".to_owned(), JsonValue::Bool(true)),
        ])));
        return error;
    }
    // 原因是写给用户看的（界面直接显示 message）：放在 message 里，不放 data.detail
    if let EngineError::Edit(
        edit @ (EditError::Text(_)
        | EditError::Argument(_)
        | EditError::FontUnusable(_)
        | EditError::FontNotEmbeddable(_)
        | EditError::FormNotExplodable(_)
        | EditError::OrderNotWritten { .. }
        | EditError::Locked
        | EditError::UserLocked
        | EditError::Pages(_)),
    ) = &e
    {
        return RpcError::new(edit_error_code(edit), edit.to_string());
    }
    // 优化保存不做加了密的文件、缺 /ID 的加密文件存了会改坏密码：说法是写给用户看的
    if let EngineError::Save(refused @ (SaveError::Encrypted | SaveError::KeyChanged)) = &e {
        return RpcError::new(ErrorCode::Unsupported, refused.to_string());
    }
    if let EngineError::Save(SaveError::Io(io)) = &e {
        // 给用户看的说法放在 message 里（界面直接显示），原始的系统错误放在 detail 里
        let mut error = RpcError::new(ErrorCode::WriteFailed, write_failure(io));
        error.data = ErrorCode::WriteFailed.error_with(io.to_string()).data;
        return error;
    }
    let code = match &e {
        EngineError::NoDocument { .. }
        | EngineError::NoPage { .. }
        | EngineError::InvalidArgument(_) => ErrorCode::InvalidArgument,
        EngineError::NotOwner => ErrorCode::PasswordWrong,
        EngineError::Protected(_) => ErrorCode::PermissionDenied,
        EngineError::Open {
            error,
            with_password,
        } => open_error_code(error, *with_password),
        EngineError::Render(_) | EngineError::Builtin(_) | EngineError::Calibration(_) => {
            ErrorCode::Internal
        }
        EngineError::Batch(BatchError::Cancelled) => ErrorCode::Cancelled,
        EngineError::Batch(BatchError::Invalid(_) | BatchError::Build(_)) => {
            ErrorCode::InvalidArgument
        }
        EngineError::Batch(
            BatchError::Pdfium(_) | BatchError::Layers(_) | BatchError::NoPrint(_),
        ) => ErrorCode::Internal,
        EngineError::Overlay(overlay) => overlay_error_code(overlay),
        EngineError::VersionConflict { .. } => ErrorCode::VersionConflict,
        EngineError::Edit(edit) => edit_error_code(edit),
        EngineError::Save(SaveError::Signed) => ErrorCode::SignedFullSave,
        EngineError::Save(SaveError::Encrypted | SaveError::KeyChanged) => ErrorCode::Unsupported,
        EngineError::Save(SaveError::Io(_)) => ErrorCode::WriteFailed,
        // 写不了增量时 PDFium 线程已经退回完整重写或者换成 Signed，到不了这里
        EngineError::Save(
            SaveError::Pdfium(_)
            | SaveError::SelfCheck
            | SaveError::NotIncremental(_)
            | SaveError::PageTree(_)
            | SaveError::Layers(_)
            | SaveError::NoPrint(_),
        ) => ErrorCode::Internal,
    };
    code.error_with(e.to_string())
}

/// 读底图、做底图失败时用哪个错误码。
fn overlay_error_code(error: &OverlayError) -> ErrorCode {
    match error {
        OverlayError::NotFound => ErrorCode::FileNotFound,
        OverlayError::Password => ErrorCode::PasswordRequired,
        OverlayError::Damaged => ErrorCode::FileDamaged,
        OverlayError::Format | OverlayError::Unsupported(_) => ErrorCode::Unsupported,
        OverlayError::Argument(_) => ErrorCode::InvalidArgument,
        OverlayError::Protected => ErrorCode::PermissionDenied,
        OverlayError::Io(_)
        | OverlayError::Pdfium(_)
        | OverlayError::Layer(_)
        | OverlayError::SelfCheck => ErrorCode::Internal,
    }
}

/// 编辑失败时用哪个错误码（《接口协议》第 8 节）。
fn edit_error_code(error: &EditError) -> ErrorCode {
    match error {
        EditError::NoObject(_) => ErrorCode::ObjectNotFound,
        EditError::PageNotEditable { .. } => ErrorCode::PageOverlayOnly,
        EditError::Locked | EditError::UserLocked => ErrorCode::ObjectLocked,
        // 协议里没有“没有可撤销的操作”这样的码，按参数不合法报。
        EditError::NoTarget
        | EditError::SingularMatrix
        | EditError::NothingToUndo
        | EditError::NothingToRedo
        | EditError::NotComponent(_)
        | EditError::NotText(_)
        | EditError::NoHistoryStep { .. }
        | EditError::OrderNotWritten { .. } => ErrorCode::InvalidArgument,
        EditError::Component(_) => ErrorCode::CompInvalid,
        EditError::ComponentTooNew => ErrorCode::CompTooNew,
        EditError::Text(_) => ErrorCode::TextNotEditable,
        EditError::Argument(_) => ErrorCode::InvalidArgument,
        EditError::FontUnusable(_) => ErrorCode::FontUnusable,
        EditError::FontNotEmbeddable(_) => ErrorCode::FontNotEmbeddable,
        EditError::FormNotExplodable(_) => ErrorCode::FormNotExplodable,
        EditError::OcrLayer(_) | EditError::Pages(_) => ErrorCode::InvalidArgument,
        EditError::Source(source) => open_error_code(source, false),
        EditError::SourceProtected => ErrorCode::PermissionDenied,
        EditError::Pdfium(_) | EditError::NoFill | EditError::Layers(_) | EditError::NoPrint(_) => {
            ErrorCode::Internal
        }
    }
}

/// 写文件失败的原因，按《交互设计》第 9 节的写法给用户看（不含路径）。
fn write_failure(error: &std::io::Error) -> String {
    // Windows 的 ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        return "文件正被其他程序占用。请关闭该程序后重试，或另存为新文件".to_owned();
    }
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "没有写入权限，或者文件正被其他程序占用。请另存为新文件".to_owned()
        }
        std::io::ErrorKind::NotFound => "保存的位置不存在".to_owned(),
        std::io::ErrorKind::StorageFull => "磁盘空间不足".to_owned(),
        _ => format!("写文件失败：{error}"),
    }
}

/// `E_COMP_INVALID`：`message` 是出错参数的说明，`data.checks` 标出是哪个参数（《接口协议》第 8 节）。
fn comp_invalid(problem: &ComponentProblem) -> RpcError {
    let check = Check {
        severity: CheckSeverity::Error,
        key: Some(problem.key.to_owned()),
        message: problem.message.clone(),
    };
    let mut error = RpcError::new(ErrorCode::CompInvalid, problem.message.clone());
    error.data = serde_json::to_value(serde_json::json!({ "checks": [check] }))
        .ok()
        .and_then(|value| serde_json::from_value(value).ok());
    error
}

/// `doc.open` 失败时用哪个错误码（《接口协议》6.1、第 8 节）。
fn open_error_code(error: &pdfium_sys::Error, with_password: bool) -> ErrorCode {
    use pdfium_sys::{Error, LoadError};
    match error {
        Error::Io(io) if io.kind() == std::io::ErrorKind::NotFound => ErrorCode::FileNotFound,
        Error::Load(LoadError::Password) if with_password => ErrorCode::PasswordWrong,
        Error::Load(LoadError::Password) => ErrorCode::PasswordRequired,
        // PDFium 报“格式不对”或“文件读不了”，都是修复之后仍然打不开。
        Error::Load(LoadError::Format | LoadError::File) => ErrorCode::FileDamaged,
        // 不认识的加密方式。
        Error::Load(LoadError::Security) => ErrorCode::Unsupported,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
mod tests {
    use pdfium_sys::{Error, LoadError};

    use super::*;

    #[test]
    fn methods_that_need_a_permission_are_handled_one_at_a_time() {
        for (_, name) in method::ALL {
            let gated = [ExtractPurpose::Copy, ExtractPurpose::Print]
                .into_iter()
                .any(|purpose| !needs(name, purpose).unwrap_or_default().is_empty());
            assert!(
                !gated || !answered_inline(name),
                "{name} 要查权限，不能在读循环里直接应答（见 check_permissions）"
            );
        }
    }

    #[test]
    fn open_errors_map_to_protocol_codes() {
        let missing = Error::Io(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(open_error_code(&missing, false), ErrorCode::FileNotFound);
        let denied = Error::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(open_error_code(&denied, false), ErrorCode::Internal);
        let password = Error::Load(LoadError::Password);
        assert_eq!(
            open_error_code(&password, false),
            ErrorCode::PasswordRequired
        );
        assert_eq!(open_error_code(&password, true), ErrorCode::PasswordWrong);
        assert_eq!(
            open_error_code(&Error::Load(LoadError::Format), false),
            ErrorCode::FileDamaged
        );
        assert_eq!(
            open_error_code(&Error::Load(LoadError::Security), false),
            ErrorCode::Unsupported
        );
    }

    /// 内置模板放不上组件（比如找不到字体）：和用户自己放组件失败时一样，原因照样给用户看；定义有问题是内部错误。
    #[test]
    fn builtin_template_errors_map_like_the_same_edit_errors() {
        let problem = || ComponentProblem {
            key: "content",
            message: "找不到能显示这些字的字体".to_owned(),
        };
        let direct = map_engine_error(EngineError::Edit(EditError::Component(problem())));
        let through_template = map_engine_error(EngineError::Builtin(BuiltinError::Edit(
            EditError::Component(problem()),
        )));
        assert_eq!(through_template.code, ErrorCode::CompInvalid.code());
        assert_eq!(through_template.code, direct.code);
        assert_eq!(through_template.message, direct.message);

        let broken = BuiltinError::Definition {
            id: "carton-mark".to_owned(),
            reason: "第 1 页第 2 项：线只能是横线或竖线".to_owned(),
        };
        let mapped = map_engine_error(EngineError::Builtin(broken));
        assert_eq!(mapped.code, ErrorCode::Internal.code());
        let Some(JsonValue::Object(data)) = &mapped.data else {
            panic!("内部错误带着 detail：{mapped:?}");
        };
        assert!(
            matches!(data.get("detail"), Some(JsonValue::String(text)) if text.contains("carton-mark")),
            "{data:?}"
        );
    }

    /// `font.document`：引擎里的五种字体状态一一对上协议里的写法，名字、族名、个数照搬；页或文档不存在报 3005。
    #[test]
    fn font_document_states_and_missing_pages_map_to_the_protocol() {
        use magpdf_engine::fonts::{DocumentFont, FontState};
        for (state, wire) in [
            (FontState::Embedded, messages::FontState::Embedded),
            (FontState::Subset, messages::FontState::Subset),
            (FontState::Standard, messages::FontState::Standard),
            (FontState::System, messages::FontState::System),
            (FontState::Missing, messages::FontState::Missing),
        ] {
            let mapped = wire_document_font(DocumentFont {
                name: "Arial-BoldMT".to_owned(),
                state,
                family: Some("Arial".to_owned()),
                uses: 3,
            });
            assert_eq!(mapped.state, wire);
            assert_eq!(mapped.name, "Arial-BoldMT");
            assert_eq!(mapped.family.as_deref(), Some("Arial"));
            assert_eq!(mapped.uses, 3);
        }
        let without_family = wire_document_font(DocumentFont {
            name: String::new(),
            state: FontState::Embedded,
            family: None,
            uses: 1,
        });
        assert_eq!(without_family.family, None);
        for error in [
            EngineError::NoPage {
                doc_id: 1,
                page_id: 9,
            },
            EngineError::NoDocument { doc_id: 1 },
        ] {
            assert_eq!(
                map_engine_error(error).code,
                ErrorCode::InvalidArgument.code()
            );
        }
    }

    /// 改字体的错误各有各的码，原因（写给用户看的）放在 `message` 里：这台机器上不一定装着许可禁止嵌入的字体，
    /// 所以 4002 的映射在这里直接测。
    #[test]
    fn font_errors_map_to_their_own_codes_with_the_reason_as_message() {
        for (error, code) in [
            (
                EditError::FontNotEmbeddable("“某某体”这款字体的许可不允许嵌入，换一款".to_owned()),
                ErrorCode::FontNotEmbeddable,
            ),
            (
                EditError::FontUnusable("宋体 没有斜体".to_owned()),
                ErrorCode::FontUnusable,
            ),
            (
                EditError::Argument("字号要在 4 到 200 之间".to_owned()),
                ErrorCode::InvalidArgument,
            ),
        ] {
            let message = error.to_string();
            let mapped = map_engine_error(EngineError::Edit(error));
            assert_eq!(mapped.code, code.code(), "{message}");
            assert_eq!(mapped.message, message);
            assert!(
                mapped.data.is_none(),
                "原因在 message 里，不放 data：{mapped:?}"
            );
        }
    }

    #[test]
    fn pages_that_cannot_be_written_say_so_in_the_message() {
        for reason in [prepare::BORROWED, prepare::BROKEN, prepare::UNDECODED] {
            let error = EditError::PageNotEditable { page: 0, reason };
            let mapped = map_engine_error(EngineError::Edit(error));
            assert_eq!(mapped.code, ErrorCode::PageOverlayOnly.code());
            assert_eq!(mapped.message, reason);
            let Some(JsonValue::Object(data)) = &mapped.data else {
                panic!("data 里要写明连添加都不行：{mapped:?}");
            };
            assert_eq!(data.get("readOnly"), Some(&JsonValue::Bool(true)));
            let (status, text, read_only) = wire_fidelity(PageFidelity::OverlayOnly(reason));
            assert_eq!((status, read_only), (Fidelity::OverlayOnly, Some(true)));
            assert_eq!(text.as_deref(), Some(reason));
        }
        // 别的只能叠加内容的页照旧
        let error = EditError::PageNotEditable {
            page: 0,
            reason: "这一页的内容流与别处共用",
        };
        assert_eq!(
            map_engine_error(EngineError::Edit(error)).message,
            ErrorCode::PageOverlayOnly.error().message
        );
        for fidelity in [
            PageFidelity::Pending,
            PageFidelity::Ok,
            PageFidelity::OverlayOnly("这一页的内容流与别处共用"),
        ] {
            assert_eq!(wire_fidelity(fidelity).2, None);
        }
    }

    /// 内容组拆不开：4004，原因（写给用户看的）放在 `message` 里；不是内容组、对象不在、这一页不能改各用各的码。
    #[test]
    fn explode_errors_map_to_their_own_codes_with_the_reason_as_message() {
        for (error, code) in [
            (
                EditError::FormNotExplodable("这个内容组是空的".to_owned()),
                ErrorCode::FormNotExplodable,
            ),
            (
                EditError::Argument("这个对象不是内容组".to_owned()),
                ErrorCode::InvalidArgument,
            ),
            (EditError::NoObject(ObjectId(7)), ErrorCode::ObjectNotFound),
            (
                EditError::PageNotEditable {
                    page: 0,
                    reason: "这一页的内容流与别处共用",
                },
                ErrorCode::PageOverlayOnly,
            ),
        ] {
            let message = error.to_string();
            let mapped = map_engine_error(EngineError::Edit(error));
            assert_eq!(mapped.code, code.code(), "{message}");
        }
        let error = EditError::FormNotExplodable("这个内容组是空的".to_owned());
        let message = error.to_string();
        let mapped = map_engine_error(EngineError::Edit(error));
        assert_eq!(mapped.message, message);
        assert_eq!(mapped.message, "这个内容组是空的");
        assert!(
            mapped.data.is_none(),
            "原因在 message 里，不放 data：{mapped:?}"
        );
    }

    /// 写结果文件时磁盘满了（导出原图、保存）：`E_WRITE_FAILED`，原因照实说。临时文件删掉、原有的文件不动见
    /// [`crate::output_file`] 的测试。
    #[test]
    fn a_full_disk_is_a_write_failure_with_the_reason_in_the_message() {
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        let mapped = map_engine_error(EngineError::Save(SaveError::Io(full)));
        assert_eq!(mapped.code, ErrorCode::WriteFailed.code());
        assert_eq!(mapped.message, "磁盘空间不足");
    }

    /// `render.region` 的错误都是参数不合法（3005）：参数的毛病把说法（写给用户看的）放在 `message` 里，
    /// 文档或页不存在和缩略图一样，原因放在 `data.detail` 里。
    #[test]
    fn region_errors_are_invalid_arguments_with_the_reason_in_the_message() {
        for reason in [
            "这一块太大了，请调低分辨率",
            "分辨率要在 36 到 1200 dpi 之间",
        ] {
            let mapped = map_engine_error(EngineError::InvalidArgument(reason));
            assert_eq!(mapped.code, ErrorCode::InvalidArgument.code());
            assert_eq!(mapped.message, reason);
            assert!(mapped.data.is_none(), "{mapped:?}");
        }
        for error in [
            EngineError::NoDocument { doc_id: 3 },
            EngineError::NoPage {
                doc_id: 3,
                page_id: 9,
            },
        ] {
            let detail = error.to_string();
            let mapped = map_engine_error(error);
            assert_eq!(mapped.code, ErrorCode::InvalidArgument.code());
            let Some(JsonValue::Object(data)) = &mapped.data else {
                panic!("文档或页不存在带着 detail：{mapped:?}");
            };
            assert_eq!(data.get("detail"), Some(&JsonValue::String(detail)));
        }
    }
}
